// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Wettervorhersage und Nachrichten in der Betriebs-Übersicht. Beide Karten
//! laden für sich, damit ein langsamer Dienst die Übersicht nicht aufhält, und
//! werden in der Karte selbst eingestellt (Ort bzw. Nachrichtenquellen).

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{FarmFeeds, FarmNews, FarmWeather, WeatherAlert, WeatherDay, WeatherPlace};
use wasm_bindgen::JsValue;

use crate::api::open_external;
use crate::icons::Icon;
use crate::state::ctx;
use crate::util::{format_date, format_ts};

/// Symbol und Bezeichnung zu einem Bright-Sky-Symbol
fn condition(icon: &str) -> (&'static str, &'static str) {
    match icon {
        "clear-day" => ("sun", "sonnig"),
        "clear-night" => ("moon", "klar"),
        "partly-cloudy-day" => ("cloud-sun", "teils bewölkt"),
        "partly-cloudy-night" => ("cloud-moon", "teils bewölkt"),
        "cloudy" => ("cloud", "bewölkt"),
        "fog" => ("fog", "neblig"),
        "wind" => ("wind", "windig"),
        "rain" => ("rain", "Regen"),
        "sleet" => ("snow", "Schneeregen"),
        "snow" => ("snow", "Schnee"),
        "hail" => ("rain", "Hagel"),
        "thunderstorm" => ("lightning", "Gewitter"),
        _ => ("cloud", ""),
    }
}

/// Gerundet, ohne „-0“
fn whole(v: f64) -> i64 {
    v.round() as i64
}

fn degrees(v: Option<f64>) -> String {
    v.map(|v| format!("{}°", whole(v))).unwrap_or_else(|| "–".into())
}

/// Niederschlag: „2,4 mm“, ab 10 mm ohne Nachkommastelle
fn millimeters(v: Option<f64>) -> String {
    match v {
        None => "–".into(),
        Some(v) if v < 0.05 => "0 mm".into(),
        Some(v) if v < 9.95 => format!("{v:.1} mm").replace('.', ","),
        Some(v) => format!("{} mm", whole(v)),
    }
}

/// `48565, Steinfurt, Kreis Steinfurt, …` → `48565 Steinfurt`
fn short_place(name: &str) -> String {
    let mut parts = name.split(',').map(str::trim);
    let first = parts.next().unwrap_or("");
    match parts.next() {
        Some(second) if !first.is_empty() && first.chars().all(|c| c.is_ascii_digit()) => format!("{first} {second}"),
        _ => first.to_string(),
    }
}

/// „Fr 25.12.“
fn day_label(date: &str) -> (&'static str, String) {
    let n = js_sys::Date::new(&JsValue::from_str(date)).get_utc_day() as usize;
    let weekday = ["So", "Mo", "Di", "Mi", "Do", "Fr", "Sa"].get(n).copied().unwrap_or("");
    (weekday, format_date(date).chars().take(6).collect())
}

/// Karte „Wetter“: Warnungen, aktuelle Werte und sieben Tage Vorhersage
#[component]
pub fn WeatherCard() -> impl IntoView {
    let c = ctx();
    // Ort und Quellen ändern nur Verwalter
    let admin = c.is_admin();
    let data = RwSignal::new(None::<Result<FarmWeather, String>>);
    let editing = RwSignal::new(false);
    let load = move || {
        spawn_local(async move {
            let r = c.api.get::<FarmWeather>("/api/farm/weather").await;
            let _ = data.try_set(Some(r));
        });
    };
    // „Aktualisieren“ und geänderte Dokumente; der Server antwortet aus dem Zwischenspeicher
    Effect::new(move |_| {
        c.refresh.track();
        load();
    });
    let place = move || data.with(|d| d.as_ref().and_then(|d| d.as_ref().ok()).and_then(|d| d.place.clone()));

    view! {
        <div class="card dash-card">
            <div class="farm-table-head">
                <h3>
                    <Icon name="cloud-sun" />"Wetter"
                    {move || place().map(|p| view! { <span class="muted weather-place" title=p.name.clone()>{short_place(&p.name)}</span> })}
                </h3>
                <Show when=move || admin && place().is_some() && !editing.get()>
                    <button class="link small" on:click=move |_| editing.set(true)>"Ort ändern"</button>
                </Show>
            </div>
            <Show when=move || editing.get()>
                <PlaceSearch
                    done=Callback::new(move |_| { editing.set(false); data.set(None); load(); })
                    cancel=Callback::new(move |_| editing.set(false)) />
            </Show>
            {move || match data.get() {
                None => view! { <p class="muted small">"Lade…"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="error-text small">{e}</p> }.into_any(),
                Some(Ok(d)) if d.place.is_none() => view! {
                    <p class="muted small">{if admin {
                        "Ort wählen, dann erscheinen hier die Vorhersage für sieben Tage und die amtlichen Wetterwarnungen."
                    } else {
                        "Noch kein Ort gewählt. Das kann ein Verwalter hier nachholen."
                    }}</p>
                    <Show when=move || admin && !editing.get()>
                        <div class="button-row">
                            <button on:click=move |_| editing.set(true)><Icon name="search" class="sm" />"Ort wählen"</button>
                        </div>
                    </Show>
                }.into_any(),
                Some(Ok(d)) => view! { <Forecast d=d /> }.into_any(),
            }}
        </div>
    }
}

#[component]
fn Forecast(d: FarmWeather) -> impl IntoView {
    let now = d.now.map(|n| {
        let (icon, label) = condition(&n.icon);
        let mut parts = Vec::new();
        if !label.is_empty() {
            parts.push(label.to_string());
        }
        if let Some(w) = n.wind {
            parts.push(format!("Wind {} km/h", whole(w)));
        }
        if let Some(h) = n.humidity {
            parts.push(format!("Luftfeuchte {} %", whole(h)));
        }
        view! {
            <p class="weather-now">
                <Icon name=icon />
                <strong>{degrees(n.temperature)}</strong>
                <span class="muted small">{format!("jetzt · {}", parts.join(" · "))}</span>
            </p>
        }
    });
    view! {
        {d.alerts.into_iter().map(|a| view! { <Alert a=a /> }).collect_view()}
        {(!d.error.is_empty()).then(|| view! { <p class="error-text small">{format!("Abruf fehlgeschlagen – {}", d.error)}</p> })}
        {now}
        <div class="weather-days">
            {d.days.into_iter().map(|d| view! { <Day d=d /> }).collect_view()}
        </div>
        <p class="muted small weather-source">
            "Quelle: Deutscher Wetterdienst, über Bright Sky"
            {d.updated_at.map(|t| format!(" · Stand {}", format_ts(t)))}
        </p>
    }
}

#[component]
fn Day(d: WeatherDay) -> impl IntoView {
    let (weekday, date) = day_label(&d.date);
    let (icon, label) = condition(&d.icon);
    let mut hints = vec![label.to_string()];
    if let Some(w) = d.wind {
        hints.push(format!("Wind bis {} km/h", whole(w)));
    }
    if let Some(s) = d.sunshine {
        hints.push(format!("{} Std. Sonne", format!("{s:.1}").replace('.', ",")));
    }
    hints.retain(|h| !h.is_empty());
    let frost = d.min.is_some_and(|m| m < 0.0);
    view! {
        <div class="weather-day" title=hints.join(" · ")>
            <span class="weather-date"><strong>{weekday}</strong><span class="muted">{date}</span></span>
            <span class="weather-icon" role="img" aria-label=label><Icon name=icon /></span>
            <span class="weather-temp">
                <strong title="Höchstwert">{degrees(d.max)}</strong>
                <span class=if frost { "weather-frost" } else { "muted" } title=if frost { "Tiefstwert, Frost" } else { "Tiefstwert" }>{degrees(d.min)}</span>
            </span>
            <span class="weather-value" title="Niederschlag und höchste Regenwahrscheinlichkeit">
                <Icon name="droplet" class="sm" />{millimeters(d.rain)}
                {d.rain_probability.map(|p| view! { <span class="muted">{format!("{} %", whole(p))}</span> })}
            </span>
            <span class="weather-value" title="Stärkste Windböe">
                <Icon name="wind" class="sm" />{d.gusts.or(d.wind).map(|g| format!("{} km/h", whole(g))).unwrap_or_else(|| "–".into())}
            </span>
        </div>
    }
}

#[component]
fn Alert(a: WeatherAlert) -> impl IntoView {
    let period = match (a.onset, a.expires) {
        (Some(o), Some(e)) => format!("{} bis {}", format_ts(o), format_ts(e)),
        (Some(o), None) => format!("ab {}", format_ts(o)),
        (None, Some(e)) => format!("bis {}", format_ts(e)),
        (None, None) => String::new(),
    };
    view! {
        <details class="weather-alert">
            <summary><Icon name="alert" class="sm" /><strong>{a.headline}</strong>" "<span class="small">{period}</span></summary>
            <p class="small">{a.description}</p>
        </details>
    }
}

/// Ort suchen und übernehmen
#[component]
fn PlaceSearch(done: Callback<()>, cancel: Callback<()>) -> impl IntoView {
    let c = ctx();
    let query = RwSignal::new(String::new());
    let found = RwSignal::new(None::<Vec<WeatherPlace>>);
    let busy = RwSignal::new(false);
    let search = move || {
        let q = query.get_untracked();
        if q.trim().is_empty() || busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let q = String::from(js_sys::encode_uri_component(q.trim()));
            match c.api.get::<Vec<WeatherPlace>>(&format!("/api/farm/places?q={q}")).await {
                Ok(v) => {
                    let _ = found.try_set(Some(v));
                }
                Err(e) => c.notify(e, true),
            }
            let _ = busy.try_set(false);
        });
    };
    let choose = move |p: WeatherPlace| {
        spawn_local(async move {
            match c.api.send_empty("PUT", "/api/farm/weather/place", Some(&p)).await {
                Ok(()) => done.run(()),
                Err(e) => c.notify(e, true),
            }
        });
    };
    view! {
        <form class="farm-info-form" on:submit=move |ev| { ev.prevent_default(); search(); }>
            <div class="button-row">
                <input type="search" class="farm-search" placeholder="Ort oder Postleitzahl" aria-label="Ort oder Postleitzahl"
                    prop:value=move || query.get() on:input=move |ev| query.set(event_target_value(&ev)) />
                <button type="submit" class="primary" disabled=move || busy.get()>{move || if busy.get() { "Suche …" } else { "Suchen" }}</button>
                <button type="button" on:click=move |_| cancel.run(())>"Abbrechen"</button>
            </div>
            {move || found.get().map(|v| if v.is_empty() {
                view! { <p class="muted small">"Kein Ort gefunden."</p> }.into_any()
            } else {
                view! {
                    <ul class="place-list">
                        {v.into_iter().map(|p| {
                            let name = p.name.clone();
                            view! { <li><button type="button" class="link" on:click=move |_| choose(p.clone())>{name}</button></li> }
                        }).collect_view()}
                    </ul>
                }.into_any()
            })}
            <p class="muted small">"Ortssuche: © OpenStreetMap-Mitwirkende"</p>
        </form>
    }
}

/// Karte „Nachrichten“: neueste Meldungen aus den eingestellten RSS-Feeds
#[component]
pub fn NewsCard() -> impl IntoView {
    let c = ctx();
    let admin = c.is_admin();
    let data = RwSignal::new(None::<Result<FarmNews, String>>);
    let editing = RwSignal::new(false);
    let feeds = RwSignal::new(String::new());
    let load = move || {
        spawn_local(async move {
            let r = c.api.get::<FarmNews>("/api/farm/news").await;
            let _ = data.try_set(Some(r));
        });
    };
    Effect::new(move |_| {
        c.refresh.track();
        load();
    });
    let edit = move |_| {
        let current = data.with_untracked(|d| match d {
            Some(Ok(n)) => n.feeds.join("\n"),
            _ => String::new(),
        });
        feeds.set(current);
        editing.set(true);
    };
    let save = move || {
        let body = FarmFeeds { feeds: feeds.get_untracked().lines().map(str::to_string).collect() };
        spawn_local(async move {
            match c.api.send_empty("PUT", "/api/farm/news/feeds", Some(&body)).await {
                Ok(()) => {
                    let _ = editing.try_set(false);
                    let _ = data.try_set(None);
                    load();
                }
                Err(e) => c.notify(e, true),
            }
        });
    };

    view! {
        <div class="card dash-card">
            <div class="farm-table-head">
                <h3><Icon name="news" />"Nachrichten"</h3>
                <Show when=move || admin && !editing.get() && data.with(|d| matches!(d, Some(Ok(_))))>
                    <button class="link small" on:click=edit>"Quellen ändern"</button>
                </Show>
            </div>
            <Show when=move || editing.get()>
                <form class="farm-info-form" on:submit=move |ev| { ev.prevent_default(); save(); }>
                    <label class="small">"Adressen von RSS- oder Atom-Feeds, eine je Zeile (leer: keine Nachrichten)"
                        <textarea rows="4" spellcheck="false" placeholder="https://…"
                            prop:value=move || feeds.get() on:input=move |ev| feeds.set(event_target_value(&ev))></textarea>
                    </label>
                    <div class="button-row">
                        <button type="submit" class="primary">"Speichern"</button>
                        <button type="button" on:click=move |_| editing.set(false)>"Abbrechen"</button>
                    </div>
                </form>
            </Show>
            {move || match data.get() {
                None => view! { <p class="muted small">"Lade…"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="error-text small">{e}</p> }.into_any(),
                Some(Ok(d)) => {
                    let empty = if d.feeds.is_empty() {
                        Some("Keine Nachrichtenquellen eingestellt.")
                    } else if d.items.is_empty() && d.errors.is_empty() {
                        Some("Keine Meldungen.")
                    } else {
                        None
                    };
                    view! {
                        {empty.map(|t| view! { <p class="muted small">{t}</p> })}
                        <ul class="news-list">
                            {d.items.into_iter().map(|n| {
                                let url = n.url.clone();
                                view! {
                                    <li>
                                        <a href=n.url.clone() target="_blank" rel="noopener noreferrer"
                                            on:click=move |ev| { ev.prevent_default(); open_external(&url); }>{n.title.clone()}</a>
                                        <span class="muted small">
                                            {n.source.clone()}{n.published.map(|t| format!(" · {}", format_ts(t)))}
                                        </span>
                                    </li>
                                }
                            }).collect_view()}
                        </ul>
                        {(!d.errors.is_empty()).then(|| view! {
                            <p class="error-text small">{format!("Nicht abrufbar – {}", d.errors.join("; "))}</p>
                        })}
                    }.into_any()
                }
            }}
        </div>
    }
}
