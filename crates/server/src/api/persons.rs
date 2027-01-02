// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Personen, denen Dokumente, Verträge und Bankkonten zugeordnet werden.
//!
//! - Dokumente ordnet zu, wer sie bearbeiten darf (`person_ids` bzw. `add_persons` /
//!   `remove_persons` an den Dokument-Endpunkten); alles andere dürfen nur Verwalter.
//! - Alle Benutzer sehen die Namen, die übrigen Angaben nur Verwalter und die Person selbst.
//! - Eine Person lässt sich mit einem Benutzer koppeln. Rechte ändern sich dadurch nicht.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use shared::{assignee_of, FieldKind, Person, PersonAttribute, PersonField, PersonInput, PersonLink, MAIN_ASSIGNEE};

use crate::auth::CurrentUser;
use crate::db;
use crate::error::{AppError, AppResult};
use crate::history::{self, Kind};
use crate::rights::Rights;
use crate::state::AppState;
use crate::util::{date_to_ts, fmt_date, now, valid_date};

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    name: String,
    birth_date: Option<String>,
    email: String,
    phone: String,
    address: String,
    note: String,
    /// JSON
    attributes: String,
    user_id: Option<i64>,
    for_main: bool,
    document_count: i64,
}

type Links = HashMap<i64, Vec<PersonLink>>;

async fn links(st: &AppState, sql: &str) -> AppResult<Links> {
    let rows: Vec<(i64, i64, String)> = sqlx::query_as(sql).fetch_all(&st.pool).await?;
    let mut out = Links::new();
    for (person, id, name) in rows {
        out.entry(person).or_default().push(PersonLink { id, name });
    }
    Ok(out)
}

pub async fn list(State(st): State<AppState>, rights: Rights, Extension(me): Extension<CurrentUser>) -> AppResult<Json<Vec<Person>>> {
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "SELECT p.*, (SELECT COUNT(*) FROM document_persons x JOIN {} d ON d.id = x.document_id WHERE x.person_id = p.id) AS document_count \
         FROM persons p ORDER BY p.name COLLATE NOCASE, p.id",
        rights.docs()
    ))
    .fetch_all(&st.pool)
    .await?;
    let (mut contracts, mut accounts) = (Links::new(), Links::new());
    if me.admin {
        contracts = links(
            &st,
            "SELECT x.person_id, c.id, c.name FROM contract_persons x JOIN contracts c ON c.id = x.contract_id ORDER BY c.name COLLATE NOCASE, c.id",
        )
        .await?;
        accounts = links(
            &st,
            "SELECT x.person_id, a.id, COALESCE(NULLIF(a.name, ''), NULLIF(a.iban, ''), NULLIF(a.number, ''), 'Konto') \
             FROM account_persons x JOIN bank_accounts a ON a.id = x.account_id ORDER BY a.id",
        )
        .await?;
    }
    let fields: Vec<String> = load_fields(&st.pool).await?.into_iter().map(|f| f.name.to_lowercase()).collect();
    let persons = rows.into_iter().map(|r| {
        let user_id = if r.for_main { Some(MAIN_ASSIGNEE) } else { r.user_id };
        let own = user_id == Some(assignee_of(me.id));
        let mut data = PersonInput { name: r.name, ..Default::default() };
        if me.admin || own {
            let mut attributes: Vec<PersonAttribute> = serde_json::from_str(&r.attributes).unwrap_or_default();
            // Felder aller Personen zuerst, in gleicher Reihenfolge
            attributes.sort_by_key(|a| fields.iter().position(|f| *f == a.name.to_lowercase()).unwrap_or(usize::MAX));
            data = PersonInput { birth_date: r.birth_date, email: r.email, phone: r.phone, address: r.address, attributes, user_id, ..data };
        }
        if me.admin {
            data.note = r.note;
        }
        Person {
            id: r.id,
            data,
            own,
            document_count: r.document_count,
            contracts: contracts.remove(&r.id).unwrap_or_default(),
            accounts: accounts.remove(&r.id).unwrap_or_default(),
        }
    });
    Ok(Json(persons.collect()))
}

fn check(mut i: PersonInput) -> AppResult<PersonInput> {
    for s in [&mut i.name, &mut i.email, &mut i.phone, &mut i.address, &mut i.note] {
        *s = s.trim().to_string();
    }
    if i.name.is_empty() {
        return Err(AppError::bad_request("Die Person braucht einen Namen"));
    }
    i.birth_date = i.birth_date.filter(|d| !d.is_empty());
    if i.birth_date.as_deref().is_some_and(|d| !valid_date(d)) {
        return Err(AppError::bad_request("Ungültiges Datum"));
    }
    for a in &mut i.attributes {
        a.name = a.name.trim().to_string();
        a.value = a.value.trim().to_string();
    }
    // Leer gebliebene Zeilen
    i.attributes.retain(|a| !a.name.is_empty() || !a.value.is_empty());
    if let Some(a) = i.attributes.iter().find(|a| a.name.is_empty()) {
        return Err(AppError::bad_request(format!("Die Angabe „{}“ braucht eine Bezeichnung", a.value)));
    }
    Ok(i)
}

/// `id`: vorhandene ändern; liefert `None`, wenn es sie nicht gibt.
/// War der Benutzer schon mit einer anderen Person gekoppelt, gilt nur noch die neue Kopplung.
async fn save(st: &AppState, id: Option<i64>, i: PersonInput) -> AppResult<Option<i64>> {
    let mut i = check(i)?;
    let for_main = i.user_id == Some(MAIN_ASSIGNEE);
    let user = i.user_id.filter(|_| !for_main);
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let fields = load_fields(&mut *tx).await?;
    for a in &mut i.attributes {
        if let Some(f) = fields.iter().find(|f| f.name.to_lowercase() == a.name.to_lowercase()) {
            a.value = normalize(f, &a.value)
                .ok_or_else(|| AppError::bad_request(format!("{}: „{}“ passt nicht zum Typ „{}“", f.name, a.value, f.kind.label())))?;
        }
    }
    let attributes = serde_json::to_string(&i.attributes).map_err(anyhow::Error::from)?;
    if let Some(u) = user {
        let found: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE id = ?)").bind(u).fetch_one(&mut *tx).await?;
        if !found {
            return Err(AppError::bad_request("Diesen Benutzer gibt es nicht"));
        }
        sqlx::query("UPDATE persons SET user_id = NULL WHERE user_id = ? AND id IS NOT ?").bind(u).bind(id).execute(&mut *tx).await?;
    }
    if for_main {
        sqlx::query("UPDATE persons SET for_main = 0 WHERE for_main AND id IS NOT ?").bind(id).execute(&mut *tx).await?;
    }
    let sql = if id.is_some() {
        "UPDATE persons SET name = ?1, birth_date = ?2, email = ?3, phone = ?4, address = ?5, note = ?6, user_id = ?7, for_main = ?8, \
         attributes = ?9 WHERE id = ?10 RETURNING id"
    } else {
        "INSERT INTO persons (name, birth_date, email, phone, address, note, user_id, for_main, attributes, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) RETURNING id"
    };
    let found = sqlx::query_scalar(sql)
        .bind(i.name)
        .bind(i.birth_date)
        .bind(i.email)
        .bind(i.phone)
        .bind(i.address)
        .bind(i.note)
        .bind(user)
        .bind(for_main)
        .bind(attributes)
        .bind(id.unwrap_or_else(now))
        .fetch_optional(&mut *tx)
        .await?;
    // Ohne Treffer bleibt auch die bisherige Kopplung
    if found.is_some() {
        tx.commit().await?;
    }
    Ok(found)
}

/// Die Person und alle, denen das Speichern den Benutzer wegnehmen könnte
async fn affected(st: &AppState, id: Option<i64>, user: Option<i64>) -> AppResult<Vec<i64>> {
    Ok(sqlx::query_scalar("SELECT id FROM persons WHERE id = ?1 OR user_id = ?2 OR (for_main AND ?2 = ?3)")
        .bind(id)
        .bind(user)
        .bind(MAIN_ASSIGNEE)
        .fetch_all(&st.pool)
        .await?)
}

pub async fn create(State(st): State<AppState>, Json(i): Json<PersonInput>) -> AppResult<Json<i64>> {
    let before = history::take(&st.pool, Kind::Person, &affected(&st, None, i.user_id).await?).await;
    let id = save(&st, None, i).await?.ok_or_else(AppError::not_found)?;
    before.record(&st.pool).await;
    history::event(&st.pool, Kind::Person, &[id], "created", None).await;
    Ok(Json(id))
}

pub async fn update(State(st): State<AppState>, Path(id): Path<i64>, Json(i): Json<PersonInput>) -> AppResult<StatusCode> {
    let before = history::take(&st.pool, Kind::Person, &affected(&st, Some(id), i.user_id).await?).await;
    save(&st, Some(id), i).await?.ok_or_else(AppError::not_found)?;
    before.record(&st.pool).await;
    // Der Name steht im Suchindex der Dokumente
    st.reindex(&db::docs_with_person(&st.pool, id).await?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Dokumente, Verträge, Konten und der gekoppelte Benutzer bleiben
pub async fn delete(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let docs = db::docs_with_person(&st.pool, id).await?;
    let before_docs = history::take(&st.pool, Kind::Document, &docs).await;
    let before = history::take(&st.pool, Kind::Person, &[id]).await;
    let n = sqlx::query("DELETE FROM persons WHERE id = ?").bind(id).execute(&st.pool).await?.rows_affected();
    if n == 0 {
        return Err(AppError::not_found());
    }
    before.record(&st.pool).await;
    before_docs.record(&st.pool).await;
    st.reindex(&docs).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn load_fields(db: impl sqlx::SqliteExecutor<'_>) -> AppResult<Vec<PersonField>> {
    let rows: Vec<(i64, String, String, String)> = sqlx::query_as("SELECT id, name, kind, options FROM person_fields ORDER BY id").fetch_all(db).await?;
    let field = |(id, name, kind, options): (i64, String, String, String)| PersonField {
        id,
        name,
        kind: FieldKind::from_key(&kind),
        options: serde_json::from_str(&options).unwrap_or_default(),
    };
    Ok(rows.into_iter().map(field).collect())
}

/// Wert in der Schreibweise des Feldtyps; `None`, wenn er nicht dazu passt. Leer passt immer.
fn normalize(f: &PersonField, value: &str) -> Option<String> {
    let v = value.trim();
    if v.is_empty() {
        return Some(String::new());
    }
    match f.kind {
        FieldKind::Text | FieldKind::Multiline => Some(v.to_string()),
        FieldKind::Number => {
            let digits = v.strip_prefix(['-', '+']).unwrap_or(v);
            let ok = digits.starts_with(|c: char| c.is_ascii_digit())
                && digits.ends_with(|c: char| c.is_ascii_digit())
                && digits.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',')
                && digits.matches(',').count() <= 1;
            ok.then(|| v.to_string())
        }
        FieldKind::Date => {
            let parts: Option<Vec<u32>> = v.split('.').map(|p| p.trim().parse().ok()).collect();
            let date = match parts.as_deref() {
                Some([d, m, y]) => format!("{y:04}-{m:02}-{d:02}"),
                _ => v.to_string(),
            };
            // Auch kein 30. Februar
            date_to_ts(&date).is_some_and(|t| fmt_date(t) == date).then_some(date)
        }
        FieldKind::Bool => match v.to_lowercase().as_str() {
            "ja" | "true" => Some("Ja".into()),
            "nein" | "false" => Some("Nein".into()),
            _ => None,
        },
        FieldKind::Choice => f.options.iter().find(|o| o.to_lowercase() == v.to_lowercase()).cloned(),
    }
}

/// Angaben, die es bei allen Personen gibt
pub async fn fields(State(st): State<AppState>) -> AppResult<Json<Vec<PersonField>>> {
    Ok(Json(load_fields(&st.pool).await?))
}

fn check_field(mut f: PersonField) -> AppResult<PersonField> {
    f.name = f.name.trim().to_string();
    if f.name.is_empty() {
        return Err(AppError::bad_request("Das Feld braucht eine Bezeichnung"));
    }
    let mut options: Vec<String> = Vec::new();
    if f.kind == FieldKind::Choice {
        for o in f.options.iter().map(|o| o.trim()).filter(|o| !o.is_empty()) {
            if !options.iter().any(|x| x.to_lowercase() == o.to_lowercase()) {
                options.push(o.to_string());
            }
        }
        if options.is_empty() {
            return Err(AppError::bad_request("Eine Auswahl braucht mindestens einen Wert"));
        }
    }
    f.options = options;
    Ok(f)
}

/// Feld anlegen bzw. ändern. Vorhandene Angaben, die (ohne Rücksicht auf Groß-/Kleinschreibung)
/// wie das Feld heißen oder bisher hießen, bekommen seinen Namen. Passt eine davon nicht zum Typ,
/// bleibt alles, wie es war.
async fn save_field(st: &AppState, id: Option<i64>, f: PersonField) -> AppResult<i64> {
    let f = check_field(f)?;
    let persons: Vec<i64> = sqlx::query_scalar("SELECT id FROM persons").fetch_all(&st.pool).await?;
    let before = history::take(&st.pool, Kind::Person, &persons).await;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let all = load_fields(&mut *tx).await?;
    if all.iter().any(|x| Some(x.id) != id && x.name.to_lowercase() == f.name.to_lowercase()) {
        return Err(AppError::bad_request(format!("Das Feld „{}“ gibt es schon", f.name)));
    }
    let options = serde_json::to_string(&f.options).map_err(anyhow::Error::from)?;
    let mut names = vec![f.name.to_lowercase()];
    if let Some(id) = id {
        let old = all.into_iter().find(|x| x.id == id).ok_or_else(AppError::not_found)?;
        names.push(old.name.to_lowercase());
    }
    let sql = match id {
        Some(_) => "UPDATE person_fields SET name = ?1, kind = ?2, options = ?3 WHERE id = ?4 RETURNING id",
        None => "INSERT INTO person_fields (name, kind, options) VALUES (?1, ?2, ?3) RETURNING id",
    };
    let mut q = sqlx::query_scalar(sql).bind(&f.name).bind(f.kind.key()).bind(options);
    if let Some(id) = id {
        q = q.bind(id);
    }
    let id = q.fetch_one(&mut *tx).await?;
    let rows: Vec<(i64, String, String)> =
        sqlx::query_as("SELECT id, name, attributes FROM persons WHERE attributes <> '[]' ORDER BY name COLLATE NOCASE").fetch_all(&mut *tx).await?;
    let mut unfit = Vec::new();
    for (person, person_name, json) in rows {
        let mut list: Vec<PersonAttribute> = serde_json::from_str(&json).map_err(anyhow::Error::from)?;
        for a in list.iter_mut().filter(|a| names.contains(&a.name.to_lowercase())) {
            a.name = f.name.clone();
            match normalize(&f, &a.value) {
                Some(v) => a.value = v,
                None => unfit.push(format!("„{}“ bei {person_name}", a.value)),
            }
        }
        let new = serde_json::to_string(&list).map_err(anyhow::Error::from)?;
        if new != json {
            sqlx::query("UPDATE persons SET attributes = ? WHERE id = ?").bind(new).bind(person).execute(&mut *tx).await?;
        }
    }
    if !unfit.is_empty() {
        let more = if unfit.len() > 3 { format!(" und {} weitere", unfit.len() - 3) } else { String::new() };
        unfit.truncate(3);
        return Err(AppError::bad_request(format!("Vorhandene Werte passen nicht zu „{}“: {}{more}. Bitte erst dort ändern.", f.kind.label(), unfit.join(", "))));
    }
    tx.commit().await?;
    before.record(&st.pool).await;
    Ok(id)
}

pub async fn create_field(State(st): State<AppState>, Json(f): Json<PersonField>) -> AppResult<Json<i64>> {
    Ok(Json(save_field(&st, None, f).await?))
}

pub async fn update_field(State(st): State<AppState>, Path(id): Path<i64>, Json(f): Json<PersonField>) -> AppResult<StatusCode> {
    save_field(&st, Some(id), f).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Schon ausgefüllte Werte bleiben als einzelne Angaben der Personen
pub async fn delete_field(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let n = sqlx::query("DELETE FROM person_fields WHERE id = ?").bind(id).execute(&st.pool).await?.rows_affected();
    if n == 0 {
        return Err(AppError::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Zuordnungstabelle, ihre Spalte und die Tabelle der Verträge bzw. Konten
fn link_table(kind: &str) -> AppResult<(&'static str, &'static str, &'static str)> {
    match kind {
        "contracts" => Ok(("contract_persons", "contract_id", "contracts")),
        "accounts" => Ok(("account_persons", "account_id", "bank_accounts")),
        _ => Err(AppError::not_found()),
    }
}

/// Vertrag bzw. Bankkonto zuordnen
pub async fn add_link(State(st): State<AppState>, Path((id, kind, target)): Path<(i64, String, i64)>) -> AppResult<StatusCode> {
    let (table, column, targets) = link_table(&kind)?;
    let found: bool = sqlx::query_scalar(&format!("SELECT EXISTS (SELECT 1 FROM persons p, {targets} t WHERE p.id = ? AND t.id = ?)"))
        .bind(id)
        .bind(target)
        .fetch_one(&st.pool)
        .await?;
    if !found {
        return Err(AppError::not_found());
    }
    let before = history::take(&st.pool, Kind::Person, &[id]).await;
    sqlx::query(&format!("INSERT OR IGNORE INTO {table} ({column}, person_id) VALUES (?, ?)")).bind(target).bind(id).execute(&st.pool).await?;
    before.record(&st.pool).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove_link(State(st): State<AppState>, Path((id, kind, target)): Path<(i64, String, i64)>) -> AppResult<StatusCode> {
    let (table, column, _) = link_table(&kind)?;
    let before = history::take(&st.pool, Kind::Person, &[id]).await;
    sqlx::query(&format!("DELETE FROM {table} WHERE {column} = ? AND person_id = ?")).bind(target).bind(id).execute(&st.pool).await?;
    before.record(&st.pool).await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use crate::api::users::tests::{call, login, test_state_with_password, upload};
    use crate::state::cleanup_test_state;
    use axum::http::StatusCode;
    use serde_json::{json, Value};

    const OK: StatusCode = StatusCode::OK;
    const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;

    #[tokio::test]
    async fn fields_for_all() {
        let (st, _rx) = test_state_with_password().await;
        let app = crate::api::router(st.clone());
        let main = login(&app, "", "haupt").await.unwrap();
        let admin = |m: &'static str, p: String, v: Value| {
            let (app, main) = (app.clone(), main.clone());
            async move { call(&app, m, &p, &main, v).await }
        };
        let attributes = json!([{ "name": "Hobby", "value": "Chor" }, { "name": "größe", "value": "44" }]);
        admin("POST", "/api/persons".into(), json!({ "name": "Anna", "attributes": attributes })).await;
        let shown = || async { admin("GET", "/api/persons".into(), Value::Null).await.1[0]["attributes"].clone() };

        // Gleichnamige Angaben gehören zum neuen Feld und stehen vorn
        let id = admin("POST", "/api/person-fields".into(), json!({ "name": " Größe " })).await.1.as_i64().unwrap();
        assert_eq!(shown().await, json!([{ "name": "Größe", "value": "44" }, { "name": "Hobby", "value": "Chor" }]));
        for bad in ["", "GRÖSSE", "GRÖßE"] {
            let status = admin("POST", "/api/person-fields".into(), json!({ "name": bad })).await.0;
            assert_eq!(status, if bad == "GRÖSSE" { OK } else { StatusCode::BAD_REQUEST }, "{bad}");
        }
        // Umbenennen gilt für alle, Löschen lässt die Werte stehen
        assert_eq!(admin("PUT", format!("/api/person-fields/{id}"), json!({ "name": "Schuhgröße" })).await.0, NO_CONTENT);
        assert_eq!(shown().await[0], json!({ "name": "Schuhgröße", "value": "44" }));
        assert_eq!(admin("PUT", "/api/person-fields/99".into(), json!({ "name": "x" })).await.0, StatusCode::NOT_FOUND);
        assert_eq!(admin("DELETE", format!("/api/person-fields/{id}"), Value::Null).await.0, NO_CONTENT);
        assert_eq!(admin("DELETE", format!("/api/person-fields/{id}"), Value::Null).await.0, StatusCode::NOT_FOUND);
        assert_eq!(shown().await.as_array().unwrap().len(), 2);
        assert_eq!(admin("GET", "/api/person-fields".into(), Value::Null).await.1.as_array().unwrap().len(), 1);

        // Typen: Vorhandenes wird umgeschrieben; passt etwas nicht, ändert sich nichts
        let list = json!([{ "name": "Hobby", "value": "Chor" }, { "name": "geimpft", "value": "1.2.2024" }]);
        let person = admin("POST", "/api/persons".into(), json!({ "name": "Bernd", "attributes": list })).await.1;
        let values = || async { admin("GET", "/api/persons".into(), Value::Null).await.1[1]["attributes"].clone() };
        let (status, e) = admin("POST", "/api/person-fields".into(), json!({ "name": "Hobby", "kind": "number" })).await;
        assert!(status == StatusCode::BAD_REQUEST && e.to_string().contains("„Chor“ bei Anna, „Chor“ bei Bernd"), "{e}");
        let d = admin("POST", "/api/person-fields".into(), json!({ "name": "Geimpft", "kind": "date" })).await.1;
        assert_eq!(values().await[0], json!({ "name": "Geimpft", "value": "2024-02-01" }));
        assert_eq!(admin("PUT", format!("/api/person-fields/{d}"), json!({ "name": "Impfung", "kind": "bool" })).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(values().await[0]["name"], "Geimpft");
        for bad in [json!({ "name": "x", "kind": "choice", "options": [" "] }), json!({ "name": "Hobby", "kind": "choice", "options": ["Sport"] })] {
            assert_eq!(admin("POST", "/api/person-fields".into(), bad).await.0, StatusCode::BAD_REQUEST);
        }
        let choice = json!({ "name": "Hobby", "kind": "choice", "options": [" Chor ", "chor", "Sport"] });
        assert_eq!(admin("POST", "/api/person-fields".into(), choice).await.0, OK);
        admin("POST", "/api/person-fields".into(), json!({ "name": "Zahl", "kind": "number" })).await;
        admin("POST", "/api/person-fields".into(), json!({ "name": "Ja", "kind": "bool" })).await;
        let (_, f) = admin("GET", "/api/person-fields".into(), Value::Null).await;
        assert_eq!((&f[2]["kind"], &f[2]["options"]), (&json!("choice"), &json!(["Chor", "Sport"])));
        for (name, value, ok) in [
            ("Hobby", "sport", true), ("Hobby", "Lesen", false), ("Geimpft", "2024-02-30", false), ("Geimpft", "", true), ("Zahl", "-1.234,5", true),
            ("Zahl", "1,2,3", false), ("Zahl", "44 cm", false), ("Ja", "ja", true), ("Ja", "vielleicht", false),
        ] {
            let status = admin("PUT", format!("/api/persons/{person}"), json!({ "name": "Bernd", "attributes": [{ "name": name, "value": value }] })).await.0;
            assert_eq!(status, if ok { NO_CONTENT } else { StatusCode::BAD_REQUEST }, "{name}: {value}");
        }
        assert_eq!(values().await, json!([{ "name": "Ja", "value": "Ja" }]));

        // Nur Verwalter
        admin("POST", "/api/users".into(), json!({ "name": "anna", "password": "geheim-anna" })).await;
        let anna = login(&app, "anna", "geheim-anna").await.unwrap();
        for m in ["GET", "POST"] {
            assert_eq!(call(&app, m, "/api/person-fields", &anna, json!({ "name": "x" })).await.0, StatusCode::FORBIDDEN);
        }
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn assign_couple_and_rights() {
        let (st, _rx) = test_state_with_password().await;
        let app = crate::api::router(st.clone());
        let main = login(&app, "", "haupt").await.unwrap();
        let admin = |m: &'static str, p: String, v: Value| {
            let (app, main) = (app.clone(), main.clone());
            async move { call(&app, m, &p, &main, v).await }
        };
        for name in ["Offen", "Geheim"] {
            admin("POST", "/api/collections".into(), json!({ "name": name })).await;
        }
        let scope = json!({ "collections": [{ "id": 1, "write": true }] });
        let (_, anna) = admin("POST", "/api/users".into(), json!({ "name": "anna", "password": "geheim-anna", "scope": scope })).await;
        let anna_id = anna["id"].as_i64().unwrap();
        let anna_t = login(&app, "anna", "geheim-anna").await.unwrap();
        let user = |m: &'static str, p: String, v: Value| {
            let (app, t) = (app.clone(), anna_t.clone());
            async move { call(&app, m, &p, &t, v).await }
        };

        // Anlegen und prüfen
        for bad in [json!({ "name": " " }), json!({ "name": "x", "birth_date": "1.2.90" }), json!({ "name": "x", "user_id": 99 }), json!({ "name": "x", "attributes": [{ "name": " ", "value": "1" }] })] {
            assert_eq!(admin("POST", "/api/persons".into(), bad).await.0, StatusCode::BAD_REQUEST);
        }
        let full = json!({ "name": "Anna Schmidt", "birth_date": "1990-02-01", "email": "a@example.org", "note": "Interna", "user_id": anna_id,
            "attributes": [{ "name": " Steuer-ID ", "value": "4711" }, { "name": "", "value": " " }, { "name": "Blutgruppe", "value": "0+" }] });
        let a = admin("POST", "/api/persons".into(), full.clone()).await.1.as_i64().unwrap();
        let b = admin("POST", "/api/persons".into(), json!({ "name": "Bernd", "phone": "0123", "user_id": -1, "attributes": [{ "name": "Schuhgröße", "value": "44" }] })).await.1.as_i64().unwrap();

        // Dokumente: einzeln und mehrere, filtern, über den Namen finden
        let mut docs = Vec::new();
        for (name, coll) in [("offen", "1"), ("geheim", "2"), ("frei", "1")] {
            docs.push(upload(&app, &main, &format!("{name}.txt"), name, coll).await.1[0]["document"]["id"].as_i64().unwrap());
        }
        assert_eq!(admin("PATCH", format!("/api/documents/{}", docs[0]), json!({ "person_ids": [a, 99] })).await.1["person_ids"], json!([a]));
        assert_eq!(admin("POST", "/api/documents/bulk".into(), json!({ "ids": [docs[0], docs[1]], "add_persons": [a, b] })).await.0, NO_CONTENT);
        let total = |v: (StatusCode, Value)| v.1["total"].as_i64().unwrap();
        assert_eq!(total(admin("GET", format!("/api/documents?persons={a}"), Value::Null).await), 2);
        assert_eq!(total(admin("GET", format!("/api/documents?persons={a},{b}"), Value::Null).await), 2);
        for q in ["Schmidt", "person:Schmidt"] {
            assert_eq!(total(admin("GET", format!("/api/documents?q={q}"), Value::Null).await), 2, "{q}");
        }

        // Verträge und Konten
        let k = admin("POST", "/api/contracts".into(), json!({ "name": "Strom" })).await.1;
        sqlx::query("INSERT INTO bank_connections (id, secret_key, name, blz) VALUES (1, 'k', 'Bank', '1')").execute(&st.pool).await.unwrap();
        sqlx::query("INSERT INTO bank_accounts (id, connection_id, account_key, iban) VALUES (1, 1, 'a', 'DE1')").execute(&st.pool).await.unwrap();
        for p in [format!("contracts/{k}"), "accounts/1".into()] {
            for _ in 0..2 {
                assert_eq!(admin("PUT", format!("/api/persons/{a}/{p}"), Value::Null).await.0, NO_CONTENT);
            }
        }
        for p in ["contracts/99", "accounts/99", "users/1"] {
            assert_eq!(admin("PUT", format!("/api/persons/{a}/{p}"), Value::Null).await.0, StatusCode::NOT_FOUND);
        }
        let (_, v) = admin("GET", "/api/persons".into(), Value::Null).await;
        assert_eq!((&v[0]["contracts"], &v[0]["accounts"]), (&json!([{ "id": k, "name": "Strom" }]), &json!([{ "id": 1, "name": "DE1" }])));
        assert_eq!(v[0]["attributes"], json!([{ "name": "Steuer-ID", "value": "4711" }, { "name": "Blutgruppe", "value": "0+" }]));
        assert_eq!((v[0]["own"].as_bool(), v[1]["own"].as_bool(), v[1]["user_id"].as_i64()), (Some(false), Some(true), Some(-1)));

        // Benutzer: Namen aller, Angaben nur zur eigenen Person, keine Verträge; zählt nur Sichtbares
        let (_, v) = user("GET", "/api/persons".into(), Value::Null).await;
        assert_eq!((v[0]["own"].as_bool(), v[0]["email"].as_str(), v[0]["document_count"].as_i64()), (Some(true), Some("a@example.org"), Some(1)));
        assert_eq!(v[0]["attributes"][0]["value"], "4711");
        let text = v.to_string();
        for no in ["Interna", "Strom", "DE1", "0123", "Schuhgröße", "-1"] {
            assert!(!text.contains(no), "{no}: {text}");
        }
        assert_eq!(total(user("GET", format!("/api/documents?persons={a}"), Value::Null).await), 1);
        // … darf eigene Dokumente zuordnen, sonst nichts
        assert_eq!(user("PATCH", format!("/api/documents/{}", docs[2]), json!({ "person_ids": [a] })).await.0, OK);
        assert_eq!(user("PATCH", format!("/api/documents/{}", docs[1]), json!({ "person_ids": [] })).await.0, StatusCode::NOT_FOUND);
        for (m, p) in [("POST", String::new()), ("PUT", format!("/{a}")), ("DELETE", format!("/{a}")), ("PUT", format!("/{a}/accounts/1"))] {
            assert_eq!(user(m, format!("/api/persons{p}"), json!({ "name": "x" })).await.0, StatusCode::FORBIDDEN, "{m} {p}");
        }

        // Ein Benutzer gehört zu höchstens einer Person: Die Kopplung zieht um
        assert_eq!(admin("PUT", format!("/api/persons/{b}"), json!({ "name": "Bernd Meier", "user_id": anna_id })).await.0, NO_CONTENT);
        let (_, v) = admin("GET", "/api/persons".into(), Value::Null).await;
        assert_eq!((v[0]["user_id"].as_i64(), v[1]["user_id"].as_i64()), (None, Some(anna_id)));
        assert_eq!(admin("PUT", "/api/persons/99".into(), json!({ "name": "x", "user_id": anna_id })).await.0, StatusCode::NOT_FOUND);
        assert_eq!(total(admin("GET", "/api/documents?q=Meier".into(), Value::Null).await), 2);
        // Benutzer gelöscht: Person bleibt
        admin("DELETE", format!("/api/users/{anna_id}"), Value::Null).await;
        assert!(admin("GET", "/api/persons".into(), Value::Null).await.1[1]["user_id"].is_null());

        // Löschen: Dokumente und Vertrag bleiben, Verlauf ohne Kontaktdaten
        assert_eq!(admin("DELETE", format!("/api/persons/{a}/contracts/{k}"), Value::Null).await.0, NO_CONTENT);
        admin("PUT", format!("/api/persons/{a}"), json!({ "name": "Anna Schmidt", "email": "neu@example.org" })).await;
        assert_eq!(admin("DELETE", format!("/api/persons/{a}"), Value::Null).await.0, NO_CONTENT);
        assert_eq!(total(admin("GET", format!("/api/documents?persons={a}"), Value::Null).await), 0);
        assert_eq!(total(admin("GET", "/api/documents?q=Schmidt".into(), Value::Null).await), 0);
        assert_eq!(total(admin("GET", "/api/documents".into(), Value::Null).await), 3);
        assert_eq!(admin("GET", "/api/contracts".into(), Value::Null).await.1.as_array().unwrap().len(), 1);
        let (_, v) = admin("GET", "/api/history?kind=person".into(), Value::Null).await;
        let fields: Vec<&str> = v["items"].as_array().unwrap().iter().map(|c| c["field"].as_str().unwrap()).collect();
        for f in ["created", "user", "contract", "account", "email", "attributes", "deleted"] {
            assert!(fields.contains(&f), "{f}: {fields:?}");
        }
        assert!(!v.to_string().contains("example.org") && !v.to_string().contains("4711"));
        cleanup_test_state(&st);
    }
}
