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
                .check("Darf auch hochladen, Tags vergeben, einordnen und fehlende Daten eintragen (nie löschen oder ändern)", false)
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

    let set_upload = move |t: ApiToken, can_upload: bool| {
        spawn_local(async move {
            let body = ApiTokenUpdate { can_upload };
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
            "KI-Assistenten wie Claude können über "<code>{endpoint}</code>" Dokumente suchen und den erkannten Text lesen – "
            "nur mit einem Zugangsschlüssel von hier, normalerweise nur lesend. Schlüssel mit „Hochladen“ dürfen zusätzlich "
            "Dokumente hochladen, Tags vergeben, in Sammlungen einordnen und ein fehlendes Datum eintragen, aber nie löschen oder ändern. Gelesene Inhalte gehen an den Anbieter des Assistenten. "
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
            <For each=move || tokens.get() key=|t| (t.id, t.can_upload, t.collections.clone()) let:t>
                <li class="token-row">
                    <crate::icons::Icon name="lock" class="sm" />
                    <span class="grow">{t.name.clone()}</span>
                    <label class="muted token-perm" title="Darf Dokumente hochladen, Tags vergeben und in Sammlungen einordnen">
                        <input type="checkbox" prop:checked=t.can_upload on:change={
                            let t = t.clone();
                            move |ev| set_upload(t.clone(), event_target_checked(&ev))
                        } />
                        "Hochladen"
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

/// Sammlungen in Baumreihenfolge mit Tiefe
fn tree_order(cs: &[Collection]) -> Vec<(Collection, usize)> {
    fn walk(cs: &[Collection], parent: Option<i64>, depth: usize, out: &mut Vec<(Collection, usize)>) {
        if depth > 32 {
            return;
        }
        let mut kids: Vec<&Collection> = cs.iter().filter(|c| c.parent_id == parent).collect();
        kids.sort_by_key(|c| c.name.to_lowercase());
        for k in kids {
            out.push((k.clone(), depth));
            walk(cs, Some(k.id), depth + 1, out);
        }
    }
    let mut out = Vec::new();
    walk(cs, None, 0, &mut out);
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
                <div class="token-scope-tree">
                    {move || {
                        let s = sel().unwrap_or_default();
                        c.collections.with(|cs| {
                            if cs.is_empty() {
                                return view! { <p class="muted">"Noch keine Sammlungen"</p> }.into_any();
                            }
                            tree_order(cs)
                                .into_iter()
                                .map(|(col, depth)| {
                                    let id = col.id;
                                    let locked = col.ai_locked || ancestor(cs, id, &|x| x.ai_locked);
                                    let inherited = !locked && ancestor(cs, id, &|x| s.contains(&x.id));
                                    let checked = !locked && (inherited || s.contains(&id));
                                    let style = format!("padding-left: {}px", depth * 18);
                                    view! {
                                        <label class="token-perm" style=style class:muted=locked || inherited
                                               title=if locked { "Für den KI-Zugang gesperrt" } else if inherited { "Über die übergeordnete Sammlung freigegeben" } else { "" }>
                                            <input type="checkbox" prop:checked=checked disabled=locked || inherited
                                                   on:change=move |ev| toggle(id, event_target_checked(&ev)) />
                                            {col.name.clone()}
                                            {locked.then(|| view! { <crate::icons::Icon name="lock" class="sm" /> })}
                                        </label>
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
