// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Zwischenspeicher des Text- und Markdown-Editors im Browser (localStorage):
//! noch nicht gespeicherte Änderungen und die letzte Cursorposition je Dokument.
//!
//! Server und Erstellungszeit gehören mit zur Zuordnung: der Desktop-Client kennt mehrere
//! Server, und die Nummer eines gelöschten Dokuments kann neu vergeben werden.

use serde::{Deserialize, Serialize};
use shared::DocumentSummary;

const DRAFT: &str = "buero.draft:";
const CURSORS: &str = "buero.cursors";
/// So viele Cursorpositionen werden gemerkt (die zuletzt benutzten)
const MAX_CURSORS: usize = 200;

/// Noch nicht gespeicherter Text
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Draft {
    created_at: i64,
    /// Version, auf der die Änderungen beruhen
    pub version: i64,
    /// Unix-Zeit in Sekunden
    pub at: i64,
    pub text: String,
}

/// Auswahl (in UTF-16-Einheiten wie im Textfeld) und Scrollposition
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Cursor {
    pub start: u32,
    pub end: u32,
    pub scroll: i32,
}

#[derive(Serialize, Deserialize)]
struct CursorEntry {
    server: String,
    id: i64,
    created_at: i64,
    cursor: Cursor,
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

/// Die Nummer steht vorn, damit der Rest eindeutig der Server ist
fn key(server: &str, id: i64) -> String {
    format!("{DRAFT}{id}:{server}")
}

pub fn load(server: &str, d: &DocumentSummary) -> Option<Draft> {
    let draft: Draft = serde_json::from_str(&crate::api::load(&key(server, d.id))?).ok()?;
    (draft.created_at == d.created_at).then_some(draft)
}

/// `false`, wenn der Browser den Text nicht aufnimmt (Speicher voll oder gesperrt)
pub fn store(server: &str, d: &DocumentSummary, version: i64, text: String) -> bool {
    let at = (js_sys::Date::now() / 1000.0) as i64;
    let draft = Draft { created_at: d.created_at, version, at, text };
    let Ok(json) = serde_json::to_string(&draft) else { return false };
    storage().is_some_and(|s| s.set_item(&key(server, d.id), &json).is_ok())
}

pub fn remove(server: &str, id: i64) {
    crate::api::save(&key(server, id), None);
}

fn cursors() -> Vec<CursorEntry> {
    crate::api::load(CURSORS).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save_cursors(list: &[CursorEntry]) {
    if let Ok(json) = serde_json::to_string(list) {
        crate::api::save(CURSORS, Some(&json));
    }
}

pub fn load_cursor(server: &str, d: &DocumentSummary) -> Option<Cursor> {
    cursors().into_iter().find(|e| e.id == d.id && e.server == server && e.created_at == d.created_at).map(|e| e.cursor)
}

pub fn store_cursor(server: &str, d: &DocumentSummary, cursor: Cursor) {
    let mut list = cursors();
    list.retain(|e| e.id != d.id || e.server != server);
    list.insert(0, CursorEntry { server: server.to_string(), id: d.id, created_at: d.created_at, cursor });
    list.truncate(MAX_CURSORS);
    save_cursors(&list);
}

fn draft_keys(server: &str) -> Vec<String> {
    let Some(s) = storage() else { return Vec::new() };
    (0..s.length().unwrap_or(0))
        .filter_map(|i| s.key(i).ok().flatten())
        .filter(|k| k.strip_prefix(DRAFT).and_then(|r| r.split_once(':')).is_some_and(|(_, srv)| srv == server))
        .collect()
}

/// Anzahl der Dokumente dieses Servers mit nicht gespeicherten Änderungen
pub fn count(server: &str) -> usize {
    draft_keys(server).len()
}

/// Beim Abmelden: alles zu diesem Server löschen
pub fn clear(server: &str) {
    for k in draft_keys(server) {
        crate::api::save(&k, None);
    }
    let mut list = cursors();
    list.retain(|e| e.server != server);
    save_cursors(&list);
}

/// Warnung, wenn beim Löschen nicht gespeicherte Änderungen verloren gingen
pub fn warning(server: &str) -> Option<String> {
    match count(server) {
        0 => None,
        1 => Some("Eine im Text-Editor begonnene Änderung ist noch nicht gespeichert und ginge verloren.".into()),
        n => Some(format!("{n} im Text-Editor begonnene Änderungen sind noch nicht gespeichert und gingen verloren.")),
    }
}
