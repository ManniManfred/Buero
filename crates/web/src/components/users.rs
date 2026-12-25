// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Benutzerverwaltung (Einstellungen → Benutzer) und eigenes Passwort
//! (Einstellungen → Allgemein).

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{PasswordChange, User, UserInput, MIN_PASSWORD_LEN};

use crate::dialog::{self, choice};
use crate::icons::Icon;
use crate::state::ctx;
use crate::util::format_ts;

/// Wer angemeldet ist; Benutzer können hier ihr Passwort ändern
#[component]
pub fn OwnAccount() -> impl IntoView {
    let c = ctx();
    let me = c.me.get_untracked();
    if !me.auth_required || me.user_id == 0 {
        return ().into_any();
    }
    let open = RwSignal::new(false);
    let current = RwSignal::new(String::new());
    let new = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        spawn_local(async move {
            let body = PasswordChange { current: current.get_untracked(), new: new.get_untracked() };
            let r = c.api.send_empty("POST", "/api/auth/password", Some(&body)).await;
            let _ = busy.try_set(false);
            match r {
                Ok(()) => {
                    let _ = open.try_set(false);
                    let _ = current.try_set(String::new());
                    let _ = new.try_set(String::new());
                    c.notify("Passwort geändert – andere Geräte sind abgemeldet", false);
                }
                Err(e) => c.notify(e, true),
            }
        });
    };
    view! {
        <p class="muted small">"Angemeldet als "<b>{me.user}</b>{me.admin.then_some(" (Verwalter)")}</p>
        <Show when=move || open.get()
            fallback=move || view! { <div class="button-row"><button on:click=move |_| open.set(true)>"Passwort ändern"</button></div> }>
            <form class="user-form" on:submit=save>
                <label>"Bisheriges Passwort"
                    <input type="password" required autocomplete="current-password" prop:value=move || current.get()
                        on:input=move |ev| current.set(event_target_value(&ev)) />
                </label>
                <PasswordField label="Neues Passwort" value=new />
                <div class="button-row">
                    <button type="submit" class="primary" disabled=move || busy.get()>"Ändern"</button>
                    <button type="button" on:click=move |_| open.set(false)>"Abbrechen"</button>
                </div>
            </form>
        </Show>
    }
    .into_any()
}

#[component]
fn PasswordField(label: &'static str, value: RwSignal<String>) -> impl IntoView {
    view! {
        <label>{format!("{label} (mindestens {MIN_PASSWORD_LEN} Zeichen)")}
            <input type="password" required minlength=MIN_PASSWORD_LEN.to_string() autocomplete="new-password"
                prop:value=move || value.get() on:input=move |ev| value.set(event_target_value(&ev)) />
        </label>
    }
}

/// Offenes Formular: neuer Benutzer oder neues Passwort für einen vorhandenen
#[derive(Clone, PartialEq)]
enum Form {
    Closed,
    New,
    Password(User),
}

#[component]
pub fn UsersSection() -> impl IntoView {
    let c = ctx();
    let users = RwSignal::new(None::<Vec<User>>);
    let form = RwSignal::new(Form::Closed);
    let load = move || {
        spawn_local(async move {
            match c.api.get::<Vec<User>>("/api/users").await {
                Ok(v) => {
                    let _ = users.try_set(Some(v));
                }
                Err(e) => c.notify(e, true),
            }
            // Auswahl „Zuständig“ in den Aufgaben
            c.load_todos().await;
        });
    };
    load();
    let patch = move |id: i64, input: UserInput| {
        spawn_local(async move {
            if let Err(e) = c.api.send::<_, User>("PATCH", &format!("/api/users/{id}"), &input).await {
                c.notify(e, true);
            }
            load();
        });
    };
    let menu = move |u: User| {
        spawn_local(async move {
            let me = c.me.with_untracked(|m| m.user_id) == u.id;
            let mut choices = vec![choice("rename", "Umbenennen", "pencil")];
            // Den eigenen Zugang nicht versehentlich entziehen
            if !me {
                choices.push(choice("password", "Neues Passwort vergeben", "lock"));
                choices.push(choice("admin", if u.admin { "Verwalterrechte entziehen" } else { "Zum Verwalter machen" }, "settings"));
                choices.push(choice("active", if u.active { "Sperren" } else { "Entsperren" }, if u.active { "x" } else { "check" }));
                let mut d = choice("delete", "Löschen", "trash");
                d.danger = true;
                choices.push(d);
            }
            let Some(a) = dialog::menu(u.name.clone(), choices).ask().await else { return };
            match a.value.as_str() {
                "rename" => {
                    let Some(name) = dialog::prompt("Benutzer umbenennen", "Mit dem neuen Namen meldet er sich künftig an.").value(u.name).ok("Umbenennen").ask_text().await
                    else {
                        return;
                    };
                    patch(u.id, UserInput { name: Some(name), ..Default::default() });
                }
                "password" => {
                    let _ = form.try_set(Form::Password(u));
                }
                "admin" => patch(u.id, UserInput { admin: Some(!u.admin), ..Default::default() }),
                "active" => patch(u.id, UserInput { active: Some(!u.active), ..Default::default() }),
                "delete" => {
                    let d = dialog::confirm(
                        format!("Benutzer „{}“ löschen?", u.name),
                        "Er wird überall abgemeldet. Dokumente und Aufgaben bleiben erhalten; ihm zugewiesene Aufgaben haben dann keinen Zuständigen mehr.",
                    );
                    if d.ok("Löschen").danger().ask_ok().await {
                        if let Err(e) = c.api.send_empty::<()>("DELETE", &format!("/api/users/{}", u.id), None).await {
                            c.notify(e, true);
                        }
                        load();
                    }
                }
                _ => {}
            }
        });
    };
    view! {
        <h3>"Benutzer"</h3>
        <p class="muted small">
            "Jeder Benutzer meldet sich mit Namen und eigenem Passwort an. Alle sehen und bearbeiten dieselben Dokumente, Sammlungen und Aufgaben. "
            "Verwalter dürfen außerdem Benutzer, Einstellungen, E-Mail-Postfächer, KI-Zugang und Datensicherung ändern. "
            "Die Hauptanmeldung (ohne Namen, mit dem Passwort des Servers) bleibt immer Verwalter."
        </p>
        {(!c.me.with_untracked(|m| m.auth_required)).then(|| view! {
            <p class="status-warning"><Icon name="alert" />"Auf dem Server ist kein BUERO_PASSWORD gesetzt: Büro ist ohne Anmeldung offen, Benutzer lassen sich erst danach anlegen."</p>
        })}
        <ul class="token-list">
            {move || users.get().unwrap_or_default().into_iter().map(|u| {
                let u2 = u.clone();
                view! {
                    <li class="user-row" class:locked=!u.active>
                        <Icon name="users" />
                        <span class="grow">
                            <span>{u.name.clone()}</span>
                            {u.admin.then(|| view! { <span class="chip">"Verwalter"</span> })}
                            {(!u.active).then(|| view! { <span class="chip">"gesperrt"</span> })}
                            <span class="muted small">{match u.last_login {
                                Some(t) => format!("zuletzt angemeldet {}", format_ts(t)),
                                None => "noch nie angemeldet".to_string(),
                            }}</span>
                        </span>
                        <button class="icon" title="Benutzer bearbeiten" aria-label=format!("{} bearbeiten", u.name)
                            on:click=move |_| menu(u2.clone())><Icon name="more" /></button>
                    </li>
                }
            }).collect_view()}
        </ul>
        {move || match form.get() {
            Form::Closed => view! {
                <div class="button-row">
                    <button class="primary" disabled=!c.me.with_untracked(|m| m.auth_required) on:click=move |_| form.set(Form::New)>
                        <Icon name="plus" class="sm" />"Neuer Benutzer"</button>
                </div>
            }.into_any(),
            Form::New => view! { <UserForm user=None on_done=Callback::new(move |()| { form.set(Form::Closed); load(); }) /> }.into_any(),
            Form::Password(u) => view! { <UserForm user=Some(u) on_done=Callback::new(move |()| { form.set(Form::Closed); load(); }) /> }.into_any(),
        }}
    }
}

#[component]
fn UserForm(user: Option<User>, on_done: Callback<()>) -> impl IntoView {
    let c = ctx();
    let name = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let admin = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let id = user.as_ref().map(|u| u.id);
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        spawn_local(async move {
            let password = Some(password.get_untracked());
            let r = match id {
                None => {
                    let input = UserInput { name: Some(name.get_untracked()), password, admin: Some(admin.get_untracked()), active: None };
                    c.api.send::<_, User>("POST", "/api/users", &input).await
                }
                Some(id) => {
                    let input = UserInput { password, ..Default::default() };
                    c.api.send::<_, User>("PATCH", &format!("/api/users/{id}"), &input).await
                }
            };
            let _ = busy.try_set(false);
            match r {
                Ok(_) => on_done.run(()),
                Err(e) => c.notify(e, true),
            }
        });
    };
    view! {
        <form class="user-form" on:submit=save>
            {match user {
                Some(u) => view! {
                    <h4>{format!("Neues Passwort für „{}“", u.name)}</h4>
                    <p class="muted small">"Der Benutzer wird überall abgemeldet und kann das Passwort danach selbst ändern."</p>
                }.into_any(),
                None => view! {
                    <h4>"Neuer Benutzer"</h4>
                    <label>"Name"
                        <input type="text" required maxlength="60" autocomplete="off" prop:value=move || name.get()
                            on:input=move |ev| name.set(event_target_value(&ev)) />
                    </label>
                }.into_any(),
            }}
            <PasswordField label="Passwort" value=password />
            {id.is_none().then(|| view! {
                <label class="dialog-check">
                    <input type="checkbox" prop:checked=move || admin.get() on:change=move |ev| admin.set(event_target_checked(&ev)) />
                    "Verwalter"
                </label>
            })}
            <div class="button-row">
                <button type="submit" class="primary" disabled=move || busy.get()>{if id.is_some() { "Passwort setzen" } else { "Anlegen" }}</button>
                <button type="button" on:click=move |_| on_done.run(())>"Abbrechen"</button>
            </div>
        </form>
    }
}
