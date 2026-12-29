// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Papierkorb: gelöschte Dokumente wiederherstellen oder endgültig löschen.

use std::collections::HashSet;

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{TrashIds, TrashItem};

use crate::icons::{Icon, KindIcon};
use crate::state::ctx;
use crate::util::{format_size, format_ts};

fn count_label(n: usize) -> String {
    if n == 1 { "1 Dokument".into() } else { format!("{n} Dokumente") }
}

#[component]
pub fn TrashView() -> impl IntoView {
    let c = ctx();
    let items = RwSignal::new(None::<Result<Vec<TrashItem>, String>>);
    let checked = RwSignal::new(HashSet::<i64>::new());
    let load = move || async move {
        let r = c.api.get::<Vec<TrashItem>>("/api/trash").await;
        if let Ok(v) = &r {
            let _ = checked.try_update(|s| s.retain(|id| v.iter().any(|d| d.id == *id)));
        }
        let _ = items.try_set(Some(r));
    };
    // Nach jeder Änderung (auch von anderswo in der Oberfläche) neu laden
    Effect::new(move |_| {
        c.refresh.track();
        spawn_local(load());
    });
    let list = NodeRef::<leptos::html::Div>::new();
    let all_ids = move || items.with_untracked(|r| match r {
        Some(Ok(v)) => v.iter().map(|d| d.id).collect::<Vec<_>>(),
        _ => Vec::new(),
    });
    let checked_ids = move || checked.with_untracked(|s| s.iter().copied().collect::<Vec<_>>());

    let send = move |path: &'static str, ids: Vec<i64>, done: &'static str| {
        spawn_local(async move {
            let n = ids.len();
            match c.api.send_empty("POST", path, Some(&TrashIds { ids })).await {
                Ok(()) => c.notify(format!("{} {done}", count_label(n)), false),
                Err(e) => c.notify(e, true),
            }
            c.load_meta();
            c.reload();
        });
    };
    let restore = move |ids: Vec<i64>| send("/api/trash/restore", ids, "wiederhergestellt");
    let purge = move |ids: Vec<i64>| {
        if ids.is_empty() {
            return;
        }
        crate::dialog::confirm_then(
            crate::dialog::confirm(
                format!("{} endgültig löschen?", count_label(ids.len())),
                "Alle Versionen werden gelöscht. Das lässt sich nicht rückgängig machen.",
            )
            .ok("Endgültig löschen")
            .danger(),
            move || send("/api/trash/delete", ids, "endgültig gelöscht"),
        );
    };
    let has_items = move || items.with(|r| matches!(r, Some(Ok(v)) if !v.is_empty()));

    view! {
        <div class="dashboard-head trash-head">
            <button class="icon mobile-only" title="Sammlungen und Filter" aria-label="Sammlungen und Filter"
                on:click=move |_| c.sidebar_open.set(true)>
                <Icon name="menu" />
            </button>
            <h2>"Papierkorb"</h2>
            {(!c.is_scoped()).then(|| view! {
                <button class="danger" disabled=move || !has_items() on:click=move |_| purge(all_ids())>
                    <Icon name="trash" /><span class="btn-text">"Papierkorb leeren"</span>
                </button>
            })}
        </div>
        <Show when=move || checked.with(|s| !s.is_empty())>
            <div class="bulkbar">
                <strong>{move || format!("{} ausgewählt", checked.with(|s| s.len()))}</strong>
                <button on:click=move |_| restore(checked_ids())>"Wiederherstellen"</button>
                {(!c.is_scoped()).then(|| view! { <button class="danger" on:click=move |_| purge(checked_ids())>"Endgültig löschen"</button> })}
                <button class="link" on:click=move |_| checked.set(HashSet::new())>"Auswahl aufheben"</button>
            </div>
        </Show>
        <div class="results" node_ref=list>
            <crate::components::pull::PullRefresh list=list load=move || { c.load_meta(); load() } />
            {move || match items.get() {
                None => view! { <div class="empty">"Lade…"</div> }.into_any(),
                Some(Err(e)) => view! { <p class="error-text">{e}</p> }.into_any(),
                Some(Ok(v)) if v.is_empty() => view! {
                    <div class="empty">"Der Papierkorb ist leer."</div>
                }.into_any(),
                Some(Ok(v)) => {
                    let n = v.len();
                    view! {
                        <p class="muted small trash-hint">
                            "Gelöschte Dokumente bleiben hier, bis du sie wiederherstellst oder endgültig löschst."
                        </p>
                        <div class="result-head">
                            <input type="checkbox" title="Alle auswählen" prop:checked=move || checked.with(|s| s.len()) == n
                                on:change=move |ev| checked.set(if event_target_checked(&ev) { all_ids().into_iter().collect() } else { HashSet::new() }) />
                        </div>
                        {v.into_iter().map(|d| {
                            let id = d.id;
                            let thumb = d.has_thumbnail
                                .then(|| c.api.file_url(&format!("/api/documents/{id}/thumbnail?v={}", d.deleted_at)));
                            let is_checked = move || checked.with(|s| s.contains(&id));
                            let toggle = move || checked.update(|s| if !s.remove(&id) { s.insert(id); });
                            view! {
                                <div class="row trash-row" class:checked=is_checked on:click=move |_| toggle()>
                                    <input type="checkbox" aria-label=format!("„{}“ auswählen", d.title) prop:checked=is_checked
                                        on:click=move |ev| { ev.stop_propagation(); toggle(); } />
                                    <div class="thumb">
                                        {match thumb {
                                            Some(src) => view! { <img src=src loading="lazy" alt="" /> }.into_any(),
                                            None => view! { <KindIcon kind=d.kind.clone() class="kind-icon" /> }.into_any(),
                                        }}
                                    </div>
                                    <div class="row-body">
                                        <div class="row-title"><span class="title">{d.title.clone()}</span></div>
                                        <div class="meta">
                                            <span>{format!("Gelöscht {}", format_ts(d.deleted_at))}</span>
                                            <span>{format_size(d.size)}</span>
                                            <span class="ellipsis filename">{d.original_filename.clone()}</span>
                                        </div>
                                        <div class="chips">
                                            {d.collection_ids.into_iter().map(|cid| view! {
                                                <span class="chip coll"><Icon name="folder" class="sm" />{move || c.collection_label(cid)}</span>
                                            }).collect_view()}
                                        </div>
                                    </div>
                                    <div class="trash-actions">
                                        <button title="Wiederherstellen" on:click=move |ev| { ev.stop_propagation(); restore(vec![id]); }>
                                            <Icon name="history" /><span class="btn-text">"Wiederherstellen"</span>
                                        </button>
                                        {(!c.is_scoped()).then(|| view! {
                                            <button class="danger" title="Endgültig löschen" aria-label="Endgültig löschen"
                                                on:click=move |ev| { ev.stop_propagation(); purge(vec![id]); }><Icon name="trash" /></button>
                                        })}
                                    </div>
                                </div>
                            }
                        }).collect_view()}
                    }.into_any()
                }
            }}
        </div>
    }
}
