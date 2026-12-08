// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Einstellungen: Blink-Kameras – auf Zuruf (z. B. vom Handy) eine kurze
//! Aufnahme der Live-Ansicht machen und in einer Sammlung ablegen. Mit Blink
//! spricht der Kamera-Helfer (blinki) im Heimnetz.

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{BlinkRecordInput, BlinkSettingsInput, BlinkStatus, BlinkTriggerKey};

use crate::dialog;
use crate::icons::Icon;
use crate::state::{collection_path, ctx};

#[component]
pub fn BlinkSection() -> impl IntoView {
    let c = ctx();
    let status = RwSignal::new(None::<BlinkStatus>);
    let loading = RwSignal::new(true);
    // Neu erzeugte Schlüssel (werden nur einmal angezeigt)
    let new_key = RwSignal::new(None::<String>);
    let new_helper_key = RwSignal::new(None::<String>);

    let load = move || {
        loading.set(true);
        spawn_local(async move {
            match c.api.get::<BlinkStatus>("/api/blink").await {
                Ok(s) => status.set(Some(s)),
                Err(e) => c.notify(e, true),
            }
            loading.set(false);
        });
    };
    load();
    // Während einer Aufnahme und solange der Helfer noch nicht da ist, den Stand nachladen
    let handle = set_interval_with_handle(
        move || {
            let watch = status.with_untracked(|s| s.as_ref().is_some_and(|s| !s.recording.is_empty() || (s.has_helper_key && !s.helper_online)));
            if watch {
                spawn_local(async move {
                    if let Ok(s) = c.api.get::<BlinkStatus>("/api/blink").await {
                        let was_recording = status.with_untracked(|o| o.as_ref().is_some_and(|o| !o.recording.is_empty()));
                        if was_recording && s.recording.is_empty() {
                            c.reload();
                        }
                        if status.with_untracked(|o| o.as_ref() != Some(&s)) {
                            status.set(Some(s));
                        }
                    }
                });
            }
        },
        std::time::Duration::from_millis(3000),
    )
    .ok();
    on_cleanup(move || {
        if let Some(h) = handle {
            h.clear();
        }
    });

    let base = move || {
        let base = c.api.base.get();
        if base.is_empty() { window().location().origin().unwrap_or_default() } else { base }
    };

    view! {
        <h3>"Kameras (Blink)"</h3>
        <p class="muted small">
            "Büro kann auf Zuruf die Live-Ansicht einer Blink-Kamera kurz aufnehmen und das Video in einer Sammlung ablegen – "
            "z. B. ausgelöst vom Handy, wenn die Blink-App eine Bewegung meldet. Das funktioniert ohne Blink-Abo. "
            "Blink hat dafür keine offizielle Schnittstelle; ändert Blink etwas, kann es zeitweise nicht funktionieren. "
            "Jede Aufnahme weckt die Kamera auf und kostet Akku."
        </p>
        {move || match status.get() {
            None => view! { <p class="muted small">{move || if loading.get() { "Lade …" } else { "" }}</p> }.into_any(),
            Some(s) => view! {
                <Helper status=s.clone() new_key=new_helper_key base=Signal::derive(base) reload=Callback::new(move |_| load()) />
                <Connected status=s new_key=new_key endpoint=Signal::derive(move || format!("{}/api/blink/trigger", base())) reload=Callback::new(move |_| load()) />
            }.into_any(),
        }}
    }
}

/// Kamera-Helfer im Heimnetz: Stand und Schlüssel
#[component]
fn Helper(status: BlinkStatus, new_key: RwSignal<Option<String>>, base: Signal<String>, reload: Callback<()>) -> impl IntoView {
    let c = ctx();
    let create_key = move |replace: bool| {
        spawn_local(async move {
            if replace
                && !dialog::confirm("Neuen Helfer-Schlüssel erzeugen?", "Der Helfer verbindet sich erst wieder, wenn der neue Schlüssel in seiner Konfiguration steht.")
                    .ok("Neu erzeugen")
                    .danger()
                    .ask_ok()
                    .await
            {
                return;
            }
            match c.api.send::<(), BlinkTriggerKey>("POST", "/api/blink/helper-key", &()).await {
                Ok(k) => {
                    new_key.set(Some(k.token));
                    reload.run(());
                }
                Err(e) => c.notify(e, true),
            }
        });
    };
    let delete_key = move || {
        spawn_local(async move {
            if !dialog::confirm("Helfer trennen?", "Der Helfer wird danach abgelehnt, Aufnahmen sind nicht mehr möglich.").ok("Trennen").danger().ask_ok().await {
                return;
            }
            match c.api.send_empty::<()>("DELETE", "/api/blink/helper-key", None).await {
                Ok(()) => {
                    new_key.set(None);
                    reload.run(());
                }
                Err(e) => c.notify(e, true),
            }
        });
    };
    let state = if !status.has_helper_key {
        view! { <span class="muted">"nicht eingerichtet"</span> }.into_any()
    } else if status.helper_online {
        view! {
            <span class="good-text">"verbunden"</span>
            {status.helper_version.clone().map(|v| format!(" · {v}"))}
        }
        .into_any()
    } else {
        view! {
            <span class="bad-text">"nicht verbunden"</span>
            {Some(status.helper_seen_at.map(|t| format!(" · zuletzt gemeldet {}", crate::util::format_ts(t))).unwrap_or_else(|| " · hat sich noch nie gemeldet".into()))}
        }
        .into_any()
    };

    view! {
        <h4>"Kamera-Helfer"</h4>
        <p class="muted small">
            "Blink lässt keine Anmeldung von Servern im Rechenzentrum zu. Deshalb spricht ein kleiner Helfer im Heimnetz "
            "mit Blink, z. B. "<a href="https://github.com/ManniManfred/blinki" target="_blank" rel="noopener">"blinki"</a>
            " auf einem Raspberry Pi. Er holt sich hier die Aufträge ab, nimmt auf und lädt das Video hoch."
        </p>
        <p class="small">"Helfer: "{state}</p>
        {move || new_key.get().map(|k| {
            let cfg = format!("[buero]\nurl = \"{}\"\nkey = \"{k}\"", base.get());
            let cfg2 = cfg.clone();
            view! {
                <div class="token-new small">
                    <strong>"Neuer Helfer-Schlüssel – wird nur jetzt angezeigt. In die Konfiguration von blinki eintragen:"</strong>
                    <code>{cfg}</code>
                    <div class="button-row">
                        <button on:click=move |_| {
                            let t = cfg2.clone();
                            spawn_local(async move {
                                if crate::js::copy(&t).await { c.notify("Kopiert", false); }
                            });
                        }><Icon name="copy" />"Kopieren"</button>
                        <button on:click=move |_| new_key.set(None)>"Ausblenden"</button>
                    </div>
                </div>
            }
        })}
        <div class="button-row">
            {if status.has_helper_key {
                view! {
                    <button on:click=move |_| create_key(true)><Icon name="rotate" />"Neuen Schlüssel erzeugen"</button>
                    <button class="danger" on:click=move |_| delete_key()><Icon name="x" />"Trennen"</button>
                }.into_any()
            } else {
                view! { <button class="primary" on:click=move |_| create_key(false)><Icon name="plus" />"Helfer einrichten"</button> }.into_any()
            }}
        </div>
    }
}

#[component]
fn Connected(status: BlinkStatus, new_key: RwSignal<Option<String>>, endpoint: Signal<String>, reload: Callback<()>) -> impl IntoView {
    let c = ctx();
    let duration = RwSignal::new(status.duration_secs.to_string());
    let collection = RwSignal::new(status.collection_id.unwrap_or(0).to_string());
    let camera = RwSignal::new(status.camera.clone());
    let cameras = status.cameras.clone();
    let recording = status.recording.clone();

    let save = move |body: BlinkSettingsInput| {
        spawn_local(async move {
            match c.api.send_empty("PATCH", "/api/blink", Some(&body)).await {
                Ok(()) => c.notify("Gespeichert", false),
                Err(e) => c.notify(e, true),
            }
        });
    };
    let record_now = move |cam: String| {
        spawn_local(async move {
            match c.api.send_empty("POST", "/api/blink/record", Some(&BlinkRecordInput { camera: cam, seconds: None })).await {
                Ok(()) => {
                    c.notify("Aufnahme angefordert – das Video erscheint gleich in der Sammlung", false);
                    reload.run(());
                }
                Err(e) => c.notify(e, true),
            }
        });
    };
    let create_key = move |replace: bool| {
        spawn_local(async move {
            if replace
                && !dialog::confirm("Neuen Schlüssel erzeugen?", "Der bisherige Schlüssel funktioniert danach nicht mehr – auf dem Handy muss der neue eingetragen werden.")
                    .ok("Neu erzeugen")
                    .danger()
                    .ask_ok()
                    .await
            {
                return;
            }
            match c.api.send::<(), BlinkTriggerKey>("POST", "/api/blink/key", &()).await {
                Ok(k) => {
                    new_key.set(Some(k.token));
                    reload.run(());
                }
                Err(e) => c.notify(e, true),
            }
        });
    };
    let delete_key = move || {
        spawn_local(async move {
            if !dialog::confirm("Auslöser abschalten?", "Aufrufe vom Handy werden danach abgelehnt.").ok("Abschalten").danger().ask_ok().await {
                return;
            }
            match c.api.send_empty::<()>("DELETE", "/api/blink/key", None).await {
                Ok(()) => {
                    new_key.set(None);
                    reload.run(());
                }
                Err(e) => c.notify(e, true),
            }
        });
    };
    let coll_options = move || {
        c.collections.with(|cs| {
            let mut o: Vec<(i64, String)> = cs.iter().map(|x| (x.id, collection_path(cs, x.id))).collect();
            o.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
            o
        })
    };
    let curl = move |key: &str| {
        format!("curl -X POST -H \"Authorization: Bearer {key}\" \"{}?kamera=Garten\"", endpoint.get())
    };

    view! {
        {(!status.ffmpeg).then(|| view! {
            <p class="small bad-text">"Auf dem Server fehlt ffmpeg – Videos können nicht umgewandelt werden (das Docker-Image bringt es mit)."</p>
        })}
        {status.last_error.clone().map(|e| view! { <p class="small bad-text">"Letzter Fehler: "{e}</p> })}

        <h4>"Kameras"</h4>
        {if cameras.is_empty() {
            view! { <p class="muted small">"Noch keine Kameras – der Helfer meldet sie, sobald er verbunden ist."</p> }.into_any()
        } else {
            view! {
                <ul class="token-list small">
                    {cameras.iter().map(|cam| {
                        let name = cam.name.clone();
                        let busy = recording.contains(&cam.name);
                        let online = status.helper_online;
                        view! {
                            <li class="token-row">
                                <Icon name="video" class="sm" />
                                <span class="grow">{cam.name.clone()}</span>
                                {if busy {
                                    view! { <span class="muted">"nimmt auf …"</span> }.into_any()
                                } else {
                                    view! {
                                        <button title="Jetzt eine Aufnahme machen" disabled=!online on:click=move |_| record_now(name.clone())>
                                            <Icon name="video" />"Aufnehmen"
                                        </button>
                                    }.into_any()
                                }}
                            </li>
                        }
                    }).collect_view()}
                </ul>
            }.into_any()
        }}

        <h4>"Aufnahme"</h4>
        <div class="blink-grid">
            <label>"Länge"
                <select prop:value=move || duration.get() on:change=move |ev| {
                    let v = event_target_value(&ev);
                    duration.set(v.clone());
                    save(BlinkSettingsInput { duration_secs: v.parse().ok(), ..Default::default() });
                }>
                    {[5, 10, 15, 20, 30, 45, 60, 90, 120].into_iter().map(|v| view! {
                        <option value=v.to_string() selected=move || duration.get() == v.to_string()>{format!("{v} Sekunden")}</option>
                    }).collect_view()}
                </select>
            </label>
            <label>"Ablegen in"
                <select prop:value=move || collection.get() on:change=move |ev| {
                    let v = event_target_value(&ev);
                    collection.set(v.clone());
                    save(BlinkSettingsInput { collection_id: v.parse().ok(), ..Default::default() });
                }>
                    <option value="0" selected=move || collection.get() == "0">"Eingang (keine Sammlung)"</option>
                    {move || coll_options().into_iter().map(|(id, path)| view! {
                        <option value=id.to_string() selected=move || collection.get() == id.to_string()>{path}</option>
                    }).collect_view()}
                </select>
            </label>
            <label>"Kamera, wenn der Aufruf keine nennt"
                <select prop:value=move || camera.get() on:change=move |ev| {
                    let v = event_target_value(&ev);
                    camera.set(v.clone());
                    save(BlinkSettingsInput { camera: Some(v), ..Default::default() });
                }>
                    <option value="" selected=move || camera.get().is_empty()>"Alle Kameras (nacheinander)"</option>
                    {(!status.camera.is_empty() && !cameras.iter().any(|x| x.name == status.camera)).then(|| {
                        let n = status.camera.clone();
                        view! { <option value=n.clone() selected=true>{format!("{n} (nicht gefunden)")}</option> }
                    })}
                    {cameras.iter().map(|cam| {
                        let n = cam.name.clone();
                        let n2 = n.clone();
                        view! { <option value=n.clone() selected=move || camera.get() == n2>{n.clone()}</option> }
                    }).collect_view()}
                </select>
            </label>
        </div>

        <h4>"Auslöser (z. B. vom Handy)"</h4>
        <p class="muted small">
            "Ein Aufruf von "<code>{move || format!("POST {}", endpoint.get())}</code>" mit dem Schlüssel im Header "
            <code>"Authorization: Bearer bcam_…"</code>" startet eine Aufnahme. Optional "<code>"?kamera=Name"</code>
            " und "<code>"&sekunden=20"</code>". Büro antwortet sofort, die Aufnahme läuft im Hintergrund."
        </p>
        {move || new_key.get().map(|k| {
            let cmd = curl(&k);
            let k2 = k.clone();
            view! {
                <div class="token-new small">
                    <strong>"Neuer Schlüssel – wird nur jetzt angezeigt:"</strong>
                    <code>{k.clone()}</code>
                    "Zum Ausprobieren:"
                    <code>{cmd}</code>
                    <div class="button-row">
                        <button on:click=move |_| {
                            let k = k2.clone();
                            spawn_local(async move {
                                if crate::js::copy(&k).await { c.notify("Schlüssel kopiert", false); }
                            });
                        }><Icon name="copy" />"Schlüssel kopieren"</button>
                        <button on:click=move |_| new_key.set(None)>"Ausblenden"</button>
                    </div>
                </div>
            }
        })}
        <p class="small">
            {if status.has_trigger {
                format!(
                    "Auslöser eingerichtet{}{}",
                    status.trigger_created_at.map(|t| format!(" seit {}", crate::util::format_ts(t))).unwrap_or_default(),
                    status.last_trigger_at.map(|t| format!(" · zuletzt ausgelöst {}", crate::util::format_ts(t))).unwrap_or_else(|| " · noch nie ausgelöst".into()),
                )
            } else {
                "Noch kein Schlüssel – der Auslöser ist aus.".to_string()
            }}
        </p>
        <div class="button-row">
            {if status.has_trigger {
                view! {
                    <button on:click=move |_| create_key(true)><Icon name="rotate" />"Neuen Schlüssel erzeugen"</button>
                    <button class="danger" on:click=move |_| delete_key()><Icon name="x" />"Abschalten"</button>
                }.into_any()
            } else {
                view! { <button class="primary" on:click=move |_| create_key(false)><Icon name="plus" />"Schlüssel erzeugen"</button> }.into_any()
            }}
        </div>
    }
}
