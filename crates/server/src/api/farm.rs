// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Landwirtschaft: Schläge (Feldstücke) und Tiere. Dokumente werden ihnen
//! zugeordnet wie Tags (`farm_ids` bzw. `add_farm` / `remove_farm` an den
//! Dokument-Endpunkten); die Liste lässt sich danach filtern (`farm=…`).
//! Import und Export: [`super::farm_io`].

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use sqlx::FromRow;

use shared::{
    CropStat, FarmDashboard, FarmDocument, FarmEnabled, FarmObject, FarmObjectInput, SpeciesStat, FARM_ANIMAL, FARM_FIELD,
};

use crate::db;
use crate::error::{AppError, AppResult};
use crate::history::{self, Kind};
use crate::rights::Rights;
use crate::state::AppState;
use crate::util::{now, valid_date};

const SEXES: [&str; 4] = ["", "weiblich", "männlich", "kastriert"];

#[derive(FromRow)]
struct Row {
    id: i64,
    kind: String,
    name: String,
    number: String,
    area: Option<f64>,
    crop: String,
    species: String,
    sex: String,
    birth_date: Option<String>,
    note: String,
    archived: bool,
    document_count: i64,
}

impl From<Row> for FarmObject {
    fn from(r: Row) -> Self {
        FarmObject {
            id: r.id,
            kind: r.kind,
            name: r.name,
            number: r.number,
            area: r.area,
            crop: r.crop,
            species: r.species,
            sex: r.sex,
            birth_date: r.birth_date,
            note: r.note,
            archived: r.archived,
            document_count: r.document_count,
        }
    }
}

/// Zählt nur Dokumente, die der Benutzer sieht
fn select(rights: &Rights) -> String {
    format!(
        "SELECT o.id, o.kind, o.name, o.number, o.area, o.crop, o.species, o.sex, o.birth_date, o.note, \
     o.archived, (SELECT COUNT(*) FROM document_farm df JOIN {} d ON d.id = df.document_id WHERE df.object_id = o.id) AS document_count \
     FROM farm_objects o",
        rights.docs()
    )
}

/// Hektar mit Dezimalkomma und höchstens zwei Nachkommastellen: „2,5“
pub(crate) fn format_area(a: f64) -> String {
    let s = format!("{a:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.replace('.', ",")
}

pub async fn enabled(st: &AppState) -> bool {
    sqlx::query_scalar::<_, bool>("SELECT enabled FROM farm_settings WHERE id = 1")
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

/// Alle Schläge und Tiere (auch abgegebene), nach Art und Name
pub async fn list(State(st): State<AppState>, rights: Rights) -> AppResult<Json<Vec<FarmObject>>> {
    let rows: Vec<Row> = sqlx::query_as(&format!("{} ORDER BY o.kind DESC, o.archived, o.name COLLATE NOCASE", select(&rights)))
        .fetch_all(&st.pool)
        .await?;
    Ok(Json(rows.into_iter().map(FarmObject::from).collect()))
}

async fn get_one(st: &AppState, id: i64) -> AppResult<FarmObject> {
    let row: Option<Row> = sqlx::query_as(&format!("{} WHERE o.id = ?", select(&Rights::full()))).bind(id).fetch_optional(&st.pool).await?;
    row.map(FarmObject::from).ok_or_else(AppError::not_found)
}

/// Eingaben prüfen und vereinheitlichen
pub(crate) fn clean(mut i: FarmObjectInput) -> AppResult<FarmObjectInput> {
    if i.kind != FARM_FIELD && i.kind != FARM_ANIMAL {
        return Err(AppError::bad_request("Unbekannte Art (erwartet „field“ oder „animal“)"));
    }
    for s in [&mut i.name, &mut i.number, &mut i.crop, &mut i.species, &mut i.sex, &mut i.note] {
        *s = s.trim().to_string();
    }
    if i.name.is_empty() {
        // Tiere werden oft nur über die Ohrmarke geführt
        if i.number.is_empty() {
            return Err(AppError::bad_request("Name fehlt"));
        }
        i.name = i.number.clone();
    }
    i.birth_date = i.birth_date.map(|d| d.trim().to_string()).filter(|d| !d.is_empty());
    if let Some(d) = &i.birth_date {
        if !valid_date(d) {
            return Err(AppError::bad_request("Ungültiges Datum (erwartet JJJJ-MM-TT)"));
        }
    }
    if let Some(a) = i.area {
        if !a.is_finite() || a < 0.0 {
            return Err(AppError::bad_request("Ungültige Fläche"));
        }
    }
    if !SEXES.contains(&i.sex.as_str()) {
        return Err(AppError::bad_request("Ungültiges Geschlecht"));
    }
    // Felder, die nicht zur Art passen, leeren
    if i.kind == FARM_FIELD {
        i.species.clear();
        i.sex.clear();
        i.birth_date = None;
    } else {
        i.area = None;
        i.crop.clear();
    }
    Ok(i)
}

pub async fn create(State(st): State<AppState>, Json(i): Json<FarmObjectInput>) -> AppResult<Json<FarmObject>> {
    let i = clean(i)?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO farm_objects (kind, name, number, area, crop, species, sex, birth_date, note, archived, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(&i.kind)
    .bind(&i.name)
    .bind(&i.number)
    .bind(i.area)
    .bind(&i.crop)
    .bind(&i.species)
    .bind(&i.sex)
    .bind(&i.birth_date)
    .bind(&i.note)
    .bind(i.archived)
    .bind(now())
    .fetch_one(&st.pool)
    .await?;
    history::event(&st.pool, Kind::Farm, &[id], "created", None).await;
    Ok(Json(get_one(&st, id).await?))
}

pub async fn update(
    State(st): State<AppState>,
    Path(id): Path<i64>,
    Json(i): Json<FarmObjectInput>,
) -> AppResult<Json<FarmObject>> {
    let i = clean(i)?;
    let before = history::take(&st.pool, Kind::Farm, &[id]).await;
    let n = sqlx::query(
        "UPDATE farm_objects SET kind = ?, name = ?, number = ?, area = ?, crop = ?, species = ?, sex = ?, \
         birth_date = ?, note = ?, archived = ? WHERE id = ?",
    )
    .bind(&i.kind)
    .bind(&i.name)
    .bind(&i.number)
    .bind(i.area)
    .bind(&i.crop)
    .bind(&i.species)
    .bind(&i.sex)
    .bind(&i.birth_date)
    .bind(&i.note)
    .bind(i.archived)
    .bind(id)
    .execute(&st.pool)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(AppError::not_found());
    }
    before.record(&st.pool).await;
    // Name und Nummer stehen im Suchindex der Dokumente
    let docs = db::docs_with_farm_object(&st.pool, id).await?;
    st.reindex(&docs).await?;
    Ok(Json(get_one(&st, id).await?))
}

/// Löscht den Schlag bzw. das Tier; die Dokumente bleiben erhalten.
pub async fn delete(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let docs = db::docs_with_farm_object(&st.pool, id).await?;
    let before = history::take(&st.pool, Kind::Document, &docs).await;
    let before_farm = history::take(&st.pool, Kind::Farm, &[id]).await;
    let n = sqlx::query("DELETE FROM farm_objects WHERE id = ?").bind(id).execute(&st.pool).await?.rows_affected();
    if n == 0 {
        return Err(AppError::not_found());
    }
    before_farm.record(&st.pool).await;
    before.record(&st.pool).await;
    st.reindex(&docs).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn set_enabled(State(st): State<AppState>, Json(i): Json<FarmEnabled>) -> AppResult<Json<FarmEnabled>> {
    sqlx::query("UPDATE farm_settings SET enabled = ? WHERE id = 1").bind(i.enabled).execute(&st.pool).await?;
    Ok(Json(FarmEnabled { enabled: enabled(&st).await }))
}

/// Höchstens so viele Schläge bzw. Tiere ohne Dokumente in der Übersicht
const WITHOUT_DOCS_LIMIT: usize = 12;

/// Kennzahlen aus der Liste aller Schläge und Tiere. `one_year_ago`:
/// Datum `JJJJ-MM-TT`, ab dem ein Tier als jung zählt.
fn summarize(objects: &[FarmObject], one_year_ago: &str) -> FarmDashboard {
    let mut d = FarmDashboard::default();
    for o in objects {
        if o.archived {
            if o.is_field() {
                d.archived_fields += 1;
            } else {
                d.archived_animals += 1;
            }
            continue;
        }
        if o.document_count == 0 {
            d.without_documents_count += 1;
            if d.without_documents.len() < WITHOUT_DOCS_LIMIT {
                d.without_documents.push(o.clone());
            }
        }
        if o.is_field() {
            d.fields += 1;
            match o.area {
                Some(a) => d.area += a,
                None => d.fields_without_area += 1,
            }
            let crop = match d.crops.iter_mut().find(|c| c.crop.eq_ignore_ascii_case(&o.crop)) {
                Some(c) => c,
                None => {
                    d.crops.push(CropStat { crop: o.crop.clone(), ..Default::default() });
                    d.crops.last_mut().unwrap()
                }
            };
            crop.fields += 1;
            crop.area += o.area.unwrap_or(0.0);
        } else {
            d.animals += 1;
            let sp = match d.species.iter_mut().find(|s| s.species.eq_ignore_ascii_case(&o.species)) {
                Some(s) => s,
                None => {
                    d.species.push(SpeciesStat { species: o.species.clone(), ..Default::default() });
                    d.species.last_mut().unwrap()
                }
            };
            sp.count += 1;
            match o.sex.as_str() {
                "weiblich" => sp.female += 1,
                "männlich" => sp.male += 1,
                "kastriert" => sp.castrated += 1,
                _ => {}
            }
            if o.birth_date.as_deref().is_some_and(|b| b > one_year_ago) {
                sp.young += 1;
            }
        }
    }
    // Größte Kulturen bzw. Bestände zuerst, „ohne Angabe“ zuletzt
    d.crops.sort_by(|a, b| a.crop.is_empty().cmp(&b.crop.is_empty()).then(b.area.total_cmp(&a.area)).then(b.fields.cmp(&a.fields)));
    d.species.sort_by(|a, b| a.species.is_empty().cmp(&b.species.is_empty()).then(b.count.cmp(&a.count)));
    d
}

/// Betriebs-Übersicht: Flächen, Bestand, Lücken und neue Dokumente
pub async fn dashboard(State(st): State<AppState>, rights: Rights) -> AppResult<Json<FarmDashboard>> {
    let docs = rights.docs();
    let objects = list(State(st.clone()), rights.clone()).await?.0;
    let one_year_ago: String = sqlx::query_scalar("SELECT date('now', '-1 year')").fetch_one(&st.pool).await?;
    let mut d = summarize(&objects, &one_year_ago);

    let recent = super::dashboard::briefs(
        &st.pool,
        &docs,
        "WHERE id IN (SELECT document_id FROM document_farm) ORDER BY created_at DESC, id DESC LIMIT 8",
    )
    .await?;
    let ids: Vec<i64> = recent.iter().map(|b| b.id).collect();
    let summaries = db::summaries(&st.pool, &ids).await?;
    d.recent = recent
        .into_iter()
        .map(|doc| {
            let farm_ids = summaries.iter().find(|s| s.id == doc.id).map(|s| s.farm_ids.clone()).unwrap_or_default();
            FarmDocument { doc, farm_ids }
        })
        .collect();

    // Neu und noch ohne Schlag oder Tier (Unterdokumente wie Mail-Anhänge zählen nicht)
    let since = now() - 30 * 86_400;
    let unassigned = format!(
        "WHERE parent_id IS NULL AND created_at >= {since} AND id NOT IN (SELECT document_id FROM document_farm)"
    );
    d.unassigned_count = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {docs} {unassigned}")).fetch_one(&st.pool).await?;
    d.unassigned = super::dashboard::briefs(&st.pool, &docs, &format!("{unassigned} ORDER BY created_at DESC, id DESC LIMIT 8")).await?;
    Ok(Json(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(kind: &str) -> FarmObjectInput {
        FarmObjectInput { kind: kind.into(), ..Default::default() }
    }

    #[test]
    fn summary_counts_active_objects() {
        let field = |crop: &str, area: Option<f64>, docs: i64| FarmObject {
            kind: FARM_FIELD.into(),
            crop: crop.into(),
            area,
            document_count: docs,
            ..Default::default()
        };
        let animal = |species: &str, sex: &str, birth: Option<&str>| FarmObject {
            kind: FARM_ANIMAL.into(),
            species: species.into(),
            sex: sex.into(),
            birth_date: birth.map(Into::into),
            document_count: 1,
            ..Default::default()
        };
        let objects = vec![
            field("Winterweizen", Some(2.5), 1),
            field("winterweizen", Some(1.0), 0),
            field("", None, 3),
            field("Grünland", Some(4.25), 2),
            FarmObject { archived: true, ..field("Mais", Some(9.0), 0) },
            animal("Rind", "weiblich", Some("2021-04-02")),
            animal("Rind", "männlich", Some("2026-06-01")),
            animal("Schaf", "", None),
            FarmObject { archived: true, ..animal("Rind", "weiblich", None) },
        ];
        let d = summarize(&objects, "2025-12-20");
        assert_eq!((d.fields, d.fields_without_area, d.archived_fields), (4, 1, 1));
        assert!((d.area - 7.75).abs() < 1e-9);
        let crops: Vec<(&str, i64)> = d.crops.iter().map(|c| (c.crop.as_str(), c.fields)).collect();
        assert_eq!(crops, vec![("Grünland", 1), ("Winterweizen", 2), ("", 1)]);
        assert_eq!((d.animals, d.archived_animals), (3, 1));
        assert_eq!(
            d.species[0],
            SpeciesStat { species: "Rind".into(), count: 2, female: 1, male: 1, castrated: 0, young: 1 }
        );
        assert_eq!(d.species[1].species, "Schaf");
        // nur aktive ohne Dokumente: der zweite Weizenschlag (der abgegebene Mais zählt nicht)
        assert_eq!(d.without_documents_count, 1);
        assert_eq!(d.without_documents[0].area, Some(1.0));
    }

    #[test]
    fn clean_checks_and_normalizes() {
        assert!(clean(input("cow")).is_err());
        assert!(clean(input(FARM_FIELD)).is_err(), "ohne Name");

        // Tier ohne Name: die Ohrmarke wird zum Namen, Schlag-Felder werden geleert
        let a = clean(FarmObjectInput {
            number: " DE 01 234 56789 ".into(),
            area: Some(3.0),
            crop: "Mais".into(),
            sex: "weiblich".into(),
            birth_date: Some("2024-03-01".into()),
            ..input(FARM_ANIMAL)
        })
        .unwrap();
        assert_eq!(a.name, "DE 01 234 56789");
        assert_eq!(a.area, None);
        assert!(a.crop.is_empty());
        assert_eq!(a.birth_date.as_deref(), Some("2024-03-01"));

        let f = clean(FarmObjectInput {
            name: "Hinterm Hof".into(),
            area: Some(2.5),
            sex: "weiblich".into(),
            birth_date: Some(String::new()),
            ..input(FARM_FIELD)
        })
        .unwrap();
        assert_eq!(f.area, Some(2.5));
        assert!(f.sex.is_empty());
        assert_eq!(f.birth_date, None);

        assert!(clean(FarmObjectInput { name: "x".into(), area: Some(-1.0), ..input(FARM_FIELD) }).is_err());
        assert!(clean(FarmObjectInput { name: "x".into(), birth_date: Some("1.3.2024".into()), ..input(FARM_ANIMAL) }).is_err());
        assert!(clean(FarmObjectInput { name: "x".into(), sex: "w".into(), ..input(FARM_ANIMAL) }).is_err());
    }
}
