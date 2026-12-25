// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Benutzerverwaltung (nur für Verwalter) und eigenes Passwort. Alle Benutzer
//! arbeiten mit demselben Bestand; Verwalter dürfen zusätzlich Einstellungen,
//! Sicherung und Benutzer ändern (siehe `admin` in [`super::router`]).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};

use shared::{PasswordChange, User, UserInput, MIN_PASSWORD_LEN};

use crate::auth::{hash_token, CurrentUser};
use crate::error::{AppError, AppResult};
use crate::security::{hash_password, verify_password_async};
use crate::state::AppState;
use crate::util::now;

type Row = (i64, String, bool, bool, i64, Option<i64>);

const SELECT: &str = "SELECT id, name, admin, active, created_at, last_login FROM users";

fn from_row((id, name, admin, active, created_at, last_login): Row) -> User {
    User { id, name, admin, active, created_at, last_login }
}

pub async fn list(State(st): State<AppState>) -> AppResult<Json<Vec<User>>> {
    let rows: Vec<Row> = sqlx::query_as(&format!("{SELECT} ORDER BY name")).fetch_all(&st.pool).await?;
    Ok(Json(rows.into_iter().map(from_row).collect()))
}

async fn get_one(st: &AppState, id: i64) -> AppResult<User> {
    let row: Option<Row> = sqlx::query_as(&format!("{SELECT} WHERE id = ?")).bind(id).fetch_optional(&st.pool).await?;
    row.map(from_row).ok_or_else(AppError::not_found)
}

fn clean_name(name: &str) -> AppResult<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::bad_request("Name fehlt"));
    }
    if name.chars().count() > 60 || name.chars().any(char::is_control) {
        return Err(AppError::bad_request("Der Name darf höchstens 60 Zeichen lang sein"));
    }
    Ok(name.to_string())
}

/// Länge prüfen und hashen (dauert absichtlich, daher nicht im Async-Thread)
async fn new_hash(password: String) -> AppResult<String> {
    if password.chars().count() < MIN_PASSWORD_LEN {
        return Err(AppError::bad_request(format!("Das Passwort braucht mindestens {MIN_PASSWORD_LEN} Zeichen")));
    }
    let hash = tokio::task::spawn_blocking(move || hash_password(&password)).await?;
    if hash.is_empty() {
        return Err(AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "Passwort konnte nicht gespeichert werden"));
    }
    Ok(hash)
}

fn name_taken(e: sqlx::Error) -> AppError {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => AppError::bad_request("Diesen Namen gibt es schon"),
        _ => e.into(),
    }
}

pub async fn create(State(st): State<AppState>, Json(i): Json<UserInput>) -> AppResult<Json<User>> {
    if st.config.password.is_none() {
        return Err(AppError::bad_request("Ohne BUERO_PASSWORD ist Büro ohne Anmeldung offen – Benutzer hätten keine Wirkung"));
    }
    let name = clean_name(i.name.as_deref().unwrap_or_default())?;
    let hash = new_hash(i.password.unwrap_or_default()).await?;
    let id: i64 = sqlx::query_scalar("INSERT INTO users (name, password_hash, admin, active, created_at) VALUES (?, ?, ?, ?, ?) RETURNING id")
        .bind(&name)
        .bind(hash)
        .bind(i.admin.unwrap_or(false))
        .bind(i.active.unwrap_or(true))
        .bind(now())
        .fetch_one(&st.pool)
        .await
        .map_err(name_taken)?;
    tracing::info!("Benutzer „{name}“ angelegt");
    Ok(Json(get_one(&st, id).await?))
}

/// Sich selbst aussperren geht nicht; die Hauptanmeldung bleibt ohnehin immer
fn not_self(me: &CurrentUser, id: i64) -> AppResult<()> {
    if me.id == id {
        return Err(AppError::bad_request("Das geht nicht mit dem eigenen Zugang"));
    }
    Ok(())
}

pub async fn update(
    State(st): State<AppState>,
    Extension(me): Extension<CurrentUser>,
    Path(id): Path<i64>,
    Json(i): Json<UserInput>,
) -> AppResult<Json<User>> {
    if i.admin == Some(false) || i.active == Some(false) || i.password.is_some() {
        not_self(&me, id)?;
    }
    let name = i.name.as_deref().map(clean_name).transpose()?;
    let hash = match i.password {
        Some(p) => Some(new_hash(p).await?),
        None => None,
    };
    let mut tx = st.pool.begin().await?;
    let n = sqlx::query(
        "UPDATE users SET name = IFNULL(?, name), password_hash = IFNULL(?, password_hash), admin = IFNULL(?, admin), \
         active = IFNULL(?, active) WHERE id = ?",
    )
    .bind(name)
    .bind(&hash)
    .bind(i.admin)
    .bind(i.active)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(name_taken)?
    .rows_affected();
    if n == 0 {
        return Err(AppError::not_found());
    }
    // Neues Passwort oder gesperrt: überall abmelden
    if hash.is_some() || i.active == Some(false) {
        sqlx::query("DELETE FROM sessions WHERE user_id = ?").bind(id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Json(get_one(&st, id).await?))
}

/// Löscht den Zugang samt Anmeldungen; Dokumente und Aufgaben bleiben
pub async fn delete(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    not_self(&me, id)?;
    let n = sqlx::query("DELETE FROM users WHERE id = ?").bind(id).execute(&st.pool).await?.rows_affected();
    if n == 0 {
        return Err(AppError::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Eigenes Passwort ändern; beendet die Anmeldungen auf anderen Geräten
pub async fn change_password(
    State(st): State<AppState>,
    Extension(me): Extension<CurrentUser>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    Json(i): Json<PasswordChange>,
) -> AppResult<StatusCode> {
    if me.id == 0 {
        return Err(AppError::bad_request("Das Passwort der Hauptanmeldung steht in BUERO_PASSWORD und wird dort geändert"));
    }
    let attempt = st.login_limit.begin(crate::security::client_ip(peer, &headers))?;
    let stored: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = ?").bind(me.id).fetch_one(&st.pool).await?;
    if !verify_password_async(i.current, stored).await {
        attempt.failed().await;
        return Err(AppError::bad_request("Das bisherige Passwort stimmt nicht"));
    }
    attempt.success();
    let hash = new_hash(i.new).await?;
    let token = headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    let mut tx = st.pool.begin().await?;
    sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?").bind(hash).bind(me.id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM sessions WHERE user_id = ? AND token_hash <> ?")
        .bind(me.id)
        .bind(hash_token(token.unwrap_or_default().trim()))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{cleanup_test_state, test_state};
    use axum::body::Body;
    use axum::http::Request;
    use serde_json::{json, Value};
    use std::net::SocketAddr;
    use tower::ServiceExt;

    async fn call(app: &axum::Router, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if !token.is_empty() {
            req = req.header("authorization", format!("Bearer {token}"));
        }
        let mut req = req.body(Body::from(body.to_string())).unwrap();
        req.extensions_mut().insert(axum::extract::ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1))));
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn login(app: &axum::Router, name: &str, password: &str) -> Option<String> {
        let (s, v) = call(app, "POST", "/api/auth/login", "", json!({ "username": name, "password": password })).await;
        s.is_success().then(|| v["token"].as_str().unwrap().to_string())
    }

    #[tokio::test]
    async fn logins_and_rights() {
        let (st, _rx) = test_state_with_password().await;
        let app = crate::api::router(st.clone());
        // Ohne Namen wie bisher (ältere Clients schicken das Feld gar nicht)
        let (s, v) = call(&app, "POST", "/api/auth/login", "", json!({ "password": "haupt" })).await;
        assert_eq!(s, StatusCode::OK);
        let main = v["token"].as_str().unwrap().to_string();

        let (s, _) = call(&app, "POST", "/api/users", &main, json!({ "name": "Anna", "password": "kurz" })).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, anna) = call(&app, "POST", "/api/users", &main, json!({ "name": " Anna ", "password": "geheim-anna" })).await;
        assert_eq!((s, anna["name"].as_str()), (StatusCode::OK, Some("Anna")));
        assert!(anna.get("password_hash").is_none());
        let (s, _) = call(&app, "POST", "/api/users", &main, json!({ "name": "anna", "password": "geheim-anna" })).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let path = format!("/api/users/{}", anna["id"]);

        // Weder Hauptpasswort mit Namen noch Benutzerpasswort ohne Namen
        assert!(login(&app, "Anna", "haupt").await.is_none());
        assert!(login(&app, "", "geheim-anna").await.is_none());
        let t = login(&app, "anna", "geheim-anna").await.unwrap();
        let (_, me) = call(&app, "GET", "/api/auth/status", &t, Value::Null).await;
        assert_eq!((me["authenticated"].as_bool(), me["admin"].as_bool(), me["user"].as_str()), (Some(true), Some(false), Some("Anna")));

        // Mit dem Bestand arbeiten ja, verwalten nein
        for p in ["/api/documents", "/api/collections", "/api/todos", "/api/farm", "/api/dashboard"] {
            assert_eq!(call(&app, "GET", p, &t, Value::Null).await.0, StatusCode::OK, "{p}");
        }
        for (m, p) in [
            ("GET", "/api/users"), ("POST", "/api/users"), ("PATCH", path.as_str()), ("DELETE", path.as_str()),
            ("GET", "/api/admin/backup"), ("POST", "/api/admin/backup-link"), ("POST", "/api/admin/restore"), ("POST", "/api/admin/reindex"),
            ("GET", "/api/mcp/tokens"), ("POST", "/api/mcp/tokens"), ("GET", "/api/mail/accounts"), ("GET", "/api/onedrive"),
            ("GET", "/api/blink"), ("PUT", "/api/branding"), ("GET", "/api/farm/hit"), ("PUT", "/api/farm/enabled"),
        ] {
            assert_eq!(call(&app, m, p, &t, json!({})).await.0, StatusCode::FORBIDDEN, "{m} {p}");
            assert_eq!(call(&app, m, p, "", json!({})).await.0, StatusCode::UNAUTHORIZED, "{m} {p}");
        }

        // „Überall abmelden“ beendet nur die eigenen Anmeldungen
        call(&app, "POST", "/api/auth/logout-all", &t, Value::Null).await;
        assert_eq!(call(&app, "GET", "/api/tags", &t, Value::Null).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&app, "GET", "/api/tags", &main, Value::Null).await.0, StatusCode::OK);

        // Eigenes Passwort: andere Anmeldungen enden, diese bleibt
        let (a, b) = (login(&app, "Anna", "geheim-anna").await.unwrap(), login(&app, "Anna", "geheim-anna").await.unwrap());
        let (s, _) = call(&app, "POST", "/api/auth/password", &a, json!({ "current": "falsch", "new": "neues-passwort" })).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _) = call(&app, "POST", "/api/auth/password", &a, json!({ "current": "geheim-anna", "new": "neues-passwort" })).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "GET", "/api/tags", &a, Value::Null).await.0, StatusCode::OK);
        assert_eq!(call(&app, "GET", "/api/tags", &b, Value::Null).await.0, StatusCode::UNAUTHORIZED);

        // Sperren beendet Anmeldung und Datei-Schlüssel sofort
        let (_, key) = call(&app, "GET", "/api/auth/file-key", &a, Value::Null).await;
        let file = format!("/api/documents/1/file?fk={}", key["key"].as_str().unwrap());
        assert_eq!(call(&app, "GET", &file, "", Value::Null).await.0, StatusCode::NOT_FOUND);
        // Der Schlüssel gilt nicht für andere Benutzer
        let forged = file.replacen(&format!(".{}.", anna["id"]), ".0.", 1);
        assert_ne!(forged, file);
        assert_eq!(call(&app, "GET", &forged, "", Value::Null).await.0, StatusCode::UNAUTHORIZED);
        let (s, _) = call(&app, "PATCH", &path, &main, json!({ "active": false })).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(call(&app, "GET", "/api/tags", &a, Value::Null).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&app, "GET", &file, "", Value::Null).await.0, StatusCode::UNAUTHORIZED);
        assert!(login(&app, "Anna", "neues-passwort").await.is_none());

        // Verwalter: darf alles, sich aber nicht selbst entfernen
        call(&app, "PATCH", &path, &main, json!({ "active": true, "admin": true })).await;
        let a = login(&app, "Anna", "neues-passwort").await.unwrap();
        assert_eq!(call(&app, "GET", "/api/users", &a, Value::Null).await.0, StatusCode::OK);
        assert_eq!(call(&app, "DELETE", &path, &a, Value::Null).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&app, "PATCH", &path, &a, json!({ "admin": false })).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&app, "DELETE", &path, &main, Value::Null).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "GET", "/api/users", &a, Value::Null).await.0, StatusCode::UNAUTHORIZED);
        cleanup_test_state(&st);
    }

    async fn test_state_with_password() -> (AppState, tokio::sync::mpsc::UnboundedReceiver<i64>) {
        let (mut st, rx) = test_state().await;
        std::sync::Arc::get_mut(&mut st.inner).unwrap().config.password = Some("haupt".into());
        (st, rx)
    }
}
