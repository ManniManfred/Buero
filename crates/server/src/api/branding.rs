// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Eigener Titel und eigenes Logo der Oberfläche (statt „Büro“ und Ordner-Symbol).
//!
//! Lesen ist ohne Anmeldung möglich (Anmeldeseite, Freigabeseiten), ändern nur angemeldet.
//! Das Logo liegt in der Datenbank (PNG, JPEG, WebP, GIF oder SVG, höchstens 512 KB).

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use shared::{Branding, BrandingInput};

use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::util::now;

/// Größtes Logo in Bytes
pub const MAX_LOGO: usize = 512 * 1024;
/// Längster Titel in Zeichen
const MAX_TITLE: usize = 60;

pub async fn get(State(st): State<AppState>) -> AppResult<Json<Branding>> {
    let (title, has_logo, updated_at): (Option<String>, bool, i64) =
        sqlx::query_as("SELECT title, logo IS NOT NULL, updated_at FROM branding WHERE id = 1")
            .fetch_optional(&st.pool)
            .await?
            .unwrap_or((None, false, 0));
    Ok(Json(Branding { title, logo: has_logo.then_some(updated_at) }))
}

pub async fn set(State(st): State<AppState>, Json(i): Json<BrandingInput>) -> AppResult<Json<Branding>> {
    let title = i.title.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
    if title.as_ref().is_some_and(|t| t.chars().count() > MAX_TITLE) {
        return Err(AppError::bad_request(format!("Der Titel darf höchstens {MAX_TITLE} Zeichen lang sein")));
    }
    sqlx::query("UPDATE branding SET title = ?, updated_at = ? WHERE id = 1")
        .bind(title)
        .bind(now())
        .execute(&st.pool)
        .await?;
    get(State(st)).await
}

/// Bildformat am Inhalt erkennen (nicht am angegebenen Typ)
fn image_mime(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if b.len() > 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    let head = String::from_utf8_lossy(&b[..b.len().min(1024)]).to_ascii_lowercase();
    let head = head.trim_start_matches('\u{feff}').trim_start();
    if (head.starts_with("<svg") || head.starts_with("<?xml") || head.starts_with("<!--")) && head.contains("<svg") {
        return Some("image/svg+xml");
    }
    None
}

pub async fn set_logo(State(st): State<AppState>, body: Bytes) -> AppResult<Json<Branding>> {
    if body.is_empty() {
        return Err(AppError::bad_request("Keine Datei"));
    }
    if body.len() > MAX_LOGO {
        return Err(AppError::bad_request("Das Logo darf höchstens 512 KB groß sein"));
    }
    let mime = image_mime(&body).ok_or_else(|| AppError::bad_request("Als Logo gehen PNG, JPEG, WebP, GIF oder SVG"))?;
    sqlx::query("UPDATE branding SET logo = ?, logo_mime = ?, updated_at = ? WHERE id = 1")
        .bind(body.to_vec())
        .bind(mime)
        .bind(now())
        .execute(&st.pool)
        .await?;
    get(State(st)).await
}

pub async fn delete_logo(State(st): State<AppState>) -> AppResult<Json<Branding>> {
    sqlx::query("UPDATE branding SET logo = NULL, logo_mime = NULL, updated_at = ? WHERE id = 1")
        .bind(now())
        .execute(&st.pool)
        .await?;
    get(State(st)).await
}

pub async fn logo(State(st): State<AppState>) -> AppResult<Response> {
    let row: Option<(Option<Vec<u8>>, Option<String>)> =
        sqlx::query_as("SELECT logo, logo_mime FROM branding WHERE id = 1").fetch_optional(&st.pool).await?;
    let Some((Some(bytes), Some(mime))) = row else { return Err(AppError::not_found()) };
    let mut res = (StatusCode::OK, bytes).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(&mime).unwrap_or(HeaderValue::from_static("image/png")));
    // Die Adresse enthält den Stand (?v=…), daher lange zwischenspeichern
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
    // SVG direkt geöffnet: keine Skripte
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"));
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(image_mime(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(image_mime(b"  <?xml version=\"1.0\"?><svg xmlns=\"\"></svg>"), Some("image/svg+xml"));
        assert_eq!(image_mime(b"<svg></svg>"), Some("image/svg+xml"));
        assert_eq!(image_mime(b"<html><script>"), None);
        assert_eq!(image_mime(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
    }
}
