// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Arbeitszeit → „Automatik“: Schlüssel, mit denen das Handy beim Betreten und Verlassen
//! eines WLANs stempelt, samt Anleitung für Android und iPhone.

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{WorkKey, WorkKeyInput, WorkKeyNew};

use super::work_times::ProjectSelect;
use crate::dialog;
use crate::icons::Icon;
use crate::state::ctx;
use crate::util::format_ts;

/// Text zum Übernehmen in die App auf dem Handy
#[component]
fn Copy(label: &'static str, #[prop(into)] text: String) -> impl IntoView {
    let c = ctx();
    let copy = text.clone();
    view! {
        <div class="work-copy small">
            <span class="muted">{label}</span>
            <code>{text}</code>
            <button type="button" class="icon" title="Kopieren" aria-label="Kopieren" on:click=move |_| {
                let t = copy.clone();
                spawn_local(async move {
                    if crate::js::copy(&t).await {
                        c.notify("Kopiert", false);
                    } else {
                        c.notify("Automatisches Kopieren nicht möglich, bitte markieren und kopieren", false);
                    }
                });
            }><Icon name="copy" class="sm" /></button>
        </div>
    }
}

#[component]
pub fn WorkKeys(open: RwSignal<bool>) -> impl IntoView {
    let c = ctx();
    let keys = RwSignal::new(Vec::<WorkKey>::new());
    let form = RwSignal::new(WorkKeyInput { name: "Handy".into(), ..Default::default() });
    let token = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let load = move || async move {
        match c.api.get::<Vec<WorkKey>>("/api/work-keys").await {
            Ok(v) => {
                let _ = keys.try_set(v);
            }
            Err(e) => c.notify(e, true),
        }
    };
    spawn_local(load());
    let handle = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "Escape" && !dialog::is_open() {
            ev.prevent_default();
            open.set(false);
        }
    });
    on_cleanup(move || handle.remove());
    let base = Some(c.api.base.get_untracked()).filter(|b| !b.is_empty()).unwrap_or_else(|| window().location().origin().unwrap_or_default());
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        spawn_local(async move {
            match c.api.send::<_, WorkKeyNew>("POST", "/api/work-keys", &form.get_untracked()).await {
                Ok(k) => {
                    let _ = token.try_set(Some(k.token));
                    load().await;
                }
                Err(e) => c.notify(e, true),
            }
            let _ = busy.try_set(false);
        });
    };
    let row = move |k: WorkKey| {
        let id = k.id;
        let title = format!("Auslöser „{}“ löschen?", k.data.name);
        let remove = move |_| {
            dialog::confirm_then(dialog::confirm(title.clone(), "Das Handy kann damit nicht mehr stempeln. Eingetragene Zeiten bleiben.").ok("Löschen").danger(), move || {
                spawn_local(async move {
                    if let Err(e) = c.api.send_empty::<()>("DELETE", &format!("/api/work-keys/{id}"), None).await {
                        c.notify(e, true);
                    }
                    load().await;
                })
            });
        };
        let info = [
            Some(if k.data.wlan.is_empty() { "jedes WLAN".to_string() } else { format!("WLAN {}", k.data.wlan) }),
            k.project,
            Some(k.last_used.map_or("noch nie benutzt".into(), |t| format!("zuletzt {}", format_ts(t)))),
        ];
        view! {
            <li class="work-project">
                <span class="grow">{k.data.name}<span class="muted small">{format!(" · {}", info.into_iter().flatten().collect::<Vec<_>>().join(" · "))}</span></span>
                <button class="icon" title="Löschen" aria-label="Löschen" on:click=remove><Icon name="trash" class="sm" /></button>
            </li>
        }
    };
    view! {
        <div class="modal-bg dialog-bg">
            <div class="card modal dialog contract-editor work-keys" role="dialog" aria-modal="true">
                <div class="dialog-head">
                    <h3>"Automatisch stempeln"</h3>
                    <button type="button" class="icon" title="Schließen" on:click=move |_| open.set(false)><Icon name="x" /></button>
                </div>
                <p class="muted small">"Dein Handy meldet Büro, wenn es in ein WLAN kommt oder es verlässt. Dafür braucht es einen Schlüssel und eine Automation. Der Schlüssel kann nur für dich stempeln."</p>
                <ul class="bank-list">{move || keys.get().into_iter().map(row).collect_view()}</ul>
                {move || match token.get() {
                    Some(t) => view! {
                        <div class="token-new">
                            <strong class="small">"Neuer Schlüssel, wird nur jetzt angezeigt. Trage ihn so auf dem Handy ein:"</strong>
                            <Copy label="Header Authorization" text=format!("Bearer {t}") />
                            <button on:click=move |_| token.set(None)>"Ausblenden"</button>
                        </div>
                    }.into_any(),
                    None => view! {
                        <form on:submit=submit>
                            <div class="contract-grid">
                                <label>"Neuer Auslöser"
                                    <input type="text" required=true prop:value=move || form.with(|f| f.name.clone()) on:input=move |ev| form.update(|f| f.name = event_target_value(&ev)) />
                                </label>
                                <label>"Nur im WLAN"
                                    <input type="text" placeholder="z. B. firma*" autocapitalize="off" prop:value=move || form.with(|f| f.wlan.clone())
                                        on:input=move |ev| form.update(|f| f.wlan = event_target_value(&ev)) />
                                </label>
                                <Show when=move || !c.projects.with(Vec::is_empty)>
                                    <label>"Projekt"
                                        <ProjectSelect value=Signal::derive(move || form.with(|f| f.project_id)) on_pick=Callback::new(move |p| form.update(|f| f.project_id = p)) />
                                    </label>
                                </Show>
                            </div>
                            <p class="muted small">"Ein * steht für beliebige Zeichen. Ohne Angabe stempelt jede Meldung."</p>
                            <button class="primary" type="submit" disabled=move || busy.get() || form.with(|f| f.name.trim().is_empty())><Icon name="plus" class="sm" />"Schlüssel erzeugen"</button>
                        </form>
                    }.into_any(),
                }}
                <Copy label="Kommen (POST)" text=format!("{base}/api/work-trigger/kommen?wlan=") />
                <Copy label="Gehen (POST)" text=format!("{base}/api/work-trigger/gehen") />
                <p class="muted small">"Hinter wlan= setzt die App den Namen des WLANs ein, Büro prüft ihn. Gehen ist freiwillig und beendet nur Zeiten, zu denen das Handy vorher Kommen gemeldet hat. Bist du innerhalb von 10 Minuten zurück, läuft die Zeit weiter."</p>
                <details class="small">
                    <summary>"Android (z. B. MacroDroid)"</summary>
                    <ol>
                        <li>"Neues Makro mit dem Auslöser WLAN-Statusänderung, verbunden mit einem beliebigen Netzwerk. Die App braucht dafür die Standortberechtigung."</li>
                        <li>"Aktion HTTP-Anfrage, Methode POST, mit der Adresse für Kommen. Ans Ende den Platzhalter der App für die SSID setzen."</li>
                        <li>"Den Header Authorization mit dem Schlüssel eintragen."</li>
                        <li>"Zweites Makro beim Trennen vom WLAN mit der Adresse für Gehen und demselben Header."</li>
                        <li>"Die App in den Akku-Einstellungen von der Optimierung ausnehmen."</li>
                    </ol>
                </details>
                <details class="small">
                    <summary>"iPhone (Kurzbefehle)"</summary>
                    <ol>
                        <li>"Unter Automation eine neue für WLAN anlegen, mit beliebigem Netzwerk oder den Netzen deiner Wahl, und „Sofort ausführen“ wählen."</li>
                        <li>"Aktion „Netzwerkdetails abrufen“ mit dem Netzwerknamen des WLANs."</li>
                        <li>"Aktion „Inhalte von URL abrufen“ mit der Adresse für Kommen, dahinter der Netzwerkname. Methode POST, Header Authorization mit dem Schlüssel."</li>
                        <li>"Bietet dein iPhone für WLAN auch das Verlassen an, ebenso eine Automation mit der Adresse für Gehen."</li>
                    </ol>
                </details>
                <div class="dialog-actions"><button class="primary" on:click=move |_| open.set(false)>"Fertig"</button></div>
            </div>
        </div>
    }
}
