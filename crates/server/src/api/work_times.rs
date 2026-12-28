// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Arbeitszeiten: kommen und gehen per Knopf oder von Hand nachgetragen.
//!
//! - Jeder sieht und ändert nur seine eigenen Zeiten, Verwalter die aller Benutzer.
//! - Tag und Uhrzeit gelten in deutscher Zeit; eine Zeit gehört zum Tag ihres Beginns.
//! - Zeiten desselben Benutzers überschneiden sich nie, und höchstens eine läuft.

use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::{Extension, Json};
use serde::Deserialize;
use shared::{format_clock, format_minutes, SignedLink, WorkMonth, WorkPerson, WorkStart, WorkTime, WorkTimeInput, WORK_ALL};
use sqlx::{Sqlite, SqliteConnection, Transaction};

use super::farm_io::csv_field;
use crate::auth::CurrentUser;
use crate::error::{AppError, AppResult};
use crate::history::{self, Kind};
use crate::push;
use crate::state::AppState;
use crate::util::{berlin_offset, date_to_ts, fmt_date, now};

const DAY: i64 = 1440;
const MAIN_NAME: &str = "Hauptanmeldung";

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    user_id: i64,
    user_name: String,
    date: String,
    start_min: i64,
    end_min: Option<i64>,
    pause_min: i64,
    note: String,
    project_id: Option<i64>,
    project: Option<String>,
}

impl From<Row> for WorkTime {
    fn from(r: Row) -> Self {
        let data = WorkTimeInput { user_id: Some(r.user_id), date: r.date, start: r.start_min, end: r.end_min, pause: r.pause_min, note: r.note, project_id: r.project_id };
        WorkTime { id: r.id, user: r.user_name, project: r.project, data }
    }
}

const SELECT: &str = "SELECT w.id, w.user_id, COALESCE(u.name, w.user_name, 'Hauptanmeldung') AS user_name, \
     w.date, w.start_min, w.end_min, w.pause_min, w.note, w.project_id, p.name AS project \
     FROM work_times w LEFT JOIN users u ON u.id = w.user_id LEFT JOIN projects p ON p.id = w.project_id";

/// Tag und Minute in deutscher Zeit
pub(super) fn local_now() -> (String, i64) {
    let t = now();
    let local = t + berlin_offset(t);
    (fmt_date(local), local.rem_euclid(86_400) / 60)
}

/// Minuten seit 1970 (Ortszeit)
fn absolute(date: &str, minute: i64) -> i64 {
    date_to_ts(date).unwrap_or(0) / 60 + minute
}

fn valid_day(date: &str) -> bool {
    date_to_ts(date).is_some_and(|t| fmt_date(t) == date)
}

fn check_month(month: &str) -> AppResult<()> {
    if valid_day(&format!("{month}-01")) { Ok(()) } else { Err(AppError::bad_request("Ungültiger Monat")) }
}

/// Darf `me` die Zeiten von `user` sehen und ändern?
fn allowed(me: &CurrentUser, user: i64) -> AppResult<()> {
    if me.admin || user == me.id { Ok(()) } else { Err(AppError::new(StatusCode::FORBIDDEN, "Das dürfen nur Verwalter")) }
}

/// Zeiten eines Monats, älteste zuerst; `user`: Benutzer oder [`WORK_ALL`]
async fn of_month(st: &AppState, user: i64, month: &str) -> AppResult<Vec<WorkTime>> {
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "{SELECT} WHERE w.date BETWEEN ?1 || '-01' AND ?1 || '-31' AND (?2 = {WORK_ALL} OR w.user_id = ?2) \
         ORDER BY w.date, w.start_min, user_name COLLATE NOCASE, w.id"
    ))
    .bind(month)
    .bind(user)
    .fetch_all(&st.pool)
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

#[derive(Deserialize)]
pub struct ListQuery {
    /// `JJJJ-MM`; ohne Angabe der laufende
    month: Option<String>,
    /// Ohne Angabe die eigenen
    user: Option<i64>,
}

pub async fn list(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Query(q): Query<ListQuery>) -> AppResult<Json<WorkMonth>> {
    let user = q.user.unwrap_or(me.id);
    allowed(&me, user)?;
    let (today, _) = local_now();
    let month = q.month.unwrap_or_else(|| today[..7].to_string());
    check_month(&month)?;

    let day = date_to_ts(&today).unwrap_or(0);
    // Der 1.1.1970 war ein Donnerstag
    let monday = fmt_date(day - (day / 86_400 + 3).rem_euclid(7) * 86_400);
    let (today_sum, week_sum): (i64, i64) = sqlx::query_as(&format!(
        "SELECT COALESCE(SUM(CASE WHEN date = ?1 THEN end_min - start_min - pause_min END), 0), COALESCE(SUM(end_min - start_min - pause_min), 0) \
         FROM work_times WHERE end_min IS NOT NULL AND date BETWEEN ?2 AND ?1 AND (?3 = {WORK_ALL} OR user_id = ?3)"
    ))
    .bind(&today)
    .bind(&monday)
    .bind(user)
    .fetch_one(&st.pool)
    .await?;

    let mut people = Vec::new();
    if me.admin {
        // Alle Benutzer sowie gelöschte, die in dem Monat gearbeitet haben
        let rows: Vec<(i64, String, i64)> = sqlx::query_as(
            "SELECT p.id, p.name, COALESCE((SELECT SUM(end_min - start_min - pause_min) FROM work_times \
                 WHERE user_id = p.id AND end_min IS NOT NULL AND date BETWEEN ?1 || '-01' AND ?1 || '-31'), 0) \
             FROM (SELECT 0 AS id, ?2 AS name UNION SELECT id, name FROM users \
                 UNION SELECT user_id, user_name FROM work_times WHERE user_name IS NOT NULL AND date BETWEEN ?1 || '-01' AND ?1 || '-31') p \
             ORDER BY p.id <> 0, p.name COLLATE NOCASE, p.id",
        )
        .bind(&month)
        .bind(MAIN_NAME)
        .fetch_all(&st.pool)
        .await?;
        people = rows.into_iter().map(|(id, name, minutes)| WorkPerson { id, name, minutes }).collect();
    }
    let entries = of_month(&st, user, &month).await?;
    Ok(Json(WorkMonth { entries, today: today_sum, week: week_sum, people }))
}

pub(super) async fn running_of(conn: &mut SqliteConnection, user: i64) -> AppResult<Option<WorkTime>> {
    let row: Option<Row> = sqlx::query_as(&format!("{SELECT} WHERE w.user_id = ? AND w.end_min IS NULL")).bind(user).fetch_optional(conn).await?;
    Ok(row.map(Into::into))
}

/// Die eigene laufende Zeit
pub async fn running(State(st): State<AppState>, Extension(me): Extension<CurrentUser>) -> AppResult<Json<Option<WorkTime>>> {
    let mut conn = st.pool.acquire().await?;
    Ok(Json(running_of(&mut conn, me.id).await?))
}

fn check(i: &WorkTimeInput) -> AppResult<()> {
    let bad = |s: &str| Err(AppError::bad_request(s));
    if !valid_day(&i.date) {
        return bad("Ungültiges Datum");
    }
    if !(0..DAY).contains(&i.start) {
        return bad("Ungültige Uhrzeit");
    }
    let (today, minute) = local_now();
    if i.date > today || i.end.is_none() && absolute(&i.date, i.start) > absolute(&today, minute) {
        return bad("Der Beginn liegt in der Zukunft");
    }
    if i.end.is_some_and(|e| e <= i.start || e - i.start >= DAY) {
        return bad("Das Ende muss nach dem Beginn liegen, weniger als 24 Stunden später");
    }
    if !(0..DAY).contains(&i.pause) || i.end.is_some_and(|e| i.pause >= e - i.start) {
        return bad("Die Pause muss kürzer sein als die Arbeitszeit");
    }
    Ok(())
}

/// Zeiten desselben Benutzers dürfen sich nicht überschneiden; eine laufende hat kein Ende
pub(super) async fn check_overlap(conn: &mut SqliteConnection, id: Option<i64>, user: i64, i: &WorkTimeInput) -> AppResult<()> {
    const START: &str = "CAST(strftime('%s', date) AS INTEGER) / 60";
    let hit: Option<(String, i64, Option<i64>)> = sqlx::query_as(&format!(
        "SELECT date, start_min, end_min FROM work_times WHERE user_id = ?1 AND id IS NOT ?2 \
         AND (?4 IS NULL OR {START} + start_min < ?4) AND (end_min IS NULL OR {START} + end_min > ?3) ORDER BY date, start_min LIMIT 1"
    ))
    .bind(user)
    .bind(id)
    .bind(absolute(&i.date, i.start))
    .bind(i.end.map(|e| absolute(&i.date, e)))
    .fetch_optional(conn)
    .await?;
    let Some((date, start, end)) = hit else { return Ok(()) };
    let end = end.map_or("läuft noch".into(), format_clock);
    Err(AppError::bad_request(format!("Überschneidet sich mit {}, {} – {end}", german(&date), format_clock(start))))
}

pub(super) fn german(date: &str) -> String {
    let p: Vec<&str> = date.split('-').collect();
    if let [y, m, d] = p[..] { format!("{d}.{m}.{y}") } else { date.to_string() }
}

/// Prüfen und eintragen; `id`: vorhandene ändern (Benutzer bleibt)
pub(super) async fn save(conn: &mut SqliteConnection, id: Option<i64>, user: i64, i: &WorkTimeInput) -> AppResult<i64> {
    check(i)?;
    if let Some(p) = i.project_id {
        let found: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM projects WHERE id = ?)").bind(p).fetch_one(&mut *conn).await?;
        if !found {
            return Err(AppError::bad_request("Dieses Projekt gibt es nicht"));
        }
    }
    check_overlap(conn, id, user, i).await?;
    let sql = if id.is_some() {
        "UPDATE work_times SET date = ?1, start_min = ?2, end_min = ?3, pause_min = ?4, note = ?5, project_id = ?8, left_at = NULL, \
         reminded = reminded AND date = ?1 AND start_min = ?2 WHERE id = ?6 AND user_id = ?7 RETURNING id"
    } else {
        "INSERT INTO work_times (date, start_min, end_min, pause_min, note, created_at, user_id, project_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) RETURNING id"
    };
    sqlx::query_scalar(sql)
        .bind(&i.date)
        .bind(i.start)
        .bind(i.end)
        .bind(i.pause)
        .bind(i.note.trim())
        .bind(id.unwrap_or_else(now))
        .bind(user)
        .bind(i.project_id)
        .fetch_optional(conn)
        .await?
        .ok_or_else(AppError::not_found)
}

pub async fn create(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Json(i): Json<WorkTimeInput>) -> AppResult<Json<i64>> {
    let user = i.user_id.unwrap_or(me.id);
    allowed(&me, user)?;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let found: bool = sqlx::query_scalar("SELECT ?1 = 0 OR EXISTS (SELECT 1 FROM users WHERE id = ?1)").bind(user).fetch_one(&mut *tx).await?;
    if !found {
        return Err(AppError::bad_request("Diesen Benutzer gibt es nicht"));
    }
    let id = save(&mut tx, None, user, &i).await?;
    tx.commit().await?;
    history::event(&st.pool, Kind::WorkTime, &[id], "created", None).await;
    Ok(Json(id))
}

/// Benutzer der Zeit; fremde gibt es für Benutzer ohne Verwalterrechte nicht
async fn owner(st: &AppState, me: &CurrentUser, id: i64) -> AppResult<i64> {
    let user: Option<i64> = sqlx::query_scalar("SELECT user_id FROM work_times WHERE id = ?").bind(id).fetch_optional(&st.pool).await?;
    user.filter(|u| allowed(me, *u).is_ok()).ok_or_else(AppError::not_found)
}

pub async fn update(
    State(st): State<AppState>,
    Extension(me): Extension<CurrentUser>,
    Path(id): Path<i64>,
    Json(i): Json<WorkTimeInput>,
) -> AppResult<StatusCode> {
    let user = owner(&st, &me, id).await?;
    let before = history::take(&st.pool, Kind::WorkTime, &[id]).await;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    save(&mut tx, Some(id), user, &i).await?;
    tx.commit().await?;
    before.record(&st.pool).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    owner(&st, &me, id).await?;
    let before = history::take(&st.pool, Kind::WorkTime, &[id]).await;
    sqlx::query("DELETE FROM work_times WHERE id = ?").bind(id).execute(&st.pool).await?;
    before.record(&st.pool).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Kommen: eine Zeit ab jetzt laufen lassen (ohne Projekt auch mit `null` als Anfrage)
pub async fn start(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Json(i): Json<Option<WorkStart>>) -> AppResult<Json<i64>> {
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    if running_of(&mut tx, me.id).await?.is_some() {
        return Err(AppError::bad_request("Deine Arbeitszeit läuft schon"));
    }
    let (date, start) = local_now();
    let id = save(&mut tx, None, me.id, &WorkTimeInput { date, start, project_id: i.unwrap_or_default().project_id, ..Default::default() }).await?;
    tx.commit().await?;
    history::event(&st.pool, Kind::WorkTime, &[id], "created", None).await;
    Ok(Json(id))
}

/// Gehen: die laufende Zeit beenden. Liefert `false`, wenn sie keine Minute dauerte und daher entfällt.
pub async fn stop(State(st): State<AppState>, Extension(me): Extension<CurrentUser>) -> AppResult<Json<bool>> {
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let Some(w) = running_of(&mut tx, me.id).await? else {
        return Err(AppError::bad_request("Es läuft keine Arbeitszeit"));
    };
    Ok(Json(finish(&st, tx, w, false).await?))
}

/// Laufende Zeit jetzt beenden, `false` wie bei [`stop`]; `by_key`: vom Auslöser, siehe `work_keys`
pub(super) async fn finish(st: &AppState, mut tx: Transaction<'static, Sqlite>, w: WorkTime, by_key: bool) -> AppResult<bool> {
    let (today, minute) = local_now();
    let end = absolute(&today, minute) - absolute(&w.data.date, 0);
    let keep = end != w.data.start;
    // Rückwärts nur in der Nacht der Zeitumstellung
    if end < w.data.start || end - w.data.start >= DAY {
        return Err(AppError::bad_request("Das Ende lässt sich nicht automatisch bestimmen (Zeitumstellung oder länger als 24 Stunden). Bitte trage es von Hand ein."));
    }
    // Eigene Verbindung: der Stand vor dieser Transaktion
    let before = history::take(&st.pool, Kind::WorkTime, &[w.id]).await;
    if keep {
        let user = w.data.user_id.unwrap_or_default();
        save(&mut tx, Some(w.id), user, &WorkTimeInput { end: Some(end), ..w.data }).await?;
        if by_key {
            sqlx::query("UPDATE work_times SET left_at = ? WHERE id = ?").bind(now()).bind(w.id).execute(&mut *tx).await?;
        }
    } else {
        sqlx::query("DELETE FROM work_times WHERE id = ?").bind(w.id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    before.record(&st.pool).await;
    Ok(keep)
}

/// Nach so vielen Minuten ohne „Gehen“ kommt ein Hinweis (länger als zehn Stunden darf ein Arbeitstag nicht dauern)
const LONG: i64 = 600;

/// Einmal je Zeit Bescheid geben, wenn das Gehen vergessen scheint
pub(super) async fn remind_running(st: &AppState, now: i64) -> anyhow::Result<()> {
    let local = (now + berlin_offset(now)).div_euclid(60);
    // Schon vor dem Versand vermerken: lieber ein Hinweis zu wenig als alle paar Sekunden einer
    let list: Vec<(i64, String, i64)> = sqlx::query_as(
        "UPDATE work_times SET reminded = 1 WHERE end_min IS NULL AND NOT reminded \
         AND CAST(strftime('%s', date) AS INTEGER) / 60 + start_min <= ? RETURNING user_id, date, start_min",
    )
    .bind(local - LONG)
    .fetch_all(&st.pool)
    .await?;
    for (user, date, start) in list {
        let day = if date == fmt_date(local * 60) { String::new() } else { format!("{}, ", german(&date)) };
        let body = format!("Seit {day}{} Uhr, schon über {} Stunden. Gehen vergessen?", format_clock(start), LONG / 60);
        push::notify(st, push::Kind::Work(user), push::Message::new("Arbeitszeit läuft noch", &body, "/#/arbeitszeit".into(), "arbeitszeit")).await;
    }
    Ok(())
}

fn to_csv(entries: &[WorkTime]) -> String {
    let mut out = String::from("\u{feff}Benutzer;Datum;Beginn;Ende;Pause (Minuten);Arbeitszeit;Stunden;Projekt;Tätigkeit\r\n");
    for w in entries {
        let d = &w.data;
        // Auch „-“ liest Excel als Formel
        let text = |s: &str| if s.starts_with('-') { format!("'{s}") } else { s.to_string() };
        let cells = [
            w.user.clone(),
            german(&d.date),
            format_clock(d.start),
            d.end.map(format_clock).unwrap_or_default(),
            d.pause.to_string(),
            d.minutes().map(format_minutes).unwrap_or_default(),
            d.minutes().map(|m| format!("{:.2}", m as f64 / 60.0).replace('.', ",")).unwrap_or_default(),
            text(w.project.as_deref().unwrap_or_default()),
            text(&d.note),
        ];
        out.push_str(&cells.iter().map(|c| csv_field(c)).collect::<Vec<_>>().join(";"));
        out.push_str("\r\n");
    }
    out
}

/// Zeiten eines Monats als CSV-Datei
pub async fn export(
    State(st): State<AppState>,
    Extension(me): Extension<CurrentUser>,
    Path((user, month)): Path<(i64, String)>,
) -> AppResult<impl IntoResponse> {
    allowed(&me, user)?;
    check_month(&month)?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"Arbeitszeit-{month}.csv\"")),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        to_csv(&of_month(&st, user, &month).await?),
    ))
}

/// Fünf Minuten gültiger Link zum Herunterladen; er gilt als Hauptanmeldung, daher hier die Prüfung
pub async fn export_link(
    State(st): State<AppState>,
    Extension(me): Extension<CurrentUser>,
    Path((user, month)): Path<(i64, String)>,
) -> AppResult<Json<SignedLink>> {
    allowed(&me, user)?;
    check_month(&month)?;
    Ok(Json(SignedLink { path: crate::security::signed_path(&st, &format!("/api/work-times/export/{user}/{month}"), 300) }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::users::tests::{call, login, test_state_with_password};
    use crate::state::cleanup_test_state;
    use serde_json::{json, Value};

    const OK: StatusCode = StatusCode::OK;
    const BAD: StatusCode = StatusCode::BAD_REQUEST;
    const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;

    #[test]
    fn csv() {
        let data = WorkTimeInput { date: "2026-03-01".into(), start: 1320, end: Some(1800), pause: 30, note: "-1;x".into(), ..Default::default() };
        let running = WorkTimeInput { date: "2026-03-02".into(), start: 480, note: "=1".into(), ..Default::default() };
        let csv = to_csv(&[WorkTime { id: 1, user: "Anna".into(), project: Some("Bau".into()), data }, WorkTime { id: 2, user: "Anna".into(), project: None, data: running }]);
        let lines: Vec<&str> = csv.lines().skip(1).collect();
        assert_eq!(lines, ["Anna;01.03.2026;22:00;06:00;30;7:30;7,50;Bau;\"'-1;x\"", "Anna;02.03.2026;08:00;;0;;;;\"'=1\""]);
    }

    #[tokio::test]
    async fn forgotten_leave() {
        use crate::push::tests::{browser, fake, wait_for};
        let (st, _rx) = crate::state::test_state().await;
        let (base, seen) = fake().await;
        let main = browser(&st, format!("{base}/haupt"), "", true).await;
        // 6 Uhr UTC = 7 Uhr im Winter
        let seven = date_to_ts("2026-01-05").unwrap() + 6 * 3600;
        let entry = |start: i64, end: Option<i64>| WorkTimeInput { date: "2026-01-05".into(), start, end, ..Default::default() };
        let mut c = st.pool.acquire().await.unwrap();
        save(&mut c, None, 0, &entry(60, Some(120))).await.unwrap();
        let id = save(&mut c, None, 0, &entry(420, None)).await.unwrap();
        remind_running(&st, seven + 36000 - 60).await.unwrap();
        wait_for(&seen, 0).await;
        remind_running(&st, seven + 36000).await.unwrap();
        remind_running(&st, seven + 36060).await.unwrap();
        wait_for(&seen, 1).await;
        let body = seen.lock().unwrap().remove(0).2;
        let m = main.open(&body);
        assert_eq!(m["body"], "Seit 07:00 Uhr, schon über 10 Stunden. Gehen vergessen?");
        assert_eq!(m["url"], "/#/arbeitszeit");
        // Notiz ändern meldet nicht noch einmal, ein neuer Beginn schon; am nächsten Tag mit Datum
        save(&mut c, Some(id), 0, &WorkTimeInput { note: "Silo".into(), ..entry(420, None) }).await.unwrap();
        remind_running(&st, seven + 40000).await.unwrap();
        wait_for(&seen, 0).await;
        save(&mut c, Some(id), 0, &entry(480, None)).await.unwrap();
        sqlx::query("DELETE FROM push_devices").execute(&st.pool).await.unwrap();
        let main = browser(&st, format!("{base}/neu"), "", true).await;
        remind_running(&st, seven + 86400).await.unwrap();
        wait_for(&seen, 1).await;
        let body = seen.lock().unwrap().remove(0).2;
        assert!(main.open(&body)["body"].as_str().unwrap().starts_with("Seit 05.01.2026, 08:00 Uhr"));
        // Je Gerät abschaltbar
        save(&mut c, Some(id), 0, &entry(420, None)).await.unwrap();
        sqlx::query("UPDATE push_devices SET work = 0").execute(&st.pool).await.unwrap();
        remind_running(&st, seven + 86400).await.unwrap();
        wait_for(&seen, 0).await;
        drop(c);
        crate::state::cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn entries_and_rights() {
        let (st, _rx) = test_state_with_password().await;
        let app = crate::api::router(st.clone());
        let main = login(&app, "", "haupt").await.unwrap();
        let mut users = Vec::new();
        for n in ["anna", "bernd"] {
            let (_, u) = call(&app, "POST", "/api/users", &main, json!({ "name": n, "password": "geheim-1234" })).await;
            users.push((u["id"].as_i64().unwrap(), login(&app, n, "geheim-1234").await.unwrap()));
        }
        let ((anna, a), (bernd, b)) = (users[0].clone(), users[1].clone());
        let url = "/api/work-times";
        let entry = |date: &str, start: i64, end: Option<i64>, pause: i64| json!({ "date": date, "start": start, "end": end, "pause": pause });

        // Ungültiges
        for bad in [
            entry("2026-02-30", 0, Some(10), 0),
            entry("2026-02-02", 1440, Some(1450), 0),
            entry("2026-02-02", 480, Some(480), 0),
            entry("2026-02-02", 480, Some(1920), 0),
            entry("2026-02-02", 480, Some(500), 20),
            entry("2026-02-02", 480, Some(500), -1),
            entry("9999-01-01", 480, Some(500), 0),
        ] {
            assert_eq!(call(&app, "POST", url, &a, bad.clone()).await.0, BAD, "{bad}");
        }

        // Nachtschicht bis 06:00 am 3.; angrenzen ja, überschneiden nein
        let (s, id) = call(&app, "POST", url, &a, entry("2026-02-02", 1320, Some(1800), 30)).await;
        assert_eq!(s, OK);
        let (s, v) = call(&app, "POST", url, &a, entry("2026-02-03", 359, Some(480), 0)).await;
        assert_eq!((s, v["error"].as_str()), (BAD, Some("Überschneidet sich mit 02.02.2026, 22:00 – 06:00")));
        assert_eq!(call(&app, "POST", url, &a, entry("2026-02-03", 360, Some(480), 0)).await.0, OK);
        assert_eq!(call(&app, "POST", url, &b, entry("2026-02-03", 300, Some(480), 0)).await.0, OK);
        let one = format!("{url}/{id}");
        // Sich selbst überschneidet eine Zeit nicht
        assert_eq!(call(&app, "PUT", &one, &a, entry("2026-02-02", 1300, Some(1800), 30)).await.0, NO_CONTENT);

        // Benutzer: nur eigene
        let (_, v) = call(&app, "GET", &format!("{url}?month=2026-02"), &a, Value::Null).await;
        assert_eq!((v["entries"].as_array().unwrap().len(), v["people"].as_array().unwrap().len()), (2, 0));
        for (m, p) in [("GET", format!("{url}?user={bernd}")), ("GET", format!("{url}?user=-1")), ("GET", format!("{url}/export/{bernd}/2026-02")), ("POST", format!("{url}/export-link/-1/2026-02"))] {
            assert_eq!(call(&app, m, &p, &a, Value::Null).await.0, StatusCode::FORBIDDEN, "{m} {p}");
        }
        let mut other = entry("2026-01-02", 480, Some(500), 0);
        other["user_id"] = json!(bernd);
        assert_eq!(call(&app, "POST", url, &a, other.clone()).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call(&app, "PUT", &one, &b, entry("2026-02-02", 1, Some(9), 0)).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&app, "DELETE", &one, &b, Value::Null).await.0, StatusCode::NOT_FOUND);

        // Verwalter: alle, mit Summen; auch für andere eintragen
        assert_eq!(call(&app, "POST", url, &main, other.clone()).await.0, OK);
        other["user_id"] = json!(99);
        assert_eq!(call(&app, "POST", url, &main, other).await.0, BAD);
        let (_, v) = call(&app, "GET", &format!("{url}?month=2026-02&user=-1"), &main, Value::Null).await;
        assert_eq!(v["entries"].as_array().unwrap().len(), 3);
        let sums: Vec<i64> = v["people"].as_array().unwrap().iter().map(|p| p["minutes"].as_i64().unwrap()).collect();
        assert_eq!(sums, [0, 470 + 120, 180]);

        // Export über den signierten Link, der nur für seinen Pfad gilt
        let (_, link) = call(&app, "POST", &format!("{url}/export-link/{anna}/2026-02"), &a, Value::Null).await;
        let path = link["path"].as_str().unwrap();
        assert_eq!(call(&app, "GET", path, "", Value::Null).await.0, OK);
        let foreign = path.replace(&format!("export/{anna}"), &format!("export/{bernd}"));
        assert_eq!(call(&app, "GET", &foreign, "", Value::Null).await.0, StatusCode::UNAUTHORIZED);

        // Stempeln
        assert_eq!(call(&app, "POST", &format!("{url}/stop"), &a, Value::Null).await.0, BAD);
        let (s, run) = call(&app, "POST", &format!("{url}/start"), &a, Value::Null).await;
        assert_eq!(s, OK);
        assert_eq!(call(&app, "POST", &format!("{url}/start"), &a, Value::Null).await.0, BAD);
        assert_eq!(call(&app, "GET", &format!("{url}/running"), &a, Value::Null).await.1["id"], run);
        assert!(call(&app, "GET", &format!("{url}/running"), &b, Value::Null).await.1.is_null());
        // Beginn vor zwei Stunden: beim Gehen zwei Stunden (eine Minute Spielraum für den Test)
        let (d, m) = local_now();
        let begin = absolute(&d, m) - 120;
        let (date, start) = (fmt_date(begin * 60), begin.rem_euclid(DAY));
        assert_eq!(call(&app, "PUT", &format!("{url}/{run}"), &a, entry(&date, start, None, 15)).await.0, NO_CONTENT);
        assert_eq!(call(&app, "POST", &format!("{url}/stop"), &a, Value::Null).await, (OK, json!(true)));
        let (_, v) = call(&app, "GET", &format!("{url}?month={}", &date[..7]), &a, Value::Null).await;
        let w = v["entries"].as_array().unwrap().last().unwrap();
        assert!((120..=121).contains(&(w["end"].as_i64().unwrap() - start)), "{w}");
        // Vergessen: nach über einem Tag nur von Hand
        let old = fmt_date(date_to_ts(&d).unwrap() - 3 * 86_400);
        call(&app, "POST", url, &b, entry(&old, 480, None, 0)).await;
        assert_eq!(call(&app, "POST", &format!("{url}/stop"), &b, Value::Null).await.0, BAD);

        // Benutzer gelöscht: Zeiten bleiben unter seinem Namen
        call(&app, "DELETE", &format!("/api/users/{bernd}"), &main, Value::Null).await;
        let (_, v) = call(&app, "GET", &format!("{url}?month=2026-02&user={bernd}"), &main, Value::Null).await;
        assert_eq!((v["entries"][0]["user"].as_str(), v["people"][2]["minutes"].as_i64()), (Some("bernd"), Some(180)));

        // Verlauf
        assert_eq!(call(&app, "DELETE", &one, &a, Value::Null).await.0, NO_CONTENT);
        let (_, v) = call(&app, "GET", "/api/history?kind=work_time&actor=anna", &main, Value::Null).await;
        let v = v["items"].as_array().unwrap();
        assert_eq!((v[0]["field"].as_str(), v[0]["title"].as_str()), (Some("deleted"), Some("anna, 02.02.2026")));
        assert!(v.iter().any(|c| c["field"] == "start" && c["old"] == "22:00" && c["new"] == "21:40"));
        cleanup_test_state(&st);
    }
}
