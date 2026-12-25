// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;

use shared::{Tag, TagInput};

use crate::db;
use crate::error::{AppError, AppResult};
use crate::history::{self, Kind};
use crate::rights::Rights;
use crate::state::AppState;

pub async fn list(State(st): State<AppState>, rights: Rights) -> AppResult<Json<Vec<Tag>>> {
    let mut tags = all(&st, &rights).await?;
    if !rights.is_full() {
        // Tags, die nur an fremden Dokumenten hängen, nicht anbieten
        let used: Vec<i64> = sqlx::query_scalar("SELECT DISTINCT tag_id FROM document_tags").fetch_all(&st.pool).await?;
        tags.retain(|t| t.document_count > 0 || !used.contains(&t.id));
    }
    Ok(Json(tags))
}

async fn all(st: &AppState, rights: &Rights) -> AppResult<Vec<Tag>> {
    let rows: Vec<(i64, String, Option<String>, i64)> = sqlx::query_as(&format!(
        "SELECT t.id, t.name, t.color, (SELECT COUNT(*) FROM document_tags dt JOIN {} d ON d.id = dt.document_id WHERE dt.tag_id = t.id) \
         FROM tags t ORDER BY t.name COLLATE NOCASE",
        rights.docs()
    ))
    .fetch_all(&st.pool)
    .await?;
    Ok(rows.into_iter().map(|(id, name, color, document_count)| Tag { id, name, color, document_count }).collect())
}

/// Umbenennen und löschen nur, wenn alle Dokumente mit dem Tag änderbar sind
async fn check_all_editable(st: &AppState, rights: &Rights, tag: i64) -> AppResult<()> {
    if rights.is_full() {
        return Ok(());
    }
    let docs: Vec<i64> = sqlx::query_scalar("SELECT document_id FROM document_tags WHERE tag_id = ?").bind(tag).fetch_all(&st.pool).await?;
    if rights.editable(&st.pool, &docs).await?.len() < docs.len() {
        return Err(AppError::new(StatusCode::FORBIDDEN, "Der Tag wird auch für Dokumente verwendet, die du nicht ändern darfst"));
    }
    Ok(())
}

async fn get_one(st: &AppState, rights: &Rights, id: i64) -> AppResult<Tag> {
    all(st, rights).await?.into_iter().find(|t| t.id == id).ok_or_else(AppError::not_found)
}

/// Legt einen Tag an – existiert der Name schon, wird der vorhandene geliefert.
pub async fn create(State(st): State<AppState>, rights: Rights, Json(i): Json<TagInput>) -> AppResult<Json<Tag>> {
    let name = i.name.as_deref().map(str::trim).filter(|n| !n.is_empty())
        .ok_or_else(|| AppError::bad_request("Name fehlt"))?;
    sqlx::query("INSERT OR IGNORE INTO tags (name, color) VALUES (?, ?)")
        .bind(name)
        .bind(i.color.filter(|c| !c.is_empty()))
        .execute(&st.pool)
        .await?;
    let id: i64 = sqlx::query_scalar("SELECT id FROM tags WHERE name = ? COLLATE NOCASE")
        .bind(name)
        .fetch_one(&st.pool)
        .await?;
    Ok(Json(get_one(&st, &rights, id).await?))
}

pub async fn update(State(st): State<AppState>, rights: Rights, Path(id): Path<i64>, Json(i): Json<TagInput>) -> AppResult<Json<Tag>> {
    check_all_editable(&st, &rights, id).await?;
    let before = history::take(&st.pool, Kind::Tag, &[id]).await;
    if let Some(name) = i.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        sqlx::query("UPDATE tags SET name = ? WHERE id = ?").bind(name).bind(id).execute(&st.pool).await
            .map_err(|e| match &e {
                sqlx::Error::Database(d) if d.is_unique_violation() =>
                    AppError::new(StatusCode::CONFLICT, "Tag existiert bereits"),
                _ => e.into(),
            })?;
    }
    before.record(&st.pool).await;
    if let Some(c) = i.color {
        sqlx::query("UPDATE tags SET color = ? WHERE id = ?")
            .bind(Some(c).filter(|c| !c.is_empty())).bind(id).execute(&st.pool).await?;
    }
    let docs = db::docs_with_tag(&st.pool, id).await?;
    st.reindex(&docs).await?;
    Ok(Json(get_one(&st, &rights, id).await?))
}

pub async fn delete(State(st): State<AppState>, rights: Rights, Path(id): Path<i64>) -> AppResult<StatusCode> {
    check_all_editable(&st, &rights, id).await?;
    let docs = db::docs_with_tag(&st.pool, id).await?;
    let before = history::take(&st.pool, Kind::Document, &docs).await;
    let before_tag = history::take(&st.pool, Kind::Tag, &[id]).await;
    let n = sqlx::query("DELETE FROM tags WHERE id = ?").bind(id).execute(&st.pool).await?.rows_affected();
    if n == 0 {
        return Err(AppError::not_found());
    }
    before_tag.record(&st.pool).await;
    before.record(&st.pool).await;
    st.reindex(&docs).await?;
    Ok(StatusCode::NO_CONTENT)
}
