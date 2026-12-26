// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Projekte, denen Arbeitszeiten zugeordnet werden. Alle Benutzer sehen und wählen sie,
//! anlegen, ändern und löschen dürfen nur Verwalter; nur sie sehen auch die Summen.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use shared::{Project, ProjectInput};

use crate::auth::CurrentUser;
use crate::error::{AppError, AppResult};
use crate::history::{self, Kind};
use crate::state::AppState;
use crate::util::now;

pub async fn list(State(st): State<AppState>, Extension(me): Extension<CurrentUser>) -> AppResult<Json<Vec<Project>>> {
    let rows: Vec<(i64, String, bool, i64)> = sqlx::query_as(
        "SELECT p.id, p.name, p.archived, \
             COALESCE((SELECT SUM(end_min - start_min - pause_min) FROM work_times WHERE project_id = p.id AND end_min IS NOT NULL), 0) \
         FROM projects p ORDER BY p.archived, p.name COLLATE NOCASE, p.id",
    )
    .fetch_all(&st.pool)
    .await?;
    let project = |(id, name, archived, minutes)| Project { id, data: ProjectInput { name, archived }, minutes: if me.admin { minutes } else { 0 } };
    Ok(Json(rows.into_iter().map(project).collect()))
}

/// `id`: vorhandenes ändern
async fn save(st: &AppState, id: Option<i64>, i: ProjectInput) -> AppResult<i64> {
    let name = i.name.trim();
    if name.is_empty() {
        return Err(AppError::bad_request("Das Projekt braucht einen Namen"));
    }
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let taken: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM projects WHERE name = ? AND id IS NOT ?)").bind(name).bind(id).fetch_one(&mut *tx).await?;
    if taken {
        return Err(AppError::bad_request("Ein Projekt mit diesem Namen gibt es schon"));
    }
    let sql = if id.is_some() {
        "UPDATE projects SET name = ?1, archived = ?2 WHERE id = ?3 RETURNING id"
    } else {
        "INSERT INTO projects (name, archived, created_at) VALUES (?1, ?2, ?3) RETURNING id"
    };
    let found: Option<i64> = sqlx::query_scalar(sql).bind(name).bind(i.archived).bind(id.unwrap_or_else(now)).fetch_optional(&mut *tx).await?;
    let found = found.ok_or_else(AppError::not_found)?;
    tx.commit().await?;
    Ok(found)
}

pub async fn create(State(st): State<AppState>, Json(i): Json<ProjectInput>) -> AppResult<Json<i64>> {
    let id = save(&st, None, i).await?;
    history::event(&st.pool, Kind::Project, &[id], "created", None).await;
    Ok(Json(id))
}

pub async fn update(State(st): State<AppState>, Path(id): Path<i64>, Json(i): Json<ProjectInput>) -> AppResult<StatusCode> {
    let before = history::take(&st.pool, Kind::Project, &[id]).await;
    save(&st, Some(id), i).await?;
    before.record(&st.pool).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Nur ohne Zeiten: Sonst ginge die Zuordnung verloren
pub async fn delete(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let before = history::take(&st.pool, Kind::Project, &[id]).await;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let used: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM work_times WHERE project_id = ?)").bind(id).fetch_one(&mut *tx).await?;
    if used {
        return Err(AppError::bad_request("Dem Projekt sind Arbeitszeiten zugeordnet. Schließe es stattdessen ab."));
    }
    let n = sqlx::query("DELETE FROM projects WHERE id = ?").bind(id).execute(&mut *tx).await?.rows_affected();
    if n == 0 {
        return Err(AppError::not_found());
    }
    tx.commit().await?;
    before.record(&st.pool).await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use crate::api::users::tests::{call, login, test_state_with_password};
    use crate::state::cleanup_test_state;
    use axum::http::StatusCode;
    use serde_json::{json, Value};

    #[tokio::test]
    async fn assign_and_manage() {
        const BAD: StatusCode = StatusCode::BAD_REQUEST;
        let (st, _rx) = test_state_with_password().await;
        let app = crate::api::router(st.clone());
        let main = login(&app, "", "haupt").await.unwrap();
        call(&app, "POST", "/api/users", &main, json!({ "name": "anna", "password": "geheim-anna" })).await;
        let anna = login(&app, "anna", "geheim-anna").await.unwrap();

        for bad in [" ", ""] {
            assert_eq!(call(&app, "POST", "/api/projects", &main, json!({ "name": bad })).await.0, BAD);
        }
        let (_, stall) = call(&app, "POST", "/api/projects", &main, json!({ "name": " Stallbau " })).await;
        let (_, leer) = call(&app, "POST", "/api/projects", &main, json!({ "name": "Leer" })).await;
        assert_eq!(call(&app, "POST", "/api/projects", &main, json!({ "name": "stallbau" })).await.0, BAD);
        let one = format!("/api/projects/{stall}");
        for (m, p) in [("POST", "/api/projects"), ("PUT", one.as_str()), ("DELETE", one.as_str())] {
            assert_eq!(call(&app, m, p, &anna, json!({ "name": "x" })).await.0, StatusCode::FORBIDDEN, "{m}");
        }

        // Zuordnen: beim Eintragen, Ändern und Kommen
        let entry = |project: Value| json!({ "date": "2026-02-02", "start": 480, "end": 600, "project_id": project });
        assert_eq!(call(&app, "POST", "/api/work-times", &anna, entry(json!(99))).await.0, BAD);
        let (_, id) = call(&app, "POST", "/api/work-times", &anna, entry(Value::Null)).await;
        assert_eq!(call(&app, "PUT", &format!("/api/work-times/{id}"), &anna, entry(stall.clone())).await.0, StatusCode::NO_CONTENT);
        let (_, v) = call(&app, "GET", "/api/work-times?month=2026-02", &anna, Value::Null).await;
        assert_eq!((v["entries"][0]["project"].as_str(), &v["entries"][0]["project_id"]), (Some("Stallbau"), &stall));
        assert_eq!(call(&app, "POST", "/api/work-times/start", &anna, json!({ "project_id": 99 })).await.0, BAD);
        assert_eq!(call(&app, "POST", "/api/work-times/start", &anna, json!({ "project_id": stall })).await.0, StatusCode::OK);
        assert_eq!(call(&app, "GET", "/api/work-times/running", &anna, Value::Null).await.1["project"], "Stallbau");

        // Summen nur für Verwalter, ohne Laufendes
        let sum = |v: Value| v.as_array().unwrap().iter().find(|p| p["id"] == stall).unwrap()["minutes"].as_i64();
        assert_eq!(sum(call(&app, "GET", "/api/projects", &main, Value::Null).await.1), Some(120));
        assert_eq!(sum(call(&app, "GET", "/api/projects", &anna, Value::Null).await.1), Some(0));

        // Mit Zeiten nur abschließen, sonst löschen
        assert_eq!(call(&app, "DELETE", &one, &main, Value::Null).await.0, BAD);
        assert_eq!(call(&app, "PUT", &one, &main, json!({ "name": "Stall", "archived": true })).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "DELETE", &format!("/api/projects/{leer}"), &main, Value::Null).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "PUT", "/api/projects/99", &main, json!({ "name": "x" })).await.0, StatusCode::NOT_FOUND);
        let (_, v) = call(&app, "GET", "/api/projects", &main, Value::Null).await;
        assert_eq!((v.as_array().unwrap().len(), &v[0]["archived"], &v[0]["name"]), (1, &json!(true), &json!("Stall")));

        let fields = |v: Value| v["items"].as_array().unwrap().iter().map(|c| c["field"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let f = fields(call(&app, "GET", "/api/history?kind=project", &main, Value::Null).await.1);
        for x in ["created", "name", "archived", "deleted"] {
            assert!(f.iter().any(|y| y == x), "{x}: {f:?}");
        }
        assert!(fields(call(&app, "GET", "/api/history?kind=work_time", &main, Value::Null).await.1).contains(&"project".to_string()));
        cleanup_test_state(&st);
    }
}
