// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Aufgaben von einem Foto übernehmen: aufnehmen, erkennen lassen, prüfen, anlegen.
//! Dazu Einstellungen → Aufgaben: Schlüssel für die Handschrift-Erkennung.

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{AiKeyInput, TodoFound, TodoInput, TodoPhotoStatus};

use crate::components::onedrive::link;
use crate::components::scan::shrink;
use crate::components::todos::list_of_tab;
use crate::dialog;
use crate::icons::Icon;
use crate::state::{ctx, Ctx};

/// Zuletzt gewählte Erkennung: `ocr` oder `ai`
const MODE_KEY: &str = "buero.todo_photo";
/// Mehr nutzt weder der Texterkennung noch der KI
const MAX_EDGE: u32 = 2400;
const CONSOLE_URL: &str = "https://platform.claude.com/settings/keys";

/// Erkannte Aufgabe im Formular
#[derive(Clone, Copy)]
struct Row {
    id: usize,
    on: RwSignal<bool>,
    title: RwSignal<String>,
    due: RwSignal<String>,
    found: StoredValue<TodoFound>,
}

fn count(n: usize) -> String {
    format!("{n} {}", if n == 1 { "Aufgabe" } else { "Aufgaben" })
}

/// Vorschläge als bearbeitbare Zeilen; Erledigtes ist nicht ausgewählt
fn rows_of(found: Vec<TodoFound>) -> Vec<Row> {
    found
        .into_iter()
        .enumerate()
        .map(|(id, f)| Row {
            id,
            on: RwSignal::new(!f.done),
            title: RwSignal::new(f.title.clone()),
            due: RwSignal::new(f.due.clone().unwrap_or_default()),
            found: StoredValue::new(f),
        })
        .collect()
}

/// Von unten nach oben anlegen: Neue Aufgaben kommen an den Anfang der Liste. Angelegte
/// verschwinden aus `rows`, damit nach einem Fehler nichts doppelt entsteht.
async fn create(c: Ctx, rows: RwSignal<Option<Vec<Row>>>, list: Option<i64>) -> Result<usize, String> {
    let chosen: Vec<Row> = rows.with_untracked(|r| r.iter().flatten().filter(|r| r.on.get_untracked()).copied().collect());
    let mut n = 0;
    for r in chosen.into_iter().rev() {
        let title = r.title.get_untracked().trim().to_string();
        if title.is_empty() {
            continue;
        }
        let found = r.found.get_value();
        let input = TodoInput {
            title,
            note: found.note,
            steps: found.steps,
            due: Some(r.due.get_untracked()).filter(|d| !d.is_empty()),
            list_id: list,
            ..Default::default()
        };
        c.api.send::<_, i64>("POST", "/api/todos", &input).await?;
        n += 1;
        rows.try_update(|v| if let Some(v) = v { v.retain(|x| x.id != r.id) });
    }
    Ok(n)
}

#[component]
pub fn TodoPhoto() -> impl IntoView {
    let c = ctx();
    let status = RwSignal::new(None::<TodoPhotoStatus>);
    let ai = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let preview = RwSignal::new(None::<String>);
    let rows = RwSignal::new(None::<Vec<Row>>);
    let list = RwSignal::new(c.todo_tab.with_untracked(|t| list_of_tab(t)));
    let camera = NodeRef::<leptos::html::Input>::new();
    let gallery = NodeRef::<leptos::html::Input>::new();

    spawn_local(async move {
        c.load_todos().await;
        match c.api.get::<TodoPhotoStatus>("/api/todo-photo").await {
            Ok(s) => {
                ai.try_set(s.ai && (!s.ocr || crate::api::load(MODE_KEY).as_deref() != Some("ocr")));
                status.try_set(Some(s));
            }
            Err(e) => {
                c.notify(e, true);
                c.todo_photo.set(false);
            }
        }
    });
    let free = move || {
        if let Some(u) = preview.try_get_untracked().flatten() {
            let _ = web_sys::Url::revoke_object_url(&u);
        }
    };
    on_cleanup(free);

    let read = move |input: NodeRef<leptos::html::Input>| {
        let Some(input) = input.get_untracked() else { return };
        let Some(file) = input.files().and_then(|f| f.get(0)) else { return };
        input.set_value("");
        busy.set(true);
        rows.set(None);
        spawn_local(async move {
            let r = async {
                let photo = shrink(&file, MAX_EDGE).await?;
                free();
                preview.try_set(web_sys::Url::create_object_url_with_blob(&photo).ok());
                c.api.post_file::<Vec<TodoFound>>(&format!("/api/todo-photo?ai={}", ai.try_get_untracked().unwrap_or(false)), &photo).await
            }
            .await;
            // Inzwischen geschlossen
            if busy.try_set(false).is_some() {
                return;
            }
            match r {
                Ok(found) => rows.set(Some(rows_of(found))),
                Err(e) => c.notify(e, true),
            }
        });
    };
    let close = move || {
        let edited = busy.get_untracked() || rows.with_untracked(|r| r.as_ref().is_some_and(|r| !r.is_empty()));
        if !edited {
            c.todo_photo.set(false);
            return;
        }
        spawn_local(async move {
            if dialog::confirm("Aufgaben verwerfen?", "Die erkannten Aufgaben sind noch nicht angelegt.").ok("Verwerfen").danger().ask_ok().await {
                c.todo_photo.set(false);
            }
        });
    };
    let chosen = Memo::new(move |_| rows.with(|r| r.iter().flatten().filter(|r| r.on.get() && r.title.with(|t| !t.trim().is_empty())).count()));
    let save = move |_| {
        busy.set(true);
        spawn_local(async move {
            let r = create(c, rows, list.get_untracked()).await;
            c.load_todos().await;
            busy.try_set(false);
            match r {
                Ok(n) => {
                    c.notify(format!("{} angelegt", count(n)), false);
                    c.todo_photo.set(false);
                }
                Err(e) => c.notify(e, true),
            }
        });
    };
    let pick = move |i: NodeRef<leptos::html::Input>| {
        if let Some(i) = i.get_untracked() {
            i.click();
        }
    };

    view! {
        <div class="modal-bg">
            <div class="card modal todo-dialog todo-photo" role="dialog" aria-modal="true" aria-label="Aufgaben aus Foto">
                <div class="dialog-head">
                    <h3>"Aufgaben aus Foto"</h3>
                    <button type="button" class="icon" title="Schließen" on:click=move |_| close()><Icon name="x" /></button>
                </div>
                <input type="file" accept="image/*" capture="environment" style="display:none" node_ref=camera on:change=move |_| read(camera) />
                <input type="file" accept="image/*" style="display:none" node_ref=gallery on:change=move |_| read(gallery) />
                {move || status.get().map(|s| view! {
                    {(s.ocr && s.ai).then(|| view! {
                        <label>"Erkennung"
                            <select disabled=move || busy.get() on:change=move |ev| {
                                let v = event_target_value(&ev);
                                ai.set(v == "ai");
                                crate::api::save(MODE_KEY, Some(&v));
                            }>
                                <option value="ai" selected=ai.get_untracked()>"Handschrift und Gedrucktes (KI)"</option>
                                <option value="ocr" selected=!ai.get_untracked()>"Nur Gedrucktes (auf dem eigenen Server)"</option>
                            </select>
                        </label>
                    })}
                    <p class="muted small">{move || match (s.ocr, ai.get()) {
                        (_, true) => "Das Foto geht zum Lesen an Claude, die KI von Anthropic. Büro selbst speichert es nicht.",
                        (true, false) if s.ai => "Das Foto bleibt auf deinem Server und wird nicht gespeichert. Handschrift erkennt er kaum.",
                        (true, false) if c.is_admin() => "Erkennt gedruckten Text. Handschrift geht nur mit KI, einschalten unter Einstellungen → Aufgaben.",
                        (true, false) => "Erkennt gedruckten Text. Handschrift geht nur mit KI, die kann ein Verwalter einschalten.",
                        _ => "Auf diesem Server ist keine Texterkennung eingeschaltet.",
                    }}</p>
                    <div class="button-row">
                        <button class:primary=move || rows.with(Option::is_none) disabled=move || busy.get() || !(s.ocr || s.ai) on:click=move |_| pick(camera)>
                            <Icon name="camera" />"Foto aufnehmen"</button>
                        <button disabled=move || busy.get() || !(s.ocr || s.ai) on:click=move |_| pick(gallery)>
                            <Icon name="image-plus" />"Bild wählen"</button>
                    </div>
                })}
                {move || preview.get().map(|u| view! { <img class="todo-photo-image" src=u alt="Foto" /> })}
                <Show when=move || busy.get() && rows.with(Option::is_none)>
                    <p class="muted">"Aufgaben werden gelesen …"</p>
                </Show>
                <Show when=move || rows.with(|r| r.as_ref().is_some_and(Vec::is_empty)) && !busy.get()>
                    <p>"Keine Aufgaben erkannt. Am besten klappt es von oben, bei gutem Licht und ohne Schatten."</p>
                </Show>
                <Show when=move || rows.with(|r| r.as_ref().is_some_and(|r| !r.is_empty()))>
                    <p class="muted small">"Bitte prüfen und bei Bedarf verbessern. Angelegt wird, was angehakt ist."</p>
                    <div class="todo-photo-rows">
                        <For each=move || rows.get().unwrap_or_default() key=|r| r.id let:r>
                            <div class="todo-photo-row" class:muted=move || !r.on.get()>
                                <input type="checkbox" aria-label="Übernehmen" prop:checked=move || r.on.get() on:change=move |_| r.on.update(|o| *o = !*o) />
                                <input type="text" aria-label="Titel" prop:value=move || r.title.get() on:input=move |ev| r.title.set(event_target_value(&ev)) />
                                <input type="date" aria-label="Fällig" prop:value=move || r.due.get() on:input=move |ev| r.due.set(event_target_value(&ev)) />
                                {r.found.with_value(|f| {
                                    let mut more: Vec<String> = f.steps.iter().map(|s| s.title.clone()).collect();
                                    if !f.note.is_empty() {
                                        more.insert(0, f.note.clone());
                                    }
                                    (!more.is_empty()).then(|| view! { <span class="muted small todo-photo-more">{more.join(" · ")}</span> })
                                })}
                            </div>
                        </For>
                    </div>
                    <label>"Liste"
                        <select on:change=move |ev| list.set(event_target_value(&ev).parse().ok())>
                            {move || {
                                let first = c.todos.with(|t| t.lists.iter().find(|l| !l.private).map(|l| l.id));
                                let now = list.get_untracked().or(first);
                                c.todos.with(|t| t.lists.iter().map(|l| view! {
                                    <option value=l.id.to_string() selected=now == Some(l.id)>{l.name.clone()}</option>
                                }).collect_view())
                            }}
                        </select>
                    </label>
                    <div class="button-row">
                        <button class="primary" disabled=move || busy.get() || chosen.get() == 0 on:click=save>
                            {move || format!("{} anlegen", count(chosen.get()))}</button>
                    </div>
                </Show>
            </div>
        </div>
    }
}

/// Einstellungen → Aufgaben: Handschrift per KI ein- und ausschalten (nur Verwalter)
#[component]
pub fn PhotoSection() -> impl IntoView {
    let c = ctx();
    let on = RwSignal::new(None::<bool>);
    let key = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let load = move || async move {
        if let Ok(s) = c.api.get::<TodoPhotoStatus>("/api/todo-photo").await {
            on.try_set(Some(s.ai));
        }
    };
    if c.is_admin() {
        spawn_local(load());
    }
    let save = move |k: String| {
        busy.set(true);
        spawn_local(async move {
            let done = if k.is_empty() { "Handschrift-Erkennung ausgeschaltet" } else { "Handschrift-Erkennung eingeschaltet" };
            match c.api.send_empty("PUT", "/api/ai", Some(&AiKeyInput { key: k })).await {
                Ok(()) => {
                    key.try_set(String::new());
                    c.notify(done, false);
                }
                Err(e) => c.notify(e, true),
            }
            load().await;
            busy.try_set(false);
        });
    };
    view! {
        <hr />
        <h3>"Aufgaben aus Fotos"</h3>
        <p class="muted small">
            "Das Kamera-Symbol im Bereich „Aufgaben“ liest Aufgaben von einem Foto. Gedrucktes erkennt der Server selbst. "
            "Für Handschrift braucht es Claude, die KI von Anthropic."
        </p>
        {move || on.get().map(|on| if on {
            view! {
                <p class="small">"Handschrift-Erkennung ist eingeschaltet, für alle Benutzer."</p>
                <div class="button-row"><button disabled=move || busy.get() on:click=move |_| save(String::new())>"Ausschalten"</button></div>
            }.into_any()
        } else {
            view! {
                <p class="small">
                    "Dazu bei Anthropic ein Konto mit Guthaben anlegen und "{link(CONSOLE_URL.into(), "einen API-Schlüssel erstellen".into())}
                    ". Jedes Foto kostet dort wenige Cent, gleich welcher Benutzer es aufnimmt. "
                    "Die Fotos gehen dabei an Anthropic und werden dort 30 Tage aufbewahrt."
                </p>
                <form on:submit=move |ev: leptos::ev::SubmitEvent| { ev.prevent_default(); save(key.get_untracked().trim().to_string()); }>
                    <label>"API-Schlüssel"
                        <input type="password" autocomplete="off" spellcheck="false" placeholder="sk-ant-…"
                            prop:value=move || key.get() on:input=move |ev| key.set(event_target_value(&ev)) />
                    </label>
                    <div class="button-row">
                        <button class="primary" type="submit" disabled=move || busy.get() || key.with(|k| k.trim().is_empty())>
                            {move || if busy.get() { "Wird geprüft …" } else { "Einschalten" }}</button>
                    </div>
                </form>
            }.into_any()
        })}
    }
}
