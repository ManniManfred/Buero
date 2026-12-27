// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Viele Vorschläge auf einmal durchsehen und übernehmen: Sammlungen für die im Eingang
//! angehakten Dokumente, Verträge und Personen für den ganzen Bestand (Einstellungen → Wartung).

use std::collections::{BTreeMap, HashSet};

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{BulkUpdate, ContractDocuments, SuggestionDocument, SuggestionScan};

use crate::components::links::{ask_children, child_count};
use crate::icons::Icon;
use crate::state::{ctx, Ctx};

/// So viele Dokumente gehen je Anfrage an den Server
const BATCH: usize = 200;
/// So viele zeigt eine aufgeklappte Gruppe, bis man mehr verlangt
const SHOWN: usize = 100;

#[derive(Clone, PartialEq)]
enum Target {
    Place { collections: Vec<i64>, tags: Vec<i64> },
    Contract(i64),
    Person(i64),
}

/// Dokumente mit demselben Vorschlag
#[derive(Clone, PartialEq)]
pub struct Group {
    target: Target,
    name: String,
    documents: Vec<SuggestionDocument>,
}

/// Vorschläge für Sammlung und Tags der angehakten Dokumente im Eingang
pub fn checked_groups(c: Ctx) -> Vec<Group> {
    let mut groups: BTreeMap<(Vec<i64>, Vec<i64>), Vec<SuggestionDocument>> = BTreeMap::new();
    c.checked.with(|checked| {
        c.suggestions.with(|all| {
            c.results.with(|docs| {
                for s in all.iter().filter(|s| !s.collection_ids.is_empty() && checked.contains(&s.document_id)) {
                    let title = docs.iter().find(|d| d.id == s.document_id).map(|d| d.title.clone()).unwrap_or_default();
                    groups.entry((s.collection_ids.clone(), s.tag_ids.clone())).or_default().push(SuggestionDocument { id: s.document_id, title });
                }
            })
        })
    });
    let mut out: Vec<Group> = groups
        .into_iter()
        .map(|((collections, tags), documents)| {
            let names = collections.iter().map(|id| c.collection_label(*id)).collect::<Vec<_>>().join(" + ");
            let hash = c.tags.with(|ts| tags.iter().filter_map(|id| ts.iter().find(|t| t.id == *id)).map(|t| format!(" #{}", t.name)).collect::<String>());
            Group { name: names + &hash, target: Target::Place { collections, tags }, documents }
        })
        .collect();
    out.sort_by_key(|g| g.name.to_lowercase());
    out
}

fn scan_groups(scan: SuggestionScan) -> Vec<Group> {
    scan.groups
        .into_iter()
        .map(|g| Group {
            target: if g.kind == "contract" { Target::Contract(g.id) } else { Target::Person(g.id) },
            name: g.name,
            documents: g.documents,
        })
        .collect()
}

async fn send(c: Ctx, target: &Target, ids: Vec<i64>, with_children: bool) -> Result<(), String> {
    let body = match target {
        Target::Contract(id) => {
            return c.api.send_empty("POST", &format!("/api/contracts/{id}/documents"), Some(&ContractDocuments { ids })).await;
        }
        Target::Person(p) => BulkUpdate { ids, add_persons: vec![*p], ..Default::default() },
        Target::Place { collections, tags } => {
            BulkUpdate { ids, add_collections: collections.clone(), add_tags: tags.clone(), with_children, ..Default::default() }
        }
    };
    c.api.send_empty("POST", "/api/documents/bulk", Some(&body)).await
}

fn documents(n: usize) -> String {
    if n == 1 { "1 Dokument".into() } else { format!("{n} Dokumente") }
}

/// Gruppen zum Aufklappen und Abwählen; `on_done` nach dem Übernehmen
#[component]
fn Review(groups: Vec<Group>, #[prop(into)] on_done: Callback<()>) -> impl IntoView {
    let c = ctx();
    // Abgewählt: Gruppe und Dokument
    let off = RwSignal::new(HashSet::<(usize, i64)>::new());
    let busy = RwSignal::new(false);
    let done = RwSignal::new(0usize);
    let total: usize = groups.iter().map(|g| g.documents.len()).sum();
    let count = Memo::new(move |_| total - off.with(|o| o.len()));
    let groups = StoredValue::new(groups);

    let apply = move |_| {
        let chosen: Vec<(Target, Vec<i64>)> = groups.with_value(|gs| {
            off.with_untracked(|off| {
                gs.iter()
                    .enumerate()
                    .map(|(i, g)| (g.target.clone(), g.documents.iter().map(|d| d.id).filter(|d| !off.contains(&(i, *d))).collect()))
                    .collect()
            })
        });
        spawn_local(async move {
            let placed: Vec<i64> = chosen.iter().filter(|(t, _)| matches!(t, Target::Place { .. })).flat_map(|(_, ids)| ids.clone()).collect();
            let Some(with_children) = ask_children(child_count(c, &placed)).await else { return };
            busy.set(true);
            done.set(0);
            let mut n = 0;
            let mut error = None;
            'all: for (target, ids) in &chosen {
                for ids in ids.chunks(BATCH) {
                    if let Err(e) = send(c, target, ids.to_vec(), with_children).await {
                        error = Some(e);
                        break 'all;
                    }
                    n += ids.len();
                    let _ = done.try_set(n);
                }
            }
            match error {
                Some(e) => c.notify(format!("Nach {n} Zuordnungen abgebrochen: {e}"), true),
                None if n == 1 => c.notify("1 Zuordnung übernommen", false),
                None => c.notify(format!("{n} Zuordnungen übernommen"), false),
            }
            c.load_meta();
            c.reload();
            c.detail_refresh.update(|n| *n += 1);
            let _ = busy.try_set(false);
            on_done.try_run(());
        });
    };

    let rows = groups.with_value(|gs| {
        gs.iter().enumerate().map(|(i, g)| {
            let ids = StoredValue::new(g.documents.iter().map(|d| d.id).collect::<Vec<_>>());
            let n = g.documents.len();
            let chosen = Memo::new(move |_| n - off.with(|o| o.iter().filter(|x| x.0 == i).count()));
            let docs = StoredValue::new(g.documents.clone());
            let open = RwSignal::new(false);
            let shown = RwSignal::new(SHOWN);
            let (icon, label) = match g.target {
                Target::Place { .. } => ("folder", "Sammlung"),
                Target::Contract(_) => ("signature", "Vertrag"),
                Target::Person(_) => ("users", "Person"),
            };
            view! {
                <li>
                    <div class="review-head">
                        <input type="checkbox" aria-label=format!("Alle für {}", g.name) prop:checked=move || chosen.get() == n
                            prop:indeterminate=move || (1..n).contains(&chosen.get())
                            on:change=move |ev| {
                                let on = event_target_checked(&ev);
                                off.update(|o| ids.with_value(|ids| for id in ids {
                                    if on { o.remove(&(i, *id)); } else { o.insert((i, *id)); }
                                }));
                            } />
                        <button type="button" class="link" aria-expanded=move || open.get().to_string() on:click=move |_| open.update(|o| *o = !*o)>
                            {move || view! { <Icon name=if open.get() { "chevron-down" } else { "chevron-right" } class="sm" /> }}
                            <span title=label><Icon name=icon class="sm" /></span>
                            <span class="ellipsis">{g.name.clone()}</span>
                        </button>
                        <span class="muted small">
                            {move || if chosen.get() == n { documents(n) } else { format!("{} von {}", chosen.get(), documents(n)) }}
                        </span>
                    </div>
                    {move || open.get().then(|| view! {
                        <ul>
                            {move || docs.with_value(|d| d.iter().take(shown.get()).cloned().collect::<Vec<_>>()).into_iter().map(|d| {
                                let key = (i, d.id);
                                view! {
                                    <li><label>
                                        <input type="checkbox" prop:checked=move || off.with(|o| !o.contains(&key))
                                            on:change=move |ev| {
                                                let on = event_target_checked(&ev);
                                                off.update(|o| { if on { o.remove(&key); } else { o.insert(key); } });
                                            } />
                                        <span class="ellipsis">{d.title}</span>
                                    </label></li>
                                }
                            }).collect_view()}
                            {move || (shown.get() < n).then(|| view! {
                                <li><button type="button" class="link small" on:click=move |_| shown.update(|s| *s += SHOWN)>
                                    {format!("Weitere anzeigen ({} von {n})", shown.get())}
                                </button></li>
                            })}
                        </ul>
                    })}
                </li>
            }
        }).collect_view()
    });
    view! {
        <ul class="review" inert=move || busy.get()>{rows}</ul>
        <div class="dialog-actions">
            <button type="button" class="primary" disabled=move || busy.get() || count.get() == 0 on:click=apply>
                {move || if busy.get() {
                    format!("{} von {} …", done.get(), count.get())
                } else if count.get() == 1 {
                    "1 Zuordnung übernehmen".to_string()
                } else {
                    format!("{} Zuordnungen übernehmen", count.get())
                }}
            </button>
        </div>
    }
}

/// Leiste der Mehrfachauswahl: Vorschläge der angehakten Dokumente (nur im Eingang)
#[component]
pub fn ReviewButton(#[prop(into)] on_open: Callback<Vec<Group>>) -> impl IntoView {
    let c = ctx();
    let n = Memo::new(move |_| {
        c.checked.with(|k| c.suggestions.with(|v| v.iter().filter(|s| !s.collection_ids.is_empty() && k.contains(&s.document_id)).count()))
    });
    view! {
        <Show when=move || n.get() != 0>
            <button title="Zusammenfassung ansehen und die vorgeschlagenen Sammlungen und Tags übernehmen"
                on:click=move |_| on_open.run(untrack(|| checked_groups(c)))>
                <Icon name="check" class="sm" />{move || format!("Vorschläge übernehmen ({}) …", n.get())}
            </button>
        </Show>
    }
}

#[component]
pub fn ReviewDialog(open: RwSignal<Option<Vec<Group>>>) -> impl IntoView {
    let close = move || open.set(None);
    move || open.get().map(|groups| view! {
        <div class="modal-bg dialog-bg">
            <div class="card modal dialog" role="dialog" aria-modal="true" aria-label="Vorschläge übernehmen">
                <div class="dialog-head">
                    <h3>"Vorschläge übernehmen"</h3>
                    <button type="button" class="icon" title="Schließen" on:click=move |_| close()><Icon name="x" /></button>
                </div>
                <p class="muted small">"Aufklappen zeigt die Dokumente. Was du abwählst, bleibt im Eingang."</p>
                <Review groups=groups on_done=move |_| close() />
            </div>
        </div>
    })
}

/// Einstellungen → Wartung: Verträge und Personen für den ganzen Bestand
#[component]
pub fn ScanSection() -> impl IntoView {
    let c = ctx();
    let busy = RwSignal::new(false);
    let result = RwSignal::new(None::<(i64, Vec<Group>)>);
    let run = move |_| {
        busy.set(true);
        result.set(None);
        spawn_local(async move {
            match c.api.send::<_, SuggestionScan>("POST", "/api/admin/scan-suggestions", &()).await {
                Ok(s) => {
                    let _ = result.try_set(Some((s.checked, scan_groups(s))));
                }
                Err(e) => c.notify(e, true),
            }
            let _ = busy.try_set(false);
        });
    };
    view! {
        <h3>"Verträge und Personen zuordnen"</h3>
        <p class="muted small">
            "Durchsucht alle Dokumente, auch die schon einsortierten, nach Vertragsnummern und vollen Namen, die noch nicht zugeordnet sind. \
             Zugeordnet wird erst, was du danach bestätigst. In Sammlungen ändert sich nichts."
        </p>
        <div class="button-row">
            <button disabled=move || busy.get() on:click=run>{move || if busy.get() { "Durchsuche …" } else { "Bestand durchsuchen" }}</button>
        </div>
        {move || result.get().map(|(checked, groups)| {
            let checked = documents(checked as usize);
            if groups.is_empty() {
                return view! { <p class="small">{format!("{checked} durchsucht, nichts Neues gefunden.")}</p> }.into_any();
            }
            view! {
                <p class="small">{format!("{checked} durchsucht. Aufklappen zeigt die gefundenen; Falsches abwählen.")}</p>
                <Review groups=groups on_done=move |_| result.set(None) />
            }.into_any()
        })}
    }
}
