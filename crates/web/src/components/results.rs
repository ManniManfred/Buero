// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use leptos::prelude::*;
use shared::DocumentSummary;
use wasm_bindgen::prelude::*;

use crate::components::sidebar::DRAG_MIME;
use crate::icons::{Icon, KindIcon};
use crate::state::{ctx, Ctx};
use crate::util::{format_date, format_size, format_ts, status_label};

#[component]
pub fn Results() -> impl IntoView {
    let c = ctx();
    crate::components::suggestions::watch(c);
    let all_checked = move || {
        let n = c.results.with(|r| r.len());
        n > 0 && c.checked.with(|s| s.len()) >= n
    };
    let list = NodeRef::<leptos::html::Div>::new();
    view! {
        <div class="results" id="results" tabindex="0" node_ref=list on:keydown=move |ev| on_key(c, &ev)>
            <PullRefresh list=list />
            <crate::components::todos::TodoHits />
            <Show when=move || !c.results.with(|r| r.is_empty())
                fallback=move || view! {
                    <div class="empty">
                        {move || if c.loading.get() { "Suche …".to_string() }
                            else if c.query.with(|q| q.trim().is_empty()) { "Keine Dokumente. Dateien einfach hierher ziehen oder „Hochladen“ klicken.".to_string() }
                            else { "Nichts gefunden.".to_string() }}
                    </div>
                }>
                <div class="result-head">
                    <input type="checkbox" title="Alle auswählen" prop:checked=all_checked
                        on:change=move |ev| {
                            if event_target_checked(&ev) {
                                c.checked.set(c.results.with_untracked(|r| r.iter().map(|d| d.id).collect()));
                            } else {
                                c.checked.set(Default::default());
                            }
                        } />
                </div>
                <For each=move || c.results.get() key=|d| (d.id, d.version, d.updated_at, d.extract_status.clone(), d.snippet.clone(), d.collection_ids.clone(), d.tag_ids.clone(), d.farm_ids.clone(), d.person_ids.clone(), d.parent_id, d.child_count) let:doc>
                    <ResultRow doc=doc />
                </For>
                <Show when=move || (c.results.with(|r| r.len()) as u64) < c.total.get()>
                    <button class="more" on:click=move |_| c.search(true)>
                        {move || format!("Weitere laden ({} von {})", c.results.with(|r| r.len()), c.total.get())}
                    </button>
                </Show>
            </Show>
        </div>
    }
}

/// Auf dem Touchscreen die Liste herunterziehen: Dokumente und Seitenleiste neu laden.
/// Häkchen und Markierung bleiben (anders als bei `Ctx::reload`).
#[component]
fn PullRefresh(list: NodeRef<leptos::html::Div>) -> impl IntoView {
    let c = ctx();
    let mark = NodeRef::<leptos::html::Div>::new();
    let pulled = RwSignal::new(false);
    // Eine schnelle Antwort soll trotzdem zu sehen sein
    let hold = RwSignal::new(false);
    let busy = Memo::new(move |_| pulled.get() && (hold.get() || c.loading.get()));
    Effect::new(move |_| {
        if !busy.get() {
            pulled.set(false);
        }
    });
    Effect::new(move |_| {
        let (Some(list), Some(mark)) = (list.get(), mark.get()) else { return };
        let on_pull = Closure::<dyn FnMut()>::new(move || {
            if pulled.try_get_untracked() != Some(false) {
                return;
            }
            hold.set(true);
            pulled.set(true);
            c.search(false);
            c.load_meta();
            set_timeout(move || { hold.try_set(false); }, std::time::Duration::from_millis(500));
        });
        crate::js::pull_refresh(&list, &mark, on_pull.as_ref().unchecked_ref());
        // Lebt so lange wie die Liste, an der die Ereignisse hängen
        on_pull.forget();
    });
    view! {
        <div class="pull-refresh" class:busy=busy node_ref=mark aria-hidden="true">
            <span><Icon name="rotate" /></span>
        </div>
    }
}

/// Tastatur der Liste wie in einem Dateimanager: Pfeiltasten, Pos1 und Ende markieren (Umschalt erweitert,
/// Strg bewegt nur die Zeile), Leertaste hakt die markierten Dokumente an, Eingabe öffnet.
fn on_key(c: Ctx, ev: &web_sys::KeyboardEvent) {
    let (shift, ctrl) = (ev.shift_key(), ev.ctrl_key() || ev.meta_key());
    let key = ev.key();
    // Knöpfe und Kästchen behandeln Leertaste und Eingabe selbst
    let on_control = event_target::<web_sys::Element>(ev).closest("button, input, select, a").ok().flatten().is_some();
    let cursor = c.mark_cursor.get_untracked().or_else(|| c.selected.get_untracked());
    match key.as_str() {
        "ArrowDown" | "ArrowUp" | "Home" | "End" if !ev.alt_key() => {
            let target = c.results.with_untracked(|r| {
                let last = r.len().checked_sub(1)?;
                let pos = cursor.and_then(|id| r.iter().position(|d| d.id == id));
                let i = match (key.as_str(), pos) {
                    ("Home", _) => 0,
                    ("End", _) => last,
                    ("ArrowDown", Some(p)) => (p + 1).min(last),
                    (_, Some(p)) => p.saturating_sub(1),
                    (_, None) => if key == "ArrowUp" { last } else { 0 },
                };
                Some(r[i].id)
            });
            let Some(id) = target else { return };
            ev.prevent_default();
            if shift {
                c.mark_range(id, ctrl);
            } else if ctrl {
                c.mark_cursor.set(Some(id));
            } else {
                c.mark_only(id);
            }
            focus_list();
            if let Some(row) = document().get_element_by_id(&format!("doc-{id}")) {
                crate::js::scroll_nearest(&row);
            }
        }
        " " if !on_control => {
            match cursor {
                Some(id) if ctrl => c.mark_toggle(id),
                _ if c.marked.with_untracked(|m| m.is_empty()) => return,
                _ => c.check_marked(),
            }
            ev.prevent_default();
        }
        "Enter" if !on_control => if let Some(id) = cursor {
            ev.prevent_default();
            c.selected.set(Some(id));
        },
        "a" | "A" if ctrl && !shift => {
            ev.prevent_default();
            c.marked.set(c.results.with_untracked(|r| r.iter().map(|d| d.id).collect()));
        }
        // Erst die Markierung aufheben; das nächste Esc schließt die Detailansicht
        "Escape" if c.marked.with_untracked(|m| m.len() > 1) => {
            ev.stop_propagation();
            c.clear_marks();
        }
        _ => {}
    }
}

/// Tastatur der Liste zuordnen (nach einem Klick in eine Zeile oder auf ein Kästchen)
fn focus_list() {
    if let Some(el) = document().get_element_by_id("results") {
        crate::js::focus_quiet(&el);
    }
}

#[component]
fn ResultRow(doc: DocumentSummary) -> impl IntoView {
    let c = ctx();
    let id = doc.id;
    let is_checked = move || c.checked.with(|s| s.contains(&id));
    let thumb = doc
        .has_thumbnail
        .then(|| c.api.file_url(&format!("/api/documents/{id}/thumbnail?v={}", doc.updated_at)));
    // Bei Mails Sendedatum mit Uhrzeit, sonst fachliches Datum bzw. Upload
    let date = match (doc.email_sent_at, doc.document_date.as_deref()) {
        (Some(ts), _) => format_ts(ts),
        (None, Some(d)) => format_date(d),
        (None, None) => format_ts(doc.created_at),
    };
    let status = status_label(&doc.extract_status);
    let kind = doc.kind.clone();
    let collections = doc.collection_ids.clone();
    let tags = doc.tag_ids.clone();
    let farm = doc.farm_ids.clone();
    let persons = doc.person_ids.clone();
    let snippet = doc.snippet.clone();
    let drop_target = RwSignal::new(false);
    let parent = doc.parent_id.map(|p| (p, doc.parent_title.clone().unwrap_or_default()));
    let child_count = doc.child_count;
    let is_audio = doc.kind == "audio";
    let audio_url = c.api.file_url(&format!("/api/documents/{id}/file?v={}", doc.version));
    let audio_title = doc.title.clone();
    let p = crate::player::player();
    let this_playing = move || p.doc.get() == Some(id) && p.playing.get();

    view! {
        <div class="row" id=format!("doc-{id}") class:marked=move || c.marked.with(|m| m.contains(&id))
            class:cursor=move || c.mark_cursor.get() == Some(id)
            class:selected=move || c.selected.get() == Some(id) class:checked=is_checked
            class:playing=move || p.doc.get() == Some(id)
            draggable="true"
            on:dragstart=move |ev| {
                // Angehakte bzw. markierte Dokumente ziehen, wenn dieses dazugehört, sonst nur dieses
                let ids: Vec<i64> = [c.checked, c.marked].iter()
                    .find(|s| s.with_untracked(|s| s.contains(&id)))
                    .map(|s| s.with_untracked(|s| s.iter().copied().collect()))
                    .unwrap_or_else(|| vec![id]);
                if let Some(dt) = ev.data_transfer() {
                    let s = ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
                    let _ = dt.set_data(DRAG_MIME, &s);
                    dt.set_effect_allowed("copy");
                }
            }
            on:dragover=move |ev| {
                if ev.data_transfer().is_some_and(|dt| dt.types().includes(&DRAG_MIME.into(), 0)) {
                    ev.prevent_default();
                    drop_target.set(true);
                }
            }
            on:dragleave=move |_| drop_target.set(false)
            on:drop={
                let title = doc.title.clone();
                move |ev| {
                    drop_target.set(false);
                    let Some(dt) = ev.data_transfer() else { return };
                    let Ok(data) = dt.get_data(DRAG_MIME) else { return };
                    ev.prevent_default();
                    let ids: Vec<i64> = data.split(',').filter_map(|s| s.parse().ok()).collect();
                    crate::components::links::drop_on_document(c, ids, id, title.clone());
                }
            }
            class:drop-target=move || drop_target.get()
            // Umschalt + Klick soll keinen Text markieren
            on:mousedown=move |ev| if ev.shift_key() { ev.prevent_default() }
            on:click=move |ev| {
                let ctrl = ev.ctrl_key() || ev.meta_key();
                if ev.shift_key() {
                    c.mark_range(id, ctrl);
                } else if ctrl {
                    c.mark_toggle(id);
                } else {
                    c.mark_only(id);
                    c.selected.set(Some(id));
                }
                focus_list();
            }>
            <input type="checkbox" title="Anhaken (gilt für alle markierten Dokumente; Leertaste)" prop:checked=is_checked
                // click statt change: nur dort ist die Umschalttaste bekannt (kommt auch bei der Leertaste)
                on:click=move |ev| {
                    ev.stop_propagation();
                    c.check_click(id, event_target_checked(&ev), ev.shift_key());
                    // Mit der Maus (detail > 0): danach gilt die Leertaste wieder der Markierung
                    if ev.detail() > 0 { focus_list(); }
                } />
            <div class="thumb">
                {match thumb {
                    Some(src) => view! { <img src=src loading="lazy" alt="" /> }.into_any(),
                    None => view! { <KindIcon kind=kind.clone() class="kind-icon" /> }.into_any(),
                }}
                {is_audio.then(|| view! {
                    <button class="thumb-play" title=move || if this_playing() { "Pause" } else { "Abspielen" }
                        on:click=move |ev| {
                            ev.stop_propagation();
                            crate::player::toggle(p, id, &audio_url, &audio_title);
                        }>
                        {move || if this_playing() { view! { <Icon name="pause" /> } } else { view! { <Icon name="play" /> } }}
                    </button>
                })}
            </div>
            <div class="row-body">
                <div class="row-title">
                    <span class="title">{doc.title.clone()}</span>
                    {move || crate::offline::offline().has_doc(id).then(|| view! {
                        <span class="offline-mark" title="Offline verfügbar"><Icon name="cloud-download" class="sm" /></span>
                    })}
                    {(!status.is_empty()).then(|| view! { <span class="badge" class:bad=doc.extract_status == "failed">{status}</span> })}
                </div>
                {parent.map(|(pid, ptitle)| view! {
                    <button class="link small parent-ref" title="Übergeordnetes Dokument öffnen"
                        on:click=move |ev| { ev.stop_propagation(); c.selected.set(Some(pid)); }>
                        <Icon name="layers" class="sm" />{format!("Unterdokument von „{ptitle}“")}
                    </button>
                })}
                {snippet.map(|s| view! { <div class="snippet" inner_html=s></div> })}
                <div class="meta">
                    {doc.email_from.clone().map(|f| view! {
                        <span class="sender" title=f.clone()>
                            <Icon name="email" class="sm" />
                            <span class="ellipsis">{crate::components::email::short(&f)}</span>
                        </span>
                    })}
                    <span>{date}</span>
                    <span>{format_size(doc.size)}</span>
                    {doc.page_count.filter(|p| *p > 1).map(|p| view! { <span>{format!("{p} Seiten")}</span> })}
                    <span class="ellipsis filename">{doc.original_filename.clone()}</span>
                    {(doc.version > 1).then(|| view! { <span>{format!("v{}", doc.version)}</span> })}
                </div>
                <div class="chips">
                    {collections.into_iter().map(|cid| view! {
                        <span class="chip coll" on:click=move |ev| { ev.stop_propagation(); c.unfiled.set(false); c.collection.set(Some(cid)); }>
                            <Icon name="folder" class="sm" />{move || c.collection_label(cid)}
                        </span>
                    }).collect_view()}
                    {tags.into_iter().map(|tid| {
                        let tag = move || c.tags.with(|ts| ts.iter().find(|t| t.id == tid).cloned());
                        view! {
                            <span class="chip tag"
                                style=move || tag().and_then(|t| t.color).map(|col| format!("--tag: {col}")).unwrap_or_default()
                                on:click=move |ev| {
                                    ev.stop_propagation();
                                    c.tag_filter.update(|f| if !f.contains(&tid) { f.push(tid) });
                                }>"#"{move || tag().map(|t| t.name).unwrap_or_default()}</span>
                        }
                    }).collect_view()}
                    <crate::components::farm::FarmRowChips ids=farm />
                    <crate::components::persons::PersonRowChips ids=persons />
                </div>
                <crate::components::suggestions::RowSuggestion id=id />
                {(child_count > 0).then(|| view! { <crate::components::links::ChildToggle id=id count=child_count /> })}
            </div>
        </div>
    }
}
