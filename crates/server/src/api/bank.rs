// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Bankkonten: Zugänge, Abruf mit TAN und Umsätze (nur Verwalter, siehe `crate::bank`).

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use shared::{
    BankAccount, BankConnection, BankConnectionInput, BankInfo, BankOverview, BankRunInput, BankSettingsInput, BankTanInput,
    BankTransaction, BankTransactions,
};
use sqlx::{QueryBuilder, Sqlite};

use crate::bank::{self, Secret};
use crate::error::{AppError, AppResult};
use crate::fints;
use crate::history::{self, Kind};
use crate::state::AppState;

fn bad(e: anyhow::Error) -> AppError {
    AppError::bad_request(format!("{e:#}"))
}

fn trimmed(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Ist ein Zugang eingerichtet? (Eintrag „Konten“ in der Seitenleiste)
pub async fn configured(st: &AppState) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM bank_connections)").fetch_one(&st.pool).await.unwrap_or(false)
}

pub async fn overview(State(st): State<AppState>) -> AppResult<Json<BankOverview>> {
    let product_id = sqlx::query_scalar("SELECT product_id FROM bank_settings WHERE id = 1").fetch_one(&st.pool).await?;
    let secrets = bank::secrets(&st).await?;
    type Row = (i64, String, String, String, bool, bool, Option<i64>, Option<i64>, Option<String>, i64);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, secret_key, name, blz, auto <> 0, needs_user <> 0, last_run, last_success, last_error, last_new \
         FROM bank_connections ORDER BY name COLLATE NOCASE, id",
    )
    .fetch_all(&st.pool)
    .await?;
    let connections = rows
        .into_iter()
        .map(|(id, key, name, blz, auto, needs_user, last_run, last_success, last_error, last_new)| {
            let secret = secrets.get(&key).cloned().unwrap_or_default();
            let (tan_methods, tan_method, tan_medium) = secret.session.as_deref().map(fints::tan_methods).unwrap_or_default();
            BankConnection {
                id,
                name,
                blz,
                username: secret.username,
                has_pin: secret.pin.is_some(),
                auto,
                needs_user,
                last_run,
                last_success,
                last_error,
                last_new,
                tan_methods,
                tan_method,
                tan_medium,
                run: bank::current(id),
            }
        })
        .collect();
    type Acc = (i64, i64, String, String, String, String, String, Option<i64>, Option<String>, Option<i64>);
    let accounts: Vec<Acc> = sqlx::query_as(
        "SELECT id, connection_id, name, owner, iban, number, currency, balance, balance_date, available FROM bank_accounts ORDER BY connection_id, id",
    )
    .fetch_all(&st.pool)
    .await?;
    let accounts = accounts
        .into_iter()
        .map(|(id, connection_id, name, owner, iban, number, currency, balance, balance_date, available)| BankAccount {
            id,
            connection_id,
            name,
            owner,
            iban,
            number,
            currency,
            balance,
            balance_date,
            available,
        })
        .collect();
    Ok(Json(BankOverview { product_id, connections, accounts }))
}

pub async fn put_settings(State(st): State<AppState>, Json(i): Json<BankSettingsInput>) -> AppResult<StatusCode> {
    let id = i.product_id.trim();
    if id.len() > 25 || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(AppError::bad_request("Eine Produkt-ID besteht aus höchstens 25 Buchstaben und Ziffern"));
    }
    sqlx::query("UPDATE bank_settings SET product_id = ? WHERE id = 1").bind(id).execute(&st.pool).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct BankQuery {
    #[serde(default)]
    q: String,
}

/// Bank über Name, BLZ oder IBAN suchen
pub async fn banks(Query(q): Query<BankQuery>) -> Json<Vec<BankInfo>> {
    Json(fints::find_banks(&q.q))
}

pub async fn create(State(st): State<AppState>, Json(i): Json<BankConnectionInput>) -> AppResult<Json<i64>> {
    let username = trimmed(i.username).ok_or_else(|| AppError::bad_request("Der Anmeldename fehlt"))?;
    let blz = trimmed(i.blz).ok_or_else(|| AppError::bad_request("Bitte eine Bank wählen"))?;
    let found = fints::bank_name(&blz).ok_or_else(|| AppError::bad_request(format!("Zur Bankleitzahl {blz} ist kein FinTS-Zugang bekannt")))?;
    let key = hex::encode(rand::random::<[u8; 16]>());
    bank::update_secrets(&st, |s| {
        s.insert(key.clone(), Secret { username, ..Default::default() });
    })
    .await?;
    let id = sqlx::query_scalar("INSERT INTO bank_connections (secret_key, name, blz, auto) VALUES (?, ?, ?, ?) RETURNING id")
        .bind(&key)
        .bind(trimmed(i.name).unwrap_or(found))
        .bind(&blz)
        .bind(i.auto.unwrap_or(false))
        .fetch_one(&st.pool)
        .await?;
    history::event(&st.pool, Kind::Bank, &[id], "created", None).await;
    Ok(Json(id))
}

async fn secret_key(st: &AppState, id: i64) -> AppResult<String> {
    sqlx::query_scalar("SELECT secret_key FROM bank_connections WHERE id = ?").bind(id).fetch_optional(&st.pool).await?.ok_or_else(AppError::not_found)
}

fn check_idle(id: i64) -> AppResult<()> {
    match bank::current(id) {
        Some(_) => Err(AppError::new(StatusCode::CONFLICT, "Es läuft gerade ein Abruf")),
        None => Ok(()),
    }
}

pub async fn update(State(st): State<AppState>, Path(id): Path<i64>, Json(i): Json<BankConnectionInput>) -> AppResult<StatusCode> {
    let key = secret_key(&st, id).await?;
    // Ein laufender Abruf schriebe seinen Sitzungsstand darüber
    check_idle(id)?;
    let before = history::take(&st.pool, Kind::Bank, &[id]).await;
    if let Some(name) = trimmed(i.name) {
        sqlx::query("UPDATE bank_connections SET name = ? WHERE id = ?").bind(name).bind(id).execute(&st.pool).await?;
    }
    if let Some(auto) = i.auto {
        sqlx::query("UPDATE bank_connections SET auto = ? WHERE id = ?").bind(auto).bind(id).execute(&st.pool).await?;
    }
    before.record(&st.pool).await;
    let username = trimmed(i.username);
    // Steht alles nicht in der Datenbank, daher einzeln in den Verlauf
    let mut events = Vec::new();
    let mut result = Ok(());
    bank::update_secrets(&st, |s| {
        let s = s.entry(key).or_default();
        if let Some(u) = username.filter(|u| *u != s.username) {
            // Andere Person: PIN und Sitzung gelten nicht mehr
            *s = Secret { username: u, ..Default::default() };
            events.push("login");
        }
        if i.forget_pin && s.pin.take().is_some() {
            events.push("pin");
        }
        if i.tan_method.is_some() || i.tan_medium.is_some() {
            match s.session.as_deref().map(|x| fints::choose_tan(x, i.tan_method.as_deref(), i.tan_medium.as_deref())) {
                Some(Ok(new)) => {
                    s.session = Some(new);
                    events.push("tan");
                }
                Some(Err(e)) => result = Err(bad(e)),
                None => result = Err(AppError::bad_request("Die TAN-Verfahren sind erst nach der ersten Anmeldung bekannt")),
            }
        }
    })
    .await?;
    for e in events {
        history::event(&st.pool, Kind::Bank, &[id], e, None).await;
    }
    result.map(|_| StatusCode::NO_CONTENT)
}

/// Zugang samt Konten und Umsätzen löschen
pub async fn delete(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let key = secret_key(&st, id).await?;
    check_idle(id)?;
    bank::update_secrets(&st, |s| {
        s.remove(&key);
    })
    .await?;
    let before = history::take(&st.pool, Kind::Bank, &[id]).await;
    sqlx::query("DELETE FROM bank_connections WHERE id = ?").bind(id).execute(&st.pool).await?;
    before.record(&st.pool).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Abruf starten (läuft im Hintergrund, Stand über `GET /api/bank`)
pub async fn run(State(st): State<AppState>, Path(id): Path<i64>, Json(i): Json<BankRunInput>) -> AppResult<StatusCode> {
    check_idle(id)?;
    bank::start(&st, id, i, true).await.map_err(bad)?;
    Ok(StatusCode::ACCEPTED)
}

/// TAN eingeben bzw. Freigabe bestätigen
pub async fn tan(Path(id): Path<i64>, Json(i): Json<BankTanInput>) -> AppResult<StatusCode> {
    if bank::answer(id, i.tan.trim().to_string()) {
        Ok(StatusCode::ACCEPTED)
    } else {
        Err(AppError::new(StatusCode::CONFLICT, "Die Bank wartet gerade nicht auf eine TAN"))
    }
}

pub async fn cancel(Path(id): Path<i64>) -> AppResult<StatusCode> {
    if bank::cancel(id) {
        Ok(StatusCode::ACCEPTED)
    } else {
        Err(AppError::new(StatusCode::CONFLICT, "Es läuft kein Abruf"))
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct TransactionQuery {
    account: Option<i64>,
    /// Vertrag, 0 = noch keinem zugeordnet
    contract: Option<i64>,
    q: String,
    offset: i64,
    limit: Option<i64>,
}

/// Bedingungen: Konto und alle Wörter; ein Betrag (`12,50`) sucht nach der Höhe
fn conditions(qb: &mut QueryBuilder<'_, Sqlite>, q: &TransactionQuery) {
    qb.push(" FROM bank_transactions WHERE 1");
    if let Some(a) = q.account {
        qb.push(" AND account_id = ").push_bind(a);
    }
    match q.contract {
        Some(0) => drop(qb.push(" AND contract_id IS NULL AND NOT contract_manual")),
        Some(c) => drop(qb.push(" AND contract_id = ").push_bind(c)),
        None => {}
    }
    for word in q.q.split_whitespace() {
        qb.push(" AND (");
        if let Some(cents) = shared::parse_amount(word) {
            qb.push("ABS(amount) = ").push_bind(cents).push(" OR ");
        }
        // SQLite vergleicht Umlaute sonst nach Groß-/Kleinschreibung: beide Fassungen suchen
        let text = "(name || ' ' || purpose || ' ' || posting_text || ' ' || iban || ' ' || mandate || ' ' || creditor || ' ' || end_to_end)";
        let words = [word.to_string(), word.to_lowercase(), word.to_uppercase()];
        for (i, w) in words.into_iter().enumerate() {
            let w = w.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
            qb.push(if i > 0 { " OR " } else { "" }).push(text).push(" LIKE ").push_bind(format!("%{w}%")).push(" ESCAPE '\\'");
        }
        qb.push(")");
    }
}

pub async fn transactions(State(st): State<AppState>, Query(q): Query<TransactionQuery>) -> AppResult<Json<BankTransactions>> {
    let mut sums = QueryBuilder::new(
        "SELECT COUNT(*), IFNULL(SUM(CASE WHEN amount > 0 AND NOT pending AND currency = 'EUR' THEN amount END), 0), \
         IFNULL(SUM(CASE WHEN amount < 0 AND NOT pending AND currency = 'EUR' THEN amount END), 0)",
    );
    conditions(&mut sums, &q);
    let (total, income, expenses): (i64, i64, i64) = sums.build_query_as().fetch_one(&st.pool).await?;

    let mut rows = QueryBuilder::new("SELECT *");
    conditions(&mut rows, &q);
    rows.push(" ORDER BY pending DESC, date DESC, id DESC LIMIT ").push_bind(q.limit.unwrap_or(100).clamp(1, 500));
    rows.push(" OFFSET ").push_bind(q.offset.max(0));
    let rows = rows.build().fetch_all(&st.pool).await?;
    let items = rows.iter().map(transaction).collect::<sqlx::Result<Vec<_>>>()?;
    Ok(Json(BankTransactions { items, total, income, expenses }))
}

fn transaction(r: &sqlx::sqlite::SqliteRow) -> sqlx::Result<BankTransaction> {
    use sqlx::Row;
    Ok(BankTransaction {
        id: r.try_get("id")?,
        account_id: r.try_get("account_id")?,
        date: r.try_get("date")?,
        value_date: r.try_get("value_date")?,
        amount: r.try_get("amount")?,
        currency: r.try_get("currency")?,
        name: r.try_get("name")?,
        iban: r.try_get("iban")?,
        purpose: r.try_get("purpose")?,
        posting_text: r.try_get("posting_text")?,
        end_to_end: r.try_get("end_to_end")?,
        mandate: r.try_get("mandate")?,
        creditor: r.try_get("creditor")?,
        pending: r.try_get("pending")?,
        contract_id: r.try_get("contract_id")?,
        contract_manual: r.try_get("contract_manual")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{cleanup_test_state, test_state};

    #[tokio::test]
    async fn search_and_sums() {
        let (st, _rx) = test_state().await;
        sqlx::query("INSERT INTO bank_connections (id, secret_key, name, blz) VALUES (1, 'a', 'VB', '1')").execute(&st.pool).await.unwrap();
        let mut ids = Vec::new();
        for k in ["x", "y"] {
            ids.push(bank::save_account(&st.pool, 1, &bank::Account { key: k.into(), ..Default::default() }).await.unwrap());
        }
        let b = |date: &str, amount, name: &str, purpose: &str| bank::Booking {
            date: date.into(),
            amount,
            name: name.into(),
            purpose: purpose.into(),
            currency: "EUR".into(),
            ..Default::default()
        };
        let list = [b("2026-01-02", -4500, "R+V Versicherung", "Beitrag 100%"), b("2026-01-03", 200000, "MÜLLER GMBH", "Gehalt")];
        bank::save_bookings(&st.pool, ids[0], &list, Some(&[b("2026-01-04", -700, "Laden", "")]), "2026-01-04").await.unwrap();
        bank::save_bookings(&st.pool, ids[1], &[b("2026-01-01", -100, "R+V", "")], None, "2026-01-04").await.unwrap();

        let get = |account, q: &str| {
            let (st, q) = (st.clone(), q.to_string());
            async move { transactions(State(st), Query(TransactionQuery { account, q, ..Default::default() })).await.unwrap().0 }
        };
        let all = get(None, "").await;
        // Vorgemerktes steht vorn und zählt nicht in den Summen
        assert_eq!((all.total, all.income, all.expenses), (4, 200000, -4600));
        assert!(all.items[0].pending);
        assert_eq!(get(None, "r+v").await.total, 2);
        assert_eq!(get(Some(ids[0]), "r+v beitrag").await.total, 1);
        assert_eq!(get(None, "müller").await.total, 1);
        assert_eq!(get(None, "45,00").await.total, 1);
        assert_eq!(get(None, "%").await.total, 1);
        assert_eq!(get(None, "gibtsnicht").await.total, 0);
        cleanup_test_state(&st);
    }
}
