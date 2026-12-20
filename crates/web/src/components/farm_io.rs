// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Reiter „Import / Export“ im Bereich „Betrieb“: Schläge und Tiere aus
//! CSV- oder Excel-Dateien anderer Programme übernehmen (erst Vorschau, dann
//! Übernahme) und als CSV herunterladen.

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{FarmImport, FarmImportRow, FARM_ANIMAL, FARM_FIELD};

use crate::api::is_desktop;
use crate::icons::Icon;
use crate::state::{ctx, Ctx};

/// Höchstens so viele Zeilen der Vorschau auf einmal
const PREVIEW_LIMIT: usize = 300;

fn download(c: Ctx, kind: &'static str) {
    spawn_local(async move {
        match c.api.signed_link(&format!("/api/farm/export-link/{kind}")).await {
            Ok(url) if is_desktop() => crate::api::open_external(&url),
            Ok(url) => {
                let _ = window().location().assign(&url);
            }
            Err(e) => c.notify(e, true),
        }
    });
}

fn action_label(r: &FarmImportRow) -> (&'static str, &'static str) {
    match r.action.as_str() {
        "new" => ("neu", "farm-new"),
        "update" => ("ändern", "farm-update"),
        "same" => ("unverändert", "farm-same"),
        _ => ("Fehler", "farm-error"),
    }
}

#[component]
pub fn FarmExchange() -> impl IntoView {
    let c = ctx();
    let input = NodeRef::<leptos::html::Input>::new();
    let file_name = RwSignal::new(String::new());
    let kind = RwSignal::new(String::new());
    let preview = RwSignal::new(None::<FarmImport>);
    let busy = RwSignal::new(false);
    let show = RwSignal::new("changes");

    let file = move || input.get_untracked().and_then(|i| i.files()).and_then(|f| f.get(0));
    let run = move |apply: bool| {
        let Some(f) = file() else { return };
        let k = kind.get_untracked();
        busy.set(true);
        spawn_local(async move {
            let path = format!("/api/farm/import?kind={k}&apply={}", if apply { 1 } else { 0 });
            match c.api.post_file::<FarmImport>(&path, &f).await {
                Ok(r) if r.applied => {
                    let mut parts = Vec::new();
                    if r.created > 0 {
                        parts.push(format!("{} neu", r.created));
                    }
                    if r.updated > 0 {
                        parts.push(format!("{} geändert", r.updated));
                    }
                    let what = if r.kind == FARM_FIELD { "Schläge" } else { "Tiere" };
                    c.notify(format!("{what} übernommen: {}", if parts.is_empty() { "keine Änderungen".into() } else { parts.join(", ") }), false);
                    c.load_farm().await;
                    c.reload();
                    let tab = if r.kind == FARM_FIELD { "schlaege" } else { "tiere" };
                    let _ = preview.try_set(None);
                    let _ = file_name.try_set(String::new());
                    if let Some(i) = input.get_untracked() {
                        i.set_value("");
                    }
                    c.farm_tab.set(tab.into());
                }
                Ok(r) => {
                    // Art aus der Datei übernehmen, damit „Übernehmen“ dieselbe verwendet
                    if kind.get_untracked().is_empty() {
                        kind.set(r.kind.clone());
                    }
                    let _ = preview.try_set(Some(r));
                }
                Err(e) => {
                    let _ = preview.try_set(None);
                    c.notify(e, true);
                }
            }
            let _ = busy.try_set(false);
        });
    };
    let on_file = move |_| {
        let Some(f) = file() else { return };
        file_name.set(f.name());
        kind.set(String::new());
        show.set("changes");
        run(false);
    };
    let reset = move || {
        preview.set(None);
        file_name.set(String::new());
        kind.set(String::new());
        if let Some(i) = input.get_untracked() {
            i.set_value("");
        }
    };

    view! {
        <div class="dash-grid farm-exchange">
            <div class="card dash-card">
                <h3><Icon name="upload" />"Aus Datei übernehmen"</h3>
                <p class="muted small">
                    "CSV- oder Excel-Datei aus einem anderen Programm einlesen. Die Spalten werden an ihren Überschriften erkannt; "
                    "vor dem Speichern zeigt eine Vorschau, was neu angelegt und was geändert wird. "
                    "Vorhandene Tiere werden an der Ohrmarke erkannt, Schläge am Namen. Leere Zellen ändern nichts, "
                    "zugeordnete Dokumente bleiben erhalten."
                </p>
                <ul class="muted small farm-sources">
                    <li><strong>"HI-Tier"</strong>": Bestandsregister als CSV herunterladen (Ohrmarke/LOM, Geburtsdatum, Geschlecht, Rasse, Abgang)"</li>
                    <li><strong>"Agrarantrag"</strong>": Flächen- bzw. Schlagverzeichnis als CSV oder Excel (Schlag-Nr., Name, Feldblock/FLIK, Fläche, Kultur bzw. Nutzcode)"</li>
                    <li><strong>"Herden- und Ackerschlagprogramme"</strong>": deren CSV- bzw. Excel-Export"</li>
                    <li><strong>"Diese Anwendung"</strong>": die Dateien von „Herunterladen“ rechts, z. B. nach dem Bearbeiten in Excel"</li>
                </ul>
                <div class="button-row">
                    <input type="file" hidden node_ref=input accept=".csv,.txt,.tsv,.xlsx,.xls,.ods,text/csv" on:change=on_file />
                    <button class="primary" disabled=move || busy.get() on:click=move |_| if let Some(i) = input.get() { i.click(); }>
                        <Icon name="upload" class="sm" />"Datei wählen …"
                    </button>
                    <Show when=move || !file_name.with(String::is_empty)>
                        <span class="muted small ellipsis">{move || file_name.get()}</span>
                        <label class="small">"Enthält "
                            <select prop:value=move || kind.get() on:change=move |ev| { kind.set(event_target_value(&ev)); run(false); }>
                                <option value="">"automatisch erkennen"</option>
                                <option value=FARM_FIELD>"Schläge"</option>
                                <option value=FARM_ANIMAL>"Tiere"</option>
                            </select>
                        </label>
                    </Show>
                </div>
                <Show when=move || busy.get()>
                    <p class="muted small">"Lese Datei …"</p>
                </Show>
            </div>

            <div class="card dash-card">
                <h3><Icon name="download" />"Herunterladen"</h3>
                <p class="muted small">
                    "Alle Schläge bzw. Tiere (auch abgegebene) als CSV-Datei für Excel und andere Programme: "
                    "Semikolon als Trennzeichen, Dezimalkomma, Datum als TT.MM.JJJJ. "
                    "Die Datei lässt sich bearbeiten und links wieder einlesen."
                </p>
                <div class="button-row">
                    <button on:click=move |_| download(c, FARM_FIELD)><Icon name="sprout" class="sm" />"Schläge (CSV)"</button>
                    <button on:click=move |_| download(c, FARM_ANIMAL)><Icon name="paw" class="sm" />"Tiere (CSV)"</button>
                </div>
                <p class="muted small">
                    "Für eigene Anbindungen gibt es dieselben Daten als JSON unter "<code>"/api/farm"</code>
                    " sowie den Import unter "<code>"POST /api/farm/import"</code>"."
                </p>
            </div>
        </div>

        {move || preview.get().map(|r| {
            let what = if r.kind == FARM_FIELD { "Schläge" } else { "Tiere" };
            let changes = r.created + r.updated;
            let rows = r.rows.clone();
            let total = rows.len();
            let visible = move || {
                let filter = show.get();
                rows.iter().filter(|x| filter == "all" || x.action != "same").cloned().collect::<Vec<_>>()
            };
            view! {
                <div class="card farm-card farm-preview">
                    <div class="farm-table-head">
                        <h3>{format!("Vorschau: {what}")}<span class="muted small">{format!(" · {}", r.format)}</span></h3>
                        <div class="button-row">
                            <button class="primary" disabled=move || busy.get() || changes == 0 on:click=move |_| run(true)>
                                {if changes == 0 { "Nichts zu übernehmen".to_string() } else { format!("{changes} übernehmen") }}
                            </button>
                            <button on:click=move |_| reset()>"Abbrechen"</button>
                        </div>
                    </div>
                    <div class="chips">
                        <span class="chip farm-new">{format!("{} neu", r.created)}</span>
                        <span class="chip farm-update">{format!("{} geändert", r.updated)}</span>
                        <span class="chip farm-same">{format!("{} unverändert", r.unchanged)}</span>
                        {(r.failed > 0).then(|| view! { <span class="chip farm-error">{format!("{} mit Fehler (werden übersprungen)", r.failed)}</span> })}
                    </div>
                    <details class="small">
                        <summary>{format!("Erkannte Spalten ({})", r.columns.len())}</summary>
                        <ul class="muted">{r.columns.iter().map(|c| view! { <li>{c.clone()}</li> }).collect_view()}</ul>
                        {(!r.ignored.is_empty()).then(|| view! {
                            <p class="muted">"Nicht verwendet: "{r.ignored.join(", ")}</p>
                        })}
                    </details>
                    <div class="segmented small">
                        <button class:active=move || show.get() == "changes" on:click=move |_| show.set("changes")>"Änderungen und Fehler"</button>
                        <button class:active=move || show.get() == "all" on:click=move |_| show.set("all")>{format!("Alle Zeilen ({total})")}</button>
                    </div>
                    <div class="table-scroll">
                        <table class="farm-grid">
                            <thead><tr><th class="num">"Zeile"</th><th></th><th>"Name"</th><th class="opt">{if r.kind == FARM_FIELD { "Feldblock" } else { "Ohrmarke" }}</th><th>"Angaben"</th></tr></thead>
                            <tbody>
                                {move || {
                                    let v = visible();
                                    let more = v.len().saturating_sub(PREVIEW_LIMIT);
                                    view! {
                                        {v.into_iter().take(PREVIEW_LIMIT).map(|x| {
                                            let (label, class) = action_label(&x);
                                            view! {
                                                <tr>
                                                    <td class="num muted">{x.line}</td>
                                                    <td><span class=format!("chip {class}")>{label}</span></td>
                                                    <td class="ellipsis">{x.name.clone()}</td>
                                                    <td class="opt mono">{x.number.clone()}</td>
                                                    <td>
                                                        {x.details.clone()}
                                                        {(!x.message.is_empty()).then(|| view! { <div class=if x.action == "error" { "error-text small" } else { "muted small" }>{x.message.clone()}</div> })}
                                                    </td>
                                                </tr>
                                            }
                                        }).collect_view()}
                                        {(more > 0).then(|| view! { <tr><td colspan="5" class="muted small">{format!("… und {more} weitere Zeilen")}</td></tr> })}
                                    }
                                }}
                            </tbody>
                        </table>
                    </div>
                    <Show when={let empty = r.rows.iter().all(|x| x.action == "same"); move || empty && show.get() == "changes"}>
                        <p class="muted small">"Alles schon auf dem Stand der Datei."</p>
                    </Show>
                </div>
            }
        })}
    }
}
