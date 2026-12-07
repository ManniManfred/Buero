// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Einstellungen: Blink-Kameras – auf Zuruf (z. B. vom Handy) eine kurze
//! Aufnahme der Live-Ansicht machen und in einer Sammlung ablegen.

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{BlinkCodeInput, BlinkLoginInput, BlinkLoginResult, BlinkRecordInput, BlinkSettingsInput, BlinkStatus, BlinkTriggerKey};

use crate::dialog;
use crate::icons::Icon;
use crate::state::{collection_path, ctx};

#[component]
pub fn BlinkSection() -> impl IntoView {
    let c = ctx();
    let status = RwSignal::new(None::<BlinkStatus>);
    let loading = RwSignal::new(true);
    // Neu erzeugter Schlüssel (wird nur einmal angezeigt)
    let new_key = RwSignal::new(None::<String>);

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
    // Während einer Aufnahme den Stand nachladen
    let handle = set_interval_with_handle(
        move || {
            if status.with_untracked(|s| s.as_ref().is_some_and(|s| !s.recording.is_empty())) {
                spawn_local(async move {
                    if let Ok(s) = c.api.get::<BlinkStatus>("/api/blink").await {
                        if s.recording.is_empty() {
                            c.reload();
                        }
                        status.set(Some(s));
                    }
                });
            }
        },
        std::time::Duration::from_millis(2000),
    )
    .ok();
    on_cleanup(move || {
        if let Some(h) = handle {
            h.clear();
        }
    });

    let endpoint = move || {
        let base = c.api.base.get();
        let base = if base.is_empty() { window().location().origin().unwrap_or_default() } else { base };
        format!("{base}/api/blink/trigger")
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
            Some(s) if !s.connected => view! { <Login email=s.email.clone() on_done=Callback::new(move |_| load()) /> }.into_any(),
            Some(s) => view! { <Connected status=s new_key=new_key endpoint=Signal::derive(endpoint) reload=Callback::new(move |_| load()) /> }.into_any(),
        }}
    }
}

/// Anmeldung beim Blink-Konto (E-Mail/Passwort, dann ggf. Bestätigungscode)
#[component]
fn Login(email: String, on_done: Callback<()>) -> impl IntoView {
    let c = ctx();
    let email = RwSignal::new(email);
    let password = RwSignal::new(String::new());
    let code = RwSignal::new(String::new());
    let needs_code = RwSignal::new(false);
    let busy = RwSignal::new(false);

    let login = move || {
        busy.set(true);
        spawn_local(async move {
            let body = BlinkLoginInput { email: email.get_untracked(), password: password.get_untracked() };
            match c.api.send::<_, BlinkLoginResult>("POST", "/api/blink/login", &body).await {
                Ok(r) if r.needs_code => {
                    needs_code.set(true);
                    c.notify("Blink hat einen Bestätigungscode geschickt (SMS oder E-Mail)", false);
                }
                Ok(_) => {
                    password.set(String::new());
                    c.notify("Mit Blink verbunden", false);
                    on_done.run(());
                }
                Err(e) => c.notify(e, true),
            }
            busy.set(false);
        });
    };
    let verify = move || {
        busy.set(true);
        spawn_local(async move {
            let body = BlinkCodeInput { code: code.get_untracked() };
            match c.api.send_empty("POST", "/api/blink/verify", Some(&body)).await {
                Ok(()) => {
                    password.set(String::new());
                    c.notify("Mit Blink verbunden", false);
                    on_done.run(());
                }
                Err(e) => c.notify(e, true),
            }
            busy.set(false);
        });
    };

    view! {
        <div class="mail-editor card">
            <h4>"Blink-Konto verbinden"</h4>
            <p class="muted small">
                "Das Passwort wird nicht gespeichert – Büro merkt sich nur die Anmeldung (wie die Blink-App). "
                "Läuft sie irgendwann ab, hier einfach neu anmelden."
            </p>
            <Show when=move || !needs_code.get()>
                <div class="blink-grid">
                    <label>"E-Mail"
                        <input type="email" autocomplete="username" prop:value=move || email.get() on:input=move |ev| email.set(event_target_value(&ev)) />
                    </label>
                    <label>"Passwort"
                        <input type="password" autocomplete="current-password" prop:value=move || password.get()
                            on:input=move |ev| password.set(event_target_value(&ev))
                            on:keydown=move |ev| if ev.key() == "Enter" { login() } />
                    </label>
                </div>
                <div class="button-row">
                    <button class="primary" disabled=move || busy.get() on:click=move |_| login()>
                        {move || if busy.get() { "Anmelden …" } else { "Anmelden" }}
                    </button>
                </div>
            </Show>
            <Show when=move || needs_code.get()>
                <label>"Bestätigungscode aus SMS oder E-Mail"
                    <input inputmode="numeric" autocomplete="one-time-code" prop:value=move || code.get()
                        on:input=move |ev| code.set(event_target_value(&ev))
                        on:keydown=move |ev| if ev.key() == "Enter" { verify() } />
                </label>
                <div class="button-row">
                    <button class="primary" disabled=move || busy.get() on:click=move |_| verify()>"Bestätigen"</button>
                    <button on:click=move |_| { needs_code.set(false); code.set(String::new()); }>"Zurück"</button>
                </div>
            </Show>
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
                    c.notify("Aufnahme gestartet – das Video erscheint gleich in der Sammlung", false);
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
    let logout = move || {
        spawn_local(async move {
            if !dialog::confirm("Blink-Konto trennen?", "Aufnahmen sind danach erst nach erneuter Anmeldung möglich.").ok("Trennen").danger().ask_ok().await {
                return;
            }
            match c.api.send_empty::<()>("POST", "/api/blink/logout", None).await {
                Ok(()) => reload.run(()),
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
        <p class="small">
            "Verbunden als "<strong>{status.email.clone()}</strong>" "
            <button class="link" on:click=move |_| logout()>"Trennen"</button>
        </p>
        {(!status.ffmpeg).then(|| view! {
            <p class="small bad-text">"Auf dem Server fehlt ffmpeg – Aufnahmen sind nicht möglich (das Docker-Image bringt es mit)."</p>
        })}
        {status.last_error.clone().map(|e| view! { <p class="small bad-text">"Letzter Fehler: "{e}</p> })}

        <h4>"Kameras"</h4>
        {if cameras.is_empty() {
            view! { <p class="muted small">"Keine Kameras gefunden."</p> }.into_any()
        } else {
            view! {
                <ul class="token-list small">
                    {cameras.iter().map(|cam| {
                        let name = cam.name.clone();
                        let busy = recording.contains(&cam.name);
                        view! {
                            <li class="token-row">
                                <Icon name="video" class="sm" />
                                <span class="grow">{cam.name.clone()}</span>
                                {if busy {
                                    view! { <span class="muted">"nimmt auf …"</span> }.into_any()
                                } else {
                                    view! {
                                        <button title="Jetzt eine Aufnahme machen" on:click=move |_| record_now(name.clone())>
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
