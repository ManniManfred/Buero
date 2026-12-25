// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Papierkorb: Gelöschte Dokumente bleiben mit Versionen, Sammlungen, Tags und
//! Freigaben erhalten (`documents.deleted_at`), sind aber überall sonst
//! unsichtbar (Sicht `active_documents`). Endgültig gelöscht wird nur von hier.

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;

use shared::{TrashIds, TrashItem};

use crate::db;
use crate::error::{AppError, AppResult};
use crate::history::{self, Kind};
use crate::rights::Rights;
use crate::state::AppState;
use crate::util::now;

/// Dokumente in den Papierkorb verschieben. Unterdokumente, die nicht dabei
/// sind, werden eigenständig, bis ihr Dokument wiederhergestellt wird.
pub(crate) async fn trash_docs(st: &AppState, ids: &[i64]) -> AppResult<()> {
    let ts = now();
    let mut tx = st.pool.begin().await?;
    let mut trashed = Vec::new();
    for &id in ids {
        let n = sqlx::query("UPDATE documents SET deleted_at = ? WHERE id = ? AND deleted_at IS NULL")
            .bind(ts)
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if n > 0 {
            trashed.push(id);
        }
    }
    let mut orphans: Vec<i64> = Vec::new();
    for id in &trashed {
        orphans.extend(
            sqlx::query_scalar::<_, i64>(
                "UPDATE documents SET former_parent_id = parent_id, parent_id = NULL \
                 WHERE parent_id = ? AND deleted_at IS NULL RETURNING id",
            )
            .bind(id)
            .fetch_all(&mut *tx)
            .await?,
        );
    }
    tx.commit().await?;
    if trashed.is_empty() {
        return Ok(());
    }
    history::event(&st.pool, Kind::Document, &trashed, "trashed", None).await;
    let st2 = st.clone();
    tokio::task::spawn_blocking(move || {
        for id in trashed {
            st2.search.delete(id);
        }
        st2.search.commit()
    })
    .await??;
    st.reindex(&orphans).await?;
    Ok(())
}

/// Dokumente aus dem Papierkorb zurückholen, samt der Unterdokumente, die
/// zusammen mit ihnen gelöscht wurden
async fn restore_docs(st: &AppState, ids: &[i64]) -> AppResult<()> {
    let mut tx = st.pool.begin().await?;
    let mut restored: Vec<i64> = Vec::new();
    let mut queue = ids.to_vec();
    while let Some(id) = queue.pop() {
        let deleted_at: Option<i64> = sqlx::query_scalar("SELECT deleted_at FROM documents WHERE id = ? AND deleted_at IS NOT NULL")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(deleted_at) = deleted_at else { continue };
        sqlx::query("UPDATE documents SET deleted_at = NULL WHERE id = ?").bind(id).execute(&mut *tx).await?;
        restored.push(id);
        queue.extend(
            sqlx::query_scalar::<_, i64>("SELECT id FROM documents WHERE parent_id = ? AND deleted_at = ?")
                .bind(id)
                .bind(deleted_at)
                .fetch_all(&mut *tx)
                .await?,
        );
    }
    // Liegt das übergeordnete Dokument noch im Papierkorb: solange eigenständig
    for id in &restored {
        sqlx::query(
            "UPDATE documents SET former_parent_id = parent_id, parent_id = NULL \
             WHERE id = ? AND parent_id IN (SELECT id FROM documents WHERE deleted_at IS NOT NULL)",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    history::event(&st.pool, Kind::Document, &restored, "restored", None).await;

    // Zurückgelassene Unterdokumente wieder anhängen, sofern sie nicht
    // inzwischen woanders hängen oder sich ein Kreis ergäbe
    for &id in &restored {
        let children: Vec<i64> =
            sqlx::query_scalar("SELECT id FROM documents WHERE former_parent_id = ? AND parent_id IS NULL")
                .bind(id)
                .fetch_all(&st.pool)
                .await?;
        for child in children {
            if let Err(e) = super::links::set_parent(st, child, id).await {
                tracing::warn!("Unterdokument {child} nicht wieder unter {id} gehängt: {}", e.message);
            }
        }
        sqlx::query("UPDATE documents SET former_parent_id = NULL WHERE former_parent_id = ?").bind(id).execute(&st.pool).await?;
    }
    // Unterdokumente indexiert reindex() mit
    st.reindex(&restored).await?;
    // Texterkennung, die im Papierkorb liegen geblieben ist, nachholen
    for id in restored {
        if db::get_doc(&st.pool, id).await?.is_some_and(|d| matches!(d.extract_status.as_str(), "pending" | "processing")) {
            let _ = st.jobs.send(id);
        }
    }
    Ok(())
}

/// Dokumente endgültig löschen – nur, was im Papierkorb liegt
pub(crate) async fn purge_docs(st: &AppState, ids: &[i64]) -> AppResult<()> {
    for &id in ids {
        let shas: Vec<String> = sqlx::query_scalar("SELECT DISTINCT sha256 FROM document_versions WHERE document_id = ?")
            .bind(id)
            .fetch_all(&st.pool)
            .await?;
        let before = history::take(&st.pool, Kind::Document, &[id]).await;
        let n = sqlx::query("DELETE FROM documents WHERE id = ? AND deleted_at IS NOT NULL")
            .bind(id)
            .execute(&st.pool)
            .await?
            .rows_affected();
        if n == 0 {
            continue;
        }
        before.record(&st.pool).await;
        for sha in shas {
            if !db::sha_in_use(&st.pool, &sha).await? {
                st.storage.remove(&sha).await;
            }
        }
        let _ = tokio::fs::remove_file(st.storage.thumb_path(id)).await;
    }
    Ok(())
}

/// Eingeschränkte Benutzer sehen nur, was sie auch löschen dürften
pub async fn list(State(st): State<AppState>, rights: Rights) -> AppResult<Json<Vec<TrashItem>>> {
    #[allow(clippy::type_complexity)]
    let rows: Vec<(i64, String, String, String, String, i64, bool, i64, Option<String>)> = sqlx::query_as(
        "SELECT d.id, d.title, d.original_filename, d.extension, d.mime, d.size, d.has_thumbnail, d.deleted_at, \
         (SELECT group_concat(dc.collection_id) FROM document_collections dc WHERE dc.document_id = d.id) \
         FROM documents d WHERE d.deleted_at IS NOT NULL ORDER BY d.deleted_at DESC, d.id DESC",
    )
    .fetch_all(&st.pool)
    .await?;
    let ids: Vec<i64> = rows.iter().map(|r| r.0).collect();
    let allowed: std::collections::HashSet<i64> = rights.deletable(&st.pool, &ids).await?.into_iter().collect();
    Ok(Json(
        rows.into_iter()
            .filter(|r| allowed.contains(&r.0))
            .map(|(id, title, original_filename, ext, mime, size, has_thumbnail, deleted_at, colls)| TrashItem {
                id,
                title,
                original_filename,
                kind: shared::kind_for(&ext, &mime).to_string(),
                size,
                has_thumbnail,
                deleted_at,
                collection_ids: crate::util::parse_ids(&colls.unwrap_or_default()),
            })
            .collect(),
    ))
}

pub async fn restore(State(st): State<AppState>, rights: Rights, Json(b): Json<TrashIds>) -> AppResult<StatusCode> {
    rights.check_delete(&st.pool, &b.ids).await?;
    restore_docs(&st, &b.ids).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn purge(State(st): State<AppState>, rights: Rights, Json(b): Json<TrashIds>) -> AppResult<StatusCode> {
    if !rights.is_full() {
        return Err(AppError::new(StatusCode::FORBIDDEN, "Endgültig löschen dürfen nur Benutzer mit Zugriff auf alle Sammlungen"));
    }
    purge_docs(&st, &b.ids).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::documents::{self, store_uploads, Upload, UploadForm};
    use crate::state::{cleanup_test_state, test_state};
    use axum::extract::Query;

    async fn add(st: &AppState, data: &'static [u8], name: &str, colls: Vec<i64>) -> i64 {
        let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(axum::body::Bytes::from_static(data))]);
        let staged = st.storage.stage(stream, usize::MAX).await.unwrap();
        let form = UploadForm {
            uploads: vec![Upload { staged, filename: name.into(), mime: "text/plain".into() }],
            collections: colls,
            link_duplicates: true,
            ..Default::default()
        };
        store_uploads(st, form).await.unwrap()[0].document.id
    }

    async fn listed(st: &AppState) -> Vec<i64> {
        let mut ids: Vec<i64> = documents::list(State(st.clone()), Rights::full(), Query(Default::default()))
            .await
            .unwrap()
            .0
            .items
            .iter()
            .map(|d| d.id)
            .collect();
        ids.sort_unstable();
        ids
    }

    async fn in_trash(st: &AppState) -> Vec<i64> {
        let mut ids: Vec<i64> = list(State(st.clone()), Rights::full()).await.unwrap().0.iter().map(|d| d.id).collect();
        ids.sort_unstable();
        ids
    }

    async fn parent(st: &AppState, id: i64) -> Option<i64> {
        db::get_doc_any(&st.pool, id).await.unwrap().unwrap().parent_id
    }

    #[tokio::test]
    async fn trash_restore_purge() {
        let (st, _rx) = test_state().await;
        let coll: i64 = sqlx::query_scalar("INSERT INTO collections (name, created_at) VALUES ('Ablage', 0) RETURNING id")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        let count = || async { crate::api::collections::list(State(st.clone()), Rights::full()).await.unwrap().0[0].document_count };
        let a = add(&st, b"eins", "eins.txt", vec![coll]).await;
        let b = add(&st, b"zwei", "zwei.txt", vec![]).await;
        let file = st.storage.file_path(&db::get_doc(&st.pool, a).await.unwrap().unwrap().sha256);

        // Endgültig löschen geht nur aus dem Papierkorb
        purge_docs(&st, &[a]).await.unwrap();
        assert_eq!((listed(&st).await, count().await), (vec![a, b], 1));

        trash_docs(&st, &[a]).await.unwrap();
        assert_eq!((listed(&st).await, in_trash(&st).await, count().await), (vec![b], vec![a], 0));
        assert!(db::get_doc(&st.pool, a).await.unwrap().is_none());
        assert!(file.exists());
        // Neu aufgebauter Index enthält es auch nicht
        assert_eq!(st.reindex_all().await.unwrap(), 1);
        assert_eq!(listed(&st).await, vec![b]);

        restore_docs(&st, &[a]).await.unwrap();
        assert_eq!((listed(&st).await, count().await), (vec![a, b], 1));
        assert!(in_trash(&st).await.is_empty());

        // Gleiche Datei erneut hochgeladen: neues Dokument, Datei bleibt beim endgültigen Löschen
        trash_docs(&st, &[a]).await.unwrap();
        let again = add(&st, b"eins", "eins.txt", vec![]).await;
        assert_ne!(again, a);
        purge_docs(&st, &[a]).await.unwrap();
        assert!(in_trash(&st).await.is_empty() && file.exists());
        trash_docs(&st, &[again]).await.unwrap();
        purge_docs(&st, &[again]).await.unwrap();
        assert!(!file.exists());
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn children_follow_their_document() {
        let (st, _rx) = test_state().await;
        let p = add(&st, b"mail", "mail.txt", vec![]).await;
        let c = add(&st, b"anhang", "anhang.txt", vec![]).await;
        crate::api::links::set_parent(&st, c, p).await.unwrap();

        // Nur das Dokument: Unterdokument solange eigenständig, danach wieder darunter
        trash_docs(&st, &[p]).await.unwrap();
        assert_eq!((listed(&st).await, parent(&st, c).await), (vec![c], None));
        restore_docs(&st, &[p]).await.unwrap();
        assert_eq!(parent(&st, c).await, Some(p));

        // Zusammen gelöscht: kommt zusammen zurück
        trash_docs(&st, &[p, c]).await.unwrap();
        assert!(listed(&st).await.is_empty());
        restore_docs(&st, &[p]).await.unwrap();
        assert_eq!((listed(&st).await, parent(&st, c).await), (vec![p, c], Some(p)));

        // Nur das Unterdokument zurückgeholt, das Dokument später
        trash_docs(&st, &[p, c]).await.unwrap();
        restore_docs(&st, &[c]).await.unwrap();
        assert_eq!((listed(&st).await, parent(&st, c).await), (vec![c], None));
        restore_docs(&st, &[p]).await.unwrap();
        assert_eq!(parent(&st, c).await, Some(p));

        // Einzeln gelöschtes Unterdokument bleibt im Papierkorb, zählt nicht mit
        trash_docs(&st, &[c]).await.unwrap();
        assert_eq!(db::summary(&st.pool, p).await.unwrap().unwrap().child_count, 0);
        cleanup_test_state(&st);
    }
}
