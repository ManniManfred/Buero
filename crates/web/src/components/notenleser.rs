// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Noten-Ansicht für MuseScore-Dateien (`.mscz`, `.mscx`) als Vollbild-Ebene.
//!
//! Die Ansicht selbst ist JavaScript aus dem NotenLeser (`crates/web/notenleser/`,
//! siehe `HERKUNFT.md`) und wird erst beim Öffnen geladen. Büro gibt ihr die Liste
//! der Lieder mit: Ist eine Sammlung gewählt, alle MuseScore-Dokumente dieser
//! Sammlung (nach Titel sortiert, mit „inkl. Untersammlungen“ auch aus diesen),
//! sonst die MuseScore-Dokumente der angezeigten Liste. Wischen nach oben/unten
//! wechselt das Lied.
//!
//! In der Adresse steht `noten/<id>`; `noten/0` heißt „erstes Lied der Sammlung“.
//!
//! Mit „Bearbeiten“ lassen sich die Noten ändern (Tonhöhen, Längen, Pausen, Haltebögen,
//! Takte, Titel). Die Ansicht ändert dabei die MuseScore-Datei selbst und speichert sie
//! über `on_save` als neue Version des Dokuments.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use shared::{DocumentDetail, DocumentSummary, ListResponse};
use wasm_bindgen::prelude::*;

use crate::js::{noten_preview_close, noten_preview_open, notenleser_close, notenleser_open, notenleser_request_close};
use crate::state::{ctx, Ctx};

/// Größte Seite der Dokumentliste, die der Server liefert
const LIST_PAGE: usize = 500;

/// MuseScore-Datei, die die Noten-Ansicht lesen kann?
pub fn is_score(filename: &str) -> bool {
    matches!(shared::extension_of(filename).to_ascii_lowercase().as_str(), "mscz" | "mscx")
}

#[derive(Serialize)]
struct Song {
    id: i64,
    name: String,
    url: String,
    /// Version der Datei, auf der eine Bearbeitung beruht
    version: i64,
}

fn file_url(c: &Ctx, d: &DocumentSummary) -> String {
    c.api.file_url(&format!("/api/documents/{}/file?v={}", d.id, d.version))
}

fn song(c: &Ctx, d: &DocumentSummary) -> Song {
    Song { id: d.id, name: d.title.clone(), url: file_url(c, d), version: d.version }
}

/// Antwort auf ein Speichern an die Ansicht
#[derive(Serialize)]
struct Saved {
    version: i64,
    url: String,
}

/// Bearbeitete MuseScore-Datei als neue Version speichern. `basis`: Version, auf der
/// die Bearbeitung beruht (gibt es inzwischen eine neuere, lehnt der Server ab);
/// `None` speichert trotzdem.
async fn save(c: Ctx, id: i64, filename: &str, bytes: &js_sys::Uint8Array, basis: Option<i64>) -> Result<Saved, String> {
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type("application/octet-stream");
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&js_sys::Array::of1(bytes), &opts)
        .map_err(|_| "Speichern nicht möglich")?;
    let form = web_sys::FormData::new().map_err(|_| "Speichern nicht möglich")?;
    form.append_with_blob_and_filename("file", &blob, filename).map_err(|_| "Speichern nicht möglich")?;
    let path = match basis {
        Some(v) => format!("/api/documents/{id}/versions?basis={v}"),
        None => format!("/api/documents/{id}/versions"),
    };
    let d: DocumentSummary = c.api.upload(&path, form).await?;
    Ok(Saved { version: d.version, url: file_url(&c, &d) })
}

/// Titel natürlich vergleichen: „Lied 2“ vor „Lied 10“, Groß-/Kleinschreibung egal
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn chunks(s: &str) -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = Vec::new();
        for ch in s.to_lowercase().chars() {
            let digit = ch.is_ascii_digit();
            match out.last_mut() {
                Some((d, part)) if *d == digit => part.push(ch),
                _ => out.push((digit, ch.to_string())),
            }
        }
        out
    }
    let (ca, cb) = (chunks(a), chunks(b));
    for (x, y) in ca.iter().zip(cb.iter()) {
        let ord = if x.0 && y.0 {
            let (tx, ty) = (x.1.trim_start_matches('0'), y.1.trim_start_matches('0'));
            tx.len().cmp(&ty.len()).then_with(|| tx.cmp(ty))
        } else {
            x.1.cmp(&y.1)
        };
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    ca.len().cmp(&cb.len())
}

/// Alle MuseScore-Dokumente einer Sammlung, nach Titel sortiert
async fn collection_scores(c: Ctx, collection: i64, include_sub: bool) -> Result<Vec<DocumentSummary>, String> {
    let mut all = Vec::new();
    let mut offset = 0;
    loop {
        let mut path = format!("/api/documents?collections={collection}&hide_children=true&limit={LIST_PAGE}&offset={offset}");
        if !include_sub {
            path.push_str("&direct=true");
        }
        let page = c.api.get::<ListResponse>(&path).await?;
        let n = page.items.len();
        all.extend(page.items.into_iter().filter(|d| is_score(&d.original_filename)));
        offset += n;
        if n == 0 || offset as u64 >= page.total {
            break;
        }
    }
    all.sort_by(|a, b| natural_cmp(&a.title, &b.title));
    Ok(all)
}

/// Lieder für die Ansicht und das Lied, mit dem sie beginnt
async fn song_list(
    c: Ctx,
    start: i64,
    collection: Option<i64>,
    include_sub: bool,
    shown: Vec<DocumentSummary>,
) -> Result<(Vec<DocumentSummary>, usize), String> {
    let list = match collection {
        Some(col) => collection_scores(c, col, include_sub).await?,
        None => shown.into_iter().filter(|d| is_score(&d.original_filename)).collect(),
    };
    if start == 0 {
        if list.is_empty() {
            return Err("Hier gibt es keine MuseScore-Dateien (.mscz, .mscx)".into());
        }
        return Ok((list, 0));
    }
    if let Some(i) = list.iter().position(|d| d.id == start) {
        return Ok((list, i));
    }
    // Nicht in der Sammlung bzw. Liste (z. B. Lesezeichen): nur dieses Lied
    let d = c.api.get::<DocumentDetail>(&format!("/api/documents/{start}")).await?.summary;
    if !is_score(&d.original_filename) {
        return Err("Das Dokument ist keine MuseScore-Datei".into());
    }
    Ok((vec![d], 0))
}

#[component]
pub fn NotenLeser() -> impl IntoView {
    let c = ctx();
    let root = NodeRef::<leptos::html::Div>::new();
    // Die Ansicht wechselt Lieder selbst; spätere Änderungen von `c.noten` (beim
    // Wechsel) bauen sie nicht neu auf, daher hier nur der Anfang.
    let start = c.noten.get_untracked().unwrap_or(0);
    let edit = c.noten_edit.get_untracked();
    c.noten_edit.set(false);
    let collection = c.collection.get_untracked();
    let include_sub = c.include_sub.get_untracked();
    let shown = StoredValue::new(c.results.get_untracked());
    // Ansicht noch offen? (späte Antworten und Rückrufe dürfen nichts mehr tun)
    let alive = Arc::new(AtomicBool::new(true));
    let alive_cleanup = alive.clone();
    crate::player::pause();

    Effect::new(move |done: Option<bool>| {
        if done == Some(true) {
            return true;
        }
        let Some(el) = root.get() else { return false };
        let shown = shown.get_value();
        let alive = alive.clone();
        spawn_local(async move {
            let res = song_list(c, start, collection, include_sub, shown).await;
            if !alive.load(Ordering::Relaxed) {
                return;
            }
            let (list, index) = match res {
                Ok(r) => r,
                Err(e) => {
                    c.notify(e, true);
                    c.noten.set(None);
                    return;
                }
            };
            let songs: Vec<Song> = list.iter().map(|d| song(&c, d)).collect();
            let filenames: HashMap<i64, String> = list.iter().map(|d| (d.id, d.original_filename.clone())).collect();
            let json = serde_json::to_string(&songs).unwrap_or_else(|_| "[]".into());
            let sounds = if c.features.get_untracked().notenleser_sounds {
                c.api.url("/notenleser/sounds/")
            } else {
                String::new()
            };
            // Liedwechsel: nur die Adresse anpassen (ersetzt den Verlaufseintrag, siehe nav.rs)
            let on_change = Closure::<dyn FnMut(f64)>::new(move |id: f64| {
                if alive.load(Ordering::Relaxed) {
                    c.noten.set(Some(id as i64));
                }
            });
            let on_close = Closure::<dyn FnMut()>::new(move || c.noten.set(None));
            let on_error = Closure::<dyn FnMut(String)>::new(move |e: String| {
                c.notify(e, true);
                c.noten.set(None);
            });
            // Speichern: Promise mit {version, url} als JSON, bei Fehlern mit der Meldung abgelehnt
            let on_save = Closure::<dyn FnMut(f64, js_sys::Uint8Array, f64) -> js_sys::Promise>::new(
                move |id: f64, bytes: js_sys::Uint8Array, basis: f64| {
                    let id = id as i64;
                    let filename = filenames.get(&id).cloned().unwrap_or_else(|| "noten.mscz".into());
                    let basis = (basis >= 0.0).then_some(basis as i64);
                    wasm_bindgen_futures::future_to_promise(async move {
                        match save(c, id, &filename, &bytes, basis).await {
                            Ok(saved) => {
                                c.detail_refresh.update(|n| *n += 1);
                                c.reload();
                                Ok(JsValue::from_str(&serde_json::to_string(&saved).unwrap_or_default()))
                            }
                            Err(e) => Err(js_sys::Error::new(&e).into()),
                        }
                    })
                },
            );
            notenleser_open(
                &el,
                &json,
                index,
                &sounds,
                crate::util::version(),
                on_change.as_ref().unchecked_ref(),
                on_close.as_ref().unchecked_ref(),
                on_error.as_ref().unchecked_ref(),
                on_save.as_ref(),
                if edit { r#"{"edit":true}"# } else { "" },
                &JsValue::NULL,
            );
            // Leben so lange wie die Ansicht; nach notenleser_close ruft sie niemand mehr
            on_change.forget();
            on_close.forget();
            on_error.forget();
            on_save.forget();
        });
        true
    });
    // „Zurück“ schließt wie ✕: bei ungespeicherten Änderungen fragt die Ansicht erst nach
    crate::nav::guard_back(move || {
        if !notenleser_request_close() {
            c.noten.set(None);
        }
    });
    on_cleanup(move || {
        alive_cleanup.store(false, Ordering::Relaxed);
        notenleser_close();
    });

    view! { <div class="notenleser-layer" node_ref=root></div> }
}

/// Vorschau einer MuseScore-Datei: alle Seiten untereinander. Bei Änderung der
/// Adresse (z. B. neue Version) baut die umgebende Ansicht die Komponente neu auf.
#[component]
pub fn ScorePreview(
    /// Adresse der MuseScore-Datei
    url: String,
    /// CSS-Klasse des Rahmens (Größe)
    #[prop(into)]
    class: String,
) -> impl IntoView {
    let root = NodeRef::<leptos::html::Div>::new();
    let error = RwSignal::new(None::<String>);
    let view_id = StoredValue::new(None::<u32>);

    Effect::new(move |done: Option<bool>| {
        if done == Some(true) {
            return true;
        }
        let Some(el) = root.get() else { return false };
        let on_error = Closure::<dyn FnMut(String)>::new(move |e: String| error.set(Some(e)));
        let id = noten_preview_open(&el, &url, on_error.as_ref().unchecked_ref());
        // Fehlerrückruf lebt so lange wie die Seite (noten_preview_close macht ihn wirkungslos)
        on_error.forget();
        view_id.set_value(Some(id));
        true
    });
    on_cleanup(move || {
        if let Some(id) = view_id.try_get_value().flatten() {
            noten_preview_close(id);
        }
    });

    view! {
        <div class=format!("noten-frame {class}")>
            <div class="noten-seiten" class:hidden=move || error.get().is_some() node_ref=root>
                <div class="muted center">"Lade…"</div>
            </div>
            {move || error.get().map(|e| view! { <div class="pdf-error muted">{e}</div> })}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering::{Equal, Greater, Less};

    #[test]
    fn natural_order() {
        assert_eq!(natural_cmp("Lied 2", "Lied 10"), Less);
        assert_eq!(natural_cmp("lied 2", "Lied 2"), Equal);
        assert_eq!(natural_cmp("Marsch", "Andante"), Greater);
        assert_eq!(natural_cmp("Nr. 007", "Nr. 7b"), Less);
        assert!(is_score("Marsch.MSCZ") && is_score("a.mscx") && !is_score("a.pdf"));
    }
}
