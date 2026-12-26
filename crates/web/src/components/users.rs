// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Benutzerverwaltung (Einstellungen → Benutzer) und eigenes Passwort
//! (Einstellungen → Allgemein).

use std::collections::{HashMap, HashSet};

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{Collection, PasswordChange, User, UserCollection, UserInput, UserScope, MIN_PASSWORD_LEN};

use crate::components::colltree::{ancestors, tree_rows, TreeRow};
use crate::dialog::{self, choice};
use crate::icons::Icon;
use crate::state::{collection_path, ctx};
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
    /// Rechte an Sammlungen
    Scope(User),
}

/// Freigegebene Sammlungen: Nummer → bearbeiten (sonst nur lesen); `None` = alle
type Rights = Option<HashMap<i64, bool>>;

fn rights_of(u: &User) -> Rights {
    u.collections.as_ref().map(|v| v.iter().map(|c| (c.id, c.write)).collect())
}

fn scope_of(r: Rights) -> UserScope {
    UserScope { collections: r.map(|m| m.into_iter().map(|(id, write)| UserCollection { id, write }).collect()) }
}

/// Recht, das eine übergeordnete Sammlung vererbt
fn inherited(cs: &[Collection], rights: &HashMap<i64, bool>, id: i64) -> Option<bool> {
    ancestors(cs, [id]).iter().filter_map(|a| rights.get(a).copied()).max()
}

fn rights_label(cs: &[Collection], u: &User) -> String {
    if u.admin {
        return "sieht alles".into();
    }
    match &u.collections {
        None => "alle Sammlungen".into(),
        Some(v) if v.is_empty() => "keine Sammlungen".into(),
        Some(v) => {
            let mut names: Vec<String> =
                v.iter().map(|c| format!("{}{}", collection_path(cs, c.id), if c.write { "" } else { " (nur lesen)" })).collect();
            names.sort_by_key(|n| n.to_lowercase());
            let more = names.len().saturating_sub(3);
            names.truncate(3);
            format!("{}{}", names.join(", "), if more > 0 { format!(" und {more} weitere") } else { String::new() })
        }
    }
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
            c.load_persons().await;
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
            if !u.admin {
                choices.push(choice("scope", "Rechte an Sammlungen", "folder"));
            }
            choices.push(choice("person", "Mit Person koppeln", "users"));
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
                "scope" => {
                    let _ = form.try_set(Form::Scope(u));
                }
                "person" => crate::components::persons::couple(c, u.id, u.name).await,
                "admin" => patch(u.id, UserInput { admin: Some(!u.admin), ..Default::default() }),
                "active" => patch(u.id, UserInput { active: Some(!u.active), ..Default::default() }),
                "delete" => {
                    let d = dialog::confirm(
                        format!("Benutzer „{}“ löschen?", u.name),
                        "Er wird überall abgemeldet. Dokumente, gemeinsame Aufgaben, seine Arbeitszeiten und eine gekoppelte Person bleiben erhalten; ihm zugewiesene haben dann keinen Zuständigen mehr. Seine privaten Aufgabenlisten werden gelöscht.",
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
            "Jeder Benutzer meldet sich mit Namen und eigenem Passwort an und sieht alle oder nur ausgewählte Sammlungen – zum Lesen oder zum Bearbeiten. "
            "Aufgaben, Schläge, Tiere und die Namen der Personen sind für alle gemeinsam. "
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
                            {
                                let u = u.clone();
                                let id = u.id;
                                view! {
                                    {move || crate::components::persons::person_of(c, id).map(|p| view! { <span class="chip">{p.data.name}</span> })}
                                    <span class="muted small">{move || c.collections.with(|cs| rights_label(cs, &u))}" · "</span>
                                }
                            }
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
            Form::Scope(u) => view! { <ScopeForm user=u on_done=Callback::new(move |()| { form.set(Form::Closed); load(); }) /> }.into_any(),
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
    let rights = RwSignal::new(None);
    let busy = RwSignal::new(false);
    let id = user.as_ref().map(|u| u.id);
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        spawn_local(async move {
            let password = Some(password.get_untracked());
            let r = match id {
                None => {
                    let input = UserInput { name: Some(name.get_untracked()), password, admin: Some(admin.get_untracked()), active: None, scope: Some(scope_of(rights.get_untracked())) };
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
                <Show when=move || !admin.get()><ScopeEditor rights=rights /></Show>
            })}
            <div class="button-row">
                <button type="submit" class="primary" disabled=move || busy.get()>{if id.is_some() { "Passwort setzen" } else { "Anlegen" }}</button>
                <button type="button" on:click=move |_| on_done.run(())>"Abbrechen"</button>
            </div>
        </form>
    }
}

/// Rechte eines vorhandenen Benutzers ändern
#[component]
fn ScopeForm(user: User, on_done: Callback<()>) -> impl IntoView {
    let c = ctx();
    let rights = RwSignal::new(rights_of(&user));
    let busy = RwSignal::new(false);
    let id = user.id;
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        spawn_local(async move {
            let input = UserInput { scope: Some(scope_of(rights.get_untracked())), ..Default::default() };
            let r = c.api.send::<_, User>("PATCH", &format!("/api/users/{id}"), &input).await;
            let _ = busy.try_set(false);
            match r {
                Ok(_) => on_done.run(()),
                Err(e) => c.notify(e, true),
            }
        });
    };
    view! {
        <form class="user-form wide" on:submit=save>
            <h4>{format!("Rechte von „{}“", user.name)}</h4>
            <ScopeEditor rights=rights />
            <div class="button-row">
                <button type="submit" class="primary" disabled=move || busy.get()>"Speichern"</button>
                <button type="button" on:click=move |_| on_done.run(())>"Abbrechen"</button>
            </div>
        </form>
    }
}

/// Alle oder ausgewählte Sammlungen, je Sammlung „nur lesen“ oder „bearbeiten“
#[component]
fn ScopeEditor(rights: RwSignal<Rights>) -> impl IntoView {
    let c = ctx();
    // Der Weg zu den schon freigegebenen Sammlungen ist aufgeklappt
    let expanded: RwSignal<HashSet<i64>> = RwSignal::new(c.collections.with_untracked(|cs| {
        ancestors(cs, rights.with_untracked(|r| r.iter().flatten().map(|(id, _)| *id).collect::<Vec<_>>()))
    }));
    let filter = RwSignal::new(String::new());
    let all = Memo::new(move |_| rights.with(Option::is_none));
    // Auswahl bleibt erhalten, wenn man zwischendurch „Alle“ anklickt
    let kept = StoredValue::new(HashMap::new());
    let set_all = move |on: bool| {
        rights.update(|r| match (on, r.take()) {
            (true, Some(m)) => kept.set_value(m),
            (true, None) => {}
            (false, Some(m)) => *r = Some(m),
            (false, None) => *r = Some(kept.get_value()),
        })
    };
    let pick = move |id: i64, value: String| {
        rights.update(|r| {
            if let Some(m) = r {
                match value.as_str() {
                    "read" => m.insert(id, false),
                    "write" => m.insert(id, true),
                    _ => m.remove(&id),
                };
            }
        })
    };
    view! {
        <fieldset class="user-scope">
            <label><input type="radio" name="user-scope" prop:checked=move || all.get() on:change=move |_| set_all(true) />
                "Alle Sammlungen und der Eingang, bearbeiten"</label>
            <label><input type="radio" name="user-scope" prop:checked=move || !all.get() on:change=move |_| set_all(false) />
                "Nur ausgewählte Sammlungen"</label>
            <Show when=move || !all.get()>
                <p class="muted small">
                    "Ein Recht gilt auch für alle Untersammlungen. Dokumente im Eingang und in anderen Sammlungen bleiben unsichtbar; "
                    "liegt ein Dokument in mehreren Sammlungen, genügt eine freigegebene."
                </p>
                <input type="search" placeholder="Sammlung suchen …" aria-label="Sammlung suchen" prop:value=move || filter.get()
                    on:input=move |ev| filter.set(event_target_value(&ev))
                    on:keydown=move |ev| if ev.key() == "Enter" { ev.prevent_default() } />
                <div class="user-scope-tree">
                    {move || c.collections.with(|cs| rights.with(|r| {
                        let chosen = r.clone().unwrap_or_default();
                        let above = ancestors(cs, chosen.keys().copied());
                        let rows = expanded.with(|e| filter.with(|f| tree_rows(cs, e, f)));
                        if rows.is_empty() {
                            return view! { <p class="muted small">"Keine passende Sammlung"</p> }.into_any();
                        }
                        rows.into_iter().map(|TreeRow { col, depth, has_children, open, can_toggle }| {
                            let id = col.id;
                            let from_above = inherited(cs, &chosen, id);
                            let own = chosen.get(&id).copied();
                            let hidden = has_children && !open && above.contains(&id);
                            let none = match from_above {
                                None => "Kein Zugriff",
                                Some(false) => "Lesen (geerbt)",
                                Some(true) => "Bearbeiten (geerbt)",
                            };
                            view! {
                                <div class="user-scope-row" style=format!("padding-left: {}px", depth * 16)>
                                    <button type="button" class="icon twisty" class:none=!has_children disabled=!can_toggle
                                        aria-label=if open { "Zuklappen" } else { "Aufklappen" }
                                        on:click=move |_| expanded.update(|e| if !e.remove(&id) { e.insert(id); })>
                                        <Icon name=if open { "chevron-down" } else { "chevron-right" } class="sm" />
                                    </button>
                                    <span class="grow ellipsis" title=col.name.clone()>{col.name.clone()}
                                        {hidden.then(|| view! { <span class="muted" title="Enthält freigegebene Untersammlungen">" •"</span> })}
                                    </span>
                                    // Vererbtes „Bearbeiten“ lässt sich unten nicht einschränken
                                    <select aria-label=format!("Recht an „{}“", col.name) disabled=from_above == Some(true) && own.is_none()
                                        on:change=move |ev| pick(id, event_target_value(&ev))>
                                        <option value="" selected=own.is_none()>{none}</option>
                                        <option value="read" selected=own == Some(false)>"Nur lesen"</option>
                                        <option value="write" selected=own == Some(true)>"Bearbeiten"</option>
                                    </select>
                                </div>
                            }
                        }).collect_view().into_any()
                    }))}
                </div>
            </Show>
        </fieldset>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherits_strongest_right() {
        let coll = |id, parent_id| Collection {
            id,
            parent_id,
            name: format!("S{id}"),
            color: None,
            document_count: 0,
            ai_locked: false,
            read_only: false,
        };
        let cs = [coll(1, None), coll(2, Some(1)), coll(3, Some(2)), coll(4, None)];
        let r = HashMap::from([(1, true), (2, false)]);
        assert_eq!([1, 2, 3, 4].map(|id| inherited(&cs, &r, id)), [None, Some(true), Some(true), None]);
        let user = |collections| User { collections, ..Default::default() };
        assert_eq!(rights_label(&cs, &user(None)), "alle Sammlungen");
        assert_eq!(rights_label(&cs, &user(Some(vec![UserCollection { id: 2, write: false }]))), "S1 / S2 (nur lesen)");
    }
}
