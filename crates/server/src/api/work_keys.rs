// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Automatisch stempeln: Eine Automation auf dem Handy meldet Kommen und Gehen, etwa beim
//! Betreten und Verlassen eines WLANs, geprüft über einen eigenen Schlüssel (`bwork_…`).
//!
//! - Ein Schlüssel stempelt nur für seinen Benutzer und kann sonst nichts.
//! - Mit WLAN-Muster zählt Kommen nur, wenn der gemeldete Name passt. So darf das Handy jedes WLAN melden.
//! - Gehen beendet nur Zeiten, zu denen derselbe Schlüssel vorher das Kommen gemeldet hat.
//! - Kommt er innerhalb von [`GRACE`] wieder, läuft die Zeit weiter (kurzer Funkabbruch).

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::{Extension, Json};
use serde::Deserialize;
use shared::{format_clock, WorkKey, WorkKeyInput, WorkKeyNew, WorkTimeInput};

use super::blink::new_token;
use super::work_times::{check_overlap, finish, german, local_now, running_of, save};
use crate::auth::{active_user, hash_token, CurrentUser};
use crate::error::{AppError, AppResult};
use crate::history::{self, Kind};
use crate::state::AppState;
use crate::util::now;

const PREFIX: &str = "bwork_";
/// So viele Sekunden nach dem Gehen setzt Kommen dieselbe Zeit fort
const GRACE: i64 = 600;

type KeyRow = (i64, String, String, Option<i64>, Option<String>, i64, Option<i64>);

/// Nur die eigenen, auch für Verwalter
pub async fn list(State(st): State<AppState>, Extension(me): Extension<CurrentUser>) -> AppResult<Json<Vec<WorkKey>>> {
    let rows: Vec<KeyRow> = sqlx::query_as(
        "SELECT k.id, k.name, k.wlan, k.project_id, p.name, k.created_at, k.last_used \
         FROM work_keys k LEFT JOIN projects p ON p.id = k.project_id WHERE k.user_id = ? ORDER BY k.id",
    )
    .bind(me.id)
    .fetch_all(&st.pool)
    .await?;
    let key = |(id, name, wlan, project_id, project, created_at, last_used)| WorkKey {
        id,
        data: WorkKeyInput { name, wlan, project_id },
        project,
        created_at,
        last_used,
    };
    Ok(Json(rows.into_iter().map(key).collect()))
}

pub async fn create(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Json(i): Json<WorkKeyInput>) -> AppResult<Json<WorkKeyNew>> {
    let name = i.name.trim();
    if name.is_empty() {
        return Err(AppError::bad_request("Der Auslöser braucht einen Namen"));
    }
    let project_ok: bool = sqlx::query_scalar("SELECT ?1 IS NULL OR EXISTS (SELECT 1 FROM projects WHERE id = ?1)").bind(i.project_id).fetch_one(&st.pool).await?;
    if !project_ok {
        return Err(AppError::bad_request("Dieses Projekt gibt es nicht"));
    }
    let token = new_token(PREFIX);
    sqlx::query("INSERT INTO work_keys (user_id, name, token_hash, wlan, project_id, created_at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(me.id)
        .bind(name)
        .bind(hash_token(&token))
        .bind(i.wlan.trim())
        .bind(i.project_id)
        .bind(now())
        .execute(&st.pool)
        .await?;
    Ok(Json(WorkKeyNew { token }))
}

pub async fn delete(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let n = sqlx::query("DELETE FROM work_keys WHERE id = ? AND user_id = ?").bind(id).bind(me.id).execute(&st.pool).await?.rows_affected();
    if n == 0 { Err(AppError::not_found()) } else { Ok(StatusCode::NO_CONTENT) }
}

/// Passt der WLAN-Name? `*` steht für beliebig viele Zeichen, Groß- und Kleinschreibung ist egal.
fn matches(pattern: &str, name: &str) -> bool {
    let (pattern, name) = (pattern.to_lowercase(), name.to_lowercase());
    let mut parts = pattern.split('*');
    let Some(mut rest) = name.strip_prefix(parts.next().unwrap_or_default()) else { return false };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else { return rest.is_empty() };
    for p in middle {
        let Some(at) = rest.find(p) else { return false };
        rest = &rest[at + p.len()..];
    }
    rest.ends_with(last)
}

struct Key {
    id: i64,
    wlan: String,
    /// Ohne abgeschlossene
    project: Option<i64>,
}

/// Benutzer und Schlüssel aus dem `Authorization`-Header; gesperrte Benutzer stempeln nicht
async fn check_key(st: &AppState, headers: &HeaderMap) -> AppResult<(CurrentUser, String, Key)> {
    let token = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).map(str::trim);
    if let Some(t) = token.filter(|t| t.starts_with(PREFIX)) {
        let row: Option<(i64, i64, String, String, Option<i64>)> = sqlx::query_as(
            "UPDATE work_keys SET last_used = ? WHERE token_hash = ? \
             RETURNING id, user_id, name, wlan, (SELECT p.id FROM projects p WHERE p.id = project_id AND NOT p.archived)",
        )
        .bind(now())
        .bind(hash_token(t))
        .fetch_optional(&st.pool)
        .await?;
        if let Some((id, user, name, wlan, project)) = row {
            if let Some(user) = active_user(st, user).await {
                return Ok((user, name, Key { id, wlan, project }));
            }
        }
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    Err(AppError::unauthorized())
}

#[derive(Deserialize)]
pub struct TriggerQuery {
    /// Name des WLANs, in das das Handy gerade gekommen ist
    #[serde(default, alias = "ssid")]
    wlan: Option<String>,
}

/// Meldung des Handys: `kommen` oder `gehen`
pub async fn trigger(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(action): Path<String>,
    Query(q): Query<TriggerQuery>,
) -> AppResult<Json<serde_json::Value>> {
    let (user, name, key) = check_key(&st, &headers).await?;
    let actor = format!("{} (Auslöser „{name}“)", history::user_name(&user));
    let run = async {
        match action.as_str() {
            "kommen" => {
                if !key.wlan.is_empty() {
                    // Android liefert den Namen in Anführungszeichen
                    let wlan = q.wlan.as_deref().map(|w| w.trim().trim_matches('"')).filter(|w| !w.is_empty());
                    let wlan = wlan.ok_or_else(|| AppError::bad_request("Der WLAN-Name fehlt (?wlan=…)"))?;
                    if !matches(&key.wlan, wlan) {
                        return Ok(format!("Anderes WLAN, nichts gestempelt: {wlan}"));
                    }
                }
                arrive(&st, user.id, &key).await
            }
            "gehen" => leave(&st, user.id, &key).await,
            _ => Err(AppError::not_found()),
        }
    };
    let message = history::act_as(actor, run).await?;
    Ok(Json(serde_json::json!({ "ok": true, "message": message })))
}

async fn arrive(st: &AppState, user: i64, key: &Key) -> AppResult<String> {
    const SEEN: &str = "UPDATE work_times SET key_id = ?, left_at = NULL WHERE id = ?";
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    if let Some(w) = running_of(&mut tx, user).await? {
        // Auch eine von Hand gestartete Zeit beendet dann das Gehen
        sqlx::query(SEEN).bind(key.id).bind(w.id).execute(&mut *tx).await?;
        tx.commit().await?;
        // Gestern nicht abgemeldet? Dann soll es auffallen
        let day = if w.data.date == local_now().0 { String::new() } else { format!("{}, ", german(&w.data.date)) };
        return Ok(format!("Läuft schon seit {day}{}", format_clock(w.data.start)));
    }
    let left: Option<(i64, String, i64)> =
        sqlx::query_as("SELECT id, date, start_min FROM work_times WHERE user_id = ? AND key_id = ? AND left_at >= ? ORDER BY left_at DESC LIMIT 1")
            .bind(user)
            .bind(key.id)
            .bind(now() - GRACE)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some((id, date, start)) = left {
        // Inzwischen anderes eingetragen: dann eine neue Zeit
        let open = WorkTimeInput { date, start, ..Default::default() };
        if check_overlap(&mut tx, Some(id), user, &open).await.is_ok() {
            let before = history::take(&st.pool, Kind::WorkTime, &[id]).await;
            sqlx::query("UPDATE work_times SET end_min = NULL, left_at = NULL WHERE id = ?").bind(id).execute(&mut *tx).await?;
            tx.commit().await?;
            before.record(&st.pool).await;
            return Ok(format!("Läuft weiter seit {}", format_clock(start)));
        }
    }
    let (date, start) = local_now();
    let id = save(&mut tx, None, user, &WorkTimeInput { date, start, project_id: key.project, ..Default::default() }).await?;
    sqlx::query(SEEN).bind(key.id).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    history::event(&st.pool, Kind::WorkTime, &[id], "created", None).await;
    Ok(format!("Gekommen um {}", format_clock(start)))
}

async fn leave(st: &AppState, user: i64, key: &Key) -> AppResult<String> {
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let Some(w) = running_of(&mut tx, user).await? else { return Ok("Es lief keine Arbeitszeit".into()) };
    let seen: Option<i64> = sqlx::query_scalar("SELECT key_id FROM work_times WHERE id = ?").bind(w.id).fetch_one(&mut *tx).await?;
    if seen != Some(key.id) {
        return Ok("Nicht von diesem Auslöser gestartet, läuft weiter".into());
    }
    let kept = finish(st, tx, w, true).await?;
    Ok(if kept { format!("Gegangen um {}", format_clock(local_now().1)) } else { "Keine volle Minute, nichts eingetragen".into() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::users::tests::{call, login, test_state_with_password};
    use crate::state::cleanup_test_state;
    use serde_json::{json, Value};

    #[test]
    fn patterns() {
        for (p, n, ok) in [
            ("mumag*", "mumag", true),
            ("mumag*", "MUMAG-Gast", true),
            ("mumag*", "xmumag", false),
            ("mumag", "mumag2", false),
            ("mumag", "Mumag", true),
            ("*", "", true),
            ("*gast", "gast-gast", true),
            ("a*b*c", "a1b2c", true),
            ("a*b*c", "a1c2b", false),
            ("ab*ba", "aba", false),
            ("büro*", "BÜRO 2", true),
        ] {
            assert_eq!(matches(p, n), ok, "{p} {n}");
        }
    }

    #[tokio::test]
    async fn arrive_and_leave() {
        const OK: StatusCode = StatusCode::OK;
        const BAD: StatusCode = StatusCode::BAD_REQUEST;
        let (st, _rx) = test_state_with_password().await;
        let app = crate::api::router(st.clone());
        let main = login(&app, "", "haupt").await.unwrap();
        let (_, u) = call(&app, "POST", "/api/users", &main, json!({ "name": "anna", "password": "geheim-anna" })).await;
        let anna = login(&app, "anna", "geheim-anna").await.unwrap();
        let (_, project) = call(&app, "POST", "/api/projects", &main, json!({ "name": "Messe" })).await;

        assert_eq!(call(&app, "POST", "/api/work-keys", &anna, json!({ "name": " " })).await.0, BAD);
        assert_eq!(call(&app, "POST", "/api/work-keys", &anna, json!({ "name": "x", "project_id": 99 })).await.0, BAD);
        let (_, k) = call(&app, "POST", "/api/work-keys", &anna, json!({ "name": "Handy", "wlan": "mumag*", "project_id": project })).await;
        let key = k["token"].as_str().unwrap().to_string();
        let send = |what: &'static str| {
            let (app, key) = (app.clone(), key.clone());
            async move {
                let (s, v) = call(&app, "POST", &format!("/api/work-trigger/{what}"), &key, Value::Null).await;
                (s, v["message"].as_str().unwrap_or_default().to_string())
            }
        };
        let entries = || {
            let (app, anna) = (app.clone(), anna.clone());
            async move { call(&app, "GET", "/api/work-times/running", &anna, Value::Null).await.1 }
        };

        // Der Schlüssel öffnet nichts anderes, und eine Anmeldung ist kein Schlüssel
        assert_eq!(call(&app, "GET", "/api/work-times", &key, Value::Null).await.0, StatusCode::UNAUTHORIZED);
        for bad in ["", anna.as_str(), "bwork_falsch"] {
            assert_eq!(call(&app, "POST", "/api/work-trigger/kommen?wlan=mumag", bad, Value::Null).await.0, StatusCode::UNAUTHORIZED);
        }

        // Nur im passenden WLAN
        assert_eq!(send("kommen").await.0, BAD);
        assert!(send("kommen?wlan=Zuhause").await.1.starts_with("Anderes WLAN"));
        assert!(entries().await.is_null());
        assert!(send("kommen?wlan=%22Mumag-Gast%22").await.1.starts_with("Gekommen"));
        assert_eq!(entries().await["project"], "Messe");
        assert!(send("kommen?wlan=mumag").await.1.starts_with("Läuft schon"));

        // Vor einer Stunde gekommen, gegangen und gleich wieder da: eine Zeit
        let set = |sql: &'static str| sqlx::query(sql).execute(&st.pool);
        let back = "UPDATE work_times SET date = CASE WHEN start_min < 60 THEN date(date, '-1 day') ELSE date END, start_min = (start_min + 1380) % 1440";
        set(back).await.unwrap();
        assert!(send("gehen").await.1.starts_with("Gegangen"));
        assert!(entries().await.is_null());
        assert!(send("kommen?wlan=mumag").await.1.starts_with("Läuft weiter"));
        // Nach der Frist: eine neue
        assert!(send("gehen").await.1.starts_with("Gegangen"));
        set("UPDATE work_times SET left_at = left_at - 700").await.unwrap();
        assert!(send("kommen?wlan=mumag").await.1.starts_with("Gekommen"));
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM work_times").fetch_one(&st.pool).await.unwrap();
        assert_eq!(n, 2);
        // Keine Minute gearbeitet
        assert!(send("gehen").await.1.starts_with("Keine volle Minute"));
        assert_eq!(send("gehen").await, (OK, "Es lief keine Arbeitszeit".into()));

        // Von Hand gestartet: Gehen beendet sie erst, wenn der Auslöser auch da war
        set("DELETE FROM work_times").await.unwrap();
        call(&app, "POST", "/api/work-times/start", &anna, Value::Null).await;
        set(back).await.unwrap();
        assert!(send("gehen").await.1.starts_with("Nicht von diesem"));
        send("kommen?wlan=mumag").await;
        // Von Hand gegangen: Wiederkommen beginnt neu
        call(&app, "POST", "/api/work-times/stop", &anna, Value::Null).await;
        assert!(send("kommen?wlan=mumag").await.1.starts_with("Gekommen"));

        // Verlauf nennt den Auslöser; Schlüssel sieht und löscht nur sein Besitzer
        let (_, v) = call(&app, "GET", "/api/history?kind=work_time", &main, Value::Null).await;
        assert_eq!(v["items"][0]["actor"], "anna (Auslöser „Handy“)");
        assert_eq!(call(&app, "GET", "/api/work-keys", &main, Value::Null).await.1, json!([]));
        let (_, v) = call(&app, "GET", "/api/work-keys", &anna, Value::Null).await;
        assert!(v[0]["last_used"].is_i64() && !v.to_string().contains("bwork_"));
        let one = format!("/api/work-keys/{}", v[0]["id"]);
        assert_eq!(call(&app, "DELETE", &one, &main, Value::Null).await.0, StatusCode::NOT_FOUND);

        // Gestern nicht gegangen: Die Meldung nennt den Tag
        set("DELETE FROM work_times").await.unwrap();
        call(&app, "POST", "/api/work-times/start", &anna, Value::Null).await;
        set("UPDATE work_times SET date = '2026-03-04', start_min = 480").await.unwrap();
        assert_eq!(send("kommen?wlan=mumag").await.1, "Läuft schon seit 04.03.2026, 08:00");
        assert_eq!(send("gehen").await.0, BAD);

        // Gesperrt, gelöscht
        let user = format!("/api/users/{}", u["id"]);
        call(&app, "PATCH", &user, &main, json!({ "active": false })).await;
        assert_eq!(send("gehen").await.0, StatusCode::UNAUTHORIZED);
        call(&app, "DELETE", &user, &main, Value::Null).await;
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM work_keys").fetch_one(&st.pool).await.unwrap();
        assert_eq!(n, 0);
        cleanup_test_state(&st);
    }
}
