// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use leptos::prelude::*;
use leptos::task::spawn_local;
use std::collections::HashMap;

use shared::{BulkUpdate, Collection, CollectionInput, DocumentSummary, SameNameItem, UploadResult};
use wasm_bindgen::JsCast;

use crate::components::scan_store::KeptScans;
use crate::dialog;
use crate::icons::Icon;
use crate::state::{ctx, Ctx, UploadAgain, UploadItem, UploadRetry};

pub fn pick_files(list: Option<web_sys::FileList>) -> Vec<web_sys::File> {
    let Some(list) = list else { return Vec::new() };
    (0..list.length()).filter_map(|i| list.get(i)).collect()
}

/// Lädt Dateien hoch (max. 3 gleichzeitig). Ist eine Sammlung ausgewählt,
/// landen die Dokumente direkt darin.
pub fn start_uploads(c: Ctx, files: Vec<web_sys::File>) {
    let target = c.collection.get_untracked();
    start_uploads_to(c, files.into_iter().map(|f| (f.name(), f, target)).collect());
}

/// Lädt Dateien hoch, jede in ihre Sammlung: (angezeigter Name, Datei, Sammlung).
/// Gibt es dort schon gleichnamige Dokumente, wird vorher gefragt, ob die
/// Dateien deren neue Version werden (Vorgabe) oder eigene Dokumente.
fn start_uploads_to(c: Ctx, files: Vec<(String, web_sys::File, Option<i64>)>) {
    if files.is_empty() {
        return;
    }
    spawn_local(async move {
        if let Some(as_version) = ask_same_name(c, &files).await {
            queue_uploads(c, files, as_version);
        }
    });
}

/// Gleichnamige Dokumente am Ziel? `Some(true)`: als neue Version speichern,
/// `Some(false)`: eigene Dokumente (auch wenn es keine gibt oder die Abfrage
/// scheitert), `None`: abgebrochen
pub async fn ask_same_name(c: Ctx, files: &[(String, web_sys::File, Option<i64>)]) -> Option<bool> {
    let items: Vec<SameNameItem> =
        files.iter().map(|(_, f, t)| SameNameItem { filename: f.name(), collection_id: *t }).collect();
    let Ok(found) = c.api.send::<_, Vec<Option<DocumentSummary>>>("POST", "/api/documents/same-name", &items).await else {
        return Some(false);
    };
    let names: Vec<String> = files.iter().zip(&found).filter(|(_, d)| d.is_some()).map(|((_, f, _), _)| f.name()).collect();
    if names.is_empty() {
        return Some(false);
    }
    let first = files.first().and_then(|(_, _, t)| *t);
    let place = if files.iter().all(|(_, _, t)| *t == first) {
        match first {
            Some(id) => format!("in „{}“", c.collection_name(id)),
            None => "im Eingang".to_string(),
        }
    } else {
        "in ihrer Sammlung".to_string()
    };
    let text = match names.as_slice() {
        [one] => format!("„{one}“ gibt es {place} schon."),
        many => {
            let shown: Vec<String> = many.iter().take(3).map(|n| format!("„{n}“")).collect();
            let more = if many.len() > 3 { " …" } else { "" };
            format!("{} Dateien gibt es {place} schon: {}{more}", many.len(), shown.join(", "))
        }
    };
    let answer = dialog::confirm("Gibt es schon", text)
        .select(vec![
            ("version".into(), "Als neue Version speichern".into()),
            ("new".into(), "Als eigenes Dokument hochladen".into()),
        ])
        .ok("Hochladen")
        .ask()
        .await?;
    Some(answer.value == "version")
}

/// Dateien in die Warteschlange; `as_version`: gleichnamige Dokumente am
/// Ziel bekommen eine neue Version
fn queue_uploads(c: Ctx, files: Vec<(String, web_sys::File, Option<i64>)>, as_version: bool) {
    let base_key = next_key(c);
    c.uploads.update(|u| {
        u.retain(|x| x.is_open());
        for (i, (name, _, _)) in files.iter().enumerate() {
            let key = base_key + i as u32;
            u.push(UploadItem { key, name: name.clone(), status: "waiting".into(), message: String::new(), doc_id: None, retry: None, again: None });
        }
    });
    let jobs: Vec<(u32, web_sys::File, Option<i64>)> =
        files.into_iter().enumerate().map(|(i, (_, f, t))| (base_key + i as u32, f, t)).collect();
    let queue = std::rc::Rc::new(std::cell::RefCell::new(std::collections::VecDeque::from(jobs)));
    for _ in 0..3 {
        let queue = queue.clone();
        spawn_local(async move {
            loop {
                let next = queue.borrow_mut().pop_front();
                let Some((key, file, target)) = next else { break };
                run(c, key, file, target, as_version).await;
            }
            c.load_meta();
            c.reload();
        });
    }
}

async fn run(c: Ctx, key: u32, file: web_sys::File, target: Option<i64>, as_version: bool) {
    set_status(c, key, "uploading", "", None);
    match upload_one(c, &file, target, false, as_version).await {
        Ok(r) => finish(c, key, r, file, target),
        Err(e) => {
            // erst die Daten, dann der Status: die Liste rendert je (key, status)
            set_again(c, key, Some(UploadAgain { file, target, as_version }));
            set_status(c, key, "error", &e, None);
        }
    }
}

/// Ergebnis eines gelungenen Uploads anzeigen
pub fn finish(c: Ctx, key: u32, r: UploadResult, file: web_sys::File, target: Option<i64>) {
    if r.new_version {
        let msg = format!("Version {}", r.document.version);
        set_status(c, key, "version", &msg, Some(r.document.id));
    } else if r.duplicate {
        let msg = format!("schon vorhanden als „{}“", r.document.title);
        let retry = UploadRetry { file, target, existing: r.document.id, linked: r.linked_collections };
        set_retry(c, key, Some(retry));
        set_status(c, key, "duplicate", &msg, Some(r.document.id));
    } else {
        set_status(c, key, "done", "", Some(r.document.id));
    }
}

/// Fehlgeschlagenen Upload wiederholen
fn upload_again(c: Ctx, key: u32) {
    let Some(a) = c.uploads.with_untracked(|u| u.iter().find(|x| x.key == key).and_then(|x| x.again.clone())) else { return };
    set_again(c, key, None);
    spawn_local(async move {
        run(c, key, a.file, a.target, a.as_version).await;
        c.load_meta();
        c.reload();
    });
}

fn next_key(c: Ctx) -> u32 {
    c.uploads.with_untracked(|u| u.iter().map(|x| x.key).max().unwrap_or(0)) + 1
}

/// Eintrag für einen schon laufenden Upload
pub fn push_item(c: Ctx, name: &str) -> u32 {
    let key = next_key(c);
    let item = UploadItem { key, name: name.into(), status: "uploading".into(), message: String::new(), doc_id: None, retry: None, again: None };
    c.uploads.update(|u| {
        u.retain(|x| x.is_open());
        u.push(item);
    });
    key
}

pub fn remove_item(c: Ctx, key: u32) {
    c.uploads.update(|u| u.retain(|x| x.key != key));
}

/// Abgelegter Eintrag: Pfad (Ordner/…/Name) und Datei (`None`: Ordner)
type DropEntry = (Vec<String>, Option<web_sys::File>);

fn parse_entries(v: &wasm_bindgen::JsValue) -> Vec<DropEntry> {
    let Some(arr) = v.dyn_ref::<js_sys::Array>() else { return Vec::new() };
    arr.iter()
        .filter_map(|o| {
            let path = js_sys::Reflect::get(&o, &"path".into()).ok()?;
            let path: Vec<String> = path.dyn_ref::<js_sys::Array>()?.iter().filter_map(|p| p.as_string()).collect();
            let file = js_sys::Reflect::get(&o, &"file".into()).ok().and_then(|f| f.dyn_into::<web_sys::File>().ok());
            (!path.is_empty()).then_some((path, file))
        })
        .collect()
}

fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Ordner abgelegt: Ordner werden Sammlungen (in der gewählten Sammlung bzw.
/// ganz oben), Unterordner Untersammlungen; vorhandene gleichnamige Sammlungen
/// werden weiterverwendet. Danach die Dateien in ihre Sammlung hochladen.
async fn upload_folders(c: Ctx, entries: Vec<DropEntry>) {
    let base = c.collection.get_untracked();
    let mut known: Vec<Collection> = c.collections.get_untracked();
    let mut dirs: Vec<&Vec<String>> = entries.iter().filter(|(_, f)| f.is_none()).map(|(p, _)| p).collect();
    dirs.sort_by_key(|p| p.len());
    let mut target: HashMap<Vec<String>, i64> = HashMap::new();
    let mut created = 0usize;
    let mut failed: Vec<String> = Vec::new();
    for dir in dirs {
        let name = dir.last().cloned().unwrap_or_default();
        let parent = if dir.len() == 1 {
            base
        } else {
            match target.get(&dir[..dir.len() - 1]) {
                Some(p) => Some(*p),
                None => continue, // übergeordneter Ordner fehlgeschlagen
            }
        };
        let find = |list: &[Collection]| list.iter().find(|x| x.parent_id == parent && same_name(&x.name, &name)).map(|x| x.id);
        let id = match find(&known) {
            Some(id) => Some(id),
            None => {
                let input = CollectionInput { name: Some(name.trim().to_string()), parent_id: Some(parent.unwrap_or(0)), color: None, ai_locked: None };
                match c.api.send::<_, Collection>("POST", "/api/collections", &input).await {
                    Ok(col) => {
                        created += 1;
                        let id = col.id;
                        known.push(col);
                        Some(id)
                    }
                    Err(e) => {
                        // Evtl. inzwischen angelegt: Liste neu holen
                        if let Ok(v) = c.api.get::<Vec<Collection>>("/api/collections").await {
                            known = v;
                        }
                        let id = find(&known);
                        if id.is_none() {
                            failed.push(format!("{name}: {e}"));
                        }
                        id
                    }
                }
            }
        };
        if let Some(id) = id {
            target.insert(dir.clone(), id);
        }
    }
    if created > 0 {
        c.notify(format!("{created} Sammlung(en) angelegt"), false);
    }
    if !failed.is_empty() {
        c.notify(format!("Sammlung anlegen: {}", failed.join(", ")), true);
    }
    c.load_meta();
    let files: Vec<(String, web_sys::File, Option<i64>)> = entries
        .into_iter()
        .filter_map(|(path, file)| {
            let file = file?;
            let coll = if path.len() == 1 { base } else { Some(*target.get(&path[..path.len() - 1])?) };
            Some((path.join("/"), file, coll))
        })
        .collect();
    start_uploads_to(c, files);
}

/// Eine Datei hochladen; `always_new`: gleichen Inhalt nicht als Duplikat
/// erkennen; `as_version`: gleichnamiges Dokument am Ziel bekommt eine neue Version
pub async fn upload_one(
    c: Ctx,
    file: &web_sys::File,
    target: Option<i64>,
    always_new: bool,
    as_version: bool,
) -> Result<UploadResult, String> {
    upload_dated(c, file, target, always_new, as_version, None).await
}

/// Wie [`upload_one`], mit Dokumentdatum (`JJJJ-MM-TT`)
pub async fn upload_dated(
    c: Ctx,
    file: &web_sys::File,
    target: Option<i64>,
    always_new: bool,
    as_version: bool,
    date: Option<&str>,
) -> Result<UploadResult, String> {
    let form = web_sys::FormData::new().map_err(|_| "Formular".to_string())?;
    if let Some(t) = target {
        let _ = form.append_with_str("collection_ids", &t.to_string());
    }
    if always_new {
        let _ = form.append_with_str("always_new", "1");
    }
    if as_version {
        let _ = form.append_with_str("same_name", "version");
    }
    if let Some(d) = date {
        let _ = form.append_with_str("document_date", d);
    }
    let _ = form.append_with_blob_and_filename("file", file, &file.name());
    let r = c.api.upload::<Vec<UploadResult>>("/api/documents", form).await?;
    r.into_iter().next().ok_or_else(|| "Leere Antwort".to_string())
}

/// Duplikat doch als eigenes Dokument anlegen. Die Zuordnung, die der erste
/// Upload dem vorhandenen Dokument gegeben hat, wird wieder entfernt.
fn upload_separately(c: Ctx, key: u32) {
    let Some(retry) = c.uploads.with_untracked(|u| u.iter().find(|x| x.key == key).and_then(|x| x.retry.clone())) else {
        return;
    };
    set_retry(c, key, None);
    set_status(c, key, "uploading", "", None);
    spawn_local(async move {
        match upload_one(c, &retry.file, retry.target, true, false).await {
            Ok(r) => {
                if !retry.linked.is_empty() {
                    let undo = BulkUpdate { ids: vec![retry.existing], remove_collections: retry.linked.clone(), ..Default::default() };
                    let _ = c.api.send_empty("POST", "/api/documents/bulk", Some(&undo)).await;
                }
                set_status(c, key, "done", "", Some(r.document.id));
            }
            Err(e) => {
                let existing = retry.existing;
                set_retry(c, key, Some(retry));
                set_status(c, key, "duplicate", &format!("eigenes Dokument fehlgeschlagen: {e}"), Some(existing));
            }
        }
        c.load_meta();
        c.reload();
    });
}

fn set_retry(c: Ctx, key: u32, retry: Option<UploadRetry>) {
    c.uploads.update(|u| {
        if let Some(x) = u.iter_mut().find(|x| x.key == key) {
            x.retry = retry;
        }
    });
}

fn set_again(c: Ctx, key: u32, again: Option<UploadAgain>) {
    c.uploads.update(|u| {
        if let Some(x) = u.iter_mut().find(|x| x.key == key) {
            x.again = again;
        }
    });
}

fn set_status(c: Ctx, key: u32, status: &str, msg: &str, doc: Option<i64>) {
    c.uploads.update(|u| {
        if let Some(x) = u.iter_mut().find(|x| x.key == key) {
            x.status = status.into();
            x.message = msg.into();
            x.doc_id = doc;
        }
    });
}

#[component]
pub fn UploadPanel() -> impl IntoView {
    let c = ctx();
    let kept = Memo::new(move |_| !c.kept_hidden.get() && (c.scan_draft.get() > 0 || c.kept.with(|k| k.iter().any(|k| !k.busy))));
    view! {
        <Show when=move || kept.get() || c.uploads.with(|u| !u.is_empty())>
            <div class="uploads card">
                <div class="uploads-head">
                    <strong>{move || {
                        let (done, all) = c.uploads.with(|u| (u.iter().filter(|x| x.status != "waiting" && x.status != "uploading").count(), u.len()));
                        if all == 0 { "Noch nicht hochgeladen".to_string() } else { format!("Upload {done}/{all}") }
                    }}</strong>
                    <button class="icon" title="Ausblenden" aria-label="Ausblenden" on:click=move |_| {
                        c.uploads.update(|u| u.retain(|x| x.status == "uploading" || x.status == "waiting"));
                        c.kept_hidden.set(true);
                    }><Icon name="x" /></button>
                </div>
                <ul>
                    <Show when=move || kept.get()><KeptScans /></Show>
                    <For each=move || c.uploads.get() key=|u| (u.key, u.status.clone()) let:u>
                        <li class=format!("up-{}", u.status) on:click=move |_| if let Some(id) = u.doc_id { c.selected.set(Some(id)) }>
                            <span class="ellipsis grow">{u.name.clone()}</span>
                            <span class="small">{match u.status.as_str() {
                                "waiting" => "wartet".into_any(),
                                "uploading" => "lädt …".into_any(),
                                "done" => view! { <Icon name="check" class="ok" /> }.into_any(),
                                _ => u.message.clone().into_any(),
                            }}</span>
                            {u.again.is_some().then(|| {
                                let key = u.key;
                                view! { <button class="small" on:click=move |ev| { ev.stop_propagation(); upload_again(c, key); }>"Erneut versuchen"</button> }
                            })}
                            {u.retry.is_some().then(|| {
                                let key = u.key;
                                view! {
                                    <button class="small" title="Trotzdem als eigenes Dokument mit diesem Namen anlegen (der Inhalt wird nicht doppelt gespeichert)"
                                        on:click=move |ev| { ev.stop_propagation(); upload_separately(c, key); }>
                                        "Eigenes Dokument"
                                    </button>
                                }
                            })}
                        </li>
                    </For>
                </ul>
            </div>
        </Show>
    }
}

/// Dateien irgendwo ins Fenster ziehen
#[component]
pub fn DropOverlay() -> impl IntoView {
    let c = ctx();
    let active = RwSignal::new(false);
    let has_files = |ev: &web_sys::DragEvent| {
        ev.data_transfer().map(|d| d.types().includes(&"Files".into(), 0)).unwrap_or(false)
    };
    let _ = window_event_listener(leptos::ev::dragover, move |ev| {
        if has_files(&ev) {
            ev.prevent_default();
            active.set(true);
        }
    });
    let _ = window_event_listener(leptos::ev::dragleave, move |ev| {
        // Fenster verlassen
        if ev.client_x() <= 0 || ev.client_y() <= 0 || ev.related_target().is_none() {
            active.set(false);
        }
    });
    let _ = window_event_listener(leptos::ev::drop, move |ev| {
        active.set(false);
        if has_files(&ev) {
            ev.prevent_default();
            let Some(dt) = ev.data_transfer() else { return };
            // Ordner? Die Einträge gibt es nur jetzt, während des Ereignisses
            let entries = crate::js::drop_entries(&dt);
            let files = pick_files(dt.files());
            spawn_local(async move {
                match wasm_bindgen_futures::JsFuture::from(entries).await {
                    Ok(v) if !v.is_null() => upload_folders(c, parse_entries(&v)).await,
                    _ => start_uploads(c, files),
                }
            });
        }
    });
    view! {
        <Show when=move || active.get()>
            <div class="drop-overlay">
                <div>
                    "Dateien oder Ordner hier ablegen"
                    <div class="small">{move || match c.collection.get() {
                        Some(id) => format!("→ in Sammlung „{}“", c.collection_name(id)),
                        None => "→ in den Eingang".to_string(),
                    }}</div>
                    <div class="small">"Ordner werden zu Sammlungen"</div>
                </div>
            </div>
        </Show>
    }
}
