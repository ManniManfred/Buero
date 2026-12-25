// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Stand aller Dokumente und Sammlungen für den Sync-Ordner, in einer Antwort
//! und nur, wenn sich seit dem letzten Mal etwas geändert hat.

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::Json;
use serde::Deserialize;
use shared::{SyncCollection, SyncDocument, SyncListing};
use sqlx::SqlitePool;

use crate::error::AppResult;
use crate::rights::Rights;
use crate::state::AppState;

#[derive(Deserialize)]
pub struct Params {
    /// `state` der letzten Antwort
    #[serde(default)]
    since: String,
}

pub async fn list(State(st): State<AppState>, rights: Rights, Query(p): Query<Params>) -> AppResult<Json<SyncListing>> {
    Ok(Json(load(&st.pool, &rights, &st.sync_epoch, &p.since).await?))
}

/// `epoch` ist bei jedem Serverstart anders: Nach einer Wiederherstellung kann
/// derselbe Zählerstand einen anderen Inhalt bedeuten.
async fn load(pool: &SqlitePool, rights: &Rights, epoch: &str, since: &str) -> sqlx::Result<SyncListing> {
    // Eine Transaktion: Zähler und Listen gehören zum selben Stand
    let mut tx = pool.begin().await?;
    let rev: i64 = sqlx::query_scalar("SELECT rev FROM sync_state").fetch_one(&mut *tx).await?;
    let state = format!("{epoch}-{rev}{}", rights.fingerprint());
    if state == since {
        return Ok(SyncListing { state, unchanged: true, collections: Vec::new(), documents: Vec::new() });
    }
    let collections = sqlx::query_as::<_, (i64, Option<i64>, String)>("SELECT id, parent_id, name FROM collections")
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .filter(|c| rights.sees(c.0))
        .map(|(id, parent_id, name)| SyncCollection { id, parent_id: parent_id.filter(|p| rights.sees(*p)), name })
        .collect();
    let mut members: HashMap<i64, Vec<i64>> = HashMap::new();
    let rows: Vec<(i64, i64)> =
        sqlx::query_as("SELECT document_id, collection_id FROM document_collections").fetch_all(&mut *tx).await?;
    for (d, c) in rows.into_iter().filter(|r| rights.sees(r.1)) {
        members.entry(d).or_default().push(c);
    }
    let documents = sqlx::query_as::<_, (i64, String, String, i64, i64, i64)>(&format!(
        "SELECT id, title, original_filename, size, version, IFNULL(file_mtime, updated_at) FROM {} ORDER BY id",
        rights.docs()
    ))
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|(id, title, original_filename, size, version, mtime)| SyncDocument {
        id,
        title,
        original_filename,
        size,
        version,
        mtime,
        collection_ids: members.remove(&id).unwrap_or_default(),
    })
    .collect();
    Ok(SyncListing { state, unchanged: false, collections, documents })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn state_follows_changes() {
        let dir = std::env::temp_dir().join(format!("buero-sync-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let pool = crate::db::connect(&dir).await.unwrap();
        let mut last = load(&pool, &Rights::full(), "a", "").await.unwrap();
        assert!(!last.unchanged && last.documents.is_empty());

        // (Anweisung, im Sync-Ordner zu sehen?)
        let steps = [
            ("INSERT INTO collections (id, name, created_at) VALUES (1, 'A', 0), (2, 'B', 0)", true),
            (
                "INSERT INTO documents (id, title, original_filename, mime, extension, size, sha256, version, created_at, updated_at) \
                 VALUES (7, 'T', 't.pdf', 'application/pdf', 'pdf', 5, 'x', 1, 10, 20)",
                true,
            ),
            ("INSERT INTO document_collections (document_id, collection_id) VALUES (7, 1), (7, 2)", true),
            ("UPDATE documents SET extract_status = 'done', content = 'Text' WHERE id = 7", false),
            ("UPDATE collections SET color = 'rot' WHERE id = 1", false),
            ("UPDATE documents SET title = 'Neu' WHERE id = 7", true),
            ("UPDATE documents SET version = 2, size = 6, file_mtime = 15 WHERE id = 7", true),
            ("UPDATE collections SET parent_id = 1 WHERE id = 2", true),
            // Löscht Zuordnungen (und Unter-Sammlungen) mit
            ("DELETE FROM collections WHERE id = 2", true),
        ];
        for (sql, visible) in steps {
            sqlx::query(sql).execute(&pool).await.unwrap();
            let now = load(&pool, &Rights::full(), "a", &last.state).await.unwrap();
            assert_eq!(now.unchanged, !visible, "{sql}");
            if visible {
                assert!(load(&pool, &Rights::full(), "a", &now.state).await.unwrap().unchanged);
                last = now;
            }
        }
        let doc = SyncDocument {
            id: 7,
            title: "Neu".into(),
            original_filename: "t.pdf".into(),
            size: 6,
            version: 2,
            mtime: 15,
            collection_ids: vec![1],
        };
        assert_eq!(last.documents, vec![doc]);
        assert_eq!(last.collections, vec![SyncCollection { id: 1, parent_id: None, name: "A".into() }]);
        // Anderer Serverlauf: nie „unverändert“
        assert!(!load(&pool, &Rights::full(), "b", &last.state).await.unwrap().unchanged);
        sqlx::query("DELETE FROM documents").execute(&pool).await.unwrap();
        assert!(load(&pool, &Rights::full(), "a", &last.state).await.unwrap().documents.is_empty());
        pool.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
