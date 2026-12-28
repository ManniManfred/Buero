// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Verträge: Bereich „Verträge“ (`#/vertraege`), Zuordnen von Buchungen und
//! Abschnitt in der Detailansicht eines Dokuments (nur Verwalter).

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{format_amount, parse_amount, AssignInput, BankTransaction, BankTransactions, Contract, ContractInput, ContractRule, ListResponse};

use super::bank::{format_iban, money, Row};
use crate::dialog;
use crate::icons::Icon;
use crate::state::{ctx, Ctx};
use crate::util::format_date;

/// Zahlungsabstände: Monate und Bezeichnung
const INTERVALS: [(i64, &str); 6] = [(1, "monatlich"), (3, "vierteljährlich"), (6, "halbjährlich"), (12, "jährlich"), (24, "alle zwei Jahre"), (0, "unregelmäßig")];
/// So viele Buchungen zeigt ein aufgeklappter Vertrag
const SHOWN: i64 = 100;

pub fn interval(months: i64) -> String {
    INTERVALS.iter().find(|i| i.0 == months).map_or_else(|| format!("alle {months} Monate"), |i| i.1.to_string())
}

/// Vertrag in Bearbeitung
#[derive(Clone, Default)]
struct Edit {
    /// Leer: neu
    id: Option<i64>,
    data: ContractInput,
    /// Nach dem Anlegen verknüpfen bzw. zuordnen
    doc: Option<i64>,
    booking: Option<(i64, AssignInput)>,
}

/// Verträge einer Ansicht; [`ContractDialog`] gehört dazu
#[derive(Clone, Copy)]
pub struct Contracts {
    c: Ctx,
    pub list: RwSignal<Option<Vec<Contract>>>,
    error: RwSignal<Option<String>>,
    /// Zählt Änderungen: Buchungen neu laden
    pub changed: RwSignal<u32>,
    editing: RwSignal<Option<Edit>>,
}

impl Contracts {
    pub fn new() -> Self {
        let v = Contracts { c: ctx(), list: RwSignal::new(None), error: RwSignal::new(None), changed: RwSignal::new(0), editing: RwSignal::new(None) };
        v.load();
        v
    }

    pub fn load(self) {
        spawn_local(async move {
            // Die Ansicht kann inzwischen geschlossen sein
            match self.c.api.get::<Vec<Contract>>("/api/contracts").await {
                Ok(l) => {
                    let _ = self.error.try_set(None);
                    let _ = self.list.try_set(Some(l));
                }
                Err(e) => {
                    let _ = self.error.try_set(Some(e));
                }
            }
        });
    }

    fn refresh(self) {
        self.load();
        // Die Aufgabe zum Kündigungstag kann sich geändert haben
        spawn_local(async move { self.c.load_todos().await });
        let _ = self.changed.try_update(|n| *n += 1);
    }

    pub fn name(self, id: i64) -> Option<String> {
        self.list.with(|l| l.as_ref()?.iter().find(|x| x.id == id).map(|x| x.data.name.clone()))
    }

    async fn send(self, method: &str, path: String) {
        if let Err(e) = self.c.api.send_empty::<()>(method, &path, None).await {
            self.c.notify(e, true);
        }
        self.refresh();
    }

    async fn assign(self, booking: i64, input: AssignInput) {
        match self.c.api.send::<_, i64>("POST", &format!("/api/bank/transactions/{booking}/contract"), &input).await {
            Ok(0) => self.c.notify("Buchung zugeordnet", false),
            Ok(1) => self.c.notify("Zugeordnet, dazu 1 weitere Buchung", false),
            Ok(n) => self.c.notify(format!("Zugeordnet, dazu {n} weitere Buchungen"), false),
            Err(e) => self.c.notify(e, true),
        }
        self.refresh();
    }

    /// Fragen, zu welchem Vertrag die Buchung gehört
    pub fn ask(self, t: BankTransaction) {
        let mut options: Vec<(String, String)> = self
            .list
            .with_untracked(|l| l.iter().flatten().map(|x| (x.id.to_string(), x.data.name.clone())).collect());
        options.push(("new".into(), "Neuer Vertrag …".into()));
        options.push(("none".into(), "Gehört zu keinem Vertrag".into()));
        if t.contract_manual {
            options.push(("auto".into(), "Büro entscheiden lassen".into()));
        }
        let current = t.contract_id.map(|i| i.to_string()).filter(|i| options.iter().any(|o| o.0 == *i));
        let current = current.unwrap_or_else(|| options[0].0.clone());
        spawn_local(async move {
            let who = if t.name.is_empty() { &t.purpose } else { &t.name };
            let a = dialog::prompt("Vertrag zuordnen", format!("{who}: {}", money(t.amount, &t.currency)))
                .select(options)
                .value(current)
                .check("Gleichartige Buchungen ebenso zuordnen, auch künftige", true)
                .check("… aber nur bei gleichem Betrag", false)
                .ok("Zuordnen")
                .ask()
                .await;
            let Some(a) = a else { return };
            let input = AssignInput {
                contract_id: a.value.parse().ok(),
                automatic: a.value == "auto",
                remember: a.checks[0],
                same_amount: a.checks[1],
            };
            if a.value == "new" {
                let data = ContractInput { name: t.name.clone(), partner: t.name.clone(), amount: Some(t.amount), months: 1, ..Default::default() };
                let _ = self.editing.try_set(Some(Edit { data, booking: Some((t.id, input)), ..Default::default() }));
            } else {
                self.assign(t.id, input).await;
            }
        });
    }
}

/// Formular als Dialog, solange ein Vertrag in Bearbeitung ist
#[component]
pub fn ContractDialog(contracts: Contracts) -> impl IntoView {
    move || contracts.editing.get().map(|edit| view! { <Editor contracts=contracts edit=edit /> })
}

#[component]
fn Editor(contracts: Contracts, edit: Edit) -> impl IntoView {
    let c = contracts.c;
    let Edit { id, data, doc, booking } = edit;
    let close = move || contracts.editing.set(None);
    let expense = RwSignal::new(data.amount.is_none_or(|a| a <= 0));
    let amount = RwSignal::new(data.amount.map(|a| format_amount(a.abs())).unwrap_or_default());
    let form = RwSignal::new(data);
    let busy = RwSignal::new(false);
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let text = amount.get_untracked();
        let cents = parse_amount(&text);
        if cents.is_none() && !text.trim().is_empty() {
            c.notify("Der Betrag ist nicht lesbar, z. B. 1.234,56", true);
            return;
        }
        let mut data = form.get_untracked();
        data.amount = cents.map(|a| if expense.get_untracked() { -a } else { a });
        let booking = booking.clone();
        busy.set(true);
        spawn_local(async move {
            let r = match id {
                Some(id) => c.api.send_empty("PUT", &format!("/api/contracts/{id}"), Some(&data)).await.map(|_| id),
                None => c.api.send::<_, i64>("POST", "/api/contracts", &data).await,
            };
            let new = match r {
                Ok(new) => new,
                Err(e) => {
                    c.notify(e, true);
                    let _ = busy.try_set(false);
                    return;
                }
            };
            let _ = contracts.editing.try_set(None);
            if let Some(doc) = doc {
                contracts.send("PUT", format!("/api/contracts/{new}/documents/{doc}")).await;
            }
            match booking {
                Some((b, input)) => contracts.assign(b, AssignInput { contract_id: Some(new), ..input }).await,
                None => {
                    c.notify("Vertrag gespeichert", false);
                    contracts.refresh();
                }
            }
        });
    };
    let handle = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "Escape" && !dialog::is_open() {
            ev.prevent_default();
            close();
        }
    });
    on_cleanup(move || handle.remove());
    let text = move |label: &'static str, get: fn(&mut ContractInput) -> &mut String| {
        view! {
            <label>{label}
                <input prop:value=move || get(&mut form.get()).clone() on:input=move |ev| form.update(|f| *get(f) = event_target_value(&ev)) />
            </label>
        }
    };
    let date = move |label: &'static str, get: fn(&mut ContractInput) -> &mut Option<String>| {
        view! {
            <label>{label}
                <input type="date" prop:value=move || get(&mut form.get()).clone().unwrap_or_default()
                    on:change=move |ev| form.update(|f| *get(f) = Some(event_target_value(&ev)).filter(|d| !d.is_empty())) />
            </label>
        }
    };
    let months = form.with_untracked(|f| f.months);
    let other = (!INTERVALS.iter().any(|i| i.0 == months)).then(|| (months, interval(months)));
    let intervals: Vec<(i64, String)> = INTERVALS.iter().map(|i| (i.0, i.1.to_string())).chain(other).collect();
    view! {
        // Kein Schließen beim Klick daneben: Die Eingaben wären weg
        <div class="modal-bg dialog-bg">
            <form class="card modal dialog contract-editor" role="dialog" aria-modal="true" on:submit=submit>
                <div class="dialog-head">
                    <h3>{if id.is_some() { "Vertrag bearbeiten" } else { "Neuer Vertrag" }}</h3>
                    <button type="button" class="icon" title="Schließen" on:click=move |_| close()><Icon name="x" /></button>
                </div>
                <div class="contract-grid">
                    {text("Bezeichnung", |f| &mut f.name)}
                    {text("Vertragspartner", |f| &mut f.partner)}
                    {text("Vertragsnummer", |f| &mut f.number)}
                    <label>"Art"
                        <select on:change=move |ev| expense.set(event_target_value(&ev) == "-")>
                            <option value="-" selected=expense.get_untracked()>"Ausgabe"</option>
                            <option value="+" selected=!expense.get_untracked()>"Einnahme"</option>
                        </select>
                    </label>
                    <label>"Betrag in €"
                        <input inputmode="decimal" placeholder="z. B. 49,90" prop:value=move || amount.get() on:input=move |ev| amount.set(event_target_value(&ev)) />
                    </label>
                    <label>"Zahlung"
                        <select on:change=move |ev| form.update(|f| f.months = event_target_value(&ev).parse().unwrap_or(1))>
                            {intervals.into_iter().map(|(m, name)| view! { <option value=m.to_string() selected=m == months>{name}</option> }).collect_view()}
                        </select>
                    </label>
                    {date("Beginn", |f| &mut f.start_date)}
                    {date("Ende", |f| &mut f.end_date)}
                    {date("Kündigen bis", |f| &mut f.cancel_by)}
                </div>
                <p class="muted small">"Steht die Vertragsnummer (ab 5 Zeichen) im Verwendungszweck, ordnet Büro die Buchung von selbst zu."</p>
                <p class="muted small">"Für „Kündigen bis“ legt Büro eine Aufgabe in deiner privaten Liste „Verträge“ an, fällig zwei Wochen vorher."</p>
                <label>"Notiz"
                    <textarea rows="2" prop:value=move || form.with(|f| f.note.clone()) on:input=move |ev| form.update(|f| f.note = event_target_value(&ev))></textarea>
                </label>
                <div class="dialog-actions">
                    <button type="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button class="primary" type="submit" disabled=move || busy.get() || form.with(|f| f.name.trim().is_empty())>"Speichern"</button>
                </div>
            </form>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Bereich „Verträge“

#[component]
pub fn ContractsView() -> impl IntoView {
    let c = ctx();
    let contracts = Contracts::new();
    let open = RwSignal::new(None::<i64>);
    let query = RwSignal::new(String::new());
    // Laufende zuerst
    let ids = Memo::new(move |_| {
        let today = c.today.get();
        let q = query.get().to_lowercase();
        let hit = |x: &Contract| q.split_whitespace().all(|w| [&x.data.name, &x.data.partner, &x.data.number, &x.data.note].iter().any(|s| s.to_lowercase().contains(w)));
        contracts.list.with(|l| {
            let mut v: Vec<(bool, i64)> = l.iter().flatten().filter(|x| hit(x)).map(|x| (!x.is_active(&today), x.id)).collect();
            v.sort_by_key(|x| x.0);
            v.into_iter().map(|x| x.1).collect::<Vec<_>>()
        })
    });
    let monthly = move || {
        let today = c.today.get();
        contracts.list.with(|l| {
            let sums: Vec<i64> = l.iter().flatten().filter(|x| x.is_active(&today)).filter_map(Contract::monthly).collect();
            let part = |f: fn(&i64) -> bool| sums.iter().copied().filter(f).sum::<i64>();
            (part(|a| *a < 0), part(|a| *a > 0))
        })
    };
    let empty = move || contracts.list.with(|l| l.as_ref().is_some_and(Vec::is_empty));
    view! {
        <div class="dashboard bank-area">
            <div class="dashboard-head">
                <button class="icon mobile-only" title="Sammlungen und Filter" aria-label="Sammlungen und Filter"
                    on:click=move |_| c.sidebar_open.set(true)><Icon name="menu" /></button>
                <h2>"Verträge"</h2>
                <button class="primary contract-new" on:click=move |_| contracts.editing.set(Some(Edit { data: ContractInput { months: 1, ..Default::default() }, ..Default::default() }))>
                    <Icon name="plus" />"Neuer Vertrag"
                </button>
            </div>
            {move || contracts.error.get().map(|e| view! { <p class="error-text">{e}</p> })}
            <Show when=empty>
                <div class="card dash-card">
                    <h3>"Noch keine Verträge"</h3>
                    <p class="muted small">
                        "Lege hier einen an, in der Detailansicht eines Dokuments oder unter Konten bei einer Buchung. "
                        "Passende Buchungen ordnet Büro danach selbst zu."
                    </p>
                </div>
            </Show>
            <Show when=move || contracts.list.with(|l| l.as_ref().is_some_and(|l| !l.is_empty()))>
                <div class="card dash-card">
                    <div class="bank-search">
                        <input type="search" placeholder="Verträge suchen …" aria-label="Verträge suchen"
                            prop:value=move || query.get() on:input=move |ev| query.set(event_target_value(&ev)) />
                        <span class="muted small">{move || {
                            let (out, inn) = monthly();
                            format!("Laufend je Monat: Ausgaben {} · Einnahmen {}", money(out, "EUR"), money(inn, "EUR"))
                        }}</span>
                    </div>
                    <ul class="bank-list">
                        <For each=move || ids.get() key=|id| *id let:id><ContractRow contracts=contracts id=id open=open /></For>
                    </ul>
                </div>
            </Show>
            <ContractDialog contracts=contracts />
        </div>
    }
}

#[component]
fn ContractRow(contracts: Contracts, id: i64, open: RwSignal<Option<i64>>) -> impl IntoView {
    let c = contracts.c;
    let item = Memo::new(move |_| contracts.list.with(|l| l.iter().flatten().find(|x| x.id == id).cloned()).unwrap_or_default());
    let is_open = move || open.get() == Some(id);
    let subtitle = move || {
        item.with(|x| {
            let d = &x.data;
            let mut parts = vec![d.partner.clone(), d.number.clone()];
            if !x.is_active(&c.today.get()) {
                parts.push(format!("beendet am {}", format_date(d.end_date.as_deref().unwrap_or_default())));
            } else if let Some(e) = &d.end_date {
                parts.push(format!("bis {}", format_date(e)));
            }
            parts.retain(|p| !p.is_empty());
            parts.join(" · ")
        })
    };
    let price = move || item.with(|x| x.data.amount.map(|a| format!("{} {}", money(a, "EUR"), interval(x.data.months))));
    // Nur bei laufenden: Kündigungstag, nach dessen Ablauf kein Hinweis mehr
    let cancel = move || item.with(|x| x.data.cancel_by.clone().filter(|d| *d >= c.today.get() && x.is_active(&c.today.get())));
    view! {
        <li class="contract" class:ended=move || item.with(|x| !x.is_active(&c.today.get()))>
            <button class="contract-head" aria-expanded=move || is_open().to_string() on:click=move |_| open.set(if is_open() { None } else { Some(id) })>
                <span class="grow">
                    <span class="ellipsis">{move || item.with(|x| x.data.name.clone())}</span>
                    <span class="muted small ellipsis">{subtitle}</span>
                    {move || cancel().map(|d| view! { <span class="small">"Kündigen bis "{format_date(&d)}</span> })}
                </span>
                <span class="contract-sums">
                    <strong>{price}</strong>
                    <span class="muted small">{move || item.with(|x| match x.bookings {
                        0 => "keine Buchungen".to_string(),
                        _ => format!("12 Monate: {}", money(x.year_sum, "EUR")),
                    })}</span>
                </span>
            </button>
            <Show when=is_open><ContractDetail contracts=contracts item=item id=id /></Show>
        </li>
    }
}

fn rule_text(r: &ContractRule) -> String {
    let mut v: Vec<String> = [("Mandat", r.mandate.clone()), ("Gläubiger-ID", r.creditor.clone()), ("IBAN", format_iban(&r.iban)), ("Name", r.name.clone())]
        .into_iter()
        .filter(|x| !x.1.is_empty())
        .map(|x| format!("{} {}", x.0, x.1))
        .collect();
    v.extend(r.amount.map(|a| format!("Betrag {}", money(a, "EUR"))));
    v.join(" · ")
}

#[component]
fn ContractDetail(contracts: Contracts, item: Memo<Contract>, id: i64) -> impl IntoView {
    let c = contracts.c;
    let bookings = RwSignal::new(None::<Result<BankTransactions, String>>);
    Effect::new(move |_| {
        contracts.changed.track();
        spawn_local(async move {
            let r = c.api.get::<BankTransactions>(&format!("/api/bank/transactions?contract={id}&limit={SHOWN}")).await;
            let _ = bookings.try_set(Some(r));
        });
    });
    // Liegt sie in der privaten Liste eines anderen, ist sie hier nicht zu sehen
    let todo = move || {
        let id = item.with(|x| x.todo_id)?;
        c.todos.with(|t| t.todos.iter().find(|t| t.id == id).map(|t| (id, t.due.clone())))
    };
    let remove = move |_| {
        let name = item.with_untracked(|x| x.data.name.clone());
        dialog::confirm_then(
            dialog::confirm(format!("Vertrag „{name}“ löschen?"), "Dokumente und Buchungen bleiben erhalten, nur die Zuordnung geht verloren. Eine offene Kündigungsaufgabe wird mit gelöscht.").ok("Löschen").danger(),
            move || spawn_local(contracts.send("DELETE", format!("/api/contracts/{id}"))),
        );
    };
    view! {
        <div class="contract-detail">
            {move || item.with(|x| x.data.start_date.clone()).map(|d| view! { <p class="small"><span class="muted">"Beginn: "</span>{format_date(&d)}</p> })}
            {move || item.with(|x| Some(x.data.note.clone()).filter(|n| !n.is_empty())).map(|n| view! { <p class="contract-note small">{n}</p> })}
            {move || todo().map(|(todo, due)| view! {
                <div class="small">
                    <button class="link" on:click=move |_| c.todo.set(Some(todo))>"Aufgabe zur Kündigung"</button>
                    {due.map(|d| format!(", fällig am {}", format_date(&d)))}
                </div>
            })}
            <div class="button-row">
                <button on:click=move |_| contracts.editing.set(Some(Edit { id: Some(id), data: item.with_untracked(|x| x.data.clone()), ..Default::default() }))>
                    <Icon name="pencil" class="sm" />"Bearbeiten"
                </button>
                <button class="danger" on:click=remove><Icon name="trash" class="sm" />"Löschen"</button>
            </div>
            <div class="field-label">"Dokumente"</div>
            <Documents contracts=contracts item=item id=id />
            <div class="field-label">"Personen"</div>
            <super::persons::LinkedPersons kind="contracts" target=id />
            <div class="field-label">"Buchungen"</div>
            {move || match bookings.get() {
                None => view! { <p class="muted small">"Lade…"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="error-text">{e}</p> }.into_any(),
                Some(Ok(l)) if l.items.is_empty() => view! {
                    <p class="muted small">"Noch keine. Unter Konten eine Buchung aufklappen und zuordnen."</p>
                }.into_any(),
                Some(Ok(l)) => {
                    let rest = l.total - l.items.len() as i64;
                    view! {
                        <ul class="bank-list">{l.items.into_iter().map(|t| view! { <Row t=t account=None contracts=contracts /> }).collect_view()}</ul>
                        {(rest > 0).then(|| view! { <p class="muted small">{format!("… und {rest} ältere, zu sehen unter Konten")}</p> })}
                    }.into_any()
                }
            }}
            <Show when=move || item.with(|x| !x.rules.is_empty())>
                <div class="field-label">"Daran erkennt Büro Buchungen"</div>
                <ul class="contract-rules small">
                    {move || item.with(|x| x.rules.clone()).into_iter().map(|r| {
                        let rule = r.id;
                        view! {
                            <li>
                                <span class="grow">{rule_text(&r)}</span>
                                <button class="icon" title="Nicht mehr daran erkennen"
                                    on:click=move |_| spawn_local(contracts.send("DELETE", format!("/api/contracts/{id}/rules/{rule}")))><Icon name="x" class="sm" /></button>
                            </li>
                        }
                    }).collect_view()}
                </ul>
            </Show>
            <super::history::HistorySection url=format!("/api/contracts/{id}/history") />
        </div>
    }
}

/// Verknüpfte Dokumente mit Suche nach weiteren
#[component]
fn Documents(contracts: Contracts, item: Memo<Contract>, id: i64) -> impl IntoView {
    let c = contracts.c;
    let docs = Memo::new(move |_| item.with(|x| x.documents.clone()));
    let query = RwSignal::new(String::new());
    let found = RwSignal::new(Vec::<(i64, String)>::new());
    let search = move |q: String| {
        query.set(q.clone());
        if q.trim().is_empty() {
            found.set(Vec::new());
            return;
        }
        set_timeout(
            move || {
                // Nur die letzte Eingabe zählt
                if query.try_get_untracked().as_ref() != Some(&q) {
                    return;
                }
                spawn_local(async move {
                    let enc = String::from(js_sys::encode_uri_component(q.trim()));
                    let r = c.api.get::<ListResponse>(&format!("/api/documents?limit=6&q={enc}")).await;
                    if query.try_get_untracked().as_ref() != Some(&q) {
                        return;
                    }
                    match r {
                        Ok(r) => found.set(r.items.into_iter().map(|d| (d.id, d.title)).collect()),
                        Err(e) => c.notify(e, true),
                    }
                });
            },
            std::time::Duration::from_millis(200),
        );
    };
    view! {
        <div class="chips">
            {move || docs.get().into_iter().map(|d| {
                let doc = d.id;
                view! {
                    <span class="chip" title="Dokument anzeigen" on:click=move |_| c.selected.set(Some(doc))>
                        <Icon name="text" class="sm" /><span class="ellipsis">{d.title}</span>
                        <button type="button" class="icon todo-unlink" title="Verknüpfung entfernen" aria-label="Verknüpfung entfernen" on:click=move |ev| {
                            ev.stop_propagation();
                            spawn_local(contracts.send("DELETE", format!("/api/contracts/{id}/documents/{doc}")));
                        }><Icon name="x" class="sm" /></button>
                    </span>
                }
            }).collect_view()}
            <input type="search" class="tag-input todo-doc-search" placeholder="+ Dokument suchen" prop:value=move || query.get()
                on:input=move |ev| search(event_target_value(&ev)) />
        </div>
        <Show when=move || !found.with(Vec::is_empty)>
            <div class="todo-found">
                {move || {
                    let linked = docs.with(|v| v.iter().map(|d| d.id).collect::<Vec<_>>());
                    found.get().into_iter().filter(|f| !linked.contains(&f.0)).map(|(doc, title)| view! {
                        <button type="button" on:click=move |_| {
                            query.set(String::new());
                            found.set(Vec::new());
                            spawn_local(contracts.send("PUT", format!("/api/contracts/{id}/documents/{doc}")));
                        }><Icon name="text" class="sm" /><span class="ellipsis">{title}</span></button>
                    }).collect_view()
                }}
            </div>
        </Show>
    }
}

// ---------------------------------------------------------------------------
// Detailansicht eines Dokuments

#[component]
pub fn ContractSection(doc: i64, title: String) -> impl IntoView {
    let c = ctx();
    let contracts = Contracts::new();
    // Über einen Vorschlag verknüpft
    Effect::new(move |prev: Option<()>| {
        c.detail_refresh.track();
        if prev.is_some() {
            contracts.load();
        }
    });
    let split = move |linked: bool| {
        contracts.list.with(|l| {
            let has = |x: &&Contract| x.documents.iter().any(|d| d.id == doc) == linked;
            l.iter().flatten().filter(has).map(|x| (x.id, x.data.name.clone())).collect::<Vec<_>>()
        })
    };
    view! {
        <div class="field-label">"Verträge"</div>
        <div class="chips">
            {move || split(true).into_iter().map(|(id, name)| view! {
                <span class="chip" title="Zu den Verträgen" on:click=move |_| c.open_area("vertraege")>
                    <Icon name="signature" class="sm" /><span class="ellipsis">{name}</span>
                    <button type="button" class="icon todo-unlink" title="Verknüpfung entfernen" aria-label="Verknüpfung entfernen" on:click=move |ev| {
                        ev.stop_propagation();
                        spawn_local(contracts.send("DELETE", format!("/api/contracts/{id}/documents/{doc}")));
                    }><Icon name="x" class="sm" /></button>
                </span>
            }).collect_view()}
            <select class="tag-input" aria-label="Vertrag zuordnen" on:change=move |ev| {
                let v = event_target_value(&ev);
                if v == "new" {
                    let data = ContractInput { name: title.clone(), months: 1, ..Default::default() };
                    contracts.editing.set(Some(Edit { data, doc: Some(doc), ..Default::default() }));
                } else if let Ok(id) = v.parse::<i64>() {
                    spawn_local(async move {
                        contracts.send("PUT", format!("/api/contracts/{id}/documents/{doc}")).await;
                        c.detail_refresh.update(|n| *n += 1);
                    });
                }
                // Auswahl zurücksetzen, sonst löst derselbe Eintrag nicht noch einmal aus
                event_target::<web_sys::HtmlSelectElement>(&ev).set_value("");
            }>
                <option value="">"+ Vertrag"</option>
                {move || split(false).into_iter().map(|(id, name)| view! { <option value=id.to_string()>{name}</option> }).collect_view()}
                <option value="new">"Neuer Vertrag …"</option>
            </select>
        </div>
        <ContractDialog contracts=contracts />
    }
}
