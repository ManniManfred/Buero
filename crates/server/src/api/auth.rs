// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use rand::RngCore;

use shared::{AuthStatus, FileKey, LoginRequest, LoginResponse, SignedLink};

use crate::auth::{constant_time_eq, hash_token, session_user, token_from_request, CurrentUser};
use crate::security;
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::util::now;

pub async fn status(State(st): State<AppState>, req: Request) -> Json<AuthStatus> {
    let required = st.config.password.is_some();
    let user = match token_from_request(&req) {
        Some(t) => session_user(&st, &t).await,
        None => (!required).then(CurrentUser::main),
    };
    let authenticated = user.is_some();
    let user = user.unwrap_or(CurrentUser { id: 0, name: String::new(), admin: false, scoped: false });
    Json(AuthStatus { auth_required: required, authenticated, user_id: user.id, user: user.name, admin: user.admin, scoped: user.scoped })
}

/// Nummer des Benutzers, wenn Name und Passwort stimmen und er nicht gesperrt ist
async fn check_user(st: &AppState, name: &str, password: String) -> AppResult<Option<i64>> {
    /// Unbekannter Name: Vergleich mit diesem Hash, damit die Antwortzeit ihn nicht verrät
    static NOBODY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let found: Option<(i64, String, bool)> =
        sqlx::query_as("SELECT id, password_hash, active FROM users WHERE name = ?").bind(name).fetch_optional(&st.pool).await?;
    let (id, hash, active) = match found {
        Some(f) => f,
        None => {
            let hash = tokio::task::spawn_blocking(|| NOBODY.get_or_init(|| security::hash_password("-")).clone()).await?;
            (0, hash, false)
        }
    };
    let ok = security::verify_password_async(password, hash).await;
    Ok((ok && active).then_some(id))
}

pub async fn login(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(r): Json<LoginRequest>,
) -> AppResult<Json<LoginResponse>> {
    let Some(pw) = &st.config.password else {
        return Ok(Json(LoginResponse { token: String::new() }));
    };
    // Passwort-Raten bremsen: Sperre pro Adresse nach mehreren Fehlversuchen
    let attempt = st.login_limit.begin(security::client_ip(peer, &headers))?;
    let name = r.username.trim();
    // Ohne Namen: Hauptanmeldung
    let user = if name.is_empty() {
        constant_time_eq(pw.as_bytes(), r.password.as_bytes()).then_some(None)
    } else {
        check_user(&st, name, r.password).await?.map(Some)
    };
    let Some(user) = user else {
        attempt.failed().await;
        let msg = if name.is_empty() { "Falsches Passwort" } else { "Name oder Passwort falsch" };
        return Err(AppError::new(StatusCode::UNAUTHORIZED, msg));
    };
    attempt.success();
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let token = hex::encode(bytes);
    let ts = now();
    sqlx::query("DELETE FROM sessions WHERE expires_at < ?").bind(ts).execute(&st.pool).await?;
    sqlx::query("INSERT INTO sessions (token_hash, created_at, expires_at, user_id) VALUES (?, ?, ?, ?)")
        .bind(hash_token(&token))
        .bind(ts)
        .bind(ts + st.config.session_days * 86400)
        .bind(user)
        .execute(&st.pool)
        .await?;
    if let Some(id) = user {
        sqlx::query("UPDATE users SET last_login = ? WHERE id = ?").bind(ts).bind(id).execute(&st.pool).await?;
    }
    Ok(Json(LoginResponse { token }))
}

pub async fn logout(State(st): State<AppState>, req: Request) -> AppResult<StatusCode> {
    if let Some(t) = token_from_request(&req) {
        let hash = hash_token(&t);
        sqlx::query("DELETE FROM sessions WHERE token_hash = ?").bind(&hash).execute(&st.pool).await?;
        sqlx::query("DELETE FROM push_devices WHERE session_hash = ?").bind(&hash).execute(&st.pool).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Verwalter: alle Anmeldungen beenden (auch diese) und alle Datei-Links ungültig
/// machen. Andere Benutzer beenden nur ihre eigenen Anmeldungen.
pub async fn logout_all(State(st): State<AppState>, Extension(me): Extension<CurrentUser>) -> AppResult<StatusCode> {
    if me.admin {
        security::logout_everywhere(&st).await?;
    } else {
        sqlx::query("DELETE FROM sessions WHERE user_id = ?").bind(me.id).execute(&st.pool).await?;
        sqlx::query("DELETE FROM push_devices WHERE user_id = ?").bind(me.id).execute(&st.pool).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Schlüssel für Datei-Links (Vorschau, Vorschaubilder, Download)
pub async fn file_key(State(st): State<AppState>, Extension(me): Extension<CurrentUser>) -> Json<FileKey> {
    Json(security::file_key(&st, me.id))
}

/// Fünf Minuten gültiger Link zum Herunterladen des Backups
pub async fn backup_link(State(st): State<AppState>) -> Json<SignedLink> {
    Json(SignedLink { path: security::signed_path(&st, "/api/admin/backup", 300) })
}
