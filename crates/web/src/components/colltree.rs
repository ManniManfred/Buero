// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Sammlungen als auf- und zuklappbarer Baum zum Auswählen: Detailansicht
//! (Häkchen), Mehrfachauswahl (Klick) und Zugangsschlüssel (`mcp.rs`).

use std::collections::{HashMap, HashSet};

use leptos::prelude::*;
use shared::Collection;

use crate::components::sidebar::norm;
use crate::icons::Icon;
use crate::state::{collection_path, ctx};

/// Tiefer geht es nicht (Schutz vor Schleifen in `parent_id`)
const MAX_DEPTH: usize = 64;

/// Eine sichtbare Zeile des Baums
pub struct TreeRow {
    pub col: Collection,
    pub depth: usize,
    pub has_children: bool,
    pub open: bool,
    /// Lässt sich auf- und zuklappen (bei Suche bleibt der Weg zu den Treffern offen)
    pub can_toggle: bool,
}

/// Alle Vorfahren der genannten Sammlungen (ohne diese selbst)
pub fn ancestors(cs: &[Collection], ids: impl IntoIterator<Item = i64>) -> HashSet<i64> {
    let parents: HashMap<i64, Option<i64>> = cs.iter().map(|x| (x.id, x.parent_id)).collect();
    let mut out = HashSet::new();
    for id in ids {
        let mut cur = parents.get(&id).copied().flatten();
        while let Some(p) = cur {
            if !out.insert(p) {
                break;
            }
            cur = parents.get(&p).copied().flatten();
        }
    }
    out
}

/// Sammlungen, auf die der Suchtext passt: im Namen, mit „/“ im ganzen Pfad
pub fn matches(cs: &[Collection], filter: &str) -> HashSet<i64> {
    let f = norm(filter.trim());
    if f.is_empty() {
        return HashSet::new();
    }
    let in_path = |id: i64| norm(&collection_path(cs, id)).contains(&f);
    let by_path = f.contains('/');
    cs.iter()
        // Pfad: nur die Sammlung, in der der Treffer endet, nicht alles darunter
        .filter(|c| norm(&c.name).contains(&f) || (by_path && in_path(c.id) && !c.parent_id.is_some_and(in_path)))
        .map(|c| c.id)
        .collect()
}

/// Sammlungen in Baumreihenfolge, nur aufgeklappte Zweige. Mit Suchtext nur
/// Treffer und ihre Vorfahren; die Untersammlungen eines Treffers lassen sich
/// weiterhin aufklappen.
pub fn tree_rows(cs: &[Collection], expanded: &HashSet<i64>, filter: &str) -> Vec<TreeRow> {
    struct Walk<'a> {
        kids: HashMap<Option<i64>, Vec<&'a Collection>>,
        expanded: &'a HashSet<i64>,
        /// Bei Suche: Treffer und deren Vorfahren
        found: Option<(HashSet<i64>, HashSet<i64>)>,
        out: Vec<TreeRow>,
    }
    impl Walk<'_> {
        /// `below_match`: innerhalb eines Treffers ist alles zu sehen
        fn level(&mut self, parent: Option<i64>, depth: usize, below_match: bool) {
            if depth > MAX_DEPTH {
                return;
            }
            for k in self.kids.get(&parent).cloned().unwrap_or_default() {
                let (hit, on_path) = match &self.found {
                    Some((hits, path)) => (hits.contains(&k.id), path.contains(&k.id)),
                    None => (true, false),
                };
                if !(hit || on_path || below_match) {
                    continue;
                }
                let has_children = self.kids.contains_key(&Some(k.id));
                let open = has_children && (on_path || self.expanded.contains(&k.id));
                self.out.push(TreeRow { col: k.clone(), depth, has_children, open, can_toggle: has_children && !on_path });
                if open {
                    self.level(Some(k.id), depth + 1, below_match || hit);
                }
            }
        }
    }
    let mut kids: HashMap<Option<i64>, Vec<&Collection>> = HashMap::new();
    for c in cs {
        kids.entry(c.parent_id).or_default().push(c);
    }
    for v in kids.values_mut() {
        v.sort_by_key(|c| c.name.to_lowercase());
    }
    let found = (!filter.trim().is_empty()).then(|| {
        let hits = matches(cs, filter);
        let path = ancestors(cs, hits.iter().copied());
        (hits, path)
    });
    let mut w = Walk { kids, expanded, found, out: Vec::new() };
    w.level(None, 0, false);
    w.out
}

/// Suchtext und aufgeklappte Zweige eines Baums
#[derive(Clone, Copy)]
pub struct TreeState {
    pub filter: RwSignal<String>,
    pub expanded: RwSignal<HashSet<i64>>,
}

impl TreeState {
    pub fn new() -> Self {
        Self { filter: RwSignal::new(String::new()), expanded: RwSignal::new(HashSet::new()) }
    }
}

/// Der Baum selbst (das Suchfeld gehört zum jeweiligen Aufrufer).
/// Mit `checked` Häkchen je Sammlung, sonst wählt ein Klick genau eine aus.
#[component]
pub fn CollectionTree(
    state: TreeState,
    #[prop(optional, into)] checked: Option<Signal<Vec<i64>>>,
    /// Sammlung und ob sie gewählt (oder abgewählt) wurde
    #[prop(into)]
    on_pick: Callback<(i64, bool)>,
) -> impl IntoView {
    let c = ctx();
    view! {
        <div class="coll-tree">
            {move || {
                let chosen: HashSet<i64> = checked.map(|s| s.get().into_iter().collect()).unwrap_or_default();
                let filter = state.filter.get();
                let expanded = state.expanded.get();
                c.collections.with(|cs| {
                    let rows = tree_rows(cs, &expanded, &filter);
                    if rows.is_empty() {
                        let text = if cs.is_empty() { "Noch keine Sammlungen" } else { "Keine passende Sammlung" };
                        return view! { <p class="muted small">{text}</p> }.into_any();
                    }
                    let above_chosen = ancestors(cs, chosen.iter().copied());
                    rows.into_iter().map(|TreeRow { col, depth, has_children, open, can_toggle }| {
                        let id = col.id;
                        let read_only = col.read_only;
                        let on = chosen.contains(&id);
                        let hidden_chosen = has_children && !open && above_chosen.contains(&id);
                        let color = col.color.filter(|x| !x.is_empty()).map(|x| format!("color:{x}")).unwrap_or_default();
                        let label = view! {
                            <span class="coll-icon" style=color><Icon name=if open { "folder-open" } else { "folder" } class="sm" /></span>
                            <span class="ellipsis" title=col.name.clone()>{col.name.clone()}</span>
                            {hidden_chosen.then(|| view! { <span class="muted" title="Enthält zugeordnete Untersammlungen">"•"</span> })}
                        };
                        view! {
                            <div class="coll-tree-row" style=format!("padding-left: {}px", depth * 16)>
                                <button type="button" class="icon twisty" class:none=!has_children disabled=!can_toggle
                                    title=if open { "Zuklappen" } else { "Aufklappen" }
                                    aria-expanded=if open { "true" } else { "false" }
                                    on:click=move |_| state.expanded.update(|e| if !e.remove(&id) { e.insert(id); })>
                                    <Icon name=if open { "chevron-down" } else { "chevron-right" } class="sm" />
                                </button>
                                {if checked.is_some() {
                                    view! {
                                        <label class="coll-tree-name">
                                            <input type="checkbox" prop:checked=on disabled=read_only on:change=move |ev| {
                                                // Das Häkchen folgt der gespeicherten Zuordnung (Rückfrage
                                                // abgebrochen, Fehler: bleibt, wie es war)
                                                let want = event_target_checked(&ev);
                                                event_target::<web_sys::HtmlInputElement>(&ev).set_checked(on);
                                                on_pick.run((id, want));
                                            } />
                                            {label}
                                        </label>
                                    }.into_any()
                                } else {
                                    view! {
                                        <button type="button" class="coll-tree-name" disabled=read_only on:click=move |_| on_pick.run((id, true))>{label}</button>
                                    }.into_any()
                                }}
                            </div>
                        }
                    }).collect_view().into_any()
                })
            }}
        </div>
    }
}

/// Knopf mit aufklappbarem Baum: eine Sammlung wählen (Mehrfachauswahl)
#[component]
pub fn CollectionMenu(label: &'static str, #[prop(into)] on_pick: Callback<i64>) -> impl IntoView {
    let c = ctx();
    let open = RwSignal::new(false);
    // Aufgeklappte Zweige bleiben für das nächste Mal erhalten
    let state = TreeState::new();
    let input = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        // Nicht auf dem Smartphone: die Bildschirmtastatur würde den Baum verdecken
        let wide = window().inner_width().ok().and_then(|w| w.as_f64()).is_some_and(|w| w > 900.0);
        if let Some(el) = input.get().filter(|_| wide) {
            let _ = el.focus();
        }
    });
    let pick = move |id: i64| {
        open.set(false);
        on_pick.run(id);
    };
    view! {
        <div class="coll-menu" on:keydown=move |ev| {
            if ev.key() == "Escape" && open.get_untracked() {
                ev.stop_propagation();
                open.set(false);
            }
        }>
            <button type="button" aria-expanded=move || if open.get() { "true" } else { "false" } on:click=move |_| {
                state.filter.set(String::new());
                open.update(|o| *o = !*o);
            }>{label}<Icon name="chevron-down" class="sm" /></button>
            <Show when=move || open.get()>
                <div class="coll-menu-bg" on:click=move |_| open.set(false)></div>
                <div class="card coll-menu-panel" tabindex="-1">
                    <input node_ref=input type="search" placeholder="Sammlung suchen …" spellcheck="false"
                        prop:value=move || state.filter.get()
                        on:input=move |ev| state.filter.set(event_target_value(&ev))
                        on:keydown=move |ev| if ev.key() == "Enter" {
                            ev.prevent_default();
                            // Nur bei eindeutigem Treffer
                            let hits = c.collections.with_untracked(|cs| state.filter.with_untracked(|f| matches(cs, f).into_iter().filter(|id| !cs.iter().any(|x| x.id == *id && x.read_only)).collect::<HashSet<_>>()));
                            if let (1, Some(id)) = (hits.len(), hits.into_iter().next()) { pick(id); }
                        } />
                    <CollectionTree state=state on_pick=move |(id, _)| pick(id) />
                </div>
            </Show>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coll(id: i64, parent_id: Option<i64>, name: &str) -> Collection {
        Collection { id, parent_id, name: name.into(), color: None, document_count: 0, ai_locked: false, read_only: false }
    }

    fn sample() -> Vec<Collection> {
        vec![
            coll(1, None, "Wohnung"),
            coll(2, None, "Finanzen"),
            coll(3, Some(2), "Rechnungen"),
            coll(4, Some(3), "2026"),
            coll(5, Some(2), "Bank"),
            coll(6, Some(1), "Schlüssel"),
        ]
    }

    fn ids(cs: &[Collection], expanded: &[i64], filter: &str) -> Vec<(i64, usize)> {
        tree_rows(cs, &expanded.iter().copied().collect(), filter).iter().map(|r| (r.col.id, r.depth)).collect()
    }

    #[test]
    fn collapsed_and_expanded() {
        let cs = sample();
        assert_eq!(ids(&cs, &[], ""), [(2, 0), (1, 0)]);
        assert_eq!(ids(&cs, &[2], ""), [(2, 0), (5, 1), (3, 1), (1, 0)]);
        // Offener Zweig in einem zugeklappten bleibt verborgen
        assert_eq!(ids(&cs, &[3], ""), [(2, 0), (1, 0)]);
    }

    #[test]
    fn search_shows_path_and_keeps_matches_expandable() {
        let cs = sample();
        assert_eq!(ids(&cs, &[], "rechn"), [(2, 0), (3, 1)]);
        assert_eq!(ids(&cs, &[3], "rechn"), [(2, 0), (3, 1), (4, 2)]);
        let rows = tree_rows(&cs, &HashSet::new(), "rechn");
        assert_eq!(rows.iter().map(|r| r.can_toggle).collect::<Vec<_>>(), [false, true]);
        assert_eq!(ids(&cs, &[], "SCHLUSSEL"), [(1, 0), (6, 1)]);
        assert_eq!(ids(&cs, &[], "finanzen / bank"), [(2, 0), (5, 1)]);
        assert_eq!(matches(&cs, "finanzen / rechn"), HashSet::from([3]));
        assert!(ids(&cs, &[], "xyz").is_empty());
    }

    #[test]
    fn ancestors_survive_loops() {
        assert_eq!(ancestors(&sample(), [4]), HashSet::from([3, 2]));
        let ring = vec![coll(1, Some(2), "a"), coll(2, Some(1), "b")];
        assert_eq!(ancestors(&ring, [1]), HashSet::from([1, 2]));
    }
}
