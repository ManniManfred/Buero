// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Anmeldung: Hauptanmeldung mit dem Passwort aus `BUERO_PASSWORD` oder als
//! Benutzer mit Name und Passwort (Tabelle `users`, siehe `api::users`),
//! danach Bearer-Token im `Authorization`-Header. Dateien, die der Browser
//! direkt lädt (Vorschau, Vorschaubilder, Download), nutzen stattdessen
//! kurzlebige signierte Schlüssel (siehe `security`), damit das Sitzungs-Token
//! nie in einer URL – und damit in Protokollen oder im Verlauf – landet.

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use axum::Extension;
use sha2::{Digest, Sha256};

use crate::error::AppError;
use crate::state::AppState;
use crate::util::now;

/// Wer eine Anfrage stellt; steht hinter [`require_auth`] als `Extension` bereit
#[derive(Clone, Debug, PartialEq)]
pub struct CurrentUser {
    /// 0 = Hauptanmeldung (bzw. ohne `BUERO_PASSWORD` jeder)
    pub id: i64,
    /// Leer bei der Hauptanmeldung
    pub name: String,
    pub admin: bool,
    /// Nur ausgewählte Sammlungen (siehe `rights`); nie bei Verwaltern
    pub scoped: bool,
}

impl CurrentUser {
    pub fn main() -> Self {
        CurrentUser { id: 0, name: String::new(), admin: true, scoped: false }
    }
}

pub fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let ha = Sha256::digest(a);
    let hb = Sha256::digest(b);
    ha.iter().zip(hb.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn token_from_request(req: &Request) -> Option<String> {
    token_from_headers(req.headers())
}

/// Kennung der Anmeldung, über die eine Anfrage kommt (wie in `sessions`)
pub fn session_hash(headers: &HeaderMap) -> Option<String> {
    token_from_headers(headers).map(|t| hash_token(&t))
}

fn token_from_headers(headers: &HeaderMap) -> Option<String> {
    let v = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    v.strip_prefix("Bearer ").map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

/// Nicht gesperrter Benutzer; 0 = Hauptanmeldung
pub async fn active_user(state: &AppState, id: i64) -> Option<CurrentUser> {
    if id == 0 {
        return Some(CurrentUser::main());
    }
    let row: Option<(String, bool, bool)> = sqlx::query_as("SELECT name, admin, scoped AND NOT admin FROM users WHERE id = ? AND active")
        .bind(id)
        .fetch_optional(&state.pool)
        .await
        .ok()?;
    row.map(|(name, admin, scoped)| CurrentUser { id, name, admin, scoped })
}

/// Zu einem gültigen Sitzungs-Token gehörender Benutzer
pub async fn session_user(state: &AppState, token: &str) -> Option<CurrentUser> {
    if state.config.password.is_none() {
        return Some(CurrentUser::main());
    }
    let row: Option<(i64, Option<i64>)> = sqlx::query_as("SELECT expires_at, user_id FROM sessions WHERE token_hash = ?")
        .bind(hash_token(token))
        .fetch_optional(&state.pool)
        .await
        .ok()?;
    let (expires_at, user) = row?;
    if expires_at <= now() {
        return None;
    }
    active_user(state, user.unwrap_or(0)).await
}

pub async fn require_auth(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let by_session = match token_from_request(&req) {
        _ if state.config.password.is_none() => Some(CurrentUser::main()),
        Some(t) => session_user(&state, &t).await,
        None => None,
    };
    let user = match by_session {
        Some(u) => {
            state.remember_base(req.headers());
            u
        }
        None => {
            let id = crate::security::signed_access(&state, &req).ok_or_else(AppError::unauthorized)?;
            active_user(&state, id).await.ok_or_else(AppError::unauthorized)?
        }
    };
    let actor = crate::history::user_name(&user);
    req.extensions_mut().insert(user);
    Ok(crate::history::act_as(actor, next.run(req)).await)
}

/// Nur für Verwalter; läuft nach [`require_auth`]
pub async fn require_admin(Extension(user): Extension<CurrentUser>, req: Request, next: Next) -> Result<Response, AppError> {
    if !user.admin {
        return Err(AppError::new(StatusCode::FORBIDDEN, "Das dürfen nur Verwalter"));
    }
    Ok(next.run(req).await)
}
