// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Landwirtschaft: Schläge (Feldstücke) und Tiere. Dokumente lassen sich ihnen
//! zuordnen (Detailansicht, Mehrfachauswahl, Drag & Drop auf die Seitenleiste)
//! und die Liste danach filtern. Verwaltet werden sie im Bereich „Betrieb“
//! (Reiter Schläge und Tiere), ein- und ausschalten unter Einstellungen → Betrieb.

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{
    BulkUpdate, DocumentDetail, DocumentUpdate, FarmEnabled, FarmObject, FarmObjectInput, Features, FARM_ANIMAL,
    FARM_FIELD,
};

use crate::dialog;
use crate::icons::Icon;
use crate::state::{ctx, Ctx};

/// Ab so vielen Einträgen zeigt die Seitenleiste ein Suchfeld und nur die ersten
const SIDEBAR_LIMIT: usize = 8;

pub fn icon(kind: &str) -> &'static str {
    if kind == FARM_FIELD { "sprout" } else { "paw" }
}

fn plural(kind: &str) -> &'static str {
    if kind == FARM_FIELD { "Schläge" } else { "Tiere" }
}

/// Für Vergleiche: klein, ohne Umlaute und Leerzeichen
fn norm(s: &str) -> String {
    s.to_lowercase()
        .replace('ä', "a")
        .replace('ö', "o")
        .replace('ü', "u")
        .replace('ß', "ss")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

fn matches(o: &FarmObject, f: &str) -> bool {
    f.is_empty() || [&o.name, &o.number, &o.crop, &o.species].iter().any(|s| norm(s).contains(f))
}

/// Kurzinfo hinter dem Namen: Kultur und Fläche bzw. Tierart
pub(crate) fn details(o: &FarmObject) -> String {
    let mut parts = Vec::new();
    if o.is_field() {
        if !o.crop.is_empty() {
            parts.push(o.crop.clone());
        }
        if let Some(a) = o.area {
            parts.push(format!("{} ha", format_area(a)));
        }
    } else {
        if !o.species.is_empty() {
            parts.push(o.species.clone());
        }
        if !o.number.is_empty() && o.number != o.name {
            parts.push(o.number.clone());
        }
    }
    if o.archived {
        parts.push(if o.is_field() { "abgegeben".into() } else { "abgegangen".into() });
    }
    parts.join(" · ")
}

pub(crate) fn format_area(a: f64) -> String {
    let s = format!("{a:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.replace('.', ",")
}

fn parse_area(s: &str) -> Result<Option<f64>, String> {
    let s = s.trim().replace(',', ".");
    if s.is_empty() {
        return Ok(None);
    }
    s.parse::<f64>().map(Some).map_err(|_| "Fläche bitte als Zahl in Hektar angeben, z. B. 2,5".to_string())
}

fn toggle_filter(c: Ctx, id: i64) {
    c.farm_filter.update(|f| {
        if let Some(p) = f.iter().position(|x| *x == id) {
            f.remove(p);
        } else {
            f.push(id);
        }
    });
}

/// Dokumente einem Schlag bzw. Tier zuordnen
pub fn assign(c: Ctx, ids: Vec<i64>, object: i64) {
    if ids.is_empty() {
        return;
    }
    let n = ids.len();
    spawn_local(async move {
        let body = BulkUpdate { ids, add_farm: vec![object], ..Default::default() };
        match c.api.send_empty("POST", "/api/documents/bulk", Some(&body)).await {
            Ok(()) => {
                let what = if n == 1 { "1 Dokument".to_string() } else { format!("{n} Dokumente") };
                c.notify(format!("{what} „{}“ zugeordnet", c.farm_label(object)), false);
                c.checked.set(Default::default());
                c.load_farm().await;
                c.reload();
                c.detail_refresh.update(|n| *n += 1);
            }
            Err(e) => c.notify(e, true),
        }
    });
}

async fn create(c: Ctx, input: FarmObjectInput) -> Option<FarmObject> {
    match c.api.send::<_, FarmObject>("POST", "/api/farm", &input).await {
        Ok(o) => {
            c.farm.update(|v| v.push(o.clone()));
            Some(o)
        }
        Err(e) => {
            c.notify(e, true);
            None
        }
    }
}

/// Neuer Schlag bzw. neues Tier nur mit Namen (Einzelheiten im Bereich „Betrieb“)
async fn quick_create(c: Ctx, kind: &'static str, name: Option<String>) -> Option<FarmObject> {
    let (title, label) = if kind == FARM_FIELD {
        ("Neuer Schlag", "Name des Schlags, z. B. „Hinterm Hof“")
    } else {
        ("Neues Tier", "Name oder Ohrmarke")
    };
    let mut d = dialog::prompt(title, label).placeholder("Name").ok("Anlegen");
    if let Some(n) = name {
        d = d.value(n);
    }
    let name = d.ask_text().await?;
    create(c, FarmObjectInput { kind: kind.into(), name, ..Default::default() }).await
}

// ---------------------------------------------------------------------------
// Seitenleiste
// ---------------------------------------------------------------------------

/// Abschnitte „Schläge“ und „Tiere“ der Seitenleiste (nur wenn eingeschaltet)
#[component]
pub fn FarmSidebar() -> impl IntoView {
    let c = ctx();
    view! {
        <Show when=move || c.features.with(|f| f.farm)>
            <FarmList kind=FARM_FIELD />
            <FarmList kind=FARM_ANIMAL />
        </Show>
    }
}

#[component]
fn FarmList(kind: &'static str) -> impl IntoView {
    let c = ctx();
    let filter = RwSignal::new(String::new());
    let show_all = RwSignal::new(false);
    // Abgegebene nur, solange nach ihnen gefiltert wird
    let items = Memo::new(move |_| {
        let active = c.farm_filter.get();
        c.farm.with(|v| {
            v.iter().filter(|o| o.kind == kind && (!o.archived || active.contains(&o.id))).cloned().collect::<Vec<_>>()
        })
    });
    let visible = move || {
        let f = norm(filter.get().trim());
        let active = c.farm_filter.get();
        let list: Vec<FarmObject> = items.get().into_iter().filter(|o| matches(o, &f)).collect();
        if f.is_empty() && !show_all.get() && list.len() > SIDEBAR_LIMIT {
            // Gefilterte immer zeigen, dann die mit den meisten Dokumenten
            let mut list = list;
            list.sort_by_key(|o| (!active.contains(&o.id), -o.document_count));
            let mut top: Vec<FarmObject> = list.into_iter().take(SIDEBAR_LIMIT).collect();
            top.sort_by_key(|o| o.name.to_lowercase());
            top
        } else {
            list
        }
    };
    let hidden = move || {
        let n = items.with(Vec::len);
        (filter.with(String::is_empty) && !show_all.get() && n > SIDEBAR_LIMIT).then(|| n - SIDEBAR_LIMIT)
    };

    view! {
        <div class="section-head"><span>{plural(kind)}</span>
            <button class="icon" title=if kind == FARM_FIELD { "Neuer Schlag" } else { "Neues Tier" } on:click=move |_| {
                spawn_local(async move { let _ = quick_create(c, kind, None).await; });
            }><Icon name="plus" class="sm" /></button>
        </div>
        <Show when=move || items.with(|v| v.len() > SIDEBAR_LIMIT)>
            <div class="tree-search">
                <Icon name="search" class="sm" />
                <input type="search" spellcheck="false"
                    placeholder=if kind == FARM_FIELD { "Schlag suchen …" } else { "Tier oder Ohrmarke suchen …" }
                    prop:value=move || filter.get()
                    on:input=move |ev| filter.set(event_target_value(&ev))
                    on:keydown=move |ev| if ev.key() == "Escape" { ev.stop_propagation(); filter.set(String::new()); } />
            </div>
        </Show>
        <div class="farm-list">
            <For each=visible key=|o| (o.id, o.name.clone(), o.number.clone(), o.crop.clone(), o.species.clone(), o.document_count, o.archived) let:o>
                <FarmItem object=o />
            </For>
            {move || hidden().map(|n| view! {
                <button class="link small" on:click=move |_| show_all.set(true)>{format!("{n} weitere anzeigen")}</button>
            })}
            <Show when=move || show_all.get() && filter.with(String::is_empty)>
                <button class="link small" on:click=move |_| show_all.set(false)>"Weniger anzeigen"</button>
            </Show>
            <Show when=move || c.farm.with(|v| !v.iter().any(|o| o.kind == kind))>
                <p class="muted small">{if kind == FARM_FIELD {
                    "Noch keine Schläge. Dokumente wie Bodenproben oder Lieferscheine lassen sich einem Schlag zuordnen."
                } else {
                    "Noch keine Tiere. Dokumente wie Tierarztrechnungen oder Pässe lassen sich einem Tier zuordnen."
                }}</p>
            </Show>
        </div>
    }
}

#[component]
fn FarmItem(object: FarmObject) -> impl IntoView {
    let c = ctx();
    let id = object.id;
    let over = RwSignal::new(false);
    let has_docs = |ev: &web_sys::DragEvent| {
        ev.data_transfer().map(|d| d.types().includes(&crate::components::sidebar::DRAG_MIME.into(), 0)).unwrap_or(false)
    };
    let info = details(&object);
    view! {
        <div class="nav-item small farm-item" class:active=move || c.farm_filter.with(|f| f.contains(&id))
            class:drop-target=move || over.get() class:archived=object.archived
            title="Klicken: filtern · Dokumente hierher ziehen: zuordnen"
            on:click=move |_| toggle_filter(c, id)
            on:dragover=move |ev| if has_docs(&ev) { ev.prevent_default(); over.set(true); }
            on:dragleave=move |_| over.set(false)
            on:drop=move |ev| {
                over.set(false);
                let Some(dt) = ev.data_transfer() else { return };
                let Ok(data) = dt.get_data(crate::components::sidebar::DRAG_MIME) else { return };
                ev.prevent_default();
                assign(c, data.split(',').filter_map(|s| s.parse().ok()).collect(), id);
            }>
            <span class="label">
                <Icon name=icon(&object.kind) />
                <span class="ellipsis">{object.name.clone()}</span>
                {(!info.is_empty()).then(|| view! { <span class="muted ellipsis farm-info">{info.clone()}</span> })}
            </span>
            <span class="count">{object.document_count}</span>
        </div>
    }
}

/// Filter-Chips über der Liste
#[component]
pub fn FarmFilterChips() -> impl IntoView {
    let c = ctx();
    move || {
        c.farm_filter.get().into_iter().map(|id| {
            let kind = c.farm.with(|v| v.iter().find(|o| o.id == id).map(|o| o.kind.clone())).unwrap_or_default();
            view! {
                <span class="chip removable farm" on:click=move |_| c.farm_filter.update(|f| f.retain(|x| *x != id))>
                    <Icon name=icon(&kind) class="sm" />{move || c.farm.with(|_| c.farm_label(id))}<Icon name="x" class="sm" />
                </span>
            }
        }).collect_view()
    }
}

/// Chips in einer Zeile der Dokumentliste
#[component]
pub fn FarmRowChips(ids: Vec<i64>) -> impl IntoView {
    let c = ctx();
    ids.into_iter().map(|id| {
        let object = move || c.farm.with(|v| v.iter().find(|o| o.id == id).cloned());
        view! {
            {move || object().map(|o| view! {
                <span class="chip farm" title=details(&o)
                    on:click=move |ev| {
                        ev.stop_propagation();
                        c.farm_filter.update(|f| if !f.contains(&id) { f.push(id) });
                    }>
                    <Icon name=icon(&o.kind) class="sm" />{o.name.clone()}
                </span>
            })}
        }
    }).collect_view()
}

/// Auswahl in der Leiste der Mehrfachauswahl
#[component]
pub fn FarmBulkSelect(#[prop(into)] ids: Callback<(), Vec<i64>>) -> impl IntoView {
    let c = ctx();
    view! {
        <Show when=move || c.features.with(|f| f.farm) && c.farm.with(|v| !v.is_empty())>
            <select on:change=move |ev| {
                if let Ok(o) = event_target_value(&ev).parse::<i64>() {
                    assign(c, ids.run(()), o);
                }
            }>
                <option value="" selected>"Schlag / Tier zuordnen …"</option>
                {move || {
                    let all = c.farm.get();
                    [FARM_FIELD, FARM_ANIMAL].into_iter().map(|kind| {
                        let opts: Vec<_> = all.iter().filter(|o| o.kind == kind && !o.archived).cloned().collect();
                        (!opts.is_empty()).then(|| view! {
                            <optgroup label=plural(kind)>
                                {opts.into_iter().map(|o| view! { <option value=o.id.to_string()>{o.label()}</option> }).collect_view()}
                            </optgroup>
                        })
                    }).collect_view()
                }}
            </select>
        </Show>
    }
}

// ---------------------------------------------------------------------------
// Detailansicht
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
pub(crate) enum Pick {
    One(i64),
    Several(usize),
    None,
}

/// Eingabe in der Detailansicht auflösen: genau passender Name, Ohrmarke bzw.
/// Feldblock (auch ohne Leerzeichen), sonst ein eindeutiger Teil davon
pub(crate) fn pick(objects: &[FarmObject], text: &str) -> Pick {
    let f = norm(text);
    if f.is_empty() {
        return Pick::None;
    }
    if let Some(o) = objects
        .iter()
        .find(|o| o.label() == text.trim() || norm(&o.name) == f || (!o.number.is_empty() && norm(&o.number) == f))
    {
        return Pick::One(o.id);
    }
    let partial: Vec<i64> = objects.iter().filter(|o| !o.archived && matches(o, &f)).map(|o| o.id).collect();
    match partial.len() {
        0 => Pick::None,
        1 => Pick::One(partial[0]),
        n => Pick::Several(n),
    }
}

/// Zugeordnete Schläge und Tiere eines Dokuments
#[component]
pub fn FarmEditor(id: i64, detail: RwSignal<Option<DocumentDetail>>) -> impl IntoView {
    let c = ctx();
    let input = RwSignal::new(String::new());
    let assigned = move || detail.with(|d| d.as_ref().map(|d| d.summary.farm_ids.clone()).unwrap_or_default());
    let assigned_now = move || detail.with_untracked(|d| d.as_ref().map(|d| d.summary.farm_ids.clone()).unwrap_or_default());
    let set = move |ids: Vec<i64>| {
        crate::components::detail::save(c, id, DocumentUpdate { farm_ids: Some(ids), ..Default::default() }, detail);
        spawn_local(async move { c.load_farm().await });
    };
    let add = move |object: i64| {
        let mut ids = assigned_now();
        if !ids.contains(&object) {
            ids.push(object);
            set(ids);
        }
    };
    // Eingabe auswerten: vorhandener Name/Nummer, sonst anlegen (Art wird erfragt)
    let submit = move || {
        let text = input.get_untracked().trim().to_string();
        if text.is_empty() {
            return;
        }
        match pick(&c.farm.get_untracked(), &text) {
            Pick::One(o) => {
                input.set(String::new());
                add(o);
                return;
            }
            Pick::Several(n) => {
                c.notify(format!("{n} Schläge bzw. Tiere passen zu „{text}“ – bitte genauer eingeben oder aus der Liste wählen"), true);
                return;
            }
            Pick::None => input.set(String::new()),
        }
        spawn_local(async move {
            let Some(a) = dialog::menu(
                format!("„{text}“ anlegen"),
                vec![dialog::choice(FARM_FIELD, "Als Schlag", "sprout"), dialog::choice(FARM_ANIMAL, "Als Tier", "paw")],
            )
            .ask()
            .await
            else {
                return;
            };
            let kind = match a.value.as_str() {
                FARM_FIELD => FARM_FIELD,
                FARM_ANIMAL => FARM_ANIMAL,
                _ => return,
            };
            if let Some(o) = create(c, FarmObjectInput { kind: kind.into(), name: text, ..Default::default() }).await {
                add(o.id);
            }
        });
    };

    view! {
        <Show when=move || c.features.with(|f| f.farm) || !assigned().is_empty()>
            <div class="field-label">"Schläge und Tiere"</div>
            <div class="chips">
                {move || assigned().into_iter().map(|oid| {
                    let o = c.farm.with(|v| v.iter().find(|o| o.id == oid).cloned());
                    let (kind, label, info) = o.map(|o| (o.kind.clone(), o.label(), details(&o))).unwrap_or_default();
                    view! {
                        <span class="chip farm removable" title=format!("{info} · Entfernen") on:click=move |_| {
                            let mut ids = assigned_now();
                            ids.retain(|x| *x != oid);
                            set(ids);
                        }><Icon name=icon(&kind) class="sm" />{label}<Icon name="x" class="sm" /></span>
                    }
                }).collect_view()}
                <input class="tag-input" list="farm-suggestions" placeholder="+ Schlag / Tier"
                    prop:value=move || input.get()
                    on:input=move |ev| input.set(event_target_value(&ev))
                    on:keydown=move |ev| if ev.key() == "Enter" {
                        // Sonst bestätigt dieselbe Taste gleich die Rückfrage „anlegen?“
                        ev.prevent_default();
                        ev.stop_propagation();
                        submit();
                    }
                    on:change=move |_| submit() />
                <datalist id="farm-suggestions">
                    {move || c.farm.get().into_iter().filter(|o| !o.archived).map(|o| view! {
                        <option value=o.label()>{if o.is_field() { "Schlag" } else { "Tier" }}</option>
                    }).collect_view()}
                </datalist>
            </div>
        </Show>
    }
}

// ---------------------------------------------------------------------------
// Einstellungen → Betrieb
// ---------------------------------------------------------------------------

/// Nur der Schalter; verwaltet werden Schläge und Tiere im Bereich „Betrieb“
#[component]
pub fn FarmSection() -> impl IntoView {
    let c = ctx();
    let enabled = move || c.features.with(|f| f.farm);
    let set_enabled = move |on: bool| {
        spawn_local(async move {
            match c.api.send::<_, FarmEnabled>("PUT", "/api/farm/enabled", &FarmEnabled { enabled: on }).await {
                Ok(r) => {
                    c.features.update(|f: &mut Features| f.farm = r.enabled);
                    if r.enabled {
                        c.load_farm().await;
                    } else {
                        c.farm_filter.set(Vec::new());
                        if c.farm_dashboard.get_untracked() {
                            c.farm_dashboard.set(false);
                        }
                    }
                }
                Err(e) => c.notify(e, true),
            }
        });
    };

    view! {
        <h3>"Betrieb: Schläge und Tiere"</h3>
        <p class="muted small">
            "Für landwirtschaftliche Betriebe: Dokumente lassen sich Schlägen (Feldstücken) und Tieren zuordnen – "
            "z. B. Bodenproben, Lieferscheine für Saatgut und Dünger, Tierarztrechnungen oder Rinderpässe. "
            "In der Navigation erscheint dann der Bereich „Betrieb“ mit Übersicht, Schlägen, Tieren sowie Import und Export; "
            "in der Seitenleiste lassen sich Dokumente nach Schlägen und Tieren filtern und dorthin ziehen. "
            "Die Suche findet Dokumente auch über Name und Nummer (Ohrmarke, Feldblock). "
            "Die Übersicht zeigt außerdem Wettervorhersage und Nachrichten; Ort und Quellen werden dort eingestellt."
        </p>
        <label class="check">
            <input type="checkbox" prop:checked=enabled on:change=move |ev| set_enabled(event_target_checked(&ev)) />
            "Schläge und Tiere verwenden"
        </label>
        <Show when=enabled>
            <div class="button-row">
                <button on:click=move |_| c.open_farm("schlaege")><Icon name="sprout" class="sm" />"Schläge verwalten"</button>
                <button on:click=move |_| c.open_farm("tiere")><Icon name="paw" class="sm" />"Tiere verwalten"</button>
                <button on:click=move |_| c.open_farm("austausch")><Icon name="exchange" class="sm" />"Import / Export"</button>
            </div>
        </Show>
    }
}

// ---------------------------------------------------------------------------
// Bereich „Betrieb“: Reiter „Schläge“ und „Tiere“
// ---------------------------------------------------------------------------

/// Spalte, nach der die Tabelle sortiert ist
#[derive(Clone, Copy, PartialEq)]
enum SortBy {
    Name,
    Number,
    /// Schlag: Fläche; Tier: Tierart
    Third,
    /// Schlag: Kultur; Tier: Geschlecht
    Fourth,
    Birth,
    Docs,
}

fn sort_rows(rows: &mut [FarmObject], by: SortBy, desc: bool) {
    rows.sort_by(|a, b| {
        let ord = match by {
            SortBy::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortBy::Number => norm(&a.number).cmp(&norm(&b.number)),
            SortBy::Third if a.is_field() => a.area.unwrap_or(-1.0).total_cmp(&b.area.unwrap_or(-1.0)),
            SortBy::Third => a.species.to_lowercase().cmp(&b.species.to_lowercase()),
            SortBy::Fourth if a.is_field() => a.crop.to_lowercase().cmp(&b.crop.to_lowercase()),
            SortBy::Fourth => a.sex.cmp(&b.sex),
            SortBy::Birth => a.birth_date.cmp(&b.birth_date),
            SortBy::Docs => a.document_count.cmp(&b.document_count),
        };
        let ord = ord.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        if desc { ord.reverse() } else { ord }
    });
}

/// Alle Schläge bzw. Tiere als Tabelle: suchen, sortieren, anlegen, bearbeiten
#[component]
pub fn FarmTable(kind: &'static str) -> impl IntoView {
    let c = ctx();
    spawn_local(async move { c.load_farm().await });
    let field = kind == FARM_FIELD;
    let editing = RwSignal::new(None::<i64>);
    let show_archived = RwSignal::new(false);
    let filter = RwSignal::new(String::new());
    let sort = RwSignal::new((SortBy::Name, false));
    let all = Memo::new(move |_| c.farm.with(|v| v.iter().filter(|o| o.kind == kind).cloned().collect::<Vec<_>>()));
    let archived_count = move || all.with(|v| v.iter().filter(|o| o.archived).count());
    let has_archived = move || archived_count() > 0;
    let rows = Memo::new(move |_| {
        let f = norm(filter.get().trim());
        let arch = show_archived.get();
        let mut rows: Vec<FarmObject> = all.get().into_iter().filter(|o| (arch || !o.archived) && matches(o, &f)).collect();
        let (by, desc) = sort.get();
        sort_rows(&mut rows, by, desc);
        rows
    });
    let active = move || all.with(|v| v.iter().filter(|o| !o.archived).count());
    let total_area = move || all.with(|v| v.iter().filter(|o| !o.archived).filter_map(|o| o.area).sum::<f64>());
    let cols = if field { 6 } else { 7 };

    let th = move |label: &'static str, by: SortBy, class: &'static str| {
        view! {
            <th class=class>
                <button class="link th-sort" class:active=move || sort.get().0 == by
                    on:click=move |_| sort.update(|s| *s = if s.0 == by { (by, !s.1) } else { (by, by == SortBy::Docs) })>
                    {label}
                    <span class="sort-mark">{move || match sort.get() { (b, false) if b == by => "▲", (b, true) if b == by => "▼", _ => "" }}</span>
                </button>
            </th>
        }
    };

    view! {
        <div class="card farm-card">
            <div class="farm-table-head">
                <h3><Icon name=icon(kind) />{plural(kind)}
                    <span class="muted small">{move || {
                        let area = total_area();
                        if field && area > 0.0 { format!(" {} · {} ha", active(), format_area(area)) } else { format!(" {}", active()) }
                    }}</span>
                </h3>
                <div class="tree-search farm-search">
                    <Icon name="search" class="sm" />
                    <input type="search" spellcheck="false"
                        placeholder=if field { "Name, Feldblock, Kultur …" } else { "Name, Ohrmarke, Tierart …" }
                        prop:value=move || filter.get() on:input=move |ev| filter.set(event_target_value(&ev))
                        on:keydown=move |ev| if ev.key() == "Escape" { ev.stop_propagation(); filter.set(String::new()); } />
                </div>
                <button class="primary" on:click=move |_| editing.set(Some(0))><Icon name="plus" class="sm" />
                    <span class="btn-text">{if field { "Neuer Schlag" } else { "Neues Tier" }}</span></button>
            </div>
            <Show when=move || editing.get() == Some(0)>
                <FarmForm kind=kind object=None editing=editing />
            </Show>
            <Show when=move || !all.with(Vec::is_empty)
                fallback=move || view! {
                    <Show when=move || editing.get() != Some(0)>
                        <p class="muted small">
                            {if field { "Noch keine Schläge. " } else { "Noch keine Tiere. " }}
                            "Mit „"{if field { "Neuer Schlag" } else { "Neues Tier" }}"“ anlegen oder unter "
                            <button class="link" on:click=move |_| c.farm_tab.set("austausch".into())>"Import / Export"</button>
                            {if field { " aus dem Flächenverzeichnis übernehmen." } else { " aus HI-Tier oder dem Herdenprogramm übernehmen." }}
                        </p>
                    </Show>
                }>
                <div class="table-scroll">
                    <table class="farm-grid">
                        <thead><tr>
                            {th("Name", SortBy::Name, "")}
                            {th(if field { "Feldblock" } else { "Ohrmarke" }, SortBy::Number, "opt")}
                            {if field {
                                view! { {th("Fläche", SortBy::Third, "num")}{th("Kultur", SortBy::Fourth, "")} }.into_any()
                            } else {
                                view! { {th("Tierart", SortBy::Third, "")}{th("Geschl.", SortBy::Fourth, "opt")}{th("Geboren", SortBy::Birth, "opt")} }.into_any()
                            }}
                            {th("Dok.", SortBy::Docs, "num")}
                            <th></th>
                        </tr></thead>
                        <tbody>
                            {move || rows.get().into_iter().map(|o| {
                                let oid = o.id;
                                let o2 = o.clone();
                                let open = move || editing.get() == Some(oid);
                                let toggle = move |_| editing.update(|e| *e = if *e == Some(oid) { None } else { Some(oid) });
                                view! {
                                    <tr class="farm-grid-row" class:archived=o.archived class:open=open on:click=toggle>
                                        <td class="ellipsis"><Icon name=icon(&o.kind) class="sm" />" "{o.name.clone()}
                                            {o.archived.then(|| view! { <span class="muted small">{if field { " abgegeben" } else { " abgegangen" }}</span> })}
                                        </td>
                                        <td class="opt mono">{o.number.clone()}</td>
                                        {if field {
                                            view! {
                                                <td class="num">{o.area.map(|a| format!("{} ha", format_area(a))).unwrap_or_default()}</td>
                                                <td>{o.crop.clone()}</td>
                                            }.into_any()
                                        } else {
                                            view! {
                                                <td>{o.species.clone()}</td>
                                                <td class="opt">{o.sex.clone()}</td>
                                                <td class="opt">{o.birth_date.as_deref().map(crate::util::format_date).unwrap_or_default()}</td>
                                            }.into_any()
                                        }}
                                        <td class="num">
                                            <button class="link small" title="Dokumente anzeigen" on:click=move |ev| {
                                                ev.stop_propagation();
                                                c.farm_filter.set(vec![oid]);
                                                c.dashboard.set(false);
                                            }>{o.document_count}</button>
                                        </td>
                                        <td class="num"><Icon name="pencil" class="sm" /></td>
                                    </tr>
                                    <Show when=open>
                                        <tr class="farm-grid-edit"><td colspan=cols>
                                            <FarmForm kind=kind object=Some(o2.clone()) editing=editing />
                                        </td></tr>
                                    </Show>
                                }
                            }).collect_view()}
                        </tbody>
                    </table>
                </div>
                <Show when=move || rows.with(Vec::is_empty)>
                    <p class="muted small">"Nichts gefunden."</p>
                </Show>
            </Show>
            <Show when=has_archived>
                <label class="check small">
                    <input type="checkbox" prop:checked=move || show_archived.get() on:change=move |ev| show_archived.set(event_target_checked(&ev)) />
                    {move || format!("{} anzeigen ({})", if field { "Abgegebene" } else { "Abgegangene" }, archived_count())}
                </label>
            </Show>
        </div>
    }
}

/// Formular zum Anlegen (`object = None`) oder Bearbeiten. `editing` gehört
/// der Liste: Nach dem Speichern baut sie ihre Zeilen neu auf und das Formular
/// verschwindet, bevor die Antwort ganz verarbeitet ist.
#[component]
fn FarmForm(kind: &'static str, object: Option<FarmObject>, editing: RwSignal<Option<i64>>) -> impl IntoView {
    let on_done = move || editing.set(None);
    let c = ctx();
    let id = object.as_ref().map(|o| o.id);
    let doc_count = object.as_ref().map(|o| o.document_count).unwrap_or(0);
    let init = object.as_ref().map(FarmObjectInput::from).unwrap_or(FarmObjectInput { kind: kind.into(), ..Default::default() });
    let name = RwSignal::new(init.name.clone());
    let number = RwSignal::new(init.number.clone());
    let area = RwSignal::new(init.area.map(format_area).unwrap_or_default());
    let crop = RwSignal::new(init.crop.clone());
    let species = RwSignal::new(init.species.clone());
    let sex = RwSignal::new(init.sex.clone());
    let birth = RwSignal::new(init.birth_date.clone().unwrap_or_default());
    let note = RwSignal::new(init.note.clone());
    let archived = RwSignal::new(init.archived);
    let busy = RwSignal::new(false);
    let field = kind == FARM_FIELD;

    let save = move || {
        let area = match parse_area(&area.get_untracked()) {
            Ok(a) => a,
            Err(e) => {
                c.notify(e, true);
                return;
            }
        };
        let input = FarmObjectInput {
            kind: kind.into(),
            name: name.get_untracked(),
            number: number.get_untracked(),
            area,
            crop: crop.get_untracked(),
            species: species.get_untracked(),
            sex: sex.get_untracked(),
            birth_date: Some(birth.get_untracked()),
            note: note.get_untracked(),
            archived: archived.get_untracked(),
        };
        busy.set(true);
        spawn_local(async move {
            let ok = match id {
                None => create(c, input).await.is_some(),
                Some(id) => match c.api.send::<_, FarmObject>("PATCH", &format!("/api/farm/{id}"), &input).await {
                    Ok(o) => {
                        c.farm.update(|v| if let Some(x) = v.iter_mut().find(|x| x.id == id) { *x = o });
                        c.reload();
                        true
                    }
                    Err(e) => {
                        c.notify(e, true);
                        false
                    }
                },
            };
            let _ = busy.try_set(false);
            if ok {
                on_done();
            }
        });
    };
    let delete = move || {
        let Some(id) = id else { return };
        let label = name.get_untracked();
        spawn_local(async move {
            let text = match doc_count {
                0 => String::new(),
                1 => "1 Dokument ist zugeordnet; es bleibt erhalten und verliert nur die Zuordnung.".into(),
                n => format!("{n} Dokumente sind zugeordnet; sie bleiben erhalten und verlieren nur die Zuordnung."),
            };
            if !dialog::confirm(format!("„{label}“ löschen?"), text).ok("Löschen").danger().ask_ok().await {
                return;
            }
            match c.api.send_empty::<()>("DELETE", &format!("/api/farm/{id}"), None).await {
                Ok(()) => {
                    c.farm.update(|v| v.retain(|o| o.id != id));
                    c.farm_filter.update(|f| f.retain(|x| *x != id));
                    c.reload();
                    on_done();
                }
                Err(e) => c.notify(e, true),
            }
        });
    };

    view! {
        <form class="farm-form" on:submit=move |ev| { ev.prevent_default(); save(); }>
            <div class="farm-form-grid">
                <label>"Name"
                    <input type="text" required=field prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))
                        placeholder=if field { "z. B. Hinterm Hof" } else { "z. B. Berta" } />
                </label>
                <label>{if field { "Feldblock / FLIK" } else { "Ohrmarke" }}
                    <input type="text" prop:value=move || number.get() on:input=move |ev| number.set(event_target_value(&ev))
                        placeholder=if field { "z. B. DENWLI0512345678" } else { "z. B. DE 01 234 56789" } />
                </label>
                {if field {
                    view! {
                        <label>"Fläche (ha)"
                            <input type="text" inputmode="decimal" prop:value=move || area.get() on:input=move |ev| area.set(event_target_value(&ev)) placeholder="z. B. 2,5" />
                        </label>
                        <label>"Kultur"
                            <input type="text" prop:value=move || crop.get() on:input=move |ev| crop.set(event_target_value(&ev)) placeholder="z. B. Winterweizen" />
                        </label>
                    }.into_any()
                } else {
                    view! {
                        <label>"Tierart / Rasse"
                            <input type="text" prop:value=move || species.get() on:input=move |ev| species.set(event_target_value(&ev)) placeholder="z. B. Rind, Fleckvieh" />
                        </label>
                        <label>"Geschlecht"
                            <select prop:value=move || sex.get() on:change=move |ev| sex.set(event_target_value(&ev))>
                                <option value="">"–"</option>
                                <option value="weiblich">"weiblich"</option>
                                <option value="männlich">"männlich"</option>
                                <option value="kastriert">"kastriert"</option>
                            </select>
                        </label>
                        <label>"Geburtsdatum"
                            <input type="date" prop:value=move || birth.get() on:input=move |ev| birth.set(event_target_value(&ev)) />
                        </label>
                    }.into_any()
                }}
            </div>
            <label>"Notiz"
                <textarea rows="2" prop:value=move || note.get() on:input=move |ev| note.set(event_target_value(&ev))></textarea>
            </label>
            {id.is_some().then(|| view! {
                <label class="check small">
                    <input type="checkbox" prop:checked=move || archived.get() on:change=move |ev| archived.set(event_target_checked(&ev)) />
                    {if field { "Abgegeben (bleibt mit seinen Dokumenten erhalten, erscheint aber nicht mehr in der Seitenleiste)" }
                     else { "Abgegangen – verkauft, verendet, geschlachtet (bleibt mit seinen Dokumenten erhalten)" }}
                </label>
            })}
            {id.map(|id| view! { <crate::components::todos::TodoSection farm=id /> })}
            <div class="button-row">
                <button type="submit" class="primary" disabled=move || busy.get()>{if id.is_some() { "Speichern" } else { "Anlegen" }}</button>
                <button type="button" on:click=move |_| on_done()>"Abbrechen"</button>
                {id.is_some().then(|| view! { <button type="button" class="danger" on:click=move |_| delete()>"Löschen"</button> })}
            </div>
        </form>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn area_round_trip() {
        assert_eq!(format_area(2.5), "2,5");
        assert_eq!(format_area(3.0), "3");
        assert_eq!(format_area(0.126), "0,13");
        assert_eq!(format_area(10.0), "10");
        assert_eq!(parse_area(" 2,5 "), Ok(Some(2.5)));
        assert_eq!(parse_area(""), Ok(None));
        assert!(parse_area("zwei").is_err());
    }

    #[test]
    fn pick_exact_then_unique_part() {
        let obj = |id, name: &str, number: &str| FarmObject { id, name: name.into(), number: number.into(), ..Default::default() };
        let all = vec![obj(1, "Berta", "DE 01 234 56789"), obj(2, "Bella", "DE 01 234 11111"), obj(3, "Hinterm Hof", "")];
        assert_eq!(pick(&all, "berta"), Pick::One(1));
        assert_eq!(pick(&all, "Berta (DE 01 234 56789)"), Pick::One(1));
        assert_eq!(pick(&all, "DE0123456789"), Pick::One(1));
        assert_eq!(pick(&all, "56789"), Pick::One(1));
        assert_eq!(pick(&all, "hinterm"), Pick::One(3));
        assert_eq!(pick(&all, "DE01234"), Pick::Several(2));
        assert_eq!(pick(&all, "Kalb"), Pick::None);
    }

    #[test]
    fn search_ignores_spaces_and_umlauts() {
        let o = FarmObject { name: "Große Wiese".into(), number: "DE 01 234".into(), ..Default::default() };
        assert!(matches(&o, &norm("grosse")));
        assert!(matches(&o, &norm("de01234")));
        assert!(!matches(&o, &norm("acker")));
    }
}
