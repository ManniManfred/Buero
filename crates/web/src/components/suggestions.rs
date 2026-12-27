// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Vorschläge zum Einsortieren im Eingang und ihre Trefferquote (Einstellungen → Wartung).

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{BulkUpdate, Suggestion, SuggestionCheck, SuggestionReject, SuggestionRequest};

use crate::components::links::{ask_children, child_count};
use crate::icons::Icon;
use crate::state::{ctx, Ctx};

/// Lädt zu den angezeigten Dokumenten des Eingangs die Vorschläge nach
pub fn watch(c: Ctx) {
    Effect::new(move |_| {
        let ids: Vec<i64> = c.results.with(|r| {
            r.iter().filter(|d| d.collection_ids.is_empty() && d.parent_id.is_none() && d.extract_status == "done").map(|d| d.id).collect()
        });
        if !c.unfiled.get() || ids.is_empty() || c.is_scoped() {
            c.suggestions.set(Vec::new());
            return;
        }
        let seq = c.request_seq.get_untracked();
        spawn_local(async move {
            let mut all = Vec::new();
            for ids in ids.chunks(100) {
                // Ohne Verbindung gibt es eben keine Vorschläge
                let body = SuggestionRequest { ids: ids.to_vec() };
                let Ok(v) = c.api.send::<_, Vec<Suggestion>>("POST", "/api/suggestions", &body).await else { return };
                all.extend(v);
            }
            // Inzwischen eine andere Liste
            if c.request_seq.get_untracked() == seq {
                c.suggestions.set(all);
            }
        });
    });
}

fn accept(c: Ctx, s: Suggestion) {
    spawn_local(async move {
        let ids = vec![s.document_id];
        let Some(with_children) = ask_children(child_count(c, &ids)).await else { return };
        let names: Vec<String> = s.collection_ids.iter().map(|id| format!("„{}“", c.collection_name(*id))).collect();
        let body = BulkUpdate { ids, add_collections: s.collection_ids, add_tags: s.tag_ids, with_children, ..Default::default() };
        match c.api.send_empty("POST", "/api/documents/bulk", Some(&body)).await {
            Ok(()) => {
                c.notify(format!("Einsortiert in {}", names.join(" und ")), false);
                c.load_meta();
                c.reload();
                c.detail_refresh.update(|n| *n += 1);
            }
            Err(e) => c.notify(e, true),
        }
    });
}

fn reject(c: Ctx, s: Suggestion) {
    spawn_local(async move {
        let id = s.document_id;
        let body = SuggestionReject { collection_ids: s.collection_ids };
        match c.api.send_empty("POST", &format!("/api/documents/{id}/suggestion/reject"), Some(&body)).await {
            Ok(()) => c.suggestions.update(|v| v.retain(|s| s.document_id != id)),
            Err(e) => c.notify(e, true),
        }
    });
}

/// Vorschlag in der Zeile eines Dokuments
#[component]
pub fn RowSuggestion(id: i64) -> impl IntoView {
    let c = ctx();
    let mine = Memo::new(move |_| c.suggestions.with(|v| v.iter().find(|s| s.document_id == id).cloned()));
    move || {
        mine.get().map(|s| {
            let (yes, no) = (s.clone(), s.clone());
            let collections = s.collection_ids.clone();
            let tags = s.tag_ids.clone();
            view! {
                // Klicks hier öffnen das Dokument nicht
                <div class="suggestion" on:click=|ev| ev.stop_propagation()>
                    <button class="small" title="In die vorgeschlagene Sammlung einsortieren" on:click=move |_| accept(c, yes.clone())>
                        <Icon name="check" class="sm" />
                        <span class="ellipsis">
                            {move || collections.iter().map(|id| c.collection_label(*id)).collect::<Vec<_>>().join(" + ")}
                            {move || c.tags.with(|ts| tags.iter().filter_map(|id| ts.iter().find(|t| t.id == *id)).map(|t| format!(" #{}", t.name)).collect::<String>())}
                        </span>
                    </button>
                    <button class="icon" title="Vorschlag ablehnen" on:click=move |_| reject(c, no.clone())><Icon name="x" class="sm" /></button>
                    <span class="muted small ellipsis" title=s.reason.clone()>{s.reason.clone()}</span>
                </div>
            }
        })
    }
}

fn percent(part: i64, of: i64) -> i64 {
    if of == 0 { 0 } else { (part * 100 + of / 2) / of }
}

/// Einstellungen → Wartung: Wie oft lägen die Vorschläge richtig?
#[component]
pub fn CheckSection() -> impl IntoView {
    let c = ctx();
    let busy = RwSignal::new(false);
    let result = RwSignal::new(None::<SuggestionCheck>);
    let run = move |_| {
        busy.set(true);
        spawn_local(async move {
            match c.api.send::<_, SuggestionCheck>("POST", "/api/admin/check-suggestions", &()).await {
                Ok(r) => result.set(Some(r)),
                Err(e) => c.notify(e, true),
            }
            busy.set(false);
        });
    };
    view! {
        <h3>"Vorschläge zum Einsortieren"</h3>
        <p class="muted small">
            "Im Eingang schlägt Büro Sammlungen vor, in denen ähnliche Dokumente liegen. Die Prüfung nimmt bis zu 500 einsortierte Dokumente \
             und vergleicht, was Büro für sie vorschlagen würde. Sie ändert nichts."
        </p>
        <div class="button-row">
            <button disabled=move || busy.get() on:click=run>{move || if busy.get() { "Prüfe …" } else { "Trefferquote prüfen" }}</button>
        </div>
        {move || result.get().map(|r| {
            if r.checked == 0 {
                return view! { <p class="small">"Noch keine einsortierten Dokumente mit Text."</p> }.into_any();
            }
            let rows = r.collections.iter().map(|x| {
                let (id, n, ok) = (x.collection_id, x.suggested, x.correct);
                view! { <tr><td>{move || c.collection_label(id)}</td><td>{n}</td><td>{format!("{ok} ({} %)", percent(ok, n))}</td></tr> }
            }).collect_view();
            view! {
                <p class="small">
                    {format!("{} Dokumente geprüft. Für {} ({} %) gäbe es einen Vorschlag, ", r.checked, r.suggested, percent(r.suggested, r.checked))}
                    <strong>{format!("{} davon richtig ({} %)", r.correct, percent(r.correct, r.suggested))}</strong>"."
                </p>
                {(r.suggested > 0).then(|| view! {
                    <table class="farm-stock small">
                        <thead><tr><th>"Sammlung"</th><th>"Vorgeschlagen"</th><th>"Richtig"</th></tr></thead>
                        <tbody>{rows}</tbody>
                    </table>
                })}
            }.into_any()
        })}
    }
}
