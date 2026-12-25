// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;

use shared::{Collection, CollectionInput};

use crate::db;
use crate::error::{AppError, AppResult};
use crate::history::{self, Kind};
use crate::rights::Rights;
use crate::state::AppState;
use crate::util::now;

pub async fn list(State(st): State<AppState>, rights: Rights) -> AppResult<Json<Vec<Collection>>> {
    let rows: Vec<(i64, Option<i64>, String, Option<String>, i64, bool)> = sqlx::query_as(
        "SELECT c.id, c.parent_id, c.name, c.color, \
         (SELECT COUNT(*) FROM document_collections dc JOIN active_documents d ON d.id = dc.document_id WHERE dc.collection_id = c.id), c.ai_locked \
         FROM collections c ORDER BY c.name COLLATE NOCASE",
    )
    .fetch_all(&st.pool)
    .await?;
    Ok(Json(
        rows.into_iter()
            .filter(|r| rights.sees(r.0))
            .map(|(id, parent_id, name, color, document_count, ai_locked)| Collection {
                id,
                parent_id: parent_id.filter(|p| rights.sees(*p)),
                name,
                color,
                document_count,
                ai_locked,
                read_only: !rights.can_write(id),
            })
            .collect(),
    ))
}

fn map_unique(e: sqlx::Error) -> AppError {
    if let sqlx::Error::Database(d) = &e {
        if d.is_unique_violation() {
            return AppError::new(StatusCode::CONFLICT, "Eine Sammlung mit diesem Namen existiert hier bereits");
        }
    }
    e.into()
}

/// Umbenennen, verschieben und löschen dürfen eingeschränkte Benutzer nur
/// innerhalb ihrer Sammlungen, nicht die für sie freigegebene Sammlung selbst
fn check_inner(rights: &Rights, tree: &std::collections::HashMap<i64, (Option<i64>, String)>, id: i64) -> AppResult<()> {
    if rights.is_full() {
        return Ok(());
    }
    if !rights.sees(id) {
        return Err(AppError::not_found());
    }
    rights.check_collections(&[id])?;
    match tree.get(&id).and_then(|(p, _)| *p) {
        Some(p) if rights.can_write(p) => Ok(()),
        _ => Err(AppError::new(StatusCode::FORBIDDEN, "Diese Sammlung wurde für dich freigegeben – ändern kannst du nur ihre Untersammlungen")),
    }
}

async fn get_one(st: &AppState, rights: Rights, id: i64) -> AppResult<Collection> {
    list(State(st.clone()), rights)
        .await?
        .0
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(AppError::not_found)
}

pub async fn create(State(st): State<AppState>, rights: Rights, Json(i): Json<CollectionInput>) -> AppResult<Json<Collection>> {
    let name = i.name.as_deref().map(str::trim).filter(|n| !n.is_empty())
        .ok_or_else(|| AppError::bad_request("Name fehlt"))?;
    let parent = i.parent_id.filter(|p| *p > 0);
    match parent {
        Some(p) => rights.check_collections(&[p])?,
        None if !rights.is_full() => {
            return Err(AppError::new(StatusCode::FORBIDDEN, "Neue Sammlungen kannst du nur in einer deiner Sammlungen anlegen"));
        }
        None => {}
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO collections (parent_id, name, color, created_at) VALUES (?, ?, ?, ?) RETURNING id",
    )
    .bind(parent)
    .bind(name)
    .bind(i.color.filter(|c| !c.is_empty()))
    .bind(now())
    .fetch_one(&st.pool)
    .await
    .map_err(map_unique)?;
    history::event(&st.pool, Kind::Collection, &[id], "created", None).await;
    // `rights` kennt die neue Sammlung noch nicht; die übergeordnete ist bearbeitbar
    Ok(Json(get_one(&st, Rights::full(), id).await?))
}

pub async fn update(
    State(st): State<AppState>,
    rights: Rights,
    Path(id): Path<i64>,
    Json(i): Json<CollectionInput>,
) -> AppResult<Json<Collection>> {
    let tree = db::collection_tree(&st.pool).await?;
    if !tree.contains_key(&id) {
        return Err(AppError::not_found());
    }
    check_inner(&rights, &tree, id)?;
    if i.ai_locked.is_some() && !rights.is_full() {
        return Err(AppError::new(StatusCode::FORBIDDEN, "Die Sperre für den KI-Zugang kannst du nicht ändern"));
    }
    let subtree = db::descendants(&tree, id);
    let before = history::take(&st.pool, Kind::Collection, &[id]).await;
    // Alles oder nichts: scheitert das Verschieben, bleibt auch der alte Name
    let mut tx = st.pool.begin().await?;
    if let Some(name) = i.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        sqlx::query("UPDATE collections SET name = ? WHERE id = ?")
            .bind(name).bind(id).execute(&mut *tx).await.map_err(map_unique)?;
    }
    if let Some(p) = i.parent_id {
        let parent = if p > 0 { Some(p) } else { None };
        if !rights.is_full() {
            // 0 (oberste Ebene) gehört nie dazu
            rights.check_collections(&[p.max(0)])?;
        }
        if let Some(p) = parent {
            if subtree.contains(&p) {
                return Err(AppError::bad_request("Eine Sammlung kann nicht in sich selbst verschoben werden"));
            }
            if !tree.contains_key(&p) {
                return Err(AppError::bad_request("Übergeordnete Sammlung existiert nicht"));
            }
        }
        sqlx::query("UPDATE collections SET parent_id = ? WHERE id = ?")
            .bind(parent).bind(id).execute(&mut *tx).await.map_err(map_unique)?;
    }
    if let Some(c) = i.color {
        sqlx::query("UPDATE collections SET color = ? WHERE id = ?")
            .bind(Some(c).filter(|c| !c.is_empty())).bind(id).execute(&mut *tx).await?;
    }
    if let Some(l) = i.ai_locked {
        sqlx::query("UPDATE collections SET ai_locked = ? WHERE id = ?").bind(l).bind(id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    before.record(&st.pool).await;
    // Namen und Vorfahren stecken im Index -> betroffene Dokumente neu indexieren
    let docs = db::docs_in_collections(&st.pool, &subtree).await?;
    st.reindex(&docs).await?;
    Ok(Json(get_one(&st, rights, id).await?))
}

pub async fn delete(State(st): State<AppState>, rights: Rights, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let tree = db::collection_tree(&st.pool).await?;
    if tree.contains_key(&id) {
        check_inner(&rights, &tree, id)?;
    }
    let subtree = db::descendants(&tree, id);
    let docs = db::docs_in_collections(&st.pool, &subtree).await?;
    let before = history::take(&st.pool, Kind::Document, &docs).await;
    let before_coll = history::take(&st.pool, Kind::Collection, &subtree).await;
    let mut tx = st.pool.begin().await?;
    let n = sqlx::query("DELETE FROM collections WHERE id = ?").bind(id).execute(&mut *tx).await?.rows_affected();
    if n == 0 {
        return Err(AppError::not_found());
    }
    rights.check_filed(&mut tx, &docs).await?;
    tx.commit().await?;
    before_coll.record(&st.pool).await;
    before.record(&st.pool).await;
    st.reindex(&docs).await?;
    Ok(StatusCode::NO_CONTENT)
}
