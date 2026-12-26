// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Bankkonten: Bereich „Konten“ (`#/konten`) mit Kontoständen, Umsätzen und
//! Abruf samt TAN, Zuordnung zu Verträgen siehe `contracts`; Zugänge verwalten unter Einstellungen → Bankkonten.

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{
    format_amount, BankAccount, BankChallenge, BankConnection, BankConnectionInput, BankInfo, BankOverview, BankRunInput,
    BankSettingsInput, BankTanInput, BankTransaction, BankTransactions,
};

use super::contracts::{ContractDialog, Contracts};
use crate::dialog;
use crate::icons::Icon;
use crate::state::{ctx, Ctx};
use crate::util::{format_date, format_ts};

const REGISTER_URL: &str = "https://www.fints.org/de/hersteller/produktregistrierung";
const PAGE: usize = 100;

/// Zugänge und Konten, solange ein Abruf läuft laufend aufgefrischt
#[derive(Clone, Copy)]
struct Bank {
    c: Ctx,
    data: RwSignal<Option<BankOverview>>,
    error: RwSignal<Option<String>>,
    /// Zählt fertige Abrufe: Umsätze neu laden
    fetched: RwSignal<u32>,
}

impl Bank {
    fn new() -> Self {
        let b = Bank { c: ctx(), data: RwSignal::new(None), error: RwSignal::new(None), fetched: RwSignal::new(0) };
        b.load();
        let handle = set_interval_with_handle(
            move || {
                if b.data.with_untracked(|d| d.as_ref().is_some_and(running)) {
                    b.load();
                }
            },
            std::time::Duration::from_millis(1500),
        )
        .ok();
        on_cleanup(move || {
            if let Some(h) = handle {
                h.clear();
            }
        });
        b
    }

    fn load(self) {
        spawn_local(async move {
            match self.c.api.get::<BankOverview>("/api/bank").await {
                Ok(v) => {
                    // Die Ansicht kann inzwischen geschlossen sein
                    let Some(was) = self.data.try_with_untracked(|d| d.as_ref().is_some_and(running)) else { return };
                    let done = was && !running(&v);
                    self.error.set(None);
                    // Gleiches nicht neu setzen, sonst verlöre das TAN-Feld seine Eingabe
                    if self.data.with_untracked(|d| d.as_ref() != Some(&v)) {
                        self.data.set(Some(v));
                    }
                    if done {
                        self.fetched.update(|n| *n += 1);
                    }
                }
                Err(e) => {
                    let _ = self.error.try_set(Some(e));
                }
            }
        });
    }

    /// Anfrage ohne Antwort, danach neu laden
    async fn send<B: serde::Serialize>(self, method: &str, path: &str, body: &B) -> bool {
        let r = self.c.api.send_empty(method, path, Some(body)).await;
        let ok = r.is_ok();
        if let Err(e) = r {
            self.c.notify(e, true);
        }
        self.load();
        ok
    }

    fn connection(self, id: i64) -> Memo<Option<BankConnection>> {
        Memo::new(move |_| self.data.with(|d| d.as_ref().and_then(|d| d.connections.iter().find(|x| x.id == id).cloned())))
    }

    fn ids(self) -> Memo<Vec<i64>> {
        Memo::new(move |_| self.data.with(|d| d.as_ref().map(|d| d.connections.iter().map(|x| x.id).collect()).unwrap_or_default()))
    }
}

fn running(o: &BankOverview) -> bool {
    o.connections.iter().any(|x| x.run.is_some())
}

/// `DE12345678901234567890` → `DE12 3456 …`
pub fn format_iban(s: &str) -> String {
    s.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join(" ")
}

pub fn money(cents: i64, currency: &str) -> String {
    format!("{} {}", format_amount(cents), if currency == "EUR" { "€" } else { currency })
}

pub fn account_title(a: &BankAccount) -> String {
    [&a.name, &a.iban, &a.number].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_else(|| "Konto".into())
}

// ---------------------------------------------------------------------------
// Abruf

/// Zeile eines Zugangs: Stand, Abruf mit PIN, TAN bzw. Freigabe
#[component]
fn ConnectionRow(bank: Bank, id: i64, children: Children) -> impl IntoView {
    let conn = bank.connection(id);
    let ask_pin = RwSignal::new(false);
    let pin = RwSignal::new(String::new());
    let save = RwSignal::new(false);
    let days = RwSignal::new(String::new());
    let run = move || {
        let body = BankRunInput {
            pin: Some(pin.get_untracked()).filter(|p| !p.is_empty()),
            save_pin: save.get_untracked(),
            days: days.get_untracked().parse().ok(),
        };
        spawn_local(async move {
            if bank.send("POST", &format!("/api/bank/connections/{id}/run"), &body).await {
                let _ = ask_pin.try_set(false);
            }
            let _ = pin.try_set(String::new());
        });
    };
    let busy = Memo::new(move |_| conn.with(|x| x.as_ref().is_some_and(|x| x.run.is_some())));
    let has_pin = Memo::new(move |_| conn.with(|x| x.as_ref().is_some_and(|x| x.has_pin)));
    let phase = move || conn.with(|x| x.as_ref().and_then(|x| x.run.as_ref()).map(|r| r.phase.clone()).unwrap_or_default());
    let challenge = Memo::new(move |_| conn.with(|x| x.as_ref().and_then(|x| x.run.as_ref()).and_then(|r| r.challenge.clone())));
    let status = move || {
        conn.with(|x| {
            let x = x.as_ref()?;
            Some(match x.last_success {
                Some(t) => format!("Zuletzt {} · {} neu", format_ts(t), x.last_new),
                None => "Noch nicht abgerufen".to_string(),
            } + if x.auto && !x.needs_user && x.has_pin { " · täglich" } else { "" })
        })
    };
    let error = move || conn.with(|x| x.as_ref().filter(|x| x.run.is_none()).and_then(|x| x.last_error.clone()));

    view! {
        <li class="bank-connection">
            <div class="bank-row">
                <div class="grow">
                    <strong>{move || conn.with(|x| x.as_ref().map(|x| x.name.clone()))}</strong>
                    <div class="small muted">{move || if busy.get() { format!("{} …", phase()) } else { status().unwrap_or_default() }}</div>
                    {move || error().map(|e| view! { <div class="small bad-text">{e}</div> })}
                </div>
                <Show when=move || busy.get() fallback=move || view! {
                    <button title="Kontostände und Umsätze abrufen" on:click=move |_| ask_pin.update(|v| *v = !*v)>
                        <Icon name="download" />"Abrufen"
                    </button>
                }>
                    <button class="danger" on:click=move |_| spawn_local(async move {
                        bank.send("POST", &format!("/api/bank/connections/{id}/cancel"), &()).await;
                    })><Icon name="x" />"Abbrechen"</button>
                </Show>
                {children()}
            </div>
            <Show when=move || ask_pin.get() && !busy.get()>
                <form class="bank-pin" on:submit=move |ev: leptos::ev::SubmitEvent| { ev.prevent_default(); run(); }>
                    <label>"PIN"
                        <input type="password" autocomplete="off" required=move || !has_pin.get()
                            placeholder=move || if has_pin.get() { "gespeichert" } else { "" }
                            prop:value=move || pin.get() on:input=move |ev| pin.set(event_target_value(&ev)) />
                    </label>
                    <label>"Umsätze"
                        <select on:change=move |ev| days.set(event_target_value(&ev))>
                            <option value="">"seit dem letzten Abruf"</option>
                            <option value="90">"90 Tage"</option>
                            <option value="365">"1 Jahr"</option>
                            <option value="3650">"so weit die Bank zurückreicht"</option>
                        </select>
                    </label>
                    <button class="primary" type="submit">"Abrufen"</button>
                    <Show when=move || !has_pin.get()>
                        <label class="dialog-check">
                            <input type="checkbox" prop:checked=move || save.get() on:change=move |ev| save.set(event_target_checked(&ev)) />
                            "PIN auf dem Server speichern (nötig für den täglichen Abruf)"
                        </label>
                    </Show>
                </form>
            </Show>
            {move || challenge.get().map(|ch| view! { <Challenge bank=bank id=id challenge=ch /> })}
        </li>
    }
}

/// Frage der Bank: TAN eintippen oder in der App freigeben
#[component]
fn Challenge(bank: Bank, id: i64, challenge: BankChallenge) -> impl IntoView {
    let tan = RwSignal::new(String::new());
    let submit = move || {
        let body = BankTanInput { tan: tan.get_untracked() };
        spawn_local(async move {
            bank.send("POST", &format!("/api/bank/connections/{id}/tan"), &body).await;
        });
    };
    let BankChallenge { text, typed, confirm, image, rejected } = challenge;
    view! {
        <form class="bank-tan" on:submit=move |ev: leptos::ev::SubmitEvent| { ev.prevent_default(); submit(); }>
            <strong>{if typed { "TAN eingeben" } else { "In der Banking-App freigeben" }}</strong>
            {rejected.map(|r| view! { <div class="bad-text small">{r}</div> })}
            <p>{text}</p>
            {image.map(|src| view! { <img src=src alt="Bild für die TAN-App" /> })}
            {if typed {
                view! {
                    <div class="button-row">
                        <input autocomplete="one-time-code" autofocus required aria-label="TAN"
                            prop:value=move || tan.get() on:input=move |ev| tan.set(event_target_value(&ev)) />
                        <button class="primary" type="submit">"Senden"</button>
                    </div>
                }.into_any()
            } else if confirm {
                view! { <button class="primary" type="submit">"Ich habe freigegeben"</button> }.into_any()
            } else {
                view! { <p class="muted small">"Büro macht nach der Freigabe von selbst weiter."</p> }.into_any()
            }}
        </form>
    }
}

// ---------------------------------------------------------------------------
// Bereich „Konten“

#[component]
pub fn BankView() -> impl IntoView {
    let c = ctx();
    let bank = Bank::new();
    let account = RwSignal::new(None::<i64>);
    let query = RwSignal::new(String::new());
    let contracts = Contracts::new();
    // Vertrag, „0“ = noch keinem zugeordnet
    let contract = RwSignal::new(String::new());
    let list = RwSignal::new(None::<Result<BankTransactions, String>>);
    // Antworten auf überholte Suchen verwerfen
    let turn = StoredValue::new(0u32);
    // `keep`: so viele wie bisher neu laden, nach einer Zuordnung
    let fetch = move |append: bool, keep: bool| {
        turn.update_value(|t| *t += 1);
        let mine = turn.get_value();
        let shown = list.with_untracked(|l| l.as_ref().and_then(|l| l.as_ref().ok()).map_or(0, |l| l.items.len()));
        let offset = if append { shown } else { 0 };
        let q = String::from(js_sys::encode_uri_component(query.get_untracked().trim()));
        let limit = if keep { shown.max(PAGE) } else { PAGE };
        let mut filter = account.get_untracked().map(|a| format!("&account={a}")).unwrap_or_default();
        if contract.with_untracked(|x| !x.is_empty()) {
            filter += &format!("&contract={}", contract.get_untracked());
        }
        spawn_local(async move {
            let r = c.api.get::<BankTransactions>(&format!("/api/bank/transactions?q={q}&offset={offset}&limit={limit}{filter}")).await;
            if turn.try_get_value() != Some(mine) {
                return;
            }
            match r {
                Ok(mut new) if append => list.update(|l| {
                    if let Some(Ok(old)) = l {
                        old.items.append(&mut new.items);
                    }
                }),
                r => list.set(Some(r)),
            }
        });
    };
    Effect::new(move |_| {
        account.track();
        contract.track();
        fetch(false, false);
    });
    Effect::new(move |prev: Option<()>| {
        contracts.changed.track();
        if prev.is_some() {
            fetch(false, true);
        }
    });
    Effect::new(move |prev: Option<()>| {
        bank.fetched.track();
        if prev.is_some() {
            contracts.load();
            fetch(false, false);
        }
    });
    Effect::new(move |prev: Option<()>| {
        let q = query.get();
        if prev.is_some() {
            set_timeout(
                move || {
                    if query.try_get_untracked() == Some(q) {
                        fetch(false, false);
                    }
                },
                std::time::Duration::from_millis(200),
            );
        }
    });

    let ids = bank.ids();
    let accounts = Memo::new(move |_| bank.data.with(|d| d.as_ref().map(|d| d.accounts.clone()).unwrap_or_default()));
    let total = move || accounts.with(|a| a.iter().filter(|a| a.currency == "EUR").filter_map(|a| a.balance).sum::<i64>());

    view! {
        <div class="dashboard bank-area">
            <div class="dashboard-head">
                <button class="icon mobile-only" title="Sammlungen und Filter" aria-label="Sammlungen und Filter"
                    on:click=move |_| c.sidebar_open.set(true)><Icon name="menu" /></button>
                <h2>"Konten"</h2>
            </div>
            {move || bank.error.get().map(|e| view! { <p class="error-text">{e}</p> })}
            <Show when=move || bank.data.with(|d| d.as_ref().is_some_and(|d| d.connections.is_empty()))>
                <div class="card dash-card">
                    <h3>"Noch kein Bankzugang"</h3>
                    <p class="muted small">"Unter Einstellungen → Bankkonten einrichten."</p>
                    <button on:click=move |_| c.show_settings.set(true)><Icon name="settings" class="sm" />"Einstellungen öffnen"</button>
                </div>
            </Show>
            <Show when=move || !ids.with(Vec::is_empty)>
                <ul class="bank-connections card dash-card">
                    <For each=move || ids.get() key=|id| *id let:id><ConnectionRow bank=bank id=id>""</ConnectionRow></For>
                </ul>
            </Show>
            <Show when=move || !accounts.with(Vec::is_empty)>
                <div class="bank-accounts">
                    <button class="card bank-account" class:active=move || account.get().is_none() on:click=move |_| account.set(None)>
                        <span class="muted small">"Alle Konten"</span>
                        <strong class:bad-text=move || total() < 0>{move || money(total(), "EUR")}</strong>
                    </button>
                    {move || accounts.get().into_iter().map(|a| {
                        let id = a.id;
                        let hint = [a.owner.clone(), format_iban(&a.iban)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
                        view! {
                            <button class="card bank-account" class:active=move || account.get() == Some(id) title=hint
                                on:click=move |_| account.set(Some(id))>
                                <span class="ellipsis">{account_title(&a)}</span>
                                <span class="muted small ellipsis">{format_iban(&a.iban)}</span>
                                <strong class:bad-text=a.balance.is_some_and(|b| b < 0)>{a.balance.map_or("–".to_string(), |b| money(b, &a.currency))}</strong>
                                {a.balance_date.as_deref().map(|d| view! { <span class="muted small">{format!("Stand {}", format_date(d))}</span> })}
                            </button>
                        }
                    }).collect_view()}
                </div>
                {move || account.get().map(|id| view! {
                    <div class="bank-persons">
                        <span class="muted small">"Gehört zu"</span>
                        <super::persons::LinkedPersons kind="accounts" target=id />
                    </div>
                })}
                <div class="card dash-card">
                    <div class="bank-search">
                        <input type="search" placeholder="Umsätze suchen: Name, Zweck, IBAN oder Betrag …" aria-label="Umsätze suchen"
                            prop:value=move || query.get() on:input=move |ev| query.set(event_target_value(&ev)) />
                        <Show when=move || contracts.list.with(|l| l.as_ref().is_some_and(|l| !l.is_empty()))>
                            <select aria-label="Vertrag" on:change=move |ev| contract.set(event_target_value(&ev))>
                                <option value="">"Mit und ohne Vertrag"</option>
                                <option value="0" selected=move || contract.with(|x| x == "0")>"Ohne Vertrag"</option>
                                {move || contracts.list.get().into_iter().flatten().map(|x| {
                                    let id = x.id.to_string();
                                    let sel = id == contract.get_untracked();
                                    view! { <option value=id selected=sel>{x.data.name}</option> }
                                }).collect_view()}
                            </select>
                        </Show>
                        {move || list.with(|l| match l {
                            Some(Ok(l)) => Some(format!("{} Buchungen · Eingang {} · Ausgang {}", l.total, money(l.income, "EUR"), money(l.expenses, "EUR"))),
                            _ => None,
                        }).map(|s| view! { <span class="muted small">{s}</span> })}
                    </div>
                    {move || match list.get() {
                        None => view! { <p class="muted">"Lade…"</p> }.into_any(),
                        Some(Err(e)) => view! { <p class="error-text">{e}</p> }.into_any(),
                        Some(Ok(l)) if l.items.is_empty() => view! { <p class="muted">"Keine Umsätze."</p> }.into_any(),
                        Some(Ok(l)) => {
                            let more = l.total > l.items.len() as i64;
                            let names: std::collections::HashMap<i64, String> = accounts.with_untracked(|a| a.iter().map(|a| (a.id, account_title(a))).collect());
                            let show_account = account.get_untracked().is_none() && names.len() > 1;
                            view! {
                                <ul class="bank-list">
                                    {l.items.into_iter().map(|t| {
                                        let acc = show_account.then(|| names.get(&t.account_id).cloned()).flatten();
                                        view! { <Row t=t account=acc contracts=contracts /> }
                                    }).collect_view()}
                                </ul>
                                {more.then(|| view! { <button on:click=move |_| fetch(true, false)>"Mehr anzeigen"</button> })}
                            }.into_any()
                        }
                    }}
                </div>
            </Show>
            <ContractDialog contracts=contracts />
        </div>
    }
}

/// Buchung; Antippen zeigt die Einzelheiten
#[component]
pub fn Row(t: BankTransaction, account: Option<String>, contracts: Contracts) -> impl IntoView {
    let booking = t.clone();
    let contract = t.contract_id;
    let name = move || contract.and_then(|id| contracts.name(id));
    let title = [&t.name, &t.posting_text, &t.purpose].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_else(|| "Buchung".into());
    let details: Vec<(&'static str, String)> = [
        ("IBAN", format_iban(&t.iban)),
        ("Buchungsart", t.posting_text),
        ("Wertstellung", t.value_date.as_deref().map(format_date).unwrap_or_default()),
        ("Referenz", t.end_to_end),
        ("Mandat", t.mandate),
        ("Gläubiger-ID", t.creditor),
    ]
    .into_iter()
    .filter(|(_, v)| !v.is_empty())
    .collect();
    view! {
        <li>
            <details class:pending=t.pending>
                <summary>
                    <span class="bank-date muted small">{if t.pending { "vorgemerkt".to_string() } else { format_date(&t.date) }}</span>
                    <span class="grow">
                        <span class="ellipsis">{title}</span>
                        <span class="muted small ellipsis">{t.purpose.clone()}</span>
                        {account.map(|a| view! { <span class="muted small ellipsis">{a}</span> })}
                        {move || name().map(|n| view! { <span class="bank-contract small"><Icon name="signature" class="sm" /><span class="ellipsis">{n}</span></span> })}
                    </span>
                    <strong class="bank-amount" class:good-text=t.amount.is_positive()>{money(t.amount, &t.currency)}</strong>
                </summary>
                <div class="bank-details small">
                    <p>{t.purpose}</p>
                    {details.into_iter().map(|(k, v)| view! { <div><span class="muted">{k}": "</span>{v}</div> }).collect_view()}
                    // Vorgemerktes ersetzt der nächste Abruf
                    {(!t.pending).then(|| view! {
                        <button on:click=move |_| contracts.ask(booking.clone())>
                            <Icon name="signature" class="sm" />{if contract.is_some() { "Vertrag ändern" } else { "Vertrag zuordnen" }}
                        </button>
                    })}
                </div>
            </details>
        </li>
    }
}

// ---------------------------------------------------------------------------
// Einstellungen

#[component]
pub fn BankSection() -> impl IntoView {
    let c = ctx();
    let bank = Bank::new();
    let product = RwSignal::new(String::new());
    Effect::new(move |prev: Option<String>| {
        let now = bank.data.with(|d| d.as_ref().map(|d| d.product_id.clone()).unwrap_or_default());
        if prev.as_ref() != Some(&now) {
            product.set(now.clone());
        }
        now
    });
    // Zugang in Bearbeitung: Some(None) = neu
    let editing = RwSignal::new(None::<Option<i64>>);
    let ids = bank.ids();
    let remove = move |x: BankConnection| {
        dialog::confirm_then(
            dialog::confirm(format!("Zugang „{}“ entfernen?", x.name), "Konten und alle abgerufenen Umsätze dieses Zugangs werden in Büro gelöscht. Bei der Bank ändert sich nichts.")
                .ok("Entfernen")
                .danger(),
            move || {
                spawn_local(async move {
                    if bank.send("DELETE", &format!("/api/bank/connections/{}", x.id), &()).await {
                        c.load_meta();
                    }
                });
            },
        );
    };
    view! {
        <h3>"Bankkonten"</h3>
        <p class="muted small">
            "Büro holt Kontostände und Umsätze über FinTS von deiner Bank (z. B. Volksbank, Sparkasse). Es liest nur, Überweisungen sind nicht möglich. "
            "Konten sehen nur Verwalter."
        </p>
        <h4>"Produkt-ID"</h4>
        <p class="muted small">
            "Banken antworten nur registrierten Programmen. Die Registrierung bei der Deutschen Kreditwirtschaft ist kostenlos: "
            <button class="link" on:click=move |_| crate::api::open_external(REGISTER_URL)>"Produkt registrieren"</button>
        </p>
        <form class="button-row" on:submit=move |ev: leptos::ev::SubmitEvent| {
            ev.prevent_default();
            let body = BankSettingsInput { product_id: product.get_untracked() };
            spawn_local(async move {
                if bank.send("PUT", "/api/bank/settings", &body).await {
                    c.notify("Produkt-ID gespeichert", false);
                }
            });
        }>
            <input aria-label="Produkt-ID" placeholder="25 Zeichen" maxlength="25" spellcheck="false"
                prop:value=move || product.get() on:input=move |ev| product.set(event_target_value(&ev)) />
            <button type="submit">"Speichern"</button>
        </form>
        <h4>"Zugänge"</h4>
        {move || bank.error.get().map(|e| view! { <p class="error-text">{e}</p> })}
        <ul class="bank-connections">
            <For each=move || ids.get() key=|id| *id let:id>
                <ConnectionRow bank=bank id=id>
                    <button class="icon" title="Bearbeiten" on:click=move |_| editing.set(Some(Some(id)))><Icon name="pencil" /></button>
                    <button class="icon" title="Entfernen" on:click={
                        let conn = bank.connection(id);
                        move |_| if let Some(x) = conn.get_untracked() { remove(x) }
                    }><Icon name="trash" /></button>
                </ConnectionRow>
            </For>
        </ul>
        {move || match editing.get() {
            Some(id) => {
                let conn = id.and_then(|id| bank.connection(id).get_untracked());
                view! { <ConnectionEditor bank=bank conn=conn on_done=Callback::new(move |_| editing.set(None)) /> }.into_any()
            }
            None => view! {
                <button on:click=move |_| editing.set(Some(None))><Icon name="plus" />"Bank hinzufügen"</button>
            }.into_any(),
        }}
        <p class="muted small">
            "Der tägliche Abruf braucht die gespeicherte PIN. Verlangt die Bank zwischendurch eine Freigabe, ruht er, bis du einmal selbst abrufst. "
            "Anmeldename und PIN liegen nur auf dem Büro-Server und gehören nicht zur Datensicherung, die Umsätze schon."
        </p>
    }
}

#[component]
fn ConnectionEditor(bank: Bank, conn: Option<BankConnection>, on_done: Callback<()>) -> impl IntoView {
    let c = ctx();
    let id = conn.as_ref().map(|x| x.id);
    let conn = conn.unwrap_or_default();
    let blz = RwSignal::new(conn.blz.clone());
    let search = RwSignal::new(String::new());
    let hits = RwSignal::new(Vec::<BankInfo>::new());
    let name = RwSignal::new(conn.name.clone());
    let user = RwSignal::new(conn.username.clone());
    let auto = RwSignal::new(conn.auto);
    let forget = RwSignal::new(false);
    let method = RwSignal::new(conn.tan_method.clone());
    let medium = RwSignal::new(conn.tan_medium.clone());
    let methods = StoredValue::new(conn.tan_methods.clone());
    let needs_medium = move || methods.with_value(|m| m.iter().any(|m| m.needs_medium && m.id == method.get()));
    let find = move |text: String| {
        search.set(text.clone());
        if text.trim().chars().count() < 3 {
            hits.set(Vec::new());
            return;
        }
        spawn_local(async move {
            let q = String::from(js_sys::encode_uri_component(text.trim()));
            let r = c.api.get::<Vec<BankInfo>>(&format!("/api/bank/banks?q={q}")).await;
            // Nur die Antwort auf den letzten Suchtext zählt
            if search.try_get_untracked() == Some(text) {
                hits.set(r.unwrap_or_default());
            }
        });
    };
    let old = conn.clone();
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let changed = |new: String, old: &str| Some(new).filter(|n| n != old);
        let body = BankConnectionInput {
            name: Some(name.get_untracked()),
            blz: id.is_none().then(|| blz.get_untracked()),
            username: Some(user.get_untracked()),
            auto: Some(auto.get_untracked()),
            forget_pin: forget.get_untracked(),
            tan_method: changed(method.get_untracked(), &old.tan_method),
            tan_medium: changed(medium.get_untracked(), &old.tan_medium),
        };
        spawn_local(async move {
            let r = match id {
                Some(id) => c.api.send_empty("PATCH", &format!("/api/bank/connections/{id}"), Some(&body)).await,
                None => c.api.send::<_, i64>("POST", "/api/bank/connections", &body).await.map(|_| ()),
            };
            match r {
                Ok(()) => {
                    c.notify("Zugang gespeichert", false);
                    c.load_meta();
                    bank.load();
                    on_done.run(());
                }
                Err(e) => c.notify(e, true),
            }
        });
    };
    view! {
        <form class="mail-editor card bank-editor" on:submit=submit>
            <h4>{if id.is_some() { "Zugang bearbeiten" } else { "Neuer Zugang" }}</h4>
            {id.is_none().then(|| view! {
                <label>"Bank suchen (Name, BLZ oder IBAN)"
                    <input type="search" placeholder="z. B. Volksbank Backnang" prop:value=move || search.get()
                        on:input=move |ev| find(event_target_value(&ev)) />
                </label>
                <Show when=move || !hits.with(Vec::is_empty)>
                    <div class="bank-hits">
                        {move || hits.get().into_iter().map(|b| {
                            let label = format!("{} ({})", b.name, b.blz);
                            view! {
                                <button type="button" on:click=move |_| {
                                    blz.set(b.blz.clone());
                                    name.set(b.name.clone());
                                    search.set(String::new());
                                    hits.set(Vec::new());
                                }>{label}</button>
                            }
                        }).collect_view()}
                    </div>
                </Show>
                <Show when=move || blz.with(|b| !b.is_empty())>
                    <p class="small">{move || format!("Gewählt: {} (BLZ {})", name.get(), blz.get())}</p>
                </Show>
            })}
            <label>"Bezeichnung"
                <input prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev)) />
            </label>
            <label>"Anmeldename (Volksbank: VR-NetKey oder Alias)"
                <input required autocomplete="off" spellcheck="false" prop:value=move || user.get() on:input=move |ev| user.set(event_target_value(&ev)) />
            </label>
            {(!conn.tan_methods.is_empty()).then(|| view! {
                <label>"TAN-Verfahren"
                    <select on:change=move |ev| method.set(event_target_value(&ev))>
                        {conn.tan_methods.clone().into_iter().map(|m| {
                            let (v, s) = (m.id.clone(), m.id);
                            view! { <option value=v selected=move || method.get() == s>{m.name}</option> }
                        }).collect_view()}
                    </select>
                </label>
                <Show when=needs_medium>
                    <label>"Name des TAN-Geräts (steht im Online-Banking)"
                        <input prop:value=move || medium.get() on:input=move |ev| medium.set(event_target_value(&ev)) />
                    </label>
                </Show>
            })}
            <label class="dialog-check">
                <input type="checkbox" prop:checked=move || auto.get() on:change=move |ev| auto.set(event_target_checked(&ev)) />
                "Täglich abrufen (mit gespeicherter PIN)"
            </label>
            {conn.has_pin.then(|| view! {
                <label class="dialog-check">
                    <input type="checkbox" prop:checked=move || forget.get() on:change=move |ev| forget.set(event_target_checked(&ev)) />
                    "Gespeicherte PIN löschen"
                </label>
            })}
            <div class="dialog-actions">
                <button type="button" on:click=move |_| on_done.run(())>"Abbrechen"</button>
                <button class="primary" type="submit" disabled=move || blz.with(String::is_empty)>"Speichern"</button>
            </div>
        </form>
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn iban() {
        assert_eq!(super::format_iban("DE89370400440532013000"), "DE89 3704 0044 0532 0130 00");
        assert_eq!(super::format_iban(""), "");
    }
}
