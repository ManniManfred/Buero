// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Rechte je Sammlung: Was der angemeldete Benutzer sehen und ändern darf.
//!
//! Eingeschränkte Benutzer (`users.scoped`) haben freigegebene Sammlungen
//! (`user_collections`), jeweils samt Untersammlungen, zum Lesen oder zum
//! Bearbeiten. Ein Dokument
//! - ist sichtbar, wenn es in einer lesbaren Sammlung liegt,
//! - änderbar, wenn es in einer bearbeitbaren liegt,
//! - löschbar, wenn alle seine Sammlungen bearbeitbar sind.
//!
//! Dokumente ohne Sammlung (Eingang) sehen sie nicht. Endpunkte nehmen
//! [`Rights`] als Argument und lesen Dokumente nur darüber.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::StatusCode;
use shared::DocumentSummary;
use sqlx::{SqliteConnection, SqlitePool};

use crate::auth::CurrentUser;
use crate::db;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

/// `Default` bzw. [`Rights::full`]: keine Einschränkung
#[derive(Clone, Default, Debug)]
pub struct Rights(Option<Scope>);

#[derive(Clone, Default, Debug)]
struct Scope {
    /// Direkt freigegebene Sammlungen (der Suchindex kennt die Vorfahren jedes Dokuments)
    roots: Vec<i64>,
    /// Lesbare Sammlungen samt Untersammlungen (enthält auch `write`)
    read: HashSet<i64>,
    write: HashSet<i64>,
}

fn list(ids: &HashSet<i64>) -> String {
    let mut ids: Vec<i64> = ids.iter().copied().collect();
    ids.sort_unstable();
    let mut s = String::new();
    for id in ids {
        let _ = write!(s, "{}{id}", if s.is_empty() { "" } else { "," });
    }
    s
}

fn forbidden(msg: &str) -> AppError {
    AppError::new(StatusCode::FORBIDDEN, msg)
}

impl FromRequestParts<AppState> for Rights {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, AppError> {
        let user = parts.extensions.get::<CurrentUser>().cloned().ok_or_else(AppError::unauthorized)?;
        Rights::load(&st.pool, &user).await
    }
}

impl Rights {
    pub fn full() -> Self {
        Rights(None)
    }

    pub async fn load(pool: &SqlitePool, user: &CurrentUser) -> AppResult<Self> {
        if !user.scoped {
            return Ok(Rights(None));
        }
        let granted: Vec<(i64, bool)> =
            sqlx::query_as("SELECT collection_id, can_write FROM user_collections WHERE user_id = ?").bind(user.id).fetch_all(pool).await?;
        let mut s = Scope::default();
        let tree = db::collection_tree(pool).await?;
        for (id, write) in granted {
            let sub = db::descendants(&tree, id);
            if write {
                s.write.extend(&sub);
            }
            s.read.extend(sub);
            s.roots.push(id);
        }
        Ok(Rights(Some(s)))
    }

    pub fn is_full(&self) -> bool {
        self.0.is_none()
    }

    /// Kennung des Umfangs: ändert sich mit den sichtbaren Sammlungen
    pub fn fingerprint(&self) -> String {
        match &self.0 {
            None => String::new(),
            Some(s) => format!("-{}", &crate::auth::hash_token(&list(&s.read))[..16]),
        }
    }

    pub fn sees(&self, collection: i64) -> bool {
        self.0.as_ref().is_none_or(|s| s.read.contains(&collection))
    }

    pub fn can_write(&self, collection: i64) -> bool {
        self.0.as_ref().is_none_or(|s| s.write.contains(&collection))
    }

    /// Für die Suche: nur in diesen Sammlungen (samt Untersammlungen);
    /// `None` = überall, leer = nirgends
    pub fn search_roots(&self) -> Option<&[i64]> {
        self.0.as_ref().map(|s| s.roots.as_slice())
    }

    /// SQL: Tabelle der sichtbaren Dokumente (ohne Papierkorb), für `FROM`
    pub fn docs(&self) -> String {
        match &self.0 {
            None => "active_documents".into(),
            Some(s) => format!(
                "(SELECT * FROM active_documents WHERE id IN (SELECT document_id FROM document_collections WHERE collection_id IN ({})))",
                list(&s.read)
            ),
        }
    }

    /// Dokument, sofern sichtbar und nicht im Papierkorb
    pub async fn doc(&self, pool: &SqlitePool, id: i64) -> AppResult<db::DocRow> {
        if self.visible(pool, &[id]).await?.is_empty() {
            return Err(AppError::not_found());
        }
        db::get_doc(pool, id).await?.ok_or_else(AppError::not_found)
    }

    /// Die sichtbaren unter den genannten Dokumenten (auch im Papierkorb)
    pub async fn visible(&self, pool: &SqlitePool, ids: &[i64]) -> AppResult<Vec<i64>> {
        self.matching(pool, ids, |s, colls| colls.iter().any(|c| s.read.contains(c))).await
    }

    /// Die änderbaren unter den genannten Dokumenten
    pub async fn editable(&self, pool: &SqlitePool, ids: &[i64]) -> AppResult<Vec<i64>> {
        self.matching(pool, ids, |s, colls| colls.iter().any(|c| s.write.contains(c))).await
    }

    /// Die löschbaren unter den genannten Dokumenten
    pub async fn deletable(&self, pool: &SqlitePool, ids: &[i64]) -> AppResult<Vec<i64>> {
        self.matching(pool, ids, |s, colls| !colls.is_empty() && colls.iter().all(|c| s.write.contains(c))).await
    }

    async fn matching(&self, pool: &SqlitePool, ids: &[i64], ok: impl Fn(&Scope, &[i64]) -> bool) -> AppResult<Vec<i64>> {
        let Some(s) = &self.0 else { return Ok(ids.to_vec()) };
        let colls = db::memberships(pool, "document_collections", "collection_id", ids).await?;
        Ok(ids.iter().copied().filter(|id| colls.get(id).is_some_and(|c| ok(s, c))).collect())
    }

    /// Fehler, wenn eines der Dokumente nicht änderbar ist
    pub async fn check_edit(&self, pool: &SqlitePool, ids: &[i64]) -> AppResult<()> {
        if self.is_full() || self.editable(pool, ids).await?.len() == ids.len() {
            return Ok(());
        }
        if self.visible(pool, ids).await?.len() < ids.len() {
            return Err(AppError::not_found());
        }
        Err(forbidden("Dieses Dokument darfst du nur lesen"))
    }

    /// Fehler, wenn eines der Dokumente nicht gelöscht werden darf
    pub async fn check_delete(&self, pool: &SqlitePool, ids: &[i64]) -> AppResult<()> {
        self.check_edit(pool, ids).await?;
        if self.deletable(pool, ids).await?.len() < ids.len() {
            return Err(forbidden(
                "Das Dokument liegt auch in Sammlungen, die du nicht bearbeiten darfst. Nimm es stattdessen aus deiner Sammlung",
            ));
        }
        Ok(())
    }

    /// Dürfen Dokumente in diese Sammlungen gelegt bzw. aus ihnen genommen werden?
    pub fn check_collections(&self, collections: &[i64]) -> AppResult<()> {
        if collections.iter().all(|c| self.can_write(*c)) {
            return Ok(());
        }
        Err(forbidden("Diese Sammlung darfst du nicht bearbeiten"))
    }

    /// Ziel für neue Dokumente: mindestens eine bearbeitbare Sammlung
    pub fn check_target(&self, collections: &[i64]) -> AppResult<()> {
        if !self.is_full() && collections.is_empty() {
            return Err(forbidden("Bitte eine Sammlung wählen – auf den Eingang hast du keinen Zugriff"));
        }
        self.check_collections(collections)
    }

    /// Neue Zuordnung aus der bisherigen und der gewünschten. Sammlungen, die
    /// der Benutzer nicht sieht, bleiben unverändert.
    pub fn merge_collections(&self, old: &[i64], wanted: &[i64]) -> AppResult<Vec<i64>> {
        if self.is_full() {
            return Ok(wanted.to_vec());
        }
        let added = wanted.iter().filter(|c| !old.contains(c) || !self.sees(**c));
        let removed = old.iter().filter(|c| self.sees(**c) && !wanted.contains(c));
        self.check_collections(&added.chain(removed).copied().collect::<Vec<_>>())?;
        let mut out: Vec<i64> = old.iter().copied().filter(|c| !self.sees(*c)).collect();
        out.extend(wanted);
        Ok(out)
    }

    /// Eingeschränkte Benutzer dürfen kein Dokument ganz ohne Sammlung
    /// zurücklassen: Sie sähen es nicht mehr. Vor dem Abschluss der Transaktion prüfen.
    /// (Status 422: Laufwerk und Sync-Ordner löschen das Dokument dann.)
    pub async fn check_filed(&self, c: &mut SqliteConnection, ids: &[i64]) -> AppResult<()> {
        if self.is_full() {
            return Ok(());
        }
        for id in ids {
            let n: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM document_collections WHERE document_id = ?").bind(id).fetch_one(&mut *c).await?;
            if n == 0 {
                return Err(AppError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Ein Dokument muss in mindestens einer deiner Sammlungen bleiben – sonst bitte löschen",
                ));
            }
        }
        Ok(())
    }

    /// Wie [`db::summaries`], aber nur Sichtbares: ohne fremde Dokumente,
    /// Sammlungen und übergeordnete Dokumente
    pub async fn summaries(&self, pool: &SqlitePool, ids: &[i64]) -> AppResult<Vec<DocumentSummary>> {
        let Some(s) = &self.0 else { return Ok(db::summaries(pool, ids).await?) };
        let mut docs = db::summaries(pool, ids).await?;
        docs.retain(|d| d.collection_ids.iter().any(|c| s.read.contains(c)));
        let parents: Vec<i64> = docs.iter().filter_map(|d| d.parent_id).collect();
        let parents: HashSet<i64> = self.visible(pool, &parents).await?.into_iter().collect();
        let with_children = docs.iter().any(|d| d.child_count > 0);
        let children: HashMap<i64, i64> = if with_children {
            let ids = list(&docs.iter().map(|d| d.id).collect());
            sqlx::query_as::<_, (i64, i64)>(&format!("SELECT parent_id, COUNT(*) FROM {} WHERE parent_id IN ({ids}) GROUP BY parent_id", self.docs()))
                .fetch_all(pool)
                .await?
                .into_iter()
                .collect()
        } else {
            HashMap::new()
        };
        for d in &mut docs {
            d.read_only = !d.collection_ids.iter().any(|c| s.write.contains(c));
            d.collection_ids.retain(|c| s.read.contains(c));
            d.child_count = children.get(&d.id).copied().unwrap_or(0);
            if d.parent_id.is_some_and(|p| !parents.contains(&p)) {
                d.parent_id = None;
                d.parent_title = None;
            }
        }
        Ok(docs)
    }

    pub async fn summary(&self, pool: &SqlitePool, id: i64) -> AppResult<DocumentSummary> {
        self.summaries(pool, &[id]).await?.into_iter().next().ok_or_else(AppError::not_found)
    }
}
