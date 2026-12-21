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
use crate::util::{fmt_date, now};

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
}

async fn load(st: &AppState) -> AppResult<Row> {
    Ok(sqlx::query_as("SELECT bnr, mbn, pin, test, last_sync FROM farm_hit WHERE id = 1").fetch_one(&st.pool).await?)
}

fn settings(r: &Row) -> HitSettings {
    HitSettings { bnr: r.bnr.clone(), mbn: r.mbn.clone(), has_pin: !r.pin.is_empty(), test: r.test, last_sync: r.last_sync.clone() }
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
    sqlx::query("UPDATE farm_hit SET bnr = ?, mbn = ?, test = ? WHERE id = 1")
        .bind(&bnr)
        .bind(mbn)
        .bind(i.test)
        .execute(&st.pool)
        .await?;
    if let Some(pin) = i.pin {
        sqlx::query("UPDATE farm_hit SET pin = ? WHERE id = 1").bind(pin.trim()).execute(&st.pool).await?;
    }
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

    let csv = fetch_register(&st, &r, &pin, since.as_deref()).await?;
    let list = animals(&csv).map_err(|e| AppError::new(StatusCode::BAD_GATEWAY, e))?;
    if list.is_empty() {
        return Ok(Json(FarmImport { kind: FARM_ANIMAL.into(), format: "HI-Tier, Bestandsregister".into(), ..Default::default() }));
    }
    let existing = list_all(&st).await?;
    let (mut result, plans) = plan(&to_table(&list, &existing), Some(FARM_ANIMAL), &existing)?;
    if f.apply {
        apply(&st, &mut result, plans).await?;
        sqlx::query("UPDATE farm_hit SET last_sync = ? WHERE id = 1").bind(fmt_date(now())).execute(&st.pool).await?;
    }
    Ok(Json(result))
}

async fn list_all(st: &AppState) -> AppResult<Vec<FarmObject>> {
    Ok(list(State(st.clone())).await?.0)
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
