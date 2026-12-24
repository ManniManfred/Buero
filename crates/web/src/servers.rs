// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Desktop-Client: mehrere Büro-Server. Die Oberfläche zeigt immer einen
//! (`buero.server`/`buero.token`, wie bei nur einem Server); die Liste aller
//! Server mit ihren Anmeldungen steht daneben. Die Sync-Ordner aller Server
//! laufen gleichzeitig, auch die der gerade nicht angezeigten.

use std::cell::RefCell;
use std::collections::HashSet;

use gloo_net::http::Request;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::api::{self, invoke, is_desktop};
use crate::icons::Icon;
use crate::state::{ctx, Ctx};

const KEY_SERVERS: &str = "buero.servers";
/// So oft werden Sync-Ordner noch nicht erreichter Server erneut verbunden
const RETRY: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Server {
    pub url: String,
    pub name: String,
    #[serde(default)]
    pub token: Option<String>,
    /// Angemeldet (auch ohne Token, wenn der Server kein Passwort verlangt)
    #[serde(default)]
    pub logged_in: bool,
}

pub fn list() -> Vec<Server> {
    api::load(KEY_SERVERS).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn store(l: &[Server]) {
    api::save(KEY_SERVERS, serde_json::to_string(l).ok().as_deref());
}

/// Adresse vereinheitlichen; ohne Angabe `https://`
pub fn normalize(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    if u.is_empty() || u.starts_with("http://") || u.starts_with("https://") {
        u.to_string()
    } else {
        format!("https://{u}")
    }
}

/// Vorgeschlagener Name: der Rechnername
fn default_name(url: &str) -> String {
    let s = url.split_once("://").map_or(url, |(_, r)| r);
    s.split('/').next().unwrap_or(s).to_string()
}

/// Server in die Liste aufnehmen, falls er fehlt
pub fn ensure(url: &str) {
    let mut l = list();
    if !url.is_empty() && !l.iter().any(|s| s.url == url) {
        l.push(Server { url: url.into(), name: default_name(url), token: None, logged_in: false });
        store(&l);
    }
}

/// Anmeldung eines Servers merken bzw. (`logged_in: false`) verwerfen
pub fn set_login(url: &str, token: Option<String>, logged_in: bool) {
    let mut l = list();
    if let Some(s) = l.iter_mut().find(|s| s.url == url) {
        s.token = token;
        s.logged_in = logged_in;
        store(&l);
    }
}

pub fn token_of(url: &str) -> Option<String> {
    list().into_iter().find(|s| s.url == url)?.token
}

#[derive(Deserialize)]
struct KnownServer {
    server: String,
    name: String,
    configured: bool,
}

/// Der Browser schreibt seinen Speicher verzögert, nach einem Absturz kann ein
/// Server fehlen. Seine Sync-Ordner kennt der Client noch: wieder aufnehmen.
fn restore(c: Ctx, known: &[KnownServer]) {
    let mut l = list();
    for k in known.iter().filter(|k| k.configured) {
        if !l.iter().any(|s| s.url == k.server) {
            l.push(Server { url: k.server.clone(), name: k.name.clone(), token: None, logged_in: false });
            store(&l);
            c.api.servers_changed.notify();
            c.notify(format!("Bitte bei „{}“ neu anmelden, bis dahin ruhen dessen Sync-Ordner.", k.name), true);
        }
    }
}

/// Dem Client die Server nennen (er führt je Server eigene Einstellungen).
/// Liefert die Adressen, für die Sync-Ordner eingerichtet sind.
pub async fn announce(c: Ctx) -> Vec<String> {
    let l = list();
    if l.is_empty() {
        return Vec::new();
    }
    let servers: Vec<_> = l.iter().map(|s| json!({ "server": s.url, "name": s.name })).collect();
    let args = json!({ "servers": servers, "active": c.api.base.get_untracked() });
    match invoke::<Vec<KnownServer>>("servers_set", args).await {
        Ok(known) => {
            restore(c, &known);
            known.into_iter().filter(|k| k.configured).map(|k| k.server).collect()
        }
        Err(e) => {
            c.notify(format!("Einstellungen der Sync-Ordner: {e}"), true);
            Vec::new()
        }
    }
}

/// Andere Ansicht laden: ohne Filter und Auswahl des bisherigen Servers
fn restart() {
    if let Ok(h) = window().history() {
        let path = window().location().pathname().unwrap_or_else(|_| "/".into());
        let _ = h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&path));
    }
    let _ = window().location().reload();
}

/// Oberfläche auf einen anderen Server umstellen
pub fn switch(c: Ctx, url: &str) {
    if url != c.api.base.get_untracked() {
        c.api.set_server(url);
        restart();
    }
}

thread_local! {
    /// Server, deren abgelaufene Anmeldung schon gemeldet ist
    static REPORTED: RefCell<HashSet<String>> = RefCell::default();
}

/// Sync-Ordner der gerade nicht angezeigten Server verbinden, solange nötig
/// immer wieder (z. B. Rechner erst später im passenden Netz)
pub fn sync_others(c: Ctx) {
    let done = StoredValue::new(HashSet::<String>::new());
    let pass = move || {
        spawn_local(async move {
            let active = c.api.base.get_untracked();
            let configured = announce(c).await;
            for s in list() {
                if s.url == active || !s.logged_in || !configured.contains(&s.url) || done.with_value(|d| d.contains(&s.url)) {
                    continue;
                }
                spawn_local(async move {
                    if connect(c, &s).await {
                        done.update_value(|d| {
                            d.insert(s.url.clone());
                        });
                    }
                });
            }
        });
    };
    pass();
    set_interval(pass, RETRY);
}

/// `true`: erledigt (verbunden oder Anmeldung abgelaufen), sonst später erneut
async fn connect(c: Ctx, s: &Server) -> bool {
    let mut req = Request::get(&format!("{}/api/auth/status", s.url));
    if let Some(t) = &s.token {
        req = req.header("Authorization", &format!("Bearer {t}"));
    }
    // Nicht erreichbar: still weiter versuchen
    let Ok(r) = req.send().await else { return false };
    let Ok(status) = r.json::<shared::AuthStatus>().await else { return false };
    if !status.authenticated {
        set_login(&s.url, None, false);
        c.notify(format!("Die Anmeldung bei „{}“ ist abgelaufen. Dessen Sync-Ordner ruhen, bis du dich dort neu anmeldest.", s.name), true);
        return true;
    }
    let args = json!({ "server": s.url, "token": s.token, "loggedIn": true });
    match invoke::<crate::components::drive::DriveStatus>("drive_sync", args).await {
        Ok(_) => true,
        Err(e) => {
            // Dieselbe Meldung nicht jede Minute wiederholen
            let new = REPORTED.with(|r| r.borrow_mut().insert(format!("{}\n{e}", s.url)));
            if new {
                c.notify(format!("Sync-Ordner von „{}“: {e}", s.name), true);
            }
            false
        }
    }
}

/// Umschalter in der Titelleiste, sobald es mehrere Server gibt
#[component]
pub fn ServerSwitch() -> impl IntoView {
    let c = ctx();
    let servers = Memo::new(move |_| {
        c.api.servers_changed.track();
        c.api.base.track();
        list()
    });
    view! {
        <Show when=move || is_desktop() && servers.with(|s| s.len() > 1)>
            <select class="tb-server" title="Server wechseln" aria-label="Server"
                on:change=move |ev| switch(c, &event_target_value(&ev))>
                {move || {
                    let base = c.api.base.get();
                    let l = servers.get();
                    let known = l.iter().any(|s| s.url == base);
                    view! {
                        {(!known).then(|| view! { <option value=base.clone() selected=true>"Neuer Server"</option> })}
                        {l.into_iter().map(|s| {
                            let selected = s.url == base;
                            view! { <option value=s.url selected=selected>{s.name}</option> }
                        }).collect_view()}
                    }
                }}
            </select>
        </Show>
    }
}

/// Bekannte Server zur Auswahl (Seite „Server verbinden“)
#[component]
pub fn KnownServers() -> impl IntoView {
    let c = ctx();
    view! {
        {(!list().is_empty()).then(|| view! {
            <p class="muted small">"Eingerichtete Server:"</p>
            {list().into_iter().map(|s| {
                let url = s.url.clone();
                view! {
                    <button type="button" title=s.url.clone() on:click=move |_| {
                        c.api.set_server(&url);
                        restart();
                    }>{s.name}</button>
                }
            }).collect_view()}
        })}
    }
}

/// Einstellungen → Allgemein: Server verwalten
#[component]
pub fn ServerSection() -> impl IntoView {
    let c = ctx();
    let servers = RwSignal::new(list());
    let new_url = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let refresh = move || {
        servers.set(list());
        c.api.servers_changed.notify();
    };

    let rename = move |url: String, name: String| {
        let name = name.trim().to_string();
        let mut l = list();
        if let Some(s) = l.iter_mut().find(|s| s.url == url) {
            s.name = if name.is_empty() { default_name(&url) } else { name };
        }
        store(&l);
        refresh();
        spawn_local(async move {
            announce(c).await;
        });
    };
    let relocate = move |old: String| {
        spawn_local(async move {
            let Some(new) = crate::dialog::prompt("Adresse ändern", "Neue Adresse des Servers").value(old.clone()).ok("Weiter").ask_text().await else { return };
            let new = normalize(&new);
            if new.is_empty() || new == old {
                return;
            }
            if list().iter().any(|s| s.url == new) {
                c.notify("Dieser Server ist schon eingerichtet.", true);
                return;
            }
            let relocate = |force: bool| {
                let args = json!({ "from": old, "to": new, "token": token_of(&old), "force": force });
                async move {
                    let r = invoke::<bool>("server_move", args).await;
                    r.map_err(|e| c.notify(e, true)).ok()
                }
            };
            let Some(moved) = relocate(false).await else { return };
            if !moved {
                let ok = crate::dialog::confirm(
                    "Anderer Server?",
                    "Deine Anmeldung gilt unter der neuen Adresse nicht. Ob dort derselbe Server antwortet, lässt sich damit \
                     nicht feststellen. Bist du nur abgemeldet, melde dich zuerst unter der bisherigen Adresse an, dann \
                     bleiben die Sync-Ordner erhalten. Beim Fortfahren werden sie bei Windows abgemeldet: Nur online \
                     vorhandene Dateien verschwinden aus dem Ordner (in Büro bleiben sie), und zum Neuverbinden muss er leer sein.",
                )
                .ok("Trotzdem ändern")
                .danger()
                .ask_ok()
                .await;
                if !ok || relocate(true).await.is_none() {
                    return;
                }
            }
            let mut l = list();
            if let Some(s) = l.iter_mut().find(|s| s.url == old) {
                s.url = new.clone();
            }
            store(&l);
            if c.api.base.get_untracked() == old {
                c.api.set_server(&new);
                restart();
            } else if let Some(s) = l.into_iter().find(|s| s.url == new && s.logged_in) {
                connect(c, &s).await;
            }
            refresh();
        });
    };
    let remove = move |s: Server| {
        spawn_local(async move {
            let mut text = "Der Client meldet sich dort ab und trennt dessen Sync-Ordner. Geladene Dateien bleiben in den \
                            Ordnern, nur online vorhandene verschwinden dort. Auf dem Server ändert sich nichts."
                .to_string();
            if let Some(w) = crate::draft::warning(&s.url) {
                text = format!("{w} {text}");
            }
            let ok = crate::dialog::confirm(format!("„{}“ entfernen?", s.name), text)
            .ok("Entfernen")
            .danger()
            .ask_ok()
            .await;
            if !ok {
                return;
            }
            busy.set(true);
            let r = invoke::<()>("server_remove", json!({ "server": s.url })).await;
            busy.set(false);
            if let Err(e) = r {
                c.notify(e, true);
                return;
            }
            let mut l = list();
            l.retain(|x| x.url != s.url);
            store(&l);
            crate::draft::clear(&s.url);
            // Sitzung beenden, soweit erreichbar
            if let Some(t) = &s.token {
                let _ = Request::post(&format!("{}/api/auth/logout", s.url))
                    .header("Authorization", &format!("Bearer {t}"))
                    .send()
                    .await;
            }
            if c.api.base.get_untracked() == s.url {
                c.api.set_server(l.first().map(|x| x.url.as_str()).unwrap_or_default());
                restart();
            }
            refresh();
        });
    };
    let add = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let url = normalize(&new_url.get_untracked());
        if !url.is_empty() {
            // Aufgenommen wird er, sobald er antwortet (siehe `check` in main.rs)
            switch(c, &url);
        }
    };

    view! {
        <h3>"Server"</h3>
        <p class="muted small">
            "Büro kann mit mehreren Servern arbeiten. Angezeigt wird immer einer; gewechselt wird hier oder oben in der "
            "Titelleiste. Sync-Ordner richtest du je Server ein, sie gleichen alle gleichzeitig ab."
        </p>
        <ul class="folder-list">
            {move || servers.get().into_iter().map(|s| {
                let active = s.url == c.api.base.get_untracked();
                let (u1, u2, u3) = (s.url.clone(), s.url.clone(), s.url.clone());
                let gone = s.clone();
                view! {
                    <li>
                        <div class="folder-head">
                            <Icon name="logo" />
                            <input type="text" maxlength="60" aria-label="Name" title="Name (zum Ändern anklicken)"
                                prop:value=s.name.clone() on:change=move |ev| rename(u1.clone(), event_target_value(&ev)) />
                            <span class=if s.logged_in { "pill ok" } else { "pill" }>
                                {if active { "angezeigt" } else if s.logged_in { "angemeldet" } else { "abgemeldet" }}
                            </span>
                        </div>
                        <code class="small">{s.url.clone()}</code>
                        <div class="button-row">
                            {(!active).then(|| view! { <button class="primary" on:click=move |_| switch(c, &u2)>"Wechseln"</button> })}
                            <button on:click=move |_| relocate(u3.clone())>"Adresse ändern"</button>
                            <button disabled=move || busy.get() on:click=move |_| remove(gone.clone())>"Entfernen"</button>
                        </div>
                    </li>
                }
            }).collect_view()}
        </ul>
        <form on:submit=add>
            <label>"Weiterer Server"
                <input type="text" placeholder="https://buero.example.com" prop:value=move || new_url.get()
                    on:input=move |ev| new_url.set(event_target_value(&ev)) />
            </label>
            <div class="button-row">
                <button type="submit" disabled=move || new_url.with(|u| u.trim().is_empty())>"Server hinzufügen"</button>
            </div>
        </form>
    }
}
