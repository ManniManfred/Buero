// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Wettervorhersage und Nachrichten für die Betriebs-Übersicht.
//!
//! Wetter: Bright Sky (<https://brightsky.dev>), eine JSON-Schnittstelle zu den
//! offenen Daten des Deutschen Wetterdienstes (Vorhersage und Warnungen), ohne
//! Schlüssel und auch gewerblich nutzbar. Ortssuche: Nominatim (OpenStreetMap),
//! nur auf ausdrückliche Suche. Nachrichten: frei wählbare RSS-/Atom-Feeds.
//!
//! Abgerufen wird vom Server und nur, wenn die Übersicht geöffnet ist; das
//! Ergebnis bleibt eine halbe Stunde im Speicher. Scheitert ein Abruf, kommt
//! der letzte Stand samt Fehlermeldung.

use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use futures_util::future::join_all;
use futures_util::StreamExt;
use mail_parser::DateTime;
use quick_xml::events::Event;
use serde::Deserialize;
use tokio::sync::Mutex;

use shared::{FarmFeeds, FarmNews, FarmWeather, NewsItem, WeatherAlert, WeatherDay, WeatherNow, WeatherPlace};

use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::util::{berlin_date_hour, date_to_ts, fmt_date, now};

/// So lange gilt ein Abruf bzw. so lange wird nach einem Fehler gewartet
const FRESH: i64 = 30 * 60;
const RETRY: i64 = 2 * 60;
const TIMEOUT: Duration = Duration::from_secs(12);
const MAX_RESPONSE: usize = 4 * 1024 * 1024;
/// Vorhersagetage einschließlich heute
const DAYS: i64 = 7;
const MAX_FEEDS: usize = 10;
const MAX_NEWS: usize = 12;

/// Letzter Stand; die Sperre bleibt während des Abrufs, damit gleichzeitige
/// Aufrufe nicht mehrfach abfragen
#[derive(Default)]
pub struct Cache {
    weather: Mutex<Option<Entry<FarmWeather>>>,
    news: Mutex<Option<Entry<FarmNews>>>,
}

struct Entry<T> {
    /// Nächster Abruf frühestens (Unix-Zeit)
    until: i64,
    data: T,
}

#[derive(sqlx::FromRow)]
struct Row {
    place: String,
    lat: Option<f64>,
    lon: Option<f64>,
    feeds: String,
}

async fn load(st: &AppState) -> AppResult<Row> {
    Ok(sqlx::query_as("SELECT place, lat, lon, feeds FROM farm_info WHERE id = 1").fetch_one(&st.pool).await?)
}

/// GET mit Zeit- und Größenbegrenzung; Fehler als kurzer Text für die Oberfläche
async fn fetch(st: &AppState, url: &str, query: &[(&str, String)]) -> Result<Vec<u8>, String> {
    let describe = |e: reqwest::Error| {
        if e.is_timeout() { "keine Antwort (Zeitüberschreitung)".to_string() } else { "nicht erreichbar".to_string() }
    };
    let resp = st.http.get(url).query(query).timeout(TIMEOUT).send().await.map_err(describe)?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    let mut body = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        body.extend_from_slice(&chunk.map_err(describe)?);
        if body.len() > MAX_RESPONSE {
            return Err("Antwort zu groß".into());
        }
    }
    Ok(body)
}

async fn fetch_json<T: serde::de::DeserializeOwned>(st: &AppState, url: &str, query: &[(&str, String)]) -> Result<T, String> {
    serde_json::from_slice(&fetch(st, url, query).await?).map_err(|_| "unerwartete Antwort".into())
}

fn rfc3339(s: &str) -> Option<i64> {
    DateTime::parse_rfc3339(s.trim()).map(|d| d.to_timestamp())
}

// ---------------------------------------------------------------------------
// Wetter
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SkyWeather {
    weather: Vec<SkyHour>,
}

/// Eine Stunde von Bright Sky (`units=dwd`: °C, km/h, mm, Minuten). Summen und
/// Böen gelten für die Stunde vor `timestamp`.
#[derive(Deserialize, Default, Clone)]
#[serde(default)]
struct SkyHour {
    timestamp: String,
    temperature: Option<f64>,
    relative_humidity: Option<f64>,
    precipitation: Option<f64>,
    precipitation_probability: Option<f64>,
    precipitation_probability_6h: Option<f64>,
    wind_speed: Option<f64>,
    wind_gust_speed: Option<f64>,
    sunshine: Option<f64>,
    icon: Option<String>,
}

#[derive(Deserialize)]
struct SkyAlerts {
    alerts: Vec<SkyAlert>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SkyAlert {
    headline_de: Option<String>,
    event_de: Option<String>,
    headline_en: Option<String>,
    description_de: Option<String>,
    onset: Option<String>,
    expires: Option<String>,
}

fn max(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    [a, b].into_iter().flatten().reduce(f64::max)
}

fn min(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    [a, b].into_iter().flatten().reduce(f64::min)
}

fn add(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    [a, b].into_iter().flatten().reduce(|x, y| x + y)
}

/// Symbol des Tages: Gewitter zählt immer, Regen und Schnee ab 0,5 mm am Tag,
/// sonst das häufigste Symbol zwischen 7 und 20 Uhr
fn day_icon(hours: &[(i64, String)], rain: f64) -> String {
    if hours.iter().any(|(_, i)| i == "thunderstorm") {
        return "thunderstorm".into();
    }
    let most = |want: &dyn Fn(i64, &str) -> bool| {
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for (_, i) in hours.iter().filter(|(h, i)| want(*h, i)) {
            match counts.iter_mut().find(|(k, _)| k == i) {
                Some(c) => c.1 += 1,
                None => counts.push((i, 1)),
            }
        }
        // bei Gleichstand das frühere
        counts.iter().rev().max_by_key(|c| c.1).map(|c| c.0.to_string())
    };
    let wet = |i: &str| matches!(i, "rain" | "snow" | "sleet" | "hail");
    let icon = (rain >= 0.5)
        .then(|| most(&|_, i| wet(i)))
        .flatten()
        .or_else(|| most(&|h, i| (7..=20).contains(&h) && !wet(i)))
        .or_else(|| most(&|_, _| true))
        .unwrap_or_default();
    icon.replace("-night", "-day")
}

/// Stundenwerte zu Tagen (ab `today`) zusammenfassen
fn days(hours: &[SkyHour], today: &str) -> Vec<WeatherDay> {
    let mut out: Vec<(WeatherDay, Vec<(i64, String)>)> = Vec::new();
    for h in hours {
        let Some(ts) = rfc3339(&h.timestamp) else { continue };
        // Werte gelten für die Stunde davor: 00:00 gehört zum Vortag
        let (date, hour) = berlin_date_hour(ts - 3_600);
        if date.as_str() < today {
            continue;
        }
        if out.last().is_none_or(|(d, _)| d.date != date) {
            out.push((WeatherDay { date, ..Default::default() }, Vec::new()));
        }
        let Some((d, icons)) = out.last_mut() else { continue };
        d.min = min(d.min, h.temperature);
        d.max = max(d.max, h.temperature);
        d.rain = add(d.rain, h.precipitation);
        d.rain_probability = max(d.rain_probability, max(h.precipitation_probability, h.precipitation_probability_6h));
        d.wind = max(d.wind, h.wind_speed);
        d.gusts = max(d.gusts, h.wind_gust_speed);
        d.sunshine = add(d.sunshine, h.sunshine.map(|m| m / 60.0));
        if let Some(i) = h.icon.clone().filter(|i| !i.is_empty()) {
            icons.push((hour + 1, i));
        }
    }
    out.truncate(DAYS as usize);
    out.into_iter()
        .map(|(mut d, icons)| {
            d.icon = day_icon(&icons, d.rain.unwrap_or(0.0));
            d
        })
        .collect()
}

/// Letzte Stunde, die schon begonnen hat (höchstens drei Stunden alt)
fn current(hours: &[SkyHour], now: i64) -> Option<WeatherNow> {
    let h = hours
        .iter()
        .filter_map(|h| Some((rfc3339(&h.timestamp)?, h)))
        .filter(|(t, h)| *t <= now && now - t < 3 * 3_600 && h.temperature.is_some())
        .max_by_key(|(t, _)| *t)?
        .1;
    Some(WeatherNow {
        icon: h.icon.clone().unwrap_or_default(),
        temperature: h.temperature,
        humidity: h.relative_humidity,
        wind: h.wind_speed,
    })
}

fn alerts(list: Vec<SkyAlert>, now: i64) -> Vec<WeatherAlert> {
    let mut out: Vec<WeatherAlert> = list
        .into_iter()
        .filter_map(|a| {
            Some(WeatherAlert {
                headline: a.headline_de.or(a.event_de).or(a.headline_en).filter(|h| !h.trim().is_empty())?,
                description: a.description_de.unwrap_or_default(),
                onset: a.onset.as_deref().and_then(rfc3339),
                expires: a.expires.as_deref().and_then(rfc3339),
            })
        })
        .filter(|a| a.expires.is_none_or(|e| e > now))
        .collect();
    out.sort_by_key(|a| a.onset);
    out
}

async fn fetch_weather(st: &AppState, p: &WeatherPlace) -> Result<FarmWeather, String> {
    let at = now();
    let today = berlin_date_hour(at).0;
    let end = fmt_date(date_to_ts(&today).unwrap_or(at) + DAYS * 86_400);
    let pos = [("lat", p.lat.to_string()), ("lon", p.lon.to_string())];
    let mut query = pos.to_vec();
    query.extend([("tz", "Europe/Berlin".to_string()), ("units", "dwd".into()), ("date", today.clone()), ("last_date", end)]);
    let base = &st.config.weather_url;
    let (forecast_url, alerts_url) = (format!("{base}/weather"), format!("{base}/alerts"));
    let (w, a) = tokio::join!(
        fetch_json::<SkyWeather>(st, &forecast_url, &query),
        fetch_json::<SkyAlerts>(st, &alerts_url, &pos),
    );
    let hours = w?.weather;
    let days = days(&hours, &today);
    if days.is_empty() {
        return Err("keine Vorhersage für diesen Ort".into());
    }
    // Ohne Warnungen ist die Vorhersage noch brauchbar – das Fehlen aber sagen
    let (alerts, error) = match a {
        Ok(a) => (alerts(a.alerts, at), String::new()),
        Err(e) => (Vec::new(), format!("Wetterwarnungen: {e}")),
    };
    Ok(FarmWeather { place: Some(p.clone()), now: current(&hours, at), days, alerts, updated_at: Some(at), error })
}

/// Wetter am gewählten Ort (höchstens eine halbe Stunde alt)
pub async fn weather(State(st): State<AppState>) -> AppResult<Json<FarmWeather>> {
    let r = load(&st).await?;
    let (Some(lat), Some(lon)) = (r.lat, r.lon) else { return Ok(Json(FarmWeather::default())) };
    let place = WeatherPlace { name: r.place, lat, lon };
    let mut cache = st.farm_info.weather.lock().await;
    let old = cache.take().filter(|e| e.data.place.as_ref() == Some(&place));
    let entry = match old {
        Some(e) if now() < e.until => e,
        old => match fetch_weather(&st, &place).await {
            Ok(data) => Entry { until: now() + if data.error.is_empty() { FRESH } else { RETRY }, data },
            Err(e) => {
                tracing::warn!("Wettervorhersage: {e}");
                let mut data = old.map(|o| o.data).unwrap_or_default();
                // Vergangene Tage und abgelaufene Warnungen nicht weiter zeigen
                let today = berlin_date_hour(now()).0;
                data.days.retain(|d| d.date >= today);
                data.alerts.retain(|a| a.expires.is_none_or(|t| t > now()));
                data.now = None;
                data.place = Some(place);
                data.error = e;
                Entry { until: now() + RETRY, data }
            }
        },
    };
    let data = entry.data.clone();
    *cache = Some(entry);
    Ok(Json(data))
}

/// Ort der Vorhersage festlegen
pub async fn put_place(State(st): State<AppState>, Json(p): Json<WeatherPlace>) -> AppResult<StatusCode> {
    if !(-90.0..=90.0).contains(&p.lat) || !(-180.0..=180.0).contains(&p.lon) {
        return Err(AppError::bad_request("Ungültige Koordinaten"));
    }
    // Zwei Nachkommastellen (rund 1 km) reichen und verraten nicht die Hofstelle
    let round = |v: f64| (v * 100.0).round() / 100.0;
    sqlx::query("UPDATE farm_info SET place = ?, lat = ?, lon = ? WHERE id = 1")
        .bind(p.name.trim())
        .bind(round(p.lat))
        .bind(round(p.lon))
        .execute(&st.pool)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct PlaceQuery {
    #[serde(default)]
    q: String,
}

#[derive(Deserialize)]
struct Found {
    display_name: String,
    lat: String,
    lon: String,
}

/// Orte zu einem Namen oder einer Postleitzahl suchen
pub async fn places(State(st): State<AppState>, Query(q): Query<PlaceQuery>) -> AppResult<Json<Vec<WeatherPlace>>> {
    let q = q.q.trim();
    if q.is_empty() {
        return Ok(Json(Vec::new()));
    }
    let url = format!("{}/search", st.config.geocoder_url);
    let query = [
        ("q", q.to_string()),
        ("format", "jsonv2".into()),
        ("limit", "6".into()),
        ("accept-language", "de".into()),
        ("countrycodes", "de,at,ch,nl,be,lu,dk,pl,cz,fr".into()),
    ];
    let found: Vec<Found> = fetch_json(&st, &url, &query)
        .await
        .map_err(|e| AppError::new(StatusCode::BAD_GATEWAY, format!("Ortssuche: {e}")))?;
    let mut out: Vec<WeatherPlace> = Vec::new();
    for f in found {
        let (Ok(lat), Ok(lon)) = (f.lat.parse(), f.lon.parse()) else { continue };
        if out.iter().all(|p| p.name != f.display_name) {
            out.push(WeatherPlace { name: f.display_name, lat, lon });
        }
    }
    Ok(Json(out))
}

// ---------------------------------------------------------------------------
// Nachrichten
// ---------------------------------------------------------------------------

fn split_feeds(s: &str) -> Vec<String> {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect()
}

/// `https://www.agrarheute.com/news.xml` → `agrarheute.com`
fn source_name(url: &str) -> String {
    let host = reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_else(|| url.to_string());
    host.strip_prefix("www.").map(str::to_string).unwrap_or(host)
}

/// Text des Feeds; ältere Feeds sind noch Latin-1
fn decode(body: &[u8]) -> String {
    let head = String::from_utf8_lossy(&body[..body.len().min(200)]).to_ascii_lowercase();
    let declaration = head.split("?>").next().unwrap_or("");
    if ["iso-8859-1", "iso-8859-15", "windows-1252"].iter().any(|e| declaration.contains(e)) {
        body.iter().map(|&b| b as char).collect()
    } else {
        String::from_utf8_lossy(body).trim_start_matches('\u{feff}').to_string()
    }
}

/// Zeichen aus HTML, die XML nicht kennt, in Überschriften aber vorkommen
fn entity(name: &str) -> Option<&'static str> {
    Some(match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => " ",
        "auml" => "ä",
        "ouml" => "ö",
        "uuml" => "ü",
        "Auml" => "Ä",
        "Ouml" => "Ö",
        "Uuml" => "Ü",
        "szlig" => "ß",
        "ndash" => "–",
        "mdash" => "—",
        "bdquo" => "„",
        "ldquo" => "“",
        "rdquo" => "”",
        "sbquo" => "‚",
        "lsquo" => "‘",
        "rsquo" => "’",
        "hellip" => "…",
        "euro" => "€",
        "shy" => "",
        _ => return None,
    })
}

fn unescape(s: &str) -> String {
    quick_xml::escape::unescape_with(s, entity).map(|c| c.into_owned()).unwrap_or_else(|_| s.to_string())
}

/// Einträge eines Feeds (RSS 2.0, RSS 1.0/RDF, Atom)
fn parse_feed(xml: &str, source: &str) -> Result<Vec<NewsItem>, String> {
    let mut reader = crate::util::xml_reader(xml);
    reader.config_mut().check_end_names = false;
    let mut out = Vec::new();
    let mut is_feed = false;
    let mut item: Option<NewsItem> = None;
    // Offene Elemente innerhalb des Eintrags: nur direkte Kinder zählen
    // (`media:content/media:title` ist keine Überschrift)
    let mut path: Vec<String> = Vec::new();
    let mut text = String::new();
    loop {
        let event = match reader.read_event() {
            Ok(e) => e,
            // Rest unlesbar: Einträge bis hierher verwenden
            Err(_) if !out.is_empty() => break,
            Err(_) => return Err("kein lesbarer Feed".into()),
        };
        // Leere Elemente haben kein End-Ereignis
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                let full = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if matches!(full.as_str(), "rss" | "feed") || full.ends_with(":RDF") {
                    is_feed = true;
                }
                let Some(it) = item.as_mut() else {
                    if !empty && matches!(full.as_str(), "item" | "entry") {
                        item = Some(NewsItem { source: source.to_string(), ..Default::default() });
                        path.clear();
                    }
                    continue;
                };
                // Atom: <link href="…" rel="alternate"/>
                if path.is_empty() && full == "link" {
                    let attr = |k: &str| e.try_get_attribute(k).ok().flatten().map(|a| unescape(&String::from_utf8_lossy(&a.value)));
                    if let Some(href) = attr("href").filter(|_| attr("rel").is_none_or(|r| r == "alternate")) {
                        it.url = href;
                    }
                }
                if !empty {
                    path.push(full);
                    text.clear();
                }
            }
            Event::Text(t) => text.push_str(&String::from_utf8_lossy(&t)),
            Event::GeneralRef(r) => text.push_str(&crate::util::xml_ref(&r, entity)),
            Event::CData(t) => text.push_str(&String::from_utf8_lossy(&t)),
            Event::End(_) => {
                let Some(it) = item.as_mut() else { continue };
                let Some(name) = path.pop() else {
                    // Ende des Eintrags; nur Web-Adressen verlinken (kein `javascript:`)
                    let it = item.take().unwrap_or_default();
                    if !it.title.is_empty() && (it.url.starts_with("https://") || it.url.starts_with("http://")) {
                        out.push(it);
                    }
                    continue;
                };
                let value = std::mem::take(&mut text);
                let value = value.trim();
                if !path.is_empty() || value.is_empty() {
                    continue;
                }
                match name.as_str() {
                    // Überschriften sind oft doppelt maskiert (`&amp;amp;`, HTML in CDATA)
                    "title" => it.title = unescape(value).split_whitespace().collect::<Vec<_>>().join(" "),
                    "link" => it.url = value.to_string(),
                    "pubDate" => it.published = DateTime::parse_rfc822(value).map(|d| d.to_timestamp()),
                    "published" | "dc:date" => it.published = rfc3339(value),
                    "updated" if it.published.is_none() => it.published = rfc3339(value),
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if is_feed { Ok(out) } else { Err("kein RSS- oder Atom-Feed".into()) }
}

/// Meldungen aller Quellen: neueste zuerst, jede Adresse nur einmal
fn merge(lists: Vec<Vec<NewsItem>>) -> Vec<NewsItem> {
    let mut seen = std::collections::HashSet::new();
    let mut all: Vec<NewsItem> = lists.into_iter().flatten().filter(|i| seen.insert(i.url.clone())).collect();
    all.sort_by_key(|i| std::cmp::Reverse(i.published));
    all.truncate(MAX_NEWS);
    all
}

/// Neueste Meldungen der eingestellten Quellen
pub async fn news(State(st): State<AppState>) -> AppResult<Json<FarmNews>> {
    let feeds = split_feeds(&load(&st).await?.feeds);
    let mut cache = st.farm_info.news.lock().await;
    let old = cache.take().filter(|e| e.data.feeds == feeds);
    if let Some(e) = old.as_ref().filter(|e| now() < e.until) {
        let data = e.data.clone();
        *cache = old;
        return Ok(Json(data));
    }
    let results = join_all(feeds.iter().map(|url| async {
        let name = source_name(url);
        let r = match fetch(&st, url, &[]).await {
            Ok(body) => parse_feed(&decode(&body), &name),
            Err(e) => Err(e),
        };
        (name, r)
    }))
    .await;
    let (mut lists, mut errors) = (Vec::new(), Vec::new());
    for (name, r) in results {
        match r {
            Ok(l) => lists.push(l),
            Err(e) => {
                tracing::warn!("Nachrichten {name}: {e}");
                // Meldungen dieser Quelle vom letzten Mal behalten
                if let Some(o) = &old {
                    lists.push(o.data.items.iter().filter(|i| i.source == name).cloned().collect());
                }
                errors.push(format!("{name}: {e}"));
            }
        }
    }
    let data = FarmNews { feeds, items: merge(lists), errors };
    *cache = Some(Entry { until: now() + if data.errors.is_empty() { FRESH } else { RETRY }, data: data.clone() });
    Ok(Json(data))
}

/// Nachrichtenquellen festlegen (leere Liste = keine Nachrichten)
pub async fn put_feeds(State(st): State<AppState>, Json(i): Json<FarmFeeds>) -> AppResult<StatusCode> {
    let mut feeds: Vec<String> = Vec::new();
    for f in split_feeds(&i.feeds.join("\n")) {
        let ok = reqwest::Url::parse(&f).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some());
        if !ok {
            return Err(AppError::bad_request(format!("Keine gültige Adresse (https://…): {f}")));
        }
        if !feeds.contains(&f) {
            feeds.push(f);
        }
    }
    if feeds.len() > MAX_FEEDS {
        return Err(AppError::bad_request(format!("Höchstens {MAX_FEEDS} Nachrichtenquellen")));
    }
    sqlx::query("UPDATE farm_info SET feeds = ? WHERE id = 1").bind(feeds.join("\n")).execute(&st.pool).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hour(ts: &str, temp: f64, rain: f64, icon: &str) -> SkyHour {
        SkyHour { timestamp: ts.into(), temperature: Some(temp), precipitation: Some(rain), icon: Some(icon.into()), ..Default::default() }
    }

    #[test]
    fn hours_become_days() {
        let h = [
            // gehört noch zum Vortag
            hour("2026-12-25T00:00:00+01:00", -9.0, 5.0, "snow"),
            hour("2026-12-25T01:00:00+01:00", -2.0, 0.0, "clear-night"),
            hour("2026-12-25T12:00:00+01:00", 4.0, 0.2, "cloudy"),
            // Mitternacht zählt zum abgelaufenen Tag
            hour("2026-12-26T00:00:00+01:00", 1.0, 0.1, "rain"),
            hour("2026-12-26T12:00:00+01:00", 6.0, 3.0, "rain"),
        ];
        let d = days(&h, "2026-12-25");
        assert_eq!(d.len(), 2);
        assert_eq!((d[0].date.as_str(), d[0].min, d[0].max, d[0].icon.as_str()), ("2026-12-25", Some(-2.0), Some(4.0), "cloudy"));
        assert!((d[0].rain.unwrap() - 0.3).abs() < 1e-9);
        assert_eq!((d[1].date.as_str(), d[1].icon.as_str()), ("2026-12-26", "rain"));
        assert_eq!(d[1].gusts, None);

        let at = rfc3339("2026-12-25T12:40:00+01:00").unwrap();
        assert_eq!(current(&h, at).unwrap().temperature, Some(4.0));
        assert!(current(&h, at + 5 * 3_600).is_none());
    }

    #[test]
    fn expired_alerts_are_dropped() {
        let a: SkyAlerts = serde_json::from_str(
            r#"{"alerts":[{"headline_de":"Amtliche WARNUNG vor FROST","onset":"2026-12-25T18:00:00+01:00","expires":"2026-12-26T09:00:00+01:00"},
                {"headline_de":"alt","expires":"2026-12-24T09:00:00+01:00"},{"headline_de":null}],"location":null}"#,
        )
        .unwrap();
        let out = alerts(a.alerts, rfc3339("2026-12-25T12:00:00+01:00").unwrap());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].headline, "Amtliche WARNUNG vor FROST");
    }

    #[test]
    fn rss_and_atom() {
        let rss = r#"<?xml version="1.0"?><rss version="2.0"><channel><title>Kanal</title><link>https://x.de</link>
            <item><title><![CDATA[Weizen &amp; Raps]]></title><link>https://x.de/1?a=1&amp;b=2</link><pubDate>Fri, 25 Dec 2026 10:00:00 +0100</pubDate>
              <media:content url="b.jpg"><media:title>Bild</media:title><title>Bild</title></media:content><atom:link href="https://x.de/self"/></item>
            <item><title>B&ouml;rse &#8211; Milch</title><link>https://x.de/2</link><pubDate>Fri, 25 Dec 2026 11:00:00 GMT</pubDate></item>
            <item><title>böse</title><link>javascript:alert(1)</link></item></channel></rss>"#;
        let l = parse_feed(rss, "x.de").unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!((l[0].title.as_str(), l[0].url.as_str()), ("Weizen & Raps", "https://x.de/1?a=1&b=2"));
        assert_eq!(l[0].published, rfc3339("2026-12-25T09:00:00Z"));
        assert_eq!(l[1].title, "Börse – Milch");
        assert_eq!(l[1].published, rfc3339("2026-12-25T11:00:00Z"));
        assert_eq!(merge(vec![l.clone(), l])[0].url, "https://x.de/2");

        let atom = r#"<feed xmlns="http://www.w3.org/2005/Atom"><entry><title>A</title><link rel="self" href="https://y.de/s"/>
            <link href="https://y.de/a?x=1&amp;y=2"/><updated>2026-12-25T10:00:00+01:00</updated></entry></feed>"#;
        let l = parse_feed(atom, "y.de").unwrap();
        assert_eq!((l[0].url.as_str(), l[0].published), ("https://y.de/a?x=1&y=2", rfc3339("2026-12-25T09:00:00Z")));

        assert!(parse_feed("<!DOCTYPE html><html><body>x</body></html>", "z").is_err());
        assert!(parse_feed("", "z").is_err());
    }

    #[test]
    fn latin1_feed() {
        let mut b = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><rss>".to_vec();
        b.push(0xfc);
        assert!(decode(&b).ends_with('ü'));
        assert_eq!(source_name("https://www.agrarheute.com/news.xml"), "agrarheute.com");
    }

    #[tokio::test]
    async fn settings() {
        let (st, _rx) = crate::state::test_state().await;
        // Ohne Ort wird nichts abgerufen
        assert_eq!(weather(State(st.clone())).await.unwrap().0, FarmWeather::default());
        assert_eq!(split_feeds(&load(&st).await.unwrap().feeds).len(), 2);

        put_place(State(st.clone()), Json(WeatherPlace { name: "Hof".into(), lat: 52.12345, lon: 7.98765 })).await.unwrap();
        let r = load(&st).await.unwrap();
        assert_eq!((r.lat, r.lon), (Some(52.12), Some(7.99)));
        assert!(put_place(State(st.clone()), Json(WeatherPlace { name: "x".into(), lat: 91.0, lon: 0.0 })).await.is_err());

        let bad = FarmFeeds { feeds: vec!["file:///etc/passwd".into()] };
        assert!(put_feeds(State(st.clone()), Json(bad)).await.is_err());
        put_feeds(State(st.clone()), Json(FarmFeeds::default())).await.unwrap();
        assert_eq!(news(State(st.clone())).await.unwrap().0, FarmNews::default());
        crate::state::cleanup_test_state(&st);
    }
}
