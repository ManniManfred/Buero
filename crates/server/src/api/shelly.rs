// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Stromverbrauch: Zugang zur Shelly-Cloud, Messkanäle und Statistik (nur Verwalter, siehe `crate::shelly`).

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use shared::{
    ShellyBucket, ShellyConnect, ShellyMeter, ShellyMeterInput, ShellyMeterSum, ShellySettingsInput, ShellyStats, ShellyStatus, METER_CONSUMER,
    METER_IGNORED, METER_MAIN, METER_PRODUCTION,
};

use crate::error::{AppError, AppResult};
use crate::shelly::{self, Secret};
use crate::state::AppState;
use crate::util::{berlin_offset, date_to_ts, fmt_date, now};

/// Anzeigename: eigener, sonst aus der App, sonst Modell und Ende der Kennung
const NAME: &str = "COALESCE(NULLIF(m.name, ''), NULLIF(m.cloud_name, ''), TRIM(m.model || ' ' || SUBSTR(m.device, -6)) || ' ' || m.channel)";

fn bad(e: anyhow::Error) -> AppError {
    AppError::bad_request(format!("{e:#}"))
}

/// Verbunden oder schon Messkanäle da? (Eintrag „Strom“ in der Seitenleiste)
pub async fn configured(st: &AppState) -> bool {
    let meters = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM shelly_meters)").fetch_one(&st.pool).await.unwrap_or(false);
    meters || matches!(shelly::secret(st).await, Ok(Some(_)))
}

pub async fn status(State(st): State<AppState>) -> AppResult<Json<ShellyStatus>> {
    let server = shelly::secret(&st).await?.map(|s| s.server).unwrap_or_default();
    let (price, last_success, last_error) =
        sqlx::query_as("SELECT price, last_success, last_error FROM shelly_settings WHERE id = 1").fetch_one(&st.pool).await?;
    type Row = (i64, String, String, String, String, String, String, bool, Option<f64>);
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "SELECT m.id, {NAME} AS title, m.name, m.device, m.channel, m.model, m.kind, m.online <> 0, m.power FROM shelly_meters m ORDER BY title COLLATE NOCASE, m.id"
    ))
    .fetch_all(&st.pool)
    .await?;
    let meters = rows
        .into_iter()
        .map(|(id, name, own_name, device, channel, model, kind, online, power)| ShellyMeter { id, name, own_name, device, channel, model, kind, online, power })
        .collect();
    Ok(Json(ShellyStatus { server, price, last_success, last_error, meters }))
}

pub async fn connect(State(st): State<AppState>, Json(i): Json<ShellyConnect>) -> AppResult<StatusCode> {
    let server = shelly::server_url(&i.server).map_err(bad)?;
    let auth_key = i.auth_key.trim().to_string();
    if auth_key.is_empty() {
        return Err(AppError::bad_request("Der Schlüssel fehlt"));
    }
    shelly::connect(&st, Secret { server, auth_key }).await.map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn disconnect(State(st): State<AppState>) -> AppResult<StatusCode> {
    shelly::disconnect(&st).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn fetch(State(st): State<AppState>) -> AppResult<StatusCode> {
    shelly::fetch(&st, true).await.map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn update(State(st): State<AppState>, Json(i): Json<ShellySettingsInput>) -> AppResult<StatusCode> {
    // Höchstens 10 € je kWh
    if !(0..=100_000).contains(&i.price) {
        return Err(AppError::bad_request("Ungültiger Strompreis"));
    }
    sqlx::query("UPDATE shelly_settings SET price = ? WHERE id = 1").bind(i.price).execute(&st.pool).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn update_meter(State(st): State<AppState>, Path(id): Path<i64>, Json(i): Json<ShellyMeterInput>) -> AppResult<StatusCode> {
    if i.kind.as_deref().is_some_and(|k| ![METER_CONSUMER, METER_MAIN, METER_PRODUCTION, METER_IGNORED].contains(&k)) {
        return Err(AppError::bad_request("Unbekannte Rolle"));
    }
    let name = i.name.map(|n| n.trim().chars().take(100).collect::<String>());
    let n = sqlx::query("UPDATE shelly_meters SET name = COALESCE(?, name), kind = COALESCE(?, kind) WHERE id = ?")
        .bind(name)
        .bind(i.kind)
        .bind(id)
        .execute(&st.pool)
        .await?;
    if n.rows_affected() == 0 { Err(AppError::not_found()) } else { Ok(StatusCode::NO_CONTENT) }
}

/// Messkanal samt Messwerten löschen (liefert das Gerät weiter, beginnt er von vorn)
pub async fn delete_meter(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let n = sqlx::query("DELETE FROM shelly_meters WHERE id = ?").bind(id).execute(&st.pool).await?;
    if n.rows_affected() == 0 { Err(AppError::not_found()) } else { Ok(StatusCode::NO_CONTENT) }
}

// ---------------------------------------------------------------------------
// Statistik

/// Zeitraum aus der Anfrage: `2026-12-28`, `2026-12` oder `2026`
struct Period {
    /// Erster Tag und der erste danach
    from: String,
    to: String,
    /// Erster Tag des Zeitraums davor
    before: String,
    /// Spalte, nach der die Balken gruppieren, erster und letzter Balken
    column: &'static str,
    first: i64,
    last: i64,
}

fn parse_period(s: &str) -> Option<Period> {
    const DAY: i64 = 86_400;
    let numbers: Vec<i64> = s.split('-').map(|p| p.parse().ok().filter(|n| *n > 0)).collect::<Option<_>>()?;
    let valid = |d: String| date_to_ts(&d).filter(|t| fmt_date(*t) == d);
    let year = *numbers.first().filter(|y| (1971..=9998).contains(*y))?;
    Some(match (numbers.as_slice(), s.len()) {
        ([_], 4) => Period {
            from: format!("{year}-01-01"),
            to: format!("{}-01-01", year + 1),
            before: format!("{}-01-01", year - 1),
            column: "CAST(SUBSTR(h.date, 6, 2) AS INTEGER)",
            first: 1,
            last: 12,
        },
        ([_, _], 7) => {
            let from = valid(format!("{s}-01"))?;
            // Vom Ersten 31 Tage weiter liegt immer im nächsten Monat
            let next = format!("{}-01", &fmt_date(from + 31 * DAY)[..7]);
            Period {
                from: fmt_date(from),
                before: format!("{}-01", &fmt_date(from - DAY)[..7]),
                last: (date_to_ts(&next)? - from) / DAY,
                to: next,
                column: "CAST(SUBSTR(h.date, 9, 2) AS INTEGER)",
                first: 1,
            }
        }
        ([_, _, _], 10) => {
            let from = valid(s.to_string())?;
            Period { from: s.into(), to: fmt_date(from + DAY), before: fmt_date(from - DAY), column: "h.hour", first: 0, last: 23 }
        }
        _ => return None,
    })
}

/// Unix-Zeit, zu der ein Tag in Deutschland beginnt
fn day_start(date: &str) -> i64 {
    let utc = date_to_ts(date).unwrap_or(0);
    utc - berlin_offset(utc - 3600)
}

#[derive(Deserialize)]
pub struct StatsQuery {
    /// `JJJJ-MM-TT`, `JJJJ-MM` oder `JJJJ`
    period: String,
    /// Nur dieser Messkanal
    meter: Option<i64>,
}

/// Ein Messgerät an der Solaranlage zählt je nach Modell und Einbau vorwärts oder rückwärts
const PRODUCED: &str = "MAX(h.used, h.returned)";

pub async fn stats(State(st): State<AppState>, Query(q): Query<StatsQuery>) -> AppResult<Json<ShellyStats>> {
    let p = parse_period(&q.period).ok_or_else(|| AppError::bad_request("Ungültiger Zeitraum"))?;
    stats_at(&st, &p, q.meter, now()).await.map(Json)
}

async fn stats_at(st: &AppState, p: &Period, meter: Option<i64>, now: i64) -> AppResult<ShellyStats> {
    let rows: Vec<(i64, String, String, f64)> = sqlx::query_as(&format!(
        "SELECT m.id, {NAME}, m.kind, SUM(CASE m.kind WHEN '{METER_PRODUCTION}' THEN {PRODUCED} ELSE h.used END) AS wh \
         FROM shelly_hours h JOIN shelly_meters m ON m.id = h.meter_id \
         WHERE h.date >= ? AND h.date < ? AND m.kind <> '{METER_IGNORED}' GROUP BY m.id ORDER BY wh DESC, m.id"
    ))
    .bind(&p.from)
    .bind(&p.to)
    .fetch_all(&st.pool)
    .await?;
    let meters: Vec<ShellyMeterSum> = rows.into_iter().map(|(id, name, kind, wh)| ShellyMeterSum { id, name, kind, wh }).collect();
    let main = meter.is_none() && meters.iter().any(|m| m.kind == METER_MAIN);

    // Was als Verbrauch zählt (`?3`: einzelner Messkanal)
    let counted = match meter {
        Some(_) => "m.id = ?3".to_string(),
        None => format!("(?3 IS NULL AND m.kind = '{}')", if main { METER_MAIN } else { METER_CONSUMER }),
    };
    let used = match meter {
        // Einzeln gewählt zeigt auch die Solaranlage ihre Werte
        Some(_) => format!("CASE WHEN {counted} THEN CASE m.kind WHEN '{METER_PRODUCTION}' THEN {PRODUCED} ELSE h.used END ELSE 0 END"),
        None => format!("CASE WHEN {counted} THEN h.used ELSE 0 END"),
    };
    let house = |expr: &str, kind: &str| if meter.is_some() { "0.0".to_string() } else { format!("CASE m.kind WHEN '{kind}' THEN {expr} ELSE 0 END") };
    let found: Vec<(i64, f64, f64, f64)> = sqlx::query_as(&format!(
        "SELECT {column}, SUM({used}) + 0.0, SUM({returned}) + 0.0, SUM({produced}) + 0.0 \
         FROM shelly_hours h JOIN shelly_meters m ON m.id = h.meter_id WHERE h.date >= ?1 AND h.date < ?2 AND (?3 IS NULL OR m.id = ?3) GROUP BY 1",
        column = p.column,
        returned = house("h.returned", METER_MAIN),
        produced = house(PRODUCED, METER_PRODUCTION),
    ))
    .bind(&p.from)
    .bind(&p.to)
    .bind(meter)
    .fetch_all(&st.pool)
    .await?;
    let buckets: Vec<ShellyBucket> = (p.first..=p.last)
        .map(|index| {
            let (_, used, returned, produced) = found.iter().find(|r| r.0 == index).copied().unwrap_or_default();
            ShellyBucket { index, used, returned, produced }
        })
        .collect();
    let days = sqlx::query_scalar(&format!(
        "SELECT COUNT(DISTINCT h.date) FROM shelly_hours h JOIN shelly_meters m ON m.id = h.meter_id WHERE h.date >= ?1 AND h.date < ?2 AND {counted}"
    ))
    .bind(&p.from)
    .bind(&p.to)
    .bind(meter)
    .fetch_one(&st.pool)
    .await?;

    // Der laufende Zeitraum ist unvollständig: den davor nur bis zur gleichen Stelle nehmen
    let (from, to, before) = (day_start(&p.from), day_start(&p.to), day_start(&p.before));
    let end = if now < to { (before + (now - from).max(0)).min(from) } else { from };
    let (first, sum): (Option<i64>, Option<f64>) = sqlx::query_as(&format!(
        "SELECT MIN(h.start), SUM(CASE WHEN h.start >= ?1 AND h.start < ?2 THEN {used} END) + 0.0 \
         FROM shelly_hours h JOIN shelly_meters m ON m.id = h.meter_id WHERE {counted}"
    ))
    .bind(before)
    .bind(end)
    .bind(meter)
    .fetch_one(&st.pool)
    .await?;
    // Begann die Messung erst mittendrin, wäre der Vergleich falsch
    let previous = sum.filter(|_| first.is_some_and(|f| f <= before + (from - before) / 20));

    let sum = |f: fn(&ShellyBucket) -> f64| buckets.iter().map(f).sum();
    Ok(ShellyStats { used: sum(|b| b.used), returned: sum(|b| b.returned), produced: sum(|b| b.produced), main, previous, days, buckets, meters })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{cleanup_test_state, test_state};

    #[test]
    fn periods() {
        let get = |s: &str| parse_period(s).map(|p| (p.before, p.from, p.to, p.last));
        let some = |a: &str, b: &str, c: &str, n| Some((a.to_string(), b.to_string(), c.to_string(), n));
        assert_eq!(get("2026"), some("2025-01-01", "2026-01-01", "2027-01-01", 12));
        assert_eq!(get("2026-03"), some("2026-02-01", "2026-03-01", "2026-04-01", 31));
        assert_eq!(get("2028-02"), some("2028-01-01", "2028-02-01", "2028-03-01", 29));
        assert_eq!(get("2026-01-01"), some("2025-12-31", "2026-01-01", "2026-01-02", 23));
        for s in ["", "26", "2026-13", "2026-02-30", "2026-1-1", "abcd", "2026-01-01-01", "0000"] {
            assert_eq!(get(s), None, "{s}");
        }
        // Winter und Sommer, am Tag nach und vor der Umstellung
        assert_eq!(day_start("2026-01-01"), date_to_ts("2026-01-01").unwrap() - 3600);
        assert_eq!(day_start("2026-07-01"), date_to_ts("2026-07-01").unwrap() - 7200);
        assert_eq!(day_start("2026-03-29"), date_to_ts("2026-03-29").unwrap() - 3600);
        assert_eq!(day_start("2026-03-30"), date_to_ts("2026-03-30").unwrap() - 7200);
        assert_eq!(day_start("2026-10-25"), date_to_ts("2026-10-25").unwrap() - 7200);
        assert_eq!(day_start("2026-10-26"), date_to_ts("2026-10-26").unwrap() - 3600);
    }

    #[tokio::test]
    async fn statistics() {
        let (st, _rx) = test_state().await;
        for (id, name, kind) in [(1, "Kühlschrank", "consumer"), (2, "", "consumer"), (3, "Solar", "production"), (4, "Alt", "ignored")] {
            sqlx::query("INSERT INTO shelly_meters (id, device, channel, model, name, kind, last_used, last_returned, last_at) VALUES (?, 'abcdef123456', 'c' || ?, 'SNPL', ?, ?, 0, 0, 0)")
                .bind(id).bind(id).bind(name).bind(kind).execute(&st.pool).await.unwrap();
        }
        let add = |meter: i64, date: &'static str, hour: i64, used: f64, returned: f64| {
            let st = st.clone();
            async move {
                sqlx::query("INSERT INTO shelly_hours (meter_id, start, date, hour, used, returned) VALUES (?, ?, ?, ?, ?, ?)")
                    .bind(meter).bind(day_start(date) + hour * 3600).bind(date).bind(hour).bind(used).bind(returned)
                    .execute(&st.pool).await.unwrap();
            }
        };
        add(1, "2026-05-01", 0, 10.0, 0.0).await;
        add(1, "2026-05-01", 20, 90.0, 0.0).await;
        add(1, "2026-05-02", 0, 30.0, 0.0).await;
        add(1, "2026-05-02", 5, 20.0, 0.0).await;
        add(2, "2026-05-02", 5, 100.0, 0.0).await;
        add(3, "2026-05-02", 5, 0.0, 70.0).await;
        add(4, "2026-05-02", 5, 999.0, 0.0).await;
        let get = |period: &'static str, meter: Option<i64>, now: i64| {
            let st = st.clone();
            async move { stats_at(&st, &parse_period(period).unwrap(), meter, now).await.unwrap() }
        };
        let later = day_start("2027-01-01");
        let s = get("2026-05-02", None, later).await;
        assert_eq!((s.used, s.produced, s.returned, s.main, s.previous, s.days), (150.0, 70.0, 0.0, false, Some(100.0), 1));
        assert_eq!((s.buckets.len(), s.buckets[5].used, s.buckets[5].produced), (24, 120.0, 70.0));
        // Größte zuerst, ohne Ignoriertes; ohne Namen Modell und Kennung
        assert_eq!(s.meters.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["SNPL 123456 c2", "Solar", "Kühlschrank"]);
        // Läuft der Tag noch, zählt vom Vortag nur derselbe Teil
        assert_eq!(get("2026-05-02", None, day_start("2026-05-02") + 6 * 3600).await.previous, Some(10.0));
        // Einzelner Messkanal
        assert_eq!(get("2026-05-02", Some(1), later).await.used, 50.0);
        assert_eq!(get("2026-05-02", Some(3), later).await.used, 70.0);
        // Monat und Jahr; im April wurde noch nicht gemessen
        let m = get("2026-05", None, later).await;
        assert_eq!((m.used, m.previous, m.days, m.buckets.len(), m.buckets[1].used), (250.0, None, 2, 31, 150.0));
        assert_eq!(get("2026", None, later).await.buckets[4].used, 250.0);
        assert_eq!(get("2025", None, later).await.used, 0.0);

        // Der Zähler fürs Haus enthält die Verbraucher schon
        sqlx::query("INSERT INTO shelly_meters (id, device, channel, name, kind, last_used, last_returned, last_at) VALUES (5, 'h', 'emdata:0', 'Haus', 'main', 0, 0, 0)")
            .execute(&st.pool).await.unwrap();
        add(5, "2026-05-02", 5, 400.0, 15.0).await;
        let s = get("2026-05-02", None, later).await;
        assert_eq!((s.used, s.returned, s.main, s.previous), (400.0, 15.0, true, None));
        cleanup_test_state(&st);
    }
}
