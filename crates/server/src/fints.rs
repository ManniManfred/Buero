// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Verbindung zur Bank über FinTS (Bibliothek `fints-client`): Anmeldung mit
//! TAN bzw. Freigabe, Kontostände und Umsätze. Aufträge erteilt Büro nicht.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use fints_client::jiff::civil::Date;
use fints_client::jiff::Timestamp;
use fints_client::jobs::{self, AccountInfo, BankClient, Credentials, Dialog, JobKind, JobValue, Phase, Range, Step, TanChallenge, TanKind};
use fints_client::{
    bank_by_blz, BankConfig, Category, Currency, FinTSError, Pin, ProductId, SecurityFunction, SessionState, TanMedia, TanMediumName, Transaction, UserId,
};
use shared::{BankChallenge, BankInfo, BankTanMethod};

use crate::bank::{self, Account, Balance, Booking, Job, Session, Stop};
use crate::state::AppState;
use crate::util::{fmt_date, now};

const MAX_HITS: usize = 20;

/// Betrag in Hundertsteln
macro_rules! to_cents {
    ($v:expr) => {
        Currency::new("EUR").to_minor($v.round_dp(2))
    };
}

fn config(blz: &str) -> Option<BankConfig> {
    // Lokale Testbank von fints-client, siehe Test `testbank`
    #[cfg(test)]
    if let Some(port) = blz.strip_prefix("test:") {
        return Some(BankConfig::new("Testbank", "12345678", "TESTDEFFXXX", format!("http://127.0.0.1:{port}/fints")));
    }
    bank_by_blz(blz)
}

/// Banken zu Name, BLZ oder deutscher IBAN
pub fn find_banks(query: &str) -> Vec<BankInfo> {
    let compact: String = query.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_uppercase();
    let blz = match compact.strip_prefix("DE") {
        Some(r) if r.len() >= 10 && r.bytes().all(|b| b.is_ascii_digit()) => r[2..10].to_string(),
        _ => compact.clone(),
    };
    let by_blz = !blz.is_empty() && blz.bytes().all(|b| b.is_ascii_digit());
    let query = query.to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<BankInfo> = fints_client::all_banks()
        .into_iter()
        .map(|b| BankInfo { blz: b.blz.as_str().to_string(), name: b.name.to_string() })
        .filter(|b| if by_blz { b.blz.starts_with(&blz) } else { let n = b.name.to_lowercase(); words.iter().all(|w| n.contains(w)) })
        .collect();
    hits.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.blz.cmp(&b.blz)));
    hits.truncate(MAX_HITS);
    hits
}

pub fn bank_name(blz: &str) -> Option<String> {
    bank_by_blz(blz).map(|b| b.name.to_string())
}

/// Erlaubte TAN-Verfahren, gewähltes Verfahren und Gerät aus dem Sitzungsstand
pub fn tan_methods(session: &str) -> (Vec<BankTanMethod>, String, String) {
    let Ok(s) = SessionState::from_json(session) else { return Default::default() };
    let methods = s
        .tan_methods()
        .into_iter()
        .filter(|m| s.allowed_security_functions.contains(&m.security_function))
        .map(|m| BankTanMethod { id: m.security_function.to_string(), name: m.name, needs_medium: m.needs_tan_medium })
        .collect();
    let text = |v: Option<String>| v.unwrap_or_default();
    (methods, text(s.tan_method.as_ref().map(|m| m.to_string())), text(s.tan_medium.as_ref().map(|m| m.as_str().to_string())))
}

pub fn choose_tan(session: &str, method: Option<&str>, medium: Option<&str>) -> Result<String> {
    let mut s = SessionState::from_json(session)?;
    if let Some(m) = method {
        s = s.with_tan_method(&SecurityFunction::new(m));
    }
    if let Some(m) = medium {
        s.tan_medium = Some(m.trim()).filter(|m| !m.is_empty()).map(TanMediumName::new);
    }
    Ok(s.to_json()?)
}

fn stop(e: FinTSError) -> Stop {
    let text = match &e {
        FinTSError::Timeout => "Die Bank hat nicht rechtzeitig geantwortet".to_string(),
        FinTSError::Transport { .. } => format!("Bank nicht erreichbar: {e}"),
        FinTSError::DecoupledMaxPolls(_) => "Die Freigabe kam nicht rechtzeitig – bitte erneut abrufen".to_string(),
        _ => e.to_string(),
    };
    match e.kind() {
        Category::Credentials(_) => Stop::Login(format!("Die Bank hat die Anmeldung abgelehnt (PIN falsch oder Zugang gesperrt): {text}")),
        Category::AuthenticationRefused => Stop::Login(format!("Die Bank hat die Anmeldung abgelehnt: {text}")),
        _ => Stop::Failed(text),
    }
}

/// Banken dürfen im Text einfache HTML-Auszeichnungen schicken
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let Some(end) = rest[i..].find('>') else {
            rest = &rest[i..];
            break;
        };
        let tag = rest[i + 1..i + end].trim_matches('/').trim().to_lowercase();
        if matches!(tag.as_str(), "br" | "p" | "li") && !out.ends_with('\n') {
            out.push('\n');
        }
        rest = &rest[i + end + 1..];
    }
    out.push_str(rest);
    out.trim().to_string()
}

fn show(c: &TanChallenge) -> BankChallenge {
    let mut out = BankChallenge {
        text: if c.challenge_markup { plain(c.challenge.as_str()) } else { c.challenge.as_str().to_string() },
        rejected: c.rejected.as_ref().map(|r| format!("Die Bank hat die TAN abgelehnt: {}", r.code.text)),
        ..Default::default()
    };
    match &c.kind {
        TanKind::Typed { media } => {
            out.typed = true;
            match media {
                Some(TanMedia::Image { mime_type, data }) if matches!(mime_type.as_str(), "image/png" | "image/jpeg" | "image/gif") => {
                    out.image = Some(format!("data:{mime_type};base64,{}", BASE64.encode(data)));
                }
                Some(TanMedia::Flicker(_)) => out.text.push_str("\nDen Flickercode kann Büro nicht anzeigen – bitte die manuelle Eingabe am TAN-Generator nutzen."),
                _ => {}
            }
        }
        TanKind::Decoupled { auto_polling_allowed, .. } => out.confirm = *auto_polling_allowed == Some(false),
    }
    out
}

/// Schritt zu Ende bringen: TAN erfragen bzw. auf die Freigabe warten.
/// (Anfragen an die Bank werden nie mittendrin abgebrochen, nur das Warten dazwischen.)
async fn complete<T: JobValue>(dialog: &mut Dialog, mut step: Step<T>, s: &mut Session) -> Result<T, Stop> {
    let started = Instant::now();
    loop {
        let (challenge, resume) = match step {
            Step::Done(done) => {
                s.answered();
                return Ok(done.value);
            }
            Step::NeedTan(c, r) => (c, r),
            // Gibt es nur bei Überweisungen
            Step::NeedVopConfirmation(_, r) | Step::VopPending(_, r) => {
                let _ = dialog.cancel(r);
                return Err(Stop::Failed("Unerwartete Rückfrage der Bank".into()));
            }
        };
        let shown = show(&challenge);
        let left = || challenge.not_before.and_then(|t| Duration::try_from(t.duration_since(Timestamp::now())).ok());
        let (typed, confirm) = (shown.typed, shown.confirm);
        let answer = if !typed && started.elapsed() > Session::patience() {
            Err(Stop::Failed("Die Freigabe kam nicht rechtzeitig – bitte erneut abrufen".into()))
        } else {
            let poll = (!typed && !confirm).then(|| if challenge.not_before.is_some() { left().unwrap_or_default() } else { Duration::from_secs(5) });
            s.ask(shown, poll).await
        };
        let tan = match answer {
            Ok(t) => t.unwrap_or_default(),
            Err(e) => {
                let _ = dialog.cancel(resume);
                return Err(e);
            }
        };
        step = if typed {
            dialog.submit_tan(resume, &tan).await
        } else {
            // Früher nachzufragen, weist die Bank zurück
            if let Some(d) = left() {
                tokio::time::sleep(d).await;
            }
            dialog.poll(resume).await
        }
        .map_err(stop)?;
    }
}

async fn store(st: &AppState, key: &str, state: &SessionState) -> Result<()> {
    let json = state.to_json()?;
    bank::update_secrets(st, |s| {
        // Inzwischen gelöschte Zugänge nicht wieder anlegen
        if let Some(x) = s.get_mut(key) {
            // Die Bank kann den Anmeldenamen ändern
            if state.previous_user_id.as_ref().is_some_and(|u| u.as_str() == x.username) {
                x.username = state.user_id.as_str().to_string();
            }
            x.session = Some(json);
        }
    })
    .await
}

pub async fn fetch(st: &AppState, job: Job, s: &mut Session, new: &mut i64) -> Result<(), Stop> {
    let config = config(&job.blz).context("Zu dieser Bankleitzahl ist kein FinTS-Zugang bekannt")?;
    let user = UserId::new(job.username.as_str());
    // Ein Stand aus einer anderen Fassung der Bibliothek zählt nicht: neu anmelden
    let state = job.session.as_deref().and_then(|x| SessionState::from_json(x).ok()).unwrap_or_else(|| SessionState::new(&config.blz, &user));
    let client = BankClient::new(config, ProductId::new(job.product_id.as_str()));
    let creds = Credentials::new(user, Pin::new(job.pin.as_str()));

    let (mut dialog, step) = jobs::open(&client, &creds, &state).await.map_err(stop)?;
    // Schon jetzt merken: Nach einem Abbruch lässt sich so ein anderes TAN-Verfahren wählen
    store(st, &job.secret_key, &dialog.session_state()).await?;
    let result = async {
        let opened = complete(&mut dialog, step, s).await?;
        accounts(st, &job, &mut dialog, &opened.accounts, s, new).await
    }
    .await;
    match dialog.end().await {
        Ok(state) => store(st, &job.secret_key, &state).await?,
        Err(e) => tracing::warn!("Bankabruf: Abmelden fehlgeschlagen: {e}"),
    }
    result
}

async fn accounts(st: &AppState, job: &Job, dialog: &mut Dialog, list: &[AccountInfo], s: &mut Session, new: &mut i64) -> Result<(), Stop> {
    let mut problems = Vec::new();
    for a in list.iter().filter(|a| !a.is_depot()) {
        let name = a.product_name.clone().or_else(|| a.number.clone()).unwrap_or_else(|| "Konto".into());
        s.check()?;
        s.phase(format!("{name}: Umsätze abrufen"));
        match account(st, job, dialog, a, s).await {
            Ok(n) => *new += n,
            // Ein Konto, das die Bank nicht freigibt, hält die übrigen nicht auf
            Err(Stop::Failed(e)) if !matches!(dialog.phase(), Phase::Ended) => problems.push(format!("{name}: {e}")),
            Err(e) => return Err(e),
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(Stop::Failed(problems.join(" · ")))
    }
}

async fn account(st: &AppState, job: &Job, dialog: &mut Dialog, a: &AccountInfo, s: &mut Session) -> Result<i64, Stop> {
    let text = |v: &Option<String>| v.clone().unwrap_or_default();
    let id = bank::save_account(
        &st.pool,
        job.connection,
        &Account {
            key: a.key.to_string(),
            name: text(&a.product_name),
            owner: a.owner.join(" "),
            iban: a.iban.as_ref().map(|i| i.as_str().to_string()).unwrap_or_default(),
            number: text(&a.number),
            currency: a.currency.as_ref().map_or("EUR", |c| c.as_str()).to_string(),
        },
    )
    .await?;
    let target = a.account().map_err(stop)?;
    if a.allows(JobKind::Balance) {
        let step = jobs::balance(dialog, &target).await.map_err(stop)?;
        if let Some(b) = complete(dialog, step, s).await? {
            if let Some(amount) = to_cents!(b.amount) {
                let b = Balance { amount, date: b.date.map(|d| d.to_string()), available: b.available.and_then(|v| to_cents!(v)) };
                bank::save_balance(&st.pool, id, &b).await?;
            }
        }
    }
    if !a.allows(JobKind::Transactions) {
        return Ok(0);
    }
    let today = fmt_date(now());
    let from = bank::fetch_from(&st.pool, id, job.days, &today).await?;
    let day = |d: &str| d.parse::<Date>().context("Datum");
    let step = jobs::transactions(dialog, &target, Range::new(day(&from)?, day(&today)?), Default::default()).await.map_err(stop)?;
    let found = complete(dialog, step, s).await?;
    let booked: Vec<Booking> = found.booked.iter().filter_map(booking).collect();
    let pending: Option<Vec<Booking>> = found.pending.reported().map(|p| p.iter().filter_map(booking).collect());
    Ok(bank::save_bookings(&st.pool, id, &booked, pending.as_deref(), &today).await?)
}

fn booking(t: &Transaction) -> Option<Booking> {
    let text = |v: &Option<String>| v.as_deref().unwrap_or_default().trim().to_string();
    Some(Booking {
        date: t.date.to_string(),
        value_date: t.valuta_date.map(|d| d.to_string()),
        amount: to_cents!(t.amount)?,
        currency: t.currency.as_str().to_string(),
        name: text(&t.applicant_name),
        iban: t.applicant_iban.as_ref().map(|i| i.as_str().to_string()).unwrap_or_default(),
        purpose: text(&t.purpose),
        posting_text: text(&t.posting_text),
        end_to_end: text(&t.end_to_end_id),
        mandate: text(&t.mandate_id),
        creditor: text(&t.creditor_id),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bank_directory() {
        assert_eq!(find_banks("DE12 1009 0000 1234 5678 90")[0].blz, "10090000");
        assert_eq!(find_banks("berliner volksbank")[0].name, "Berliner Volksbank");
        assert!(find_banks("gibtsnicht").is_empty() && find_banks(" ").is_empty());
        assert!(bank_name("10090000").is_some() && bank_name("99999999").is_none());
    }

    #[test]
    fn challenge_markup() {
        assert_eq!(plain("Bitte <b>freigeben</b>:<br>Anmeldung<br/>3 < 4"), "Bitte freigeben:\nAnmeldung\n3 < 4");
    }

    async fn wait(id: i64, done: impl Fn(Option<shared::BankRun>) -> bool) {
        for _ in 0..200 {
            if done(bank::current(id)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("dauert zu lange: {:?}", bank::current(id));
    }

    /// Ganzer Abruf gegen die Testbank aus dem Quellcode von fints-client:
    /// `fints-testbank --tan typed --port 47331` und `fints-testbank --tan decoupled --port 47332`, dann
    /// `BUERO_TESTBANK_TAN=<TAN> cargo test -p buero-server testbank -- --ignored`
    #[tokio::test]
    #[ignore = "braucht die laufende Testbank"]
    async fn testbank() {
        let tan = std::env::var("BUERO_TESTBANK_TAN").expect("BUERO_TESTBANK_TAN");
        let (st, _rx) = crate::state::test_state().await;
        sqlx::query("UPDATE bank_settings SET product_id = 'TEST'").execute(&st.pool).await.unwrap();
        for (id, port) in [(1, 47331), (2, 47332)] {
            sqlx::query("INSERT INTO bank_connections (id, secret_key, name, blz) VALUES (?, ?, 'Test', ?)")
                .bind(id)
                .bind(id.to_string())
                .bind(format!("test:{port}"))
                .execute(&st.pool)
                .await
                .unwrap();
        }
        bank::update_secrets(&st, |s| {
            for id in ["1", "2"] {
                s.insert(id.into(), bank::Secret { username: "testuser1".into(), ..Default::default() });
            }
        })
        .await
        .unwrap();
        let input = |pin: &str| shared::BankRunInput { pin: Some(pin.into()), save_pin: true, days: None };
        let error = |id: i64| {
            let pool = st.pool.clone();
            async move { sqlx::query_scalar::<_, Option<String>>("SELECT last_error FROM bank_connections WHERE id = ?").bind(id).fetch_one(&pool).await.unwrap() }
        };
        let count = || async { sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM bank_transactions").fetch_one(&st.pool).await.unwrap() };
        let finished = |id| async move {
            wait(id, |r| r.is_none()).await;
        };

        // Falsche PIN: abgelehnt und nicht gemerkt
        bank::start(&st, 1, input("falsch"), true).await.unwrap();
        finished(1).await;
        let e = error(1).await.unwrap();
        assert!(e.contains("Anmeldung abgelehnt"), "{e}");
        assert!(bank::secrets(&st).await.unwrap()["1"].pin.is_none());

        // TAN eintippen, die erste ist falsch
        bank::start(&st, 1, input("test-pin-1"), true).await.unwrap();
        wait(1, |r| r.is_some_and(|r| r.challenge.is_some_and(|c| c.typed && c.rejected.is_none()))).await;
        assert!(bank::answer(1, "000000".into()));
        wait(1, |r| r.is_some_and(|r| r.challenge.is_some_and(|c| c.rejected.is_some()))).await;
        assert!(bank::answer(1, tan));
        finished(1).await;
        assert_eq!(error(1).await, None);
        let n = count().await;
        assert!(n > 0);
        let secret = bank::secrets(&st).await.unwrap()["1"].clone();
        assert_eq!(secret.pin.as_deref(), Some("test-pin-1"));
        let (methods, method, _) = tan_methods(secret.session.as_deref().unwrap());
        assert!(methods.iter().any(|m| m.id == method), "{methods:?} {method}");
        assert!(choose_tan(secret.session.as_deref().unwrap(), Some(&method), None).is_ok());
        let balances: Vec<(String, Option<i64>)> = sqlx::query_as("SELECT name, balance FROM bank_accounts").fetch_all(&st.pool).await.unwrap();
        println!("{balances:?}, {n} Buchungen");
        assert!(balances.iter().any(|b| b.1.is_some()));

        // Automatisch: keine Rückfrage, sondern ruhen lassen
        bank::start(&st, 1, Default::default(), false).await.unwrap();
        finished(1).await;
        assert!(sqlx::query_scalar::<_, bool>("SELECT needs_user FROM bank_connections WHERE id = 1").fetch_one(&st.pool).await.unwrap());

        // Freigabe in der App, danach noch einmal: nichts doppelt
        bank::start(&st, 2, input("test-pin-1"), true).await.unwrap();
        wait(2, |r| r.is_some_and(|r| r.challenge.is_some_and(|c| !c.typed))).await;
        finished(2).await;
        assert_eq!(error(2).await, None);
        assert_eq!(count().await, 2 * n);
        bank::start(&st, 2, Default::default(), true).await.unwrap();
        finished(2).await;
        assert_eq!((error(2).await, count().await), (None, 2 * n));
        crate::state::cleanup_test_state(&st);
    }
}
