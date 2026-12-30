// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Knopf „Durchsuchbar machen“ bei gescannten PDFs ohne Textebene

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::SearchableStatus;

use crate::icons::Icon;
use crate::state::ctx;

#[component]
pub fn SearchableButton(id: i64) -> impl IntoView {
    let c = ctx();
    let status = RwSignal::new(SearchableStatus::default());
    let sending = RwSignal::new(false);
    let url = format!("/api/documents/{id}/searchable");
    let load = {
        let url = url.clone();
        move || {
            let url = url.clone();
            spawn_local(async move {
                // Ohne Verbindung oder Antwort fehlt nur der Knopf
                let Ok(s) = c.api.get::<SearchableStatus>(&url).await else { return };
                let Some(before) = status.try_get_untracked() else { return };
                let done = before.running && !s.running;
                let error = s.error.clone();
                status.try_set(s);
                if done {
                    match error {
                        Some(e) => c.notify(e, true),
                        None => {
                            c.notify("Neue Version mit durchsuchbarem Text gespeichert", false);
                            c.detail_refresh.update(|r| *r += 1);
                            c.reload();
                        }
                    }
                }
            });
        }
    };
    load();
    let poll = set_interval_with_handle(
        move || {
            if status.try_get_untracked().is_some_and(|s| s.running) {
                load();
            }
        },
        std::time::Duration::from_secs(2),
    )
    .ok();
    on_cleanup(move || {
        if let Some(h) = poll {
            h.clear();
        }
    });

    let start = move |_| {
        let url = url.clone();
        sending.set(true);
        spawn_local(async move {
            match c.api.send_empty::<()>("POST", &url, None).await {
                // Erst jetzt: Sonst hielte eine Abfrage dazwischen sie für schon fertig
                Ok(()) => {
                    status.try_update(|s| s.running = true);
                }
                Err(e) => c.notify(e, true),
            }
            sending.try_set(false);
        });
    };
    view! {
        <Show when=move || status.with(|s| s.available)>
            <button title="Erkannten Text unsichtbar über den Scan legen, damit er sich in der PDF suchen, markieren und kopieren lässt. Speichert eine neue Version, die bisherige bleibt erhalten."
                disabled=move || sending.get() || status.with(|s| s.running) on:click=start.clone()>
                <Icon name="search" />{move || if status.with(|s| s.running) { "Wird durchsuchbar …" } else { "Durchsuchbar machen" }}
            </button>
        </Show>
    }
}
