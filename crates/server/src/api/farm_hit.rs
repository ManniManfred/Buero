// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! HI-Tier: Bestandsregister (Rinder) direkt über die REST-Schnittstelle
//! abrufen und wie eine Importdatei übernehmen – erst Vorschau, dann
//! Übernahme (siehe [`super::farm_io`]).
//!
//! Abgerufen wird `GET …/api/spezial/Bestandsregister?format=csv` (HIT REST v2,
//! Funktion `#BESTREG`) mit Betriebsnummer, Mitbenutzerkennung und PIN.
//! Produktion: `https://www.hi-tier.de/HitCom3/`, Test: `…/HitTest3/`; ist
//! `www` nicht erreichbar, werden die gleichwertigen Server `www1` … `www4`
//! versucht. Das Register hat eine Zeile je Aufenthalt eines Tieres im Betrieb
//! (Zugang … Abgang); hier wird daraus eine Zeile je Tier: abgegangen, wenn
//! der letzte Aufenthalt einen Abgang hat.

use std::collections::HashMap;

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;

use shared::{FarmImport, FarmObject, HitFetch, HitSettings, HitSettingsInput, FARM_ANIMAL};

use super::farm::list;
use super::farm_io::{apply, key_number, parse_csv, parse_date, plan, Table};
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::util::{berlin_date_hour, now};

/// Abgefragte Spalten des Bestandsregisters
const COLUMNS: &str = "LOM;LOM_X;GEB_DATR;RASSE_X;GESCHL_X;DAT_EIN;TIER_EINX;DAT_AUS;TIER_AUSX";
/// Server in der Reihenfolge, in der sie versucht werden
const HOSTS: [&str; 5] = ["www", "www1", "www2", "www3", "www4"];
/// Größte akzeptierte Antwort
const MAX_RESPONSE: usize = 20 * 1024 * 1024;

#[derive(sqlx::FromRow)]
struct Row {
    bnr: String,
    mbn: String,
    pin: String,
    test: bool,
    last_sync: Option<String>,
    auto: bool,
    auto_hour: i64,
    auto_last_run: Option<i64>,
    auto_error: String,
    auto_result: String,
    auto_retry: bool,
}

async fn load(st: &AppState) -> AppResult<Row> {
    Ok(sqlx::query_as(
        "SELECT bnr, mbn, pin, test, last_sync, auto, auto_hour, auto_last_run, auto_error, auto_result, auto_retry \
         FROM farm_hit WHERE id = 1",
    )
    .fetch_one(&st.pool)
    .await?)
}

fn settings(r: &Row) -> HitSettings {
    HitSettings {
        bnr: r.bnr.clone(),
        mbn: r.mbn.clone(),
        has_pin: !r.pin.is_empty(),
        test: r.test,
        last_sync: r.last_sync.clone(),
        auto: r.auto,
        auto_hour: r.auto_hour,
        auto_last_run: r.auto_last_run,
        auto_error: r.auto_error.clone(),
        auto_result: r.auto_result.clone(),
    }
}

/// Betriebsnummer vereinheitlichen: 12 Ziffern (z. B. „09 123 456 7890“) bekommen „276“ davor
fn normalize_bnr(s: &str) -> Result<String, String> {
    let digits: String = s.chars().filter(char::is_ascii_digit).collect();
    match digits.len() {
        0 => Ok(String::new()),
        12 => Ok(format!("276{digits}")),
        15 => Ok(digits),
        _ => Err("Betriebsnummer bitte mit 12 Ziffern angeben, z. B. 09 123 456 7890".into()),
    }
}

pub async fn get_settings(State(st): State<AppState>) -> AppResult<Json<HitSettings>> {
    Ok(Json(settings(&load(&st).await?)))
}

pub async fn put_settings(State(st): State<AppState>, Json(i): Json<HitSettingsInput>) -> AppResult<Json<HitSettings>> {
    let bnr = normalize_bnr(&i.bnr).map_err(AppError::bad_request)?;
    let mbn = i.mbn.trim();
    let mbn = if mbn.is_empty() { "0" } else { mbn };
    if !mbn.chars().all(|c| c.is_ascii_digit()) {
        return Err(AppError::bad_request("Mitbenutzerkennung besteht nur aus Ziffern (i. d. R. 0)"));
    }
    if !(0..24).contains(&i.auto_hour) {
        return Err(AppError::bad_request("Stunde bitte zwischen 0 und 23"));
    }
    let pin_stored = match &i.pin {
        Some(p) => !p.trim().is_empty(),
        None => !load(&st).await?.pin.is_empty(),
    };
    if i.auto && (!pin_stored || bnr.is_empty()) {
        return Err(AppError::bad_request("Für den täglichen Abruf müssen Betriebsnummer und PIN gespeichert sein"));
    }
    let mut tx = st.pool.begin().await?;
    sqlx::query("UPDATE farm_hit SET bnr = ?, mbn = ?, test = ?, auto = ?, auto_hour = ? WHERE id = 1")
        .bind(&bnr)
        .bind(mbn)
        .bind(i.test)
        .bind(i.auto)
        .bind(i.auto_hour)
        .execute(&mut *tx)
        .await?;
    if let Some(pin) = &i.pin {
        // Neue Zugangsdaten: ein gescheiterter Versuch von früher zählt nicht mehr
        sqlx::query("UPDATE farm_hit SET pin = ?, auto_error = '', auto_retry = 0 WHERE id = 1")
            .bind(pin.trim())
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(settings(&load(&st).await?)))
}

/// `JJJJ-MM-TT` → `TT.MM.JJJJ` (so erwartet es HI-Tier)
fn hit_date(iso: &str) -> String {
    format!("{}.{}.{}", &iso[8..10], &iso[5..7], &iso[..4])
}

/// Fehlermeldung aus einer HI-Tier-Antwort (`{"Message": "…"}`), sonst der Text selbst
fn hit_message(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("Message").and_then(|m| m.as_str()).map(str::to_string))
        .unwrap_or_else(|| body.chars().take(300).collect())
}

/// Bestandsregister als CSV-Text holen. Die PIN steht in der Anfrage – daher
/// enthalten Fehlermeldungen nie die URL.
async fn fetch_register(st: &AppState, r: &Row, pin: &str, since: Option<&str>) -> AppResult<String> {
    let system = if r.test { "HitTest3" } else { "HitCom3" };
    let mut query: Vec<(&str, String)> = vec![
        ("format", "csv".into()),
        ("ausgabe", COLUMNS.into()),
        ("betriebe", r.bnr.clone()),
        ("bnr", r.bnr.clone()),
        ("mbn", r.mbn.clone()),
        ("pin", pin.to_string()),
    ];
    if let Some(d) = since {
        query.push(("Von", hit_date(d)));
    }
    let mut last_err = String::new();
    for host in HOSTS {
        let url = format!("https://{host}.hi-tier.de/{system}/api/spezial/Bestandsregister");
        let resp = st.http.get(&url).query(&query).timeout(std::time::Duration::from_secs(180)).send().await;
        let resp = match resp {
            Ok(r) => r,
            Err(e) => {
                last_err = e.without_url().to_string();
                tracing::warn!("HI-Tier {host} nicht erreichbar: {last_err}");
                continue;
            }
        };
        let status = resp.status();
        let body = resp.bytes().await.map_err(|e| AppError::new(StatusCode::BAD_GATEWAY, e.without_url().to_string()))?;
        if body.len() > MAX_RESPONSE {
            return Err(AppError::new(StatusCode::BAD_GATEWAY, "HI-Tier: Antwort zu groß"));
        }
        let text = String::from_utf8_lossy(&body).into_owned();
        if status.is_success() {
            return Ok(text);
        }
        if status.is_client_error() {
            // Anmeldung falsch, Parameter ungültig …: andere Server antworten gleich
            return Err(AppError::bad_request(format!("HI-Tier: {}", hit_message(&text))));
        }
        last_err = format!("HTTP {status}: {}", hit_message(&text));
        tracing::warn!("HI-Tier {host}: {last_err}");
    }
    Err(AppError::new(StatusCode::BAD_GATEWAY, format!("HI-Tier nicht erreichbar ({last_err})")))
}

/// Ein Tier aus allen seinen Aufenthalten
#[derive(Debug, Default, PartialEq)]
struct Animal {
    lom: String,
    birth: String,
    breed: String,
    sex: String,
    /// Beginn des letzten Aufenthalts (`JJJJ-MM-TT`) und ob er mit einem Abgang endet
    last_in: String,
    gone: bool,
}

/// Register-CSV → eine Zeile je Tier (in der Reihenfolge des Registers)
fn animals(csv: &str) -> Result<Vec<Animal>, String> {
    let rows = parse_csv(csv.trim_start_matches('\u{feff}'), ';');
    let Some((head, body)) = rows.split_first() else { return Ok(Vec::new()) };
    let col = |name: &str| head.iter().position(|h| h.trim().eq_ignore_ascii_case(name));
    let (lom_x, lom_n) = (col("LOM_X"), col("LOM"));
    if lom_x.is_none() && lom_n.is_none() {
        return Err("HI-Tier: Antwort ohne Ohrmarken-Spalte".into());
    }
    let (birth, breed, sex, din, dout) = (col("GEB_DATR"), col("RASSE_X"), col("GESCHL_X"), col("DAT_EIN"), col("DAT_AUS"));
    // „%--“ steht für „kein Wert“
    let cell = |row: &Vec<String>, i: Option<usize>| {
        i.and_then(|i| row.get(i)).map(|v| v.trim()).filter(|v| !v.is_empty() && *v != "%--").unwrap_or("").to_string()
    };
    let mut out: Vec<Animal> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for row in body {
        // lesbare Form (DE …), sonst die numerische
        let lom = Some(cell(row, lom_x)).filter(|l| !l.is_empty()).unwrap_or_else(|| cell(row, lom_n));
        if lom.is_empty() {
            continue;
        }
        let key = key_number(&lom);
        let i = *index.entry(key).or_insert_with(|| {
            out.push(Animal { lom: lom.clone(), ..Default::default() });
            out.len() - 1
        });
        let a = &mut out[i];
        for (dst, v) in [(&mut a.birth, cell(row, birth)), (&mut a.breed, cell(row, breed)), (&mut a.sex, cell(row, sex))] {
            if dst.is_empty() {
                *dst = v;
            }
        }
        let came = parse_date(&cell(row, din)).unwrap_or_default();
        if a.last_in.is_empty() || came >= a.last_in {
            a.last_in = came;
            a.gone = !cell(row, dout).is_empty();
        }
    }
    Ok(out)
}

/// Tiere als Importtabelle. Tierart und Rasse nur für neue Tiere bzw. solche
/// ohne Angabe, damit eigene Bezeichnungen („Rind, Fleckvieh“) bleiben.
fn to_table(list: &[Animal], existing: &[FarmObject]) -> Table {
    let known: HashMap<String, &FarmObject> =
        existing.iter().filter(|o| o.kind == FARM_ANIMAL && !o.number.is_empty()).map(|o| (key_number(&o.number), o)).collect();
    let mut rows = vec![["Ohrmarke", "Tierart", "Rasse", "Geschlecht", "Geburtsdatum", "Abgegangen"].map(String::from).to_vec()];
    for a in list {
        let keep_species = known.get(&key_number(&a.lom)).is_some_and(|o| !o.species.is_empty());
        let (species, breed) = if keep_species { (String::new(), String::new()) } else { ("Rind".to_string(), a.breed.clone()) };
        rows.push(vec![
            a.lom.clone(),
            species,
            breed,
            a.sex.clone(),
            a.birth.clone(),
            if a.gone { "ja" } else { "nein" }.into(),
        ]);
    }
    Table { format: "HI-Tier, Bestandsregister".into(), rows }
}

/// Bestandsregister abrufen: Vorschau (`apply = false`) oder Übernahme
pub async fn fetch(State(st): State<AppState>, Json(f): Json<HitFetch>) -> AppResult<Json<FarmImport>> {
    let r = load(&st).await?;
    if r.bnr.is_empty() {
        return Err(AppError::bad_request("Erst die Betriebsnummer für HI-Tier eintragen"));
    }
    let pin = if f.pin.trim().is_empty() { r.pin.clone() } else { f.pin.trim().to_string() };
    if pin.is_empty() {
        return Err(AppError::bad_request("PIN für HI-Tier fehlt"));
    }
    let since = f.since.trim();
    let since = if since.is_empty() {
        None
    } else {
        Some(parse_date(since).ok_or_else(|| AppError::bad_request("Ungültiges Datum"))?)
    };
    Ok(Json(sync(&st, &r, &pin, since.as_deref(), f.apply).await?))
}

/// Register holen, mit dem Bestand abgleichen und ggf. übernehmen
async fn sync(st: &AppState, r: &Row, pin: &str, since: Option<&str>, apply_it: bool) -> AppResult<FarmImport> {
    let csv = fetch_register(st, r, pin, since).await?;
    let list = animals(&csv).map_err(|e| AppError::new(StatusCode::BAD_GATEWAY, e))?;
    let mut result = if list.is_empty() {
        FarmImport { kind: FARM_ANIMAL.into(), format: "HI-Tier, Bestandsregister".into(), ..Default::default() }
    } else {
        let existing = list_all(st).await?;
        let (mut result, plans) = plan(&to_table(&list, &existing), Some(FARM_ANIMAL), &existing)?;
        if apply_it {
            apply(st, &mut result, plans).await?;
        }
        result
    };
    if apply_it {
        result.applied = true;
        sqlx::query("UPDATE farm_hit SET last_sync = ? WHERE id = 1").bind(berlin_date_hour(now()).0).execute(&st.pool).await?;
    }
    Ok(result)
}

// ---------------------------------------------------------------------------
// Täglicher Abruf
// ---------------------------------------------------------------------------

/// Ist der automatische Abruf jetzt fällig? Einmal am Tag ab `auto_hour`
/// (deutsche Zeit); nach einem vorübergehenden Fehler stündlich erneut. Nach
/// abgelehnter Anmeldung erst am nächsten Tag wieder – sonst sperrt HI-Tier
/// womöglich die PIN.
fn due(r: &Row, now: i64) -> bool {
    if !r.auto || r.bnr.is_empty() || r.pin.is_empty() {
        return false;
    }
    let (today, hour) = berlin_date_hour(now);
    if hour < r.auto_hour {
        return false;
    }
    match r.auto_last_run {
        None => true,
        Some(last) if berlin_date_hour(last).0 != today => true,
        Some(last) => r.auto_retry && now - last >= 3_600,
    }
}

/// „2 neu, 1 geändert“
fn summary(r: &FarmImport) -> String {
    let mut parts = Vec::new();
    if r.created > 0 {
        parts.push(format!("{} neu", r.created));
    }
    if r.updated > 0 {
        parts.push(format!("{} geändert", r.updated));
    }
    if r.failed > 0 {
        parts.push(format!("{} mit Fehler übersprungen", r.failed));
    }
    if parts.is_empty() { "keine Änderungen".into() } else { parts.join(", ") }
}

/// Ein automatischer Abruf: Abgänge seit dem letzten übernommenen Abruf
/// einbeziehen und ohne Vorschau übernehmen; Ergebnis bzw. Fehler merken.
async fn run_auto(st: &AppState, r: &Row) {
    let started = now();
    let result = sync(st, r, &r.pin, r.last_sync.as_deref(), true).await;
    let (error, text, retry) = match &result {
        Ok(res) => (String::new(), summary(res), false),
        // 4xx: Anmeldung oder Anfrage abgelehnt – nicht wiederholen
        Err(e) => (e.message.clone(), String::new(), !e.status.is_client_error()),
    };
    match &result {
        Ok(_) => tracing::info!("HI-Tier: täglicher Abruf übernommen ({text})"),
        Err(e) => tracing::warn!("HI-Tier: täglicher Abruf fehlgeschlagen: {}", e.message),
    }
    let saved = if result.is_ok() {
        sqlx::query("UPDATE farm_hit SET auto_last_run = ?, auto_error = '', auto_result = ?, auto_retry = 0 WHERE id = 1")
            .bind(started)
            .bind(&text)
            .execute(&st.pool)
            .await
    } else {
        // Ergebnis des letzten erfolgreichen Abrufs bleibt stehen
        sqlx::query("UPDATE farm_hit SET auto_last_run = ?, auto_error = ?, auto_retry = ? WHERE id = 1")
            .bind(started)
            .bind(&error)
            .bind(retry)
            .execute(&st.pool)
            .await
    };
    if let Err(e) = saved {
        tracing::warn!("HI-Tier: Ergebnis nicht gespeichert: {e}");
    }
}

/// Hintergrundaufgabe: jede Minute prüfen, ob der tägliche Abruf fällig ist
pub fn spawn(st: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(45)).await;
        loop {
            if super::farm::enabled(&st).await {
                match load(&st).await {
                    Ok(r) if due(&r, now()) => run_auto(&st, &r).await,
                    Ok(_) => {}
                    Err(e) => tracing::warn!("HI-Tier: Einstellungen nicht lesbar: {}", e.message),
                }
            }
            tokio::select! {
                _ = st.restart.cancelled() => break,
                _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {}
            }
        }
    });
}

async fn list_all(st: &AppState) -> AppResult<Vec<FarmObject>> {
    Ok(list(State(st.clone()), crate::rights::Rights::full()).await?.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bnr() {
        assert_eq!(normalize_bnr("09 131 140 0001").as_deref(), Ok("276091311400001"));
        assert_eq!(normalize_bnr("276091311400001").as_deref(), Ok("276091311400001"));
        assert_eq!(normalize_bnr("").as_deref(), Ok(""));
        assert!(normalize_bnr("0913").is_err());
        assert_eq!(hit_date("2024-03-01"), "01.03.2024");
        assert_eq!(hit_message(r#"{"Message":"Ungültige Benutzerdaten oder PIN, Anmeldung nicht erfolgreich."}"#), "Ungültige Benutzerdaten oder PIN, Anmeldung nicht erfolgreich.");
    }

    /// Aufbau wie eine echte Antwort des Testsystems (`%--` = kein Wert, eine Zeile je Aufenthalt)
    const REGISTER: &str = "LOM;LOM_X;GEB_DATR;RASSE_X;GESCHL_X;DAT_EIN;TIER_EINX;DAT_AUS;TIER_AUSX\r\n\
        DE 09 131 14004;DE 09 131 14004;12.03.2021;FL;W;26.09.2021;UN;01.01.2026;AB\r\n\
        DE 09 131 14010;DE 09 131 14010;%--;%--;%--;30.07.2014;ZU;01.07.2018;AB\r\n\
        DE 09 131 14010;DE 09 131 14010;%--;SBT;M;30.07.2016;ZU;%--;%--\r\n\
        276000913114011;%--;01.02.2025;FL;W;01.02.2025;GE;%--;%--\r\n";

    fn row(auto_hour: i64, last: Option<i64>, retry: bool) -> Row {
        Row {
            bnr: "276091311400001".into(),
            mbn: "0".into(),
            pin: "1".into(),
            test: false,
            last_sync: None,
            auto: true,
            auto_hour,
            auto_last_run: last,
            auto_error: String::new(),
            auto_result: String::new(),
            auto_retry: retry,
        }
    }

    #[test]
    fn berlin_time() {
        use crate::util::{berlin_date_hour, date_to_ts};
        let ts = |d: &str, h: i64| date_to_ts(d).unwrap() + h * 3_600;
        // Winter: UTC+1, Sommer: UTC+2; Umstellung 30.3.2025 und 26.10.2025 um 01:00 UTC
        assert_eq!(berlin_date_hour(ts("2025-01-15", 4)), ("2025-01-15".into(), 5));
        assert_eq!(berlin_date_hour(ts("2025-07-01", 4)), ("2025-07-01".into(), 6));
        assert_eq!(berlin_date_hour(ts("2025-03-30", 0)).1, 1);
        assert_eq!(berlin_date_hour(ts("2025-03-30", 1)).1, 3);
        assert_eq!(berlin_date_hour(ts("2025-10-26", 0)).1, 2);
        assert_eq!(berlin_date_hour(ts("2025-10-26", 1)).1, 2);
        assert_eq!(berlin_date_hour(ts("2025-12-31", 23)), ("2026-01-01".into(), 0));
    }

    #[test]
    fn schedule() {
        use crate::util::date_to_ts;
        let ts = |d: &str, h: i64| date_to_ts(d).unwrap() + h * 3_600; // UTC; im Januar = 1 h vor deutscher Zeit
        let jan5_6 = ts("2026-01-05", 5); // 06:00 deutsche Zeit
        assert!(due(&row(5, None, false), jan5_6), "noch nie gelaufen");
        assert!(!due(&row(7, None, false), jan5_6), "zu früh am Tag");
        assert!(!due(&row(5, Some(ts("2026-01-05", 4)), false), jan5_6), "heute schon gelaufen");
        assert!(due(&row(5, Some(ts("2026-01-04", 4)), false), jan5_6), "gestern gelaufen");
        // 23:30 UTC am 4.1. ist schon der 5.1. in Deutschland
        assert!(!due(&row(5, Some(ts("2026-01-04", 23)), false), jan5_6));
        // vorübergehender Fehler: nach einer Stunde erneut, Anmeldefehler nicht
        assert!(due(&row(5, Some(jan5_6 - 3_600), true), jan5_6));
        assert!(!due(&row(5, Some(jan5_6 - 1_800), true), jan5_6));
        assert!(!due(&row(5, Some(jan5_6 - 3_600), false), jan5_6));
        let mut r = row(5, None, false);
        r.pin.clear();
        assert!(!due(&r, jan5_6), "ohne gespeicherte PIN");
        r = row(5, None, false);
        r.auto = false;
        assert!(!due(&r, jan5_6));
    }

    #[test]
    fn register_to_animals() {
        let list = animals(REGISTER).unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0], Animal {
            lom: "DE 09 131 14004".into(),
            birth: "12.03.2021".into(),
            breed: "FL".into(),
            sex: "W".into(),
            last_in: "2021-09-26".into(),
            gone: true,
        });
        // zweimal im Betrieb, der letzte Aufenthalt dauert an
        assert_eq!((list[1].gone, list[1].breed.as_str(), list[1].sex.as_str()), (false, "SBT", "M"));
        // ohne LOM_X: numerische Ohrmarke
        assert_eq!(list[2].lom, "276000913114011");
        assert!(animals("").unwrap().is_empty());
        assert!(animals("FOO;BAR\n1;2").is_err());
    }

    #[test]
    fn plan_from_register() {
        let existing = vec![FarmObject {
            id: 5,
            kind: FARM_ANIMAL.into(),
            name: "Berta".into(),
            number: "DE0913114004".into(),
            species: "Rind, Fleckvieh".into(),
            sex: "weiblich".into(),
            birth_date: Some("2021-03-12".into()),
            ..Default::default()
        }];
        let (r, plans) = plan(&to_table(&animals(REGISTER).unwrap(), &existing), Some(FARM_ANIMAL), &existing).unwrap();
        assert_eq!((r.created, r.updated, r.failed), (2, 1, 0), "{:?}", r.rows);
        // Berta: Name und Tierart bleiben, sie ist abgegangen
        assert_eq!(r.rows[0].id, Some(5));
        assert!(r.rows[0].details.contains("wird abgegangen"), "{}", r.rows[0].details);
        assert!(!r.rows[0].details.contains("Tierart"), "{}", r.rows[0].details);
        let Some(super::super::farm_io::Plan::New(i)) = &plans[1] else { panic!() };
        assert_eq!((i.name.as_str(), i.species.as_str(), i.sex.as_str(), i.archived), ("DE 09 131 14010", "Rind, SBT", "männlich", false));
    }
}
