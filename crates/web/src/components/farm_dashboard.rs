// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Bereich „Betrieb“ (`#/betrieb`) mit den Reitern Übersicht, Schläge, Tiere
//! und Import/Export. Die Übersicht zeigt Flächen je Kultur, Tierbestand,
//! Schläge und Tiere ohne Dokumente, zuletzt zugeordnete und neue, noch nicht
//! zugeordnete Dokumente, dazu Wetter und Nachrichten ([`super::farm_info`]). Fest aufgebaut; jede Karte ist eine eigene
//! Komponente.

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{DocumentBrief, FarmDashboard, FarmDocument, FarmObject, FARM_ANIMAL, FARM_FIELD};

use crate::components::farm::{details, format_area, icon};
use crate::icons::{Icon, KindIcon};
use crate::state::{ctx, Ctx};
use crate::util::format_ts;

/// Liste nach einem Schlag bzw. Tier filtern (Übersicht schließen)
fn show_object(c: Ctx, id: i64) {
    c.collection.set(None);
    c.tag_filter.set(Vec::new());
    c.kind.set(String::new());
    c.unfiled.set(false);
    c.query.set(String::new());
    c.farm_filter.set(vec![id]);
    c.dashboard.set(false);
}

fn or_unknown(s: &str) -> String {
    if s.trim().is_empty() { "Ohne Angabe".into() } else { s.to_string() }
}

/// Bereich „Betrieb“ (`#/betrieb/…`): Übersicht, Schläge, Tiere sowie
/// Import und Export – jeweils ein Reiter.
#[component]
pub fn FarmDashboardView() -> impl IntoView {
    let c = ctx();
    let enabled = move || c.features.with(|f| f.farm);
    let tab = move || c.farm_tab.get();
    // Reiter; `kind`: dahinter die Zahl der aktiven Schläge bzw. Tiere
    let tab_button = move |id: &'static str, label: &'static str, icon_name: &'static str, kind: Option<&'static str>| {
        let count = move |kind: &'static str| c.farm.with(|v| v.iter().filter(|o| o.kind == kind && !o.archived).count());
        view! {
            <button role="tab" class:active=move || c.farm_tab.get() == id on:click=move |_| c.farm_tab.set(id.to_string())>
                <Icon name=icon_name class="sm" />{label}
                {kind.map(|k| view! { <span class="tab-count">{move || count(k)}</span> })}
            </button>
        }
    };

    view! {
        <div class="dashboard farm-area">
            <div class="dashboard-head">
                <button class="icon mobile-only" title="Sammlungen und Filter" aria-label="Sammlungen und Filter"
                    on:click=move |_| c.sidebar_open.set(true)>
                    <Icon name="menu" />
                </button>
                <button class="icon mobile-only" title="Zu den Dokumenten" aria-label="Zu den Dokumenten"
                    on:click=move |_| c.dashboard.set(false)>
                    <Icon name="search" />
                </button>
                <h2>"Betrieb"</h2>
                <button on:click=move |_| { c.reload(); c.load_meta(); } title="Aktualisieren">
                    <Icon name="history" /><span class="btn-text">"Aktualisieren"</span>
                </button>
            </div>
            <Show when=enabled fallback=move || view! {
                <div class="card dash-card">
                    <h3>"Schläge und Tiere sind ausgeschaltet"</h3>
                    <p class="muted small">"Einschalten unter Einstellungen → Betrieb. Danach lassen sich hier Schläge und Tiere anlegen, "
                        "aus anderen Programmen übernehmen und ihre Dokumente überblicken."</p>
                    <div class="button-row">
                        <button on:click=move |_| c.show_settings.set(true)><Icon name="settings" class="sm" />"Einstellungen öffnen"</button>
                    </div>
                </div>
            }>
                <div class="tabs farm-tabs" role="tablist">
                    {tab_button("", "Übersicht", "dashboard", None)}
                    {tab_button("schlaege", "Schläge", "sprout", Some(FARM_FIELD))}
                    {tab_button("tiere", "Tiere", "paw", Some(FARM_ANIMAL))}
                    {tab_button("austausch", "Import / Export", "exchange", None)}
                </div>
                {move || match tab().as_str() {
                    "schlaege" => view! { <crate::components::farm::FarmTable kind=FARM_FIELD /> }.into_any(),
                    "tiere" => view! { <crate::components::farm::FarmTable kind=FARM_ANIMAL /> }.into_any(),
                    "austausch" => view! { <crate::components::farm_io::FarmExchange /> }.into_any(),
                    _ => view! { <FarmOverview /> }.into_any(),
                }}
            </Show>
        </div>
    }
}

/// Reiter „Übersicht“: Flächen, Tierbestand, Lücken und neue Dokumente
#[component]
fn FarmOverview() -> impl IntoView {
    let c = ctx();
    let data = RwSignal::new(None::<Result<FarmDashboard, String>>);
    // Neu laden, wenn sich Dokumente oder Schläge/Tiere ändern (z. B. Zuordnung in der Detailansicht)
    Effect::new(move |_| {
        c.refresh.track();
        c.farm.track();
        spawn_local(async move {
            let r = c.api.get::<FarmDashboard>("/api/farm/dashboard").await;
            let _ = data.try_set(Some(r));
        });
    });

    // Stand des täglichen HI-Tier-Abrufs
    let hit_line = move || {
        c.hit.with(|h| {
            let h = h.as_ref().filter(|h| h.auto)?;
            let at = h.auto_last_run?;
            Some((crate::util::format_ts(at), h.auto_error.clone(), h.auto_result.clone()))
        })
    };

    view! {
        {move || hit_line().map(|(at, err, res)| view! {
            <p class="small hit-auto-status farm-hit-line">
                <Icon name="paw" class="sm" />
                {format!("HI-Tier täglich: zuletzt {at}")}
                {if err.is_empty() {
                    view! { <span class="muted">{format!(" – {res}")}</span> }.into_any()
                } else {
                    view! { <span class="error-text">{format!(" – fehlgeschlagen: {}", err.trim_start_matches("HI-Tier: "))}</span> }.into_any()
                }}
                <button class="link small" on:click=move |_| c.farm_tab.set("austausch".into())>"Einstellungen"</button>
            </p>
        })}
        <crate::components::farm_info::WeatherCard />
        {move || match data.get() {
            None => view! { <p class="muted">"Lade…"</p> }.into_any(),
            Some(Err(e)) => view! { <p class="error-text">{e}</p> }.into_any(),
            Some(Ok(d)) if d.fields == 0 && d.animals == 0 && d.archived_fields == 0 && d.archived_animals == 0 => view! {
                <div class="card dash-card">
                    <h3>"Noch keine Schläge und Tiere"</h3>
                    <p class="muted small">
                        "Lege sie in den Reitern „Schläge“ und „Tiere“ an oder übernimm sie aus einer Datei – "
                        "z. B. dem Bestandsregister aus HI-Tier oder dem Flächenverzeichnis aus dem Agrarantrag. "
                        "Danach zeigt diese Übersicht Flächen, Tierbestand und Dokumente."
                    </p>
                    <div class="button-row">
                        <button on:click=move |_| c.farm_tab.set("schlaege".into())><Icon name="sprout" class="sm" />"Schläge anlegen"</button>
                        <button on:click=move |_| c.farm_tab.set("tiere".into())><Icon name="paw" class="sm" />"Tiere anlegen"</button>
                        <button on:click=move |_| c.farm_tab.set("austausch".into())><Icon name="exchange" class="sm" />"Aus Datei übernehmen"</button>
                    </div>
                </div>
            }.into_any(),
            Some(Ok(d)) => view! {
                <Tiles d=d.clone() />
                <div class="dash-grid">
                    <CropsCard d=d.clone() />
                    <AnimalsCard d=d.clone() />
                    <WithoutDocsCard d=d.clone() />
                    <RecentCard docs=d.recent.clone() />
                    <UnassignedCard docs=d.unassigned.clone() count=d.unassigned_count />
                </div>
            }.into_any(),
        }}
        <crate::components::farm_info::NewsCard />
    }
}

#[component]
fn Tiles(d: FarmDashboard) -> impl IntoView {
    let tile = |label: &'static str, value: String, hint: Option<String>| {
        view! {
            <div class="card stat-tile">
                <span class="stat-label">{label}</span>
                <span class="stat-value">{value}</span>
                {hint.map(|h| view! { <span class="muted small">{h}</span> })}
            </div>
        }
    };
    let area_hint = (d.fields_without_area > 0).then(|| {
        if d.fields_without_area == 1 { "1 Schlag ohne Fläche".to_string() } else { format!("{} Schläge ohne Fläche", d.fields_without_area) }
    });
    let archived = |n: i64, what: &str| (n > 0).then(|| format!("+ {n} {what}"));
    view! {
        <div class="stat-tiles">
            {tile("Schläge", d.fields.to_string(), archived(d.archived_fields, "abgegeben"))}
            {tile("Fläche", format!("{} ha", format_area(d.area)), area_hint)}
            {tile("Tiere", d.animals.to_string(), archived(d.archived_animals, "abgegangen"))}
            {tile("Ohne Dokumente", d.without_documents_count.to_string(), Some("Schläge und Tiere".into()))}
            {tile("Neu ohne Zuordnung", d.unassigned_count.to_string(), Some("letzte 30 Tage".into()))}
        </div>
    }
}

#[component]
fn CropsCard(d: FarmDashboard) -> impl IntoView {
    let max = d.crops.iter().map(|c| c.area).fold(0.0_f64, f64::max);
    let total = d.area;
    view! {
        <div class="card dash-card">
            <h3>"Fläche nach Kultur"</h3>
            <Show when={let empty = d.crops.is_empty(); move || empty}>
                <p class="muted small">"Noch keine Schläge."</p>
            </Show>
            <div class="hbars">
                {d.crops.iter().map(|cs| {
                    let w = if max > 0.0 { cs.area * 100.0 / max } else { 0.0 };
                    let bar = if cs.area > 0.0 { format!("width: max({w:.1}%, 2px)") } else { "width: 0".into() };
                    let share = if total > 0.0 { format!(" · {:.0} %", cs.area * 100.0 / total) } else { String::new() };
                    let n = if cs.fields == 1 { "1 Schlag".to_string() } else { format!("{} Schläge", cs.fields) };
                    view! {
                        <div class="hbar-row static" title=format!("{}: {n}", or_unknown(&cs.crop))>
                            <span class="hbar-label"><Icon name="sprout" />{or_unknown(&cs.crop)}</span>
                            <span class="hbar-track"><span class="hbar farm-bar" style=bar></span></span>
                            <span class="hbar-value">
                                {if cs.area > 0.0 { format!("{} ha", format_area(cs.area)) } else { "ohne Fläche".into() }}
                                <span class="muted">{if cs.area > 0.0 { format!("{share} · {n}") } else { format!(" · {n}") }}</span>
                            </span>
                        </div>
                    }
                }).collect_view()}
            </div>
        </div>
    }
}

#[component]
fn AnimalsCard(d: FarmDashboard) -> impl IntoView {
    let any_young = d.species.iter().any(|s| s.young > 0);
    view! {
        <div class="card dash-card">
            <h3>"Tierbestand"</h3>
            <Show when={let empty = d.species.is_empty(); move || empty}>
                <p class="muted small">"Noch keine Tiere."</p>
            </Show>
            <Show when={let some = !d.species.is_empty(); move || some}>
                <table class="info farm-stock">
                    <thead><tr>
                        <th>"Art"</th><th>"Tiere"</th><th title="weiblich">"weibl."</th><th title="männlich">"männl."</th><th title="kastriert">"kastr."</th>
                        {any_young.then(|| view! { <th title="jünger als ein Jahr (laut Geburtsdatum)">"< 1 Jahr"</th> })}
                    </tr></thead>
                    <tbody>
                        {d.species.iter().map(|s| {
                            let num = |n: i64| if n == 0 { "–".to_string() } else { n.to_string() };
                            view! {
                                <tr>
                                    <td><Icon name="paw" class="sm" />" "{or_unknown(&s.species)}</td>
                                    <td><strong>{s.count}</strong></td>
                                    <td>{num(s.female)}</td>
                                    <td>{num(s.male)}</td>
                                    <td>{num(s.castrated)}</td>
                                    {any_young.then(|| view! { <td>{num(s.young)}</td> })}
                                </tr>
                            }
                        }).collect_view()}
                    </tbody>
                </table>
            </Show>
        </div>
    }
}

#[component]
fn WithoutDocsCard(d: FarmDashboard) -> impl IntoView {
    let c = ctx();
    let more = d.without_documents_count - d.without_documents.len() as i64;
    view! {
        <div class="card dash-card">
            <h3>"Ohne Dokumente"</h3>
            <p class="muted small">"Schläge und Tiere, denen noch nichts zugeordnet ist – z. B. fehlende Bodenprobe oder Tierpass."</p>
            <Show when={let empty = d.without_documents.is_empty(); move || empty}>
                <p class="muted small">"Alle haben mindestens ein Dokument."</p>
            </Show>
            <ul class="dash-docs">
                {d.without_documents.into_iter().map(|o: FarmObject| {
                    let id = o.id;
                    view! {
                        <li on:click=move |_| show_object(c, id) title="In der Liste auswählen – Dokumente lassen sich dann dorthin ziehen">
                            <Icon name=icon(&o.kind) />
                            <span class="dash-doc-title">{o.name.clone()}</span>
                            <span class="muted small">{details(&o)}</span>
                        </li>
                    }
                }).collect_view()}
            </ul>
            {(more > 0).then(|| view! { <p class="muted small">{format!("… und {more} weitere")}</p> })}
        </div>
    }
}

#[component]
fn RecentCard(docs: Vec<FarmDocument>) -> impl IntoView {
    let c = ctx();
    view! {
        <div class="card dash-card">
            <h3>"Zuletzt hinzugefügt"</h3>
            <p class="muted small">"Neueste Dokumente mit Schlag oder Tier"</p>
            <Show when={let empty = docs.is_empty(); move || empty}>
                <p class="muted small">"Noch keine Dokumente zugeordnet."</p>
            </Show>
            <ul class="dash-docs">
                {docs.into_iter().map(|d| {
                    let id = d.doc.id;
                    view! {
                        <li on:click=move |_| c.selected.set(Some(id)) title="Details anzeigen">
                            <KindIcon kind=d.doc.kind.clone() />
                            <span class="dash-doc-title">{d.doc.title.clone()}</span>
                            <span class="chips farm-doc-chips">
                                <crate::components::farm::FarmRowChips ids=d.farm_ids.clone() />
                            </span>
                        </li>
                    }
                }).collect_view()}
            </ul>
        </div>
    }
}

#[component]
fn UnassignedCard(docs: Vec<DocumentBrief>, count: i64) -> impl IntoView {
    let c = ctx();
    let more = count - docs.len() as i64;
    view! {
        <div class="card dash-card">
            <h3>"Neu, noch ohne Schlag oder Tier"</h3>
            <p class="muted small">"Dokumente der letzten 30 Tage. Öffnen und unter „Schläge und Tiere“ zuordnen – oder auf einen Eintrag in der Seitenleiste ziehen."</p>
            <Show when={let empty = docs.is_empty(); move || empty}>
                <p class="muted small">"Alles zugeordnet."</p>
            </Show>
            <ul class="dash-docs">
                {docs.into_iter().map(|doc| {
                    let id = doc.id;
                    view! {
                        <li on:click=move |_| c.selected.set(Some(id)) title="Details anzeigen"
                            draggable="true"
                            on:dragstart=move |ev| {
                                if let Some(dt) = ev.data_transfer() {
                                    let _ = dt.set_data(crate::components::sidebar::DRAG_MIME, &id.to_string());
                                }
                            }>
                            <KindIcon kind=doc.kind.clone() />
                            <span class="dash-doc-title">{doc.title.clone()}</span>
                            <span class="muted small">{format_ts(doc.created_at)}</span>
                        </li>
                    }
                }).collect_view()}
            </ul>
            {(more > 0).then(|| view! { <p class="muted small">{format!("… und {more} weitere")}</p> })}
        </div>
    }
}
