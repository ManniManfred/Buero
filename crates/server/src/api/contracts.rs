// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Verträge mit Dokumenten und Buchungen (nur Verwalter).
//!
//! Buchungen erkennt Büro an der Vertragsnummer im Verwendungszweck und an
//! Merkmalen, die es sich beim Zuordnen von Hand merkt (Mandat, IBAN, Name).
//! Das Genaueste zählt; passt es auf mehrere Verträge, bleibt die Buchung frei.
//! Was von Hand zugeordnet ist, ändert die Erkennung nie, alles andere rechnet
//! sie bei jeder Änderung neu aus.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use shared::{AssignInput, Contract, ContractInput, ContractRule, TodoDocument};
use sqlx::SqlitePool;

use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::util::{fmt_date, now, valid_date};

/// Kürzere Vertragsnummern stünden zu oft zufällig im Verwendungszweck
const MIN_NUMBER: usize = 5;

#[derive(sqlx::FromRow)]
struct ContractRow {
    id: i64,
    name: String,
    partner: String,
    number: String,
    start_date: Option<String>,
    end_date: Option<String>,
    cancel_by: Option<String>,
    amount: Option<i64>,
    months: i64,
    note: String,
}

#[derive(sqlx::FromRow, Clone)]
struct RuleRow {
    id: i64,
    contract_id: i64,
    mandate: String,
    creditor: String,
    iban: String,
    name: String,
    amount: Option<i64>,
}

#[derive(sqlx::FromRow)]
struct Booking {
    id: i64,
    date: String,
    amount: i64,
    name: String,
    iban: String,
    purpose: String,
    mandate: String,
    creditor: String,
    contract_id: Option<i64>,
}

// ---------------------------------------------------------------------------
// Erkennung

/// Steht die Nummer für sich im Text? Leer- und Trennzeichen zählen nicht, denn
/// Banken brechen den Verwendungszweck mitten im Wort um.
fn contains_number(text: &str, number: &str) -> bool {
    let clean = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<Vec<char>>();
    let number = clean(number);
    if number.len() < MIN_NUMBER {
        return false;
    }
    let text: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    // Teil eines längeren Worts bzw. einer längeren Zahl?
    let joined = |a: char, b: char| (a.is_ascii_digit() && b.is_ascii_digit()) || (a.is_alphabetic() && b.is_alphabetic());
    (0..text.len()).any(|start| {
        if text[start] != number[0] || start > 0 && joined(text[start - 1], text[start]) {
            return false;
        }
        let mut wanted = number.iter().peekable();
        let mut pos = start;
        while let (Some(&&w), Some(&c)) = (wanted.peek(), text.get(pos)) {
            if c == w {
                wanted.next();
            } else if c.is_alphanumeric() {
                return false;
            }
            pos += 1;
        }
        wanted.peek().is_none() && !text.get(pos).is_some_and(|&c| joined(text[pos - 1], c))
    })
}

fn same_name(a: &str, b: &str) -> bool {
    let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    words(a) == words(b)
}

/// Wie genau die Merkmale passen (0 = gar nicht)
fn score(r: &RuleRow, b: &Booking) -> u8 {
    let ok = |rule: &str, value: &str| rule.is_empty() || rule == value;
    if !ok(&r.mandate, &b.mandate) || !ok(&r.creditor, &b.creditor) || !ok(&r.iban, &b.iban) {
        return 0;
    }
    if !r.name.is_empty() && !same_name(&r.name, &b.name) || r.amount.is_some_and(|a| a != b.amount) {
        return 0;
    }
    let base = match r {
        r if !r.mandate.is_empty() => 6,
        r if !r.creditor.is_empty() || !r.iban.is_empty() => 4,
        r if !r.name.is_empty() => 2,
        _ => return 0,
    };
    base + u8::from(r.amount.is_some())
}

fn find(contracts: &[ContractRow], rules: &HashMap<i64, Vec<RuleRow>>, b: &Booking) -> Option<i64> {
    let scores: Vec<(u8, &ContractRow)> = contracts
        .iter()
        .map(|c| {
            let number = if contains_number(&b.purpose, &c.number) { 8 } else { 0 };
            (rules.get(&c.id).into_iter().flatten().map(|r| score(r, b)).max().unwrap_or(0).max(number), c)
        })
        .collect();
    let best = scores.iter().map(|s| s.0).max().filter(|s| *s > 0)?;
    let mut hits: Vec<&ContractRow> = scores.into_iter().filter(|s| s.0 == best).map(|s| s.1).collect();
    // Alter und neuer Vertrag beim selben Anbieter: Die Laufzeit entscheidet
    if hits.len() > 1 {
        hits.retain(|c| c.start_date.as_ref().is_none_or(|d| *d <= b.date) && c.end_date.as_ref().is_none_or(|d| *d >= b.date));
    }
    // Mehrere laufende beim selben Anbieter: der Betrag
    if hits.len() > 1 {
        hits.retain(|c| c.amount == Some(b.amount));
    }
    match hits[..] {
        [c] => Some(c.id),
        _ => None,
    }
}

static ASSIGN_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Alle nicht von Hand zugeordneten Buchungen neu zuordnen; liefert die Zahl der geänderten
pub async fn assign_all(pool: &SqlitePool) -> sqlx::Result<i64> {
    let _guard = ASSIGN_LOCK.lock().await;
    let contracts: Vec<ContractRow> = sqlx::query_as("SELECT * FROM contracts").fetch_all(pool).await?;
    let mut rules: HashMap<i64, Vec<RuleRow>> = HashMap::new();
    for r in sqlx::query_as::<_, RuleRow>("SELECT * FROM contract_rules").fetch_all(pool).await? {
        rules.entry(r.contract_id).or_default().push(r);
    }
    let bookings: Vec<Booking> = sqlx::query_as(
        "SELECT id, date, amount, name, iban, purpose, mandate, creditor, contract_id FROM bank_transactions WHERE NOT contract_manual",
    )
    .fetch_all(pool)
    .await?;
    let changes: Vec<(i64, Option<i64>)> = bookings
        .iter()
        .filter_map(|b| {
            let new = find(&contracts, &rules, b);
            (new != b.contract_id).then_some((b.id, new))
        })
        .collect();
    if changes.is_empty() {
        return Ok(0);
    }
    let mut tx = pool.begin().await?;
    for (id, contract) in &changes {
        // Den Vertrag könnte inzwischen jemand gelöscht haben
        sqlx::query("UPDATE bank_transactions SET contract_id = (SELECT id FROM contracts WHERE id = ?) WHERE id = ? AND NOT contract_manual")
            .bind(contract)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(changes.len() as i64)
}

/// Merkmale einer Buchung für [`contract_rules`]; `None`: Sie hat keine
fn learn(b: &Booking, same_amount: bool) -> Option<RuleRow> {
    let mut r = RuleRow {
        id: 0,
        contract_id: 0,
        mandate: String::new(),
        creditor: String::new(),
        iban: String::new(),
        name: String::new(),
        amount: same_amount.then_some(b.amount),
    };
    if !b.mandate.is_empty() {
        // Mandatsreferenzen sind nur je Gläubiger eindeutig
        r.mandate = b.mandate.clone();
        r.creditor = b.creditor.clone();
        if b.creditor.is_empty() {
            r.iban = b.iban.clone();
        }
    } else if !b.creditor.is_empty() {
        r.creditor = b.creditor.clone();
    } else if !b.iban.is_empty() {
        r.iban = b.iban.clone();
    } else if !b.name.is_empty() {
        r.name = b.name.clone();
    } else {
        return None;
    }
    Some(r)
}

/// Buchung von Hand zuordnen; liefert, wie viele weitere sich dadurch geändert haben
pub async fn assign_booking(State(st): State<AppState>, Path(id): Path<i64>, Json(i): Json<AssignInput>) -> AppResult<Json<i64>> {
    let b: Booking = sqlx::query_as(
        "SELECT id, date, amount, name, iban, purpose, mandate, creditor, contract_id FROM bank_transactions WHERE id = ? AND NOT pending",
    )
    .bind(id)
    .fetch_optional(&st.pool)
    .await?
    // Vorgemerktes ersetzt der nächste Abruf, die Zuordnung ginge verloren
    .ok_or_else(|| AppError::bad_request("Diese Buchung gibt es nicht mehr, oder sie ist erst vorgemerkt"))?;
    let contract = i.contract_id.filter(|_| !i.automatic);
    if let Some(c) = contract {
        exists(&st, c).await?;
    }
    let mut tx = st.pool.begin().await?;
    sqlx::query("UPDATE bank_transactions SET contract_id = ?, contract_manual = ? WHERE id = ?")
        .bind(contract)
        .bind(!i.automatic)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if let (Some(c), true) = (contract, i.remember) {
        let r = learn(&b, i.same_amount).ok_or_else(|| AppError::bad_request("Diese Buchung hat keine Merkmale, an denen sich gleichartige erkennen lassen"))?;
        // Bei einem anderen Vertrag gelten dieselben Merkmale nun nicht mehr
        sqlx::query("DELETE FROM contract_rules WHERE mandate = ? AND creditor = ? AND iban = ? AND name = ? AND amount IS ?")
            .bind(&r.mandate)
            .bind(&r.creditor)
            .bind(&r.iban)
            .bind(&r.name)
            .bind(r.amount)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO contract_rules (contract_id, mandate, creditor, iban, name, amount) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(c)
            .bind(&r.mandate)
            .bind(&r.creditor)
            .bind(&r.iban)
            .bind(&r.name)
            .bind(r.amount)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(assign_all(&st.pool).await?))
}

// ---------------------------------------------------------------------------
// Verträge

async fn exists(st: &AppState, id: i64) -> AppResult<()> {
    let found: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM contracts WHERE id = ?)").bind(id).fetch_one(&st.pool).await?;
    found.then_some(()).ok_or_else(AppError::not_found)
}

pub async fn list(State(st): State<AppState>) -> AppResult<Json<Vec<Contract>>> {
    let rows: Vec<ContractRow> = sqlx::query_as("SELECT * FROM contracts ORDER BY name COLLATE NOCASE, id").fetch_all(&st.pool).await?;
    let mut rules: HashMap<i64, Vec<ContractRule>> = HashMap::new();
    for r in sqlx::query_as::<_, RuleRow>("SELECT * FROM contract_rules ORDER BY id").fetch_all(&st.pool).await? {
        let rule = ContractRule { id: r.id, mandate: r.mandate, creditor: r.creditor, iban: r.iban, name: r.name, amount: r.amount };
        rules.entry(r.contract_id).or_default().push(rule);
    }
    let mut documents: HashMap<i64, Vec<TodoDocument>> = HashMap::new();
    let docs: Vec<(i64, i64, String)> = sqlx::query_as(
        "SELECT c.contract_id, d.id, d.title FROM contract_documents c JOIN active_documents d ON d.id = c.document_id ORDER BY d.title COLLATE NOCASE",
    )
    .fetch_all(&st.pool)
    .await?;
    for (contract, id, title) in docs {
        documents.entry(contract).or_default().push(TodoDocument { id, title });
    }
    // Bei MAX(date) nimmt SQLite den Betrag aus derselben Zeile
    let sums: Vec<(i64, i64, i64, String, i64)> = sqlx::query_as(
        "SELECT contract_id, COUNT(*), IFNULL(SUM(CASE WHEN date > ? AND currency = 'EUR' THEN amount END), 0), MAX(date), amount \
         FROM bank_transactions WHERE contract_id IS NOT NULL AND NOT pending GROUP BY contract_id",
    )
    .bind(fmt_date(now() - 365 * 86400))
    .fetch_all(&st.pool)
    .await?;
    let sums: HashMap<i64, _> = sums.into_iter().map(|s| (s.0, s)).collect();
    let contracts = rows.into_iter().map(|c| {
        let s = sums.get(&c.id);
        Contract {
            id: c.id,
            documents: documents.remove(&c.id).unwrap_or_default(),
            rules: rules.remove(&c.id).unwrap_or_default(),
            bookings: s.map_or(0, |s| s.1),
            year_sum: s.map_or(0, |s| s.2),
            last_date: s.map(|s| s.3.clone()),
            last_amount: s.map(|s| s.4),
            data: ContractInput {
                name: c.name,
                partner: c.partner,
                number: c.number,
                start_date: c.start_date,
                end_date: c.end_date,
                cancel_by: c.cancel_by,
                amount: c.amount,
                months: c.months,
                note: c.note,
            },
        }
    });
    Ok(Json(contracts.collect()))
}

fn check(mut i: ContractInput) -> AppResult<ContractInput> {
    for s in [&mut i.name, &mut i.partner, &mut i.number, &mut i.note] {
        *s = s.trim().to_string();
    }
    if i.name.is_empty() {
        return Err(AppError::bad_request("Der Vertrag braucht einen Namen"));
    }
    for d in [&mut i.start_date, &mut i.end_date, &mut i.cancel_by] {
        *d = d.take().filter(|d| !d.is_empty());
        if d.as_deref().is_some_and(|d| !valid_date(d)) {
            return Err(AppError::bad_request("Ungültiges Datum"));
        }
    }
    if let (Some(a), Some(b)) = (&i.start_date, &i.end_date) {
        if a > b {
            return Err(AppError::bad_request("Das Ende liegt vor dem Beginn"));
        }
    }
    if !(0..=120).contains(&i.months) {
        return Err(AppError::bad_request("Ungültiger Zahlungsabstand"));
    }
    Ok(i)
}

/// `id`: vorhandenen ändern; liefert `None`, wenn es ihn nicht gibt
async fn save(st: &AppState, id: Option<i64>, i: ContractInput) -> AppResult<Option<i64>> {
    let sql = if id.is_some() {
        "UPDATE contracts SET name = ?1, partner = ?2, number = ?3, start_date = ?4, end_date = ?5, cancel_by = ?6, amount = ?7, months = ?8, note = ?9 \
         WHERE id = ?10 RETURNING id"
    } else {
        "INSERT INTO contracts (name, partner, number, start_date, end_date, cancel_by, amount, months, note, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) RETURNING id"
    };
    let i = check(i)?;
    let found = sqlx::query_scalar(sql)
        .bind(i.name)
        .bind(i.partner)
        .bind(i.number)
        .bind(i.start_date)
        .bind(i.end_date)
        .bind(i.cancel_by)
        .bind(i.amount)
        .bind(i.months)
        .bind(i.note)
        .bind(id.unwrap_or_else(now))
        .fetch_optional(&st.pool)
        .await?;
    // Nummer, Laufzeit und Betrag wirken auf die Erkennung
    assign_all(&st.pool).await?;
    Ok(found)
}

pub async fn create(State(st): State<AppState>, Json(i): Json<ContractInput>) -> AppResult<Json<i64>> {
    save(&st, None, i).await?.map(Json).ok_or_else(AppError::not_found)
}

pub async fn update(State(st): State<AppState>, Path(id): Path<i64>, Json(i): Json<ContractInput>) -> AppResult<StatusCode> {
    save(&st, Some(id), i).await?.map(|_| StatusCode::NO_CONTENT).ok_or_else(AppError::not_found)
}

/// Vertrag löschen; Dokumente und Buchungen bleiben
pub async fn delete(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    exists(&st, id).await?;
    let mut tx = st.pool.begin().await?;
    // Sonst gälten die Buchungen als „gehört zu keinem Vertrag“
    sqlx::query("UPDATE bank_transactions SET contract_id = NULL, contract_manual = 0 WHERE contract_id = ?").bind(id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM contracts WHERE id = ?").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    assign_all(&st.pool).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_rule(State(st): State<AppState>, Path((id, rule)): Path<(i64, i64)>) -> AppResult<StatusCode> {
    sqlx::query("DELETE FROM contract_rules WHERE id = ? AND contract_id = ?").bind(rule).bind(id).execute(&st.pool).await?;
    assign_all(&st.pool).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn add_document(State(st): State<AppState>, Path((id, doc)): Path<(i64, i64)>) -> AppResult<StatusCode> {
    exists(&st, id).await?;
    let found: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM active_documents WHERE id = ?)").bind(doc).fetch_one(&st.pool).await?;
    if !found {
        return Err(AppError::not_found());
    }
    sqlx::query("INSERT OR IGNORE INTO contract_documents (contract_id, document_id) VALUES (?, ?)").bind(id).bind(doc).execute(&st.pool).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove_document(State(st): State<AppState>, Path((id, doc)): Path<(i64, i64)>) -> AppResult<StatusCode> {
    sqlx::query("DELETE FROM contract_documents WHERE contract_id = ? AND document_id = ?").bind(id).bind(doc).execute(&st.pool).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bank;
    use crate::state::{cleanup_test_state, test_state};

    #[test]
    fn numbers_in_purpose() {
        for (text, number, hit) in [
            ("Beitrag Vertrag 123456 01/27", "123456", true),
            ("Vertrag123456", "123-456", true),
            ("VNR 12 34 56.", "123456", true),
            ("VNR 1234567", "123456", false),
            ("VNR 9123456", "123456", false),
            ("VNR 123 499 123456", "123456", true),
            ("kfz-ab 77123 Haus", "AB77123", true),
            ("Rechnung 1234", "1234", false),
            ("", "123456", false),
            ("egal", "", false),
        ] {
            assert_eq!(contains_number(text, number), hit, "{text} / {number}");
        }
    }

    fn booking(date: &str, amount: i64, name: &str, purpose: &str, mandate: &str) -> bank::Booking {
        bank::Booking {
            date: date.into(),
            amount,
            name: name.into(),
            purpose: purpose.into(),
            mandate: mandate.into(),
            creditor: if mandate.is_empty() { "" } else { "DE98ZZZ" }.into(),
            currency: "EUR".into(),
            ..Default::default()
        }
    }

    async fn contract(st: &AppState, name: &str, number: &str, amount: Option<i64>) -> i64 {
        let i = ContractInput { name: name.into(), number: number.into(), amount, months: 1, ..Default::default() };
        create(State(st.clone()), Json(i)).await.unwrap().0
    }

    /// Verwendungszweck → Vertrag
    async fn assigned(st: &AppState) -> HashMap<String, Option<i64>> {
        let v: Vec<(String, Option<i64>)> = sqlx::query_as("SELECT purpose, contract_id FROM bank_transactions").fetch_all(&st.pool).await.unwrap();
        v.into_iter().collect()
    }

    #[tokio::test]
    async fn recognises_bookings() {
        let (st, _rx) = test_state().await;
        sqlx::query("INSERT INTO bank_connections (id, secret_key, name, blz) VALUES (1, 'a', 'VB', '1')").execute(&st.pool).await.unwrap();
        let acc = bank::save_account(&st.pool, 1, &bank::Account { key: "x".into(), ..Default::default() }).await.unwrap();
        let today = fmt_date(now());
        let first = [
            booking("2020-01-01", -500, "R+V", "alt", "M1"),
            booking(&today, -500, "R+V", "neu", "M1"),
            booking(&today, -900, "R+V", "Unfall 77001122", "M1"),
            booking(&today, -7000, "Vermieter", "Miete", ""),
        ];
        bank::save_bookings(&st.pool, acc, &first, Some(&[booking(&today, -1, "R+V", "vorgemerkt", "M1")]), &today).await.unwrap();
        let id_of = |p: &'static str| {
            let pool = st.pool.clone();
            async move { sqlx::query_scalar::<_, i64>("SELECT id FROM bank_transactions WHERE purpose = ?").bind(p).fetch_one(&pool).await.unwrap() }
        };
        let assign = |id: i64, i: AssignInput| assign_booking(State(st.clone()), Path(id), Json(i));

        let haft = contract(&st, "Haftpflicht", "", None).await;
        let unfall = contract(&st, "Unfall", "7700 1122", None).await;
        // Die Vertragsnummer erkennt Büro sofort
        assert_eq!(assigned(&st).await["Unfall 77001122"], Some(unfall));

        // Einmal zuordnen: gleiches Mandat folgt, die genauere Vertragsnummer bleibt
        let neu = id_of("neu").await;
        let n = assign(neu, AssignInput { contract_id: Some(haft), remember: true, ..Default::default() }).await.unwrap().0;
        assert_eq!(n, 2);
        let a = assigned(&st).await;
        assert_eq!((a["alt"], a["neu"], a["vorgemerkt"], a["Unfall 77001122"], a["Miete"]), (Some(haft), Some(haft), Some(haft), Some(unfall), None));
        assert!(assign(id_of("vorgemerkt").await, Default::default()).await.is_err());

        // Künftige Buchungen beim Abruf
        bank::save_bookings(&st.pool, acc, &[booking(&today, -501, "R+V", "naechste", "M1"), booking(&today, -501, "X", "fremd", "M2")], None, &today).await.unwrap();
        let a = assigned(&st).await;
        assert_eq!((a["naechste"], a["fremd"]), (Some(haft), None));

        // „Kein Vertrag“ bleibt, bis die Zuordnung wieder automatisch ist
        let alt = id_of("alt").await;
        let _ = assign(alt, Default::default()).await.unwrap();
        assign_all(&st.pool).await.unwrap();
        assert_eq!(assigned(&st).await["alt"], None);
        let _ = assign(alt, AssignInput { automatic: true, ..Default::default() }).await.unwrap();
        assert_eq!(assigned(&st).await["alt"], Some(haft));

        // Summen: nur 12 Monate, letzte Buchung
        let l = list(State(st.clone())).await.unwrap().0;
        let h = l.iter().find(|c| c.id == haft).unwrap();
        assert_eq!((h.bookings, h.year_sum, h.last_date.as_deref(), h.rules.len()), (3, -1001, Some(today.as_str()), 1));
        assert_eq!((h.rules[0].mandate.as_str(), h.rules[0].creditor.as_str()), ("M1", "DE98ZZZ"));

        // Dieselben Merkmale an einen anderen Vertrag geben
        let _ = assign(neu, AssignInput { contract_id: Some(unfall), remember: true, ..Default::default() }).await.unwrap();
        assert_eq!(assigned(&st).await["alt"], Some(unfall));

        // Löschen gibt auch von Hand Zugeordnetes wieder frei
        delete(State(st.clone()), Path(unfall)).await.unwrap();
        let free: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bank_transactions WHERE contract_id IS NULL AND NOT contract_manual").fetch_one(&st.pool).await.unwrap();
        assert_eq!(free, 6);
        cleanup_test_state(&st);
    }

    #[test]
    fn ambiguous_matches() {
        let row = |id, amount, start: Option<&str>, end: Option<&str>| ContractRow {
            id,
            name: String::new(),
            partner: String::new(),
            number: String::new(),
            start_date: start.map(Into::into),
            end_date: end.map(Into::into),
            cancel_by: None,
            amount,
            months: 1,
            note: String::new(),
        };
        let b = Booking {
            id: 1,
            date: "2026-05-01".into(),
            amount: -100,
            name: "Stadtwerke  Nord".into(),
            iban: "DE1".into(),
            purpose: String::new(),
            mandate: String::new(),
            creditor: String::new(),
            contract_id: None,
        };
        let rule = |contract_id, same_amount| (contract_id, vec![RuleRow { contract_id, ..learn(&b, same_amount).unwrap() }]);
        let both: HashMap<_, _> = [rule(1, false), rule(2, false)].into();
        let find = |c: &[ContractRow], r: &HashMap<i64, Vec<RuleRow>>| super::find(c, r, &b);
        assert_eq!(find(&[row(1, None, None, None), row(2, None, None, None)], &both), None);
        assert_eq!(find(&[row(1, Some(-100), None, None), row(2, Some(-200), None, None)], &both), Some(1));
        assert_eq!(find(&[row(1, None, None, Some("2025-12-31")), row(2, None, Some("2026-01-01"), None)], &both), Some(2));
        // Regel mit Betrag ist genauer als dieselbe ohne
        assert_eq!(find(&[row(1, None, None, None), row(2, None, None, None)], &[rule(1, false), rule(2, true)].into()), Some(2));
        assert!(same_name("STADTWERKE NORD", &b.name));
        assert!(learn(&Booking { name: String::new(), iban: String::new(), ..b }, false).is_none());
    }

    #[tokio::test]
    async fn documents_and_checks() {
        let (st, _rx) = test_state().await;
        let doc: i64 = sqlx::query_scalar(
            "INSERT INTO documents (title, original_filename, mime, size, sha256, created_at, updated_at) VALUES ('Police', 'p.pdf', 'x', 1, 'x', 1, 1) RETURNING id",
        )
        .fetch_one(&st.pool)
        .await
        .unwrap();
        let c = contract(&st, " Strom ", "", None).await;
        add_document(State(st.clone()), Path((c, doc))).await.unwrap();
        assert!(add_document(State(st.clone()), Path((c, doc + 1))).await.is_err());
        assert!(add_document(State(st.clone()), Path((c + 1, doc))).await.is_err());
        let docs = || async { list(State(st.clone())).await.unwrap().0.remove(0) };
        assert_eq!((docs().await.data.name.as_str(), docs().await.documents.len()), ("Strom", 1));
        sqlx::query("UPDATE documents SET deleted_at = 1").execute(&st.pool).await.unwrap();
        assert!(docs().await.documents.is_empty(), "nicht im Papierkorb");

        let put = |id, i: ContractInput| update(State(st.clone()), Path(id), Json(i));
        let ok = ContractInput { name: "Gas".into(), start_date: Some("2026-01-01".into()), end_date: Some(String::new()), ..Default::default() };
        put(c, ok.clone()).await.unwrap();
        assert_eq!((docs().await.data.name.as_str(), docs().await.data.end_date), ("Gas", None));
        assert!(put(c + 1, ok.clone()).await.is_err());
        for bad in [
            ContractInput { name: " ".into(), ..ok.clone() },
            ContractInput { end_date: Some("2025-01-01".into()), ..ok.clone() },
            ContractInput { cancel_by: Some("morgen".into()), ..ok.clone() },
            ContractInput { months: -1, ..ok },
        ] {
            assert!(put(c, bad).await.is_err());
        }
        cleanup_test_state(&st);
    }
}
