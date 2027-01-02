// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Craft-Editoren (WordCraft, GridCraft, DeckCraft) als Vollbild-Ebene über der Oberfläche.
//!
//! Eingebettet wird die Vermittlungsseite `/craft-host/` des Servers (`crates/web/craft-host/`):
//! Sie lädt das Dokument über die API (Anmeldung im Fragment `#token=…`), bettet den Editor ein
//! und legt jedes „Speichern“ als neue Version ab. Ohne Verbindung merkt sie die Speicherung vor;
//! hochgeladen wird beim nächsten Öffnen oder beim Offline-Abgleich. Meldungen kommen per
//! `postMessage` (auch im Desktop-Client, wo der iframe einen anderen Ursprung hat).

use leptos::prelude::*;
use wasm_bindgen::prelude::*;

use crate::icons::Icon;
use crate::js::{craft_ask, craft_listen, craft_unlisten};
use crate::state::ctx;

const FRAME_ID: &str = "craft-frame";

/// So lange auf die Antwort „ungespeicherte Änderungen?“ warten, dann ohne Rückfrage schließen
const ASK_TIMEOUT_MS: u64 = 800;

#[component]
pub fn CraftEditor(id: i64, title: String, app: &'static str) -> impl IntoView {
    let c = ctx();
    let saved = RwSignal::new(false);
    let asking = RwSignal::new(0u32);
    let title = RwSignal::new(title);
    let name = RwSignal::new(if app.is_empty() { "Editor" } else { shared::craft_name(app) });

    let mut src = c.api.url(&format!("/craft-host/?doc={id}"));
    if !app.is_empty() {
        src.push_str("&app=");
        src.push_str(app);
    }
    if let Some(t) = c.api.token.get_untracked() {
        src.push_str("#token=");
        src.push_str(&String::from(js_sys::encode_uri_component(&t)));
    }

    let close_now = move || {
        craft_unlisten();
        c.craft_doc.set(None);
        if saved.get_untracked() {
            c.detail_refresh.update(|n| *n += 1);
            c.reload();
        }
    };

    let close = move || {
        if !craft_ask(FRAME_ID) {
            close_now();
            return;
        }
        let n = asking.get_untracked().wrapping_add(1).max(1);
        asking.set(n);
        set_timeout(
            move || {
                // Ebene evtl. schon zu (Antwort kam rechtzeitig): dann gibt es das Signal nicht mehr
                if asking.try_get_untracked() == Some(n) {
                    asking.set(0);
                    close_now();
                }
            },
            std::time::Duration::from_millis(ASK_TIMEOUT_MS),
        );
    };

    let cb = Closure::<dyn FnMut(String, String, bool)>::new(move |kind: String, text: String, modified: bool| {
        match kind.as_str() {
            "bereit" => {
                let n = shared::craft_name(&text);
                if n != "Editor" {
                    name.set(n);
                }
            }
            // „Speichern unter“: Der Editor bearbeitet jetzt das neue Dokument
            "titel" => title.set(text),
            "gespeichert" => {
                saved.set(true);
                c.notify(text, false);
                c.detail_refresh.update(|n| *n += 1);
                c.reload();
            }
            "vorgemerkt" => c.notify(text, false),
            "konflikt" => crate::offline::add_note(text),
            "fehler" => c.notify(text, true),
            "status" if asking.get_untracked() > 0 => {
                asking.set(0);
                if !modified {
                    close_now();
                } else {
                    crate::dialog::confirm_then(
                        crate::dialog::confirm("Ungespeicherte Änderungen", "Das Dokument hat ungespeicherte Änderungen. Trotzdem schließen?")
                            .ok("Schließen ohne Speichern")
                            .danger(),
                        close_now,
                    );
                }
            }
            _ => {}
        }
    });
    craft_listen(FRAME_ID, cb.as_ref().unchecked_ref());
    // Lebt, solange die Ebene offen ist; craft_unlisten löst die Verbindung
    cb.forget();
    on_cleanup(craft_unlisten);

    crate::nav::guard_back(close);

    view! {
        <div class="office-overlay">
            <div class="office-bar">
                <Icon name="file-pen" />
                <span class="grow ellipsis"><b>{move || title.get()}</b></span>
                <span class="muted small">{move || format!("{} – „Speichern“ legt eine neue Version an", name.get())}</span>
                <button class="primary" on:click=move |_| close()><Icon name="x" />"Schließen"</button>
            </div>
            <div class="office-frame-wrap">
                <iframe id=FRAME_ID src=src allow="clipboard-read; clipboard-write; fullscreen; local-fonts"></iframe>
            </div>
        </div>
    }
}

/// Einstellungen → Wartung: Versionen der Editoren (Craft, Tupfer) und Suche nach Updates
#[component]
pub fn WebAppsSection() -> impl IntoView {
    use leptos::task::spawn_local;
    use shared::WebAppInfo;
    let c = ctx();
    let list = RwSignal::new(Vec::<WebAppInfo>::new());
    let busy = RwSignal::new(false);
    spawn_local(async move {
        if let Ok(l) = c.api.get::<Vec<WebAppInfo>>("/api/webapps").await {
            list.set(l);
        }
    });
    let check = move |_| {
        busy.set(true);
        spawn_local(async move {
            match c.api.send::<_, Vec<WebAppInfo>>("POST", "/api/webapps/check", &serde_json::json!({})).await {
                Ok(l) => {
                    let errors = l.iter().filter(|a| a.error.is_some()).count();
                    list.set(l);
                    c.load_meta();
                    if errors > 0 {
                        c.notify(format!("Suche nach neuen Versionen: {errors} Fehler (siehe Liste)"), true);
                    } else {
                        c.notify("Editoren sind auf dem neuesten Stand", false);
                    }
                }
                Err(e) => c.notify(e, true),
            }
            busy.set(false);
        });
    };
    view! {
        <h3>"Editoren"</h3>
        <p class="muted small">
            "WordCraft, GridCraft, DeckCraft und der Tupfer Designer lädt der Server selbst von GitHub und hält sie aktuell (BUERO_WEBAPP_UPDATES, feste Versionen mit BUERO_WEBAPP_PIN)."
        </p>
        <table class="small webapps">
            <tbody>
                {move || list.get().into_iter().map(|a| {
                    let version = match (&a.version, &a.pinned) {
                        (None, Some(p)) if p == "off" => "abgeschaltet".to_string(),
                        (None, _) if a.auto_update => "noch nicht geladen".to_string(),
                        (None, _) => "nicht vorhanden".to_string(),
                        (Some(v), Some(p)) if p != "off" => format!("{v} (fest)"),
                        (Some(v), _) if a.bundled => format!("{v} (mitgeliefert)"),
                        (Some(v), _) => format!("{v} (nachgeladen)"),
                    };
                    let state = match (&a.error, &a.latest, a.checked_at) {
                        (Some(e), _, _) => format!("Fehler: {e}"),
                        (None, Some(l), Some(t)) if Some(l) != a.version.as_ref() => format!("neueste: {l} (geprüft {})", crate::util::format_ts(t)),
                        (None, _, Some(t)) => format!("aktuell (geprüft {})", crate::util::format_ts(t)),
                        _ if !a.auto_update => "automatisches Nachladen aus".to_string(),
                        _ => "noch nicht geprüft".to_string(),
                    };
                    view! { <tr><td><b>{a.name}</b></td><td>{version}</td><td class="muted">{state}</td></tr> }
                }).collect_view()}
            </tbody>
        </table>
        <div class="button-row">
            <button disabled=move || busy.get() on:click=check>
                {move || if busy.get() { "Suche läuft …" } else { "Jetzt nach neuen Versionen suchen" }}
            </button>
        </div>
    }
}
