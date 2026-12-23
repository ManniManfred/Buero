// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Rahmen um eine Vorschau, der sie im Vollbild zeigen kann – für alle Dokumenttypen
//! ohne eigene Vollbild-Ansicht (Text, Markdown, E-Mail, Audio, erkannter Text …).
//!
//! Der Inhalt bleibt im Dokument an seinem Platz, nur der Rahmen legt sich über alles:
//! so läuft z. B. ein Audio weiter und die Vorschau lädt nicht neu.

use leptos::prelude::*;
use wasm_bindgen::prelude::*;

use crate::icons::Icon;
use crate::js::{frame_full, frame_unfull};

#[component]
pub fn PreviewFrame(
    /// Titel für die Kopfleiste im Vollbild
    #[prop(into)]
    title: String,
    /// CSS-Klasse des Rahmens (Größe außerhalb des Vollbilds)
    #[prop(into)]
    class: String,
    /// Vollbild an/aus; beim Beenden (Esc, ✕) setzt der Rahmen es zurück
    full: RwSignal<bool>,
    #[prop(optional)]
    node_ref: NodeRef<leptos::html::Div>,
    children: Children,
) -> impl IntoView {
    Effect::new(move |was: Option<bool>| {
        let on = full.get();
        if on && was != Some(true) {
            if let Some(el) = node_ref.get_untracked() {
                let on_exit = Closure::<dyn FnMut()>::new(move || {
                    full.try_set(false);
                });
                frame_full(&el, on_exit.as_ref().unchecked_ref());
                // Nach frame_unfull ruft ihn niemand mehr
                on_exit.forget();
            }
        } else if !on && was == Some(true) {
            frame_unfull();
        }
        on
    });
    on_cleanup(move || {
        if full.try_get_untracked() == Some(true) {
            frame_unfull();
        }
    });

    view! {
        <div class=format!("preview-frame {class}") class:full=move || full.get() node_ref=node_ref>
            <div class="preview-bar">
                <span class="ellipsis grow">{title}</span>
                <button class="icon" title="Vollbild verlassen (Esc)" on:click=move |_| full.set(false)><Icon name="x" /></button>
            </div>
            <div class="preview-body">{children()}</div>
        </div>
    }
}
