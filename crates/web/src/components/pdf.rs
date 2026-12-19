// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! PDF-Vorschau mit eigener Ansicht (pdf.js, `crates/web/pdfansicht/`, siehe `HERKUNFT.md`).
//!
//! Zeigt das PDF Seite für Seite: Wischen, Tippen an den Rand oder die Pfeiltasten blättern,
//! Aufziehen bzw. Doppeltippen vergrößert, „Vollbild“ legt die Ansicht über alles. Die
//! zuletzt gelesene Seite merkt sich die Ansicht je `key` im Browser.

use leptos::prelude::*;
use wasm_bindgen::prelude::*;

use crate::js::{pdf_close, pdf_open};

/// PDF-Vorschau. Bei Änderung der Adresse (z. B. neue Version) baut die umgebende
/// Ansicht die Komponente neu auf.
#[component]
pub fn PdfView(
    /// Adresse der PDF-Datei
    url: String,
    /// Titel für die Kopfleiste im Vollbild
    #[prop(into)]
    title: String,
    /// Schlüssel für „zuletzt gelesene Seite“ (leer = nicht merken)
    #[prop(into, optional)]
    key: String,
    /// Adresse zum Herunterladen (Knopf im Vollbild), leer = keiner
    #[prop(into, optional)]
    download_url: String,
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
        let id = pdf_open(&el, &url, &title, &key, false, &download_url, &JsValue::NULL, on_error.as_ref().unchecked_ref());
        // Fehlerrückruf lebt so lange wie die Seite (pdf_close macht ihn wirkungslos)
        on_error.forget();
        view_id.set_value(Some(id));
        true
    });
    on_cleanup(move || {
        if let Some(id) = view_id.try_get_value().flatten() {
            pdf_close(id);
        }
    });

    // Die Ansicht verwaltet den inneren Rahmen selbst; die Fehlermeldung steht daneben
    view! {
        <div class=format!("pdf-frame {class}")>
            <div class="pdf-host" node_ref=root></div>
            {move || error.get().map(|e| view! { <div class="pdf-error muted">{e}</div> })}
        </div>
    }
}

/// PDF-Dokument? (Art „pdf“ oder MIME-Typ)
pub fn is_pdf(kind: &str, mime: &str) -> bool {
    kind == "pdf" || mime == "application/pdf"
}
