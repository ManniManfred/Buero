// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Einstellungen → Aufgaben: Import aus Microsoft To Do.

use std::collections::HashSet;

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{OneDriveSettingsInput, OneDriveStatus, TodoImport, TodoImportInput, TodoImportList, TodoImportResult, TodoImportStart};

use crate::components::onedrive::{link, RegisterHelp, ID_FORM};
use crate::state::ctx;

fn count(n: i64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Meldung nach dem Import
fn summary(r: &TodoImportResult) -> String {
    if r.todos == 0 {
        return "Nichts Neues zu importieren".into();
    }
    let mut s = format!("{} importiert", count(r.todos, "Aufgabe", "Aufgaben"));
    if r.lists > 0 {
        s += &format!(", {} angelegt", count(r.lists, "Liste", "Listen"));
    }
    if r.adjusted > 0 {
        s += &format!(". Bei {} passt die Wiederholung nur ungefähr, die genaue steht in der Notiz", r.adjusted);
    }
    if r.attachments > 0 {
        s += &format!(". Nicht übernommen: Anhänge von {} (Hinweis in der Notiz)", count(r.attachments, "Aufgabe", "Aufgaben"));
    }
    s
}

#[component]
pub fn TodoImportSection() -> impl IntoView {
    let c = ctx();
    let status = RwSignal::new(None::<TodoImport>);
    let busy = RwSignal::new(false);

    let load = move || async move {
        match c.api.get::<TodoImport>("/api/todo-import").await {
            Ok(s) => {
                if status.with_untracked(|o| o.as_ref() != Some(&s)) {
                    status.set(Some(s));
                }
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
            if status.with_untracked(|s| s.as_ref().is_some_and(|s| s.login.is_some() || !s.phase.is_empty())) {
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
    let cancel = move || {
        spawn_local(async move {
            if let Err(e) = c.api.send_empty::<()>("DELETE", "/api/todo-import", None).await {
                c.notify(e, true);
            }
            load().await;
        });
    };

    let begin = move |s: &TodoImport| {
        let ready = s.ready;
        if !ready && !c.is_admin() {
            return view! { <p>"Dafür muss ein Verwalter hier zuerst einmalig eine Anwendungs-ID von Microsoft eintragen."</p> }.into_any();
        }
        let id = RwSignal::new(String::new());
        let business = RwSignal::new(s.business);
        view! {
            {(!ready).then(|| view! {
                <RegisterHelp open=true />
                <label>"Anwendungs-ID (Client)"
                    <input type="text" spellcheck="false" autocomplete="off" placeholder=ID_FORM
                        prop:value=move || id.get() on:input=move |ev| id.set(event_target_value(&ev)) />
                </label>
            })}
            <label>"Konto"
                <select on:change=move |ev| business.set(event_target_value(&ev) == "1")>
                    <option value="0" selected=!s.business>"Privates Microsoft-Konto"</option>
                    <option value="1" selected=s.business>"Firma oder Schule"</option>
                </select>
            </label>
            <div class="button-row">
                <button class="primary" disabled=move || busy.get() || !ready && id.with(|i| i.trim().is_empty()) on:click=move |_| {
                    busy.set(true);
                    spawn_local(async move {
                        let start = TodoImportStart { business: business.get_untracked() };
                        let r = async {
                            if !ready {
                                let i = OneDriveSettingsInput { client_id: Some(id.get_untracked()), business: Some(start.business), ..Default::default() };
                                c.api.send::<_, OneDriveStatus>("PATCH", "/api/onedrive", &i).await?;
                            }
                            c.api.send_empty("POST", "/api/todo-import", Some(&start)).await
                        }
                        .await;
                        match r {
                            Ok(()) => load().await,
                            Err(e) => c.notify(e, true),
                        }
                        busy.set(false);
                    });
                }>"Bei Microsoft anmelden"</button>
            </div>
            {(!s.error.is_empty()).then(|| view! { <p class="error-text small">{s.error.clone()}</p> })}
        }
        .into_any()
    };

    let choose = move |lists: Vec<TodoImportList>| {
        let chosen = RwSignal::new(lists.iter().filter(|l| l.open > 0).map(|l| l.id.clone()).collect::<HashSet<_>>());
        let done = RwSignal::new(false);
        let private = RwSignal::new(false);
        let has_done = lists.iter().any(|l| l.done > 0);
        let all = lists.clone();
        let total = Memo::new(move |_| {
            chosen.with(|c| all.iter().filter(|l| c.contains(&l.id)).map(|l| l.open + if done.get() { l.done } else { 0 }).sum::<i64>())
        });
        view! {
            <p>"Welche Listen sollen ins Büro?"</p>
            <ul class="mail-folders todo-import">
                {lists.into_iter().map(|l| {
                    let (id, id2) = (l.id.clone(), l.id.clone());
                    let mut info = vec![format!("{} offen", l.open)];
                    if l.done > 0 {
                        info.push(format!("{} erledigt", l.done));
                    }
                    if l.known > 0 {
                        info.push(format!("{} schon importiert", l.known));
                    }
                    view! {
                        <li>
                            <label class="check grow">
                                <input type="checkbox" prop:checked=move || chosen.with(|c| c.contains(&id))
                                    on:change=move |_| chosen.update(|c| if !c.remove(&id2) { c.insert(id2.clone()); }) />
                                <span class="grow">{l.name}</span>
                                <span class="muted small">{info.join(" · ")}</span>
                            </label>
                        </li>
                    }
                }).collect_view()}
            </ul>
            {has_done.then(|| view! {
                <label class="check">
                    <input type="checkbox" prop:checked=move || done.get() on:change=move |_| done.update(|d| *d = !*d) />
                    "Auch erledigte Aufgaben"
                </label>
            })}
            // Ohne Benutzer gibt es niemanden, vor dem etwas privat wäre
            {c.todos.with_untracked(|t| !t.users.is_empty()).then(|| view! {
                <label class="check">
                    <input type="checkbox" prop:checked=move || private.get() on:change=move |_| private.update(|d| *d = !*d) />
                    "In private Listen, die nur ich sehe"
                </label>
            })}
            <p class="muted small">"Gleichnamige Listen im Büro werden ergänzt, fehlende angelegt."</p>
            <div class="button-row">
                <button class="primary" disabled=move || busy.get() || total.get() == 0 on:click=move |_| {
                    busy.set(true);
                    spawn_local(async move {
                        let i = TodoImportInput {
                            lists: chosen.get_untracked().into_iter().collect(),
                            done: done.get_untracked(),
                            private: private.get_untracked(),
                        };
                        match c.api.send::<_, TodoImportResult>("POST", "/api/todo-import/run", &i).await {
                            Ok(r) => {
                                c.notify(summary(&r), false);
                                c.load_todos().await;
                            }
                            Err(e) => c.notify(e, true),
                        }
                        load().await;
                        busy.set(false);
                    });
                }>{move || if busy.get() { "Wird importiert …".into() } else { format!("{} importieren", count(total.get(), "Aufgabe", "Aufgaben")) }}</button>
                <button disabled=move || busy.get() on:click=move |_| cancel()>"Abbrechen"</button>
            </div>
        }
    };

    view! {
        <h3>"Aus Microsoft To Do importieren"</h3>
        <p class="muted small">
            "Übernimmt Listen mit Aufgaben, Notizen, Teilschritten, Fälligkeit, Wiederholung und Stern. "
            "Büro darf bei Microsoft nur lesen und merkt sich den Zugang nicht. Ein erneuter Import holt nur, was noch fehlt."
        </p>
        {move || status.get().map(|s| if let Some(l) = &s.login {
            view! {
                <p>{link(l.url.clone(), l.url.clone())}" öffnen, mit dem Microsoft-Konto anmelden und diesen Code eingeben:"</p>
                <p class="onedrive-code"><code>{l.code.clone()}</code></p>
                <p class="muted small">"Büro wartet auf die Bestätigung …"</p>
                <div class="button-row"><button on:click=move |_| cancel()>"Abbrechen"</button></div>
            }.into_any()
        } else if !s.phase.is_empty() {
            view! {
                <p class="muted">{format!("Aufgaben werden geholt: {} …", s.phase)}</p>
                <div class="button-row"><button on:click=move |_| cancel()>"Abbrechen"</button></div>
            }.into_any()
        } else if let Some(lists) = s.lists {
            choose(lists).into_any()
        } else {
            begin(&s).into_any()
        })}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages() {
        assert_eq!(summary(&TodoImportResult::default()), "Nichts Neues zu importieren");
        assert_eq!(summary(&TodoImportResult { todos: 1, lists: 2, ..Default::default() }), "1 Aufgabe importiert, 2 Listen angelegt");
        let r = TodoImportResult { todos: 5, adjusted: 1, attachments: 2, ..Default::default() };
        assert_eq!(
            summary(&r),
            "5 Aufgaben importiert. Bei 1 passt die Wiederholung nur ungefähr, die genaue steht in der Notiz. \
             Nicht übernommen: Anhänge von 2 Aufgaben (Hinweis in der Notiz)"
        );
    }
}
