// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Aufgaben von einem Foto lesen: Gedrucktes per Texterkennung auf dem Server,
//! Handschrift per KI (siehe `crate::ai`). Das Ergebnis ist nur ein Vorschlag;
//! weder Foto noch Aufgaben werden hier gespeichert.

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use shared::{AiKeyInput, TodoFound, TodoPhotoStatus};

use crate::ai;
use crate::blink::local_date_time;
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::util::{date_to_ts, now};

/// Die Weboberfläche verkleinert Fotos vorher auf deutlich weniger
pub const MAX_IMAGE: usize = 5 * 1024 * 1024;

fn bad(e: anyhow::Error) -> AppError {
    AppError::bad_request(format!("{e:#}"))
}

pub async fn status(State(st): State<AppState>) -> AppResult<Json<TodoPhotoStatus>> {
    Ok(Json(TodoPhotoStatus { ocr: st.config.ocr_enabled, ai: ai::enabled(&st).await? }))
}

pub async fn set_key(State(st): State<AppState>, Json(i): Json<AiKeyInput>) -> AppResult<StatusCode> {
    ai::set_key(&st, i.key.trim()).await.map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct ReadQuery {
    #[serde(default)]
    ai: bool,
}

pub async fn read(State(st): State<AppState>, Query(q): Query<ReadQuery>, body: Bytes) -> AppResult<Json<Vec<TodoFound>>> {
    if !body.starts_with(&[0xff, 0xd8, 0xff]) {
        return Err(AppError::bad_request("Das ist kein JPEG-Bild"));
    }
    if q.ai {
        let today = local_date_time(now()).0;
        const DAYS: [&str; 7] = ["Donnerstag", "Freitag", "Samstag", "Sonntag", "Montag", "Dienstag", "Mittwoch"];
        let weekday = DAYS[(date_to_ts(&today).unwrap_or(0) / 86400).rem_euclid(7) as usize];
        return Ok(Json(ai::read_todos(&st, body.to_vec(), &today, weekday).await.map_err(bad)?));
    }
    if !st.config.ocr_enabled {
        return Err(AppError::bad_request("Die Texterkennung ist auf diesem Server ausgeschaltet"));
    }
    let path = st.config.data_dir.join(format!("foto-{:016x}.jpg", rand::random::<u64>()));
    tokio::fs::write(&path, &body).await?;
    let text = crate::extract::ocr_image(&path, &st.config.ocr_lang).await;
    let _ = tokio::fs::remove_file(&path).await;
    Ok(Json(lines(&text.map_err(bad)?)))
}

/// Je Zeile eine Aufgabe, ohne Aufzählungszeichen und Kästchen
fn lines(text: &str) -> Vec<TodoFound> {
    text.lines()
        .filter_map(|l| {
            let (title, done) = strip_mark(l.trim());
            // Flecken und Linien ergeben einzelne Zeichen
            (title.chars().filter(|c| c.is_alphanumeric()).count() >= 2).then(|| TodoFound { title: title.into(), done, ..Default::default() })
        })
        .collect()
}

/// Zeile ohne Kästchen, Aufzählungszeichen oder Nummer davor und ob das Kästchen angekreuzt ist
fn strip_mark(line: &str) -> (&str, bool) {
    let (mut rest, mut done) = (line, false);
    while let Some((mark, tail)) = rest.split_once(char::is_whitespace) {
        let lower = mark.to_lowercase();
        let ticked = matches!(lower.as_str(), "[x]" | "(x)" | "[v]" | "x" | "☑" | "☒" | "✓" | "✔" | "✗");
        // Leere Kästchen und Punkte liest die Texterkennung gern als O, © oder [ ]
        let empty = mark.chars().all(|c| !c.is_alphanumeric()) || matches!(mark, "O" | "o" | "[]" | "[O]" | "[J" | "LJ" | "L]");
        let number = mark.strip_suffix(['.', ')']).is_some_and(|n| !n.is_empty() && n.len() < 3 && n.bytes().all(|b| b.is_ascii_digit()));
        if !(ticked || empty || number) {
            break;
        }
        done |= ticked;
        rest = tail.trim_start();
    }
    (rest, done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    use axum::extract::Request;
    use axum::response::{IntoResponse, Response};
    use serde_json::{json, Value};

    #[test]
    fn printed_lines() {
        let found = lines("Einkauf\n\n- 3 Säcke Dünger\n* [ ] Öl prüfen\n[x] Reifen\n1. TÜV am 12.3.\n2) Tierarzt\nO Zaun\n© Heu\n~ .\n|\nx-Achse messen\n");
        let got: Vec<_> = found.iter().map(|t| (t.title.as_str(), t.done)).collect();
        assert_eq!(
            got,
            [
                ("Einkauf", false),
                ("3 Säcke Dünger", false),
                ("Öl prüfen", false),
                ("Reifen", true),
                ("TÜV am 12.3.", false),
                ("Tierarzt", false),
                ("Zaun", false),
                ("Heu", false),
                ("x-Achse messen", false),
            ]
        );
    }

    type Seen = Arc<Mutex<Vec<Value>>>;

    /// Nachgebaute Claude-API: Schlüsselprüfung und eine feste Antwort
    async fn fake(State(seen): State<Seen>, req: Request) -> Response {
        let key = req.headers()["authorization"].to_str().unwrap().to_string();
        if key != "Bearer sk-gut" {
            let e = json!({ "type": "error", "error": { "type": "authentication_error", "message": "invalid x-api-key" } });
            return (StatusCode::UNAUTHORIZED, Json(e)).into_response();
        }
        if req.uri().path().starts_with("/v1/models/") {
            return Json(json!({ "type": "model", "id": "claude-opus-5-6", "display_name": "Claude", "created_at": "2026-12-01T00:00:00Z" })).into_response();
        }
        assert_eq!(req.uri().path(), "/v1/messages");
        let body: Value = serde_json::from_slice(&axum::body::to_bytes(req.into_body(), usize::MAX).await.unwrap()).unwrap();
        let n = {
            let mut s = seen.lock().unwrap();
            s.push(body);
            s.len()
        };
        let text = json!({ "tasks": [
            { "title": " Zaun reparieren ", "note": "", "due": "2027-01-08", "done": false, "steps": [{ "title": "Draht", "done": true }] },
            { "title": "Diesel", "note": "200 l", "due": "bald", "done": true, "steps": [] },
            { "title": "", "note": "", "due": "", "done": false, "steps": [] },
        ] });
        let stop = if n == 1 { "end_turn" } else { "refusal" };
        Json(json!({ "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-5-6", "stop_reason": stop, "stop_sequence": null,
            "content": [{ "type": "text", "text": text.to_string(), "citations": null }], "usage": { "input_tokens": 1, "output_tokens": 1 } }))
        .into_response()
    }

    #[tokio::test]
    async fn handwriting() {
        let seen = Seen::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().fallback(fake).with_state(seen.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (mut st, _rx) = crate::state::test_state().await;
        Arc::get_mut(&mut st.inner).unwrap().config.claude_url = Some(base);
        let get = || async { status(State(st.clone())).await.unwrap().0 };
        let set = |key: &str| set_key(State(st.clone()), Json(AiKeyInput { key: key.into() }));
        let photo = Bytes::from_static(&[0xff, 0xd8, 0xff, 0xe0]);
        let ask = |ai| read(State(st.clone()), Query(ReadQuery { ai }), photo.clone());

        // Ohne Schlüssel und Texterkennung geht nichts; ein falscher wird nicht gespeichert
        assert_eq!(get().await, TodoPhotoStatus::default());
        assert!(ask(true).await.is_err() && ask(false).await.is_err());
        assert!(set("sk-falsch").await.is_err());
        assert!(!get().await.ai);
        set(" sk-gut ").await.unwrap();
        assert!(get().await.ai);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(st.config.data_dir.join("ki.json")).unwrap().permissions().mode() & 0o777, 0o600);
        }

        let found = ask(true).await.unwrap().0;
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].title.as_str(), found[0].due.as_deref(), found[0].steps.len()), ("Zaun reparieren", Some("2027-01-08"), 1));
        assert_eq!((found[1].note.as_str(), found[1].due.as_deref(), found[1].done), ("200 l", None, true));
        let sent = seen.lock().unwrap()[0].clone();
        assert_eq!(sent["messages"][0]["content"][0]["source"]["data"], "/9j/4A==");
        assert_eq!(sent["output_config"]["format"]["type"], "json_schema");
        assert_eq!(sent["output_config"]["effort"], "medium");
        assert_eq!(sent["fallbacks"], "default");
        // Abgelehnt: verständliche Meldung statt halber Antwort
        assert!(ask(true).await.is_err());

        let other = read(State(st.clone()), Query(ReadQuery { ai: true }), Bytes::from_static(b"GIF89a")).await;
        assert!(other.is_err());
        set("").await.unwrap();
        assert!(!get().await.ai);
    }
}
