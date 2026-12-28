// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Strom: Bereich „Strom“ (`#/strom`) mit Verbrauch je Tag, Monat und Jahr aus den Zählern der
//! Shelly-Geräte; Zugang, Preis und Rollen der Geräte unter Einstellungen → Strom.

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{
    energy_cost, format_amount, format_kwh, parse_amount, ShellyBucket, ShellyConnect, ShellyMeter, ShellyMeterInput, ShellySettingsInput, ShellyStats,
    ShellyStatus, METER_CONSUMER, METER_IGNORED, METER_MAIN, METER_PRODUCTION,
};
use wasm_bindgen::JsValue;

use super::bank::money;
use super::todos::today;
use super::work_times::{day_label, day_number, month_label, shift_month, MONTHS};
use crate::dialog;
use crate::icons::Icon;
use crate::state::{ctx, Ctx};
use crate::util::format_ts;

const ROLES: [(&str, &str); 4] = [
    (METER_CONSUMER, "Verbraucher"),
    (METER_MAIN, "Zähler fürs ganze Haus"),
    (METER_PRODUCTION, "Erzeugung (z. B. Solar)"),
    (METER_IGNORED, "Nicht mitzählen"),
];

#[derive(Clone, Copy)]
struct Power {
    c: Ctx,
    data: RwSignal<Option<ShellyStatus>>,
    error: RwSignal<Option<String>>,
    /// Zählt geladene Stände, danach auch die Statistik neu holen
    loaded: RwSignal<u32>,
}

impl Power {
    fn new() -> Self {
        let p = Power { c: ctx(), data: RwSignal::new(None), error: RwSignal::new(None), loaded: RwSignal::new(0) };
        spawn_local(p.load());
        p
    }

    async fn load(self) {
        let r = self.c.api.get::<ShellyStatus>("/api/shelly").await;
        // Die Ansicht kann inzwischen geschlossen sein
        if self.loaded.try_update(|n| *n += 1).is_none() {
            return;
        }
        match r {
            Ok(v) => {
                self.error.set(None);
                if self.data.with_untracked(|d| d.as_ref() != Some(&v)) {
                    self.data.set(Some(v));
                }
            }
            Err(e) => self.error.set(Some(e)),
        }
    }

    /// Anfrage ohne Antwort, danach neu laden
    async fn send<B: serde::Serialize>(self, method: &str, path: &str, body: &B) -> bool {
        let r = self.c.api.send_empty(method, path, Some(body)).await;
        let ok = r.is_ok();
        if let Err(e) = r {
            self.c.notify(e, true);
        }
        self.load().await;
        ok
    }

    fn price(self) -> i64 {
        self.data.with(|d| d.as_ref().map_or(0, |d| d.price))
    }
}

fn watts(w: f64) -> String {
    let w = w.round() as i64;
    // Ganze Watt mit Tausenderpunkt
    format!("{} W", format_amount(w * 100).trim_end_matches(",00"))
}

/// Zeitraum (`JJJJ`, `JJJJ-MM`, `JJJJ-MM-TT`) um eins verschieben
fn shift(period: &str, by: i64) -> String {
    match period.len() {
        4 => (period.parse::<i64>().unwrap_or(2000) + by).to_string(),
        7 => shift_month(period, by),
        _ => {
            let ms = (day_number(period) + by) as f64 * 86_400_000.0;
            String::from(js_sys::Date::new(&JsValue::from_f64(ms)).to_iso_string()).chars().take(10).collect()
        }
    }
}

/// Zum Zeitraum anderer Länge wechseln: der heutige, wenn er darin liegt, sonst der erste
fn resize(period: &str, len: usize) -> String {
    let now = today();
    if len <= period.len() {
        period[..len].to_string()
    } else if now.starts_with(period) {
        now[..len].to_string()
    } else {
        format!("{period}-01-01")[..len].to_string()
    }
}

fn period_label(period: &str) -> String {
    match period.len() {
        4 => period.to_string(),
        7 => month_label(period),
        _ => day_label(period),
    }
}

fn bucket_label(period: &str, i: i64) -> String {
    match period.len() {
        4 => MONTHS.get(i as usize - 1).copied().unwrap_or_default().to_string(),
        7 => day_label(&format!("{period}-{i:02}")),
        _ => format!("{i}–{} Uhr", i + 1),
    }
}

/// Beschriftung unter dem Balken; viele Balken nur stellenweise
fn tick(period: &str, i: i64) -> String {
    match period.len() {
        4 => MONTHS.get(i as usize - 1).map(|m| m.chars().take(3).collect()).unwrap_or_default(),
        7 if i == 1 || i % 5 == 0 => i.to_string(),
        10 if i % 6 == 0 => i.to_string(),
        _ => String::new(),
    }
}

/// Runder Wert über dem Maximum für die Achse (Wh)
fn axis_top(max: f64) -> f64 {
    if max <= 0.0 {
        return 1000.0;
    }
    let base = 10f64.powf(max.log10().floor());
    [1.0, 2.0, 4.0, 5.0, 10.0].into_iter().map(|f| f * base).find(|v| *v >= max * 0.999).unwrap_or(max)
}

/// Achsenwert: `0,5`, `20`, `1.000`
fn axis_label(wh: f64) -> String {
    let s = format_amount((wh / 10.0).round() as i64);
    if s.contains(',') { s.trim_end_matches('0').trim_end_matches(',').to_string() } else { s }
}

// ---------------------------------------------------------------------------
// Bereich „Strom“

#[component]
pub fn PowerView() -> impl IntoView {
    let c = ctx();
    let power = Power::new();
    let period = RwSignal::new(today()[..7].to_string());
    // Nur dieser Messkanal
    let meter = RwSignal::new(None::<i64>);
    let stats = RwSignal::new(None::<Result<(String, ShellyStats), String>>);
    let turn = StoredValue::new(0u32);
    // Bleibt beim Auffrischen und Blättern aufgeklappt
    let table = RwSignal::new(false);
    Effect::new(move |_| {
        power.loaded.track();
        let p = period.get();
        let filter = meter.get().map(|m| format!("&meter={m}")).unwrap_or_default();
        turn.update_value(|t| *t += 1);
        let mine = turn.get_value();
        spawn_local(async move {
            let r = c.api.get::<ShellyStats>(&format!("/api/shelly/stats?period={p}{filter}")).await;
            // Antworten auf überholte Anfragen verwerfen
            if turn.try_get_value() == Some(mine) {
                let new = Some(r.map(|s| (p, s)));
                if stats.with_untracked(|old| *old != new) {
                    stats.set(new);
                }
            }
        });
    });
    // Büro liest alle fünf Minuten neue Stände
    let handle = set_interval_with_handle(move || spawn_local(power.load()), std::time::Duration::from_secs(60)).ok();
    on_cleanup(move || {
        if let Some(h) = handle {
            h.clear();
        }
    });

    let busy = RwSignal::new(false);
    let refresh = move |_| {
        busy.set(true);
        spawn_local(async move {
            power.send("POST", "/api/shelly/fetch", &()).await;
            let _ = busy.try_set(false);
        });
    };
    let connected = move || power.data.with(|d| d.as_ref().is_some_and(|d| !d.server.is_empty()));
    let meter_name = move || meter.get().and_then(|id| power.data.with(|d| d.as_ref()?.meters.iter().find(|m| m.id == id).map(|m| m.name.clone())));

    view! {
        <div class="dashboard bank-area power-area">
            <div class="dashboard-head">
                <button class="icon mobile-only" title="Sammlungen und Filter" aria-label="Sammlungen und Filter"
                    on:click=move |_| c.sidebar_open.set(true)><Icon name="menu" /></button>
                <h2>"Strom"</h2>
                <Show when=connected>
                    <button title="Zählerstände jetzt abrufen" aria-label="Zählerstände jetzt abrufen" disabled=move || busy.get() on:click=refresh>
                        <Icon name="rotate" /><span class="btn-text">{move || if busy.get() { "Ruft ab …" } else { "Abrufen" }}</span>
                    </button>
                </Show>
            </div>
            {move || power.error.get().map(|e| view! { <p class="error-text">{e}</p> })}
            {move || power.data.with(|d| d.as_ref().and_then(|d| d.last_error.clone())).map(|e| view! { <p class="error-text">{e}</p> })}
            <Show when=move || power.data.with(|d| d.as_ref().is_some_and(|d| d.server.is_empty()))>
                <div class="card dash-card">
                    <h3>"Shelly ist nicht verbunden"</h3>
                    <p class="muted small">"Unter Einstellungen → Strom einrichten."</p>
                    <button on:click=move |_| c.show_settings.set(true)><Icon name="settings" class="sm" />"Einstellungen öffnen"</button>
                </div>
            </Show>
            <div class="bank-search power-filter">
                <div class="button-row">
                    {[(10, "Tag"), (7, "Monat"), (4, "Jahr")].into_iter().map(|(len, label)| view! {
                        <button class:primary=move || period.with(String::len) == len aria-pressed=move || (period.with(String::len) == len).to_string()
                            on:click=move |_| period.update(|p| *p = resize(p, len))>{label}</button>
                    }).collect_view()}
                </div>
                <div class="button-row">
                    <button class="icon" title="Zurück" aria-label="Voriger Zeitraum" on:click=move |_| period.update(|p| *p = shift(p, -1))><Icon name="chevron-right" class="flip" /></button>
                    <strong class="work-month">{move || period_label(&period.get())}</strong>
                    <button class="icon" title="Weiter" aria-label="Nächster Zeitraum" disabled=move || period.with(|p| p.as_str() >= &today()[..p.len()])
                        on:click=move |_| period.update(|p| *p = shift(p, 1))><Icon name="chevron-right" /></button>
                </div>
                {move || meter_name().map(|n| view! {
                    <button title="Wieder alle Geräte zeigen" on:click=move |_| meter.set(None)>{n}<Icon name="x" class="sm" /></button>
                })}
            </div>
            {move || match stats.get() {
                None => view! { <p class="muted">"Lädt …"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="error-text">{e}</p> }.into_any(),
                Some(Ok((p, s))) => view! {
                    <Tiles power=power period=p.clone() stats=s.clone() single=meter.get_untracked() />
                    {if s.days == 0 && s.meters.is_empty() {
                        view! { <div class="card dash-card"><p class="muted">"Für diesen Zeitraum gibt es keine Messwerte."</p></div> }.into_any()
                    } else {
                        view! {
                            <Chart power=power period=p stats=s.clone() open=period table=table />
                            <Meters power=power stats=s meter=meter />
                        }.into_any()
                    }}
                }.into_any(),
            }}
        </div>
    }
}

/// Leistung beim letzten Abruf, nach denselben Regeln wie die Statistik
fn power_now(meters: &[ShellyMeter], single: Option<i64>) -> Option<f64> {
    let kind = if meters.iter().any(|m| m.kind == METER_MAIN) { METER_MAIN } else { METER_CONSUMER };
    let list: Vec<f64> = meters.iter().filter(|m| m.online && single.map_or(m.kind == kind, |id| m.id == id)).filter_map(|m| m.power).collect();
    (!list.is_empty()).then(|| list.iter().sum())
}

#[component]
fn Tiles(power: Power, period: String, stats: ShellyStats, single: Option<i64>) -> impl IntoView {
    let s = stats;
    let solar = s.produced > 0.0 || s.returned > 0.0;
    let change = s.previous.filter(|p| *p >= 1.0).map(|p| {
        let pct = ((s.used - p) / p * 100.0).round() as i64;
        let before = match period.len() {
            4 => "Vorjahr",
            7 => "Vormonat",
            _ => "Vortag",
        };
        let running = if today().starts_with(&period) { " bis hierher" } else { "" };
        format!("{}{pct} % gegenüber {before}{running}", if pct > 0 { "+" } else { "" })
    });
    let average = (period.len() < 10 && s.days > 1).then(|| format_kwh(s.used / s.days as f64));
    let used = s.used;
    view! {
        <div class="stat-tiles">
            <div class="card stat-tile">
                <span class="stat-label">{if s.main && solar { "Aus dem Netz" } else { "Verbrauch" }}</span>
                <span class="stat-value">{format_kwh(used)}</span>
                {change.map(|t| view! { <span class="muted small">{t}</span> })}
            </div>
            {move || (power.price() > 0).then(|| view! {
                <div class="card stat-tile" title="Mit dem Strompreis aus den Einstellungen, ohne Grundpreis">
                    <span class="stat-label">"Kosten"</span>
                    <span class="stat-value">{money(energy_cost(used, power.price()), "EUR")}</span>
                </div>
            })}
            {average.map(|a| view! { <div class="card stat-tile"><span class="stat-label">"Im Schnitt pro Tag"</span><span class="stat-value">{a}</span></div> })}
            {(s.produced > 0.0).then(|| view! { <div class="card stat-tile"><span class="stat-label">"Erzeugt"</span><span class="stat-value">{format_kwh(s.produced)}</span></div> })}
            {(s.returned > 0.0).then(|| view! { <div class="card stat-tile"><span class="stat-label">"Eingespeist"</span><span class="stat-value">{format_kwh(s.returned)}</span></div> })}
            {move || power.data.with(|d| d.as_ref().and_then(|d| Some((power_now(&d.meters, single)?, d.last_success)))).map(|(w, at)| view! {
                <div class="card stat-tile">
                    <span class="stat-label">"Leistung"</span>
                    <span class="stat-value">{watts(w)}</span>
                    {at.map(|t| view! { <span class="muted small">{format!("Stand {}", format_ts(t))}</span> })}
                </div>
            })}
        </div>
    }
}

/// Balken je Stunde, Tag oder Monat. Der Wert unter dem Zeiger steht über dem Diagramm,
/// Antippen öffnet den Monat bzw. Tag.
#[component]
fn Chart(power: Power, period: String, stats: ShellyStats, open: RwSignal<String>, table: RwSignal<bool>) -> impl IntoView {
    let solar = stats.produced > 0.0 || stats.returned > 0.0;
    let buckets = stats.buckets;
    let top = axis_top(buckets.iter().map(|b| b.used).fold(0.0, f64::max));
    let hover = RwSignal::new(None::<usize>);
    let title = match period.len() {
        4 => "Verbrauch je Monat",
        7 => "Verbrauch je Tag",
        _ => "Verbrauch je Stunde",
    };
    let zoom = period.len() < 10;
    let describe = {
        let period = period.clone();
        move |b: &ShellyBucket| {
            let mut t = format!("{}: {}", bucket_label(&period, b.index), format_kwh(b.used));
            if power.price() > 0 {
                t += &format!(" · {}", money(energy_cost(b.used, power.price()), "EUR"));
            }
            t
        }
    };
    let readout = {
        let (buckets, describe) = (buckets.clone(), describe.clone());
        move || match hover.get().and_then(|i| buckets.get(i)) {
            Some(b) => describe(b),
            None if zoom => "Balken antippen, um hineinzugehen".to_string(),
            None => "Zeigen oder antippen für den genauen Wert".to_string(),
        }
    };
    let columns = {
        let (buckets, period) = (buckets.clone(), period.clone());
        move || {
            buckets.iter().enumerate().map(|(i, b)| {
                let target = format!("{period}-{:02}", b.index);
                view! {
                    <button type="button" class="vbar-col" aria-label=describe(b)
                        on:pointerenter=move |_| hover.set(Some(i)) on:pointerleave=move |_| hover.set(None)
                        on:focus=move |_| hover.set(Some(i)) on:blur=move |_| hover.set(None)
                        on:click=move |_| if zoom && target.as_str() <= &today()[..target.len()] { open.set(target.clone()) } else { hover.set(Some(i)) }>
                        <span class="vbar-track"><span class="vbar" class:zero=b.used <= 0.0 style=format!("height: {:.2}%", b.used / top * 100.0)></span></span>
                        <span class="vbar-label">{tick(&period, b.index)}</span>
                    </button>
                }
            }).collect_view()
        }
    };
    let rows = move || {
        buckets.iter().filter(|b| b.used + b.produced + b.returned > 0.0).map(|b| view! {
            <tr>
                <td>{bucket_label(&period, b.index)}</td>
                <td class="num">{format_kwh(b.used)}</td>
                {(power.price() > 0).then(|| view! { <td class="num">{money(energy_cost(b.used, power.price()), "EUR")}</td> })}
                {solar.then(|| view! { <td class="num">{format_kwh(b.produced)}</td><td class="num">{format_kwh(b.returned)}</td> })}
            </tr>
        }).collect_view()
    };
    view! {
        <div class="card dash-card">
            <h3>{title}</h3>
            <p class="muted small" aria-live="polite">{readout}</p>
            <div class="power-chart">
                <div class="power-axis" aria-hidden="true">
                    <span>{format!("{} kWh", axis_label(top))}</span><span>{axis_label(top / 2.0)}</span><span>"0"</span>
                </div>
                <div class="vbars">{columns}</div>
            </div>
            <details class="storage-details" prop:open=move || table.get_untracked()>
                <summary on:click=move |_| table.update(|t| *t = !*t)>"Als Tabelle"</summary>
                <div class="power-table">
                    <table class="num-table">
                        <thead><tr>
                            <th>"Zeit"</th><th class="num">"Verbrauch"</th>
                            {move || (power.price() > 0).then(|| view! { <th class="num">"Kosten"</th> })}
                            {solar.then(|| view! { <th class="num">"Erzeugt"</th><th class="num">"Eingespeist"</th> })}
                        </tr></thead>
                        <tbody>{rows}</tbody>
                    </table>
                </div>
            </details>
        </div>
    }
}

/// Verbraucher nach Größe; mit einem Zähler fürs Haus auch der Rest, den kein Gerät einzeln misst
#[component]
fn Meters(power: Power, stats: ShellyStats, meter: RwSignal<Option<i64>>) -> impl IntoView {
    let list: Vec<_> = stats.meters.iter().filter(|m| m.kind == METER_CONSUMER).cloned().collect();
    let sum: f64 = list.iter().map(|m| m.wh).sum();
    let house: f64 = stats.meters.iter().filter(|m| m.kind == METER_MAIN).map(|m| m.wh).sum();
    // Mit Solarstrom sagt der Bezug aus dem Netz nichts über den Rest
    let rest = (!stats.meters.iter().any(|m| m.kind == METER_PRODUCTION) && !list.is_empty() && house > sum).then_some(house - sum);
    let max = list.iter().map(|m| m.wh).chain(rest).fold(1.0, f64::max);
    let width = move |wh: f64| format!("width: {:.2}%", wh / max * 100.0);
    let value = move |wh: f64| {
        let cost = (power.price() > 0).then(|| view! { <span class="power-cost">{format!(" · {}", money(energy_cost(wh, power.price()), "EUR"))}</span> });
        view! { {format_kwh(wh)}{cost} }
    };
    (!list.is_empty()).then(|| view! {
        <div class="card dash-card">
            <h3>"Verbraucher"</h3>
            <div class="hbars">
                {list.into_iter().map(|m| {
                    let (id, wh) = (m.id, m.wh);
                    let toggle = move || meter.update(|s| *s = if *s == Some(id) { None } else { Some(id) });
                    view! {
                        <div class="hbar-row" role="button" tabindex="0" title="Nur dieses Gerät zeigen" class:active=move || meter.get() == Some(id)
                            on:click=move |_| toggle()
                            on:keydown=move |ev| if matches!(ev.key().as_str(), "Enter" | " ") { ev.prevent_default(); toggle(); }>
                            <span class="hbar-label"><span class="ellipsis">{m.name}</span></span>
                            <span class="hbar-track"><span class="hbar" style=width(wh)></span></span>
                            <span class="hbar-value">{move || value(wh)}</span>
                        </div>
                    }
                }).collect_view()}
                {rest.map(|wh| view! {
                    <div class="hbar-row static">
                        <span class="hbar-label muted"><span class="ellipsis">"Nicht einzeln gemessen"</span></span>
                        <span class="hbar-track"><span class="hbar power-rest" style=width(wh)></span></span>
                        <span class="hbar-value">{move || value(wh)}</span>
                    </div>
                })}
            </div>
        </div>
    })
}

// ---------------------------------------------------------------------------
// Einstellungen → Strom

#[component]
pub fn PowerSection() -> impl IntoView {
    let c = ctx();
    let power = Power::new();
    let server = RwSignal::new(String::new());
    let key = RwSignal::new(String::new());
    let price = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    // Verbunden, aber der Schlüssel soll geändert werden
    let change = RwSignal::new(false);
    let saved_price = Memo::new(move |_| power.price());
    Effect::new(move |_| {
        let p = saved_price.get();
        price.set(if p > 0 { format_amount(p) } else { String::new() });
    });
    let saved_server = Memo::new(move |_| power.data.with(|d| d.as_ref().map(|d| d.server.clone()).unwrap_or_default()));
    Effect::new(move |_| server.set(saved_server.get()));
    let connected = move || saved_server.with(|s| !s.is_empty());

    let connect = move || {
        let body = ShellyConnect { server: server.get_untracked(), auth_key: key.get_untracked() };
        busy.set(true);
        spawn_local(async move {
            if power.send("PUT", "/api/shelly/connection", &body).await {
                c.notify("Shelly ist verbunden", false);
                c.load_meta();
                let _ = key.try_set(String::new());
                let _ = change.try_set(false);
            }
            let _ = busy.try_set(false);
        });
    };
    let disconnect = move |_| {
        dialog::confirm_then(
            dialog::confirm("Shelly trennen?", "Büro vergisst den Schlüssel und liest keine Zähler mehr. Die bisherigen Messwerte bleiben.").ok("Trennen").danger(),
            move || {
                spawn_local(async move {
                    power.send("DELETE", "/api/shelly/connection", &()).await;
                    c.load_meta();
                });
            },
        );
    };
    let save_price = move || {
        let text = price.get_untracked();
        let value = if text.trim().is_empty() { Some(0) } else { parse_amount(&text) };
        let Some(value) = value else {
            c.notify("Den Strompreis bitte so eingeben: 32,45", true);
            return;
        };
        spawn_local(async move {
            if power.send("PATCH", "/api/shelly", &ShellySettingsInput { price: value }).await {
                c.notify("Strompreis gespeichert", false);
            }
        });
    };
    let ids = Memo::new(move |_| power.data.with(|d| d.as_ref().map(|d| d.meters.iter().map(|m| m.id).collect::<Vec<_>>()).unwrap_or_default()));

    view! {
        <h3>"Strom (Shelly)"</h3>
        <p class="muted small">
            "Büro liest alle fünf Minuten die Stromzähler deiner Shelly-Geräte aus der Shelly-Cloud und zeigt den Verbrauch unter „Strom“. "
            "Es liest nur und schaltet nichts. Den Verbrauch sehen nur Verwalter."
        </p>
        {move || power.error.get().map(|e| view! { <p class="error-text">{e}</p> })}
        <Show when=move || connected() && !change.get()>
            <div class="bank-row">
                <div class="grow">
                    <strong>"Verbunden"</strong>
                    <div class="small muted">{move || power.data.with(|d| d.as_ref().and_then(|d| d.last_success)).map(|t| format!("Zuletzt abgerufen: {}", format_ts(t)))}</div>
                    {move || power.data.with(|d| d.as_ref().and_then(|d| d.last_error.clone())).map(|e| view! { <div class="small bad-text">{e}</div> })}
                </div>
                <button on:click=move |_| change.set(true)>"Schlüssel ändern"</button>
                <button class="danger" on:click=disconnect>"Trennen"</button>
            </div>
        </Show>
        <Show when=move || power.data.with(Option::is_some) && (!connected() || change.get())>
            <p class="muted small">
                "Beides steht in der Shelly-App unter Benutzereinstellungen → „Autorisierungs-Cloud-Schlüssel“ (Authorization cloud key). "
                "Änderst du dein Shelly-Passwort, gilt ein neuer Schlüssel."
            </p>
            <form class="bank-editor power-connect" on:submit=move |ev: leptos::ev::SubmitEvent| { ev.prevent_default(); connect(); }>
                <label>"Server-Adresse"
                    <input required spellcheck="false" autocapitalize="off" placeholder="https://shelly-12-eu.shelly.cloud"
                        prop:value=move || server.get() on:input=move |ev| server.set(event_target_value(&ev)) />
                </label>
                <label>"Schlüssel"
                    <input type="password" required autocomplete="off" prop:value=move || key.get() on:input=move |ev| key.set(event_target_value(&ev)) />
                </label>
                <div class="button-row">
                    <button class="primary" type="submit" disabled=move || busy.get()>{move || if busy.get() { "Verbindet …" } else { "Verbinden" }}</button>
                    <Show when=move || change.get()><button type="button" on:click=move |_| change.set(false)>"Abbrechen"</button></Show>
                </div>
            </form>
        </Show>
        <h4>"Strompreis"</h4>
        <form class="button-row power-price" on:submit=move |ev: leptos::ev::SubmitEvent| { ev.prevent_default(); save_price(); }>
            <input aria-label="Strompreis in Cent je kWh" inputmode="decimal" placeholder="32,45"
                prop:value=move || price.get() on:input=move |ev| price.set(event_target_value(&ev)) />
            <span>"Cent je kWh"</span>
            <button type="submit">"Speichern"</button>
        </form>
        <p class="muted small">"Damit rechnet Büro alle Kosten aus, auch die früherer Zeiträume. Der Grundpreis ist nicht dabei."</p>
        <Show when=move || !ids.with(Vec::is_empty)>
            <h4>"Geräte"</h4>
            <p class="muted small">
                "Misst ein Gerät (z. B. Shelly 3EM) den ganzen Haushalt, wähle dafür „Zähler fürs ganze Haus“. Sonst zählte der Strom der übrigen Geräte doppelt."
            </p>
            <ul class="bank-connections">
                <For each=move || ids.get() key=|id| *id let:id><MeterRow power=power id=id /></For>
            </ul>
        </Show>
        <Show when=move || connected() && ids.with(Vec::is_empty)>
            <p class="muted small">"In diesem Shelly-Konto misst kein Gerät den Stromverbrauch."</p>
        </Show>
    }
}

#[component]
fn MeterRow(power: Power, id: i64) -> impl IntoView {
    let m = Memo::new(move |_| power.data.with(|d| d.as_ref().and_then(|d| d.meters.iter().find(|m| m.id == id).cloned())).unwrap_or_default());
    let patch = move |body: ShellyMeterInput| {
        spawn_local(async move {
            power.send("PATCH", &format!("/api/shelly/meters/{id}"), &body).await;
        });
    };
    let rename = move |_| {
        let now = m.get_untracked();
        spawn_local(async move {
            let d = dialog::prompt("Gerät umbenennen", "Name (leer = Name aus der Shelly-App)").value(now.own_name).placeholder(now.name);
            if let Some(a) = d.ask().await {
                patch(ShellyMeterInput { name: Some(a.value), kind: None });
            }
        });
    };
    let remove = move |_| {
        dialog::confirm_then(
            dialog::confirm(
                format!("„{}“ mit allen Messwerten löschen?", m.get_untracked().name),
                "Gedacht für Geräte, die es nicht mehr gibt. Ist das Gerät noch in deinem Shelly-Konto, erscheint es wieder und zählt neu.",
            )
            .ok("Löschen")
            .danger(),
            move || {
                spawn_local(async move {
                    power.send("DELETE", &format!("/api/shelly/meters/{id}"), &()).await;
                });
            },
        );
    };
    view! {
        <li class="bank-connection">
            <div class="bank-row power-meter">
                <div class="grow">
                    <strong>{move || m.with(|m| m.name.clone())}</strong>
                    <div class="small muted">{move || m.with(|m| {
                        let now = if m.online { m.power.map(watts).unwrap_or_else(|| "online".into()) } else { "nicht erreichbar".into() };
                        [m.model.clone(), now].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
                    })}</div>
                </div>
                <select aria-label="Rolle" on:change=move |ev| patch(ShellyMeterInput { name: None, kind: Some(event_target_value(&ev)) })>
                    {ROLES.into_iter().map(|(value, label)| view! {
                        <option value=value prop:selected=move || m.with(|m| m.kind == value)>{label}</option>
                    }).collect_view()}
                </select>
                <button class="icon" title="Umbenennen" aria-label="Umbenennen" on:click=rename><Icon name="pencil" /></button>
                <button class="icon" title="Löschen" aria-label="Löschen" on:click=remove><Icon name="trash" /></button>
            </div>
        </li>
    }
}
