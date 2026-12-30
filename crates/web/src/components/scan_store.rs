// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Gescanntes gibt es nirgends sonst, auch nicht in der Galerie. Deshalb liegt jede fertige
//! PDF auf dem Gerät (IndexedDB), bis der Server sie hat, und wird bei Fehlern von selbst
//! nachgereicht, auch nach einem Neustart. Kommt nur die Antwort nicht an, erkennt der Server
//! den gleichen Inhalt wieder; doppelte Dokumente entstehen nicht.
//!
//! Auch der angefangene Scan (Entwurf, höchstens einer je Benutzer) liegt hier: jede Aufnahme
//! sofort, dazu Zuschnitt, Reihenfolge und Titel. Er verschwindet, sobald die PDF gesichert ist.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use crate::components::upload::{ask_same_name, finish, push_item, remove_item, upload_dated};
use crate::dialog;
use crate::icons::Icon;
use crate::state::{ctx, Ctx};

#[wasm_bindgen(inline_js = r#"
// „scans“ und „data“: fertige PDFs, Angaben und Inhalt getrennt, damit die Liste nicht alles liest.
// „drafts“ und „pages“: angefangener Scan je Besitzer und seine Aufnahmen unter [Besitzer, Nummer].
const ALL = ["scans", "data", "drafts", "pages"];
function open() {
  return new Promise((resolve, reject) => {
    const r = indexedDB.open("buero-scans", 2);
    r.onupgradeneeded = () => {
      const has = r.result.objectStoreNames;
      for (const name of ALL) {
        if (!has.contains(name)) r.result.createObjectStore(name, name === "scans" ? { keyPath: "id", autoIncrement: true } : undefined);
      }
    };
    r.onsuccess = () => resolve(r.result);
    r.onerror = () => reject(r.error);
    r.onblocked = () => reject(new Error("Gerätespeicher ist belegt"));
  });
}
// Nacheinander, damit ein späterer Schritt nie vor einem früheren ankommt
let last = Promise.resolve();
function run(mode, work) {
  const next = last.then(() => step(mode, work));
  last = next.catch(() => {});
  return next;
}
async function step(mode, work) {
  const db = await open();
  try {
    return await new Promise((resolve, reject) => {
      const t = db.transaction(ALL, mode, { durability: "strict" });
      let out;
      t.oncomplete = () => resolve(out);
      t.onerror = t.onabort = () => reject(t.error || new Error("Gerätespeicher nicht verfügbar"));
      work(t.objectStore("scans"), t.objectStore("data"), (v) => { out = v; }, t.objectStore("drafts"), t.objectStore("pages"));
    });
  } finally {
    db.close();
  }
}
const pagesOf = (owner) => IDBKeyRange.bound([owner, 0], [owner, Infinity]);
// Fertige PDFs eines Scans; in einem Zug damit verschwindet der Entwurf
export async function store_add(owner, infos, list) {
  const data = await Promise.all(list.map((f) => f.arrayBuffer()));
  return run("readwrite", (scans, files, done, drafts, pages) => {
    drafts.delete(owner);
    pages.delete(pagesOf(owner));
    const ids = [];
    done(ids);
    infos.forEach((info, i) => {
      scans.add({ owner, info }).onsuccess = (e) => { ids[i] = e.target.result; files.put(data[i], ids[i]); };
    });
  });
}
export async function store_list(owner) {
  const all = await run("readonly", (scans, _, done) => { scans.getAll().onsuccess = (e) => done(e.target.result); });
  return JSON.stringify(all.filter((s) => s.owner === owner).map((s) => ({ ...JSON.parse(s.info), id: s.id })));
}
export function store_update(owner, id, info) {
  return run("readwrite", (scans) => { scans.put({ id, owner, info }); });
}
export async function store_file(id, name) {
  const data = await run("readonly", (_, files, done) => { files.get(id).onsuccess = (e) => done(e.target.result); });
  return data ? new File([data], name, { type: "application/pdf" }) : null;
}
export function store_remove(id) {
  return run("readwrite", (scans, files) => { scans.delete(id); files.delete(id); });
}
// Entwurf als JSON { info, keys }; keys: alle gesicherten Aufnahmen, die älteste zuerst
export async function draft_load(owner) {
  const out = { info: "", keys: [] };
  await run("readonly", (_s, _d, _done, drafts, pages) => {
    drafts.get(owner).onsuccess = (e) => { out.info = e.target.result || ""; };
    pages.getAllKeys(pagesOf(owner)).onsuccess = (e) => { out.keys = e.target.result.map((k) => k[1]); };
  });
  return JSON.stringify(out);
}
export function draft_save(owner, info) {
  return run("readwrite", (_s, _d, _done, drafts) => { drafts.put(info, owner); });
}
export function draft_clear(owner) {
  return run("readwrite", (_s, _d, _done, drafts, pages) => { drafts.delete(owner); pages.delete(pagesOf(owner)); });
}
let lastKey = 0;
export async function draft_add_page(owner, blob) {
  const key = lastKey = Math.max(Date.now(), lastKey + 1);
  const data = await blob.arrayBuffer();
  await run("readwrite", (_s, _d, _done, _drafts, pages) => { pages.put({ type: blob.type, data }, [owner, key]); });
  return key;
}
export async function draft_page(owner, key) {
  const p = await run("readonly", (_s, _d, done, _drafts, pages) => { pages.get([owner, key]).onsuccess = (e) => done(e.target.result); });
  return p ? new Blob([p.data], { type: p.type }) : null;
}
export function draft_remove_page(owner, key) {
  return run("readwrite", (_s, _d, _done, _drafts, pages) => { pages.delete([owner, key]); });
}
// Browser bitten, die Daten nicht bei Platzmangel zu löschen
export function store_persist() {
  if (navigator.storage && navigator.storage.persist) navigator.storage.persist().catch(() => {});
}
export function store_save_as(file) {
  const a = document.createElement("a");
  a.href = URL.createObjectURL(file);
  a.download = file.name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 60000);
}
"#)]
extern "C" {
    fn store_add(owner: &str, infos: &js_sys::Array, files: &js_sys::Array) -> js_sys::Promise;
    fn store_list(owner: &str) -> js_sys::Promise;
    fn store_update(owner: &str, id: u32, info: &str) -> js_sys::Promise;
    fn store_file(id: u32, name: &str) -> js_sys::Promise;
    fn store_remove(id: u32) -> js_sys::Promise;
    fn store_persist();
    fn draft_load(owner: &str) -> js_sys::Promise;
    fn draft_save(owner: &str, info: &str) -> js_sys::Promise;
    fn draft_clear(owner: &str) -> js_sys::Promise;
    fn draft_add_page(owner: &str, blob: &web_sys::Blob) -> js_sys::Promise;
    fn draft_page(owner: &str, key: f64) -> js_sys::Promise;
    fn draft_remove_page(owner: &str, key: f64) -> js_sys::Promise;
    fn store_save_as(file: &web_sys::File);
}

/// Erster Abstand zwischen zwei Versuchen; danach jeweils viermal so lang
const RETRY_MS: f64 = 15_000.0;

/// Gescannte PDF, die der Server noch nicht bestätigt hat
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    #[serde(default)]
    pub id: u32,
    name: String,
    target: Option<i64>,
    /// Gleichnamiges Dokument bekommt eine neue Version; `None`: noch nicht entschieden
    as_version: Option<bool>,
    /// Dokumentdatum (`JJJJ-MM-TT`), beim Trennen erkannt oder eingetragen
    #[serde(default)]
    date: Option<String>,
    // Nur im Speicher
    #[serde(skip)]
    pub busy: bool,
    #[serde(skip)]
    error: String,
    #[serde(skip)]
    tries: u32,
    #[serde(skip)]
    next: f64,
}

impl Kept {
    /// Fehlgeschlagen: Meldung und Zeitpunkt des nächsten Versuchs
    fn failed(&mut self, error: String, now: f64) {
        self.busy = false;
        self.error = error;
        self.next = now + RETRY_MS * 4f64.powi(self.tries.min(6) as i32);
        self.tries += 1;
    }

    fn due(&self, now: f64) -> bool {
        !self.busy && self.as_version.is_some() && now >= self.next
    }
}

/// Je Server und Benutzer: Andere auf demselben Gerät sehen die Scans nicht
fn owner(c: Ctx) -> String {
    format!("{}#{}", c.api.base.get_untracked(), c.me.with_untracked(|m| m.user_id))
}

/// Entwurf, wie er auf dem Gerät liegt; `info` schreibt und liest der Scanner
#[derive(Default, Deserialize)]
pub struct Draft {
    pub info: String,
    pub keys: Vec<f64>,
}

pub async fn load_draft(c: Ctx) -> Draft {
    let v = JsFuture::from(draft_load(&owner(c))).await.ok().and_then(|v| v.as_string());
    v.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub async fn load_page(c: Ctx, key: f64) -> Option<web_sys::Blob> {
    JsFuture::from(draft_page(&owner(c), key)).await.ok()?.dyn_into().ok()
}

/// Aufnahme sichern; Ergebnis: ihre Nummer, `None` ohne Gerätespeicher
pub async fn add_page(c: Ctx, blob: &web_sys::Blob) -> Option<f64> {
    JsFuture::from(draft_add_page(&owner(c), blob)).await.ok()?.as_f64()
}

/// Im Hintergrund, Fehler fallen beim Sichern der nächsten Aufnahme auf
fn quietly(p: js_sys::Promise) {
    spawn_local(async move {
        let _ = JsFuture::from(p).await;
    });
}

pub fn remove_page(c: Ctx, key: f64) {
    quietly(draft_remove_page(&owner(c), key));
}

pub fn save_draft(c: Ctx, info: &str) {
    quietly(draft_save(&owner(c), info));
}

pub fn clear_draft(c: Ctx) {
    quietly(draft_clear(&owner(c)));
    c.scan_draft.set(0);
}

/// Seiten des angefangenen Scans zählen, für den Hinweis im Upload-Fenster
pub fn count_draft(c: Ctx) {
    spawn_local(async move { c.scan_draft.set(load_draft(c).await.keys.len()) });
}

fn change(c: Ctx, id: u32, f: impl FnOnce(&mut Kept)) {
    c.kept.update(|v| {
        if let Some(k) = v.iter_mut().find(|k| k.id == id) {
            f(k);
        }
    });
}

/// Liste neu lesen; ein anderer Tab kann etwas hinzugefügt oder erledigt haben
async fn refresh(c: Ctx) {
    let Ok(v) = JsFuture::from(store_list(&owner(c))).await else { return };
    let Some(mut list) = v.as_string().and_then(|s| serde_json::from_str::<Vec<Kept>>(&s).ok()) else { return };
    c.kept.update(|old| {
        for k in &mut list {
            if let Some(o) = old.iter().find(|o| o.id == k.id) {
                *k = o.clone();
            }
        }
        // Während des Lesens Gesichertes behalten
        let last = list.iter().map(|k| k.id).max().unwrap_or(0);
        list.extend(old.iter().filter(|o| o.id > last).cloned());
        *old = list;
    });
}

/// PDFs eines Scans samt Dokumentdatum auf dem Gerät sichern, alle oder keine.
/// Erst danach darf der Scanner schließen.
pub async fn keep(c: Ctx, files: &[(web_sys::File, Option<String>)]) -> Result<Vec<u32>, String> {
    let target = c.collection.get_untracked();
    let list: Vec<Kept> = files.iter().map(|(f, date)| Kept { name: f.name(), target, date: date.clone(), ..Default::default() }).collect();
    let (infos, data) = (js_sys::Array::new(), js_sys::Array::new());
    for (k, (f, _)) in list.iter().zip(files) {
        infos.push(&serde_json::to_string(k).map_err(|e| e.to_string())?.into());
        data.push(f);
    }
    let ids = JsFuture::from(store_add(&owner(c), &infos, &data)).await.ok().and_then(|v| v.dyn_into::<js_sys::Array>().ok());
    let ids: Vec<u32> = ids.iter().flat_map(|a| a.iter()).filter_map(|v| v.as_f64()).map(|v| v as u32).collect();
    if ids.len() != list.len() {
        return Err("Gerätespeicher nicht verfügbar".into());
    }
    c.kept.update(|v| v.extend(ids.iter().zip(list).map(|(id, k)| Kept { id: *id, ..k })));
    c.kept_hidden.set(false);
    Ok(ids)
}

/// Alle PDFs eines Scans hochladen; nach Gleichnamigem nur einmal fragen
pub async fn send_all(c: Ctx, ids: Vec<u32>) {
    if ids.len() > 1 {
        let kept: Vec<Kept> = c.kept.with_untracked(|v| v.iter().filter(|k| ids.contains(&k.id)).cloned().collect());
        let mut files = Vec::with_capacity(kept.len());
        for k in &kept {
            if let Some(f) = JsFuture::from(store_file(k.id, &k.name)).await.ok().and_then(|f| f.dyn_into::<web_sys::File>().ok()) {
                files.push((k.name.clone(), f, k.target));
            }
        }
        // Abgebrochen: alles bleibt liegen, bis der Benutzer entscheidet
        let Some(v) = ask_same_name(c, &files).await else { return };
        for k in kept {
            decide(c, k, v).await;
        }
    }
    let all = ids.len();
    for id in &ids {
        send(c, *id).await;
    }
    // Die Upload-Liste zeigt nur das letzte
    if all > 1 && c.kept.with_untracked(|v| !v.iter().any(|k| ids.contains(&k.id))) {
        c.notify(format!("{all} Dokumente gespeichert"), false);
    }
}

/// Merken, ob Gleichnamiges eine neue Version bekommt, auch für einen späteren Versuch
async fn decide(c: Ctx, mut k: Kept, as_version: bool) {
    k.as_version = Some(as_version);
    if let Ok(info) = serde_json::to_string(&k) {
        let _ = JsFuture::from(store_update(&owner(c), k.id, &info)).await;
    }
    change(c, k.id, |k| k.as_version = Some(as_version));
}

/// Hochladen und erst nach der Bestätigung vom Gerät löschen
pub async fn send(c: Ctx, id: u32) {
    let Some(k) = c.kept.with_untracked(|v| v.iter().find(|k| k.id == id && !k.busy).cloned()) else { return };
    change(c, id, |k| k.busy = true);
    let file = match JsFuture::from(store_file(id, &k.name)).await {
        Ok(f) => match f.dyn_into::<web_sys::File>() {
            Ok(f) => f,
            // In einem anderen Tab erledigt
            Err(_) => {
                c.kept.update(|v| v.retain(|k| k.id != id));
                return;
            }
        },
        Err(_) => return change(c, id, |k| k.failed("Gerätespeicher nicht lesbar".into(), js_sys::Date::now())),
    };
    let key = push_item(c, &k.name);
    let as_version = match k.as_version {
        Some(v) => v,
        None => {
            let Some(v) = ask_same_name(c, &[(k.name.clone(), file.clone(), k.target)]).await else {
                // Abgebrochen: bleibt liegen, bis der Benutzer entscheidet
                remove_item(c, key);
                return change(c, id, |k| k.busy = false);
            };
            decide(c, k.clone(), v).await;
            v
        }
    };
    match upload_dated(c, &file, k.target, false, as_version, k.date.as_deref()).await {
        Ok(r) => {
            let _ = JsFuture::from(store_remove(id)).await;
            c.kept.update(|v| v.retain(|k| k.id != id));
            finish(c, key, r, file, k.target);
            c.load_meta();
            c.reload();
        }
        Err(e) => {
            remove_item(c, key);
            store_persist();
            change(c, id, |k| k.failed(e, js_sys::Date::now()));
        }
    }
}

async fn send_due(c: Ctx) {
    refresh(c).await;
    let now = js_sys::Date::now();
    let due: Vec<u32> = c.kept.with_untracked(|v| v.iter().filter(|k| k.due(now)).map(|k| k.id).collect());
    // Ohne Server gar nicht erst die ganze Datei schicken
    if due.is_empty() || !gloo_net::http::Request::get(&c.api.url("/api/health")).send().await.is_ok_and(|r| r.ok()) {
        return;
    }
    for id in due {
        send(c, id).await;
    }
}

/// Liegengebliebenes nachreichen: beim Start, in Abständen und sobald wieder Netz da ist
pub fn start(c: Ctx) {
    c.kept.set(Vec::new());
    count_draft(c);
    let tick = move || spawn_local(send_due(c));
    let again = move || {
        c.kept.update(|v| v.iter_mut().for_each(|k| (k.next, k.tries) = (0.0, 0)));
        tick();
    };
    tick();
    let timer = set_interval_with_handle(
        move || {
            if c.kept.with_untracked(|v| !v.is_empty()) {
                tick();
            }
        },
        std::time::Duration::from_secs(15),
    )
    .ok();
    let online = window_event_listener(leptos::ev::online, move |_| again());
    let visible = window_event_listener(leptos::ev::visibilitychange, move |_| {
        if !document().hidden() {
            again();
        }
    });
    on_cleanup(move || {
        if let Some(t) = timer {
            t.clear();
        }
        online.remove();
        visible.remove();
    });
}

/// Zeilen im Upload-Fenster
#[component]
pub fn KeptScans() -> impl IntoView {
    let c = ctx();
    let save_as = move |id: u32, name: String| {
        spawn_local(async move {
            match JsFuture::from(store_file(id, &name)).await.ok().and_then(|f| f.dyn_into::<web_sys::File>().ok()) {
                Some(f) => store_save_as(&f),
                None => c.notify("Der Scan ist nicht mehr auf dem Gerät.", true),
            }
        });
    };
    let discard = move |id: u32, name: String| {
        dialog::confirm_then(
            dialog::confirm("Scan verwerfen?", format!("„{name}“ ist noch nicht auf dem Server und geht verloren.")).ok("Verwerfen").danger(),
            move || {
                spawn_local(async move {
                    match JsFuture::from(store_remove(id)).await {
                        Ok(_) => c.kept.update(|v| v.retain(|k| k.id != id)),
                        Err(_) => c.notify("Der Scan ließ sich nicht löschen.", true),
                    }
                })
            },
        );
    };
    let discard_draft = move || {
        dialog::confirm_then(
            dialog::confirm("Scan verwerfen?", "Die aufgenommenen Seiten gehen verloren.").ok("Verwerfen").danger(),
            move || clear_draft(c),
        );
    };
    view! {
        <Show when=move || { c.scan_draft.get() > 0 }>
            <li class="up-kept up-draft">
                <span class="ellipsis grow">"Angefangener Scan"</span>
                <button class="small" on:click=move |_| c.scan.set(true)>"Weiter"</button>
                <button class="icon danger" title="Verwerfen" aria-label="Verwerfen" on:click=move |_| discard_draft()><Icon name="trash" /></button>
                <span class="small up-kept-note muted">{move || match c.scan_draft.get() {
                    1 => "1 Seite auf diesem Gerät gesichert.".to_string(),
                    n => format!("{n} Seiten auf diesem Gerät gesichert."),
                }}</span>
            </li>
        </Show>
        <For each=move || c.kept.get().into_iter().filter(|k| !k.busy) key=|k| (k.id, k.error.clone()) let:k>
            {
                let id = k.id;
                let (name, name2) = (k.name.clone(), k.name.clone());
                view! {
                    <li class="up-kept">
                        <span class="ellipsis grow">{k.name.clone()}</span>
                        <button class="small" on:click=move |_| spawn_local(send(c, id))>"Hochladen"</button>
                        {(!crate::api::is_desktop()).then(|| view! {
                            <button class="icon" title="Als Datei speichern" aria-label="Als Datei speichern"
                                on:click=move |_| save_as(id, name.clone())><Icon name="download" /></button>
                        })}
                        <button class="icon danger" title="Verwerfen" aria-label="Verwerfen"
                            on:click=move |_| discard(id, name2.clone())><Icon name="trash" /></button>
                        <span class="small up-kept-note">
                            {if k.error.is_empty() { String::new() } else { format!("{} ", k.error) }}
                            <span class="muted">{if k.as_version.is_some() {
                                "Auf diesem Gerät gesichert, wird automatisch nachgeholt."
                            } else {
                                "Auf diesem Gerät gesichert, noch nicht hochgeladen."
                            }}</span>
                        </span>
                    </li>
                }
            }
        </For>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_later_each_time() {
        let mut k = Kept { as_version: Some(false), busy: true, ..Default::default() };
        assert!(!k.due(0.0));
        k.failed("weg".into(), 0.0);
        assert!(!k.due(RETRY_MS - 1.0) && k.due(RETRY_MS));
        k.failed("weg".into(), 0.0);
        assert!(!k.due(RETRY_MS) && k.due(4.0 * RETRY_MS));
        // Ohne Entscheidung über Gleichnamiges nie von selbst
        k.as_version = None;
        assert!(!k.due(f64::MAX));
    }

    #[test]
    fn stored_info() {
        let k = Kept { name: "Scan.pdf".into(), target: Some(3), as_version: Some(true), error: "x".into(), tries: 2, ..Default::default() };
        let back: Kept = serde_json::from_str(&serde_json::to_string(&k).unwrap()).unwrap();
        assert_eq!(back, Kept { error: String::new(), tries: 0, ..k });
    }
}
