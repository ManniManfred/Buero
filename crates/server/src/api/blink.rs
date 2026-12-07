// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Einstellungen der Blink-Kameras und der Auslöser für Aufnahmen
//! (z. B. vom Handy: `POST /api/blink/trigger` mit eigenem Schlüssel).

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use rand::RngCore;
use serde::Deserialize;

use shared::{BlinkCodeInput, BlinkLoginInput, BlinkLoginResult, BlinkRecordInput, BlinkSettingsInput, BlinkStatus, BlinkTriggerKey};

use crate::auth::{constant_time_eq, hash_token};
use crate::blink;
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::util::now;

/// Präfix der Schlüssel für den Auslöser
const TOKEN_PREFIX: &str = "bcam_";

fn bad(e: anyhow::Error) -> AppError {
    AppError::bad_request(format!("{e:#}"))
}

pub async fn status(State(st): State<AppState>) -> AppResult<Json<BlinkStatus>> {
    type Row = (String, bool, i64, Option<i64>, String, bool, Option<i64>, Option<i64>, Option<String>);
    let (email, connected, duration_secs, collection_id, camera, has_trigger, trigger_created_at, last_trigger_at, last_error): Row =
        sqlx::query_as(
            "SELECT email, access_token IS NOT NULL, duration_secs, collection_id, camera, trigger_hash IS NOT NULL, \
             trigger_created_at, last_trigger_at, last_error FROM blink_settings WHERE id = 1",
        )
        .fetch_one(&st.pool)
        .await?;
    let mut error = last_error;
    let cameras = if connected {
        match blink::cameras(&st, true).await {
            Ok(c) => c,
            Err(e) => {
                error = Some(format!("{e:#}"));
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    Ok(Json(BlinkStatus {
        connected,
        email,
        cameras,
        duration_secs,
        collection_id,
        camera,
        has_trigger,
        trigger_created_at,
        last_trigger_at,
        last_error: error,
        recording: blink::recording(),
        ffmpeg: blink::ffmpeg_available(),
    }))
}

pub async fn update(State(st): State<AppState>, Json(i): Json<BlinkSettingsInput>) -> AppResult<StatusCode> {
    if let Some(d) = i.duration_secs {
        sqlx::query("UPDATE blink_settings SET duration_secs = ? WHERE id = 1")
            .bind(d.clamp(blink::MIN_SECS, blink::MAX_SECS))
            .execute(&st.pool)
            .await?;
    }
    if let Some(c) = i.collection_id {
        let c = Some(c).filter(|c| *c > 0);
        if let Some(id) = c {
            let exists: Option<i64> = sqlx::query_scalar("SELECT id FROM collections WHERE id = ?").bind(id).fetch_optional(&st.pool).await?;
            if exists.is_none() {
                return Err(AppError::bad_request("Sammlung gibt es nicht"));
            }
        }
        sqlx::query("UPDATE blink_settings SET collection_id = ? WHERE id = 1").bind(c).execute(&st.pool).await?;
    }
    if let Some(c) = i.camera {
        let c: String = c.trim().chars().take(200).collect();
        sqlx::query("UPDATE blink_settings SET camera = ? WHERE id = 1").bind(c).execute(&st.pool).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn login(State(st): State<AppState>, Json(i): Json<BlinkLoginInput>) -> AppResult<Json<BlinkLoginResult>> {
    let email = i.email.trim();
    if email.is_empty() || i.password.is_empty() {
        return Err(AppError::bad_request("E-Mail und Passwort angeben"));
    }
    let needs_code = blink::login(&st, email, &i.password).await.map_err(bad)?;
    Ok(Json(BlinkLoginResult { needs_code }))
}

pub async fn verify(State(st): State<AppState>, Json(i): Json<BlinkCodeInput>) -> AppResult<StatusCode> {
    if i.code.trim().is_empty() {
        return Err(AppError::bad_request("Code angeben"));
    }
    blink::verify(&st, &i.code).await.map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn logout(State(st): State<AppState>) -> AppResult<StatusCode> {
    blink::logout(&st).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Neuen Schlüssel für den Auslöser erzeugen (ersetzt den bisherigen)
pub async fn create_key(State(st): State<AppState>) -> AppResult<Json<BlinkTriggerKey>> {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let token = format!("{TOKEN_PREFIX}{}", hex::encode(bytes));
    sqlx::query("UPDATE blink_settings SET trigger_hash = ?, trigger_created_at = ? WHERE id = 1")
        .bind(hash_token(&token))
        .bind(now())
        .execute(&st.pool)
        .await?;
    Ok(Json(BlinkTriggerKey { token }))
}

pub async fn delete_key(State(st): State<AppState>) -> AppResult<StatusCode> {
    sqlx::query("UPDATE blink_settings SET trigger_hash = NULL, trigger_created_at = NULL WHERE id = 1").execute(&st.pool).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Aufnahme aus der Oberfläche starten
pub async fn record(State(st): State<AppState>, Json(i): Json<BlinkRecordInput>) -> AppResult<StatusCode> {
    check_ready(&st).await?;
    blink::start(st, i.camera, i.seconds);
    Ok(StatusCode::ACCEPTED)
}

async fn check_ready(st: &AppState) -> AppResult<()> {
    let connected: bool = sqlx::query_scalar("SELECT access_token IS NOT NULL FROM blink_settings WHERE id = 1").fetch_one(&st.pool).await?;
    if !connected {
        return Err(AppError::new(StatusCode::CONFLICT, blink::NOT_CONNECTED));
    }
    if !blink::ffmpeg_available() {
        return Err(AppError::new(StatusCode::SERVICE_UNAVAILABLE, "ffmpeg fehlt auf dem Server"));
    }
    Ok(())
}

#[derive(Deserialize, Default)]
pub struct TriggerQuery {
    /// Kameraname (sonst die Standard-Kamera aus den Einstellungen)
    #[serde(default, alias = "camera")]
    kamera: Option<String>,
    /// Länge in Sekunden (sonst die Einstellung)
    #[serde(default, alias = "seconds")]
    sekunden: Option<i64>,
}

/// Auslöser ohne Anmeldung, geprüft über den eigenen Schlüssel im
/// `Authorization`-Header (`Bearer bcam_…`). Antwortet sofort, die Aufnahme
/// läuft im Hintergrund.
pub async fn trigger(State(st): State<AppState>, headers: HeaderMap, Query(q): Query<TriggerQuery>) -> AppResult<(StatusCode, Json<serde_json::Value>)> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|t| t.starts_with(TOKEN_PREFIX));
    let stored: Option<String> = sqlx::query_scalar("SELECT trigger_hash FROM blink_settings WHERE id = 1").fetch_one(&st.pool).await?;
    let valid = match (token, stored) {
        (Some(t), Some(h)) => constant_time_eq(hash_token(t).as_bytes(), h.as_bytes()),
        _ => false,
    };
    if !valid {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        return Err(AppError::unauthorized());
    }
    sqlx::query("UPDATE blink_settings SET last_trigger_at = ? WHERE id = 1").bind(now()).execute(&st.pool).await?;
    check_ready(&st).await?;
    let camera = q.kamera.unwrap_or_default();
    tracing::info!("Blink-Auslöser: Aufnahme {}", if camera.is_empty() { "(Standard-Kamera)".to_string() } else { camera.clone() });
    blink::start(st, camera, q.sekunden);
    Ok((StatusCode::ACCEPTED, Json(serde_json::json!({ "ok": true, "message": "Aufnahme gestartet" }))))
}
