// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Einstellungen für den KI-Zugang (MCP): Zugangsschlüssel verwalten und auf
//! Sammlungen einschränken.

use std::collections::HashSet;

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{ApiToken, ApiTokenCreated, ApiTokenInput, ApiTokenScope, ApiTokenUpdate, Collection};

use crate::state::ctx;
use crate::util::format_ts;

#[component]
pub fn McpSection() -> impl IntoView {
    let c = ctx();
    let tokens = RwSignal::new(Vec::<ApiToken>::new());
    // Frisch angelegter Schlüssel (wird nur einmal angezeigt)
    let created = RwSignal::new(None::<ApiTokenCreated>);

    let load = move || {
        spawn_local(async move {
            match c.api.get::<Vec<ApiToken>>("/api/mcp/tokens").await {
                Ok(t) => tokens.set(t),
                Err(e) => c.notify(e, true),
            }
        });
    };
    load();

    let endpoint = move || {
        let base = c.api.base.get();
        let base = if base.is_empty() { window().location().origin().unwrap_or_default() } else { base };
        format!("{base}/mcp")
    };
    let locked = move || c.collections.with(|cs| cs.iter().filter(|x| x.ai_locked).map(|x| x.name.clone()).collect::<Vec<_>>());

    let create = move |_| {
        spawn_local(async move {
            let Some(a) = crate::dialog::prompt("Neuer Zugangsschlüssel", "Name, z. B. „Claude Code Laptop“")
                .value("Claude Code")
                .check("Darf auch hochladen, Tags vergeben, einordnen und fehlende Daten eintragen (Bearbeiten und Löschen lassen sich danach einzeln erlauben)", false)
                .ok("Anlegen")
                .ask()
                .await
            else {
                return;
            };
            let (name, can_upload) = (a.value.trim().to_string(), a.checked);
            match c.api.send::<_, ApiTokenCreated>("POST", "/api/mcp/tokens", &ApiTokenInput { name, can_upload, collections: None }).await {
                Ok(t) => {
                    created.set(Some(t));
                    load();
                }
                Err(e) => c.notify(e, true),
            }
        });
    };

    let revoke = move |t: ApiToken| {
        spawn_local(async move {
            if !crate::dialog::confirm(format!("Zugang „{}“ widerrufen?", t.name), "Programme mit diesem Schlüssel verlieren sofort den Zugriff.")
                .ok("Widerrufen")
                .danger()
                .ask_ok()
                .await
            {
                return;
            }
            match c.api.send_empty::<()>("DELETE", &format!("/api/mcp/tokens/{}", t.id), None).await {
                Ok(()) => {
                    if created.with_untracked(|n| n.as_ref().is_some_and(|n| n.info.id == t.id)) {
                        created.set(None);
                    }
                    load();
                }
                Err(e) => c.notify(e, true),
            }
        });
    };

    // Ein Recht eines Schlüssels setzen; „Löschen“ erst nach Rückfrage
    let set_perm = move |t: ApiToken, perm: &'static str, on: bool| {
        spawn_local(async move {
            if perm == "delete"
                && on
                && !crate::dialog::confirm(
                    format!("„{}“ das Löschen erlauben?", t.name),
                    "Der KI-Assistent kann damit sichtbare Dokumente samt aller Versionen endgültig löschen – \
                     es gibt keinen Papierkorb.",
                )
                .ok("Erlauben")
                .danger()
                .ask_ok()
                .await
            {
                load();
                return;
            }
            let mut body = ApiTokenUpdate::default();
            match perm {
                "upload" => body.can_upload = Some(on),
                "edit" => body.can_edit = Some(on),
                _ => body.can_delete = Some(on),
            }
            match c.api.send_empty("PATCH", &format!("/api/mcp/tokens/{}", t.id), Some(&body)).await {
                Ok(()) => load(),
                Err(e) => {
                    c.notify(e, true);
                    load();
                }
            }
        });
    };

    // Sammlungsauswahl eines Schlüssels: (Schlüssel, `None` = alle, sonst die gewählten)
    let editing = RwSignal::new(None::<(i64, Option<HashSet<i64>>)>);
    let save_scope = move |id: i64, sel: Option<HashSet<i64>>| {
        spawn_local(async move {
            let body = ApiTokenScope {
                collections: sel.map(|s| {
                    let mut v: Vec<i64> = s.into_iter().collect();
                    v.sort_unstable();
                    v
                }),
            };
            match c.api.send_empty("PUT", &format!("/api/mcp/tokens/{id}/collections"), Some(&body)).await {
                Ok(()) => {
                    editing.set(None);
                    load();
                }
                Err(e) => c.notify(e, true),
            }
        });
    };
    let scope_label = move |t: &ApiToken| match &t.collections {
        None => "Alle Sammlungen".to_string(),
        Some(v) if v.is_empty() => "Keine Sammlung".to_string(),
        Some(v) => c.collections.with(|cs| {
            let names: Vec<String> = v.iter().map(|id| crate::state::collection_path(cs, *id)).collect();
            names.join(", ")
        }),
    };

    let command = move |token: &str| {
        format!("claude mcp add --transport http buero {} --header \"Authorization: Bearer {token}\"", endpoint())
    };

    view! {
        <h3>"KI-Zugang (MCP)"</h3>
        <p class="muted small">
            "KI-Assistenten wie Claude können über "<code>{endpoint}</code>" Dokumente suchen, den erkannten Text lesen und Originaldateien herunterladen – "
            "nur mit einem Zugangsschlüssel von hier, normalerweise nur lesend. Schlüssel mit „Hochladen“ dürfen zusätzlich "
            "Dokumente hochladen, Tags vergeben, in Sammlungen einordnen und ein fehlendes Datum eintragen. "
            "Mit „Bearbeiten“ dürfen sie Titel, Notiz, Datum, Tags und Sammlungen von Dokumenten ändern, "
            "mit „Löschen“ Dokumente endgültig löschen (ohne Papierkorb). Gelesene Inhalte gehen an den Anbieter des Assistenten. "
            "Sammlungen lassen sich über „Bearbeiten“ sperren; ihre Dokumente (samt Untersammlungen) liefert der Zugang nie aus. "
            "Jeden Schlüssel kann man außerdem auf ausgewählte Sammlungen (samt Untersammlungen) beschränken – "
            "er sieht dann nur deren Dokumente, nicht den Eingang, und lädt nur dorthin hoch."
        </p>
        <p class="small">
            {move || {
                let l = locked();
                if l.is_empty() { "Gesperrt: keine Sammlung".to_string() } else { format!("Gesperrt: {}", l.join(", ")) }
            }}
        </p>
        <Show when=move || created.with(Option::is_some)>
            {move || created.get().map(|t| {
                let cmd = command(&t.token);
                let cmd2 = cmd.clone();
                view! {
                    <div class="token-new small">
                        <strong>"Neuer Zugang „"{t.info.name.clone()}"“ – der Schlüssel wird nur jetzt angezeigt:"</strong>
                        <code>{t.token.clone()}</code>
                        "In Claude Code einrichten:"
                        <code>{cmd}</code>
                        <button on:click=move |_| {
                            let cmd = cmd2.clone();
                            spawn_local(async move {
                                if crate::js::copy(&cmd).await { c.notify("Befehl kopiert", false); }
                            });
                        }><crate::icons::Icon name="copy" />"Befehl kopieren"</button>
                        <button on:click=move |_| created.set(None)>"Ausblenden"</button>
                    </div>
                }
            })}
        </Show>
        <ul class="token-list small">
            <For each=move || tokens.get() key=|t| (t.id, t.can_upload, t.can_edit, t.can_delete, t.collections.clone()) let:t>
                <li class="token-row">
                    <crate::icons::Icon name="lock" class="sm" />
                    <span class="grow">{t.name.clone()}</span>
                    <label class="muted token-perm" title="Darf Dokumente hochladen, Tags vergeben und in Sammlungen einordnen">
                        <input type="checkbox" prop:checked=t.can_upload on:change={
                            let t = t.clone();
                            move |ev| set_perm(t.clone(), "upload", event_target_checked(&ev))
                        } />
                        "Hochladen"
                    </label>
                    <label class="muted token-perm" title="Darf Titel, Notiz, Datum, Tags und Sammlungen von Dokumenten ändern">
                        <input type="checkbox" prop:checked=t.can_edit on:change={
                            let t = t.clone();
                            move |ev| set_perm(t.clone(), "edit", event_target_checked(&ev))
                        } />
                        "Bearbeiten"
                    </label>
                    <label class="muted token-perm" title="Darf Dokumente endgültig löschen (kein Papierkorb)">
                        <input type="checkbox" prop:checked=t.can_delete on:change={
                            let t = t.clone();
                            move |ev| set_perm(t.clone(), "delete", event_target_checked(&ev))
                        } />
                        "Löschen"
                    </label>
                    <button class="link token-scope" title="Auf welche Sammlungen dieser Schlüssel zugreifen darf" on:click={
                        let t = t.clone();
                        move |_| {
                            let open = editing.with_untracked(|e| e.as_ref().is_some_and(|(id, _)| *id == t.id));
                            editing.set(if open {
                                None
                            } else {
                                Some((t.id, t.collections.as_ref().map(|v| v.iter().copied().collect())))
                            });
                        }
                    }>
                        <crate::icons::Icon name="folder" class="sm" />
                        {
                            let t = t.clone();
                            move || scope_label(&t)
                        }
                    </button>
                    <span class="muted">
                        {match t.last_used_at {
                            Some(ts) => format!("zuletzt {}", format_ts(ts)),
                            None => "nie benutzt".to_string(),
                        }}
                    </span>
                    <button class="icon" title="Widerrufen" on:click={
                        let t = t.clone();
                        move |_| revoke(t.clone())
                    }><crate::icons::Icon name="trash" class="sm" /></button>
                    {
                        let id = t.id;
                        move || editing.with(|e| e.as_ref().is_some_and(|(e, _)| *e == id)).then(|| view! {
                            <ScopeEditor editing=editing on_save=move |sel| save_scope(id, sel) />
                        })
                    }
                </li>
            </For>
        </ul>
        <button on:click=create><crate::icons::Icon name="plus" />"Zugangsschlüssel anlegen"</button>
    }
}

/// Sichtbare Zeile im Auswahlbaum
struct TreeRow {
    col: Collection,
    depth: usize,
    has_children: bool,
    open: bool,
}

/// Sammlungen in Baumreihenfolge, nur aufgeklappte Zweige. Mit Suchtext nur
/// Treffer und ihre Vorfahren, dann alles aufgeklappt.
fn tree_rows(cs: &[Collection], expanded: &HashSet<i64>, filter: &str) -> Vec<TreeRow> {
    use std::collections::HashMap;
    let mut kids: HashMap<Option<i64>, Vec<&Collection>> = HashMap::new();
    for c in cs {
        kids.entry(c.parent_id).or_default().push(c);
    }
    for v in kids.values_mut() {
        v.sort_by_key(|c| c.name.to_lowercase());
    }
    let filter = filter.trim().to_lowercase();
    // Bei Suche: Treffer samt Vorfahren
    let shown: Option<HashSet<i64>> = (!filter.is_empty()).then(|| {
        let mut set = HashSet::new();
        for c in cs.iter().filter(|c| c.name.to_lowercase().contains(&filter)) {
            let mut cur = Some(c.id);
            let mut guard = 0;
            while let Some(id) = cur {
                if !set.insert(id) || guard > 64 {
                    break;
                }
                cur = cs.iter().find(|x| x.id == id).and_then(|x| x.parent_id);
                guard += 1;
            }
        }
        set
    });
    #[allow(clippy::too_many_arguments)]
    fn walk(
        kids: &HashMap<Option<i64>, Vec<&Collection>>,
        parent: Option<i64>,
        depth: usize,
        expanded: &HashSet<i64>,
        shown: &Option<HashSet<i64>>,
        out: &mut Vec<TreeRow>,
    ) {
        if depth > 32 {
            return;
        }
        for k in kids.get(&parent).into_iter().flatten() {
            if shown.as_ref().is_some_and(|s| !s.contains(&k.id)) {
                continue;
            }
            let has_children = kids.get(&Some(k.id)).is_some_and(|v| !v.is_empty());
            let open = has_children && (shown.is_some() || expanded.contains(&k.id));
            out.push(TreeRow { col: (*k).clone(), depth, has_children, open });
            if open {
                walk(kids, Some(k.id), depth + 1, expanded, shown, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(&kids, None, 0, expanded, &shown, &mut out);
    out
}

/// Auswahl der Sammlungen eines Schlüssels. Eine gewählte Sammlung gibt ihre
/// Untersammlungen mit frei; gesperrte bleiben trotzdem unsichtbar.
#[component]
fn ScopeEditor(
    editing: RwSignal<Option<(i64, Option<HashSet<i64>>)>>,
    #[prop(into)] on_save: Callback<Option<HashSet<i64>>>,
) -> impl IntoView {
    let c = ctx();
    // Aufgeklappt: anfangs die Vorfahren der gewählten Sammlungen, damit die Auswahl sichtbar ist
    let expanded = RwSignal::new({
        let chosen: Vec<i64> = editing.with_untracked(|e| {
            e.as_ref().and_then(|(_, s)| s.as_ref()).map(|s| s.iter().copied().collect()).unwrap_or_default()
        });
        c.collections.with_untracked(|cs| {
            let mut open = HashSet::new();
            for id in chosen {
                let mut cur = cs.iter().find(|x| x.id == id).and_then(|x| x.parent_id);
                let mut guard = 0;
                while let Some(p) = cur {
                    if !open.insert(p) || guard > 64 {
                        break;
                    }
                    cur = cs.iter().find(|x| x.id == p).and_then(|x| x.parent_id);
                    guard += 1;
                }
            }
            open
        })
    });
    let filter = RwSignal::new(String::new());
    let sel = move || editing.with(|e| e.as_ref().and_then(|(_, s)| s.clone()));
    let all = move || editing.with(|e| e.as_ref().is_some_and(|(_, s)| s.is_none()));
    let set_all = move |v: bool| {
        editing.update(|e| {
            if let Some((_, s)) = e {
                *s = if v { None } else { Some(s.take().unwrap_or_default()) };
            }
        })
    };
    let toggle = move |id: i64, on: bool| {
        editing.update(|e| {
            if let Some((_, Some(s))) = e {
                if on {
                    s.insert(id);
                } else {
                    s.remove(&id);
                }
            }
        })
    };
    // Ist eine Sammlung über einen Vorfahren schon freigegeben bzw. gesperrt?
    let ancestor = move |cs: &[Collection], id: i64, f: &dyn Fn(&Collection) -> bool| {
        let mut cur = cs.iter().find(|x| x.id == id).and_then(|x| x.parent_id);
        let mut guard = 0;
        while let Some(p) = cur {
            let Some(x) = cs.iter().find(|x| x.id == p) else { break };
            if f(x) {
                return true;
            }
            cur = x.parent_id;
            guard += 1;
            if guard > 64 {
                break;
            }
        }
        false
    };

    view! {
        <div class="token-scope-edit">
            <label class="token-perm">
                <input type="radio" prop:checked=all on:change=move |_| set_all(true) />
                "Alle Sammlungen (außer gesperrten), auch Dokumente ohne Sammlung"
            </label>
            <label class="token-perm">
                <input type="radio" prop:checked=move || !all() on:change=move |_| set_all(false) />
                "Nur ausgewählte Sammlungen (samt Untersammlungen):"
            </label>
            <Show when=move || !all()>
                <div class="token-scope-tools">
                    <input type="search" placeholder="Sammlung suchen …" prop:value=move || filter.get()
                           on:input=move |ev| filter.set(event_target_value(&ev)) />
                    <button class="link" title="Alle Zweige aufklappen" on:click=move |_| {
                        let all: HashSet<i64> = c.collections.with_untracked(|cs| cs.iter().filter_map(|x| x.parent_id).collect());
                        expanded.set(all);
                    }>"Alle aufklappen"</button>
                    <button class="link" title="Alle Zweige zuklappen" on:click=move |_| expanded.set(HashSet::new())>"Alle zuklappen"</button>
                </div>
                <div class="token-scope-tree">
                    {move || {
                        let s = sel().unwrap_or_default();
                        let f = filter.get();
                        let open_set = expanded.get();
                        c.collections.with(|cs| {
                            if cs.is_empty() {
                                return view! { <p class="muted">"Noch keine Sammlungen"</p> }.into_any();
                            }
                            let rows = tree_rows(cs, &open_set, &f);
                            if rows.is_empty() {
                                return view! { <p class="muted">"Keine passende Sammlung"</p> }.into_any();
                            }
                            let searching = !f.trim().is_empty();
                            rows
                                .into_iter()
                                .map(|TreeRow { col, depth, has_children, open }| {
                                    let id = col.id;
                                    let locked = col.ai_locked || ancestor(cs, id, &|x| x.ai_locked);
                                    let inherited = !locked && ancestor(cs, id, &|x| s.contains(&x.id));
                                    let checked = !locked && (inherited || s.contains(&id));
                                    // Gewählte Untersammlungen in zugeklappten Zweigen anzeigen
                                    let hidden_chosen = has_children && !open && s.iter().any(|x| *x != id && ancestor(cs, *x, &|a| a.id == id));
                                    let style = format!("padding-left: {}px", depth * 18);
                                    view! {
                                        <div class="token-scope-node" style=style>
                                            <span class="twisty" class:disabled=searching
                                                  title=if !has_children { "" } else if open { "Zuklappen" } else { "Aufklappen" }
                                                  on:click=move |_| {
                                                      if has_children && !searching {
                                                          expanded.update(|e| { if !e.remove(&id) { e.insert(id); } });
                                                      }
                                                  }>
                                                {has_children.then(|| view! {
                                                    <crate::icons::Icon name=if open { "chevron-down" } else { "chevron-right" } class="sm" />
                                                })}
                                            </span>
                                            <label class="token-perm" class:muted=locked || inherited
                                                   title=if locked { "Für den KI-Zugang gesperrt" } else if inherited { "Über die übergeordnete Sammlung freigegeben" } else { "" }>
                                                <input type="checkbox" prop:checked=checked disabled=locked || inherited
                                                       on:change=move |ev| toggle(id, event_target_checked(&ev)) />
                                                {col.name.clone()}
                                                {locked.then(|| view! { <crate::icons::Icon name="lock" class="sm" /> })}
                                                {hidden_chosen.then(|| view! { <span class="muted" title="Enthält ausgewählte Untersammlungen">" •"</span> })}
                                            </label>
                                        </div>
                                    }
                                })
                                .collect_view()
                                .into_any()
                        })
                    }}
                </div>
            </Show>
            <div class="token-scope-actions">
                <button class="primary" on:click=move |_| {
                    if let Some((_, s)) = editing.get_untracked() {
                        on_save.run(s);
                    }
                }>"Speichern"</button>
                <button on:click=move |_| editing.set(None)>"Abbrechen"</button>
            </div>
        </div>
    }
}
