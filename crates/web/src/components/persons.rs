// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Personen: Bereich „Personen“ (`#/personen`), Zuordnen von Dokumenten (Detailansicht,
//! Mehrfachauswahl), Verträgen und Bankkonten sowie Filter der Dokumentliste.
//! Verwalten dürfen nur Verwalter; andere Benutzer sehen die Namen und ihre eigenen Angaben.

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{BankOverview, BulkUpdate, Contract, DocumentDetail, DocumentUpdate, FieldKind, Person, PersonAttribute, PersonField, PersonInput, PersonLink, MAIN_ASSIGNEE};

use crate::dialog;
use crate::icons::Icon;
use crate::state::{ctx, Ctx};
use crate::util::format_date;

const CONTRACTS: &str = "contracts";
const ACCOUNTS: &str = "accounts";

fn links<'a>(p: &'a Person, kind: &str) -> &'a [PersonLink] {
    if kind == CONTRACTS { &p.contracts } else { &p.accounts }
}

/// Auswahl zurücksetzen, sonst löst derselbe Eintrag nicht noch einmal aus
fn picked(ev: &leptos::ev::Event) -> String {
    let v = event_target_value(ev);
    event_target::<web_sys::HtmlSelectElement>(ev).set_value("");
    v
}

async fn send(c: Ctx, method: &str, path: String) {
    if let Err(e) = c.api.send_empty::<()>(method, &path, None).await {
        c.notify(e, true);
    }
    c.load_persons().await;
}

/// Neue Person nur mit Namen; Einzelheiten im Bereich „Personen“
async fn quick_create(c: Ctx) -> Option<i64> {
    let name = dialog::prompt("Neue Person", "").placeholder("Name").ok("Anlegen").ask_text().await?;
    match c.api.send::<_, i64>("POST", "/api/persons", &PersonInput { name, ..Default::default() }).await {
        Ok(id) => {
            c.load_persons().await;
            Some(id)
        }
        Err(e) => {
            c.notify(e, true);
            None
        }
    }
}

/// Namen der wählbaren Benutzer samt Hauptanmeldung, die es auch ohne Benutzer gibt
fn users(c: Ctx) -> Vec<(i64, String)> {
    let mut v: Vec<(i64, String)> = c.todos.with(|t| t.users.iter().map(|u| (u.id, u.name.clone())).collect());
    if !v.iter().any(|u| u.0 == MAIN_ASSIGNEE) {
        v.insert(0, (MAIN_ASSIGNEE, "Hauptanmeldung".into()));
    }
    v
}

/// Person, mit der dieser Benutzer gekoppelt ist
pub fn person_of(c: Ctx, user: i64) -> Option<Person> {
    c.persons.with(|v| v.iter().find(|p| p.data.user_id == Some(user)).cloned())
}

/// Benutzer mit einer Person koppeln (Einstellungen → Benutzer)
pub async fn couple(c: Ctx, user: i64, name: String) {
    let current = person_of(c, user);
    let mut options = vec![(String::new(), "Keine Person".to_string())];
    options.extend(c.persons.with_untracked(|v| {
        v.iter()
            .map(|p| {
                let taken = p.data.user_id.is_some_and(|u| u != user);
                (p.id.to_string(), format!("{}{}", p.data.name, if taken { " (gehört zu einem anderen Benutzer)" } else { "" }))
            })
            .collect::<Vec<_>>()
    }));
    let a = dialog::prompt(format!("„{name}“ mit Person koppeln"), "Neue Personen legst du im Bereich „Personen“ an.")
        .select(options)
        .value(current.as_ref().map(|p| p.id.to_string()).unwrap_or_default())
        .ok("Koppeln")
        .ask()
        .await;
    let Some(a) = a else { return };
    let chosen = a.value.parse::<i64>().ok();
    // Beim Wechsel löst der Server die bisherige Kopplung selbst
    let change = match chosen {
        Some(id) => c.persons.with_untracked(|v| v.iter().find(|p| p.id == id).cloned()).map(|p| (p, Some(user))),
        None => current.map(|p| (p, None)),
    };
    if let Some((p, user_id)) = change {
        let data = PersonInput { user_id, ..p.data };
        if let Err(e) = c.api.send_empty("PUT", &format!("/api/persons/{}", p.id), Some(&data)).await {
            c.notify(e, true);
        }
        c.load_persons().await;
    }
}

// ---------------------------------------------------------------------------
// Dokumente: Filter, Liste, Mehrfachauswahl, Detailansicht

/// Abschnitt „Personen“ der Seitenleiste: Klick filtert die Dokumentliste
#[component]
pub fn PersonSidebar() -> impl IntoView {
    let c = ctx();
    view! {
        <Show when=move || c.persons.with(|v| !v.is_empty())>
            <div class="section-head"><span>"Personen"</span></div>
            <div class="tag-cloud">
                <For each=move || c.persons.get() key=|p| (p.id, p.data.name.clone(), p.document_count) let:p>
                    <PersonFilterChip id=p.id name=p.data.name count=p.document_count />
                </For>
            </div>
        </Show>
    }
}

#[component]
fn PersonFilterChip(id: i64, name: String, count: i64) -> impl IntoView {
    let c = ctx();
    let active = move || c.person_filter.with(|f| f.contains(&id));
    view! {
        <span class="chip tag" class:active=active title="Nach dieser Person filtern"
            on:click=move |_| c.person_filter.update(|f| if f.contains(&id) { f.retain(|x| *x != id) } else { f.push(id) })>
            <Icon name="users" class="sm" />{name}<span class="count">{count}</span>
        </span>
    }
}

/// Filter-Chips über der Liste
#[component]
pub fn PersonFilterChips() -> impl IntoView {
    let c = ctx();
    move || {
        c.person_filter.get().into_iter().map(|id| view! {
            <span class="chip removable" on:click=move |_| c.person_filter.update(|f| f.retain(|x| *x != id))>
                <Icon name="users" class="sm" />{move || c.person_name(id)}<Icon name="x" class="sm" />
            </span>
        }).collect_view()
    }
}

/// Chips in einer Zeile der Dokumentliste
#[component]
pub fn PersonRowChips(ids: Vec<i64>) -> impl IntoView {
    let c = ctx();
    ids.into_iter().map(|id| view! {
        {move || c.person_name(id).map(|name| view! {
            <span class="chip" title="Nach dieser Person filtern" on:click=move |ev| {
                ev.stop_propagation();
                c.person_filter.update(|f| if !f.contains(&id) { f.push(id) });
            }><Icon name="users" class="sm" />{name}</span>
        })}
    }).collect_view()
}

/// Auswahl in der Leiste der Mehrfachauswahl
#[component]
pub fn PersonBulkSelect(#[prop(into)] ids: Callback<(), Vec<i64>>) -> impl IntoView {
    let c = ctx();
    let assign = move |ev: leptos::ev::Event| {
        let Ok(person) = picked(&ev).parse::<i64>() else { return };
        let body = BulkUpdate { ids: ids.run(()), add_persons: vec![person], ..Default::default() };
        spawn_local(async move {
            match c.api.send_empty("POST", "/api/documents/bulk", Some(&body)).await {
                Ok(()) => {
                    c.notify("Person zugeordnet", false);
                    c.checked.set(Default::default());
                    c.load_persons().await;
                    c.reload();
                    c.detail_refresh.update(|n| *n += 1);
                }
                Err(e) => c.notify(e, true),
            }
        });
    };
    view! {
        <Show when=move || c.persons.with(|v| !v.is_empty())>
            <select aria-label="Person zuordnen" on:change=assign>
                <option value="" selected>"Person zuordnen …"</option>
                {move || c.persons.get().into_iter().map(|p| view! { <option value=p.id.to_string()>{p.data.name}</option> }).collect_view()}
            </select>
        </Show>
    }
}

/// Zugeordnete Personen eines Dokuments
#[component]
pub fn PersonEditor(id: i64, detail: RwSignal<Option<DocumentDetail>>) -> impl IntoView {
    let c = ctx();
    let assigned = Memo::new(move |_| detail.with(|d| d.as_ref().map(|d| d.summary.person_ids.clone()).unwrap_or_default()));
    let set = move |ids: Vec<i64>| crate::components::detail::save(c, id, DocumentUpdate { person_ids: Some(ids), ..Default::default() }, detail);
    let add = Callback::new(move |person: i64| {
        let mut ids = assigned.get_untracked();
        if !ids.contains(&person) {
            ids.push(person);
            set(ids);
        }
    });
    let remove = Callback::new(move |person: i64| set(assigned.get_untracked().into_iter().filter(|p| *p != person).collect()));
    view! {
        <Show when=move || c.is_admin() || c.persons.with(|v| !v.is_empty())>
            <div class="field-label">"Personen"</div>
            <Chips assigned=assigned add=add remove=remove />
        </Show>
    }
}

/// Personen eines Vertrags bzw. Bankkontos (nur Verwalter)
#[component]
pub fn LinkedPersons(kind: &'static str, target: i64) -> impl IntoView {
    let c = ctx();
    let assigned = Memo::new(move |_| {
        c.persons.with(|v| v.iter().filter(|p| links(p, kind).iter().any(|l| l.id == target)).map(|p| p.id).collect::<Vec<_>>())
    });
    let path = move |person: i64| format!("/api/persons/{person}/{kind}/{target}");
    let add = Callback::new(move |p| spawn_local(send(c, "PUT", path(p))));
    let remove = Callback::new(move |p| spawn_local(send(c, "DELETE", path(p))));
    view! { <Chips assigned=assigned add=add remove=remove /> }
}

#[component]
fn Chips(assigned: Memo<Vec<i64>>, add: Callback<i64>, remove: Callback<i64>) -> impl IntoView {
    let c = ctx();
    let pick = move |ev: leptos::ev::Event| {
        let v = picked(&ev);
        if v == "new" {
            spawn_local(async move {
                if let Some(id) = quick_create(c).await {
                    // Die Ansicht kann inzwischen geschlossen sein
                    let _ = add.try_run(id);
                }
            });
        } else if let Ok(id) = v.parse() {
            add.run(id);
        }
    };
    view! {
        <div class="chips">
            {move || assigned.get().into_iter().filter_map(|id| c.person_name(id).map(|name| (id, name))).map(|(id, name)| view! {
                <span class="chip" title="Person anzeigen" on:click=move |_| c.open_person(id)>
                    <Icon name="users" class="sm" /><span class="ellipsis">{name}</span>
                    <button type="button" class="icon todo-unlink" title="Zuordnung entfernen" aria-label="Zuordnung entfernen" on:click=move |ev| {
                        ev.stop_propagation();
                        remove.run(id);
                    }><Icon name="x" class="sm" /></button>
                </span>
            }).collect_view()}
            <select class="tag-input" aria-label="Person zuordnen" on:change=pick>
                <option value="">"+ Person"</option>
                {move || {
                    let has = assigned.get();
                    c.persons.get().into_iter().filter(|p| !has.contains(&p.id)).map(|p| view! { <option value=p.id.to_string()>{p.data.name}</option> }).collect_view()
                }}
                {c.is_admin().then(|| view! { <option value="new">"Neue Person …"</option> })}
            </select>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Bereich „Personen“

/// Verträge und Konten zur Auswahl, Felder aller Personen (nur Verwalter)
#[derive(Clone, Copy)]
struct Options {
    contracts: RwSignal<Vec<PersonLink>>,
    accounts: RwSignal<Vec<PersonLink>>,
    fields: RwSignal<Vec<PersonField>>,
}

/// Wert zum Anzeigen: Datum in deutscher Schreibweise
fn shown(value: &str) -> String {
    let date = value.len() == 10 && value.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() });
    if date { format_date(value) } else { value.to_string() }
}

async fn load_fields(c: Ctx, fields: RwSignal<Vec<PersonField>>) {
    match c.api.get("/api/person-fields").await {
        Ok(v) => {
            let _ = fields.try_set(v);
        }
        Err(e) => c.notify(e, true),
    }
}

/// Person in Bearbeitung; ohne Nummer eine neue
type Edit = (Option<i64>, PersonInput);

#[component]
pub fn PersonsView() -> impl IntoView {
    let c = ctx();
    let query = RwSignal::new(String::new());
    let editing = RwSignal::new(None::<Edit>);
    let options = Options { contracts: RwSignal::new(Vec::new()), accounts: RwSignal::new(Vec::new()), fields: RwSignal::new(Vec::new()) };
    let show_fields = RwSignal::new(false);
    spawn_local(async move {
        c.load_persons().await;
        if !c.is_admin() {
            return;
        }
        load_fields(c, options.fields).await;
        match c.api.get::<Vec<Contract>>("/api/contracts").await {
            Ok(v) => {
                let _ = options.contracts.try_set(v.into_iter().map(|x| PersonLink { id: x.id, name: x.data.name }).collect());
            }
            Err(e) => c.notify(e, true),
        }
        match c.api.get::<BankOverview>("/api/bank").await {
            Ok(v) => {
                let list = v.accounts.iter().map(|a| PersonLink { id: a.id, name: super::bank::account_title(a) }).collect();
                let _ = options.accounts.try_set(list);
            }
            Err(e) => c.notify(e, true),
        }
    });
    let ids = Memo::new(move |_| {
        let q = query.get().to_lowercase();
        let hit = |p: &Person| {
            let d = &p.data;
            let fields = [&d.name, &d.email, &d.phone, &d.address, &d.note].into_iter().cloned().chain(d.attributes.iter().flat_map(|a| [a.name.clone(), shown(&a.value)]));
            let fields: Vec<String> = fields.map(|s| s.to_lowercase()).collect();
            q.split_whitespace().all(|w| fields.iter().any(|s| s.contains(w)))
        };
        c.persons.with(|v| v.iter().filter(|p| hit(p)).map(|p| p.id).collect::<Vec<_>>())
    });
    view! {
        <div class="dashboard bank-area">
            <div class="dashboard-head">
                <button class="icon mobile-only" title="Sammlungen und Filter" aria-label="Sammlungen und Filter"
                    on:click=move |_| c.sidebar_open.set(true)><Icon name="menu" /></button>
                <h2>"Personen"</h2>
                {c.is_admin().then(|| view! {
                    <button class="contract-new" title="Felder für alle Personen" aria-label="Felder für alle Personen" on:click=move |_| show_fields.set(true)><Icon name="settings" /><span class="btn-text">"Felder"</span></button>
                    <button class="primary" on:click=move |_| editing.set(Some(Default::default()))><Icon name="plus" />"Neue Person"</button>
                })}
            </div>
            <Show when=move || !c.persons.with(Vec::is_empty) fallback=move || view! {
                <div class="card dash-card">
                    <h3>"Noch keine Personen"</h3>
                    <p class="muted small">"Lege Personen an, um ihnen Dokumente, Verträge und Bankkonten zuzuordnen. Eine Person lässt sich mit einem Benutzer koppeln."</p>
                </div>
            }>
                <div class="card dash-card">
                    <div class="bank-search">
                        <input type="search" placeholder="Personen suchen …" aria-label="Personen suchen"
                            prop:value=move || query.get() on:input=move |ev| query.set(event_target_value(&ev)) />
                    </div>
                    <ul class="bank-list">
                        <For each=move || ids.get() key=|id| *id let:id><PersonRow id=id editing=editing options=options /></For>
                    </ul>
                </div>
            </Show>
            {move || editing.get().map(|edit| view! { <Editor editing=editing edit=edit fields=options.fields.get_untracked() /> })}
            <Show when=move || show_fields.get()><FieldsDialog open=show_fields fields=options.fields /></Show>
        </div>
    }
}

#[component]
fn PersonRow(id: i64, editing: RwSignal<Option<Edit>>, options: Options) -> impl IntoView {
    let c = ctx();
    let item = Memo::new(move |_| c.persons.with(|v| v.iter().find(|p| p.id == id).cloned()).unwrap_or_default());
    let is_open = move || c.person.get() == Some(id);
    let user = move || {
        let user = item.with(|p| p.data.user_id)?;
        users(c).into_iter().find(|u| u.0 == user).map(|u| u.1)
    };
    let counts = move || {
        item.with(|p| {
            let n = |n: i64, one: &str, many: &str| (n > 0).then(|| format!("{n} {}", if n == 1 { one } else { many }));
            let parts = [
                n(p.document_count, "Dokument", "Dokumente"),
                n(p.contracts.len() as i64, "Vertrag", "Verträge"),
                n(p.accounts.len() as i64, "Konto", "Konten"),
            ];
            parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
        })
    };
    view! {
        <li class="contract">
            <button class="contract-head" aria-expanded=move || is_open().to_string() on:click=move |_| c.person.set(if is_open() { None } else { Some(id) })>
                <span class="grow">
                    <span class="ellipsis">{move || item.with(|p| p.data.name.clone())}</span>
                    {move || if item.with(|p| p.own) {
                        Some(view! { <span class="muted small">"Das bist du"</span> }.into_any())
                    } else {
                        user().map(|u| view! { <span class="muted small ellipsis">"Benutzer: "{u}</span> }.into_any())
                    }}
                </span>
                <span class="contract-sums muted small">{counts}</span>
            </button>
            <Show when=is_open><PersonDetail id=id item=item editing=editing options=options /></Show>
        </li>
    }
}

#[component]
fn PersonDetail(id: i64, item: Memo<Person>, editing: RwSignal<Option<Edit>>, options: Options) -> impl IntoView {
    let c = ctx();
    let line = move |label: &'static str, get: fn(&PersonInput) -> String| {
        move || Some(item.with(|p| get(&p.data))).filter(|s| !s.is_empty()).map(|s| view! {
            <p class="contract-note small"><span class="muted">{label}": "</span>{s}</p>
        })
    };
    // Offene Aufgaben des gekoppelten Benutzers, die der Angemeldete sieht
    let todos = Memo::new(move |_| {
        let user = item.with(|p| p.data.user_id);
        c.todos.with(|t| {
            let mine = t.todos.iter().filter(|x| user.is_some() && x.assignee_id == user && !x.is_done());
            mine.map(|x| (x.id, x.title.clone())).collect::<Vec<_>>()
        })
    });
    let show_documents = move |_| {
        crate::components::dashboard::show_docs(c, || c.person_filter.set(vec![id]));
    };
    let remove = move |_| {
        let name = item.with_untracked(|p| p.data.name.clone());
        dialog::confirm_then(
            dialog::confirm(format!("Person „{name}“ löschen?"), "Dokumente, Verträge, Konten und ein gekoppelter Benutzer bleiben erhalten, nur die Zuordnung geht verloren.").ok("Löschen").danger(),
            move || spawn_local(async move {
                send(c, "DELETE", format!("/api/persons/{id}")).await;
                c.person_filter.update(|f| if f.contains(&id) { f.retain(|x| *x != id) });
            }),
        );
    };
    view! {
        <div class="contract-detail">
            {line("Geburtsdatum", |d| d.birth_date.as_deref().map(format_date).unwrap_or_default())}
            {move || item.with(|p| p.data.email.clone()).split_whitespace().next().map(|m| view! {
                <p class="small"><span class="muted">"E-Mail: "</span><a href=format!("mailto:{m}")>{m.to_string()}</a></p>
            })}
            {line("Telefon", |d| d.phone.clone())}
            {line("Anschrift", |d| d.address.clone())}
            {move || item.with(|p| p.data.attributes.clone()).into_iter().map(|a| view! {
                <p class="contract-note small"><span class="muted">{a.name}": "</span>{if a.value.is_empty() { "–".into() } else { shown(&a.value) }}</p>
            }).collect_view()}
            {line("Notiz", |d| d.note.clone())}
            <div class="button-row">
                <button on:click=show_documents disabled=move || item.with(|p| p.document_count == 0)>
                    <Icon name="layers" class="sm" />{move || match item.with(|p| p.document_count) {
                        0 => "Keine Dokumente".to_string(),
                        n => format!("Dokumente anzeigen ({n})"),
                    }}
                </button>
                {c.is_admin().then(|| view! {
                    <button on:click=move |_| editing.set(Some((Some(id), item.with_untracked(|p| p.data.clone()))))><Icon name="pencil" class="sm" />"Bearbeiten"</button>
                    <button class="danger" on:click=remove><Icon name="trash" class="sm" />"Löschen"</button>
                })}
            </div>
            <p class="muted small">"Dokumente ordnest du in ihrer Detailansicht zu oder mehrere auf einmal über die Auswahl in der Liste."</p>
            {c.is_admin().then(|| view! {
                <div class="field-label">"Verträge"</div>
                <Linked person=id item=item kind=CONTRACTS options=options.contracts />
                <Show when=move || !options.accounts.with(Vec::is_empty) || item.with(|p| !p.accounts.is_empty())>
                    <div class="field-label">"Bankkonten"</div>
                    <Linked person=id item=item kind=ACCOUNTS options=options.accounts />
                </Show>
            })}
            <Show when=move || !todos.with(Vec::is_empty)>
                <div class="field-label">"Offene Aufgaben"</div>
                <div class="chips">
                    {move || todos.get().into_iter().map(|(todo, title)| view! {
                        <span class="chip" title="Aufgabe öffnen" on:click=move |_| c.todo.set(Some(todo))>
                            <Icon name="todo" class="sm" /><span class="ellipsis">{title}</span>
                        </span>
                    }).collect_view()}
                </div>
            </Show>
        </div>
    }
}

/// Verträge bzw. Konten der Person mit Auswahl weiterer
#[component]
fn Linked(person: i64, item: Memo<Person>, kind: &'static str, options: RwSignal<Vec<PersonLink>>) -> impl IntoView {
    let c = ctx();
    let (icon, area, add) = if kind == CONTRACTS { ("signature", "vertraege", "+ Vertrag") } else { ("bank", "konten", "+ Konto") };
    let linked = Memo::new(move |_| item.with(|p| links(p, kind).to_vec()));
    let path = move |id: &str| format!("/api/persons/{person}/{kind}/{id}");
    view! {
        <div class="chips">
            {move || linked.get().into_iter().map(|l| {
                let id = l.id.to_string();
                view! {
                    <span class="chip" on:click=move |_| c.open_area(area)>
                        <Icon name=icon class="sm" /><span class="ellipsis">{l.name}</span>
                        <button type="button" class="icon todo-unlink" title="Zuordnung entfernen" aria-label="Zuordnung entfernen" on:click=move |ev| {
                            ev.stop_propagation();
                            spawn_local(send(c, "DELETE", path(&id)));
                        }><Icon name="x" class="sm" /></button>
                    </span>
                }
            }).collect_view()}
            <select class="tag-input" aria-label=add on:change=move |ev| {
                let id = picked(&ev);
                if !id.is_empty() {
                    spawn_local(send(c, "PUT", path(&id)));
                }
            }>
                <option value="">{add}</option>
                {move || {
                    let has = linked.get();
                    options.get().into_iter().filter(|o| !has.iter().any(|l| l.id == o.id)).map(|o| view! { <option value=o.id.to_string()>{o.name}</option> }).collect_view()
                }}
            </select>
        </div>
    }
}

/// Felder, die es bei allen Personen gibt: anlegen, umbenennen, entfernen
#[component]
fn FieldsDialog(open: RwSignal<bool>, fields: RwSignal<Vec<PersonField>>) -> impl IntoView {
    let c = ctx();
    // Feld in Bearbeitung (Nummer 0: neues) und der Text mit den Werten zur Auswahl
    let editing = RwSignal::new(None::<PersonField>);
    let options = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let edit = move |f: PersonField| {
        options.set(f.options.join("\n"));
        editing.set(Some(f));
    };
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let Some(mut f) = editing.get_untracked() else { return };
        f.options = options.get_untracked().lines().map(str::to_string).collect();
        busy.set(true);
        spawn_local(async move {
            let (method, path) = if f.id == 0 { ("POST", "/api/person-fields".to_string()) } else { ("PUT", format!("/api/person-fields/{}", f.id)) };
            match c.api.send_empty(method, &path, Some(&f)).await {
                Ok(()) => {
                    load_fields(c, fields).await;
                    c.load_persons().await;
                    let _ = editing.try_set(None);
                }
                Err(e) => c.notify(e, true),
            }
            let _ = busy.try_set(false);
        });
    };
    let remove = move |f: PersonField| dialog::confirm_then(
        dialog::confirm(format!("Feld „{}“ entfernen?", f.name), "Schon ausgefüllte Werte bleiben als einzelne Angaben bei den Personen stehen.").ok("Entfernen").danger(),
        move || spawn_local(async move {
            send(c, "DELETE", format!("/api/person-fields/{}", f.id)).await;
            load_fields(c, fields).await;
        }),
    );
    let name_input = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(i) = name_input.get() {
            request_animation_frame(move || { let _ = i.focus(); });
        }
    });
    let is_editing = Memo::new(move |_| editing.with(Option::is_some));
    let form = move || view! {
        <form class="contract-editor person-field-form" on:submit=submit>
            <label>"Bezeichnung"
                <input type="text" autocomplete="off" placeholder="z. B. Steuer-ID" node_ref=name_input
                    prop:value=move || editing.with(|f| f.as_ref().map(|f| f.name.clone()).unwrap_or_default())
                    on:input=move |ev| editing.update(|f| if let Some(f) = f { f.name = event_target_value(&ev) }) />
            </label>
            <label>"Typ"
                <select on:change=move |ev| editing.update(|f| if let Some(f) = f { f.kind = FieldKind::from_key(&event_target_value(&ev)) })>
                    {FieldKind::ALL.map(|k| view! {
                        <option value=k.key() selected=editing.with_untracked(|f| f.as_ref().is_some_and(|f| f.kind == k))>{k.label()}</option>
                    }).collect_view()}
                </select>
            </label>
            <Show when=move || editing.with(|f| f.as_ref().is_some_and(|f| f.kind == FieldKind::Choice))>
                <label>"Werte zur Auswahl (einer je Zeile)"
                    <textarea rows="4" prop:value=move || options.get() on:input=move |ev| options.set(event_target_value(&ev))></textarea>
                </label>
            </Show>
            <div class="dialog-actions">
                <button type="button" on:click=move |_| editing.set(None)>"Abbrechen"</button>
                <button type="submit" class="primary" disabled=move || busy.get() || editing.with(|f| f.as_ref().is_none_or(|f| f.name.trim().is_empty()))>"Speichern"</button>
            </div>
        </form>
    };
    let handle = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "Escape" && !dialog::is_open() {
            ev.prevent_default();
            if is_editing.get_untracked() { editing.set(None) } else { open.set(false) }
        }
    });
    on_cleanup(move || handle.remove());
    view! {
        <div class="modal-bg dialog-bg person-fields" on:click=move |_| if !is_editing.get_untracked() { open.set(false) }>
            <div class="card modal dialog" role="dialog" aria-modal="true" on:click=|ev| ev.stop_propagation()>
                <div class="dialog-head">
                    <h3>{move || match editing.with(|f| f.as_ref().map(|f| f.id)) {
                        None => "Felder für alle Personen",
                        Some(0) => "Neues Feld für alle Personen",
                        Some(_) => "Feld bearbeiten",
                    }}</h3>
                    <button type="button" class="icon" title="Schließen" aria-label="Schließen" on:click=move |_| open.set(false)><Icon name="x" /></button>
                </div>
                <Show when=move || !is_editing.get() fallback=form>
                    <p class="muted small">"Diese Felder stehen bei jeder Person zum Ausfüllen bereit. Angaben, die schon so heißen, gehören dann dazu."</p>
                    <ul class="contract-rules">
                        {move || fields.get().into_iter().map(|f| {
                            let (to_edit, to_remove) = (f.clone(), f.clone());
                            view! {
                                <li>
                                    <span class="grow">{f.name}" "<span class="muted small">{f.kind.label()}</span></span>
                                    <button type="button" class="icon" title="Bearbeiten" aria-label="Bearbeiten" on:click=move |_| edit(to_edit.clone())><Icon name="pencil" class="sm" /></button>
                                    <button type="button" class="icon" title="Entfernen" aria-label="Entfernen" on:click=move |_| remove(to_remove.clone())><Icon name="x" class="sm" /></button>
                                </li>
                            }
                        }).collect_view()}
                    </ul>
                    <div class="dialog-actions">
                        <button type="button" class="primary" on:click=move |_| edit(PersonField::default())><Icon name="plus" class="sm" />"Feld hinzufügen"</button>
                    </div>
                </Show>
            </div>
        </div>
    }
}

/// Weitere Angaben: zuerst die Felder aller Personen (Bezeichnung fest, Eingabe je nach Typ),
/// dann eigene mit frei gewählter Bezeichnung; leere Zeilen lässt der Server weg
#[component]
fn AttributeEditor(form: RwSignal<PersonInput>, fields: Vec<PersonField>) -> impl IntoView {
    let shared = fields.len();
    let c = ctx();
    let count = Memo::new(move |_| form.with(|f| f.attributes.len()));
    // Schon verwendete Bezeichnungen, damit sie bei allen Personen gleich heißen
    let names = Memo::new(move |_| {
        let mut v: Vec<String> = c.persons.with(|v| v.iter().flat_map(|p| p.data.attributes.iter().map(|a| a.name.clone())).collect());
        v.sort_by_key(|n| n.to_lowercase());
        v.dedup();
        v
    });
    let list = NodeRef::<leptos::html::Div>::new();
    let add = move |_| {
        form.update(|f| f.attributes.push(PersonAttribute::default()));
        // Die neue Zeile steht erst danach im Dokument
        request_animation_frame(move || {
            let input = list.try_get_untracked().flatten().and_then(|l| l.query_selector(".person-attribute:last-of-type input").ok().flatten());
            if let Some(i) = input {
                use wasm_bindgen::JsCast;
                let _ = i.unchecked_into::<web_sys::HtmlElement>().focus();
            }
        });
    };
    let input = move |i: usize, label: &'static str, names: Option<&'static str>, get: fn(&mut PersonAttribute) -> &mut String| {
        view! {
            <input type="text" autocomplete="off" placeholder=label aria-label=label list=names
                prop:value=move || form.get().attributes.get_mut(i).map(|a| get(a).clone()).unwrap_or_default()
                on:input=move |ev| form.update(|f| if let Some(a) = f.attributes.get_mut(i) { *get(a) = event_target_value(&ev) }) />
        }
    };
    view! {
        <div class="person-attributes" node_ref=list>
            <div class="field-label">"Weitere Angaben"</div>
            {fields.into_iter().enumerate().map(|(i, f)| view! { <label>{f.name.clone()}<FieldInput form=form index=i field=f /></label> }).collect_view()}
            <For each=move || shared..count.get() key=|i| *i let:i>
                <div class="person-attribute">
                    {input(i, "Bezeichnung", Some("person-attribute-names"), |a| &mut a.name)}
                    {input(i, "Wert", None, |a| &mut a.value)}
                    <button type="button" class="icon" title="Angabe entfernen" aria-label="Angabe entfernen"
                        on:click=move |_| form.update(|f| if i < f.attributes.len() { f.attributes.remove(i); })><Icon name="x" class="sm" /></button>
                </div>
            </For>
            <datalist id="person-attribute-names">
                {move || names.get().into_iter().map(|n| view! { <option value=n></option> }).collect_view()}
            </datalist>
            <button type="button" class="small" on:click=add><Icon name="plus" class="sm" />"Angabe hinzufügen"</button>
        </div>
    }
}

/// Eingabe für ein Feld aller Personen; `index`: Stelle in den Angaben
#[component]
fn FieldInput(form: RwSignal<PersonInput>, index: usize, field: PersonField) -> impl IntoView {
    let value = move || form.with(|f| f.attributes.get(index).map(|a| a.value.clone()).unwrap_or_default());
    let set = move |ev: leptos::ev::Event| form.update(|f| if let Some(a) = f.attributes.get_mut(index) { a.value = event_target_value(&ev) });
    let select = move |options: Vec<String>| {
        let now = untrack(value);
        view! {
            <select on:change=set>
                <option value="" selected=now.is_empty()>"–"</option>
                {options.into_iter().map(|o| view! { <option value=o.clone() selected=o == now>{o.clone()}</option> }).collect_view()}
            </select>
        }.into_any()
    };
    match field.kind {
        FieldKind::Text => view! { <input type="text" autocomplete="off" prop:value=value on:input=set /> }.into_any(),
        FieldKind::Number => view! { <input type="text" inputmode="decimal" autocomplete="off" prop:value=value on:input=set /> }.into_any(),
        FieldKind::Multiline => view! { <textarea rows="2" prop:value=value on:input=set></textarea> }.into_any(),
        FieldKind::Date => view! { <input type="date" prop:value=value on:change=set /> }.into_any(),
        FieldKind::Bool => select(vec!["Ja".into(), "Nein".into()]),
        FieldKind::Choice => select(field.options),
    }
}

#[component]
fn Editor(editing: RwSignal<Option<Edit>>, edit: Edit, fields: Vec<PersonField>) -> impl IntoView {
    let c = ctx();
    let (id, mut data) = edit;
    // Felder aller Personen vorn, auch noch leere
    let shared = fields.len();
    for (i, f) in fields.iter().enumerate() {
        let found = data.attributes.iter().skip(i).position(|a| a.name.to_lowercase() == f.name.to_lowercase());
        let value = found.map(|n| data.attributes.remove(i + n).value).unwrap_or_default();
        data.attributes.insert(i, PersonAttribute { name: f.name.clone(), value });
    }
    let user = data.user_id;
    let form = RwSignal::new(data);
    let busy = RwSignal::new(false);
    let close = move || editing.set(None);
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        spawn_local(async move {
            let mut data = form.get_untracked();
            // Nicht ausgefüllte Felder aller Personen
            let mut n = 0;
            data.attributes.retain(|a| {
                n += 1;
                n > shared || !a.value.trim().is_empty()
            });
            let r = match id {
                Some(id) => c.api.send_empty("PUT", &format!("/api/persons/{id}"), Some(&data)).await.map(|_| id),
                None => c.api.send::<_, i64>("POST", "/api/persons", &data).await,
            };
            match r {
                Ok(id) => {
                    let _ = editing.try_set(None);
                    c.notify("Person gespeichert", false);
                    c.person.set(Some(id));
                    c.load_persons().await;
                }
                Err(e) => {
                    c.notify(e, true);
                    let _ = busy.try_set(false);
                }
            }
        });
    };
    let handle = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "Escape" && !dialog::is_open() {
            ev.prevent_default();
            close();
        }
    });
    on_cleanup(move || handle.remove());
    let input = move |label: &'static str, kind: &'static str, get: fn(&mut PersonInput) -> &mut String| {
        view! {
            <label>{label}
                <input type=kind autocomplete="off" prop:value=move || get(&mut form.get()).clone() on:input=move |ev| form.update(|f| *get(f) = event_target_value(&ev)) />
            </label>
        }
    };
    let area = move |label: &'static str, get: fn(&mut PersonInput) -> &mut String| {
        view! {
            <label>{label}
                <textarea rows="2" prop:value=move || get(&mut form.get()).clone() on:input=move |ev| form.update(|f| *get(f) = event_target_value(&ev))></textarea>
            </label>
        }
    };
    let options = untrack(|| users(c)).into_iter().map(|(u, name)| {
        let other = c.persons.with_untracked(|v| v.iter().find(|p| p.data.user_id == Some(u) && Some(p.id) != id).map(|p| p.data.name.clone()));
        let name = match other {
            Some(p) => format!("{name} (bisher: {p})"),
            None => name,
        };
        view! { <option value=u.to_string() selected=user == Some(u)>{name}</option> }
    }).collect_view();
    view! {
        // Kein Schließen beim Klick daneben: Die Eingaben wären weg
        <div class="modal-bg dialog-bg">
            <form class="card modal dialog contract-editor" role="dialog" aria-modal="true" on:submit=submit>
                <div class="dialog-head">
                    <h3>{if id.is_some() { "Person bearbeiten" } else { "Neue Person" }}</h3>
                    <button type="button" class="icon" title="Schließen" on:click=move |_| close()><Icon name="x" /></button>
                </div>
                <div class="contract-grid">
                    {input("Name", "text", |f| &mut f.name)}
                    <label>"Geburtsdatum"
                        <input type="date" prop:value=move || form.with(|f| f.birth_date.clone().unwrap_or_default())
                            on:change=move |ev| form.update(|f| f.birth_date = Some(event_target_value(&ev)).filter(|d| !d.is_empty())) />
                    </label>
                    {input("E-Mail", "email", |f| &mut f.email)}
                    {input("Telefon", "tel", |f| &mut f.phone)}
                </div>
                {area("Anschrift", |f| &mut f.address)}
                <AttributeEditor form=form fields=fields />
                {area("Notiz (nur für Verwalter sichtbar)", |f| &mut f.note)}
                <label>"Gekoppelter Benutzer"
                    <select on:change=move |ev| form.update(|f| f.user_id = event_target_value(&ev).parse().ok())>
                        <option value="" selected=user.is_none()>"Keiner"</option>
                        {options}
                    </select>
                </label>
                <p class="muted small">"Der Benutzer sieht hier dann seine eigenen Angaben. An seinen Rechten ändert sich nichts."</p>
                <div class="dialog-actions">
                    <button type="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button class="primary" type="submit" disabled=move || busy.get() || form.with(|f| f.name.trim().is_empty())>"Speichern"</button>
                </div>
            </form>
        </div>
    }
}
