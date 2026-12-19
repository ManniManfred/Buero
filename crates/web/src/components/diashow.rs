// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Diashow für Bilder und Videos als Vollbild-Ebene.
//!
//! Die Ansicht selbst ist JavaScript (`crates/web/diashow/`) und wird erst beim Öffnen
//! geladen. Büro gibt ihr alle Bilder und Videos der angezeigten Liste mit – mit
//! derselben Suche, Sammlung, denselben Filtern und derselben Sortierung, auch über die
//! erste Seite der Liste hinaus.
//!
//! In der Adresse steht `diashow/<id>`; `diashow/0` heißt „erstes Bild der Liste“.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use shared::{DocumentDetail, DocumentSummary, ListResponse};
use wasm_bindgen::prelude::*;

use crate::js::{diashow_close, diashow_open};
use crate::state::{ctx, Ctx};

/// Größte Seite der Dokumentliste, die der Server liefert
const LIST_PAGE: usize = 500;
/// Höchstens so viele Bilder und Videos in einer Diashow
const MAX_ITEMS: usize = 5000;

/// Bild oder Video, das die Diashow zeigen kann?
pub fn is_media(kind: &str) -> bool {
    kind == "image" || kind == "video"
}

/// Eintrag für die Diashow (siehe `diashow/index.js`)
#[derive(Serialize, Clone)]
pub struct Slide {
    pub id: i64,
    pub title: String,
    pub kind: String,
    pub url: String,
    /// Vorschaubild, leer = keins
    pub thumb: String,
}

fn slide(c: &Ctx, d: &DocumentSummary) -> Slide {
    Slide {
        id: d.id,
        title: d.title.clone(),
        kind: d.kind.clone(),
        url: c.api.file_url(&format!("/api/documents/{}/file?v={}", d.id, d.version)),
        thumb: if d.has_thumbnail {
            c.api.file_url(&format!("/api/documents/{}/thumbnail?v={}", d.id, d.updated_at))
        } else {
            String::new()
        },
    }
}

/// Alle Bilder und Videos der angezeigten Liste, in ihrer Reihenfolge
async fn media_in_view(c: Ctx) -> Result<Vec<DocumentSummary>, String> {
    let mut all = Vec::new();
    let mut offset = 0;
    loop {
        let page = c.api.get::<ListResponse>(&format!("/api/documents?{}", c.list_query(LIST_PAGE, offset))).await?;
        let n = page.items.len();
        all.extend(page.items.into_iter().filter(|d| is_media(&d.kind)));
        offset += n;
        if n == 0 || offset as u64 >= page.total || all.len() >= MAX_ITEMS {
            break;
        }
    }
    all.truncate(MAX_ITEMS);
    Ok(all)
}

/// Bilder für die Diashow und das, mit dem sie beginnt
async fn slide_list(c: Ctx, start: i64) -> Result<(Vec<DocumentSummary>, usize), String> {
    let list = media_in_view(c).await?;
    if start == 0 {
        if list.is_empty() {
            return Err("Hier gibt es keine Bilder oder Videos".into());
        }
        return Ok((list, 0));
    }
    if let Some(i) = list.iter().position(|d| d.id == start) {
        return Ok((list, i));
    }
    // Nicht in der Liste (z. B. Lesezeichen): nur dieses Bild
    let d = c.api.get::<DocumentDetail>(&format!("/api/documents/{start}")).await?.summary;
    if !is_media(&d.kind) {
        return Err("Das Dokument ist kein Bild und kein Video".into());
    }
    Ok((vec![d], 0))
}

/// Startknopf für die Werkzeugleiste: nur, wenn die Liste Bilder oder Videos enthält
#[component]
pub fn DiashowButton() -> impl IntoView {
    let c = ctx();
    move || {
        c.results.with(|r| r.iter().any(|d| is_media(&d.kind))).then(|| view! {
            <button class="small" title="Alle Bilder und Videos dieser Liste als Diashow zeigen"
                on:click=move |_| { c.diashow_play.set(true); c.diashow.set(Some(0)); }>
                <crate::icons::Icon name="play" class="sm" />"Diashow"
            </button>
        })
    }
}

#[component]
pub fn Diashow() -> impl IntoView {
    let c = ctx();
    let root = NodeRef::<leptos::html::Div>::new();
    // Die Ansicht wechselt selbst; spätere Änderungen von `c.diashow` bauen sie nicht neu auf
    let start = c.diashow.get_untracked().unwrap_or(0);
    let play = c.diashow_play.get_untracked();
    c.diashow_play.set(false);
    let alive = Arc::new(AtomicBool::new(true));
    let alive_cleanup = alive.clone();
    crate::player::pause();

    Effect::new(move |done: Option<bool>| {
        if done == Some(true) {
            return true;
        }
        let Some(el) = root.get() else { return false };
        let alive = alive.clone();
        spawn_local(async move {
            let res = slide_list(c, start).await;
            if !alive.load(Ordering::Relaxed) {
                return;
            }
            let (list, index) = match res {
                Ok(r) => r,
                Err(e) => {
                    c.notify(e, true);
                    c.diashow.set(None);
                    return;
                }
            };
            let slides: Vec<Slide> = list.iter().map(|d| slide(&c, d)).collect();
            let json = serde_json::to_string(&slides).unwrap_or_else(|_| "[]".into());
            // Wechsel: nur die Adresse anpassen (ersetzt den Verlaufseintrag, siehe nav.rs)
            let on_change = Closure::<dyn FnMut(f64)>::new(move |id: f64| {
                if alive.load(Ordering::Relaxed) {
                    c.diashow.set(Some(id as i64));
                }
            });
            let on_close = Closure::<dyn FnMut()>::new(move || c.diashow.set(None));
            let on_error = Closure::<dyn FnMut(String)>::new(move |e: String| {
                c.notify(e, true);
                c.diashow.set(None);
            });
            diashow_open(
                &el,
                &json,
                index,
                play,
                on_change.as_ref().unchecked_ref(),
                on_close.as_ref().unchecked_ref(),
                on_error.as_ref().unchecked_ref(),
            );
            // Leben so lange wie die Ansicht; nach diashow_close ruft sie niemand mehr
            on_change.forget();
            on_close.forget();
            on_error.forget();
        });
        true
    });
    on_cleanup(move || {
        alive_cleanup.store(false, Ordering::Relaxed);
        diashow_close();
    });

    view! { <div class="diashow-layer" node_ref=root></div> }
}

/// Diashow auf der Freigabeseite: zeigt `slides` ab `index`, `on_close` beim Schließen
#[component]
pub fn PublicDiashow(slides: Vec<Slide>, index: usize, on_close: Callback<()>) -> impl IntoView {
    let root = NodeRef::<leptos::html::Div>::new();
    let json = serde_json::to_string(&slides).unwrap_or_else(|_| "[]".into());
    crate::player::pause();
    Effect::new(move |done: Option<bool>| {
        if done == Some(true) {
            return true;
        }
        let Some(el) = root.get() else { return false };
        let on_change = Closure::<dyn FnMut(f64)>::new(|_: f64| {});
        let close = on_close;
        let on_close = Closure::<dyn FnMut()>::new(move || close.run(()));
        let on_error = Closure::<dyn FnMut(String)>::new(move |e: String| {
            leptos::logging::warn!("{e}");
            close.run(());
        });
        diashow_open(
            &el,
            &json,
            index,
            true,
            on_change.as_ref().unchecked_ref(),
            on_close.as_ref().unchecked_ref(),
            on_error.as_ref().unchecked_ref(),
        );
        on_change.forget();
        on_close.forget();
        on_error.forget();
        true
    });
    on_cleanup(diashow_close);
    view! { <div class="diashow-layer" node_ref=root></div> }
}
