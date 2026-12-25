// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Verschiebbare Trenner zwischen Seitenleiste, Dokumentliste und Detailansicht.
//! Die Breiten stehen als CSS-Variablen an `<html>` (auch die Titelleiste des Desktop-Clients
//! richtet sich danach) und bleiben im Browser gespeichert.
//! Ob sie ins Fenster passen, stellt zusätzlich das Stylesheet sicher (siehe `.layout`).

use leptos::ev::{KeyboardEvent, PointerEvent};
use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::api;

// Grenzen wie in style.css bei `.layout`
const SIDE_MIN: f64 = 180.0;
const SIDE_MAX: f64 = 0.4;
const MAIN_MIN: f64 = 260.0;
const DETAIL_MIN: f64 = 300.0;
/// Schritt der Pfeiltasten
const STEP: f64 = 20.0;

#[derive(Clone, Copy, PartialEq)]
pub enum Pane {
    /// Seitenleiste, Breite in Pixeln
    Sidebar,
    /// Detailansicht, Breite in Prozent (wächst mit dem Fenster)
    Detail,
}

impl Pane {
    fn key(self) -> &'static str {
        match self {
            Pane::Sidebar => "buero.width.sidebar",
            Pane::Detail => "buero.width.detail",
        }
    }
}

/// Eingestellte Breiten, `None` = Vorgabe
#[derive(Clone, Copy)]
pub struct Widths {
    sidebar: RwSignal<Option<f64>>,
    detail: RwSignal<Option<f64>>,
}

impl Widths {
    pub fn load() -> Self {
        let get = |p: Pane| api::load(p.key()).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite() && *v > 0.0);
        Self { sidebar: RwSignal::new(get(Pane::Sidebar)), detail: RwSignal::new(get(Pane::Detail)) }
    }

    fn signal(self, pane: Pane) -> RwSignal<Option<f64>> {
        match pane {
            Pane::Sidebar => self.sidebar,
            Pane::Detail => self.detail,
        }
    }

    /// `--side-w` und `--detail-w` laufend setzen; ohne sie gilt die Vorgabe des Stylesheets
    pub fn apply(self) {
        Effect::new(move |_| set_var("--side-w", self.sidebar.get().map(|w| format!("{w:.0}px"))));
        Effect::new(move |_| set_var("--detail-w", self.detail.get().map(|w| format!("{w:.2}%"))));
    }

    fn save(self, pane: Pane) {
        api::save(pane.key(), self.signal(pane).get_untracked().map(|v| format!("{v:.2}")).as_deref());
    }
}

fn set_var(name: &str, value: Option<String>) {
    let Some(root) = document().document_element().and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok()) else { return };
    let _ = match value {
        Some(v) => root.style().set_property(name, &v),
        None => root.style().remove_property(name).map(|_| ()),
    };
}

fn width_of(selector: &str) -> Option<f64> {
    document().query_selector(selector).ok()?.map(|e| e.get_bounding_client_rect().width())
}

/// Tatsächliche Breite des Bereichs in Pixeln
fn current(pane: Pane) -> Option<f64> {
    width_of(match pane {
        Pane::Sidebar => ".layout > .sidebar",
        Pane::Detail => ".layout > .detail",
    })
}

fn set_width(w: Widths, pane: Pane, px: f64) {
    let Some(total) = width_of(".layout").filter(|t| *t > 0.0) else { return };
    let value = match pane {
        Pane::Sidebar => px.min(total * SIDE_MAX).max(SIDE_MIN),
        Pane::Detail => {
            let side = current(Pane::Sidebar).unwrap_or(0.0);
            px.min(total - side - MAIN_MIN).max(DETAIL_MIN) / total * 100.0
        }
    };
    w.signal(pane).set(Some(value));
}

/// Während des Ziehens: Mauszeiger überall gleich, keine Textauswahl (siehe style.css)
fn mark_resizing(on: bool) {
    if let Some(root) = document().document_element() {
        let _ = root.class_list().toggle_with_force("resizing", on);
    }
}

#[component]
pub fn Splitter(pane: Pane, widths: Widths) -> impl IntoView {
    // Beim Ziehen: Mausposition und Breite zu Beginn
    let drag = StoredValue::new(None::<(f64, f64)>);
    // Nach rechts ziehen macht die Seitenleiste breiter, die Detailansicht schmaler
    let sign = if pane == Pane::Sidebar { 1.0 } else { -1.0 };

    let down = move |ev: PointerEvent| {
        if ev.button() != 0 || !ev.is_primary() {
            return;
        }
        let Some(width) = current(pane) else { return };
        if let Some(el) = ev.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
            let _ = el.set_pointer_capture(ev.pointer_id());
        }
        drag.set_value(Some((f64::from(ev.client_x()), width)));
        mark_resizing(true);
    };
    let moved = move |ev: PointerEvent| {
        let Some((x, width)) = drag.get_value() else { return };
        let dx = f64::from(ev.client_x()) - x;
        if dx != 0.0 || widths.signal(pane).get_untracked().is_some() {
            set_width(widths, pane, width + sign * dx);
        }
    };
    // Loslassen und Abbruch enden beide hier
    let end = move |_: PointerEvent| {
        if drag.get_value().is_some() {
            drag.set_value(None);
            mark_resizing(false);
            widths.save(pane);
        }
    };
    let reset = move || {
        widths.signal(pane).set(None);
        widths.save(pane);
    };
    let keydown = move |ev: KeyboardEvent| {
        if ev.ctrl_key() || ev.alt_key() || ev.meta_key() {
            return;
        }
        let dir = match ev.key().as_str() {
            "ArrowLeft" => -1.0,
            "ArrowRight" => 1.0,
            "Enter" => {
                ev.prevent_default();
                return reset();
            }
            _ => return,
        };
        ev.prevent_default();
        if let Some(width) = current(pane) {
            set_width(widths, pane, width + sign * dir * STEP);
            widths.save(pane);
        }
    };
    // Verschwindet der Trenner mitten im Ziehen (Detailansicht geschlossen), nichts zurücklassen
    on_cleanup(move || {
        if drag.try_get_value().flatten().is_some() {
            mark_resizing(false);
        }
    });

    view! {
        <div class=if pane == Pane::Sidebar { "splitter side" } else { "splitter detail-side" }
            role="separator" aria-orientation="vertical" tabindex="0"
            aria-label=if pane == Pane::Sidebar { "Breite der Seitenleiste" } else { "Breite der Detailansicht" }
            title="Ziehen ändert die Breite, Doppelklick setzt sie zurück"
            on:pointerdown=down
            on:pointermove=moved
            on:lostpointercapture=end
            on:dblclick=move |_| reset()
            on:keydown=keydown></div>
    }
}
