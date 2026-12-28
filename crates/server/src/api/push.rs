// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Push-Benachrichtigungen: Geräte an- und abmelden, Probe-Nachricht.
//! Dazu das Web-App-Manifest, mit dem sich die Oberfläche als App installieren lässt.

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use shared::{PushDevice, PushDeviceInput, PushEndpoint, PushStatus};

use crate::auth::CurrentUser;
use crate::error::{AppError, AppResult};
use crate::push;
use crate::state::AppState;
use crate::util::now;

/// Nur die eigenen Geräte
pub async fn status(State(st): State<AppState>, Extension(me): Extension<CurrentUser>) -> AppResult<Json<PushStatus>> {
    let devices = sqlx::query_as::<_, (String, i64, Option<i64>, Option<String>)>(
        "SELECT name, created_at, last_sent_at, last_error FROM push_devices WHERE IFNULL(user_id, 0) = ? ORDER BY created_at",
    )
    .bind(me.id)
    .fetch_all(&st.pool)
    .await?
    .into_iter()
    .map(|(name, created_at, last_sent_at, last_error)| PushDevice { name, created_at, last_sent_at, last_error })
    .collect();
    let public_key = push::public_key(&st).await?;
    Ok(Json(PushStatus { public_key, devices }))
}

/// Gerät anmelden bzw. seine Einstellungen ändern (gleiche Adresse = gleiches Gerät)
pub async fn register(
    State(st): State<AppState>,
    Extension(me): Extension<CurrentUser>,
    headers: HeaderMap,
    Json(i): Json<PushDeviceInput>,
) -> AppResult<StatusCode> {
    let valid = reqwest::Url::parse(&i.endpoint).is_ok_and(|u| u.scheme() == "https" && u.host_str().is_some());
    if !valid || i.endpoint.len() > 2000 || push::check_keys(&i.p256dh, &i.auth).is_err() {
        return Err(AppError::bad_request("Ungültige Anmeldung für Benachrichtigungen"));
    }
    sqlx::query(
        "INSERT INTO push_devices (endpoint, p256dh, auth, name, session_hash, blink, backup, documents, documents_in, todos, work, created_at, user_id) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULLIF(?, 0)) ON CONFLICT (endpoint) DO UPDATE SET p256dh = excluded.p256dh, auth = excluded.auth, \
         name = excluded.name, session_hash = excluded.session_hash, blink = excluded.blink, backup = excluded.backup, documents = excluded.documents, \
         documents_in = excluded.documents_in, todos = excluded.todos, work = excluded.work, user_id = excluded.user_id",
    )
    .bind(&i.endpoint)
    .bind(&i.p256dh)
    .bind(&i.auth)
    .bind(i.name.trim().chars().take(100).collect::<String>())
    .bind(crate::auth::session_hash(&headers).unwrap_or_default())
    .bind(i.events.blink)
    .bind(i.events.backup)
    .bind(i.events.documents)
    .bind(i.events.documents_in.map(|v| serde_json::json!(v).to_string()))
    .bind(i.events.todos)
    .bind(i.events.work)
    .bind(now())
    .bind(me.id)
    .execute(&st.pool)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn unregister(State(st): State<AppState>, Json(i): Json<PushEndpoint>) -> AppResult<StatusCode> {
    sqlx::query("DELETE FROM push_devices WHERE endpoint = ?").bind(&i.endpoint).execute(&st.pool).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize)]
pub struct TodoAction {
    /// Aus der Benachrichtigung
    key: String,
    /// `done` oder `later`
    action: String,
}

/// Knopf in der Erinnerung an eine Aufgabe (ohne Anmeldung, geprüft über ihren Schlüssel)
pub async fn todo_action(State(st): State<AppState>, Json(i): Json<TodoAction>) -> AppResult<StatusCode> {
    let Some((user, todo)) = push::check_action(&st, &i.key).await? else {
        return Err(AppError::new(StatusCode::FORBIDDEN, "Diese Benachrichtigung gilt nicht mehr"));
    };
    crate::history::act_as(crate::history::user_name(&user), async {
        match i.action.as_str() {
            "done" => super::todos::finish(&st, user, todo).await,
            "later" => super::todos::snooze(&st, &user, todo).await,
            _ => Err(AppError::bad_request("Unbekannte Aktion")),
        }
    })
    .await
}

pub async fn test(State(st): State<AppState>, Json(i): Json<PushEndpoint>) -> AppResult<StatusCode> {
    push::test(&st, &i.endpoint).await.map_err(|e| AppError::bad_request(format!("{e:#}")))?;
    Ok(StatusCode::NO_CONTENT)
}

/// Web-App-Manifest mit dem eigenen Titel (Einstellungen → Erscheinungsbild)
pub async fn manifest(State(st): State<AppState>) -> AppResult<Response> {
    let title: Option<String> = sqlx::query_scalar("SELECT title FROM branding WHERE id = 1").fetch_optional(&st.pool).await?.flatten();
    let name = title.unwrap_or_else(|| "Büro".into());
    let icon = |file: &str, size: &str, purpose: &str| {
        serde_json::json!({ "src": format!("/icons/{file}"), "sizes": size, "type": "image/png", "purpose": purpose })
    };
    let body = serde_json::json!({
        "id": "/",
        "name": name,
        "short_name": name,
        "description": "Dokumentenverwaltung",
        "lang": "de",
        "start_url": "/",
        "scope": "/",
        "display": "standalone",
        "background_color": "#ffffff",
        "theme_color": "#1d4ed8",
        "icons": [
            icon("icon-192.png", "192x192", "any"),
            icon("icon-512.png", "512x512", "any"),
            icon("maskable-512.png", "512x512", "maskable"),
        ],
    });
    Ok(([(header::CONTENT_TYPE, "application/manifest+json"), (header::CACHE_CONTROL, "no-cache")], body.to_string()).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{cleanup_test_state, test_state};

    fn me() -> Extension<CurrentUser> {
        Extension(CurrentUser::main())
    }

    #[tokio::test]
    async fn devices() {
        let (st, _rx) = test_state().await;
        let mut i = PushDeviceInput {
            endpoint: "https://push.example.com/abc".into(),
            p256dh: "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4".into(),
            auth: "BTBZMqHH6r4Tts7J_aSIgg".into(),
            name: "Handy".into(),
            events: Default::default(),
        };
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer abc".parse().unwrap());
        register(State(st.clone()), me(), headers.clone(), Json(i.clone())).await.unwrap();
        // Noch einmal: dasselbe Gerät mit neuen Einstellungen
        i.events.documents = false;
        i.events.documents_in = Some(vec![0, 3]);
        register(State(st.clone()), me(), headers.clone(), Json(i.clone())).await.unwrap();
        let rows: Vec<(bool, bool, Option<String>)> = sqlx::query_as("SELECT blink, documents, documents_in FROM push_devices").fetch_all(&st.pool).await.unwrap();
        assert_eq!(rows, vec![(true, false, Some("[0,3]".into()))]);

        for bad in [
            PushDeviceInput { endpoint: "http://push.example.com/abc".into(), ..i.clone() },
            PushDeviceInput { p256dh: "AAAA".into(), ..i.clone() },
            PushDeviceInput { auth: "AAAA".into(), ..i.clone() },
        ] {
            assert!(register(State(st.clone()), me(), headers.clone(), Json(bad)).await.is_err());
        }

        // Abmelden beendet auch die Benachrichtigungen – nur auf diesem Gerät
        let other = PushDeviceInput { endpoint: "https://push.example.com/def".into(), ..i.clone() };
        register(State(st.clone()), me(), HeaderMap::new(), Json(other)).await.unwrap();
        let req = axum::http::Request::post("/").header("authorization", "Bearer abc").body(axum::body::Body::empty()).unwrap();
        super::super::auth::logout(State(st.clone()), req).await.unwrap();
        assert_eq!(status(State(st.clone()), me()).await.unwrap().0.devices.len(), 1);
        crate::security::logout_everywhere(&st).await.unwrap();
        let s = status(State(st.clone()), me()).await.unwrap().0;
        assert!(s.devices.is_empty());
        // Der Schlüssel bleibt, sonst müssten sich alle neu anmelden
        assert_eq!(s.public_key, status(State(st.clone()), me()).await.unwrap().0.public_key);
        cleanup_test_state(&st);
    }
}
