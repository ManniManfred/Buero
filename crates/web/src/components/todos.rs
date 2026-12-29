// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Aufgaben: Bereich mit festen Ansichten („Mein Tag“, …), eigenen Listen und
//! Board, Bearbeiten-Dialog sowie die Abschnitte bei Dokumenten, Schlägen und
//! Tieren. (`tasks.rs` zeigt dagegen die Hintergrundaufgaben des Servers.)

use std::sync::{Arc, Mutex};

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use shared::{
    FarmObject, ListResponse, Todo, TodoColumnInput, TodoInput, TodoList, TodoListInput, TodoMove, TodoStep, TodoUpdate, Todos,
};
use wasm_bindgen::JsCast;

use crate::components::farm::{self, Pick};
use crate::dialog::{self, choice};
use crate::icons::Icon;
use crate::state::{ctx, Ctx};
use crate::util::{format_date, format_ts};

/// So viele erledigte Karten zeigt das Board
const BOARD_DONE: usize = 20;
/// So viele Aufgaben zeigt die Karte in der Übersicht
const CARD_LIMIT: usize = 8;

/// localStorage: Namen der zugeklappten Gruppen (JSON)
const CLOSED_KEY: &str = "buero.todo_groups_closed";
/// localStorage: zuletzt gewählte Darstellung der Listen (`board` oder leer)
const VIEW_KEY: &str = "buero.todo_view";

/// Heute plus `days` Tage als `YYYY-MM-DD` (Ortszeit)
fn day(days: i32) -> String {
    let d = js_sys::Date::new_0();
    d.set_date((d.get_date() as i32 + days) as u32);
    format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
}

/// Zeitpunkt wie im Feld für Erinnerungen: in so vielen Minuten
fn minute(minutes: f64) -> String {
    let d = js_sys::Date::new(&(js_sys::Date::now() + minutes * 60_000.0).into());
    format!("{:04}-{:02}-{:02}T{:02}:{:02}", d.get_full_year(), d.get_month() + 1, d.get_date(), d.get_hours(), d.get_minutes())
}

/// Nummer des angemeldeten Benutzers (0 = Hauptanmeldung)
fn me(c: Ctx) -> i64 {
    c.me.with_untracked(|m| m.user_id)
}

pub fn today() -> String {
    day(0)
}

// ---------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------

/// Änderung senden und Aufgaben neu laden; Fehler werden gemeldet
async fn call<B: Serialize>(c: Ctx, method: &str, path: &str, body: Option<&B>) -> bool {
    let r = c.api.send_empty(method, path, body).await;
    c.load_todos().await;
    match r {
        Ok(()) => true,
        Err(e) => {
            c.notify(e, true);
            false
        }
    }
}

/// Anlegen: Nummer des neuen Eintrags
async fn post<B: Serialize>(c: Ctx, path: &str, body: &B) -> Option<i64> {
    match c.api.send::<_, i64>("POST", path, body).await {
        Ok(id) => {
            c.load_todos().await;
            Some(id)
        }
        Err(e) => {
            c.notify(e, true);
            None
        }
    }
}

type Step = std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>>>>;

thread_local! {
    /// Offene Änderungen und ob sie gerade gesendet werden
    static QUEUE: std::cell::RefCell<(std::collections::VecDeque<Step>, bool)> = Default::default();
}

/// Änderungen nacheinander senden: Verlässt man ein Feld mit einem Klick auf einen Knopf, sind es
/// zwei zugleich, und die spätere muss gelten. Neu geladen wird nach der letzten.
fn in_order(c: Ctx, step: Step) {
    let busy = QUEUE.with_borrow_mut(|q| {
        q.0.push_back(step);
        std::mem::replace(&mut q.1, true)
    });
    if busy {
        return;
    }
    spawn_local(async move {
        loop {
            while let Some(step) = QUEUE.with_borrow_mut(|q| q.0.pop_front()) {
                if let Err(e) = step.await {
                    c.notify(e, true);
                }
            }
            c.load_todos().await;
            if QUEUE.with_borrow_mut(|q| { q.1 = !q.0.is_empty(); !q.1 }) {
                return;
            }
        }
    });
}

fn change(c: Ctx, id: i64, u: TodoUpdate) {
    in_order(c, Box::pin(async move { c.api.send_empty("PATCH", &format!("/api/todos/{id}"), Some(&u)).await }));
}

fn move_to(c: Ctx, id: i64, m: TodoMove) {
    in_order(c, Box::pin(async move { c.api.send_empty("POST", &format!("/api/todos/{id}/move"), Some(&m)).await }));
}

/// Liste mit der zuletzt gewählten Darstellung öffnen
fn open_list(c: Ctx, id: i64) {
    let view = if crate::api::load(VIEW_KEY).as_deref() == Some("board") { "board" } else { "liste" };
    c.open_todos(&format!("{view}/{id}"));
}

fn create_list(c: Ctx) {
    spawn_local(async move {
        let d = dialog::prompt("Neue Aufgabenliste", "").placeholder("Name, z. B. Hof").ok("Anlegen");
        // Ohne Benutzer gibt es niemanden, vor dem etwas privat wäre
        let d = if c.todos.with_untracked(|t| t.users.is_empty()) { d } else { d.check("Privat: nur ich sehe diese Liste", false) };
        let Some(a) = d.ask().await else { return };
        let name = a.value.trim().to_string();
        if name.is_empty() {
            return;
        }
        if let Some(id) = post(c, "/api/todo-lists", &TodoListInput { name: Some(name), private: Some(a.checked), ..Default::default() }).await {
            open_list(c, id);
        }
    });
}

fn list_menu(c: Ctx, l: TodoList) {
    spawn_local(async move {
        let mut choices = vec![choice("rename", "Umbenennen", "pencil"), choice("color", "Farbe", "tag"), choice("group", "Gruppe", "folder")];
        // Eine gemeinsame Liste muss bleiben, und anderen nehmen dürfen sie nur Verwalter
        let spare = l.private || c.is_admin() && c.todos.with_untracked(|t| t.lists.iter().filter(|x| !x.private).count() > 1);
        if l.private {
            choices.push(choice("share", "Mit allen teilen", "users"));
        } else if spare && c.todos.with_untracked(|t| !t.users.is_empty()) {
            choices.push(choice("private", "Privat machen", "lock"));
        }
        if spare {
            let mut d = choice("delete", "Löschen", "trash");
            d.danger = true;
            choices.push(d);
        }
        let Some(a) = dialog::menu(l.name.clone(), choices).ask().await else { return };
        let path = format!("/api/todo-lists/{}", l.id);
        match a.value.as_str() {
            "rename" => {
                let Some(name) = dialog::prompt("Liste umbenennen", "").value(l.name).ok("Umbenennen").ask_text().await else { return };
                call(c, "PATCH", &path, Some(&TodoListInput { name: Some(name), ..Default::default() })).await;
            }
            "color" => {
                let d = dialog::confirm(format!("Farbe für „{}“", l.name), "").colors().value(l.color.unwrap_or_default()).ok("Übernehmen");
                let Some(a) = d.ask().await else { return };
                call(c, "PATCH", &path, Some(&TodoListInput { color: Some(a.value), ..Default::default() })).await;
            }
            "group" => {
                let Some(group) = pick_group(c, &l).await else { return };
                call(c, "PATCH", &path, Some(&TodoListInput { group: Some(group), ..Default::default() })).await;
            }
            "share" => {
                let d = dialog::confirm(format!("„{}“ mit allen teilen?", l.name), "Alle Benutzer sehen dann die Liste mit allen Aufgaben und dürfen sie ändern.");
                if d.ok("Teilen").ask_ok().await {
                    call(c, "PATCH", &path, Some(&TodoListInput { private: Some(false), ..Default::default() })).await;
                }
            }
            "private" => {
                let d = dialog::confirm(
                    format!("„{}“ privat machen?", l.name),
                    "Nur du siehst dann die Liste und ihre Aufgaben, auch Verwalter nicht. Anderen zugewiesene Aufgaben haben danach keinen Zuständigen mehr.",
                );
                if d.ok("Privat machen").ask_ok().await {
                    call(c, "PATCH", &path, Some(&TodoListInput { private: Some(true), ..Default::default() })).await;
                }
            }
            "delete" => {
                let d = dialog::confirm(
                    format!("Liste „{}“ löschen?", l.name),
                    "Alle Aufgaben der Liste werden mitgelöscht, auch die erledigten. Verknüpfte Dokumente, Schläge und Tiere bleiben erhalten.",
                );
                if d.ok("Löschen").danger().ask_ok().await && call::<()>(c, "DELETE", &path, None).await {
                    c.open_todos("alle");
                }
            }
            _ => {}
        }
    });
}

fn create_column(c: Ctx, list: i64) {
    spawn_local(async move {
        let Some(name) = dialog::prompt("Neue Spalte", "").placeholder("Name, z. B. Wartet").ok("Anlegen").ask_text().await else { return };
        post(c, &format!("/api/todo-lists/{list}/columns"), &TodoColumnInput { name: Some(name), index: None }).await;
    });
}

/// Menü einer Spalte; `index` ist ihre Stelle, `count` die Zahl der Spalten
fn column_menu(c: Ctx, id: i64, name: String, index: usize, count: usize) {
    spawn_local(async move {
        let mut choices = vec![choice("rename", "Umbenennen", "pencil")];
        if index > 0 {
            choices.push(choice("left", "Nach links", "exchange"));
        }
        if index + 1 < count {
            choices.push(choice("right", "Nach rechts", "exchange"));
        }
        if count > 1 {
            let mut d = choice("delete", "Löschen", "trash");
            d.danger = true;
            choices.push(d);
        }
        let Some(a) = dialog::menu(format!("Spalte „{name}“"), choices).ask().await else { return };
        let path = format!("/api/todo-columns/{id}");
        let input = match a.value.as_str() {
            "rename" => {
                let Some(n) = dialog::prompt("Spalte umbenennen", "").value(name).ok("Umbenennen").ask_text().await else { return };
                TodoColumnInput { name: Some(n), index: None }
            }
            "left" => TodoColumnInput { name: None, index: Some(index - 1) },
            "right" => TodoColumnInput { name: None, index: Some(index + 1) },
            "delete" => {
                let d = dialog::confirm(format!("Spalte „{name}“ löschen?"), "Ihre Aufgaben bleiben erhalten und rücken in die erste Spalte.");
                if d.ok("Löschen").danger().ask_ok().await {
                    call::<()>(c, "DELETE", &path, None).await;
                }
                return;
            }
            _ => return,
        };
        call(c, "PATCH", &path, Some(&input)).await;
    });
}

// ---------------------------------------------------------------------------
// Ansichten
// ---------------------------------------------------------------------------

/// `liste/3` bzw. `board/3` -> 3
pub fn list_of_tab(tab: &str) -> Option<i64> {
    tab.split_once('/').and_then(|(_, id)| id.parse().ok())
}

/// Offene Aufgaben einer Ansicht in Gruppen (Überschrift, Aufgaben) und die erledigten
fn grouped(t: &Todos, tab: &str, me: i64, today: &str, tomorrow: &str) -> (Vec<(String, Vec<Todo>)>, Vec<Todo>) {
    let list = list_of_tab(tab);
    let shown = |x: &&Todo| match tab {
        "mein-tag" => x.in_my_day(today, me),
        "mir" => x.assignee_id == Some(shared::assignee_of(me)),
        "wichtig" => x.starred,
        "geplant" => x.planned().is_some(),
        "alle" => true,
        _ => Some(x.list_id) == list,
    };
    let (done, mut open): (Vec<Todo>, Vec<Todo>) = t.todos.iter().filter(shown).cloned().partition(Todo::is_done);
    let groups = match tab {
        "geplant" => {
            open.sort_by(|a, b| a.planned().cmp(&b.planned()));
            let of = |x: &Todo| match x.planned().and_then(|d| d.get(..10)).unwrap_or_default() {
                d if d < today => 0,
                d if d == today => 1,
                d if d == tomorrow => 2,
                _ => 3,
            };
            ["Überfällig", "Heute", "Morgen", "Später"]
                .iter()
                .enumerate()
                .map(|(n, name)| (name.to_string(), open.iter().filter(|x| of(x) == n).cloned().collect()))
                .collect()
        }
        "alle" => list_groups(&t.lists).iter().flat_map(|g| &g.1).map(|l| (l.name.clone(), open.iter().filter(|x| x.list_id == l.id).cloned().collect())).collect(),
        _ => vec![(String::new(), open)],
    };
    (groups.into_iter().filter(|(_, v): &(String, Vec<Todo>)| !v.is_empty()).collect(), done)
}

/// Offene und erledigte Aufgaben, in denen alle Wörter vorkommen: in Titel, Notiz, Teilschritten,
/// Liste, Zuständigem oder Verknüpftem. Ohne Suchtext leer.
fn found(t: &Todos, farm: &[FarmObject], query: &str) -> Vec<Todo> {
    let query = shared::fold(query);
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let hit = |x: &&Todo| {
        let mut text = vec![x.title.clone(), x.note.clone()];
        text.extend(x.steps.iter().map(|s| s.title.clone()));
        text.extend(x.documents.iter().map(|d| d.title.clone()));
        text.extend(t.lists.iter().filter(|l| l.id == x.list_id).map(|l| l.name.clone()));
        text.extend(t.users.iter().filter(|u| Some(u.id) == x.assignee_id).map(|u| u.name.clone()));
        text.extend(farm.iter().filter(|o| x.farm_ids.contains(&o.id)).map(|o| o.label()));
        let text = shared::fold(&text.join("\n"));
        words.iter().all(|w| text.contains(w))
    };
    t.todos.iter().filter(hit).cloned().collect()
}

/// Treffer für `query` unter dem, was der Benutzer sieht
fn hits(c: Ctx, query: &str) -> Vec<Todo> {
    let farm = if c.features.with(|f| f.farm) { c.farm.get() } else { Vec::new() };
    c.todos.with(|t| found(t, &farm, query))
}

/// Zeilen für `<For>` mit dem heutigen Tag, von dem ihre Anzeige abhängt
fn dated(c: Ctx, v: Vec<Todo>) -> Vec<(String, Todo)> {
    let today = c.today.get();
    v.into_iter().map(|t| (today.clone(), t)).collect()
}

/// Schlüssel für `<For>`: Zeilen nur neu aufbauen, wenn sich etwas an der Aufgabe oder der Tag ändert
fn row_key((today, t): &(String, Todo)) -> String {
    format!("{today} {t:?}")
}

/// Listen nach Gruppen, jede an der Stelle ihrer ersten Liste; ohne Gruppe einzeln unter ""
fn list_groups(lists: &[TodoList]) -> Vec<(String, Vec<TodoList>)> {
    let mut out: Vec<(String, Vec<TodoList>)> = Vec::new();
    for l in lists {
        match out.iter_mut().find(|g| !l.group.is_empty() && g.0 == l.group) {
            Some(g) => g.1.push(l.clone()),
            None => out.push((l.group.clone(), vec![l.clone()])),
        }
    }
    out
}

fn toggle(v: &mut Vec<String>, name: &str) {
    if v.iter().any(|n| n == name) {
        v.retain(|n| n != name);
    } else {
        v.push(name.into());
    }
}

/// Offene Aufgaben dieser Listen, ohne welche nichts
fn open_count(c: Ctx, lists: &[i64]) -> Option<usize> {
    let n = c.todos.with(|t| t.todos.iter().filter(|x| lists.contains(&x.list_id) && !x.is_done()).count());
    (n > 0).then_some(n)
}

fn nav_list(c: Ctx, l: TodoList) -> impl IntoView {
    let id = l.id;
    view! {
        <div class="nav-item small sub" on:click=move |_| open_list(c, id)
            class:active=move || c.dashboard.get() && c.todo_tab.with(|t| list_of_tab(t) == Some(id))>
            <span class="label ellipsis"><ListDot color=l.color.clone() />{l.name.clone()}{l.private.then(private_mark)}</span>
            <span class="count">{move || open_count(c, &[id])}</span>
        </div>
    }
}

/// Gruppe für eine Liste wählen: vorhandene, neue oder keine
async fn pick_group(c: Ctx, l: &TodoList) -> Option<String> {
    let names: Vec<String> = c.todos.with_untracked(|t| list_groups(&t.lists)).into_iter().map(|g| g.0).filter(|n| !n.is_empty() && *n != l.group).collect();
    if !names.is_empty() || !l.group.is_empty() {
        // Schlüssel mit Nummer: Eine Gruppe darf auch „neu“ heißen
        let mut choices: Vec<_> = names.iter().enumerate().map(|(n, name)| choice(&n.to_string(), name.clone(), "folder")).collect();
        choices.push(choice("new", "Neue Gruppe …", "plus"));
        if !l.group.is_empty() {
            choices.push(choice("none", format!("Aus „{}“ herausnehmen", l.group), "x"));
        }
        match dialog::menu(format!("Gruppe für „{}“", l.name), choices).ask().await?.value.as_str() {
            "new" => {}
            "none" => return Some(String::new()),
            n => return names.get(n.parse::<usize>().ok()?).cloned(),
        }
    }
    dialog::prompt("Neue Gruppe", "").placeholder("Name, z. B. Hof").ok("Anlegen").ask_text().await
}

/// Eine Gruppe besteht nur aus dem Namen an ihren Listen: umbenennen und auflösen ändert diese
fn group_menu(c: Ctx, group: String) {
    spawn_local(async move {
        let choices = vec![choice("rename", "Umbenennen", "pencil"), choice("dissolve", "Gruppe auflösen", "x")];
        let Some(a) = dialog::menu(group.clone(), choices).text("Beim Auflösen bleiben die Listen erhalten.").ask().await else { return };
        let name = if a.value == "rename" {
            let Some(n) = dialog::prompt("Gruppe umbenennen", "").value(group.clone()).ok("Umbenennen").ask_text().await else { return };
            n
        } else {
            String::new()
        };
        let ids: Vec<i64> = c.todos.with_untracked(|t| t.lists.iter().filter(|l| l.group == group).map(|l| l.id).collect());
        for id in ids {
            if !call(c, "PATCH", &format!("/api/todo-lists/{id}"), Some(&TodoListInput { group: Some(name.clone()), ..Default::default() })).await {
                return;
            }
        }
    });
}

#[component]
pub fn TodoNav() -> impl IntoView {
    let c = ctx();
    let active = move |tab: &str| c.dashboard.get() && c.todo_tab.with(|t| t == tab);
    let open = move || c.dashboard.get() && c.todo_tab.with(|t| !t.is_empty());
    let due = move || c.todos.with(|t| { let d = c.today.get(); t.todos.iter().filter(|x| x.is_due(&d) && x.concerns(me(c))).count() });
    let closed = RwSignal::new(crate::api::load(CLOSED_KEY).and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()).unwrap_or_default());
    Effect::new(move |_| closed.with(|v| crate::api::save(CLOSED_KEY, serde_json::to_string(v).ok().as_deref())));
    view! {
        <div class="nav-item" on:click=move |_| c.open_todos("mein-tag") title="Aufgaben, Listen und Board">
            <span class="label"><Icon name="todo" />"Aufgaben"</span>
            <Show when=move || { due() > 0 }>
                <span class="count todo-due" title="Heute fällig oder überfällig">{due}</span>
            </Show>
        </div>
        <Show when=open>
            {[("mein-tag", "Mein Tag", "sun"), ("mir", "Mir zugewiesen", "users"), ("wichtig", "Wichtig", "star"), ("geplant", "Geplant", "calendar"), ("alle", "Alle", "layers")]
                .into_iter().map(|(tab, label, icon)| view! {
                    // Ohne Benutzer gibt es nichts zuzuweisen
                    <div class="nav-item small sub" class:active=move || active(tab)
                        style:display=move || (tab == "mir" && c.todos.with(|t| t.users.is_empty())).then_some("none") on:click=move |_| c.open_todos(tab)>
                        <span class="label"><Icon name=icon />{label}</span>
                        <span class="count">{move || c.todos.with(|t| {
                            let n = grouped(t, tab, me(c), &c.today.get(), "").0.iter().map(|g| g.1.len()).sum::<usize>();
                            (n > 0).then_some(n)
                        })}</span>
                    </div>
                }).collect_view()}
            {move || c.todos.with(|t| list_groups(&t.lists)).into_iter().map(|(name, lists)| {
                if name.is_empty() {
                    return lists.into_iter().map(|l| nav_list(c, l)).collect_view().into_any();
                }
                let ids: Vec<i64> = lists.iter().map(|l| l.id).collect();
                let (key, title, toggled) = (name.clone(), name.clone(), name.clone());
                let shut = Memo::new(move |_| closed.with(|v| v.contains(&key)));
                view! {
                    <div class="nav-item small sub todo-folder" role="button" aria-expanded=move || (!shut.get()).to_string()
                        on:click=move |_| closed.update(|v| toggle(v, &toggled))>
                        <span class="twisty">{move || view! { <Icon name=if shut.get() { "chevron-right" } else { "chevron-down" } class="sm" /> }}</span>
                        <span class="label ellipsis">{name}</span>
                        // Zugeklappt steht hier, was die Listen darin sonst zeigen
                        <span class="count">{move || shut.get().then(|| open_count(c, &ids)).flatten()}</span>
                        <button class="icon" title="Gruppe bearbeiten" aria-label="Gruppe bearbeiten"
                            on:click=move |ev| { ev.stop_propagation(); group_menu(c, title.clone()) }><Icon name="more" class="sm" /></button>
                    </div>
                    <Show when=move || !shut.get()>
                        <div class="todo-folder-lists">{lists.iter().cloned().map(|l| nav_list(c, l)).collect_view()}</div>
                    </Show>
                }.into_any()
            }).collect_view()}
            <div class="nav-item small sub muted" on:click=move |_| create_list(c)>
                <span class="label"><Icon name="plus" />"Neue Liste"</span>
            </div>
        </Show>
    }
}

#[component]
fn ListDot(color: Option<String>) -> impl IntoView {
    view! { <span class="todo-list-dot"><span class="dot" style=format!("background: {}", color.unwrap_or_else(|| "var(--muted)".into()))></span></span> }
}

fn private_mark() -> impl IntoView {
    view! { <span class="todo-private" role="img" title="Privat: nur du siehst diese Liste" aria-label="Privat"><Icon name="lock" class="sm" /></span> }
}

#[component]
pub fn TodoView() -> impl IntoView {
    let c = ctx();
    spawn_local(async move { c.load_todos().await });
    let tab = Memo::new(move |_| c.todo_tab.get());
    let list = Memo::new(move |_| {
        let id = list_of_tab(&tab.get())?;
        c.todos.with(|t| t.lists.iter().find(|l| l.id == id).cloned())
    });
    let searching = Memo::new(move |_| c.todo_query.with(|q| !q.trim().is_empty()));
    on_cleanup(move || c.todo_query.set(String::new()));
    let title = move || match tab.get().as_str() {
        _ if searching.get() => "Suche".to_string(),
        "mein-tag" => "Mein Tag".into(),
        "mir" => "Mir zugewiesen".into(),
        "wichtig" => "Wichtig".into(),
        "geplant" => "Geplant".into(),
        "alle" => "Alle Aufgaben".into(),
        _ => list.get().map(|l| l.name).unwrap_or_else(|| "Aufgaben".into()),
    };
    let is_board = move || tab.with(|t| t.starts_with("board/"));
    let show = move |view: &'static str| {
        crate::api::save(VIEW_KEY, (view == "board").then_some(view));
        if let Some(id) = list_of_tab(&tab.get_untracked()) {
            c.todo_tab.set(format!("{view}/{id}"));
        }
    };
    let area = NodeRef::<leptos::html::Div>::new();
    view! {
        <div class="dashboard todo-view" node_ref=area>
            <crate::components::pull::PullRefresh list=area load=move || async move { c.load_todos().await } />
            <div class="dashboard-head">
                <button class="icon mobile-only" title="Listen" aria-label="Listen" on:click=move |_| c.sidebar_open.set(true)>
                    <Icon name="menu" />
                </button>
                <h2 class="ellipsis">{title}{move || (!searching.get() && list.get().is_some_and(|l| l.private)).then(private_mark)}</h2>
                {move || list.get().filter(|_| !searching.get()).map(|l| view! {
                    <div class="todo-head-actions">
                        <div class="segmented">
                            <button type="button" class:active=move || !is_board() on:click=move |_| show("liste")>
                                <Icon name="list" /><span class="btn-text">"Liste"</span></button>
                            <button type="button" class:active=is_board on:click=move |_| show("board")>
                                <Icon name="board" /><span class="btn-text">"Board"</span></button>
                        </div>
                        <button class="icon" title="Liste bearbeiten" aria-label="Liste bearbeiten"
                            on:click=move |_| list_menu(c, l.clone())><Icon name="more" /></button>
                    </div>
                })}
                <button class="icon todo-photo-open" title="Aufgaben aus Foto" aria-label="Aufgaben aus Foto"
                    on:click=move |_| c.todo_photo.set(true)><Icon name="camera" /></button>
            </div>
            <TodoSearch />
            {move || {
                let t = tab.get();
                if searching.get() {
                    return view! { <TodoResults /> }.into_any();
                }
                match list_of_tab(&t) {
                    Some(id) if t.starts_with("board/") => view! { <Board list=id /> }.into_any(),
                    _ => view! { <TodoRows tab=t /> }.into_any(),
                }
            }}
        </div>
    }
}

/// Suchfeld über alle Listen
#[component]
fn TodoSearch() -> impl IntoView {
    let c = ctx();
    let input = NodeRef::<leptos::html::Input>::new();
    view! {
        <div class="search todo-search">
            <Icon name="search" class="search-icon" />
            <input id="todo-search" node_ref=input type="search" autocomplete="off" spellcheck="false"
                placeholder="Alle Aufgaben durchsuchen …" aria-label="Aufgaben durchsuchen"
                prop:value=move || c.todo_query.get()
                on:input=move |ev| c.todo_query.set(event_target_value(&ev)) />
            <Show when=move || !c.todo_query.with(String::is_empty)>
                <button type="button" class="icon search-clear" title="Suche löschen" aria-label="Suche löschen"
                    on:click=move |_| {
                        c.todo_query.set(String::new());
                        if let Some(i) = input.get_untracked() { let _ = i.focus(); }
                    }><Icon name="x" /></button>
            </Show>
        </div>
    }
}

#[component]
fn TodoResults() -> impl IntoView {
    let c = ctx();
    let data = Memo::new(move |_| {
        let t = c.todos.with(|t| Todos { lists: t.lists.clone(), ..Default::default() });
        let todos = hits(c, &c.todo_query.get());
        grouped(&Todos { todos, ..t }, "alle", me(c), "", "")
    });
    // Mehr Erledigte lädt die Oberfläche nicht
    let capped = move || c.todos.with(|t| t.todos.iter().filter(|x| x.is_done()).count() >= 500);
    view! {
        <div class="todo-list">
            <Show when=move || data.with(|d| d.0.is_empty() && d.1.is_empty())>
                <p class="muted small">"Nichts gefunden."</p>
            </Show>
            <Groups data=data open_done=true />
            <Show when=capped>
                <p class="muted small">"Durchsucht werden alle offenen und die letzten 500 erledigten Aufgaben."</p>
            </Show>
        </div>
    }
}

/// Hinweis in der Dokumentsuche, dass auch Aufgaben passen
#[component]
pub fn TodoHits() -> impl IntoView {
    let c = ctx();
    let count = Memo::new(move |_| hits(c, &c.query.get()).iter().filter(|t| !t.is_done()).count());
    view! {
        <Show when=move || { count.get() > 0 }>
            <button type="button" class="link todo-hits" on:click=move |_| {
                let q = c.query.get_untracked();
                c.open_todos("alle");
                c.todo_query.set(q);
            }>
                <Icon name="check" class="sm" />
                {move || match count.get() { 1 => "Eine offene Aufgabe passt zur Suche".to_string(), n => format!("{n} offene Aufgaben passen zur Suche") }}
            </button>
        </Show>
    }
}

/// Eingabefeld: Enter legt an und bleibt für die nächste Aufgabe stehen
#[component]
fn QuickAdd(placeholder: &'static str, #[prop(into)] input: Callback<String, TodoInput>) -> impl IntoView {
    let c = ctx();
    let text = RwSignal::new(String::new());
    let add = move || {
        let title = text.get_untracked().trim().to_string();
        if title.is_empty() {
            return;
        }
        text.set(String::new());
        let body = input.run(title.clone());
        spawn_local(async move {
            if post(c, "/api/todos", &body).await.is_none() {
                // Nicht verlieren, was getippt wurde
                let _ = text.try_update(|t| if t.is_empty() { *t = title });
            }
        });
    };
    view! {
        <div class="todo-add">
            <button type="button" class="icon" title="Aufgabe anlegen" aria-label="Aufgabe anlegen" on:click=move |_| add()><Icon name="plus" class="sm" /></button>
            <input type="text" placeholder=placeholder enterkeyhint="done" prop:value=move || text.get()
                on:input=move |ev| text.set(event_target_value(&ev))
                on:keydown=move |ev| if ev.key() == "Enter" {
                    // Liegt auch in Formularen (Schlag, Tier)
                    ev.prevent_default();
                    add();
                } />
        </div>
    }
}

#[component]
fn TodoRows(tab: String) -> impl IntoView {
    let c = ctx();
    let list = list_of_tab(&tab);
    let show_list = !matches!(list, Some(_)) && tab != "alle";
    let empty = match tab.as_str() {
        "mein-tag" => "Für heute steht nichts an. Mit der Sonne an einer Aufgabe kommt sie in „Mein Tag“; Fälliges erscheint von selbst.",
        "mir" => "Dir ist nichts zugewiesen.",
        "wichtig" => "Keine wichtigen Aufgaben. Der Stern an einer Aufgabe markiert sie.",
        "geplant" => "Keine Aufgaben mit Fälligkeit oder Erinnerung.",
        _ => "Keine offenen Aufgaben.",
    };
    let t1 = tab.clone();
    let add = move |title: String| TodoInput {
        title,
        list_id: list,
        starred: t1 == "wichtig",
        assignee_id: (t1 == "mir").then(|| shared::assignee_of(me(c))),
        my_day: (t1 == "mein-tag").then(today),
        due: (t1 == "geplant").then(today),
        ..Default::default()
    };
    let placeholder = if tab == "geplant" { "Aufgabe für heute hinzufügen" } else { "Aufgabe hinzufügen" };
    let data = Memo::new(move |_| c.todos.with(|t| grouped(t, &tab, me(c), &c.today.get(), &day(1))));
    view! {
        <div class="todo-list">
            <QuickAdd placeholder=placeholder input=add />
            <Show when=move || data.with(|d| d.0.is_empty())>
                <p class="muted small">{empty}</p>
            </Show>
            <Groups data=data show_list=show_list />
        </div>
    }
}

/// Aufgaben in Gruppen, darunter die erledigten
#[component]
fn Groups(
    data: Memo<(Vec<(String, Vec<Todo>)>, Vec<Todo>)>,
    #[prop(optional)] show_list: bool,
    #[prop(optional)] open_done: bool,
) -> impl IntoView {
    let c = ctx();
    let names = Memo::new(move |_| data.with(|d| d.0.iter().map(|g| g.0.clone()).collect::<Vec<_>>()));
    view! {
            <For each=move || names.get() key=|n| n.clone() let:name>
                {(!name.is_empty()).then(|| view! { <div class="todo-group">{name.clone()}</div> })}
                <For each={let name = name.clone(); move || dated(c, data.with(|d| d.0.iter().find(|g| g.0 == name).map(|g| g.1.clone()).unwrap_or_default()))}
                    key=row_key let:t>
                    <TodoRow t=t.1 show_list=show_list />
                </For>
            </For>
            <Show when=move || data.with(|d| !d.1.is_empty())>
                <details class="todo-done" open=open_done>
                    <summary>{move || format!("Erledigt ({})", data.with(|d| d.1.len()))}</summary>
                    <For each=move || dated(c, data.with(|d| d.1.clone())) key=row_key let:t>
                        <TodoRow t=t.1 show_list=show_list />
                    </For>
                </details>
            </Show>
    }
}

#[component]
fn DoneBox(id: i64, done: bool) -> impl IntoView {
    let c = ctx();
    let label = if done { "Wieder öffnen" } else { "Erledigt" };
    view! {
        <input type="checkbox" class="todo-check" title=label aria-label=label prop:checked=done
            on:click=|ev| ev.stop_propagation()
            on:change=move |ev| change(c, id, TodoUpdate { done: Some(event_target_checked(&ev)), ..Default::default() }) />
    }
}

/// Fälligkeit, Teilschritte und Verknüpfungen einer Aufgabe in einer Zeile
#[component]
fn Meta(t: Todo, #[prop(optional)] list: Option<String>) -> impl IntoView {
    let c = ctx();
    let steps = (!t.steps.is_empty()).then(|| format!("{}/{}", t.steps.iter().filter(|s| s.done).count(), t.steps.len()));
    let has_note = !t.note.trim().is_empty();
    let due = t.due.clone().map(|d| (d.clone(), t.is_due(&today()) && d < today()));
    let farm_ids = t.farm_ids.clone();
    let assignee = t.assignee_id;
    view! {
        <div class="todo-meta">
            {list.map(|l| view! { <span class="muted">{l}</span> })}
            {due.map(|(d, late)| view! {
                <span class="todo-date" class:late=late title="Fällig"><Icon name="calendar" class="sm" />{due_label(&d, &today(), &day(1))}</span>
            })}
            {t.remind.clone().filter(|r| !t.is_done() && *r > minute(0.0)).map(|r| { let (d, time) = r.split_once('T').unwrap_or((&r, "")); view! {
                <span class="muted" title="Erinnerung"><Icon name="bell" class="sm" />{format!("{}, {time}", due_label(d, &today(), &day(1)))}</span>
            } })}
            {t.repeat.as_deref().map(|r| { let l = repeat_label(r); view! {
                <span class="muted" role="img" title=l.clone() aria-label=l><Icon name="rotate" class="sm" /></span>
            } })}
            {move || c.todos.with(|v| assignee.and_then(|a| v.users.iter().find(|u| u.id == a).map(|u| u.name.clone()))).map(|n| view! {
                <span class="muted" title="Zuständig"><Icon name="users" class="sm" />{n}</span>
            })}
            {steps.map(|s| view! { <span class="muted" title="Teilschritte"><Icon name="check" class="sm" />{s}</span> })}
            {has_note.then(|| view! { <span class="muted" title="Mit Notiz"><Icon name="text" class="sm" /></span> })}
            {t.documents.iter().map(|d| {
                let id = d.id;
                view! {
                    <span class="chip" title="Dokument anzeigen" on:click=move |ev| { ev.stop_propagation(); c.selected.set(Some(id)); }>
                        <Icon name="text" class="sm" /><span class="ellipsis">{d.title.clone()}</span>
                    </span>
                }
            }).collect_view()}
            {move || farm_objects(c, &farm_ids).into_iter().map(|o| view! {
                <span class="chip farm"><Icon name=farm::icon(&o.kind) class="sm" /><span class="ellipsis">{farm_label(&o)}</span></span>
            }).collect_view()}
        </div>
    }
}

/// Verknüpfte Schläge und Tiere (nur bei eingeschaltetem Betrieb)
fn farm_objects(c: Ctx, ids: &[i64]) -> Vec<FarmObject> {
    if !c.features.with(|f| f.farm) {
        return Vec::new();
    }
    c.farm.with(|v| ids.iter().filter_map(|id| v.iter().find(|o| o.id == *id).cloned()).collect())
}

/// Name mit Hinweis, wenn der Schlag abgegeben bzw. das Tier abgegangen ist
fn farm_label(o: &FarmObject) -> String {
    match (o.archived, o.is_field()) {
        (false, _) => o.label(),
        (true, true) => format!("{} (abgegeben)", o.label()),
        (true, false) => format!("{} (abgegangen)", o.label()),
    }
}

/// Wiederholungen zur Auswahl
const REPEATS: [(&str, &str); 9] = [
    ("1d", "Täglich"),
    ("1t", "Werktags (Mo–Fr)"),
    ("1w", "Wöchentlich"),
    ("2w", "Alle 2 Wochen"),
    ("4w", "Alle 4 Wochen"),
    ("1m", "Monatlich"),
    ("3m", "Vierteljährlich"),
    ("6m", "Halbjährlich"),
    ("1y", "Jährlich"),
];

pub fn repeat_label(r: &str) -> String {
    if let Some((_, label)) = REPEATS.iter().find(|(v, _)| *v == r) {
        return label.to_string();
    }
    // Über die API gesetzt
    match shared::parse_repeat(r) {
        Some((n, unit)) => format!("Alle {n} {}", match unit { 'w' => "Wochen", 'm' => "Monate", 'y' => "Jahre", _ => "Tage" }),
        None => r.to_string(),
    }
}

/// Steht im Feld etwas Unvollständiges?
fn bad_input(ev: &web_sys::Event) -> bool {
    let get = |v: &wasm_bindgen::JsValue, key: &str| js_sys::Reflect::get(v, &key.into()).unwrap_or_default();
    ev.target().is_some_and(|t| get(&get(&t, "validity"), "badInput").is_truthy())
}

fn due_label(d: &str, today: &str, tomorrow: &str) -> String {
    match d {
        _ if d == today => "Heute".into(),
        _ if d == tomorrow => "Morgen".into(),
        _ => format_date(d),
    }
}

#[component]
fn TodoRow(t: Todo, #[prop(optional)] show_list: bool) -> impl IntoView {
    let c = ctx();
    let id = t.id;
    let (done, starred) = (t.is_done(), t.starred);
    let in_day = t.my_day.as_deref() == Some(today().as_str());
    let list = show_list.then(|| c.todos.with_untracked(|v| v.lists.iter().find(|l| l.id == t.list_id).map(|l| l.name.clone()))).flatten();
    view! {
        <div class="todo-row" class:done=done on:click=move |_| c.todo.set(Some(id))>
            <DoneBox id=id done=done />
            <div class="grow">
                <div class="todo-title">{t.title.clone()}</div>
                {match list {
                    Some(l) => view! { <Meta t=t list=l /> }.into_any(),
                    None => view! { <Meta t=t /> }.into_any(),
                }}
            </div>
            <DayButton id=id on=in_day />
            <StarButton id=id on=starred />
        </div>
    }
}

#[component]
fn StarButton(id: i64, on: bool) -> impl IntoView {
    let c = ctx();
    let label = if on { "Nicht mehr wichtig" } else { "Wichtig" };
    view! {
        <button type="button" class="icon todo-star" class:on=on title=label aria-label=label on:click=move |ev| {
            ev.stop_propagation();
            change(c, id, TodoUpdate { starred: Some(!on), ..Default::default() });
        }><Icon name="star" /></button>
    }
}

#[component]
fn DayButton(id: i64, on: bool) -> impl IntoView {
    let c = ctx();
    let label = if on { "Aus „Mein Tag“ nehmen" } else { "Zu „Mein Tag“" };
    view! {
        <button type="button" class="icon todo-star" class:on=on title=label aria-label=label on:click=move |ev| {
            ev.stop_propagation();
            change(c, id, TodoUpdate { my_day: Some(if on { String::new() } else { today() }), ..Default::default() });
        }><Icon name="sun" /></button>
    }
}

// ---------------------------------------------------------------------------
// Board
// ---------------------------------------------------------------------------

/// Spalte „Erledigt“ (echte Spalten haben Nummern ab 1)
const DONE: i64 = 0;

/// Ziehen im Board: gezogene Karte und Ziel (Spalte, vor welcher Karte)
#[derive(Clone, Copy)]
struct Drag {
    card: RwSignal<Option<i64>>,
    target: RwSignal<Option<(i64, Option<i64>)>>,
}

impl Drag {
    fn over(&self, column: i64, before: Option<i64>) {
        if self.target.get_untracked() != Some((column, before)) {
            self.target.set(Some((column, before)));
        }
    }
    fn end(&self) {
        self.card.set(None);
        self.target.set(None);
    }
    fn drop(&self, c: Ctx) {
        if let (Some(id), Some((column, before))) = (self.card.get_untracked(), self.target.get_untracked()) {
            if column == DONE {
                change(c, id, TodoUpdate { done: Some(true), ..Default::default() });
            } else {
                move_to(c, id, TodoMove { column_id: column, before });
            }
        }
        self.end();
    }
}

#[component]
fn Board(list: i64) -> impl IntoView {
    let c = ctx();
    let drag = Drag { card: RwSignal::new(None), target: RwSignal::new(None) };
    let columns = Memo::new(move |_| {
        c.todos.with(|t| t.lists.iter().find(|l| l.id == list).map(|l| l.columns.clone()).unwrap_or_default())
    });
    view! {
        <div class="board">
            {move || {
                let cols = columns.get();
                let count = cols.len();
                cols.into_iter().enumerate().map(|(n, col)| {
                    let (id, name) = (col.id, col.name.clone());
                    view! {
                        <BoardColumn list=list column=id name=col.name drag=drag
                            on_menu=Callback::new(move |_| column_menu(c, id, name.clone(), n, count)) />
                    }
                }).collect_view()
            }}
            <BoardColumn list=list column=DONE name="Erledigt".to_string() drag=drag />
            <button type="button" class="board-new" on:click=move |_| create_column(c, list)><Icon name="plus" class="sm" />"Spalte"</button>
        </div>
    }
}

#[component]
fn BoardColumn(list: i64, column: i64, name: String, drag: Drag, #[prop(optional)] on_menu: Option<Callback<()>>) -> impl IntoView {
    let c = ctx();
    let cards = Memo::new(move |_| {
        c.todos.with(|t| {
            let mine = |x: &&Todo| x.list_id == list && if column == DONE { x.is_done() } else { !x.is_done() && x.column_id == column };
            t.todos.iter().filter(mine).cloned().collect::<Vec<_>>()
        })
    });
    let count = move || cards.with(Vec::len);
    let targeted = move || drag.target.get().is_some_and(|t| t.0 == column);
    // Karte nach `id` (für „unterhalb ablegen“)
    let after = move |id: i64| {
        cards.with_untracked(|v| v.iter().position(|x| x.id == id).and_then(|i| v.get(i + 1)).map(|x| x.id))
    };
    let label = name.clone();
    view! {
        <section class="board-col" class:drop=targeted aria-label=label
            on:dragover=move |ev| if drag.card.get_untracked().is_some() {
                ev.prevent_default();
                drag.over(column, None);
            }
            on:drop=move |ev| if drag.card.get_untracked().is_some() {
                ev.prevent_default();
                drag.drop(c);
            }>
            <header>
                <span class="ellipsis">{name}</span>
                <span class="count">{count}</span>
                {on_menu.map(|m| view! {
                    <button type="button" class="icon" title="Spalte bearbeiten" aria-label="Spalte bearbeiten" on:click=move |_| m.run(())><Icon name="more" class="sm" /></button>
                })}
            </header>
            {(column != DONE).then(|| view! {
                <QuickAdd placeholder="Aufgabe hinzufügen"
                    input=move |title| TodoInput { title, list_id: Some(list), column_id: Some(column), ..Default::default() } />
            })}
            <div class="board-cards">
                <For each=move || dated(c, cards.with(|v| v.iter().take(if column == DONE { BOARD_DONE } else { usize::MAX }).cloned().collect()))
                    key=row_key let:t>
                    {
                        let t = t.1;
                        let id = t.id;
                        let done = t.is_done();
                        let starred = t.starred;
                        view! {
                            <article class="board-card" class:done=done draggable="true"
                                class:dragged=move || drag.card.get() == Some(id)
                                class:before=move || column != DONE && drag.target.get() == Some((column, Some(id)))
                                on:click=move |_| c.todo.set(Some(id))
                                on:dragstart=move |ev| {
                                    if let Some(dt) = ev.data_transfer() {
                                        // Firefox zieht nur mit Daten
                                        let _ = dt.set_data("application/x-buero-todo", &id.to_string());
                                        dt.set_effect_allowed("move");
                                    }
                                    drag.card.set(Some(id));
                                }
                                on:dragend=move |_| drag.end()
                                on:dragover=move |ev| if column != DONE && drag.card.get_untracked().is_some() {
                                    ev.prevent_default();
                                    ev.stop_propagation();
                                    let lower = ev.current_target()
                                        .and_then(|e| e.dyn_into::<web_sys::Element>().ok())
                                        .map(|e| e.get_bounding_client_rect())
                                        .is_some_and(|r| f64::from(ev.client_y()) > r.top() + r.height() / 2.0);
                                    drag.over(column, if lower { after(id) } else { Some(id) });
                                }>
                                <div class="board-card-head">
                                    <DoneBox id=id done=done />
                                    <span class="todo-title grow">{t.title.clone()}</span>
                                    <StarButton id=id on=starred />
                                </div>
                                <Meta t=t />
                            </article>
                        }
                    }
                </For>
                <Show when=move || column == DONE && { count() > BOARD_DONE }>
                    <p class="muted small">{move || format!("{} weitere in der Listenansicht", count() - BOARD_DONE)}</p>
                </Show>
            </div>
        </section>
    }
}

// ---------------------------------------------------------------------------
// Bearbeiten
// ---------------------------------------------------------------------------

#[component]
pub fn TodoDialog(id: i64) -> impl IntoView {
    let c = ctx();
    let loaded = RwSignal::new(false);
    spawn_local(async move {
        c.load_todos().await;
        let _ = loaded.try_set(true);
    });
    let todo = Memo::new(move |_| c.todos.with(|t| t.todos.iter().find(|x| x.id == id).cloned()));
    let exists = Memo::new(move |_| todo.with(Option::is_some));
    let close = move || c.todo.set(None);
    view! {
        <div class="modal-bg" on:click=move |_| close()>
            <div class="card modal todo-dialog" role="dialog" aria-modal="true" aria-label="Aufgabe" on:click=|ev| ev.stop_propagation()>
                <Show when=move || exists.get() fallback=move || view! {
                    <div class="dialog-head">
                        <h3>{move || if loaded.get() { "Diese Aufgabe gibt es nicht mehr." } else { "Lade…" }}</h3>
                        <button type="button" class="icon" title="Schließen" on:click=move |_| close()><Icon name="x" /></button>
                    </div>
                }>
                    <TodoForm id=id todo=todo />
                </Show>
            </div>
        </div>
    }
}

#[component]
fn TodoForm(id: i64, todo: Memo<Option<Todo>>) -> impl IntoView {
    let c = ctx();
    let get = move || todo.get().unwrap_or_default();
    let set = move |u: TodoUpdate| change(c, id, u);

    // Titel und Notiz: getippt, aber noch nicht gespeichert. Gespeichert wird beim Verlassen des
    // Felds – und beim Schließen des Dialogs, auch über „Zurück“ (dann kommt kein `change`).
    let draft = Arc::new(Mutex::new(TodoUpdate::default()));
    let flush = {
        let draft = draft.clone();
        move || {
            let u = std::mem::take(&mut *draft.lock().unwrap());
            if u != TodoUpdate::default() {
                change(c, id, u);
            }
        }
    };
    on_cleanup(flush.clone());
    let (draft_title, draft_note, draft_remind) = (draft.clone(), draft.clone(), draft);
    let (flush_title, flush_note, flush_remind) = (flush.clone(), flush.clone(), flush);

    let title = Memo::new(move |_| get().title);
    let note = Memo::new(move |_| get().note);
    let due = Memo::new(move |_| get().due.unwrap_or_default());
    let remind = Memo::new(move |_| get().remind.unwrap_or_default());
    let again = Memo::new(move |_| get().remind_again);
    // Nur Tag oder nur Uhrzeit ausgefüllt
    let half = RwSignal::new(false);
    Effect::new(move |_| { remind.track(); half.set(false); });
    let set_remind = move |r: String| set(TodoUpdate { remind: Some(r), ..Default::default() });
    let repeat = Memo::new(move |_| get().repeat.unwrap_or_default());
    let done = Memo::new(move |_| get().is_done());
    let starred = Memo::new(move |_| get().starred);
    let in_day = Memo::new(move |_| c.today.with(|d| get().my_day.as_ref() == Some(d)));
    let place = Memo::new(move |_| { let t = get(); (t.list_id, t.column_id, t.is_done()) });
    let lists = Memo::new(move |_| c.todos.with(|t| t.lists.clone()));
    let users = Memo::new(move |_| c.todos.with(|t| t.users.clone()));
    let private = Memo::new(move |_| { let id = place.get().0; lists.with(|v| v.iter().any(|l| l.id == id && l.private)) });
    let assignee = Memo::new(move |_| get().assignee_id);

    let delete = move |_| {
        spawn_local(async move {
            if dialog::confirm(format!("Aufgabe „{}“ löschen?", title.get_untracked()), "").ok("Löschen").danger().ask_ok().await
                && call::<()>(c, "DELETE", &format!("/api/todos/{id}"), None).await
            {
                c.todo.set(None);
            }
        });
    };

    view! {
        <div class="dialog-head">
            {move || view! { <DoneBox id=id done=done.get() /> }}
            <input type="text" class="todo-title-input grow" aria-label="Titel" prop:value=move || title.get()
                on:input=move |ev| draft_title.lock().unwrap().title = Some(event_target_value(&ev))
                on:change=move |_| flush_title() />
            {move || view! { <StarButton id=id on=starred.get() /> }}
            <button type="button" class="icon" title="Schließen" aria-label="Schließen" on:click=move |_| c.todo.set(None)><Icon name="x" /></button>
        </div>
        <div class="todo-form-grid">
            <label>"Liste"
                <select on:change=move |ev| if let Ok(l) = event_target_value(&ev).parse() {
                    set(TodoUpdate { list_id: Some(l), ..Default::default() });
                }>
                    {move || { let cur = place.get().0; lists.get().into_iter().map(|l| view! {
                        <option value=l.id.to_string() prop:selected=l.id == cur>{if l.private { format!("{} (privat)", l.name) } else { l.name.clone() }}</option>
                    }).collect_view() }}
                </select>
            </label>
            <label>"Spalte"
                <select on:change=move |ev| match event_target_value(&ev).parse() {
                    Ok(DONE) => set(TodoUpdate { done: Some(true), ..Default::default() }),
                    Ok(column_id) => move_to(c, id, TodoMove { column_id, before: Some(id) }),
                    Err(_) => {}
                }>
                    {move || {
                        let (list, column, done) = place.get();
                        let cols = lists.get().into_iter().find(|l| l.id == list).map(|l| l.columns).unwrap_or_default();
                        view! {
                            {cols.into_iter().map(|k| view! {
                                <option value=k.id.to_string() prop:selected=!done && k.id == column>{k.name}</option>
                            }).collect_view()}
                            <option value=DONE.to_string() prop:selected=done>"Erledigt"</option>
                        }
                    }}
                </select>
            </label>
            <Show when=move || !users.with(Vec::is_empty) && !private.get()>
                <label>"Zuständig"
                    <select on:change=move |ev| if let Ok(a) = event_target_value(&ev).parse() {
                        set(TodoUpdate { assignee_id: Some(a), ..Default::default() });
                    }>
                        {move || { let cur = assignee.get(); view! {
                            <option value="0" prop:selected=cur.is_none()>"Niemand"</option>
                            {users.get().into_iter().filter(|u| u.active || Some(u.id) == cur).map(|u| view! {
                                <option value=u.id.to_string() prop:selected=Some(u.id) == cur>{u.name}</option>
                            }).collect_view()}
                        } }}
                    </select>
                </label>
            </Show>
            <label>"Fällig"
                <input type="date" prop:value=move || due.get()
                    on:change=move |ev| set(TodoUpdate { due: Some(event_target_value(&ev)), ..Default::default() }) />
            </label>
            <Show when=move || !done.get()>
                <label title="Beim Abhaken entsteht die nächste Aufgabe">"Wiederholen"
                    <select on:change=move |ev| set(TodoUpdate { repeat: Some(event_target_value(&ev)), ..Default::default() })>
                        {move || { let cur = repeat.get(); view! {
                            <option value="" prop:selected=cur.is_empty()>"Nie"</option>
                            {REPEATS.iter().map(|(v, l)| view! { <option value=*v prop:selected=cur == *v>{*l}</option> }).collect_view()}
                            {(!cur.is_empty() && REPEATS.iter().all(|(v, _)| *v != cur)).then(|| view! {
                                <option value=cur.clone() prop:selected=true>{repeat_label(&cur)}</option>
                            })}
                        } }}
                    </select>
                </label>
            </Show>
        </div>
        <div class="button-row todo-quick">
            <button type="button" class:active=move || due.get() == today()
                on:click=move |_| set(TodoUpdate { due: Some(today()), ..Default::default() })>"Heute fällig"</button>
            <button type="button" class:active=move || due.get() == day(1)
                on:click=move |_| set(TodoUpdate { due: Some(day(1)), ..Default::default() })>"Morgen"</button>
            <button type="button" class:active=move || due.get() == day(7)
                on:click=move |_| set(TodoUpdate { due: Some(day(7)), ..Default::default() })>"In einer Woche"</button>
            <button type="button" class:active=move || in_day.get() on:click=move |_| {
                let day = if in_day.get_untracked() { String::new() } else { today() };
                set(TodoUpdate { my_day: Some(day), ..Default::default() });
            }><Icon name="sun" class="sm" />"Mein Tag"</button>
        </div>

        <Show when=move || !done.get()>
            <div class="field-label">"Erinnerung"</div>
            <div class="button-row todo-quick todo-remind">
                // Erst beim Verlassen speichern: Beim Tippen ist schon mancher Zwischenstand ein gültiger Zeitpunkt
                <input type="datetime-local" aria-label="Erinnern am" max="9999-12-31T23:59" prop:value=move || remind.get()
                    on:input={ let draft = draft_remind.clone(); move |ev| {
                        // Unvollständiges liefert der Browser als leer; das ist kein „Keine“
                        draft.lock().unwrap().remind = (!bad_input(&ev)).then(|| event_target_value(&ev));
                    } }
                    on:blur={ let flush = flush_remind.clone(); move |ev| { half.set(bad_input(&ev)); flush(); } } />
                <button type="button" on:click=move |_| set_remind(minute(60.0))>"In 1 Stunde"</button>
                <button type="button" on:click=move |_| set_remind(format!("{}T08:00", day(1)))>"Morgen 8 Uhr"</button>
                <Show when=move || !remind.with(String::is_empty)>
                    <button type="button" on:click=move |_| set_remind(String::new())>"Keine"</button>
                </Show>
            </div>
            {move || remind.with(|r| if half.get() {
                Some("Noch nicht gespeichert: Bitte Datum und Uhrzeit ausfüllen.")
            } else if r.is_empty() {
                None
            } else if *r <= minute(0.0) {
                Some("Dieser Zeitpunkt ist vorbei.")
            } else if !crate::push::todos_on() {
                Some("Dieses Gerät meldet sich nicht: Benachrichtigungen für Aufgaben sind hier aus (Einstellungen → Benachrichtigungen).")
            } else {
                None
            }).map(|t| view! { <p class="muted small todo-remind-hint">{t}</p> })}
            {move || again.get().map(|r| view! {
                <p class="muted small todo-remind-again">{format!("In der Benachrichtigung verschoben: Büro erinnert dich noch einmal am {}.", crate::util::format_minute(&r))}</p>
            })}
        </Show>

        <div class="field-label">"Teilschritte"</div>
        <Steps id=id todo=todo />

        <label class="todo-note">"Notiz"
            <textarea rows="3" prop:value=move || note.get()
                on:input=move |ev| draft_note.lock().unwrap().note = Some(event_target_value(&ev))
                on:change=move |_| flush_note()></textarea>
        </label>

        <div class="field-label">"Dokumente"</div>
        <DocumentLinks id=id todo=todo />
        <Show when=move || c.features.with(|f| f.farm)>
            <div class="field-label">"Schläge und Tiere"</div>
            <FarmLinks id=id todo=todo />
        </Show>

        <Show when=move || !private.get()>
            <crate::components::history::HistorySection url=format!("/api/todos/{id}/history") />
        </Show>

        <div class="todo-foot">
            <span class="muted small">{move || {
                let t = get();
                match t.done_at {
                    Some(d) => format!("Erledigt {}", format_ts(d)),
                    None => format!("Angelegt {}", format_ts(t.created_at)),
                }
            }}</span>
            <button type="button" class="danger" on:click=delete><Icon name="trash" class="sm" />"Löschen"</button>
        </div>
    }
}

#[component]
fn Steps(id: i64, todo: Memo<Option<Todo>>) -> impl IntoView {
    let c = ctx();
    let steps = Memo::new(move |_| todo.with(|t| t.as_ref().map(|t| t.steps.clone()).unwrap_or_default()));
    let new = RwSignal::new(String::new());
    // Gleich übernehmen: Die nächste Änderung baut auf dieser auf, auch wenn die Antwort noch aussteht
    let edit = move |f: &dyn Fn(&mut Vec<TodoStep>)| {
        let mut v = steps.get_untracked();
        f(&mut v);
        c.todos.update(|t| if let Some(t) = t.todos.iter_mut().find(|t| t.id == id) { t.steps = v.clone() });
        change(c, id, TodoUpdate { steps: Some(v), ..Default::default() });
    };
    let add = move || {
        let title = new.get_untracked().trim().to_string();
        if !title.is_empty() {
            new.set(String::new());
            edit(&|v| v.push(TodoStep { title: title.clone(), done: false }));
        }
    };
    view! {
        <div class="todo-steps">
            <For each=move || steps.with(|v| v.iter().cloned().enumerate().collect::<Vec<(usize, TodoStep)>>()) key=|(n, s)| (*n, s.title.clone(), s.done) let:item>
                {
                    let (n, s) = item;
                    view! {
                        <div class="todo-step" class:done=s.done>
                            <input type="checkbox" class="todo-check" aria-label="Erledigt" prop:checked=s.done
                                on:change=move |ev| { let on = event_target_checked(&ev); edit(&|v| if let Some(s) = v.get_mut(n) { s.done = on }) } />
                            <input type="text" class="grow" aria-label="Teilschritt" prop:value=s.title.clone()
                                on:change=move |ev| {
                                    let title = event_target_value(&ev).trim().to_string();
                                    edit(&|v| if n < v.len() { if title.is_empty() { v.remove(n); } else { v[n].title = title.clone(); } });
                                } />
                            <button type="button" class="icon" title="Teilschritt entfernen" aria-label="Teilschritt entfernen"
                                // Sonst speichert das Verlassen des Felds zuerst, baut die Zeile neu und verschluckt den Klick
                                on:mousedown=|ev| ev.prevent_default()
                                on:click=move |_| edit(&|v| if n < v.len() { v.remove(n); })><Icon name="x" class="sm" /></button>
                        </div>
                    }
                }
            </For>
            <div class="todo-step">
                <Icon name="plus" class="sm" />
                <input type="text" class="grow" placeholder="Teilschritt hinzufügen" enterkeyhint="done" prop:value=move || new.get()
                    on:input=move |ev| new.set(event_target_value(&ev))
                    on:keydown=move |ev| if ev.key() == "Enter" { ev.prevent_default(); add(); }
                    on:change=move |_| add() />
            </div>
        </div>
    }
}

/// Verknüpfte Dokumente mit Suche nach weiteren
#[component]
fn DocumentLinks(id: i64, todo: Memo<Option<Todo>>) -> impl IntoView {
    let c = ctx();
    let docs = Memo::new(move |_| todo.with(|t| t.as_ref().map(|t| t.documents.clone()).unwrap_or_default()));
    let query = RwSignal::new(String::new());
    let found = RwSignal::new(Vec::<(i64, String)>::new());
    let search = move |q: String| {
        query.set(q.clone());
        if q.trim().is_empty() {
            found.set(Vec::new());
            return;
        }
        set_timeout(
            move || {
                // Nur die letzte Eingabe zählt
                if query.try_get_untracked().as_ref() != Some(&q) {
                    return;
                }
                spawn_local(async move {
                    let enc = String::from(js_sys::encode_uri_component(q.trim()));
                    let r = c.api.get::<ListResponse>(&format!("/api/documents?limit=6&q={enc}")).await;
                    if query.try_get_untracked().as_ref() != Some(&q) {
                        return;
                    }
                    match r {
                        Ok(r) => found.set(r.items.into_iter().map(|d| (d.id, d.title)).collect()),
                        Err(e) => c.notify(e, true),
                    }
                });
            },
            std::time::Duration::from_millis(200),
        );
    };
    view! {
        <div class="chips">
            {move || docs.get().into_iter().map(|d| {
                let doc = d.id;
                view! {
                    <span class="chip" title="Dokument anzeigen" on:click=move |_| { c.todo.set(None); c.selected.set(Some(doc)); }>
                        <Icon name="text" class="sm" /><span class="ellipsis">{d.title}</span>
                        <button type="button" class="icon todo-unlink" title="Verknüpfung entfernen" aria-label="Verknüpfung entfernen" on:click=move |ev| {
                            ev.stop_propagation();
                            change(c, id, TodoUpdate { remove_documents: vec![doc], ..Default::default() });
                        }><Icon name="x" class="sm" /></button>
                    </span>
                }
            }).collect_view()}
            <input type="search" class="tag-input todo-doc-search" placeholder="+ Dokument suchen" prop:value=move || query.get()
                on:input=move |ev| search(event_target_value(&ev)) />
        </div>
        <Show when=move || !found.with(Vec::is_empty)>
            <div class="todo-found">
                {move || {
                    let linked = docs.with(|v| v.iter().map(|d| d.id).collect::<Vec<_>>());
                    found.get().into_iter().filter(|f| !linked.contains(&f.0)).map(|(doc, title)| view! {
                        <button type="button" on:click=move |_| {
                            query.set(String::new());
                            found.set(Vec::new());
                            change(c, id, TodoUpdate { add_documents: vec![doc], ..Default::default() });
                        }><Icon name="text" class="sm" /><span class="ellipsis">{title}</span></button>
                    }).collect_view()
                }}
            </div>
        </Show>
    }
}

/// Verknüpfte Schläge und Tiere
#[component]
fn FarmLinks(id: i64, todo: Memo<Option<Todo>>) -> impl IntoView {
    let c = ctx();
    let ids = Memo::new(move |_| todo.with(|t| t.as_ref().map(|t| t.farm_ids.clone()).unwrap_or_default()));
    let input = RwSignal::new(String::new());
    let submit = move || {
        let text = input.get_untracked().trim().to_string();
        if text.is_empty() {
            return;
        }
        match farm::pick(&c.farm.get_untracked(), &text) {
            Pick::One(o) => {
                input.set(String::new());
                change(c, id, TodoUpdate { add_farm: vec![o], ..Default::default() });
            }
            Pick::Several(n) => c.notify(format!("{n} Schläge bzw. Tiere passen zu „{text}“ – bitte genauer eingeben oder aus der Liste wählen"), true),
            Pick::None => c.notify(format!("Kein Schlag oder Tier „{text}“ gefunden"), true),
        }
    };
    view! {
        <div class="chips">
            {move || farm_objects(c, &ids.get()).into_iter().map(|o| {
                let oid = o.id;
                view! {
                    <span class="chip farm removable" title="Verknüpfung entfernen"
                        on:click=move |_| change(c, id, TodoUpdate { remove_farm: vec![oid], ..Default::default() })>
                        <Icon name=farm::icon(&o.kind) class="sm" />{farm_label(&o)}<Icon name="x" class="sm" />
                    </span>
                }
            }).collect_view()}
            <input class="tag-input" list="todo-farm-suggestions" placeholder="+ Schlag / Tier" prop:value=move || input.get()
                on:input=move |ev| input.set(event_target_value(&ev))
                on:change=move |_| submit() />
            <datalist id="todo-farm-suggestions">
                {move || c.farm.get().into_iter().filter(|o| !o.archived).map(|o| view! {
                    <option value=o.label()>{if o.is_field() { "Schlag" } else { "Tier" }}</option>
                }).collect_view()}
            </datalist>
        </div>
    }
}

// ---------------------------------------------------------------------------
// An anderen Stellen
// ---------------------------------------------------------------------------

/// Aufgaben zu einem Dokument bzw. einem Schlag oder Tier
#[component]
pub fn TodoSection(#[prop(optional)] doc: Option<i64>, #[prop(optional)] farm: Option<i64>) -> impl IntoView {
    let c = ctx();
    let rows = Memo::new(move |_| {
        c.todos.with(|t| {
            let linked = |x: &&Todo| {
                doc.is_some_and(|d| x.documents.iter().any(|y| y.id == d)) || farm.is_some_and(|f| x.farm_ids.contains(&f))
            };
            t.todos.iter().filter(linked).cloned().collect::<Vec<_>>()
        })
    });
    view! {
        <div class="field-label">"Aufgaben"</div>
        <div class="todo-section">
            <For each=move || dated(c, rows.get()) key=row_key let:t>
                <TodoRow t=t.1 show_list=true />
            </For>
            <QuickAdd placeholder="Aufgabe hinzufügen" input=move |title| TodoInput {
                title,
                document_ids: doc.into_iter().collect(),
                farm_ids: farm.into_iter().collect(),
                ..Default::default()
            } />
        </div>
    }
}

/// Karte in der Übersicht: was heute ansteht (ohne Anstehendes unsichtbar)
#[component]
pub fn TodoCard() -> impl IntoView {
    let c = ctx();
    let rows = Memo::new(move |_| {
        let t = c.today.get();
        let mut v: Vec<Todo> = c.todos.with(|d| d.todos.iter().filter(|x| !x.is_done() && x.in_my_day(&t, me(c))).cloned().collect());
        // Überfälliges zuerst, Aufgaben ohne Datum zuletzt
        v.sort_by_key(|x| (x.due.is_none(), x.due.clone()));
        v
    });
    view! {
        <Show when=move || !rows.with(Vec::is_empty)>
            <div class="card dash-card">
                <h3>{move || format!("Heute zu tun ({})", rows.with(Vec::len))}</h3>
                <For each=move || dated(c, rows.with(|v| v.iter().take(CARD_LIMIT).cloned().collect())) key=row_key let:t>
                    <TodoRow t=t.1 show_list=true />
                </For>
                <button class="link" on:click=move |_| c.open_todos("mein-tag")>"Alle in „Mein Tag“"</button>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search() {
        let t = Todos {
            lists: vec![TodoList { id: 1, name: "Hof".into(), ..Default::default() }],
            todos: vec![
                Todo { id: 1, list_id: 1, title: "Dünger bestellen".into(), farm_ids: vec![7], ..Default::default() },
                Todo { id: 2, title: "Büro".into(), note: "Rechnung über Straßenbau".into(), done_at: Some(1), ..Default::default() },
                Todo { id: 3, title: "Zaun".into(), steps: vec![TodoStep { title: "Pfähle".into(), done: false }], ..Default::default() },
            ],
            ..Default::default()
        };
        let farm = [FarmObject { id: 7, name: "Hinterm Haus".into(), ..Default::default() }];
        let ids = |q: &str| found(&t, &farm, q).iter().map(|x| x.id).collect::<Vec<_>>();
        for q in ["dünger", "DUENGER", "dunger best", "hof hinterm"] {
            assert_eq!(ids(q), [1], "{q}");
        }
        assert_eq!(ids("strassen"), [2]);
        assert_eq!(ids("pfaehle"), [3]);
        assert!(ids("dünger zaun").is_empty() && ids("  ").is_empty());
    }

    #[test]
    fn groups_of_lists() {
        let l = |id, group: &str| TodoList { id, group: group.into(), ..Default::default() };
        let got: Vec<(String, Vec<i64>)> =
            list_groups(&[l(1, ""), l(2, "Hof"), l(3, ""), l(4, "Büro"), l(5, "Hof")]).into_iter().map(|(n, v)| (n, v.iter().map(|l| l.id).collect())).collect();
        let g = |n: &str, ids: &[i64]| (n.to_string(), ids.to_vec());
        assert_eq!(got, [g("", &[1]), g("Hof", &[2, 5]), g("", &[3]), g("Büro", &[4])]);
    }

    #[test]
    fn views() {
        let todo = |id, list_id, due: Option<&str>| Todo { id, list_id, due: due.map(Into::into), ..Default::default() };
        let mut t = Todos {
            lists: vec![TodoList { id: 1, name: "Hof".into(), ..Default::default() }, TodoList { id: 2, name: "Büro".into(), ..Default::default() }],
            todos: vec![todo(1, 1, Some("2026-03-05")), todo(2, 1, None), todo(3, 2, Some("2026-03-01")), todo(4, 2, Some("2026-03-04")), todo(5, 2, Some("2026-03-04"))],
            ..Default::default()
        };
        t.todos[1].starred = true;
        t.todos[1].my_day = Some("2026-03-04".into());
        t.todos[4].done_at = Some(1);
        // Nur mit Erinnerung
        t.todos.push(Todo { remind: Some("2026-03-04T09:00".into()), starred: false, ..todo(6, 1, None) });
        t.todos.push(Todo { remind: Some("2026-03-01T09:00".into()), ..todo(7, 1, Some("2026-03-09")) });
        let view = |tab: &str| {
            let (g, done) = grouped(&t, tab, 7, "2026-03-04", "2026-03-05");
            let g: Vec<(String, Vec<i64>)> = g.into_iter().map(|(n, v)| (n, v.iter().map(|x| x.id).collect())).collect();
            (g, done.len())
        };
        let g = |n: &str, ids: &[i64]| (n.to_string(), ids.to_vec());
        assert_eq!(view("mein-tag"), (vec![g("", &[2, 3, 4])], 0));
        assert_eq!(view("wichtig"), (vec![g("", &[2])], 0));
        assert_eq!(view("geplant"), (vec![g("Überfällig", &[3]), g("Heute", &[4, 6]), g("Morgen", &[1]), g("Später", &[7])], 1));
        assert_eq!(view("alle"), (vec![g("Hof", &[1, 2, 6, 7]), g("Büro", &[3, 4])], 1));
        assert_eq!(view("board/2"), (vec![g("", &[3, 4])], 1));
        // Fälliges anderer gehört nicht in „Mein Tag“, selbst Vorgemerktes schon
        t.todos[1].assignee_id = Some(8);
        t.todos[2].assignee_id = Some(8);
        t.todos[3].assignee_id = Some(7);
        let ids = |tab: &str| grouped(&t, tab, 7, "2026-03-04", "2026-03-05").0.iter().flat_map(|g| g.1.iter().map(|x| x.id)).collect::<Vec<_>>();
        assert_eq!(ids("mein-tag"), [2, 4]);
        assert_eq!(ids("mir"), [4]);
        t.todos[3].assignee_id = Some(shared::MAIN_ASSIGNEE);
        let main = grouped(&t, "mir", 0, "2026-03-04", "2026-03-05").0;
        assert_eq!(main[0].1.iter().map(|x| x.id).collect::<Vec<_>>(), [4]);
    }
}
