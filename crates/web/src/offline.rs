// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Offline-Modus der Weboberfläche: Service Worker (`sw.js`) anmelden und gewählte
//! Dokumente bzw. ganze Sammlungen in den Browser-Cache laden.
//!
//! Das Verzeichnis der offline gespeicherten Dokumente liegt selbst im Cache
//! (`/__offline/index.json` in `buero-offline`), damit der Service Worker offline die
//! Dokumentliste daraus beantworten kann. Geschrieben wird es nur hier.
//! Im Desktop-Client gibt es dafür den Sync-Ordner; dort ist der Offline-Modus aus.

use std::collections::HashSet;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use wasm_bindgen::prelude::*;

use crate::state::Ctx;

/// localStorage: Nummer des zuletzt angemeldeten Benutzers, je Server
const KEY_USER: &str = "buero.user";

#[wasm_bindgen(inline_js = r#"
const DOCS = "buero-offline";
const API = "buero-api";
const INDEX = "/__offline/index.json";
const OFFICE = /\.(docx?|docm|dotx?|odt|ott|rtf|xlsx?|xlsm|ods|ots|pptx?|ppsx|pps|odp|otp)$/i;
const PARTS = ["", "/file", "/thumbnail", "/preview", "/text", "/links", "/email"];

// Änderungen am Verzeichnis nacheinander (Anheften während einer Synchronisierung)
let lock = Promise.resolve();
function locked(f) {
  const p = lock.then(f, f);
  lock = p.catch(() => {});
  return p;
}

export function offline_supported() {
  return "serviceWorker" in navigator && "caches" in window && window.isSecureContext === true;
}

export function offline_online() {
  return navigator.onLine !== false;
}

export function offline_register(onChange) {
  window.addEventListener("online", () => onChange(true));
  window.addEventListener("offline", () => onChange(false));
  return navigator.serviceWorker.register("/sw.js", { scope: "/" }).then(
    () => true,
    (e) => { console.warn("Service Worker:", e); return false; },
  );
}

async function readIndex(cache) {
  const r = await cache.match(INDEX);
  let idx = null;
  if (r) { try { idx = await r.json(); } catch (e) { idx = null; } }
  idx = idx || {};
  idx.version = 1;
  idx.docs = idx.docs || {};
  idx.pinned_docs = idx.pinned_docs || [];
  idx.pinned_collections = idx.pinned_collections || [];
  return idx;
}

function writeIndex(cache, idx) {
  return cache.put(INDEX, new Response(JSON.stringify(idx), { headers: { "Content-Type": "application/json" } }));
}

function stateOf(idx) {
  const docs = Object.values(idx.docs);
  return JSON.stringify({
    docs: docs.map((d) => d.summary.id),
    pinned_docs: idx.pinned_docs,
    pinned_collections: idx.pinned_collections,
    bytes: docs.reduce((n, d) => n + (d.bytes || 0), 0),
  });
}

export function offline_state() {
  return caches.open(DOCS).then(readIndex).then(stateOf);
}

// kind: "doc" | "collection"
export function offline_pin(kind, id, on) {
  return locked(async () => {
    const cache = await caches.open(DOCS);
    const idx = await readIndex(cache);
    const key = kind === "doc" ? "pinned_docs" : "pinned_collections";
    const set = new Set(idx[key]);
    if (on) set.add(id); else set.delete(id);
    idx[key] = Array.from(set);
    await writeIndex(cache, idx);
    // Browser bitten, die Daten nicht bei Platzmangel zu löschen
    if (on && navigator.storage && navigator.storage.persist) navigator.storage.persist().catch(() => {});
    return stateOf(idx);
  });
}

export function offline_clear() {
  return locked(async () => {
    await caches.delete(DOCS);
    await caches.delete(API);
    // Ohne Verbindung gespeicherte, noch nicht hochgeladene Dokumente (Craft-Editoren)
    await caches.delete("buero-pending");
    return true;
  });
}

// Anzahl der ohne Verbindung gespeicherten, noch nicht hochgeladenen Dokumente
async function pendingCount() {
  if (!("caches" in window) || !(await caches.has("buero-pending"))) return 0;
  return (await (await caches.open("buero-pending")).keys()).length;
}

export function offline_pending() {
  return pendingCount().catch(() => 0);
}

// Solange etwas vorgemerkt ist: nachsehen, ob der Server wieder da ist, und dann onReady() aufrufen.
// Nötig, weil der Browser nur den Ausfall des Netzes meldet, nicht den des Servers. Klappt das
// Hochladen trotz Server nicht (z. B. abgemeldet), werden die Abstände länger.
export function offline_watch(base, onReady) {
  const FIRST = 15000, LONGEST = 600000;
  let wait = FIRST;
  const check = async () => {
    try {
      if (!(await pendingCount())) wait = FIRST;
      else if (navigator.onLine !== false && (await fetch(base + "/api/health", { cache: "no-store" })).ok) {
        onReady();
        wait = Math.min(wait * 2, LONGEST);
      }
    } catch (e) { /* Server noch nicht erreichbar */ }
    setTimeout(check, wait);
  };
  setTimeout(check, wait);
}

// Craft-Editoren, die ohne Verbindung starten (beim ersten Öffnen vom Service Worker gespeichert)
export async function offline_editors() {
  if (!(await caches.has("buero-webapps"))) return "[]";
  const paths = (await (await caches.open("buero-webapps")).keys()).map((r) => new URL(r.url).pathname);
  return JSON.stringify(["wordcraft", "gridcraft", "deckcraft"]
    .filter((app) => paths.some((p) => p.startsWith(`/webapps/${app}/`) && p.endsWith(".wasm"))));
}

export function offline_usage() {
  if (!navigator.storage || !navigator.storage.estimate) return Promise.resolve("{}");
  return navigator.storage.estimate().then((e) => JSON.stringify({ usage: e.usage || 0, quota: e.quota || 0 }), () => "{}");
}

// Lädt fehlende und geänderte Dokumente, entfernt nicht mehr gewünschte.
// onProgress(fertig, gesamt). Ergebnis: JSON {downloaded, removed, failed, error}
// onNotes(JSON-Liste): Hinweise auf Konflikte beim Hochladen von Vorgemerktem, sofort gemeldet
// (der Abgleich danach kann noch scheitern).
export function offline_sync(base, token, onProgress, onNotes) {
  return locked(() => sync(base, token, onProgress, onNotes));
}

async function sync(base, token, onProgress, onNotes) {
  const headers = { "X-Buero-Sync": "1" };
  if (token) headers.Authorization = "Bearer " + token;
  const get = async (path) => {
    const r = await fetch(base + path, { headers, cache: "no-store" });
    if (r.status === 401) throw new Error("Nicht angemeldet");
    return r;
  };
  const json = async (path) => {
    const r = await get(path);
    if (!r.ok) throw Object.assign(new Error(`Fehler ${r.status} bei ${path}`), { status: r.status });
    return r;
  };

  // Ohne Verbindung Gespeichertes (Craft-Editoren) zuerst hochladen, damit unten der neue Stand kommt
  let uploaded = 0, notes = [];
  try {
    const pending = await import(new URL("craft-host/pending.js", document.baseURI).href);
    const r = await pending.flush(base, token);
    uploaded = r.uploaded;
    notes = r.notes || [];
    if (notes.length) onNotes(JSON.stringify(notes));
    if (r.error && !r.uploaded) console.warn("Vorgemerkte Speicherungen:", r.error);
  } catch (e) { console.warn("Vorgemerkte Speicherungen:", e); }

  const cache = await caches.open(DOCS);
  const idx = await readIndex(cache);

  // Gelöschte Sammlungen nicht mehr anheften; die Liste dient offline auch dem Filtern nach Untersammlungen
  const collR = await json("/api/collections");
  await (await caches.open(API)).put("/api/collections", collR.clone()).catch(() => {});
  const existing = new Set((await collR.json()).map((c) => c.id));
  idx.pinned_collections = idx.pinned_collections.filter((id) => existing.has(id));

  // Gewünschte Dokumente: angeheftete und alle aus angehefteten Sammlungen (samt Untersammlungen)
  const wanted = new Map(); // id -> {summary, detail?}
  for (const coll of idx.pinned_collections) {
    for (let offset = 0; ; offset += 500) {
      const r = await (await json(`/api/documents?collections=${coll}&limit=500&offset=${offset}`)).json();
      for (const s of r.items) wanted.set(s.id, { summary: s });
      if (!r.items.length || offset + r.items.length >= r.total) break;
    }
  }
  const pinned = [];
  for (const id of idx.pinned_docs) {
    const r = await get(`/api/documents/${id}`);
    if (r.status === 404) continue; // auf dem Server gelöscht
    if (!r.ok) throw new Error(`Fehler ${r.status} bei Dokument ${id}`);
    const text = await r.text();
    const s = JSON.parse(text);
    wanted.set(id, { summary: s, detail: new Response(text, { headers: { "Content-Type": "application/json" } }) });
    pinned.push(id);
  }
  idx.pinned_docs = pinned;

  // Nicht mehr gewünschte entfernen
  let removed = 0;
  for (const id of Object.keys(idx.docs)) {
    if (!wanted.has(Number(id))) {
      for (const p of PARTS) await cache.delete(`/api/documents/${id}${p}`);
      delete idx.docs[id];
      removed++;
    }
  }
  await writeIndex(cache, idx);

  const todo = [];
  for (const [id, w] of wanted) {
    const old = idx.docs[id];
    const s = w.summary;
    if (!old || !old.complete || old.summary.version !== s.version || old.summary.updated_at !== s.updated_at
        || old.summary.extract_status !== s.extract_status) {
      todo.push({ id, w, fileChanged: !old || !old.complete || old.summary.version !== s.version });
    }
  }
  const total = todo.length;
  let done = 0, downloaded = 0, failed = 0, error = "";
  onProgress(0, total);

  const store = async (path, resp) => {
    const r = resp || (await get(path));
    if (r.ok && r.status === 200) {
      await cache.put(path, r);
      return true;
    }
    return false;
  };

  const one = async ({ id, w, fileChanged }) => {
    const s = w.summary;
    const p = `/api/documents/${id}`;
    if (fileChanged) {
      if (!(await store(`${p}/file`))) throw new Error(`Datei von „${s.title}“ nicht ladbar`);
      // PDF-Vorschau von Office-Dateien (ohne Euro-Office antwortet der Server mit 404)
      if (OFFICE.test(s.original_filename)) await store(`${p}/preview`).catch(() => false);
      else await cache.delete(`${p}/preview`);
    }
    await store(p, w.detail);
    if (s.has_thumbnail) await store(`${p}/thumbnail`).catch(() => false);
    await store(`${p}/text`).catch(() => false);
    await store(`${p}/links`).catch(() => false);
    if (s.kind === "email") await store(`${p}/email`).catch(() => false);
    idx.docs[id] = { summary: s, bytes: s.size || 0, complete: true };
  };

  const queue = todo.slice();
  const worker = async () => {
    while (queue.length) {
      const item = queue.shift();
      try {
        await one(item);
        downloaded++;
      } catch (e) {
        if (e && e.name === "QuotaExceededError") {
          error = "Nicht genug Speicherplatz im Browser";
          queue.length = 0;
        } else if (e && e.message === "Nicht angemeldet") {
          error = e.message;
          queue.length = 0;
        } else {
          error = error || String(e && e.message || e);
        }
        failed++;
      }
      done++;
      onProgress(done, total);
      if (done % 5 === 0) await writeIndex(cache, idx);
    }
  };
  await Promise.all([worker(), worker(), worker()]);
  await writeIndex(cache, idx);

  // Oberfläche vollständig vorladen (PDF-, Noten-, Bildansicht), sobald etwas offline liegt
  if (Object.keys(idx.docs).length) await precache().catch((e) => console.warn("Vorladen:", e));
  return JSON.stringify({ downloaded, removed, failed, error, uploaded });
}

function precache() {
  return navigator.serviceWorker.ready.then((reg) => new Promise((resolve) => {
    if (!reg.active) return resolve(null);
    const ch = new MessageChannel();
    ch.port1.onmessage = (e) => resolve(e.data);
    reg.active.postMessage({ type: "precache" }, [ch.port2]);
  }));
}
"#)]
extern "C" {
    fn offline_supported() -> bool;
    fn offline_online() -> bool;
    fn offline_register(on_change: &js_sys::Function) -> js_sys::Promise;
    fn offline_state() -> js_sys::Promise;
    fn offline_pin(kind: &str, id: f64, on: bool) -> js_sys::Promise;
    fn offline_clear() -> js_sys::Promise;
    fn offline_usage() -> js_sys::Promise;
    fn offline_pending() -> js_sys::Promise;
    fn offline_watch(base: &str, on_ready: &js_sys::Function);
    fn offline_sync(base: &str, token: &str, on_progress: &js_sys::Function, on_notes: &js_sys::Function) -> js_sys::Promise;
    fn offline_editors() -> js_sys::Promise;
}

/// Was offline liegt bzw. angeheftet ist
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct State {
    /// Alle offline gespeicherten Dokumente (angeheftete und aus Sammlungen)
    #[serde(default)]
    pub docs: HashSet<i64>,
    #[serde(default)]
    pub pinned_docs: HashSet<i64>,
    #[serde(default)]
    pub pinned_collections: HashSet<i64>,
    /// Summe der Dateigrößen
    #[serde(default)]
    pub bytes: f64,
}

#[derive(Deserialize)]
struct SyncResult {
    downloaded: u32,
    removed: u32,
    failed: u32,
    error: String,
    /// Ohne Verbindung gespeicherte Dokumente, die jetzt hochgeladen wurden
    #[serde(default)]
    uploaded: u32,
}

#[derive(Clone, Copy)]
pub struct Offline {
    /// Browser kann es (Service Worker, HTTPS) und es ist nicht der Desktop-Client
    pub supported: bool,
    pub online: RwSignal<bool>,
    pub state: RwSignal<State>,
    /// Laufende Synchronisierung: (fertig, gesamt)
    pub progress: RwSignal<Option<(u32, u32)>>,
    /// Während einer Synchronisierung erneut angefordert
    again: RwSignal<bool>,
    /// Konflikte beim Hochladen von Vorgemerktem; bleiben stehen, bis man sie schließt
    notes: RwSignal<Vec<String>>,
}

/// Service Worker anmelden (früh, damit die Oberfläche auch vor der Anmeldung im Cache landet)
pub fn provide() {
    let supported = !crate::api::is_desktop() && offline_supported();
    let o = Offline {
        supported,
        online: RwSignal::new(!supported || offline_online()),
        state: RwSignal::new(State::default()),
        progress: RwSignal::new(None),
        again: RwSignal::new(false),
        notes: RwSignal::new(Vec::new()),
    };
    // Kein Leptos-Kontext: der fehlt in asynchronen Aufgaben (spawn_local nach await)
    OFFLINE.with(|cell| {
        let _ = cell.set(o);
    });
    if !supported {
        return;
    }
    let online = o.online;
    let cb = Closure::<dyn Fn(bool)>::new(move |on: bool| online.set(on));
    let promise = offline_register(cb.as_ref().unchecked_ref());
    cb.forget();
    spawn_local(async move {
        let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
    });
    refresh_state(o);
}

thread_local! {
    static OFFLINE: std::cell::OnceCell<Offline> = const { std::cell::OnceCell::new() };
}

pub fn offline() -> Offline {
    OFFLINE.with(|cell| *cell.get().expect("offline::provide() nicht aufgerufen"))
}

/// Hinweis auf einen Konflikt anzeigen (bleibt stehen, denn hochgeladen wird oft unbeobachtet)
pub fn add_note(note: String) {
    offline().notes.update(|n| {
        if !n.contains(&note) {
            n.push(note);
        }
    });
}

fn refresh_state(o: Offline) {
    spawn_local(async move {
        if let Some(s) = js_json::<State>(offline_state()).await {
            o.state.set(s);
        }
    });
}

async fn js_json<T: serde::de::DeserializeOwned>(p: js_sys::Promise) -> Option<T> {
    let v = wasm_bindgen_futures::JsFuture::from(p).await.ok()?;
    serde_json::from_str(&v.as_string()?).ok()
}

impl Offline {
    pub fn has_doc(&self, id: i64) -> bool {
        self.state.with(|s| s.docs.contains(&id))
    }
}

/// Nach der Anmeldung: wieder online -> gespeicherte Dokumente auf Stand bringen
pub fn start(c: Ctx) {
    let o = offline();
    if !o.supported {
        return;
    }
    sync(c, true);
    Effect::new(move |prev: Option<bool>| {
        let on = o.online.get();
        if prev == Some(false) && on {
            sync(c, true);
            c.load_meta();
            c.reload();
        }
        on
    });
    let ready = Closure::<dyn Fn()>::new(move || sync(c, true));
    offline_watch(&c.api.base.get_untracked(), ready.as_ref().unchecked_ref());
    ready.forget();
}

/// Abgleich starten. `quiet`: ohne Meldung, wenn nichts zu tun war.
pub fn sync(c: Ctx, quiet: bool) {
    let o = offline();
    if !o.supported || !o.online.get_untracked() {
        return;
    }
    let has_pins = o.state.with_untracked(|s| !s.pinned_docs.is_empty() || !s.pinned_collections.is_empty() || !s.docs.is_empty());
    if quiet && !has_pins {
        // Verzeichnis evtl. noch nicht gelesen: erst nachsehen
        spawn_local(async move {
            if let Some(s) = js_json::<State>(offline_state()).await {
                let any = !s.pinned_docs.is_empty() || !s.pinned_collections.is_empty() || !s.docs.is_empty();
                o.state.set(s);
                if any || pending().await > 0 {
                    run_sync(c, true);
                }
            }
        });
        return;
    }
    run_sync(c, quiet);
}

fn run_sync(c: Ctx, quiet: bool) {
    let o = offline();
    if o.progress.get_untracked().is_some() {
        o.again.set(true);
        return;
    }
    o.progress.set(Some((0, 0)));
    let progress = o.progress;
    let cb = Closure::<dyn Fn(u32, u32)>::new(move |done: u32, total: u32| progress.set(Some((done, total))));
    let notes = Closure::<dyn Fn(String)>::new(|list: String| {
        serde_json::from_str::<Vec<String>>(&list).unwrap_or_default().into_iter().for_each(add_note);
    });
    let promise = offline_sync(
        &c.api.base.get_untracked(),
        &c.api.token.get_untracked().unwrap_or_default(),
        cb.as_ref().unchecked_ref(),
        notes.as_ref().unchecked_ref(),
    );
    spawn_local(async move {
        let r = wasm_bindgen_futures::JsFuture::from(promise).await;
        drop(cb);
        drop(notes);
        o.progress.set(None);
        refresh_state(o);
        match r.ok().and_then(|v| v.as_string()).and_then(|s| serde_json::from_str::<SyncResult>(&s).ok()) {
            Some(r) if !r.error.is_empty() => {
                c.notify(format!("Offline speichern: {} ({} Dokument(e) nicht geladen)", r.error, r.failed), true)
            }
            Some(r) if !quiet || r.downloaded > 0 || r.removed > 0 || r.uploaded > 0 => {
                let mut parts = Vec::new();
                if r.uploaded > 0 {
                    parts.push(format!("{} vorgemerkte Speicherung(en) hochgeladen", r.uploaded));
                    c.reload();
                }
                if r.downloaded > 0 {
                    parts.push(format!("{} geladen", r.downloaded));
                }
                if r.removed > 0 {
                    parts.push(format!("{} entfernt", r.removed));
                }
                let msg = if parts.is_empty() { "Offline-Dokumente sind aktuell".to_string() } else { format!("Offline: {}", parts.join(", ")) };
                c.notify(msg, false);
            }
            Some(_) => {}
            // Beim stillen Abgleich (Start, wieder online) ist ein nicht erreichbarer Server kein Grund für eine Meldung
            None if quiet => {}
            None => c.notify("Offline speichern fehlgeschlagen (Server nicht erreichbar?)", true),
        }
        if o.again.get_untracked() {
            o.again.set(false);
            sync(c, true);
        }
    });
}

fn pin(c: Ctx, kind: &'static str, id: i64, on: bool) {
    let o = offline();
    spawn_local(async move {
        if let Some(s) = js_json::<State>(offline_pin(kind, id as f64, on)).await {
            o.state.set(s);
        }
        if on && !o.online.get_untracked() {
            c.notify("Wird geladen, sobald wieder eine Verbindung besteht", false);
        }
        sync(c, !on);
    });
}

/// Einzelnes Dokument offline verfügbar machen bzw. nicht mehr
pub fn set_doc(c: Ctx, id: i64, on: bool) {
    pin(c, "doc", id, on);
}

/// Sammlung samt Untersammlungen offline verfügbar machen bzw. nicht mehr
pub fn set_collection(c: Ctx, id: i64, on: bool) {
    pin(c, "collection", id, on);
}

/// Alle Offline-Daten löschen (Dokumente und zwischengespeicherte Stammdaten)
pub async fn clear() {
    let o = offline();
    if !o.supported {
        return;
    }
    let _ = wasm_bindgen_futures::JsFuture::from(offline_clear()).await;
    o.state.set(State::default());
}

/// Ohne Verbindung gespeicherte Dokumente, die noch nicht hochgeladen sind
async fn pending() -> u32 {
    let n = wasm_bindgen_futures::JsFuture::from(offline_pending()).await;
    n.ok().and_then(|v| v.as_f64()).unwrap_or(0.0) as u32
}

/// Warnung, wenn beim Löschen der Offline-Daten noch nicht Hochgeladenes verloren ginge
async fn pending_warning() -> Option<String> {
    match pending().await {
        0 => None,
        1 => Some("Eine ohne Verbindung gespeicherte Änderung ist noch nicht hochgeladen und ginge verloren.".into()),
        n => Some(format!("{n} ohne Verbindung gespeicherte Änderungen sind noch nicht hochgeladen und gingen verloren.")),
    }
}

/// Vor dem Abmelden: nachfragen, falls dabei noch nicht Hochgeladenes oder Gespeichertes verloren ginge
pub async fn confirm_logout(c: Ctx) -> bool {
    let warnings: Vec<String> =
        pending_warning().await.into_iter().chain(crate::draft::warning(&c.api.base.get_untracked())).collect();
    match warnings.join(" ") {
        w if w.is_empty() => true,
        w => crate::dialog::confirm("Trotzdem abmelden?", w).ok("Abmelden und verwerfen").danger().ask_ok().await,
    }
}

/// Hat sich hier zuletzt jemand anderes angemeldet, ohne sich abzumelden (gesperrt, neues
/// Passwort, abgelaufen)? Dann liegen seine Offline-Daten und Entwürfe noch in diesem Browser.
/// Sie werden gelöscht, bei nicht Hochgeladenem erst nach Rückfrage.
/// `Ok(true)`: war jemand anderes, Daten gelöscht; `Err`: nicht anmelden.
pub async fn check_user(c: Ctx, user: i64) -> Result<bool, ()> {
    let base = c.api.base.get_untracked();
    let key = format!("{KEY_USER}:{base}");
    // Ohne Eintrag: aus der Zeit vor den Benutzern, also die Hauptanmeldung
    let last = crate::api::load(&key).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
    if last != user {
        let warnings: Vec<String> = pending_warning().await.into_iter().chain(crate::draft::warning(&base)).collect();
        if !warnings.is_empty() {
            let text = format!("Auf diesem Gerät war zuletzt jemand anderes angemeldet. {}", warnings.join(" "));
            if !crate::dialog::confirm("Trotzdem anmelden?", text).ok("Verwerfen und anmelden").danger().ask_ok().await {
                return Err(());
            }
        }
        clear().await;
        crate::draft::clear(&base);
    }
    crate::api::save(&key, Some(&user.to_string()));
    Ok(last != user)
}

/// Belegter und verfügbarer Speicher des Browsers für diese Seite (Bytes)
pub async fn usage() -> Option<(f64, f64)> {
    #[derive(Deserialize)]
    struct U {
        usage: f64,
        quota: f64,
    }
    js_json::<U>(offline_usage()).await.map(|u| (u.usage, u.quota))
}

/// Was sich ohne Verbindung ändern lässt: nur Dateien, deren Craft-Editor hier schon gespeichert ist
fn offline_editing(editors: &[String]) -> String {
    let kinds: Vec<&str> = [("wordcraft", "Word"), ("gridcraft", "Excel"), ("deckcraft", "PowerPoint")]
        .into_iter()
        .filter(|(app, _)| editors.iter().any(|e| e == app))
        .map(|(_, kind)| kind)
        .collect();
    match kinds.as_slice() {
        [] => "Änderungen sind erst wieder online möglich".into(),
        [one] => format!("{one}-Dateien lassen sich bearbeiten, anderes erst wieder online"),
        [first @ .., last] => {
            format!("{}- und {last}-Dateien lassen sich bearbeiten, anderes erst wieder online", first.join("-, "))
        }
    }
}

/// Hinweis oben, solange keine Verbindung besteht, und Konflikte nach dem Hochladen
#[component]
pub fn OfflineBanner() -> impl IntoView {
    let o = offline();
    let editors = RwSignal::new(Vec::<String>::new());
    Effect::new(move |_| {
        if !o.online.get() {
            spawn_local(async move { editors.set(js_json(offline_editors()).await.unwrap_or_default()) });
        }
    });
    view! {
        <Show when=move || !o.notes.with(Vec::is_empty)>
            <div class="offline-banner conflict" role="alert">
                <crate::icons::Icon name="history" class="sm" />
                <div class="grow">{move || o.notes.get().into_iter().map(|n| view! { <div>{n}</div> }).collect_view()}</div>
                <button class="link" on:click=move |_| o.notes.set(Vec::new())>"Verstanden"</button>
            </div>
        </Show>
        <Show when=move || !o.online.get()>
            <div class="offline-banner">
                <crate::icons::Icon name="wifi-off" class="sm" />
                {move || {
                    let n = o.state.with(|s| s.docs.len());
                    if n == 0 {
                        "Offline – es sind keine Dokumente offline gespeichert".to_string()
                    } else {
                        format!("Offline – {n} offline gespeicherte(s) Dokument(e) verfügbar. {}", offline_editing(&editors.get()))
                    }
                }}
            </div>
        </Show>
    }
}

/// Fortschritt beim Herunterladen (in der Seitenleiste)
#[component]
pub fn OfflineProgress() -> impl IntoView {
    let o = offline();
    view! {
        {move || o.progress.get().map(|(done, total)| view! {
            <div class="offline-progress" title="Dokumente werden für die Offline-Nutzung geladen">
                <crate::icons::Icon name="cloud-download" class="sm" />
                <span class="grow">{if total == 0 { "Offline: wird abgeglichen…".to_string() } else { format!("Offline: {done} / {total}") }}</span>
                {(total > 0).then(|| view! { <progress max=total value=done></progress> })}
            </div>
        })}
    }
}

/// Abschnitt in den Einstellungen
#[component]
pub fn OfflineSection() -> impl IntoView {
    let c = crate::state::ctx();
    let o = offline();
    let used = RwSignal::new(None::<(f64, f64)>);
    // Nach jeder Änderung des Bestands neu messen
    Effect::new(move |_| {
        o.state.track();
        spawn_local(async move { used.set(usage().await) });
    });
    let fmt = |b: f64| crate::util::format_size(b as i64);
    view! {
        <h3>"Offline"</h3>
        <Show when=move || o.supported fallback=|| view! {
            <p class="muted">{if crate::api::is_desktop() {
                "Im Desktop-Client gibt es dafür den Sync-Ordner (Einstellungen → Sync-Ordner)."
            } else {
                "Dieser Browser kann die App nicht offline nutzen (nötig: HTTPS und Service Worker)."
            }}</p>
        }>
            <p class="muted">
                "Dokumente und ganze Sammlungen lassen sich im Browser speichern und dann auch ohne Verbindung "
                "ansehen, durchsuchen (Titel und erkannter Text) und herunterladen. "
                "Dazu in der Detailansicht „Offline“ wählen, bei Sammlungen über ✎ „Offline verfügbar“. "
                "Neue und geänderte Dokumente werden beim nächsten Öffnen mit Verbindung nachgeladen."
            </p>
            <p>
                {move || o.state.with(|s| format!(
                    "{} Dokument(e) offline gespeichert ({}), davon {} einzeln; {} Sammlung(en).",
                    s.docs.len(), fmt(s.bytes), s.pinned_docs.len(), s.pinned_collections.len()
                ))}
            </p>
            {move || {
                let cols = o.state.with(|s| s.pinned_collections.iter().copied().collect::<Vec<_>>());
                (!cols.is_empty()).then(|| view! {
                    <ul class="offline-list">
                        {cols.into_iter().map(|id| view! {
                            <li>
                                <crate::icons::Icon name="folder" class="sm" />
                                <span class="grow">{c.collection_name(id)}</span>
                                <button class="link" on:click=move |_| set_collection(c, id, false)>"Entfernen"</button>
                            </li>
                        }).collect_view()}
                    </ul>
                })
            }}
            {move || used.get().filter(|(_, q)| *q > 0.0).map(|(u, q)| view! {
                <p class="muted">{format!("Speicher des Browsers für diese Seite: {} von {} belegt", fmt(u), fmt(q))}</p>
            })}
            <div class="button-row">
                <button disabled=move || o.progress.get().is_some() || !o.online.get()
                    on:click=move |_| sync(c, false)>
                    <crate::icons::Icon name="rotate" />"Jetzt abgleichen"
                </button>
                <button class="danger" disabled=move || o.progress.get().is_some() on:click=move |_| {
                    spawn_local(async move {
                        let mut text = "Die Dokumente bleiben auf dem Server, nur die Kopien in diesem Browser werden entfernt.".to_string();
                        if let Some(w) = pending_warning().await {
                            text = format!("{w} {text}");
                        }
                        if crate::dialog::confirm("Alle Offline-Daten löschen?", text)
                            .ok("Löschen")
                            .danger()
                            .ask_ok()
                            .await
                        {
                            clear().await;
                            c.notify("Offline-Daten gelöscht", false);
                        }
                    });
                }>"Alle löschen"</button>
            </div>
            <p class="muted">"Beim Abmelden werden die Offline-Daten aus diesem Browser gelöscht."</p>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::offline_editing;

    #[test]
    fn banner_names_only_available_editors() {
        let text = |apps: &[&str]| offline_editing(&apps.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        assert_eq!(text(&[]), "Änderungen sind erst wieder online möglich");
        assert!(text(&["gridcraft"]).starts_with("Excel-Dateien lassen"));
        assert!(text(&["gridcraft", "wordcraft"]).starts_with("Word- und Excel-Dateien lassen"));
        assert!(text(&["wordcraft", "gridcraft", "deckcraft"]).starts_with("Word-, Excel- und PowerPoint-Dateien lassen"));
    }
}
