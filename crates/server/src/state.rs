// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use std::sync::Arc;

use sqlx::SqlitePool;
use tokio::sync::mpsc;

use crate::config::Config;
use crate::search::SearchIndex;
use crate::storage::Storage;

#[derive(Clone)]
pub struct AppState {
    pub inner: Arc<Inner>,
}

pub struct Inner {
    pub config: Config,
    pub pool: SqlitePool,
    pub storage: Storage,
    pub search: SearchIndex,
    pub jobs: mpsc::UnboundedSender<i64>,
    /// Server-Schlüssel für signierte Links (`secret.key` im Datenverzeichnis)
    pub secret: Vec<u8>,
    pub http: reqwest::Client,
    /// Wird ausgelöst, um den Server im selben Prozess neu zu starten (nach einer Wiederherstellung)
    pub restart: tokio_util::sync::CancellationToken,
    /// Eine Wiederherstellung ist vorbereitet oder läuft
    pub restoring: std::sync::atomic::AtomicBool,
    /// Sitzungs-Epoche (ändert sich bei „Überall abmelden“ und Passwortwechsel)
    pub epoch: std::sync::RwLock<String>,
    /// Kennung dieses Serverlaufs für den Änderungsstand der Sync-Ordner
    pub sync_epoch: String,
    /// Content-Security-Policy der Oberfläche
    pub csp: axum::http::HeaderValue,
    /// Bremse für falsche Anmelde-Passwörter
    pub login_limit: crate::security::Limiter,
    /// Bremse für falsche Passwörter von Freigabelinks
    pub share_limit: crate::security::Limiter,
    /// Uploads pro Freigabelink und Stunde
    pub share_uploads: crate::security::UploadCounter,
    /// Basis-Adresse der letzten angemeldeten Anfrage – für Hintergrundaufträge,
    /// die Euro-Office einen Link auf Büro geben müssen (ohne `BUERO_PUBLIC_URL`)
    pub seen_base: std::sync::RwLock<Option<String>>,
    /// Neue Dokumente, die noch als Push-Benachrichtigung gemeldet werden
    pub push: crate::push::Queue,
    /// Craft-Editoren und Tupfer Designer (mitgeliefert bzw. nachgeladen)
    pub webapps: crate::webapps::WebApps,
    /// Zuletzt geholtes Wetter und Nachrichten der Betriebs-Übersicht
    pub farm_info: crate::api::FarmInfoCache,
}

impl std::ops::Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.inner
    }
}

impl AppState {
    /// Öffentliche Basis-Adresse von Büro: `BUERO_PUBLIC_URL` oder aus den
    /// (Proxy-)Headern der Anfrage.
    pub fn public_base(&self, headers: &axum::http::HeaderMap) -> String {
        if let Some(u) = &self.config.public_url {
            return u.clone();
        }
        let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).map(|v| v.split(',').next().unwrap_or("").trim().to_string());
        let host = h("x-forwarded-host").or_else(|| h("host")).unwrap_or_else(|| "localhost".into());
        let proto = h("x-forwarded-proto").unwrap_or_else(|| "http".into());
        format!("{proto}://{host}")
    }

    /// Merkt sich die Basis-Adresse einer angemeldeten Anfrage.
    pub fn remember_base(&self, headers: &axum::http::HeaderMap) {
        if self.config.public_url.is_some() || self.config.office_url.is_none() {
            return;
        }
        let base = self.public_base(headers);
        if self.seen_base.read().unwrap().as_deref() != Some(base.as_str()) {
            *self.seen_base.write().unwrap() = Some(base);
        }
    }

    /// Basis-Adresse für Hintergrundaufträge (falls bekannt)
    pub fn background_base(&self) -> Option<String> {
        self.config.public_url.clone().or_else(|| self.seen_base.read().unwrap().clone())
    }

    /// Indexeinträge der Dokumente neu schreiben und sofort sichtbar machen.
    /// Dokumente neu indexieren – samt ihrer Unterdokumente, deren Eintrag die
    /// Sammlungen des übergeordneten Dokuments enthält
    pub async fn reindex(&self, ids: &[i64]) -> anyhow::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut all = ids.to_vec();
        for chunk in ids.chunks(500) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new("SELECT id FROM documents WHERE parent_id IN (");
            let mut sep = qb.separated(", ");
            for id in chunk {
                sep.push_bind(id);
            }
            qb.push(")");
            all.extend(qb.build_query_scalar::<i64>().fetch_all(&self.pool).await?);
        }
        all.sort_unstable();
        all.dedup();
        let docs = crate::db::index_docs(&self.pool, &all).await?;
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            this.search.upsert(&docs)?;
            this.search.commit()
        })
        .await??;
        Ok(())
    }

    pub async fn reindex_all(&self) -> anyhow::Result<usize> {
        let ids = crate::db::all_doc_ids(&self.pool).await?;
        let task = crate::tasks::start("index", "Suchindex neu aufbauen", "Leeren", None);
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.search.clear()).await??;
        for (i, chunk) in ids.chunks(500).enumerate() {
            task.phase(format!("{} von {} Dokumenten", i * 500, ids.len()));
            let docs = crate::db::index_docs(&self.pool, chunk).await?;
            let this = self.clone();
            tokio::task::spawn_blocking(move || this.search.upsert(&docs)).await??;
        }
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.search.commit()).await??;
        Ok(ids.len())
    }
}

/// Vollständiger Zustand auf einem frischen, temporären Datenverzeichnis (für Tests).
/// Das Verzeichnis wird mit `cleanup_test_state` wieder entfernt.
#[cfg(test)]
pub(crate) async fn test_state() -> (AppState, tokio::sync::mpsc::UnboundedReceiver<i64>) {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!("buero-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut config = crate::config::Config::from_env();
    config.data_dir = dir.clone();
    config.ocr_enabled = false;
    config.scan_tag = Some("Scan".into());
    let pool = crate::db::connect(&dir).await.unwrap();
    let storage = crate::storage::Storage::new(&dir).await.unwrap();
    let (search, _) = crate::search::SearchIndex::open(&dir.join("index")).unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let csp = crate::security::build_csp(&config.web_dir, None);
    let webapps = crate::webapps::WebApps::new(&config);
    let state = AppState {
        inner: Arc::new(Inner {
            config,
            pool,
            storage,
            search,
            jobs: tx,
            secret: vec![7; 32],
            http: reqwest::Client::new(),
            restart: Default::default(),
            restoring: Default::default(),
            epoch: std::sync::RwLock::new(String::new()),
            sync_epoch: "test".into(),
            csp,
            login_limit: crate::security::Limiter::new("Test"),
            share_limit: crate::security::Limiter::new("Test"),
            share_uploads: Default::default(),
            seen_base: Default::default(),
            push: Default::default(),
            webapps,
            farm_info: Default::default(),
        }),
    };
    (state, rx)
}

#[cfg(test)]
pub(crate) fn cleanup_test_state(st: &AppState) {
    let _ = std::fs::remove_dir_all(&st.config.data_dir);
}
