// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Blink-Kameras: Einstellungen, Auslöser für Aufnahmen (z. B. vom Handy:
//! `POST /api/blink/trigger` mit eigenem Schlüssel) und die Schnittstelle für
//! den Kamera-Helfer im Heimnetz (`/api/blink/helper/…`, eigener Schlüssel).

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use futures_util::StreamExt;
use rand::RngCore;
use serde::Deserialize;
use tokio::io::AsyncWriteExt;

use shared::{BlinkCamera, BlinkRecordInput, BlinkSettingsInput, BlinkStatus, BlinkTriggerKey};

use crate::auth::{constant_time_eq, hash_token};
use crate::blink;
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::util::now;

/// Präfix der Schlüssel für den Auslöser
const TRIGGER_PREFIX: &str = "bcam_";
/// Präfix der Schlüssel für den Helfer
const HELPER_PREFIX: &str = "bhelp_";

/// Längste Wartezeit einer Abfrage des Helfers
const MAX_POLL_SECS: u64 = 25;

pub async fn status(State(st): State<AppState>) -> AppResult<Json<BlinkStatus>> {
    type Row = (i64, Option<i64>, String, bool, Option<i64>, Option<i64>, Option<String>, bool, Option<i64>, Option<i64>, Option<String>, String);
    let (
        duration_secs,
        collection_id,
        camera,
        has_trigger,
        trigger_created_at,
        last_trigger_at,
        last_error,
        has_helper_key,
        helper_created_at,
        helper_seen_at,
        helper_version,
        cameras,
    ): Row = sqlx::query_as(
        "SELECT duration_secs, collection_id, camera, trigger_hash IS NOT NULL, trigger_created_at, last_trigger_at, last_error, \
         helper_hash IS NOT NULL, helper_created_at, helper_seen_at, helper_version, helper_cameras FROM blink_settings WHERE id = 1",
    )
    .fetch_one(&st.pool)
    .await?;
    Ok(Json(BlinkStatus {
        helper_online: blink::is_online(helper_seen_at),
        helper_seen_at,
        helper_version,
        has_helper_key,
        helper_created_at,
        cameras: serde_json::from_str(&cameras).unwrap_or_default(),
        duration_secs,
        collection_id,
        camera,
        has_trigger,
        trigger_created_at,
        last_trigger_at,
        last_error,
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

pub(super) fn new_token(prefix: &str) -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    format!("{prefix}{}", hex::encode(bytes))
}

/// Neuen Schlüssel für den Auslöser erzeugen (ersetzt den bisherigen)
pub async fn create_key(State(st): State<AppState>) -> AppResult<Json<BlinkTriggerKey>> {
    let token = new_token(TRIGGER_PREFIX);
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

/// Neuen Schlüssel für den Helfer erzeugen (ersetzt den bisherigen)
pub async fn create_helper_key(State(st): State<AppState>) -> AppResult<Json<BlinkTriggerKey>> {
    let token = new_token(HELPER_PREFIX);
    sqlx::query("UPDATE blink_settings SET helper_hash = ?, helper_created_at = ?, helper_seen_at = NULL WHERE id = 1")
        .bind(hash_token(&token))
        .bind(now())
        .execute(&st.pool)
        .await?;
    Ok(Json(BlinkTriggerKey { token }))
}

pub async fn delete_helper_key(State(st): State<AppState>) -> AppResult<StatusCode> {
    sqlx::query("UPDATE blink_settings SET helper_hash = NULL, helper_created_at = NULL, helper_seen_at = NULL WHERE id = 1")
        .execute(&st.pool)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Aufnahme anfordern; Fehler passend zur Ursache
async fn request(st: &AppState, camera: &str, seconds: Option<i64>) -> AppResult<Vec<String>> {
    if !blink::ffmpeg_available() {
        return Err(AppError::new(StatusCode::SERVICE_UNAVAILABLE, "ffmpeg fehlt auf dem Server"));
    }
    blink::request(st, camera, seconds).await.map_err(|e| {
        let msg = format!("{e:#}");
        if msg == blink::NO_HELPER {
            AppError::new(StatusCode::SERVICE_UNAVAILABLE, msg)
        } else {
            AppError::bad_request(msg)
        }
    })
}

/// Aufnahme aus der Oberfläche starten
pub async fn record(State(st): State<AppState>, Json(i): Json<BlinkRecordInput>) -> AppResult<StatusCode> {
    request(&st, &i.camera, i.seconds).await?;
    Ok(StatusCode::ACCEPTED)
}

/// Schlüssel aus `Authorization: Bearer …` gegen den gespeicherten Hash prüfen.
/// Bei falschem Schlüssel kurz warten (bremst Rateversuche).
async fn check_key(st: &AppState, headers: &HeaderMap, prefix: &str, column: &str) -> AppResult<()> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|t| t.starts_with(prefix));
    let stored: Option<String> = sqlx::query_scalar(&format!("SELECT {column} FROM blink_settings WHERE id = 1")).fetch_one(&st.pool).await?;
    let valid = match (token, stored) {
        (Some(t), Some(h)) => constant_time_eq(hash_token(t).as_bytes(), h.as_bytes()),
        _ => false,
    };
    if !valid {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        return Err(AppError::unauthorized());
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
/// `Authorization`-Header (`Bearer bcam_…`). Antwortet sofort, der Helfer
/// nimmt im Hintergrund auf.
pub async fn trigger(State(st): State<AppState>, headers: HeaderMap, Query(q): Query<TriggerQuery>) -> AppResult<(StatusCode, Json<serde_json::Value>)> {
    check_key(&st, &headers, TRIGGER_PREFIX, "trigger_hash").await?;
    sqlx::query("UPDATE blink_settings SET last_trigger_at = ? WHERE id = 1").bind(now()).execute(&st.pool).await?;
    let camera = q.kamera.unwrap_or_default();
    let names = request(&st, &camera, q.sekunden).await?;
    tracing::info!("Blink-Auslöser: Aufnahme {}", if names.is_empty() { "(läuft schon)".to_string() } else { names.join(", ") });
    let message = if names.is_empty() { "Aufnahme läuft bereits" } else { "Aufnahme gestartet" };
    Ok((StatusCode::ACCEPTED, Json(serde_json::json!({ "ok": true, "message": message, "kameras": names }))))
}

/// Meldung des Helfers bei jeder Abfrage
#[derive(Deserialize, Default)]
pub struct HelperPoll {
    #[serde(default)]
    version: Option<String>,
    /// Kameras im Blink-Konto (weglassen = unverändert)
    #[serde(default)]
    cameras: Option<Vec<BlinkCamera>>,
    /// Wartezeit in Sekunden (höchstens 25)
    #[serde(default)]
    wait: Option<u64>,
}

/// Lange Abfrage des Helfers: wartet bis zu `wait` Sekunden auf Aufträge
pub async fn helper_poll(State(st): State<AppState>, headers: HeaderMap, Json(i): Json<HelperPoll>) -> AppResult<Json<serde_json::Value>> {
    check_key(&st, &headers, HELPER_PREFIX, "helper_hash").await?;
    blink::helper_seen(&st, i.version, i.cameras).await.map_err(|e| AppError::bad_request(format!("{e:#}")))?;
    let wait = i.wait.unwrap_or(MAX_POLL_SECS).min(MAX_POLL_SECS);
    let jobs = blink::take_jobs(std::time::Duration::from_secs(wait)).await;
    Ok(Json(serde_json::json!({ "jobs": jobs })))
}

#[derive(Deserialize)]
pub struct UploadQuery {
    job: u64,
}

/// Video eines Auftrags hochladen (roher MPEG-TS-Strom im Rumpf)
pub async fn helper_upload(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<UploadQuery>,
    body: Body,
) -> AppResult<(StatusCode, Json<serde_json::Value>)> {
    check_key(&st, &headers, HELPER_PREFIX, "helper_hash").await?;
    let path = st.storage.tmp_dir().join(format!("blink-{:016x}.ts", rand::random::<u64>()));
    let written: Result<usize, String> = async {
        let mut file = tokio::fs::File::create(&path).await.map_err(|e| e.to_string())?;
        let mut stream = body.into_data_stream();
        let mut size = 0usize;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| format!("Übertragung abgebrochen: {e}"))?;
            size += chunk.len();
            if size > st.config.max_upload_bytes {
                return Err("Video ist zu groß".into());
            }
            file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        }
        file.flush().await.map_err(|e| e.to_string())?;
        Ok(size)
    }
    .await;
    if let Err(e) = written {
        let _ = tokio::fs::remove_file(&path).await;
        blink::helper_error(&st, Some(q.job), &e).await;
        return Err(AppError::bad_request(e));
    }
    let _ = blink::helper_seen(&st, None, None).await;
    let id = blink::upload(&st, q.job, &path).await.map_err(|e| AppError::bad_request(format!("{e:#}")))?;
    Ok((StatusCode::CREATED, Json(serde_json::json!({ "document_id": id }))))
}

#[derive(Deserialize)]
pub struct HelperErrorInput {
    #[serde(default)]
    job: Option<u64>,
    message: String,
}

/// Fehler des Helfers (z. B. Kamera nicht erreichbar)
pub async fn helper_error(State(st): State<AppState>, headers: HeaderMap, Json(i): Json<HelperErrorInput>) -> AppResult<StatusCode> {
    check_key(&st, &headers, HELPER_PREFIX, "helper_hash").await?;
    blink::helper_error(&st, i.job, &i.message).await;
    Ok(StatusCode::NO_CONTENT)
}
