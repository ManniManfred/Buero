// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Push-Benachrichtigungen auf diesem Gerät: Browser beim Push-Dienst und beim
//! Server anmelden. Angezeigt werden sie vom Service Worker (`sw.js`).
//!
//! Die gewählten Anlässe stehen im Browser (`buero.push`); der Eintrag heißt
//! zugleich „eingeschaltet“. Bei jedem Start wird die Anmeldung damit erneuert –
//! nach „Überall abmelden“, einer Wiederherstellung des Servers oder wenn der
//! Browser seine Adresse gewechselt hat, stimmt sie so wieder.

use std::collections::HashSet;

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{PushDeviceInput, PushEndpoint, PushEvents, PushStatus};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use crate::components::colltree::{ancestors, tree_rows, TreeRow};
use crate::icons::Icon;
use crate::state::{ctx, Ctx};

const KEY_PUSH: &str = "buero.push";

#[wasm_bindgen(inline_js = r#"
export function push_supported() {
  return window.isSecureContext === true && "serviceWorker" in navigator && "PushManager" in window && "Notification" in window;
}

// iPhone und iPad: Push gibt es dort nur in der auf dem Home-Bildschirm abgelegten App
export function push_needs_install() {
  const ios = /iPhone|iPad|iPod/.test(navigator.userAgent) || (/Macintosh/.test(navigator.userAgent) && navigator.maxTouchPoints > 1);
  return ios && navigator.standalone !== true;
}

export function push_permission() {
  return "Notification" in window ? Notification.permission : "denied";
}

function deviceName() {
  const ua = navigator.userAgent;
  const pick = (list) => (list.find(([re]) => re.test(ua)) || [null, ""])[1];
  const browser = pick([[/Edg/, "Edge"], [/OPR\//, "Opera"], [/SamsungBrowser/, "Samsung Internet"], [/Firefox|FxiOS/, "Firefox"],
    [/Chrome|CriOS/, "Chrome"], [/Safari|AppleWebKit/, "Safari"]]) || "Browser";
  const system = pick([[/iPhone/, "iPhone"], [/iPad/, "iPad"], [/Android/, "Android"], [/Windows/, "Windows"], [/Macintosh/, "Mac"], [/Linux/, "Linux"]]);
  return system ? `${browser} auf ${system}` : browser;
}

function bytes(b64url) {
  const s = atob(b64url.replace(/-/g, "+").replace(/_/g, "/"));
  return Uint8Array.from(s, (c) => c.charCodeAt(0));
}

function same(buffer, key) {
  const a = new Uint8Array(buffer || []);
  return a.length === key.length && a.every((v, i) => v === key[i]);
}

function worker() {
  return Promise.race([
    navigator.serviceWorker.ready,
    new Promise((_, reject) => setTimeout(() => reject(new Error("Der Service Worker startet nicht – bitte die Seite neu laden")), 15000)),
  ]);
}

// Beim Einschalten (ask) zuerst um Erlaubnis bitten: Safari und Firefox lassen das nur
// unmittelbar nach einem Klick zu
export async function push_subscribe(publicKey, ask) {
  if (ask && (await Notification.requestPermission()) !== "granted") {
    throw new Error("Benachrichtigungen sind für diese Seite nicht erlaubt");
  }
  const key = bytes(publicKey);
  const reg = await worker();
  let sub = await reg.pushManager.getSubscription();
  // Anderer Server-Schlüssel (z. B. Server neu aufgesetzt): alte Anmeldung ist wertlos
  if (sub && !same(sub.options && sub.options.applicationServerKey, key)) {
    await sub.unsubscribe();
    sub = null;
  }
  if (!sub) sub = await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key });
  const j = sub.toJSON();
  return JSON.stringify({ endpoint: j.endpoint, p256dh: j.keys.p256dh, auth: j.keys.auth, name: deviceName() });
}

// Beendet die Anmeldung im Browser; Ergebnis: ihre Adresse (leer, wenn es keine gab)
export async function push_unsubscribe() {
  const reg = await navigator.serviceWorker.getRegistration("/");
  const sub = reg && (await reg.pushManager.getSubscription());
  if (!sub) return "";
  await sub.unsubscribe();
  return sub.endpoint;
}

// Ansicht der zuletzt angetippten Benachrichtigung öffnen, wenn das gerade eben war
async function openSaved() {
  if (!(await caches.has("buero-open"))) return false;
  const r = await (await caches.open("buero-open")).match("/__open");
  const d = r ? await r.json() : null;
  if (!d) return false;
  await caches.delete("buero-open");
  if (Date.now() - d.at < 120000) location.hash = d.hash;
  return true;
}

// Auf eine Benachrichtigung getippt, während Büro offen ist: Der Service Worker nennt die Ansicht
export function push_listen() {
  navigator.serviceWorker.addEventListener("message", (e) => {
    const d = e.data || {};
    if (d.type === "open" && typeof d.hash === "string") {
      location.hash = d.hash;
      caches.delete("buero-open").catch(() => {});
    }
    // In der Benachrichtigung erledigt oder verschoben (main.rs lädt die Aufgaben neu)
    if (d.type === "todos") window.dispatchEvent(new Event("buero-todos"));
  });
  // Kam die Nachricht nicht an (Seite lud noch, war angehalten oder wurde nicht geöffnet):
  // gemerktes Ziel abholen. Kurz nach dem Antippen kann es noch unterwegs sein.
  const look = async () => {
    for (const wait of [0, 300, 1000, 2000]) {
      await new Promise((r) => setTimeout(r, wait));
      if (document.visibilityState !== "visible") return;
      if (await openSaved().catch(() => true)) return;
    }
  };
  document.addEventListener("visibilitychange", look);
  look();
}
"#)]
extern "C" {
    fn push_supported() -> bool;
    fn push_needs_install() -> bool;
    fn push_permission() -> String;
    fn push_subscribe(public_key: &str, ask: bool) -> js_sys::Promise;
    fn push_unsubscribe() -> js_sys::Promise;
    fn push_listen();
}

fn supported() -> bool {
    !crate::api::is_desktop() && push_supported()
}

/// Eingeschaltete Anlässe auf diesem Gerät (`None`: aus)
fn saved() -> Option<PushEvents> {
    crate::api::load(KEY_PUSH).and_then(|s| serde_json::from_str(&s).ok())
}

/// Meldet sich dieses Gerät wegen Aufgaben?
pub fn todos_on() -> bool {
    supported() && push_permission() == "granted" && saved().is_some_and(|e| e.todos)
}

fn js_error(e: JsValue) -> String {
    js_sys::Reflect::get(&e, &"message".into())
        .ok()
        .and_then(|m| m.as_string())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "Der Browser hat die Anmeldung abgelehnt".into())
}

/// Einmal beim Laden der Oberfläche
pub fn provide() {
    if supported() {
        push_listen();
    }
}

/// Nach der Anmeldung: Benachrichtigungen dieses Geräts auf Stand bringen
pub fn start(c: Ctx) {
    let Some(events) = saved().filter(|_| supported() && push_permission() == "granted") else { return };
    spawn_local(async move {
        let Ok(s) = c.api.get::<PushStatus>("/api/push").await else { return };
        // Kein Grund für eine Meldung: der nächste Start versucht es wieder
        let _ = register(c, push_subscribe(&s.public_key, false), events).await;
    });
}

/// Ergebnis: Adresse dieses Geräts
async fn register(c: Ctx, subscription: js_sys::Promise, events: PushEvents) -> Result<String, String> {
    let v = JsFuture::from(subscription).await.map_err(js_error)?;
    let mut v: serde_json::Value = serde_json::from_str(&v.as_string().unwrap_or_default()).map_err(|e| e.to_string())?;
    v["events"] = serde_json::json!(events);
    let input: PushDeviceInput = serde_json::from_value(v).map_err(|e| e.to_string())?;
    c.api.send_empty("PUT", "/api/push/device", Some(&input)).await?;
    crate::api::save(KEY_PUSH, serde_json::to_string(&events).ok().as_deref());
    Ok(input.endpoint)
}

/// Benachrichtigungen auf diesem Gerät beenden (auch vor dem Abmelden)
pub async fn disable(c: Ctx) {
    if !supported() {
        return;
    }
    crate::api::save(KEY_PUSH, None);
    let endpoint = JsFuture::from(push_unsubscribe()).await.ok().and_then(|v| v.as_string()).unwrap_or_default();
    if !endpoint.is_empty() {
        // Klappt es nicht, meldet der Push-Dienst dem Server beim nächsten Mal, dass es das Gerät nicht mehr gibt
        let _ = c.api.send_empty("DELETE", "/api/push/device", Some(&PushEndpoint { endpoint })).await;
    }
}

/// Abschnitt in den Einstellungen
#[component]
pub fn PushSection() -> impl IntoView {
    view! {
        <h3>"Benachrichtigungen"</h3>
        {if supported() {
            view! { <PushSettings /> }.into_any()
        } else if push_needs_install() {
            view! {
                <p>"Auf iPhone und iPad gibt es Benachrichtigungen nur, wenn Büro als App installiert ist (ab iOS 16.4):"</p>
                <ol class="small">
                    <li>"Diese Seite in Safari öffnen und auf „Teilen“ tippen."</li>
                    <li>"„Zum Home-Bildschirm“ wählen und bestätigen."</li>
                    <li>"Büro über das neue Symbol öffnen, anmelden und hier die Benachrichtigungen einschalten."</li>
                </ol>
            }.into_any()
        } else {
            view! { <p class="muted">"Dieser Browser unterstützt keine Benachrichtigungen (nötig: HTTPS und Web Push)."</p> }.into_any()
        }}
    }
}

#[component]
fn PushSettings() -> impl IntoView {
    let c = ctx();
    let events = RwSignal::new(saved().unwrap_or_default());
    // Nur an, wenn auch der Browser es (noch) erlaubt
    let on = RwSignal::new(saved().is_some() && push_permission() == "granted");
    let endpoint = RwSignal::new(None::<String>);
    let status = RwSignal::new(None::<PushStatus>);
    let busy = RwSignal::new(true);

    let refresh = move || async move {
        match c.api.get::<PushStatus>("/api/push").await {
            Ok(s) => status.set(Some(s)),
            Err(e) => c.notify(e, true),
        }
    };
    let apply = move |ask: bool| {
        let Some(key) = status.with_untracked(|s| s.as_ref().map(|s| s.public_key.clone())) else { return };
        busy.set(true);
        // Noch im Klick aufrufen, sonst fragt der Browser nicht nach der Erlaubnis
        let subscription = push_subscribe(&key, ask);
        spawn_local(async move {
            match register(c, subscription, events.get_untracked()).await {
                Ok(e) => {
                    endpoint.set(Some(e));
                    on.set(true);
                }
                Err(e) => {
                    c.notify(e, true);
                    // Nicht Gespeichertes zurücknehmen
                    events.set(saved().unwrap_or_default());
                }
            }
            refresh().await;
            busy.set(false);
        });
    };
    spawn_local(async move {
        refresh().await;
        busy.set(false);
        if on.get_untracked() {
            apply(false);
        }
    });
    let toggle = move |ev: leptos::ev::Event| {
        if event_target_checked(&ev) {
            apply(true);
        } else {
            busy.set(true);
            spawn_local(async move {
                disable(c).await;
                on.set(false);
                endpoint.set(None);
                refresh().await;
                busy.set(false);
            });
        }
    };
    let test = move |_| {
        let Some(e) = endpoint.get_untracked() else { return };
        busy.set(true);
        spawn_local(async move {
            match c.api.send_empty("POST", "/api/push/test", Some(&PushEndpoint { endpoint: e })).await {
                Ok(()) => c.notify("Test-Benachrichtigung verschickt", false),
                Err(e) => c.notify(e, true),
            }
            refresh().await;
            busy.set(false);
        });
    };
    let event = move |label: &'static str, get: fn(&PushEvents) -> bool, set: fn(&mut PushEvents, bool)| {
        view! {
            <label class="check">
                <input type="checkbox" disabled=move || busy.get() || !on.get()
                    prop:checked=move || events.with(get)
                    on:change=move |ev| {
                        events.update(|e| set(e, event_target_checked(&ev)));
                        apply(false);
                    } />
                {label}
            </label>
        }
    };
    view! {
        <p class="muted small">
            "Büro meldet sich auf diesem Gerät, auch wenn es nicht geöffnet ist. Der Inhalt wird verschlüsselt "
            "über den Push-Dienst des Browsers zugestellt (Google, Apple, Mozilla oder Microsoft)."
        </p>
        <label class="check">
            <input type="checkbox" disabled=move || busy.get() || status.with(Option::is_none)
                prop:checked=move || on.get() on:change=toggle />
            <strong>"Benachrichtigungen auf diesem Gerät"</strong>
        </label>
        {(push_permission() == "denied").then(|| view! {
            <p class="small">"Der Browser blockiert Benachrichtigungen für diese Seite. Bitte erst in den Website-Einstellungen des Browsers erlauben."</p>
        })}
        <h4>"Benachrichtigen bei"</h4>
        {event("Neue Kamera-Aufnahme (Blink)", |e| e.blink, |e, v| e.blink = v)}
        {event("Neue Dokumente (Upload von anderen Geräten, E-Mail, Freigaben, KI-Zugang, …)", |e| e.documents, |e, v| e.documents = v)}
        <Show when=move || on.get() && events.with(|e| e.documents)>
            <DocumentScope events=events busy=busy on_change=move |()| apply(false) />
        </Show>
        {event("Aufgaben: Erinnerungen, mir zugewiesen, und morgens um 7 Uhr, was fällig ist", |e| e.todos, |e, v| e.todos = v)}
        {event("Arbeitszeit läuft seit über 10 Stunden (Gehen vergessen?)", |e| e.work, |e, v| e.work = v)}
        {c.is_admin().then(|| event("Sicherung nach OneDrive fehlgeschlagen", |e| e.backup, |e, v| e.backup = v))}
        <div class="button-row">
            <button disabled=move || busy.get() || endpoint.with(Option::is_none) on:click=test>
                <crate::icons::Icon name="bell" />"Test senden"
            </button>
        </div>
        {move || status.get().filter(|s| !s.devices.is_empty()).map(|s| view! {
            <h4>"Angemeldete Geräte"</h4>
            <ul class="small">
                {s.devices.into_iter().map(|d| view! {
                    <li>
                        {d.name}
                        <span class="muted">{format!(" · seit {}", crate::util::format_ts(d.created_at))}</span>
                        {d.last_error.map(|e| view! { <div class="error-text">{format!("Letzter Fehler: {e}")}</div> })}
                    </li>
                }).collect_view()}
            </ul>
            <p class="muted small">"Abmelden beendet auch die Benachrichtigungen. Ein verlorenes Gerät beendet „Überall abmelden“ unter Allgemein."</p>
        })}
    }
}

/// Aus welchen Sammlungen neue Dokumente gemeldet werden. Eine gewählte
/// Sammlung schließt ihre Untersammlungen ein.
#[component]
fn DocumentScope(events: RwSignal<PushEvents>, busy: RwSignal<bool>, #[prop(into)] on_change: Callback<()>) -> impl IntoView {
    let c = ctx();
    let chosen = Memo::new(move |_| events.with(|e| e.documents_in.clone()));
    let all = move || chosen.with(Option::is_none);
    // Aufgeklappt: anfangs die Vorfahren der gewählten Sammlungen, damit die Auswahl sichtbar ist
    let expanded = RwSignal::new(
        c.collections.with_untracked(|cs| ancestors(cs, chosen.get_untracked().unwrap_or_default())),
    );
    let filter = RwSignal::new(String::new());
    let set = move |v: Option<Vec<i64>>| {
        events.update(|e| e.documents_in = v);
        on_change.run(());
    };
    let toggle = move |id: i64, on: bool| {
        let mut v = chosen.get_untracked().unwrap_or_default();
        // Inzwischen gelöschte Sammlungen fallen dabei heraus
        c.collections.with_untracked(|cs| {
            if !cs.is_empty() {
                v.retain(|x| *x == 0 || cs.iter().any(|k| k.id == *x));
            }
        });
        v.retain(|x| *x != id);
        if on {
            v.push(id);
        }
        set(Some(v));
    };
    view! {
        <div class="push-scope">
            <label class="token-perm">
                <input type="radio" name="push-scope" disabled=move || busy.get() prop:checked=all on:change=move |_| set(None) />
                {if c.is_scoped() { "Aus allen Sammlungen" } else { "Aus allen Sammlungen und dem Eingang" }}
            </label>
            <label class="token-perm">
                <input type="radio" name="push-scope" disabled=move || busy.get() prop:checked=move || !all()
                    on:change=move |_| set(Some(Vec::new())) />
                "Nur aus ausgewählten Sammlungen (samt Untersammlungen):"
            </label>
            <Show when=move || !all()>
                <div class="token-scope-tools">
                    <input type="search" placeholder="Sammlung suchen …" aria-label="Sammlung suchen" prop:value=move || filter.get()
                        on:input=move |ev| filter.set(event_target_value(&ev)) />
                </div>
                <div class="token-scope-tree">
                    {(!c.is_scoped()).then(|| view! {
                        <div class="token-scope-node">
                            <span class="twisty"></span>
                            <label class="token-perm">
                                <input type="checkbox" disabled=move || busy.get()
                                    prop:checked=move || chosen.with(|s| s.as_ref().is_some_and(|s| s.contains(&0)))
                                    on:change=move |ev| toggle(0, event_target_checked(&ev)) />
                                "Eingang (ohne Sammlung)"
                            </label>
                        </div>
                    })}
                    {move || {
                        let s: HashSet<i64> = chosen.get().unwrap_or_default().into_iter().collect();
                        c.collections.with(|cs| {
                            let rows = expanded.with(|e| filter.with(|f| tree_rows(cs, e, f)));
                            if rows.is_empty() {
                                let text = if cs.is_empty() { "Noch keine Sammlungen" } else { "Keine passende Sammlung" };
                                return view! { <p class="muted small">{text}</p> }.into_any();
                            }
                            let above = ancestors(cs, s.iter().copied());
                            rows.into_iter().map(|TreeRow { col, depth, has_children, open, can_toggle }| {
                                let id = col.id;
                                let inherited = ancestors(cs, [id]).iter().any(|a| s.contains(a));
                                let checked = inherited || s.contains(&id);
                                let hidden_chosen = has_children && !open && above.contains(&id);
                                view! {
                                    <div class="token-scope-node" style=format!("padding-left: {}px", depth * 18)>
                                        <button type="button" class="icon twisty" disabled=!can_toggle
                                            style:visibility=if has_children { "visible" } else { "hidden" }
                                            aria-label=if open { "Zuklappen" } else { "Aufklappen" }
                                            on:click=move |_| expanded.update(|e| if !e.remove(&id) { e.insert(id); })>
                                            <Icon name=if open { "chevron-down" } else { "chevron-right" } class="sm" />
                                        </button>
                                        <label class="token-perm" class:muted=inherited
                                            title=if inherited { "Über die übergeordnete Sammlung ausgewählt" } else { "" }>
                                            <input type="checkbox" prop:checked=checked disabled=move || inherited || busy.get()
                                                on:change=move |ev| toggle(id, event_target_checked(&ev)) />
                                            {col.name}
                                            {hidden_chosen.then(|| view! { <span class="muted" title="Enthält ausgewählte Untersammlungen">" •"</span> })}
                                        </label>
                                    </div>
                                }
                            }).collect_view().into_any()
                        })
                    }}
                </div>
                <p class="muted small">
                    {move || if chosen.with(|s| s.as_ref().is_some_and(Vec::is_empty)) {
                        "Noch nichts ausgewählt – neue Dokumente werden nicht gemeldet."
                    } else {
                        "Es zählt, wo ein Dokument beim Eintreffen liegt; späteres Einsortieren meldet nichts."
                    }}
                </p>
            </Show>
        </div>
    }
}
