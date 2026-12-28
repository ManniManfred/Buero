// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Stromverbrauch von Shelly-Geräten über die Shelly-Cloud (Büro läuft meist nicht im
//! Heimnetz und erreicht die Geräte daher nicht selbst). Büro liest nur, es schaltet nichts.
//!
//! Die Geräte zählen selbst fortlaufend mit. Büro liest alle paar Minuten die
//! Zählerstände und schreibt den Zuwachs den Stunden seit dem letzten Stand gut. Fällt
//! ein Abruf aus, fehlt deshalb nichts, nur die Verteilung auf die Stunden ist geschätzt.
//!
//! Alle Geräte auf einmal liefert nur `/device/all_status`. Shelly will die alte
//! Schnittstelle abschalten; dann liest Büro die bekannten Geräte über `/v2/devices/api/get`.
//!
//! Adresse und Schlüssel stehen in `shelly.json` im Datenverzeichnis, nicht in der Datenbank:
//! Mit dem Schlüssel lassen sich die Geräte auch schalten, er gehört nicht in Backups.

use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::state::AppState;
use crate::util::{berlin_date_hour, now, write_private};

const SECRETS_FILE: &str = "shelly.json";
const INTERVAL: Duration = Duration::from_secs(300);
/// Die Cloud erlaubt eine Anfrage je Sekunde
const PACE: Duration = Duration::from_millis(1200);
/// So viele Geräte je Anfrage an die neue Schnittstelle
const BATCH: usize = 10;

/// Bewusst ohne `Debug`
#[derive(Clone, Serialize, Deserialize)]
pub struct Secret {
    pub server: String,
    pub auth_key: String,
}

pub async fn secret(st: &AppState) -> Result<Option<Secret>> {
    match tokio::fs::read(st.config.data_dir.join(SECRETS_FILE)).await {
        // Ohne Ursache: serde könnte Teile des Inhalts nennen
        Ok(b) => Ok(Some(serde_json::from_slice(&b).map_err(|_| anyhow!("{SECRETS_FILE} ist nicht lesbar"))?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Adresse aus der Shelly-App auf `https://<host>` bringen. Andere Rechner als die der
/// Shelly-Cloud lehnt Büro ab, damit der Schlüssel nirgendwo sonst landet.
pub fn server_url(input: &str) -> Result<String> {
    let s = input.trim();
    let s = if s.contains("://") { s.to_string() } else { format!("https://{s}") };
    let host = reqwest::Url::parse(&s).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
    if !host.ends_with(".shelly.cloud") {
        bail!("Die Server-Adresse sieht so aus: https://shelly-12-eu.shelly.cloud");
    }
    Ok(format!("https://{host}"))
}

// ---------------------------------------------------------------------------
// Anfragen

/// Zeitpunkt der letzten Anfrage; die Sperre hält zugleich die Anfragen auseinander
static LAST: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);
/// Immer nur ein Abruf, sonst zählte derselbe Zuwachs doppelt
static FETCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// `None`: Diese Schnittstelle gibt es nicht (mehr)
async fn send(req: reqwest::RequestBuilder) -> Result<Option<Value>> {
    let mut last = LAST.lock().await;
    if let Some(wait) = last.and_then(|t| PACE.checked_sub(t.elapsed())) {
        tokio::time::sleep(wait).await;
    }
    let res = req.timeout(Duration::from_secs(30)).send().await;
    *last = Some(Instant::now());
    drop(last);
    // Ohne Adresse: Sie enthält den Schlüssel
    let res = res.map_err(|e| anyhow!("Shelly-Cloud nicht erreichbar: {}", e.without_url()))?;
    let status = res.status();
    if matches!(status.as_u16(), 404 | 410) {
        return Ok(None);
    }
    let body: Value = res.json().await.unwrap_or_default();
    if matches!(status.as_u16(), 401 | 403) {
        bail!("Shelly lehnt den Schlüssel ab. Server-Adresse und Schlüssel aus der Shelly-App prüfen (auch zu viele Anfragen meldet Shelly so).");
    }
    if !status.is_success() || body["isok"] == json!(false) {
        let detail = match (&body["error"], &body["errors"]) {
            (Value::String(s), _) => s.clone(),
            (_, Value::Object(m)) => m.iter().map(|(k, v)| v.as_str().unwrap_or(k).to_string()).collect::<Vec<_>>().join(", "),
            _ => format!("Status {}", status.as_u16()),
        };
        bail!("Die Shelly-Cloud meldet: {}", detail.chars().take(200).collect::<String>());
    }
    if body.is_null() {
        bail!("Unerwartete Antwort der Shelly-Cloud");
    }
    Ok(Some(body))
}

/// Neue Schnittstelle: `select` ist `status` oder `settings`
async fn get_devices(st: &AppState, s: &Secret, ids: &[String], select: &str) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for chunk in ids.chunks(BATCH) {
        let req = st
            .http
            .post(format!("{}/v2/devices/api/get", s.server))
            .query(&[("auth_key", &s.auth_key)])
            .json(&json!({ "ids": chunk, "select": [select] }));
        match send(req).await?.context("Die Shelly-Cloud kennt die Abfrage nicht")? {
            Value::Array(v) => out.extend(v),
            _ => bail!("Unerwartete Antwort der Shelly-Cloud"),
        }
    }
    Ok(out)
}

/// `true`, `1` oder keine Angabe
fn truthy(v: &Value) -> bool {
    v.as_bool().or_else(|| v.as_i64().map(|n| n != 0)).unwrap_or(true)
}

async fn read(st: &AppState, s: &Secret) -> Result<Vec<Reading>> {
    let req = st.http.post(format!("{}/device/all_status", s.server)).form(&[("show_info", "true"), ("no_shared", "true"), ("auth_key", &s.auth_key)]);
    if let Some(v) = send(req).await? {
        return match &v["data"]["devices_status"] {
            Value::Object(devices) => Ok(devices
                .iter()
                .flat_map(|(id, d)| {
                    let info = &d["_dev_info"];
                    readings(id, info["code"].as_str().unwrap_or_default(), truthy(&info["online"]), d)
                })
                .collect()),
            // Konto ohne Geräte (PHP macht aus einer leeren Zuordnung eine Liste)
            Value::Array(a) if a.is_empty() => Ok(Vec::new()),
            _ => bail!("Unerwartete Antwort der Shelly-Cloud"),
        };
    }
    let ids: Vec<String> = sqlx::query_scalar("SELECT DISTINCT device FROM shelly_meters ORDER BY device").fetch_all(&st.pool).await?;
    if ids.is_empty() {
        bail!("Die Shelly-Cloud liefert keine Geräteliste mehr");
    }
    let devices = get_devices(st, s, &ids, "status").await?;
    Ok(devices
        .iter()
        .filter_map(|d| Some(readings(d["id"].as_str()?, d["code"].as_str().unwrap_or_default(), truthy(&d["online"]), &d["status"])))
        .flatten()
        .collect())
}

// ---------------------------------------------------------------------------
// Zählerstände

/// Stand eines Messkanals, Energie in Wh
#[derive(Debug, Clone, PartialEq)]
struct Reading {
    device: String,
    channel: String,
    model: String,
    online: bool,
    used: f64,
    returned: f64,
    power: Option<f64>,
}

/// Messkanäle eines Geräts, gleich welcher Generation: Entscheidend ist, welche Zähler es meldet
fn readings(device: &str, model: &str, online: bool, status: &Value) -> Vec<Reading> {
    let mut out = Vec::new();
    let mut add = |channel: String, used: Option<f64>, returned: Option<f64>, power: Option<f64>| {
        let Some(used) = used.filter(|v| *v >= 0.0) else { return };
        let returned = returned.unwrap_or(0.0).max(0.0);
        out.push(Reading { device: device.into(), channel, model: model.into(), online, used, returned, power });
    };
    let Some(map) = status.as_object() else { return out };
    for (key, v) in map {
        match (key.split_once(':'), v) {
            // Energiezähler ab Gen2: Die Leistung steht im Nachbarn `em:0` bzw. `em1:0`
            (Some(("emdata", n)), _) => {
                add(key.clone(), v["total_act"].as_f64(), v["total_act_ret"].as_f64(), status[format!("em:{n}")]["total_act_power"].as_f64())
            }
            (Some(("em1data", n)), _) => {
                add(key.clone(), v["total_act_energy"].as_f64(), v["total_act_ret_energy"].as_f64(), status[format!("em1:{n}")]["act_power"].as_f64())
            }
            // Schalter, Rollladen, Dimmer, PM ab Gen2
            (Some(_), _) => add(key.clone(), v["aenergy"]["total"].as_f64(), v["ret_aenergy"]["total"].as_f64(), v["apower"].as_f64()),
            // Gen1: Energiezähler in Wh, eingebaute Messung in Wattminuten
            (None, Value::Array(list)) if key == "emeters" || key == "meters" => {
                for (i, m) in list.iter().enumerate() {
                    let unit = if key == "meters" { 60.0 } else { 1.0 };
                    add(format!("{key}:{i}"), m["total"].as_f64().map(|t| t / unit), m["total_returned"].as_f64(), m["power"].as_f64());
                }
            }
            _ => {}
        }
    }
    out
}

/// Zuwachs seit dem letzten Stand. `None`: Stand ist älter als der bekannte (die Cloud
/// lieferte Überholtes), er zählt nicht. Weit darunter begann der Zähler neu.
fn delta(last: f64, new: f64) -> Option<f64> {
    if new >= last {
        Some(new - last)
    } else if new < last / 2.0 {
        Some(new)
    } else {
        None
    }
}

/// Zeitraum in Stunden teilen: (Beginn der Stunde, Anteil)
fn hours(from: i64, to: i64) -> Vec<(i64, f64)> {
    let hour = |t: i64| t - t.rem_euclid(3600);
    if to <= from {
        return vec![(hour(to), 1.0)];
    }
    let mut out = Vec::new();
    let mut t = from;
    while t < to {
        let end = (hour(t) + 3600).min(to);
        out.push((hour(t), (end - t) as f64 / (to - from) as f64));
        t = end;
    }
    out
}

async fn store(st: &AppState, list: &[Reading], at: i64) -> Result<()> {
    let mut tx = st.pool.begin().await?;
    sqlx::query("UPDATE shelly_meters SET online = 0, power = NULL").execute(&mut *tx).await?;
    for r in list {
        let known: Option<(i64, f64, f64, i64)> =
            sqlx::query_as("SELECT id, last_used, last_returned, last_at FROM shelly_meters WHERE device = ? AND channel = ?")
                .bind(&r.device)
                .bind(&r.channel)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((id, last_used, last_returned, last_at)) = known else {
            // Ab hier wird gezählt; was das Gerät vorher maß, lässt sich keinem Tag zuordnen
            sqlx::query("INSERT INTO shelly_meters (device, channel, model, online, power, last_used, last_returned, last_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
                .bind(&r.device)
                .bind(&r.channel)
                .bind(&r.model)
                .bind(r.online)
                .bind(r.power.filter(|_| r.online))
                .bind(r.used)
                .bind(r.returned)
                .bind(at)
                .execute(&mut *tx)
                .await?;
            continue;
        };
        // Ohne Verbindung kennt die Cloud nur den alten Stand
        if !r.online {
            continue;
        }
        sqlx::query("UPDATE shelly_meters SET online = 1, power = ?, model = ? WHERE id = ?").bind(r.power).bind(&r.model).bind(id).execute(&mut *tx).await?;
        let (Some(used), Some(returned)) = (delta(last_used, r.used), delta(last_returned, r.returned)) else { continue };
        for (start, part) in hours(last_at, at) {
            let (date, hour) = berlin_date_hour(start);
            sqlx::query(
                "INSERT INTO shelly_hours (meter_id, start, date, hour, used, returned) VALUES (?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (meter_id, start) DO UPDATE SET used = used + excluded.used, returned = returned + excluded.returned",
            )
            .bind(id)
            .bind(start)
            .bind(date)
            .bind(hour)
            .bind(used * part)
            .bind(returned * part)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("UPDATE shelly_meters SET last_used = ?, last_returned = ?, last_at = ? WHERE id = ?")
            .bind(r.used)
            .bind(r.returned)
            .bind(at)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Name eines Messkanals in den Einstellungen des Geräts: der des Kanals, sonst der des Geräts
fn cloud_name(settings: &Value, channel: &str) -> Option<String> {
    let text = |v: &Value| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let (kind, n) = channel.split_once(':')?;
    let own = match kind {
        "meters" => text(&settings["relays"][n.parse::<usize>().ok()?]["name"]),
        "emeters" => text(&settings["emeters"][n.parse::<usize>().ok()?]["name"]),
        "emdata" => text(&settings[format!("em:{n}")]["name"]),
        "em1data" => text(&settings[format!("em1:{n}")]["name"]),
        _ => text(&settings[channel]["name"]),
    };
    let device = text(&settings["sys"]["device"]["name"]).or_else(|| text(&settings["name"]));
    match (device, own) {
        (Some(d), Some(o)) if d != o => Some(format!("{d}: {o}")),
        (d, o) => o.or(d),
    }
}

async fn update_names(st: &AppState, s: &Secret, only_new: bool) -> Result<()> {
    let filter = if only_new { "WHERE cloud_name = ''" } else { "" };
    let rows: Vec<(i64, String, String)> = sqlx::query_as(&format!("SELECT id, device, channel FROM shelly_meters {filter} ORDER BY device")).fetch_all(&st.pool).await?;
    let mut ids: Vec<String> = rows.iter().map(|r| r.1.clone()).collect();
    ids.dedup();
    for d in get_devices(st, s, &ids, "settings").await? {
        for (id, _, channel) in rows.iter().filter(|r| d["id"].as_str() == Some(&r.1)) {
            if let Some(name) = cloud_name(&d["settings"], channel) {
                sqlx::query("UPDATE shelly_meters SET cloud_name = ? WHERE id = ?").bind(name).bind(id).execute(&st.pool).await?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Abruf

async fn count(st: &AppState) -> Result<i64> {
    Ok(sqlx::query_scalar("SELECT COUNT(*) FROM shelly_meters").fetch_one(&st.pool).await?)
}

/// Zählerstände lesen und ablegen; `names`: auch alle Namen auffrischen
async fn run(st: &AppState, s: &Secret, names: bool) -> Result<()> {
    let list = read(st, s).await?;
    let before = count(st).await?;
    store(st, &list, now()).await?;
    if names || count(st).await? > before {
        // Die Namen sind Beiwerk: Ohne sie zeigt Büro Modell und Kennung
        if let Err(e) = update_names(st, s, !names).await {
            tracing::warn!("Shelly, Namen der Geräte: {e:#}");
        }
    }
    sqlx::query("UPDATE shelly_settings SET last_success = ?, last_error = NULL WHERE id = 1").bind(now()).execute(&st.pool).await?;
    Ok(())
}

/// Abrufen, falls verbunden; Fehler stehen danach auch in den Einstellungen
pub async fn fetch(st: &AppState, names: bool) -> Result<()> {
    let _guard = FETCH.lock().await;
    let Some(s) = secret(st).await? else { return Ok(()) };
    let res = run(st, &s, names).await;
    if let Err(e) = &res {
        sqlx::query("UPDATE shelly_settings SET last_error = ? WHERE id = 1").bind(format!("{e:#}")).execute(&st.pool).await?;
    }
    res
}

/// Zugang prüfen und erst dann speichern
pub async fn connect(st: &AppState, s: Secret) -> Result<()> {
    let _guard = FETCH.lock().await;
    run(st, &s, true).await?;
    write_private(&st.config.data_dir.join(SECRETS_FILE), &serde_json::to_vec_pretty(&s)?).await?;
    Ok(())
}

/// Zugang vergessen, Messwerte bleiben
pub async fn disconnect(st: &AppState) -> Result<()> {
    let _guard = FETCH.lock().await;
    match tokio::fs::remove_file(st.config.data_dir.join(SECRETS_FILE)).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    sqlx::query("UPDATE shelly_settings SET last_error = NULL WHERE id = 1").execute(&st.pool).await?;
    sqlx::query("UPDATE shelly_meters SET online = 0, power = NULL").execute(&st.pool).await?;
    Ok(())
}

pub fn spawn(st: AppState) {
    tokio::spawn(async move {
        loop {
            if let Err(e) = fetch(&st, false).await {
                tracing::warn!("Shelly: {e:#}");
            }
            tokio::select! {
                _ = st.restart.cancelled() => break,
                _ = tokio::time::sleep(INTERVAL) => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{cleanup_test_state, test_state};

    fn reading(used: f64, online: bool) -> Reading {
        Reading { device: "a".into(), channel: "switch:0".into(), model: "X".into(), online, used, returned: 0.0, power: Some(5.0) }
    }

    #[test]
    fn server_urls() {
        for s in ["shelly-12-eu.shelly.cloud", " https://shelly-12-eu.shelly.cloud/ ", "https://shelly-12-eu.shelly.cloud:6022/jrpc"] {
            assert_eq!(server_url(s).unwrap(), "https://shelly-12-eu.shelly.cloud");
        }
        for s in ["", "example.com", "https://shelly.cloud.example.com", "https://evilshelly.cloud", "https://x.shelly.cloud@example.com"] {
            assert!(server_url(s).is_err(), "{s}");
        }
    }

    #[test]
    fn all_generations() {
        let get = |v: Value| readings("a", "X", true, &v).into_iter().map(|r| (r.channel, r.used, r.returned, r.power)).collect::<Vec<_>>();
        // Gen1 zählt in Wattminuten; ohne Zähler (Shelly 1) kein Messkanal
        assert_eq!(get(json!({ "meters": [{ "power": 10.5, "total": 6000 }, { "power": 0 }] })), [("meters:0".into(), 100.0, 0.0, Some(10.5))]);
        assert_eq!(get(json!({ "emeters": [{ "power": -5.0, "total": 70.5, "total_returned": 3.0 }] })), [("emeters:0".into(), 70.5, 3.0, Some(-5.0))]);
        assert_eq!(
            get(json!({ "switch:0": { "apower": 8.9, "aenergy": { "total": 6.5 } }, "switch:1": { "output": true }, "sys": {}, "ts": 1 })),
            [("switch:0".into(), 6.5, 0.0, Some(8.9))]
        );
        assert_eq!(
            get(json!({ "em:0": { "total_act_power": 300.0 }, "emdata:0": { "total_act": 1000.0, "total_act_ret": 20.0 } })),
            [("emdata:0".into(), 1000.0, 20.0, Some(300.0))]
        );
        assert_eq!(
            get(json!({ "em1:1": { "act_power": 3.0 }, "em1data:1": { "total_act_energy": 10.0, "total_act_ret_energy": 2.0 } })),
            [("em1data:1".into(), 10.0, 2.0, Some(3.0))]
        );
    }

    #[test]
    fn names() {
        let gen2 = json!({ "sys": { "device": { "name": "Keller" } }, "switch:0": { "name": "Pumpe" }, "switch:1": { "name": null } });
        assert_eq!(cloud_name(&gen2, "switch:0").as_deref(), Some("Keller: Pumpe"));
        assert_eq!(cloud_name(&gen2, "switch:1").as_deref(), Some("Keller"));
        assert_eq!(cloud_name(&json!({ "name": "TV", "relays": [{ "name": "" }] }), "meters:0").as_deref(), Some("TV"));
        assert_eq!(cloud_name(&json!({}), "emdata:0"), None);
    }

    #[test]
    fn growth() {
        assert_eq!(delta(10.0, 12.0), Some(2.0));
        assert_eq!(delta(1000.0, 5.0), Some(5.0));
        assert_eq!(delta(1000.0, 999.0), None);
        assert_eq!(hours(3600, 3600), [(3600, 1.0)]);
        assert_eq!(hours(3600, 3900), [(3600, 1.0)]);
        assert_eq!(hours(5400, 9000), [(3600, 0.5), (7200, 0.5)]);
    }

    #[tokio::test]
    async fn counts_only_growth() {
        let (st, _rx) = test_state().await;
        // 2026-07-01 22:30 UTC = 00:30 am 2. Juli
        let t = 1_782_945_000;
        store(&st, &[reading(5000.0, true)], t).await.unwrap();
        store(&st, &[reading(5100.0, true)], t + 3600).await.unwrap();
        // Ohne Verbindung zählt nichts, danach ist der Zuwachs auf die Lücke verteilt
        store(&st, &[reading(5100.0, false)], t + 7200).await.unwrap();
        store(&st, &[reading(5300.0, true)], t + 3 * 3600).await.unwrap();
        // Überholter Stand, danach Neustart des Zählers
        store(&st, &[reading(5299.0, true)], t + 3 * 3600 + 60).await.unwrap();
        store(&st, &[reading(7.0, true)], t + 3 * 3600 + 120).await.unwrap();
        let rows: Vec<(String, i64, f64)> = sqlx::query_as("SELECT date, hour, used FROM shelly_hours ORDER BY start").fetch_all(&st.pool).await.unwrap();
        let day = || "2026-07-02".to_string();
        assert_eq!(rows, [(day(), 0, 50.0), (day(), 1, 100.0), (day(), 2, 100.0), (day(), 3, 57.0)]);
        cleanup_test_state(&st);
    }

    /// Nachgebaute Cloud: alte Schnittstelle, Namen, abgelehnter Schlüssel, Ersatz über die neue
    #[tokio::test]
    async fn talks_to_the_cloud() {
        use axum::extract::Query;
        use axum::response::IntoResponse;
        use axum::routing::post;
        use std::collections::HashMap;
        use std::sync::atomic::{AtomicBool, Ordering};
        static GONE: AtomicBool = AtomicBool::new(false);
        let status = || json!({ "switch:0": { "apower": 20.0, "aenergy": { "total": 100.0 } } });
        let app = axum::Router::new()
            .route(
                "/device/all_status",
                post(move |axum::Form(f): axum::Form<HashMap<String, String>>| async move {
                    if GONE.load(Ordering::SeqCst) {
                        return reqwest::StatusCode::NOT_FOUND.into_response();
                    }
                    if f["auth_key"] != "gut+/=" {
                        return (reqwest::StatusCode::UNAUTHORIZED, axum::Json(json!({ "isok": false }))).into_response();
                    }
                    let mut d = status();
                    d["_dev_info"] = json!({ "id": "abc", "code": "SNPL", "gen": "G2", "online": true });
                    axum::Json(json!({ "isok": true, "data": { "online": true, "devices_status": { "abc": d } } })).into_response()
                }),
            )
            .route(
                "/v2/devices/api/get",
                post(move |Query(q): Query<HashMap<String, String>>, axum::Json(b): axum::Json<Value>| async move {
                    assert_eq!(q["auth_key"], "gut+/=");
                    assert_eq!(b["ids"], json!(["abc"]));
                    axum::Json(if b["select"] == json!(["settings"]) {
                        json!([{ "id": "abc", "settings": { "sys": { "device": { "name": "Kühlschrank" } } } }])
                    } else {
                        json!([{ "id": "abc", "code": "SNPL", "gen": "G2", "online": 1, "status": status() }])
                    })
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });

        let (st, _rx) = test_state().await;
        let bad = connect(&st, Secret { server: server.clone(), auth_key: "geheim".into() }).await.unwrap_err().to_string();
        assert!(bad.contains("lehnt den Schlüssel ab") && !bad.contains("geheim"));
        assert!(secret(&st).await.unwrap().is_none());

        connect(&st, Secret { server, auth_key: "gut+/=".into() }).await.unwrap();
        let row = || async { sqlx::query_as::<_, (String, bool, Option<f64>)>("SELECT cloud_name, online, power FROM shelly_meters").fetch_one(&st.pool).await.unwrap() };
        assert_eq!(row().await, ("Kühlschrank".into(), true, Some(20.0)));

        GONE.store(true, Ordering::SeqCst);
        fetch(&st, false).await.unwrap();
        assert_eq!(row().await.2, Some(20.0));

        disconnect(&st).await.unwrap();
        assert_eq!(row().await, ("Kühlschrank".into(), false, None));
        cleanup_test_state(&st);
    }
}
