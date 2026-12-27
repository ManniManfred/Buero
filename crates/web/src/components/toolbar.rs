// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::BulkUpdate;

use crate::components::upload::{pick_files, start_uploads};
use crate::icons::{Icon, KindIcon};
use crate::state::{ctx, Ctx};

#[component]
pub fn Toolbar() -> impl IntoView {
    view! {
        // Im Desktop-Client steht die Suchzeile in der Titelleiste
        <Show when=|| !crate::api::is_desktop()>
            <div class="toolbar"><SearchRow /></div>
        </Show>
        <FilterBar />
        <BulkBar />
    }
}

/// Mögliche Sortierungen (Wert, Beschriftung)
const SORTS: [(&str, &str); 8] = [
    ("", "Sortierung: automatisch"),
    ("relevance", "Relevanz"),
    ("newest", "Neueste zuerst"),
    ("oldest", "Älteste zuerst"),
    ("date_desc", "Dokumentdatum ↓"),
    ("date_asc", "Dokumentdatum ↑"),
    ("title_asc", "Titel A–Z"),
    ("title_desc", "Titel Z–A"),
];

fn sort_options() -> impl IntoView {
    SORTS.iter().map(|(v, l)| view! { <option value=*v>{*l}</option> }).collect_view()
}

/// Auswahl der Sortierung (Werkzeugleiste; auf dem Smartphone im Seitenmenü)
#[component]
pub fn SortSelect() -> impl IntoView {
    let c = ctx();
    view! {
        <select class="sort" title="Sortierung" aria-label="Sortierung"
            on:change=move |ev| c.sort.set(event_target_value(&ev)) prop:value=move || c.sort.get()>
            {sort_options()}
        </select>
    }
}

/// Sortierung als Symbol-Knopf für schmale Bildschirme: Antippen öffnet die
/// Auswahl des Systems (unsichtbares `<select>` über dem Symbol)
#[component]
fn SortButton() -> impl IntoView {
    let c = ctx();
    let label = move || {
        let s = c.sort.get();
        let l = SORTS.iter().find(|(v, _)| *v == s).map_or("", |(_, l)| *l);
        format!("Sortierung: {}", l.trim_start_matches("Sortierung: "))
    };
    view! {
        <label class="sort-btn mobile-only" class:active=move || !c.sort.with(String::is_empty) title=label>
            <Icon name="sort" />
            <select aria-label=label
                on:change=move |ev| c.sort.set(event_target_value(&ev)) prop:value=move || c.sort.get()>
                {sort_options()}
            </select>
        </label>
    }
}

/// Suche, Sortierung und Hochladen
const NO_TARGET: &str = "Bitte zuerst eine Sammlung wählen, die du bearbeiten darfst";

#[component]
pub fn SearchRow() -> impl IntoView {
    let c = ctx();
    // Eingeschränkte Benutzer: neue Dokumente nur in eine bearbeitbare Sammlung
    let no_target = move || !c.can_file(c.collection.get());
    let file_input = NodeRef::<leptos::html::Input>::new();
    let search_input = NodeRef::<leptos::html::Input>::new();

    view! {
            <button class="icon mobile-only" title="Sammlungen und Filter" aria-label="Sammlungen und Filter"
                on:click=move |_| c.sidebar_open.set(true)>
                <Icon name="menu" />
            </button>
            <div class="search">
                <Icon name="search" class="search-icon" />
                <input id="search" node_ref=search_input type="search" autocomplete="off" spellcheck="false"
                    placeholder="Dokumente durchsuchen …  (Taste /)"
                    prop:value=move || c.query.get()
                    on:input=move |ev| c.query.set(event_target_value(&ev)) />
                <Show when=move || c.loading.get()>
                    <span class="spinner" class:shifted=move || !c.query.with(String::is_empty)></span>
                </Show>
                <Show when=move || !c.query.with(String::is_empty)>
                    <button type="button" class="icon search-clear" title="Suche löschen" aria-label="Suche löschen"
                        on:click=move |_| {
                            c.query.set(String::new());
                            if let Some(i) = search_input.get_untracked() { let _ = i.focus(); }
                        }>
                        <Icon name="x" />
                    </button>
                </Show>
            </div>
            <SortSelect />
            <SortButton />
            <button disabled=no_target title=move || if no_target() { NO_TARGET } else if crate::api::is_desktop() { "Dokument mit dem Scanner oder der Kamera scannen" } else { "Dokument mit der Kamera scannen" }
                on:click=move |_| c.scan.set(true)>
                <Icon name="camera" /><span class="btn-text">"Scannen"</span>
            </button>
            <button disabled=no_target title=move || if no_target() { NO_TARGET } else { "Neues Dokument anlegen (Word, Excel, Text, Markdown, …)" } on:click=move |_| crate::components::editor::new_document(c)>
                <Icon name="file-plus" /><span class="btn-text">"Neu"</span>
            </button>
            <button class="primary" disabled=no_target title=move || if no_target() { NO_TARGET } else { "" } on:click=move |_| { if let Some(i) = file_input.get() { i.click(); } }>
                <Icon name="upload" /><span class="btn-text">"Hochladen"</span>
            </button>
            <input type="file" multiple style="display:none" node_ref=file_input
                on:change=move |_| {
                    if let Some(i) = file_input.get() {
                        let files = pick_files(i.files());
                        i.set_value("");
                        start_uploads(c, files);
                    }
                } />
    }
}

/// Aktive Filter als entfernbare Chips
#[component]
fn FilterBar() -> impl IntoView {
    let c = ctx();
    view! {
        <div class="filterbar">
            <span class="muted small">
                {move || {
                    let n = c.total.get();
                    let t = c.took_ms.get();
                    let mut s = format!("{n} Treffer · {t:.1} ms");
                    if c.fuzzy.get() { s.push_str(" · unscharfe Suche (keine exakten Treffer)"); }
                    let marked = c.marked.with(|m| m.len());
                    if marked > 1 { s.push_str(&format!(" · {marked} markiert (Leertaste hakt an/ab)")); }
                    s
                }}
            </span>
            {move || c.collection.get().map(|id| view! {
                <span class="chip removable" on:click=move |_| c.collection.set(None)>
                    <Icon name="folder" class="sm" />{c.collection_label(id)}<Icon name="x" class="sm" />
                </span>
            })}
            {move || {
                let id = c.collection.get()?;
                c.collections.with(|cs| cs.iter().any(|x| x.parent_id == Some(id))).then(|| view! {
                    <label class="small sub-toggle" title="Auch Dokumente aus den Untersammlungen anzeigen">
                        <input type="checkbox" prop:checked=move || c.include_sub.get()
                            on:change=move |ev| c.include_sub.set(event_target_checked(&ev)) />
                        "inkl. Untersammlungen"
                    </label>
                })
            }}
            // Sammlung mit MuseScore-Dateien: als Notenmappe lesen
            {move || {
                c.collection.get()?;
                c.results.with(|r| r.iter().any(|d| crate::components::notenleser::is_score(&d.original_filename))).then(|| view! {
                    <button class="small" title="Alle MuseScore-Dateien dieser Sammlung in der Noten-Ansicht lesen (nach Titel sortiert)"
                        on:click=move |_| c.noten.set(Some(0))>
                        <Icon name="noten" class="sm" />"Noten lesen"
                    </button>
                })
            }}
            // Bilder und Videos der Liste als Diashow
            <crate::components::diashow::DiashowButton />
            {move || c.unfiled.get().then(|| view! {
                <span class="chip removable" on:click=move |_| c.unfiled.set(false)><Icon name="inbox" class="sm" />"Eingang"<Icon name="x" class="sm" /></span>
            })}
            {move || {
                let k = c.kind.get();
                (!k.is_empty()).then(|| view! {
                    <span class="chip removable" on:click=move |_| c.kind.set(String::new())>
                        <KindIcon kind=k.clone() class="sm" />{shared::kind_label(&k)}<Icon name="x" class="sm" />
                    </span>
                })
            }}
            {move || c.tag_filter.get().into_iter().map(|id| {
                let name = c.tags.with(|ts| ts.iter().find(|t| t.id == id).map(|t| t.name.clone()).unwrap_or_default());
                view! {
                    <span class="chip removable" on:click=move |_| c.tag_filter.update(|t| t.retain(|x| *x != id))>
                        <Icon name="tag" class="sm" />{name}<Icon name="x" class="sm" />
                    </span>
                }
            }).collect_view()}
            <crate::components::farm::FarmFilterChips />
            <crate::components::persons::PersonFilterChips />
        </div>
    }
}

fn bulk(c: Ctx, mut body: BulkUpdate, msg: &'static str) {
    spawn_local(async move {
        // Sammlungen oder Löschen: Unterdokumente mitnehmen?
        let n = crate::components::links::child_count(c, &body.ids);
        if n > 0 && (body.delete || !body.add_collections.is_empty() || !body.remove_collections.is_empty()) {
            let Some(w) = crate::components::links::ask_children(n).await else { return };
            body.with_children = w;
        }
        match c.api.send_empty("POST", "/api/documents/bulk", Some(&body)).await {
            Ok(()) => {
                c.notify(msg, false);
                c.checked.set(Default::default());
                c.load_meta();
                c.reload();
            }
            Err(e) => c.notify(e, true),
        }
    });
}

#[component]
fn BulkBar() -> impl IntoView {
    let c = ctx();
    let ids = move || c.checked.with(|s| s.iter().copied().collect::<Vec<_>>());
    let review = RwSignal::new(None);
    view! {
        <crate::components::suggestion_review::ReviewDialog open=review />
        <Show when=move || c.checked.with(|s| !s.is_empty())>
            <div class="bulkbar">
                <strong>{move || format!("{} ausgewählt", c.checked.with(|s| s.len()))}</strong>
                <crate::components::suggestion_review::ReviewButton on_open=move |g| review.set(Some(g)) />
                <crate::components::colltree::CollectionMenu label="+ Zu Sammlung hinzufügen …" on_pick=move |coll| {
                    bulk(c, BulkUpdate { ids: ids(), add_collections: vec![coll], ..Default::default() }, "Zur Sammlung hinzugefügt");
                } />
                <select on:change=move |ev| {
                    if let Ok(tag) = event_target_value(&ev).parse::<i64>() {
                        bulk(c, BulkUpdate { ids: ids(), add_tags: vec![tag], ..Default::default() }, "Tag hinzugefügt");
                    }
                }>
                    <option value="" selected>"# Tag hinzufügen …"</option>
                    {move || c.tags.get().into_iter().map(|t| view! { <option value=t.id.to_string()>{t.name}</option> }).collect_view()}
                </select>
                <crate::components::persons::PersonBulkSelect ids=Callback::new(move |_| ids()) />
                <crate::components::farm::FarmBulkSelect ids=Callback::new(move |_| ids()) />
                {move || c.collection.get().map(|coll| view! {
                    <button on:click=move |_| bulk(c, BulkUpdate { ids: ids(), remove_collections: vec![coll], ..Default::default() }, "Aus Sammlung entfernt")>
                        "Aus dieser Sammlung entfernen"
                    </button>
                })}
                <button class="danger" on:click=move |_| {
                    let n = c.checked.with_untracked(|s| s.len());
                    let what = if n == 1 { "1 Dokument".to_string() } else { format!("{n} Dokumente") };
                    crate::dialog::confirm_then(
                        crate::dialog::confirm(format!("{what} in den Papierkorb verschieben?"), "Im Papierkorb lassen sie sich wiederherstellen oder endgültig löschen.")
                            .ok("In den Papierkorb")
                            .danger(),
                        move || bulk(c, BulkUpdate { ids: ids(), delete: true, ..Default::default() }, "In den Papierkorb verschoben"),
                    );
                }>"Löschen"</button>
                <button class="link" on:click=move |_| c.checked.set(Default::default())>"Auswahl aufheben"</button>
            </div>
        </Show>
    }
}
