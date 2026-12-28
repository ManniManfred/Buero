// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Bereich „Arbeitszeit“ (`#/arbeitszeit`): kommen und gehen per Knopf, von Hand nachtragen,
//! Zuordnung zu Projekten, Monatsübersicht und CSV-Export. Verwalter sehen und ändern die Zeiten aller Benutzer.

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{format_clock, format_minutes, Project, ProjectInput, WorkMonth, WorkStart, WorkTime, WorkTimeInput, WORK_ALL};

use crate::api::is_desktop;
use crate::components::todos::today;
use crate::dialog;
use crate::icons::Icon;
use crate::state::{ctx, Ctx};
use crate::util::format_date;

/// localStorage: zuletzt beim Kommen gewähltes Projekt
const PROJECT_KEY: &str = "buero.work_project";

const DAY: i64 = 1440;
pub(super) const MONTHS: [&str; 12] = ["Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August", "September", "Oktober", "November", "Dezember"];
const WEEKDAYS: [&str; 7] = ["Do", "Fr", "Sa", "So", "Mo", "Di", "Mi"];

/// Tage seit dem 1.1.1970 (ein Donnerstag)
pub(super) fn day_number(date: &str) -> i64 {
    // Ein Datum ohne Uhrzeit gilt als UTC
    (js_sys::Date::parse(date) / 86_400_000.0) as i64
}

pub(super) fn day_label(date: &str) -> String {
    format!("{}, {}", WEEKDAYS[day_number(date).rem_euclid(7) as usize], format_date(date))
}

fn now_minute() -> i64 {
    let d = js_sys::Date::new_0();
    (d.get_hours() * 60 + d.get_minutes()) as i64
}

/// Bisherige Dauer einer laufenden Zeit ohne Pause
fn elapsed(d: &WorkTimeInput) -> i64 {
    ((day_number(&today()) - day_number(&d.date)) * DAY + now_minute() - d.start - d.pause).max(0)
}

/// `2026-12` um einen Monat verschieben
pub(super) fn shift_month(month: &str, by: i64) -> String {
    let (y, m) = month.split_once('-').and_then(|(y, m)| Some((y.parse::<i64>().ok()?, m.parse::<i64>().ok()?))).unwrap_or((1970, 1));
    let n = y * 12 + m - 1 + by;
    format!("{:04}-{:02}", n.div_euclid(12), n.rem_euclid(12) + 1)
}

pub(super) fn month_label(month: &str) -> String {
    let (y, m) = month.split_once('-').unwrap_or_default();
    format!("{} {y}", m.parse::<usize>().ok().and_then(|m| MONTHS.get(m.wrapping_sub(1))).unwrap_or(&""))
}

/// `HH:MM` aus einem Eingabefeld
fn parse_clock(s: &str) -> Option<i64> {
    let mut p = s.split(':').map(|x| x.parse::<i64>().ok());
    Some(p.next()?? * 60 + p.next()??)
}

fn hours(min: i64) -> String {
    format!("{} Std.", format_minutes(min))
}

fn download(c: Ctx, user: i64, month: String) {
    spawn_local(async move {
        match c.api.signed_link(&format!("/api/work-times/export-link/{user}/{month}")).await {
            Ok(url) if is_desktop() => crate::api::open_external(&url),
            Ok(url) => {
                let _ = window().location().assign(&url);
            }
            Err(e) => c.notify(e, true),
        }
    });
}

/// Auswahl des Projekts: offene, dazu das gewählte, falls es abgeschlossen ist. Fehlt, solange es keine Projekte gibt.
#[component]
pub fn ProjectSelect(#[prop(into)] value: Signal<Option<i64>>, on_pick: Callback<Option<i64>>) -> impl IntoView {
    let c = ctx();
    let choices = Memo::new(move |_| {
        let v = value.get();
        c.projects.with(|p| p.iter().filter(|p| !p.data.archived || Some(p.id) == v).map(|p| (p.id, p.data.name.clone())).collect::<Vec<_>>())
    });
    move || {
        let list = choices.get();
        (!list.is_empty()).then(|| {
            let options = list.into_iter().map(|(id, name)| view! { <option value=id.to_string() prop:selected=move || value.get() == Some(id)>{name}</option> }).collect_view();
            view! {
                <select aria-label="Projekt" on:change=move |ev| on_pick.run(event_target_value(&ev).parse().ok())>
                    <option value="" prop:selected=move || value.get().is_none()>"Ohne Projekt"</option>
                    {options}
                </select>
            }
        })
    }
}

/// Zeit in Bearbeitung; ohne Nummer eine neue
type Edit = (Option<i64>, WorkTimeInput);

#[component]
pub fn WorkTimesView() -> impl IntoView {
    let c = ctx();
    let me = c.me.with_untracked(|m| m.user_id);
    let month = RwSignal::new(today()[..7].to_string());
    let user = RwSignal::new(me);
    let data = RwSignal::new(None::<Result<WorkMonth, String>>);
    let editing = RwSignal::new(None::<Edit>);
    let changed = RwSignal::new(0u32);
    let busy = RwSignal::new(false);
    let show_projects = RwSignal::new(false);
    let show_keys = RwSignal::new(false);
    // Für das nächste Kommen; Abgeschlossenes und Gelöschtes zählt nicht
    let picked = RwSignal::new(crate::api::load(PROJECT_KEY).and_then(|s| s.parse::<i64>().ok()));
    let next_project = move || picked.get().filter(|id| c.projects.with(|p| p.iter().any(|p| p.id == *id && !p.data.archived)));
    let project = Signal::derive(move || c.work.with(|w| w.as_ref().map(|w| w.data.project_id)).unwrap_or_else(next_project));
    let pick_project = Callback::new(move |id: Option<i64>| {
        crate::api::save(PROJECT_KEY, id.map(|i| i.to_string()).as_deref());
        picked.set(id);
        // Läuft gerade etwas, gilt die Auswahl dafür
        if let Some(w) = c.work.get_untracked() {
            spawn_local(async move {
                let data = WorkTimeInput { project_id: id, ..w.data };
                if let Err(e) = c.api.send_empty("PUT", &format!("/api/work-times/{}", w.id), Some(&data)).await {
                    c.notify(e, true);
                }
                let _ = changed.try_update(|n| *n += 1);
            });
        }
    });
    // Laufende Dauer nachführen
    let tick = RwSignal::new(0u32);
    let on_tick = move || {
        tick.update(|t| *t += 1);
        // Vielleicht hat inzwischen das Handy gestempelt
        spawn_local(async move {
            let before = c.work.get_untracked();
            c.load_work().await;
            if c.work.get_untracked() != before {
                let _ = changed.try_update(|n| *n += 1);
            }
        });
    };
    if let Ok(h) = set_interval_with_handle(on_tick, std::time::Duration::from_secs(20)) {
        on_cleanup(move || h.clear());
    }
    // Antworten auf überholte Anfragen verwerfen
    let turn = StoredValue::new(0u32);
    Effect::new(move |_| {
        changed.track();
        let path = format!("/api/work-times?month={}&user={}", month.get(), user.get());
        turn.update_value(|t| *t += 1);
        let mine = turn.get_value();
        spawn_local(async move {
            c.load_work().await;
            c.load_projects().await;
            let r = c.api.get::<WorkMonth>(&path).await;
            if turn.try_get_value() == Some(mine) {
                data.set(Some(r));
            }
        });
    });

    let clock = move |_| {
        let running = c.work.with_untracked(Option::is_some);
        let start = WorkStart { project_id: untrack(next_project) };
        busy.set(true);
        spawn_local(async move {
            let r = if running {
                c.api.send::<_, bool>("POST", "/api/work-times/stop", &()).await.map(|kept| {
                    if !kept {
                        c.notify("Keine volle Minute gearbeitet, daher nicht eingetragen", false);
                    }
                })
            } else {
                c.api.send::<_, i64>("POST", "/api/work-times/start", &start).await.map(|_| ())
            };
            if let Err(e) = r {
                c.notify(e, true);
            }
            let _ = busy.try_set(false);
            let _ = changed.try_update(|n| *n += 1);
        });
    };
    let new = move |_| {
        let shown = user.get_untracked();
        let owner = if shown == WORK_ALL { me } else { shown };
        editing.set(Some((None, WorkTimeInput { user_id: Some(owner), date: today(), start: 8 * 60, end: Some(16 * 60 + 30), pause: 30, note: String::new(), project_id: untrack(next_project) })));
    };
    // Was gerade läuft, zählt bei den eigenen Zeiten mit
    let live = move || {
        tick.track();
        c.work.with(|w| w.as_ref().filter(|_| user.get() == me).map(|w| (w.data.date.clone(), elapsed(&w.data))))
    };
    let sums = move |v: &WorkMonth| {
        let live = live();
        let now = live.as_ref().map_or(0, |l| l.1);
        // Zählt zum Tag des Beginns
        let start_day = live.as_ref().map_or(0, |l| day_number(&l.0));
        let day = day_number(&today());
        let in_week = start_day >= day - (day + 3).rem_euclid(7);
        let shown = month.get();
        let total: i64 = v.entries.iter().filter_map(|w| w.data.minutes()).sum();
        [
            ("Heute".to_string(), v.today + if start_day == day { now } else { 0 }),
            ("Diese Woche".to_string(), v.week + if in_week { now } else { 0 }),
            (month_label(&shown), total + if live.is_some_and(|l| l.0.starts_with(&shown)) { now } else { 0 }),
        ]
    };

    view! {
        <div class="dashboard bank-area work-area">
            <div class="dashboard-head">
                <button class="icon mobile-only" title="Sammlungen und Filter" aria-label="Sammlungen und Filter"
                    on:click=move |_| c.sidebar_open.set(true)><Icon name="menu" /></button>
                <h2>"Arbeitszeit"</h2>
                <button class="contract-new" title="Automatisch stempeln" aria-label="Automatisch stempeln" on:click=move |_| show_keys.set(true)><Icon name="lightning" /><span class="btn-text">"Automatik"</span></button>
                {c.is_admin().then(|| view! {
                    <button title="Projekte" aria-label="Projekte" on:click=move |_| show_projects.set(true)><Icon name="folder" /><span class="btn-text">"Projekte"</span></button>
                })}
                <button on:click=new><Icon name="plus" />"Nachtragen"</button>
            </div>
            <div class="card dash-card work-clock">
                <div class="grow">
                    {move || {
                        tick.track();
                        match c.work.get() {
                            Some(w) => {
                                let day = if w.data.date == today() { String::new() } else { format!("{}, ", day_label(&w.data.date)) };
                                view! {
                                    <strong>{hours(elapsed(&w.data))}</strong>
                                    <span class="muted small">{format!("Du arbeitest seit {day}{} Uhr", format_clock(w.data.start))}</span>
                                }.into_any()
                            }
                            None => view! {
                                <strong>"Nicht eingestempelt"</strong>
                                <span class="muted small">"Für eine Pause gehen und danach wieder kommen, oder die Pause später eintragen."</span>
                            }.into_any(),
                        }
                    }}
                </div>
                <ProjectSelect value=project on_pick=pick_project />
                <button class="primary" disabled=move || busy.get() on:click=clock>
                    {move || if c.work.with(Option::is_some) {
                        view! { <Icon name="pause" />"Gehen" }.into_any()
                    } else {
                        view! { <Icon name="play" />"Kommen" }.into_any()
                    }}
                </button>
            </div>
            <div class="work-sums">
                {move || match data.get() {
                    Some(Ok(v)) => sums(&v).into_iter().map(|(label, min)| view! {
                        <div class="card work-sum"><span class="muted small">{label}</span><strong>{hours(min)}</strong></div>
                    }).collect_view().into_any(),
                    _ => ().into_any(),
                }}
            </div>
            <div class="card dash-card">
                <div class="bank-search">
                    <button class="icon" title="Voriger Monat" aria-label="Voriger Monat" on:click=move |_| month.update(|m| *m = shift_month(m, -1))><Icon name="chevron-right" class="flip" /></button>
                    <strong class="work-month">{move || month_label(&month.get())}</strong>
                    <button class="icon" title="Nächster Monat" aria-label="Nächster Monat" disabled=move || month.with(|m| m.as_str() >= &today()[..7])
                        on:click=move |_| month.update(|m| *m = shift_month(m, 1))><Icon name="chevron-right" /></button>
                    {c.is_admin().then(|| view! {
                        <select aria-label="Benutzer" prop:value=move || { data.track(); user.get().to_string() }
                            on:change=move |ev| user.set(event_target_value(&ev).parse().unwrap_or(me))>
                            <option value=WORK_ALL.to_string()>"Alle Benutzer"</option>
                            {move || {
                                let people = data.with(|d| d.as_ref().and_then(|d| d.as_ref().ok()).map(|d| d.people.clone())).unwrap_or_default();
                                let sel = user.get_untracked();
                                people.into_iter().map(|p| {
                                    let label = if p.minutes > 0 { format!("{} ({})", p.name, hours(p.minutes)) } else { p.name };
                                    view! { <option value=p.id.to_string() selected=p.id == sel>{label}</option> }
                                }).collect_view()
                            }}
                        </select>
                    })}
                    <button class="contract-new" title="Als CSV-Datei für Excel herunterladen"
                        on:click=move |_| download(c, user.get_untracked(), month.get_untracked())><Icon name="download" />"Exportieren"</button>
                </div>
                {move || match data.get() {
                    None => view! { <p class="muted">"Lädt …"</p> }.into_any(),
                    Some(Err(e)) => view! { <p class="error">{e}</p> }.into_any(),
                    Some(Ok(v)) if v.entries.is_empty() => view! { <p class="muted">"In diesem Monat ist nichts eingetragen."</p> }.into_any(),
                    Some(Ok(v)) => {
                        let all = user.get_untracked() == WORK_ALL;
                        // Neueste Tage zuerst, am Tag selbst der Reihe nach
                        let days = v.entries.chunk_by(|a, b| a.data.date == b.data.date).rev().map(|day| {
                            let sum: i64 = day.iter().filter_map(|w| w.data.minutes()).sum();
                            view! {
                                <li class="work-day">
                                    <div class="work-date"><span>{day_label(&day[0].data.date)}</span><span class="bank-amount">{hours(sum)}</span></div>
                                    {day.iter().cloned().map(|w| view! { <Entry w=w all=all editing=editing /> }).collect_view()}
                                </li>
                            }
                        }).collect_view();
                        view! { <ul class="bank-list">{days}</ul><ProjectSums entries=v.entries.clone() /> }.into_any()
                    }
                }}
            </div>
            <Show when=move || show_keys.get()><super::work_keys::WorkKeys open=show_keys /></Show>
            <Show when=move || show_projects.get()><Projects open=show_projects changed=changed /></Show>
            {move || editing.get().map(|edit| {
                // Bei Zeiten anderer steht dabei, wem sie gehören
                let other = edit.1.user_id.filter(|u| *u != me).and_then(|u| data.with_untracked(|d| {
                    d.as_ref()?.as_ref().ok()?.people.iter().find(|p| p.id == u).map(|p| p.name.clone())
                }));
                view! { <Editor editing=editing edit=edit other=other changed=changed /> }
            })}
        </div>
    }
}

#[component]
fn Entry(w: WorkTime, all: bool, editing: RwSignal<Option<Edit>>) -> impl IntoView {
    let d = w.data.clone();
    let end = match d.end {
        Some(e) if e >= DAY => format!("{} (Folgetag)", format_clock(e)),
        Some(e) => format_clock(e),
        None => "läuft".into(),
    };
    let mut info = Vec::new();
    if all {
        info.push(w.user);
    }
    if let Some(p) = w.project {
        info.push(p);
    }
    if d.pause > 0 {
        info.push(format!("{} min Pause", d.pause));
    }
    if !d.note.is_empty() {
        info.push(d.note.clone());
    }
    let id = w.id;
    let edit = d.clone();
    view! {
        <button class="work-entry" title="Bearbeiten" on:click=move |_| editing.set(Some((Some(id), edit.clone())))>
            <span class="work-span">{format!("{} – {end}", format_clock(d.start))}</span>
            <span class="grow muted small">{info.join(" · ")}</span>
            <span class="bank-amount">{d.minutes().map(format_minutes).unwrap_or_default()}</span>
        </button>
    }
}

/// Summen des Monats je Projekt, sobald etwas zugeordnet ist
#[component]
fn ProjectSums(entries: Vec<WorkTime>) -> impl IntoView {
    if entries.iter().all(|w| w.project.is_none()) {
        return ().into_any();
    }
    let mut sums: Vec<(Option<String>, i64)> = Vec::new();
    for w in entries {
        let min = w.data.minutes().unwrap_or(0);
        match sums.iter_mut().find(|s| s.0 == w.project) {
            Some(s) => s.1 += min,
            None => sums.push((w.project, min)),
        }
    }
    // Das größte zuerst, ohne Projekt am Ende
    sums.sort_by_key(|(name, min)| (name.is_none(), -min));
    let rows = sums.into_iter().map(|(name, min)| view! {
        <li class="work-project"><span class="ellipsis">{name.unwrap_or("Ohne Projekt".into())}</span><span class="bank-amount">{hours(min)}</span></li>
    }).collect_view();
    view! { <h3 class="work-projects">"Nach Projekt"</h3><ul class="bank-list">{rows}</ul> }.into_any()
}

/// Projekte verwalten (nur Verwalter)
#[component]
fn Projects(open: RwSignal<bool>, changed: RwSignal<u32>) -> impl IntoView {
    let c = ctx();
    let handle = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "Escape" && !dialog::is_open() {
            ev.prevent_default();
            open.set(false);
        }
    });
    on_cleanup(move || handle.remove());
    let done = move |r: Result<(), String>| {
        if let Err(e) = r {
            c.notify(e, true);
        }
        // Lädt auch die Projekte neu
        let _ = changed.try_update(|n| *n += 1);
    };
    let put = move |id: i64, data: ProjectInput| async move { done(c.api.send_empty("PUT", &format!("/api/projects/{id}"), Some(&data)).await) };
    let add = move |_| {
        spawn_local(async move {
            if let Some(name) = dialog::prompt("Neues Projekt", "").placeholder("Name").ok("Anlegen").ask_text().await {
                let data = ProjectInput { name, archived: false };
                done(c.api.send::<_, i64>("POST", "/api/projects", &data).await.map(|_| ()));
            }
        });
    };
    let row = move |p: Project| {
        let (id, archived) = (p.id, p.data.archived);
        let (name, old) = (p.data.name.clone(), p.data.name.clone());
        let rename = move |_| {
            let old = old.clone();
            spawn_local(async move {
                if let Some(name) = dialog::prompt("Projekt umbenennen", "").value(old).ok("Speichern").ask_text().await {
                    put(id, ProjectInput { name, archived }).await;
                }
            });
        };
        let data = p.data.clone();
        let toggle = move |_| spawn_local(put(id, ProjectInput { archived: !archived, ..data.clone() }));
        let title = format!("Projekt „{name}“ löschen?");
        let remove = move |_| {
            dialog::confirm_then(dialog::confirm(title.clone(), "Das geht nur, wenn ihm keine Arbeitszeiten zugeordnet sind.").ok("Löschen").danger(), move || {
                spawn_local(async move { done(c.api.send_empty::<()>("DELETE", &format!("/api/projects/{id}"), None).await) })
            });
        };
        view! {
            <li class="work-project" class:muted=archived>
                <span class="grow">{name}{archived.then_some(" (abgeschlossen)")}</span>
                <span class="bank-amount small">{hours(p.minutes)}</span>
                <button class="icon" title="Umbenennen" aria-label="Umbenennen" on:click=rename><Icon name="pencil" class="sm" /></button>
                <button class="icon" title=if archived { "Wieder öffnen" } else { "Abschließen" } aria-label=if archived { "Wieder öffnen" } else { "Abschließen" }
                    on:click=toggle><Icon name=if archived { "rotate" } else { "check" } class="sm" /></button>
                <button class="icon" title="Löschen" aria-label="Löschen" on:click=remove><Icon name="trash" class="sm" /></button>
            </li>
        }
    };
    view! {
        <div class="modal-bg dialog-bg">
            <div class="card modal dialog contract-editor" role="dialog" aria-modal="true">
                <div class="dialog-head">
                    <h3>"Projekte"</h3>
                    <button type="button" class="icon" title="Schließen" on:click=move |_| open.set(false)><Icon name="x" /></button>
                </div>
                <p class="muted small">"Alle Benutzer können ihre Arbeitszeit diesen Projekten zuordnen. Abgeschlossene stehen nicht mehr zur Auswahl, ihre Zeiten bleiben erhalten."</p>
                <ul class="bank-list">{move || c.projects.get().into_iter().map(row).collect_view()}</ul>
                <div class="dialog-actions">
                    <button on:click=add><Icon name="plus" class="sm" />"Neues Projekt"</button>
                    <button class="primary" on:click=move |_| open.set(false)>"Fertig"</button>
                </div>
            </div>
        </div>
    }
}

#[component]
fn Editor(editing: RwSignal<Option<Edit>>, edit: Edit, other: Option<String>, changed: RwSignal<u32>) -> impl IntoView {
    let c = ctx();
    let (id, data) = edit;
    let owner = data.user_id;
    let date = RwSignal::new(data.date.clone());
    let start = RwSignal::new(format_clock(data.start));
    let end = RwSignal::new(data.end.map(format_clock).unwrap_or_default());
    let pause = RwSignal::new(data.pause.to_string());
    let note = RwSignal::new(data.note);
    let project = RwSignal::new(data.project_id);
    let busy = RwSignal::new(false);
    let close = move || editing.set(None);
    // Endet die Zeit nicht nach dem Beginn, ist der nächste Tag gemeint
    let input = move || {
        let start = parse_clock(&start.get())?;
        let end = end.get();
        let end = if end.is_empty() { None } else { Some(parse_clock(&end)?) };
        let pause = pause.get();
        Some(WorkTimeInput {
            user_id: owner,
            date: Some(date.get()).filter(|d| !d.is_empty())?,
            start,
            end: end.map(|e| if e <= start { e + DAY } else { e }),
            pause: if pause.trim().is_empty() { 0 } else { pause.trim().parse().ok()? },
            note: note.get(),
            project_id: project.get(),
        })
    };
    let hint = move || match input() {
        None => "Bitte Datum, Beginn und Pause ausfüllen.".to_string(),
        Some(i) => match i.minutes() {
            None => "Ohne Ende läuft die Zeit weiter.".into(),
            Some(m) if m <= 0 => "Die Pause muss kürzer sein als die Arbeitszeit.".into(),
            Some(m) if i.end.is_some_and(|e| e >= DAY) => format!("Arbeitszeit: {}, endet am nächsten Tag", hours(m)),
            Some(m) => format!("Arbeitszeit: {}", hours(m)),
        },
    };
    let done = move |r: Result<(), String>, msg: &'static str| match r {
        Ok(()) => {
            c.notify(msg, false);
            let _ = editing.try_set(None);
            let _ = changed.try_update(|n| *n += 1);
        }
        Err(e) => {
            c.notify(e, true);
            let _ = busy.try_set(false);
        }
    };
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let Some(i) = untrack(input) else { return };
        busy.set(true);
        spawn_local(async move {
            let r = match id {
                Some(id) => c.api.send_empty("PUT", &format!("/api/work-times/{id}"), Some(&i)).await,
                None => c.api.send::<_, i64>("POST", "/api/work-times", &i).await.map(|_| ()),
            };
            done(r, "Arbeitszeit gespeichert");
        });
    };
    let remove = move |id: i64| {
        dialog::confirm_then(dialog::confirm("Arbeitszeit löschen?", "Der Eintrag lässt sich nicht wiederherstellen.").ok("Löschen").danger(), move || {
            spawn_local(async move {
                done(c.api.send_empty::<()>("DELETE", &format!("/api/work-times/{id}"), None).await, "Arbeitszeit gelöscht");
            })
        });
    };
    let handle = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "Escape" && !dialog::is_open() {
            ev.prevent_default();
            close();
        }
    });
    on_cleanup(move || handle.remove());
    let field = move |label: &'static str, kind: &'static str, value: RwSignal<String>, required: bool| {
        view! {
            <label>{label}
                <input type=kind required=required min=(kind == "number").then_some("0") prop:value=move || value.get() on:input=move |ev| value.set(event_target_value(&ev)) />
            </label>
        }
    };
    view! {
        // Kein Schließen beim Klick daneben: Die Eingaben wären weg
        <div class="modal-bg dialog-bg">
            <form class="card modal dialog contract-editor" role="dialog" aria-modal="true" on:submit=submit>
                <div class="dialog-head">
                    <h3>{if id.is_some() { "Arbeitszeit bearbeiten" } else { "Arbeitszeit nachtragen" }}</h3>
                    <button type="button" class="icon" title="Schließen" on:click=move |_| close()><Icon name="x" /></button>
                </div>
                {other.map(|n| view! { <p class="muted small">{format!("Benutzer: {n}")}</p> })}
                <div class="contract-grid">
                    {field("Datum", "date", date, true)}
                    {field("Pause (Minuten)", "number", pause, false)}
                    {field("Beginn", "time", start, true)}
                    {field("Ende", "time", end, false)}
                </div>
                <Show when=move || !c.projects.with(Vec::is_empty)>
                    <label>"Projekt"<ProjectSelect value=project on_pick=Callback::new(move |p| project.set(p)) /></label>
                </Show>
                {field("Tätigkeit", "text", note, false)}
                <p class="muted small">{hint}</p>
                <div class="dialog-actions">
                    {id.map(|id| view! { <button type="button" class="danger work-delete" on:click=move |_| remove(id)><Icon name="trash" class="sm" />"Löschen"</button> })}
                    <button type="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button class="primary" type="submit" disabled=move || busy.get() || input().is_none()>"Speichern"</button>
                </div>
            </form>
        </div>
    }
}
