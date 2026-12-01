// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Eigener Titel und eigenes Logo (Einstellungen → Erscheinungsbild) statt „Büro“ und
//! dem Ordner-Symbol: in der Seitenleiste, der Titelleiste des Desktop-Clients, bei der
//! Anmeldung, auf Freigabeseiten, im Fenstertitel und als Favicon.

use std::sync::OnceLock;

use gloo_net::http::Request;
use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::Branding;

use crate::icons::Icon;

/// Standard-Titel
pub const DEFAULT_TITLE: &str = "Büro";

struct State {
    branding: RwSignal<Branding>,
    /// Server-Adresse (Desktop-Client), leer = gleicher Ursprung
    base: RwSignal<String>,
}

fn state() -> &'static State {
    static S: OnceLock<State> = OnceLock::new();
    S.get_or_init(|| State { branding: RwSignal::new(Branding::default()), base: RwSignal::new(String::new()) })
}

/// Titel der Oberfläche (eigener oder „Büro“)
pub fn title() -> String {
    state().branding.with(|b| b.title.clone()).unwrap_or_else(|| DEFAULT_TITLE.to_string())
}

/// Adresse des eigenen Logos, `None` = Standard-Logo
pub fn logo_url() -> Option<String> {
    let s = state();
    s.branding.with(|b| b.logo).map(|v| format!("{}/api/public/branding/logo?v={v}", s.base.get()))
}

/// Aktueller Stand (z. B. für die Einstellungen)
pub fn current() -> Branding {
    state().branding.get_untracked()
}

/// Neuen Stand übernehmen (nach dem Speichern in den Einstellungen)
pub fn set(b: Branding) {
    state().branding.set(b);
    apply_document();
}

/// Vom Server laden (`base`: Server-Adresse, leer = gleicher Ursprung)
pub fn load(base: &str) {
    let s = state();
    s.base.set(base.to_string());
    let url = format!("{base}/api/public/branding");
    spawn_local(async move {
        if let Ok(r) = Request::get(&url).send().await {
            if r.ok() {
                if let Ok(b) = r.json::<Branding>().await {
                    set(b);
                }
            }
        }
    });
}

/// Fenstertitel (nur wenn er noch der Standard ist bzw. auf den Titel endet) und Favicon
fn apply_document() {
    let doc = document();
    let t = doc.title();
    let new_title = title();
    // „<Etwas> – <Titel>“ bzw. „<Titel> – Dokumente“: den Titel-Teil austauschen
    let replaced = match t.rsplit_once(" – ") {
        Some((_, tail)) if tail == "Dokumente" => format!("{new_title} – Dokumente"),
        Some((head, _)) => format!("{head} – {new_title}"),
        None => new_title.clone(),
    };
    doc.set_title(&replaced);
    if let Ok(Some(link)) = doc.query_selector("link[rel~='icon']") {
        let href = logo_url().unwrap_or_else(|| "/favicon.svg".to_string());
        // Standard-Favicon von Trunk hat einen Hash im Namen: beim ersten Mal merken
        let original = link.get_attribute("data-original").or_else(|| link.get_attribute("href"));
        if let Some(o) = &original {
            let _ = link.set_attribute("data-original", o);
        }
        let href = if logo_url().is_some() { href } else { original.unwrap_or(href) };
        let _ = link.set_attribute("href", &href);
        if logo_url().is_some() {
            let _ = link.remove_attribute("type");
        }
    }
}

/// Logo und Titel; `version`: Versionsnummer dahinter
#[component]
pub fn Brand(#[prop(optional)] version: bool) -> impl IntoView {
    view! {
        {move || match logo_url() {
            Some(u) => view! { <img class="brand-logo brand-img" src=u alt="" /> }.into_any(),
            None => view! { <Icon name="logo" class="brand-logo" /> }.into_any(),
        }}
        {move || title()}
        {version.then(|| view! { <span class="brand-version" title="Version">{crate::util::version()}</span> })}
    }
}
