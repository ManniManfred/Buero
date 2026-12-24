// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Einstellungen → Datensicherung: automatische Sicherung nach OneDrive.

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{OneDriveBackup, OneDriveLogin, OneDriveSettingsInput, OneDriveStatus};

use crate::components::settings::wait_and_reload;
use crate::dialog;
use crate::icons::Icon;
use crate::state::ctx;
use crate::util::{format_size, format_ts};

const REGISTER_URL: &str = "https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade";
const DISMISSED_KEY: &str = "buero.onedrive_dismissed";

fn link(url: String, text: String) -> impl IntoView {
    let u = url.clone();
    view! { <a href=url on:click=move |ev| { ev.prevent_default(); crate::api::open_external(&u); }>{text}</a> }
}

#[component]
pub fn OneDriveSection() -> impl IntoView {
    let c = ctx();
    let status = RwSignal::new(None::<OneDriveStatus>);
    let backups = RwSignal::new(None::<Vec<OneDriveBackup>>);
    let busy = RwSignal::new(false);
    // Von hier aus gestartet: nach dem Ende neu laden bzw. Fehler melden
    let restoring = RwSignal::new(false);

    let load = move || async move {
        match c.api.get::<OneDriveStatus>("/api/onedrive").await {
            Ok(s) => {
                if restoring.get_untracked() && !s.restoring {
                    restoring.set(false);
                    if s.restore_error.is_empty() {
                        wait_and_reload(c.api);
                    } else {
                        c.notify(format!("Wiederherstellung fehlgeschlagen: {}", s.restore_error), true);
                    }
                }
                if status.with_untracked(|o| o.as_ref() != Some(&s)) {
                    status.set(Some(s));
                }
            }
            // Der Server startet gerade mit dem wiederhergestellten Stand neu
            Err(_) if restoring.get_untracked() => {
                restoring.set(false);
                wait_and_reload(c.api);
            }
            Err(e) => {
                if status.with_untracked(Option::is_none) {
                    c.notify(e, true);
                }
            }
        }
    };
    spawn_local(load());
    let handle = set_interval_with_handle(
        move || {
            let watch = status.with_untracked(|s| s.as_ref().is_some_and(|s| s.running || s.restoring || s.login.is_some()));
            if watch || restoring.get_untracked() {
                spawn_local(load());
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

    let save = move |i: OneDriveSettingsInput| {
        spawn_local(async move {
            match c.api.send::<_, OneDriveStatus>("PATCH", "/api/onedrive", &i).await {
                Ok(s) => status.set(Some(s)),
                Err(e) => c.notify(e, true),
            }
        });
    };
    let connect = move || {
        busy.set(true);
        spawn_local(async move {
            if let Err(e) = c.api.send::<_, OneDriveLogin>("POST", "/api/onedrive/connection", &()).await {
                c.notify(e, true);
            }
            load().await;
            busy.set(false);
        });
    };
    let disconnect = move |ask: bool| {
        spawn_local(async move {
            let text = "Es wird nichts mehr automatisch gesichert. Vorhandene Sicherungen bleiben in OneDrive.";
            if ask && !dialog::confirm("OneDrive trennen?", text).ok("Trennen").danger().ask_ok().await {
                return;
            }
            if let Err(e) = c.api.send_empty::<()>("DELETE", "/api/onedrive/connection", None).await {
                c.notify(e, true);
            }
            backups.set(None);
            load().await;
        });
    };
    let backup_now = move |_| {
        spawn_local(async move {
            if let Err(e) = c.api.send_empty::<()>("POST", "/api/onedrive/backups", None).await {
                c.notify(e, true);
            }
            backups.set(None);
            load().await;
        });
    };
    let show_backups = move |_| {
        busy.set(true);
        spawn_local(async move {
            match c.api.get::<Vec<OneDriveBackup>>("/api/onedrive/backups").await {
                Ok(v) => backups.set(Some(v)),
                Err(e) => c.notify(e, true),
            }
            busy.set(false);
        });
    };
    let restore = move |b: OneDriveBackup| {
        spawn_local(async move {
            let msg = format!(
                "Alle Dokumente, Sammlungen, Schlagwörter und Freigaben werden durch den Stand vom {} ({} Dokumente) ersetzt.\n\
                 Der bisherige Stand bleibt auf dem Server im Ordner „vor-wiederherstellung“.",
                format_ts(b.created_at),
                b.documents
            );
            if !dialog::confirm("Sicherung einspielen?", msg).ok("Einspielen").danger().ask_ok().await {
                return;
            }
            match c.api.send_empty::<()>("POST", &format!("/api/onedrive/backups/{}/restore", b.name), None).await {
                Ok(()) => restoring.set(true),
                Err(e) => c.notify(e, true),
            }
            load().await;
        });
    };

    let account = move |s: &OneDriveStatus| {
        let id = RwSignal::new(s.client_id.clone());
        let business = RwSignal::new(s.business);
        view! {
            <details class="onedrive-help" open=s.client_id.is_empty()>
                <summary>"Einmalige Vorbereitung bei Microsoft"</summary>
                <ol class="small">
                    <li>{link(REGISTER_URL.into(), "App-Registrierungen".into())}" öffnen und „Neue Registrierung“ wählen, Name z. B. „Büro“."</li>
                    <li>"Unterstützte Kontotypen: die Auswahl, die persönliche Microsoft-Konten einschließt (für Firmenkonten: Konten in einem beliebigen Verzeichnis)."</li>
                    <li>"Unter „Authentifizierung“ die Einstellung „Öffentliche Clientflows zulassen“ einschalten."</li>
                    <li>"Die „Anwendungs-ID (Client)“ von der Übersicht hier eintragen. Ein Geheimnis braucht Büro nicht."</li>
                </ol>
            </details>
            <div class="blink-grid">
                <label>"Anwendungs-ID (Client)"
                    <input type="text" spellcheck="false" autocomplete="off" placeholder="00000000-0000-0000-0000-000000000000"
                        prop:value=move || id.get() on:input=move |ev| id.set(event_target_value(&ev)) />
                </label>
                <label>"Konto"
                    <select on:change=move |ev| business.set(event_target_value(&ev) == "1")>
                        <option value="0" selected=!s.business>"Privates Microsoft-Konto"</option>
                        <option value="1" selected=s.business>"Firma oder Schule"</option>
                    </select>
                </label>
            </div>
            <div class="button-row">
                <button class="primary" disabled=move || busy.get() || id.with(|i| i.trim().is_empty()) on:click=move |_| {
                    let i = OneDriveSettingsInput { client_id: Some(id.get_untracked()), business: Some(business.get_untracked()), ..Default::default() };
                    spawn_local(async move {
                        match c.api.send::<_, OneDriveStatus>("PATCH", "/api/onedrive", &i).await {
                            Ok(_) => connect(),
                            Err(e) => c.notify(e, true),
                        }
                    });
                }>"Mit OneDrive verbinden"</button>
            </div>
            {(!s.login_error.is_empty()).then(|| view! { <p class="error-text small">{s.login_error.clone()}</p> })}
        }
    };

    let login = move |l: &OneDriveLogin| {
        let code = l.code.clone();
        view! {
            <p>{link(l.url.clone(), l.url.clone())}" öffnen, mit dem Microsoft-Konto anmelden und diesen Code eingeben:"</p>
            <p class="onedrive-code"><code>{code}</code></p>
            <p class="muted small">"Büro wartet auf die Bestätigung …"</p>
            <div class="button-row"><button on:click=move |_| disconnect(false)>"Abbrechen"</button></div>
        }
    };

    let connected = move |s: &OneDriveStatus| {
        let working = s.running || s.restoring;
        let (enabled, weekly, hour, keep) = (s.enabled, s.weekly, s.hour, s.keep);
        let mut keeps = vec![3, 7, 14, 30, 60, 90];
        if !keeps.contains(&keep) {
            keeps.push(keep);
            keeps.sort_unstable();
        }
        let interval = if !enabled { "off" } else if weekly { "week" } else { "day" };
        view! {
            <div class="blink-grid">
                <label>"Automatisch sichern"
                    <select on:change=move |ev| {
                        let v = event_target_value(&ev);
                        save(OneDriveSettingsInput { enabled: Some(v != "off"), weekly: Some(v == "week"), ..Default::default() });
                    }>
                        {[("off", "aus"), ("day", "täglich"), ("week", "wöchentlich")].into_iter()
                            .map(|(v, l)| view! { <option value=v selected=v == interval>{l}</option> }).collect_view()}
                    </select>
                </label>
                <label>"Ab"
                    <select disabled=!enabled on:change=move |ev| save(OneDriveSettingsInput { hour: event_target_value(&ev).parse().ok(), ..Default::default() })>
                        {(0..24).map(|h| view! { <option value=h.to_string() selected=h == hour>{format!("{h:02}:00 Uhr")}</option> }).collect_view()}
                    </select>
                </label>
                <label>"Aufbewahren"
                    <select on:change=move |ev| save(OneDriveSettingsInput { keep: event_target_value(&ev).parse().ok(), ..Default::default() })>
                        {keeps.into_iter().map(|k| view! { <option value=k.to_string() selected=k == keep>{format!("die letzten {k}")}</option> }).collect_view()}
                    </select>
                </label>
            </div>
            <p class="small">
                {match s.last_success {
                    Some(t) => format!("Letzte Sicherung: {} – {}", format_ts(t), s.last_result),
                    None => "Noch keine Sicherung".to_string(),
                }}
            </p>
            {(!s.last_error.is_empty()).then(|| view! {
                <p class="error-text small">{format!("Letzter Versuch fehlgeschlagen: {}", s.last_error)}</p>
            })}
            {working.then(|| view! {
                <p class="small muted">{format!("{}: {} …", if s.running { "Sicherung läuft" } else { "Wiederherstellung läuft" }, s.phase)}</p>
            })}
            <div class="button-row">
                <button disabled=working on:click=backup_now><Icon name="upload" />"Jetzt sichern"</button>
                <button disabled=move || working || busy.get() on:click=show_backups><Icon name="download" />"Wiederherstellen …"</button>
                <button class="link" disabled=working on:click=move |_| disconnect(true)>"Trennen"</button>
            </div>
            {move || backups.get().map(|v| if v.is_empty() {
                view! { <p class="muted small">"In OneDrive liegen noch keine Sicherungen."</p> }.into_any()
            } else {
                view! {
                    <ul class="mail-folders onedrive-list">
                        {v.into_iter().map(|b| {
                            let b2 = b.clone();
                            view! {
                                <li>
                                    <span class="grow">
                                        {format!("{} · {} Dokumente · {}", format_ts(b.created_at), b.documents, format_size(b.size as i64))}
                                        {(!b.own).then(|| view! { <span class="muted">" · andere Installation"</span> })}
                                    </span>
                                    <button disabled=working on:click=move |_| restore(b2.clone())>"Einspielen"</button>
                                </li>
                            }
                        }).collect_view()}
                    </ul>
                }.into_any()
            })}
        }
    };

    view! {
        <h4>"Automatisch nach OneDrive"</h4>
        <p class="muted small">
            "Büro sichert in einen eigenen Ordner in OneDrive („Apps“) und lädt jede Datei nur einmal hoch. "
            "Die Sicherung ist nicht verschlüsselt: Wer Zugriff auf das Microsoft-Konto hat, kann die Dokumente lesen."
        </p>
        {move || status.with(|s| match s {
            None => view! { <p class="muted small">"Lade …"</p> }.into_any(),
            Some(s) => match &s.login {
                Some(l) => login(l).into_any(),
                None if s.connected => connected(s).into_any(),
                None => account(s).into_any(),
            },
        })}
    }
}

/// Hinweis über der Liste, solange die automatische Sicherung fehlschlägt
#[component]
pub fn BackupNotice() -> impl IntoView {
    let c = ctx();
    let status = RwSignal::new(None::<OneDriveStatus>);
    let load = move || {
        spawn_local(async move {
            if let Ok(s) = c.api.get::<OneDriveStatus>("/api/onedrive").await {
                status.set(Some(s));
            }
        });
    };
    load();
    let timer = set_interval_with_handle(load, std::time::Duration::from_secs(600)).ok();
    on_cleanup(move || {
        if let Some(t) = timer {
            t.clear();
        }
    });
    let problem = move || {
        status.with(|s| {
            let s = s.as_ref().filter(|s| s.enabled)?;
            let since = s.error_since?;
            let dismissed = crate::api::load(DISMISSED_KEY).and_then(|v| v.parse::<i64>().ok());
            (dismissed != Some(since)).then(|| (since, s.last_error.clone()))
        })
    };
    view! {
        {move || problem().map(|(since, msg)| view! {
            <div class="hit-notice" role="alert">
                <Icon name="save" class="sm" />
                <span class="grow">
                    <strong>"Datensicherung: "</strong>
                    {format!("Die Sicherung nach OneDrive schlägt seit {} fehl – {msg}", format_ts(since))}
                </span>
                <button class="link small" on:click=move |_| c.show_settings.set(true)>"Einstellungen"</button>
                <button class="icon" title="Hinweis ausblenden" aria-label="Hinweis ausblenden" on:click=move |_| {
                    crate::api::save(DISMISSED_KEY, Some(&since.to_string()));
                    status.update(|_| {});
                }><Icon name="x" class="sm" /></button>
            </div>
        })}
    }
}
