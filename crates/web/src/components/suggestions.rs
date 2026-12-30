// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Vorschläge für Sammlung, Vertrag, Personen und zum Trennen: im Eingang in der Liste, sonst in der
//! Detailansicht. Dazu ihre Trefferquote (Einstellungen → Wartung).

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{BulkUpdate, DocumentDetail, LinkSuggestion, Suggestion, SuggestionCheck, SuggestionReject, SuggestionRequest};

use crate::components::links::{ask_children, child_count};
use crate::icons::Icon;
use crate::state::{ctx, Ctx};

/// Lädt zu den angezeigten Dokumenten des Eingangs die Vorschläge nach
pub fn watch(c: Ctx) {
    Effect::new(move |_| {
        // Auch nach Änderungen in der Detailansicht
        c.detail_refresh.track();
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

fn reject(c: Ctx, id: i64, body: SuggestionReject) {
    spawn_local(async move {
        match c.api.send_empty("POST", &format!("/api/documents/{id}/suggestion/reject"), Some(&body)).await {
            Ok(()) => c.detail_refresh.update(|n| *n += 1),
            Err(e) => c.notify(e, true),
        }
    });
}

fn accept_contract(c: Ctx, id: i64, contract: LinkSuggestion) {
    spawn_local(async move {
        match c.api.send_empty::<()>("PUT", &format!("/api/contracts/{}/documents/{id}", contract.id), None).await {
            Ok(()) => {
                c.notify(format!("Mit Vertrag „{}“ verknüpft", contract.name), false);
                c.detail_refresh.update(|n| *n += 1);
            }
            Err(e) => c.notify(e, true),
        }
    });
}

fn accept_person(c: Ctx, id: i64, person: LinkSuggestion) {
    spawn_local(async move {
        let body = BulkUpdate { ids: vec![id], add_persons: vec![person.id], ..Default::default() };
        match c.api.send_empty("POST", "/api/documents/bulk", Some(&body)).await {
            Ok(()) => {
                c.notify(format!("„{}“ zugeordnet", person.name), false);
                c.load_persons().await;
                c.reload();
                c.detail_refresh.update(|n| *n += 1);
            }
            Err(e) => c.notify(e, true),
        }
    });
}

/// Ein Vorschlag: annehmen, ablehnen, Begründung
#[component]
fn Line(
    icon: &'static str,
    title: &'static str,
    #[prop(into)] label: Signal<String>,
    reason: String,
    #[prop(into)] on_accept: Callback<()>,
    #[prop(into)] on_reject: Callback<()>,
) -> impl IntoView {
    view! {
        // Klicks hier öffnen das Dokument nicht
        <div class="suggestion" on:click=|ev| ev.stop_propagation()>
            <button class="small" title=title on:click=move |_| on_accept.run(())>
                <Icon name="check" class="sm" /><Icon name=icon class="sm" />
                <span class="ellipsis">{move || label.get()}</span>
            </button>
            <button class="icon" title="Vorschlag ablehnen" on:click=move |_| on_reject.run(())><Icon name="x" class="sm" /></button>
            <span class="muted small ellipsis" title=reason.clone()>{reason.clone()}</span>
        </div>
    }
}

/// Alle Vorschläge zu einem Dokument, jeder für sich
fn lines(c: Ctx, s: Suggestion) -> impl IntoView {
    let id = s.document_id;
    let place = (!s.collection_ids.is_empty()).then(|| {
        let (yes, collections, tags) = (s.clone(), s.collection_ids.clone(), s.tag_ids.clone());
        let no = SuggestionReject { collection_ids: s.collection_ids.clone(), ..Default::default() };
        let label = Signal::derive(move || {
            let names = collections.iter().map(|id| c.collection_label(*id)).collect::<Vec<_>>().join(" + ");
            let tags = c.tags.with(|ts| tags.iter().filter_map(|id| ts.iter().find(|t| t.id == *id)).map(|t| format!(" #{}", t.name)).collect::<String>());
            names + &tags
        });
        view! {
            <Line icon="folder" title="In die vorgeschlagene Sammlung einsortieren" label=label reason=s.reason.clone()
                on_accept=move |_| accept(c, yes.clone()) on_reject=move |_| reject(c, id, no.clone()) />
        }
    });
    let contract = s.contract.map(|x| {
        let (name, reason) = (x.name.clone(), x.reason.clone());
        let no = SuggestionReject { contract_id: Some(x.id), ..Default::default() };
        view! {
            <Line icon="signature" title="Mit dem vorgeschlagenen Vertrag verknüpfen" label=Signal::derive(move || name.clone()) reason=reason
                on_accept=move |_| accept_contract(c, id, x.clone()) on_reject=move |_| reject(c, id, no.clone()) />
        }
    });
    let persons = s.persons.into_iter().map(|x| {
        let (name, reason) = (x.name.clone(), x.reason.clone());
        let no = SuggestionReject { person_ids: vec![x.id], ..Default::default() };
        view! {
            <Line icon="users" title="Der vorgeschlagenen Person zuordnen" label=Signal::derive(move || name.clone()) reason=reason
                on_accept=move |_| accept_person(c, id, x.clone()) on_reject=move |_| reject(c, id, no.clone()) />
        }
    }).collect_view();
    let split = (s.split_into > 1).then(|| {
        let no = SuggestionReject { split: true, ..Default::default() };
        let label = format!("In {} Dokumente trennen …", s.split_into);
        view! {
            <Line icon="scissors" title="Vorschlag zum Trennen ansehen und anpassen" label=Signal::derive(move || label.clone())
                reason="Vermutlich mehrere Schreiben am Stück gescannt".to_string()
                on_accept=move |_| c.split_doc.set(Some(id)) on_reject=move |_| reject(c, id, no.clone()) />
        }
    });
    view! { {split} {place} {contract} {persons} }
}

/// Vorschläge in der Zeile eines Dokuments (nur im Eingang)
#[component]
pub fn RowSuggestion(id: i64) -> impl IntoView {
    let c = ctx();
    let mine = Memo::new(move |_| c.suggestions.with(|v| v.iter().find(|s| s.document_id == id).cloned()));
    move || mine.get().map(|s| lines(c, s))
}

/// Vorschläge in der Detailansicht, für jedes Dokument, das man bearbeiten darf
#[component]
pub fn DetailSuggestions(id: i64, detail: RwSignal<Option<DocumentDetail>>) -> impl IntoView {
    let c = ctx();
    let found = RwSignal::new(None::<Suggestion>);
    // Was hier von Hand zugeordnet wird, braucht keinen Vorschlag mehr
    let state = Memo::new(move |_| {
        detail.with(|d| d.as_ref().map(|d| (d.summary.collection_ids.clone(), d.summary.person_ids.clone(), d.summary.extract_status.clone())))
    });
    let seq = StoredValue::new(0u32);
    Effect::new(move |_| {
        state.track();
        c.detail_refresh.track();
        let mine = seq.get_value() + 1;
        seq.set_value(mine);
        spawn_local(async move {
            let body = SuggestionRequest { ids: vec![id] };
            let v = c.api.send::<_, Vec<Suggestion>>("POST", "/api/suggestions", &body).await.unwrap_or_default();
            // Inzwischen geschlossen oder neu gefragt
            if seq.try_get_value() == Some(mine) {
                let _ = found.try_set(v.into_iter().next());
            }
        });
    });
    move || found.get().map(|s| view! {
        <div class="field-label">"Vorschläge"</div>
        <div>{lines(c, s)}</div>
    })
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
