// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Aufgaben von einem Foto lesen, alles auf dem eigenen Server: Gedrucktes mit Tesseract,
//! Handschrift mit `crate::handwriting`. Das Ergebnis ist nur ein Vorschlag; weder Foto noch
//! Aufgaben werden hier gespeichert.

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::Json;
use serde::Deserialize;
use shared::{TodoFound, TodoPhotoStatus};
use tokio::sync::Semaphore;

use crate::error::{AppError, AppResult};
use crate::state::AppState;

/// Die Weboberfläche verkleinert Fotos vorher auf deutlich weniger
pub const MAX_IMAGE: usize = 5 * 1024 * 1024;
/// Handschrift braucht alle Kerne: immer nur ein Foto
static ONE: Semaphore = Semaphore::const_new(1);

fn bad(e: anyhow::Error) -> AppError {
    AppError::bad_request(format!("{e:#}"))
}

pub async fn status(State(st): State<AppState>) -> Json<TodoPhotoStatus> {
    Json(TodoPhotoStatus { ocr: st.config.ocr_enabled })
}

#[derive(Deserialize)]
pub struct ReadQuery {
    #[serde(default)]
    handwriting: bool,
}

pub async fn read(State(st): State<AppState>, Query(q): Query<ReadQuery>, body: Bytes) -> AppResult<Json<Vec<TodoFound>>> {
    if !st.config.ocr_enabled {
        return Err(AppError::bad_request("Die Texterkennung ist auf diesem Server ausgeschaltet"));
    }
    if !body.starts_with(&[0xff, 0xd8, 0xff]) {
        return Err(AppError::bad_request("Das ist kein JPEG-Bild"));
    }
    if q.handwriting {
        let turn = ONE.acquire().await.map_err(|e| bad(e.into()))?;
        // `turn` mitnehmen: Bricht der Browser ab, rechnet die Aufgabe trotzdem zu Ende
        let text = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            crate::handwriting::read(&body)
        });
        return Ok(Json(lines(&text.await.map_err(|e| bad(e.into()))?.map_err(bad)?.join("\n"))));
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
            (title.chars().filter(|c| c.is_alphanumeric()).count() >= 2).then(|| TodoFound { title: title.into(), done })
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

    #[tokio::test]
    async fn photo_with_handwriting() {
        let (mut st, _rx) = crate::state::test_state().await;
        let photo = Bytes::from_static(include_bytes!("../../models/beispiel.jpg"));
        let ask = |st: &AppState, b: Bytes| read(State(st.clone()), Query(ReadQuery { handwriting: true }), b);
        // Ausgeschaltete Texterkennung gilt für beides
        assert!(ask(&st, photo.clone()).await.is_err());
        std::sync::Arc::get_mut(&mut st.inner).unwrap().config.ocr_enabled = true;
        let found = ask(&st, photo).await.unwrap().0;
        assert!(found.iter().any(|t| t.title.contains("Geländewagen")), "{found:?}");
        assert!(ask(&st, Bytes::from_static(b"GIF89a")).await.is_err());
    }
}
