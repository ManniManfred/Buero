// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Bankkonten: Zugänge, Abruf und Ablage der Umsätze. Das Protokoll (FinTS)
//! steckt in [`crate::fints`]. Büro liest nur, Aufträge kann es nicht erteilen.
//!
//! Anmeldename, PIN (nur auf Wunsch) und Sitzungsstand stehen in `bank.json` im
//! Datenverzeichnis statt in der Datenbank: So bleiben sie aus den Backups heraus.
//!
//! Der tägliche Abruf fordert nie selbst eine Freigabe nach: Verlangt die Bank
//! eine TAN oder lehnt sie die PIN ab, ruht er, bis jemand von Hand abruft.
//! Mehrere Versuche mit falscher PIN würden den Zugang sperren.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use shared::{BankChallenge, BankRun};
use sqlx::SqlitePool;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

use crate::state::AppState;
use crate::util::{date_to_ts, fmt_date, now};

const SECRETS_FILE: &str = "bank.json";
/// Umsätze beim ersten Abruf (für ältere verlangen Banken oft eine weitere TAN)
const FIRST_DAYS: i64 = 90;
/// So viele Tage vor dem letzten Abruf noch einmal holen: Manches bucht die Bank nachträglich
const OVERLAP_DAYS: i64 = 14;
const DAY: i64 = 86400;
/// So lange auf TAN bzw. Freigabe warten
const TAN_WAIT: Duration = Duration::from_secs(300);

// ---------------------------------------------------------------------------
// Zugangsdaten

/// Bewusst ohne `Debug`
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Secret {
    pub username: String,
    pub pin: Option<String>,
    /// Sitzungsstand der FinTS-Bibliothek (System-ID, Bankparameter, TAN-Verfahren)
    pub session: Option<String>,
}

type Secrets = BTreeMap<String, Secret>;

static SECRETS_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn secrets(st: &AppState) -> Result<Secrets> {
    match tokio::fs::read(st.config.data_dir.join(SECRETS_FILE)).await {
        // Ohne Ursache: serde könnte Teile des Inhalts nennen
        Ok(b) => serde_json::from_slice(&b).map_err(|_| anyhow!("{SECRETS_FILE} ist nicht lesbar")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Secrets::new()),
        Err(e) => Err(e.into()),
    }
}

pub async fn update_secrets(st: &AppState, f: impl FnOnce(&mut Secrets)) -> Result<()> {
    let _guard = SECRETS_LOCK.lock().await;
    let mut s = secrets(st).await?;
    f(&mut s);
    let path = st.config.data_dir.join(SECRETS_FILE);
    let tmp = path.with_extension("json.tmp");
    let _ = tokio::fs::remove_file(&tmp).await;
    let mut o = tokio::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    o.mode(0o600);
    let mut file = o.open(&tmp).await?;
    file.write_all(&serde_json::to_vec_pretty(&s)?).await?;
    file.sync_all().await?;
    drop(file);
    tokio::fs::rename(&tmp, &path).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Laufende Abrufe

enum Input {
    /// TAN, leer bei bestätigter Freigabe
    Tan(String),
    Cancel,
}

struct Live {
    run: BankRun,
    input: mpsc::UnboundedSender<Input>,
}

static RUNS: Mutex<BTreeMap<i64, Live>> = Mutex::new(BTreeMap::new());

pub fn current(id: i64) -> Option<BankRun> {
    RUNS.lock().unwrap().get(&id).map(|l| l.run.clone())
}

fn send(id: i64, i: Input) -> bool {
    RUNS.lock().unwrap().get(&id).is_some_and(|l| l.input.send(i).is_ok())
}

/// `false`: Es wartet gerade keine TAN-Anfrage
pub fn answer(id: i64, tan: String) -> bool {
    current(id).is_some_and(|r| r.challenge.is_some()) && send(id, Input::Tan(tan))
}

pub fn cancel(id: i64) -> bool {
    send(id, Input::Cancel)
}

/// Warum ein Abruf endet
#[derive(Debug)]
pub enum Stop {
    Cancelled,
    /// Automatischer Abruf, aber die Bank will eine TAN oder Freigabe
    NeedsTan,
    /// Anmeldung abgelehnt: nicht von selbst wiederholen
    Login(String),
    Failed(String),
}

impl<E: Into<anyhow::Error>> From<E> for Stop {
    fn from(e: E) -> Self {
        Stop::Failed(format!("{:#}", e.into()))
    }
}

/// Verbindung des laufenden Abrufs zur Oberfläche
pub struct Session {
    id: i64,
    /// Jemand sitzt davor und kann eine TAN eingeben
    pub interactive: bool,
    input: mpsc::UnboundedReceiver<Input>,
}

impl Session {
    fn start(id: i64, interactive: bool) -> Result<Session> {
        let mut runs = RUNS.lock().unwrap();
        if runs.contains_key(&id) {
            bail!("Abruf läuft bereits");
        }
        let (tx, rx) = mpsc::unbounded_channel();
        runs.insert(id, Live { run: BankRun { phase: "Anmelden".into(), challenge: None }, input: tx });
        Ok(Session { id, interactive, input: rx })
    }

    fn set(&self, f: impl FnOnce(&mut BankRun)) {
        if let Some(l) = RUNS.lock().unwrap().get_mut(&self.id) {
            f(&mut l.run);
        }
    }

    pub fn phase(&self, p: impl Into<String>) {
        self.set(|r| r.phase = p.into());
    }

    /// Abbruch prüfen, wo gerade nicht gewartet wird
    pub fn check(&mut self) -> Result<(), Stop> {
        while let Ok(i) = self.input.try_recv() {
            if matches!(i, Input::Cancel) {
                return Err(Stop::Cancelled);
            }
        }
        Ok(())
    }

    /// Frage der Bank zeigen und auf die Eingabe warten. Mit `poll` endet das Warten
    /// auch nach dieser Zeit (dann `None`): Freigabe bei der Bank abfragen.
    pub async fn ask(&mut self, c: BankChallenge, poll: Option<Duration>) -> Result<Option<String>, Stop> {
        if !self.interactive {
            return Err(Stop::NeedsTan);
        }
        self.set(|r| r.challenge = Some(c));
        let got = tokio::time::timeout(poll.unwrap_or(TAN_WAIT), self.input.recv()).await;
        match got {
            Ok(Some(Input::Tan(t))) => {
                self.set(|r| r.challenge = None);
                Ok(Some(t))
            }
            Ok(_) => Err(Stop::Cancelled),
            Err(_) if poll.is_some() => Ok(None),
            Err(_) => Err(Stop::Failed("Keine TAN eingegeben – bitte erneut abrufen".into())),
        }
    }

    /// Freigabe ist da
    pub fn answered(&self) {
        self.set(|r| r.challenge = None);
    }

    /// So lange wartet Büro insgesamt auf eine Freigabe in der App
    pub fn patience() -> Duration {
        TAN_WAIT
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        RUNS.lock().unwrap().remove(&self.id);
    }
}

// ---------------------------------------------------------------------------
// Ablage

/// Konto mit Stand, wie die Bank es meldet
#[derive(Debug, Clone, Default)]
pub struct Account {
    pub key: String,
    pub name: String,
    pub owner: String,
    pub iban: String,
    pub number: String,
    pub currency: String,
}

#[derive(Debug, Clone, Default)]
pub struct Balance {
    pub amount: i64,
    pub date: Option<String>,
    pub available: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Booking {
    pub date: String,
    pub value_date: Option<String>,
    pub amount: i64,
    pub currency: String,
    pub name: String,
    pub iban: String,
    pub purpose: String,
    pub posting_text: String,
    pub end_to_end: String,
    pub mandate: String,
    pub creditor: String,
}

pub async fn save_account(pool: &SqlitePool, connection: i64, a: &Account) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "INSERT INTO bank_accounts (connection_id, account_key, name, owner, iban, number, currency) VALUES (?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (connection_id, account_key) DO UPDATE SET name = excluded.name, owner = excluded.owner, \
         iban = excluded.iban, number = excluded.number, currency = excluded.currency RETURNING id",
    )
    .bind(connection)
    .bind(&a.key)
    .bind(&a.name)
    .bind(&a.owner)
    .bind(&a.iban)
    .bind(&a.number)
    .bind(&a.currency)
    .fetch_one(pool)
    .await?)
}

pub async fn save_balance(pool: &SqlitePool, account: i64, b: &Balance) -> Result<()> {
    sqlx::query("UPDATE bank_accounts SET balance = ?, balance_date = ?, available = ? WHERE id = ?")
        .bind(b.amount)
        .bind(&b.date)
        .bind(b.available)
        .bind(account)
        .execute(pool)
        .await?;
    Ok(())
}

/// Erster Tag, ab dem Umsätze zu holen sind
pub async fn fetch_from(pool: &SqlitePool, account: i64, days: Option<i64>, today: &str) -> Result<String> {
    let today = date_to_ts(today).context("Datum")?;
    let wanted = days.map(|d| today - d.clamp(1, 3650) * DAY);
    let last: Option<String> = sqlx::query_scalar("SELECT fetched_to FROM bank_accounts WHERE id = ?").bind(account).fetch_one(pool).await?;
    let next = last.as_deref().and_then(date_to_ts).map(|t| t - OVERLAP_DAYS * DAY);
    Ok(fmt_date(match (wanted, next) {
        // Nie später als nötig, sonst bliebe zum letzten Abruf eine Lücke, die niemand bemerkt
        (Some(w), Some(n)) => w.min(n),
        (Some(t), None) | (None, Some(t)) => t,
        (None, None) => today - FIRST_DAYS * DAY,
    }))
}

fn squash(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Umsätze eines Zeitraums ablegen; liefert die Zahl der neuen. `pending`: `None` =
/// die Bank sagt nichts über Vorgemerktes.
///
/// Banken geben Buchungen keine verlässliche Nummer und ändern Texte im Nachhinein.
/// Deshalb zählt je Tag und Betrag nur die Anzahl: Liefert die Bank mehr, als schon
/// da sind, kommen die fehlenden dazu – zuerst die, deren Text noch nicht vorliegt.
pub async fn save_bookings(pool: &SqlitePool, account: i64, booked: &[Booking], pending: Option<&[Booking]>, to: &str) -> Result<i64> {
    let mut tx = pool.begin().await?;
    let mut groups: BTreeMap<(&str, i64), Vec<&Booking>> = BTreeMap::new();
    for b in booked {
        groups.entry((&b.date, b.amount)).or_default().push(b);
    }
    let mut new: Vec<&Booking> = Vec::new();
    for ((date, amount), list) in groups {
        let old: Vec<(String, String)> =
            sqlx::query_as("SELECT name, purpose FROM bank_transactions WHERE account_id = ? AND date = ? AND amount = ? AND NOT pending")
                .bind(account)
                .bind(date)
                .bind(amount)
                .fetch_all(&mut *tx)
                .await?;
        let missing = list.len().saturating_sub(old.len());
        let mut known: HashMap<String, usize> = HashMap::new();
        for (n, p) in &old {
            *known.entry(squash(&format!("{n}{p}"))).or_default() += 1;
        }
        let (mut unknown, mut rest) = (Vec::new(), Vec::new());
        for b in list {
            match known.get_mut(&squash(&format!("{}{}", b.name, b.purpose))) {
                Some(n) if *n > 0 => {
                    *n -= 1;
                    rest.push(b);
                }
                _ => unknown.push(b),
            }
        }
        unknown.append(&mut rest);
        new.extend(unknown.into_iter().take(missing));
    }
    let count = new.len() as i64;
    let mut rows: Vec<(&Booking, bool)> = new.into_iter().map(|b| (b, false)).collect();
    if let Some(p) = pending {
        rows.extend(p.iter().map(|b| (b, true)));
    }
    // Vorgemerktes gilt nur bis zum nächsten Abruf, sonst stünde es nach dem Buchen doppelt da
    sqlx::query("DELETE FROM bank_transactions WHERE account_id = ? AND pending").bind(account).execute(&mut *tx).await?;
    for (b, pending) in rows {
        sqlx::query(
            "INSERT INTO bank_transactions (account_id, date, value_date, amount, currency, name, iban, purpose, posting_text, \
             end_to_end, mandate, creditor, pending) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(account)
        .bind(&b.date)
        .bind(&b.value_date)
        .bind(b.amount)
        .bind(&b.currency)
        .bind(&b.name)
        .bind(&b.iban)
        .bind(&b.purpose)
        .bind(&b.posting_text)
        .bind(&b.end_to_end)
        .bind(&b.mandate)
        .bind(&b.creditor)
        .bind(pending)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("UPDATE bank_accounts SET fetched_to = MAX(IFNULL(fetched_to, ''), ?) WHERE id = ?").bind(to).bind(account).execute(&mut *tx).await?;
    tx.commit().await?;
    crate::api::contracts::assign_all(pool).await?;
    Ok(count)
}

// ---------------------------------------------------------------------------
// Abruf

/// Was ein Abruf braucht
pub struct Job {
    pub connection: i64,
    pub secret_key: String,
    pub blz: String,
    pub product_id: String,
    pub username: String,
    pub pin: String,
    pub session: Option<String>,
    pub days: Option<i64>,
}

/// Abruf vorbereiten und im Hintergrund starten; Fehler in den Angaben kommen sofort
pub async fn start(st: &AppState, id: i64, input: shared::BankRunInput, interactive: bool) -> Result<()> {
    let session = Session::start(id, interactive)?;
    let (secret_key, blz, name): (String, String, String) = sqlx::query_as("SELECT secret_key, blz, name FROM bank_connections WHERE id = ?")
        .bind(id)
        .fetch_optional(&st.pool)
        .await?
        .context("Zugang nicht gefunden")?;
    let product_id: String = sqlx::query_scalar("SELECT product_id FROM bank_settings WHERE id = 1").fetch_one(&st.pool).await?;
    if product_id.is_empty() {
        bail!("Es fehlt die Produkt-ID der Deutschen Kreditwirtschaft (Einstellungen → Bankkonten)");
    }
    let secret = secrets(st).await?.remove(&secret_key).unwrap_or_default();
    if secret.username.is_empty() {
        bail!("Der Anmeldename fehlt – bitte den Zugang bearbeiten");
    }
    let typed = input.pin.filter(|p| !p.is_empty());
    // Ist schon eine gespeichert, ersetzt die neue sie: Mit der alten scheiterte der tägliche Abruf
    let save_pin = typed.is_some() && (input.save_pin || secret.pin.is_some());
    let pin = typed.or(secret.pin).context("Bitte die PIN eingeben")?;
    let job = Job {
        connection: id,
        secret_key: secret_key.clone(),
        blz,
        product_id,
        username: secret.username,
        pin: pin.clone(),
        session: secret.session,
        days: input.days,
    };
    // Schon vorher vermerken: Nach einem Absturz mittendrin meldete sich der tägliche Abruf
    // sonst alle zehn Minuten neu bei der Bank an
    sqlx::query("UPDATE bank_connections SET last_run = ?, last_error = 'Abruf wurde unterbrochen' WHERE id = ?")
        .bind(now())
        .bind(id)
        .execute(&st.pool)
        .await?;
    let st = st.clone();
    // Der Abruf läuft weiter, wenn die Anfrage beantwortet ist
    let actor = crate::history::actor();
    tokio::spawn(crate::history::act_as(actor, async move {
        let _task = crate::tasks::start("bank", format!("Bank: {name}"), "Umsätze abrufen", None);
        let mut session = session;
        let mut new = 0;
        let result = crate::fints::fetch(&st, job, &mut session, &mut new).await;
        if let Err(e) = finish(&st, id, &secret_key, result, new, save_pin.then_some(pin)).await {
            tracing::error!("Bankabruf {id}: Ergebnis nicht gespeichert: {e:#}");
        }
    }));
    Ok(())
}

async fn finish(st: &AppState, id: i64, secret_key: &str, result: Result<(), Stop>, new: i64, save_pin: Option<String>) -> Result<()> {
    let login_failed = matches!(result, Err(Stop::Login(_)));
    if login_failed || (result.is_ok() && save_pin.is_some()) {
        // Eine abgelehnte PIN nicht behalten: Weitere Versuche könnten den Zugang sperren
        // Gespeichert (`Some(true)`) oder gelöscht?
        let mut changed = None;
        update_secrets(st, |s| {
            if let Some(x) = s.get_mut(secret_key) {
                let new = save_pin.filter(|_| !login_failed);
                changed = (new != x.pin).then_some(new.is_some());
                x.pin = new;
            }
        })
        .await?;
        if let Some(saved) = changed {
            crate::history::event(&st.pool, crate::history::Kind::Bank, &[id], "pin", saved.then_some("")).await;
        }
    }
    let ok = result.is_ok();
    // needs_user: `None` = unverändert
    let (error, needs_user) = match result {
        Ok(()) => (None, Some(false)),
        Err(Stop::Cancelled) => (Some("Abgebrochen".to_string()), None),
        Err(Stop::NeedsTan) => (Some("Die Bank verlangt eine Freigabe – bitte einmal selbst abrufen".to_string()), Some(true)),
        Err(Stop::Login(e)) => (Some(e), Some(true)),
        Err(Stop::Failed(e)) => (Some(e), None),
    };
    if let Some(e) = &error {
        tracing::warn!("Bankabruf {id}: {e}");
    }
    let t = now();
    sqlx::query(
        "UPDATE bank_connections SET last_run = ?, last_success = CASE WHEN ? THEN ? ELSE last_success END, \
         last_error = ?, last_new = CASE WHEN ? THEN ? ELSE last_new END, needs_user = COALESCE(?, needs_user) WHERE id = ?",
    )
    .bind(t)
    .bind(ok)
    .bind(t)
    .bind(error)
    .bind(ok)
    .bind(new)
    .bind(needs_user)
    .bind(id)
    .execute(&st.pool)
    .await?;
    Ok(())
}

/// Zugänge, die heute noch automatisch abzurufen sind
async fn due(st: &AppState, t: i64) -> Result<Vec<i64>> {
    // Nicht nachts: Viele Banken warten dann ihre Systeme (4 Uhr UTC = 5 bzw. 6 Uhr)
    if t % DAY < 4 * 3600 {
        return Ok(Vec::new());
    }
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, secret_key FROM bank_connections WHERE auto AND NOT needs_user AND IFNULL(last_run, 0) < ? ORDER BY id")
            .bind(t - t % DAY)
            .fetch_all(&st.pool)
            .await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let secrets = secrets(st).await?;
    Ok(rows.into_iter().filter(|(_, k)| secrets.get(k).is_some_and(|s| s.pin.is_some())).map(|(id, _)| id).collect())
}

pub fn spawn(st: AppState) {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = st.restart.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(600)) => {}
            }
            match due(&st, now()).await {
                Ok(ids) => {
                    for id in ids {
                        if let Err(e) = start(&st, id, Default::default(), false).await {
                            tracing::warn!("Bankabruf {id}: {e:#}");
                        }
                    }
                }
                Err(e) => tracing::warn!("Bankabruf: {e:#}"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{cleanup_test_state, test_state};

    async fn connection(st: &AppState, key: &str) -> i64 {
        sqlx::query_scalar("INSERT INTO bank_connections (secret_key, name, blz, auto) VALUES (?, 'Volksbank', '10090000', 1) RETURNING id")
            .bind(key)
            .fetch_one(&st.pool)
            .await
            .unwrap()
    }

    fn booking(date: &str, amount: i64, purpose: &str) -> Booking {
        Booking { date: date.into(), amount, purpose: purpose.into(), currency: "EUR".into(), ..Default::default() }
    }

    async fn stored(st: &AppState) -> Vec<(String, bool)> {
        sqlx::query_as("SELECT purpose, pending FROM bank_transactions ORDER BY id").fetch_all(&st.pool).await.unwrap()
    }

    #[tokio::test]
    async fn bookings_are_stored_once() {
        let (st, _rx) = test_state().await;
        let c = connection(&st, "a").await;
        let a = save_account(&st.pool, c, &Account { key: "k".into(), ..Default::default() }).await.unwrap();
        assert_eq!(save_account(&st.pool, c, &Account { key: "k".into(), name: "Giro".into(), ..Default::default() }).await.unwrap(), a);

        // Zwei gleiche Buchungen am selben Tag sind zwei Buchungen
        let first = [booking("2026-12-01", -500, "Kaffee"), booking("2026-12-01", -500, "Kaffee"), booking("2026-12-01", 100, "Zins")];
        let pending = [booking("2026-12-02", -900, "Tanken")];
        assert_eq!(save_bookings(&st.pool, a, &first, Some(&pending), "2026-12-02").await.unwrap(), 3);
        assert_eq!(save_bookings(&st.pool, a, &first, Some(&pending), "2026-12-02").await.unwrap(), 0);
        assert_eq!(stored(&st).await.len(), 4);

        // Vorgemerktes wird gebucht, ein Text ändert sich, eine gleich hohe Buchung kommt dazu
        let second = [
            booking("2026-12-01", -500, "KAFFEE"),
            booking("2026-12-01", -500, "Kaffee"),
            booking("2026-12-01", -500, "Brot"),
            booking("2026-12-01", 100, "Zinsen Nov"),
            booking("2026-12-02", -900, "Tanken"),
        ];
        assert_eq!(save_bookings(&st.pool, a, &second, None, "2026-12-03").await.unwrap(), 2);
        let texts: Vec<_> = stored(&st).await;
        assert_eq!(texts.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["Kaffee", "Kaffee", "Zins", "Brot", "Tanken"]);
        assert!(texts.iter().all(|t| !t.1));

        // Nächster Abruf überlappt, ein älterer Zeitraum setzt den Stand nicht zurück
        assert_eq!(fetch_from(&st.pool, a, None, "2026-12-20").await.unwrap(), "2026-11-19");
        save_bookings(&st.pool, a, &[], None, "2026-11-01").await.unwrap();
        assert_eq!(fetch_from(&st.pool, a, None, "2026-12-20").await.unwrap(), "2026-11-19");
        assert_eq!(fetch_from(&st.pool, a, Some(90), "2026-12-20").await.unwrap(), "2026-09-21");
        // Lange nicht abgerufen: 90 Tage ließen eine Lücke
        assert_eq!(fetch_from(&st.pool, a, Some(90), "2027-06-01").await.unwrap(), "2026-11-19");
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn rejected_pin_is_forgotten_and_stops_automatic_runs() {
        let (st, _rx) = test_state().await;
        let c = connection(&st, "a").await;
        let noon = (now() / DAY) * DAY + 12 * 3600;
        assert!(due(&st, noon).await.unwrap().is_empty(), "ohne PIN kein automatischer Abruf");
        update_secrets(&st, |s| {
            s.insert("a".into(), Secret { username: "u".into(), pin: Some("1234".into()), session: None });
        })
        .await
        .unwrap();
        assert_eq!(due(&st, noon).await.unwrap(), [c]);
        assert!(due(&st, noon - 11 * 3600).await.unwrap().is_empty(), "nachts nicht");

        finish(&st, c, "a", Err(Stop::Login("PIN falsch".into())), 0, None).await.unwrap();
        let s = secrets(&st).await.unwrap().remove("a").unwrap();
        assert!(s.pin.is_none() && s.username == "u");
        assert!(due(&st, noon + DAY).await.unwrap().is_empty());

        // Neue PIN erst nach erfolgreicher Anmeldung merken
        finish(&st, c, "a", Err(Stop::Cancelled), 0, Some("5678".into())).await.unwrap();
        assert!(secrets(&st).await.unwrap()["a"].pin.is_none());
        finish(&st, c, "a", Ok(()), 3, Some("5678".into())).await.unwrap();
        assert_eq!(secrets(&st).await.unwrap()["a"].pin.as_deref(), Some("5678"));
        assert_eq!(due(&st, noon + DAY).await.unwrap(), [c]);
        // Verlangt die Bank eine Freigabe, ruht der Abruf, die PIN bleibt
        finish(&st, c, "a", Err(Stop::NeedsTan), 0, None).await.unwrap();
        assert!(due(&st, noon + DAY).await.unwrap().is_empty());
        assert!(secrets(&st).await.unwrap()["a"].pin.is_some());

        // Beginnt ein Abruf, ist er für heute vermerkt, auch wenn er nie endet (unbekannte Bank, sonst ginge es ins Netz)
        sqlx::query("UPDATE bank_connections SET needs_user = 0, last_run = NULL, blz = '0'").execute(&st.pool).await.unwrap();
        sqlx::query("UPDATE bank_settings SET product_id = 'TEST'").execute(&st.pool).await.unwrap();
        start(&st, c, Default::default(), false).await.unwrap();
        assert!(sqlx::query_scalar::<_, Option<i64>>("SELECT last_run FROM bank_connections").fetch_one(&st.pool).await.unwrap().is_some());
        while current(c).is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(st.config.data_dir.join(SECRETS_FILE)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn tan_dialog() {
        let mut s = Session::start(-1, true).unwrap();
        assert!(Session::start(-1, true).is_err());
        assert!(!answer(-1, "1".into()), "ohne Anfrage keine TAN annehmen");
        assert!(s.ask(Default::default(), Some(Duration::from_millis(1))).await.unwrap().is_none());
        assert!(answer(-1, "123456".into()));
        assert_eq!(s.ask(Default::default(), None).await.unwrap().as_deref(), Some("123456"));
        assert!(cancel(-1));
        assert!(matches!(s.check(), Err(Stop::Cancelled)));
        drop(s);
        assert!(current(-1).is_none() && !cancel(-1));
        let mut auto = Session::start(-1, false).unwrap();
        assert!(matches!(auto.ask(Default::default(), None).await, Err(Stop::NeedsTan)));
    }
}
