// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Sicherung nach OneDrive: Einstellungen, Verbindung, Starten (siehe `crate::onedrive`).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use shared::{OneDriveBackup, OneDriveLogin, OneDriveRestoreInput, OneDriveSettingsInput, OneDriveStatus};

use crate::error::{AppError, AppResult};
use crate::onedrive;
use crate::state::AppState;

fn bad(e: anyhow::Error) -> AppError {
    AppError::bad_request(format!("{e:#}"))
}

pub async fn status(State(st): State<AppState>) -> AppResult<Json<OneDriveStatus>> {
    Ok(Json(onedrive::status(&st).await?))
}

pub async fn update(State(st): State<AppState>, Json(i): Json<OneDriveSettingsInput>) -> AppResult<Json<OneDriveStatus>> {
    onedrive::configure(&st, i).await.map_err(bad)?;
    status(State(st)).await
}

pub async fn connect(State(st): State<AppState>) -> AppResult<Json<OneDriveLogin>> {
    Ok(Json(onedrive::connect(&st).await.map_err(bad)?))
}

pub async fn disconnect(State(st): State<AppState>) -> AppResult<StatusCode> {
    onedrive::disconnect(&st).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn backups(State(st): State<AppState>) -> AppResult<Json<Vec<OneDriveBackup>>> {
    Ok(Json(onedrive::backups(&st).await.map_err(bad)?))
}

pub async fn backup(State(st): State<AppState>) -> AppResult<StatusCode> {
    onedrive::start_backup(&st).await.map_err(bad)?;
    Ok(StatusCode::ACCEPTED)
}

pub async fn restore(State(st): State<AppState>, Path(name): Path<String>, Json(i): Json<OneDriveRestoreInput>) -> AppResult<StatusCode> {
    onedrive::start_restore(&st, name, i.password).await.map_err(bad)?;
    Ok(StatusCode::ACCEPTED)
}
