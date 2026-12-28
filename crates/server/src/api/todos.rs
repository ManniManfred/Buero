// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Aufgaben: Listen, Board-Spalten und Verknüpfungen mit Dokumenten, Schlägen
//! und Tieren. (`/api/tasks` sind dagegen die Hintergrundaufgaben des Servers.)

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use sqlx::{SqliteConnection, SqlitePool};

use shared::{
    assignee_of, Todo, TodoColumn, TodoColumnInput, TodoDocument, TodoInput, TodoList, TodoListInput, TodoMove, TodoStep, TodoUpdate, TodoUser, Todos, MAIN_ASSIGNEE,
};

use crate::auth::CurrentUser;
use crate::blink::local_date_time;
use crate::error::{AppError, AppResult};
use crate::history::{self, Kind};
use crate::push::{self, Message};
use crate::rights::Rights;
use crate::state::AppState;
use crate::util::{date_to_ts, fmt_date, now, valid_date};

/// So viele erledigte Aufgaben liefert die Übersicht höchstens (die neuesten)
const DONE_LIMIT: i64 = 500;

/// Spalten einer neuen Liste
const DEFAULT_COLUMNS: [&str; 2] = ["Offen", "In Arbeit"];

/// Aufgabenlisten, die ein Benutzer sieht (Parameter: seine Nummer): gemeinsame und die eigenen privaten
const VISIBLE: &str = "IFNULL(private_to, ?1) = ?1";
/// Dasselbe für Aufgaben
const IN_VISIBLE: &str = "list_id IN (SELECT id FROM todo_lists WHERE IFNULL(private_to, ?1) = ?1)";

/// Zuständiger wie in [`Todo`]
const ASSIGNEE: &str = "CASE WHEN for_main THEN -1 ELSE assignee_id END";

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    list_id: i64,
    column_id: Option<i64>,
    title: String,
    note: String,
    due: Option<String>,
    remind: Option<String>,
    repeat: Option<String>,
    starred: bool,
    assignee_id: Option<i64>,
    created_at: i64,
    done_at: Option<i64>,
}

/// Statt einer Benutzernummer: nur gemeinsame Listen (KI-Zugang)
pub(super) const SHARED_ONLY: i64 = -1;

/// `user`: Person, deren private Listen und „Mein Tag“ gelten (0 = Hauptanmeldung)
pub(super) async fn load(pool: &SqlitePool, rights: &Rights, user: i64) -> AppResult<Todos> {
    // Alles aus demselben Stand lesen
    let mut tx = pool.begin().await?;
    let mut lists: Vec<TodoList> = sqlx::query_as::<_, (i64, String, Option<String>, bool, String)>(&format!(
        "SELECT id, name, color, private_to IS NOT NULL, folder FROM todo_lists WHERE {VISIBLE} ORDER BY id"
    ))
        .bind(user)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|(id, name, color, private, group)| TodoList { id, name, color, private, group, columns: Vec::new() })
        .collect();
    let columns: Vec<(i64, i64, String)> =
        sqlx::query_as("SELECT id, list_id, name FROM todo_columns ORDER BY list_id, position, id").fetch_all(&mut *tx).await?;
    for (id, list_id, name) in columns {
        if let Some(l) = lists.iter_mut().find(|l| l.id == list_id) {
            l.columns.push(TodoColumn { id, name });
        }
    }

    let cols = format!("id, list_id, column_id, title, note, due, remind, repeat, starred, {ASSIGNEE} AS assignee_id, created_at, done_at");
    let mut rows: Vec<Row> = sqlx::query_as(&format!("SELECT {cols} FROM todos WHERE done_at IS NULL AND {IN_VISIBLE} ORDER BY list_id, position, id DESC"))
        .bind(user)
        .fetch_all(&mut *tx)
        .await?;
    rows.extend(
        sqlx::query_as::<_, Row>(&format!("SELECT {cols} FROM todos WHERE done_at IS NOT NULL AND {IN_VISIBLE} ORDER BY done_at DESC, id DESC LIMIT {DONE_LIMIT}"))
            .bind(user)
            .fetch_all(&mut *tx)
            .await?,
    );
    let mut days: HashMap<i64, String> =
        sqlx::query_as::<_, (i64, String)>("SELECT todo_id, day FROM todo_days WHERE user_id = ?").bind(user).fetch_all(&mut *tx).await?.into_iter().collect();
    let mut again: HashMap<i64, i64> =
        sqlx::query_as::<_, (i64, i64)>("SELECT todo_id, at FROM todo_snoozes WHERE user_id = ?").bind(user).fetch_all(&mut *tx).await?.into_iter().collect();
    let mut steps: HashMap<i64, Vec<TodoStep>> = HashMap::new();
    for (todo, title, done) in
        sqlx::query_as::<_, (i64, String, bool)>("SELECT todo_id, title, done FROM todo_steps ORDER BY todo_id, position").fetch_all(&mut *tx).await?
    {
        steps.entry(todo).or_default().push(TodoStep { title, done });
    }
    let mut documents: HashMap<i64, Vec<TodoDocument>> = HashMap::new();
    for (todo, id, title) in sqlx::query_as::<_, (i64, i64, String)>(&format!(
        "SELECT td.todo_id, d.id, d.title FROM todo_documents td JOIN {} d ON d.id = td.document_id ORDER BY td.rowid",
        rights.docs()
    ))
    .fetch_all(&mut *tx)
    .await?
    {
        documents.entry(todo).or_default().push(TodoDocument { id, title });
    }
    let mut farm: HashMap<i64, Vec<i64>> = HashMap::new();
    for (todo, id) in sqlx::query_as::<_, (i64, i64)>("SELECT todo_id, object_id FROM todo_farm ORDER BY rowid").fetch_all(&mut *tx).await? {
        farm.entry(todo).or_default().push(id);
    }

    let mut users: Vec<TodoUser> = sqlx::query_as::<_, (i64, String, bool)>("SELECT id, name, active FROM users ORDER BY name")
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|(id, name, active)| TodoUser { id, name, active })
        .collect();
    if !users.is_empty() {
        users.insert(0, TodoUser { id: MAIN_ASSIGNEE, name: "Hauptanmeldung".into(), active: true });
    }

    let first: HashMap<i64, i64> = lists.iter().filter_map(|l| Some((l.id, l.columns.first()?.id))).collect();
    let todos = rows
        .into_iter()
        .map(|r| Todo {
            column_id: r.column_id.or_else(|| first.get(&r.list_id).copied()).unwrap_or_default(),
            steps: steps.remove(&r.id).unwrap_or_default(),
            documents: documents.remove(&r.id).unwrap_or_default(),
            farm_ids: farm.remove(&r.id).unwrap_or_default(),
            id: r.id,
            list_id: r.list_id,
            title: r.title,
            note: r.note,
            due: r.due,
            remind: r.remind,
            remind_again: again.remove(&r.id).map(minute),
            repeat: r.repeat,
            starred: r.starred,
            assignee_id: r.assignee_id,
            my_day: days.remove(&r.id),
            created_at: r.created_at,
            done_at: r.done_at,
        })
        .collect();
    Ok(Todos { lists, users, todos })
}

pub async fn list(State(st): State<AppState>, rights: Rights, Extension(me): Extension<CurrentUser>) -> AppResult<Json<Todos>> {
    Ok(Json(load(&st.pool, &rights, me.id).await?))
}

fn clean_name(name: Option<&str>, missing: &str) -> AppResult<String> {
    match name.map(str::trim) {
        Some(n) if !n.is_empty() => Ok(n.to_string()),
        _ => Err(AppError::bad_request(missing)),
    }
}

/// Leer = kein Datum
fn clean_date(d: Option<&str>) -> AppResult<Option<String>> {
    match d.map(str::trim) {
        None | Some("") => Ok(None),
        Some(d) if valid_date(d) => Ok(Some(d.to_string())),
        Some(_) => Err(AppError::bad_request("Ungültiges Datum (erwartet JJJJ-MM-TT)")),
    }
}

/// Zeitpunkt einer Erinnerung; leer = keine
fn clean_remind(r: Option<&str>) -> AppResult<Option<String>> {
    let Some(r) = r.map(str::trim).filter(|r| !r.is_empty()) else { return Ok(None) };
    let valid = r.split_once('T').is_some_and(|(day, time)| {
        let time = time.as_bytes();
        let digit = |n: usize| time[n].is_ascii_digit();
        // Auch den 30. Februar ablehnen: Hin- und zurückgerechnet ergäbe er einen anderen Tag
        date_to_ts(day).is_some_and(|t| fmt_date(t) == day) && time.len() == 5 && time[2] == b':' && [0, 1, 3, 4].into_iter().all(digit) && &time[..2] < b"24".as_slice() && time[3] < b'6'
    });
    valid.then(|| Some(r.to_string())).ok_or_else(|| AppError::bad_request("Ungültige Erinnerung (erwartet JJJJ-MM-TTTHH:MM)"))
}

/// Zeitpunkt in der Form einer Erinnerung
pub(super) fn minute(ts: i64) -> String {
    let (day, time) = local_date_time(ts);
    format!("{day}T{}", &time[..5])
}

/// Erinnerung der nächsten Aufgabe: gleiche Uhrzeit, gleicher Abstand zur Fälligkeit
fn shift_remind(remind: &str, due: &str, next: &str) -> Option<String> {
    let (day, time) = remind.split_once('T')?;
    Some(format!("{}T{time}", fmt_date(date_to_ts(day)? - date_to_ts(due)? + date_to_ts(next)?)))
}

/// Liste einer Aufgabe, die `me` sehen darf
async fn list_of_todo(c: &mut SqliteConnection, id: i64, me: i64) -> AppResult<i64> {
    sqlx::query_scalar(&format!("SELECT list_id FROM todos WHERE id = ?2 AND {IN_VISIBLE}")).bind(me).bind(id).fetch_optional(c).await?.ok_or_else(AppError::not_found)
}

/// 0 = niemand, sonst siehe [`assignee_of`]
async fn check_assignee(st: &AppState, user: i64) -> AppResult<()> {
    if user != 0 && user != MAIN_ASSIGNEE && crate::auth::active_user(st, user).await.is_none() {
        return Err(AppError::bad_request("Diesen Benutzer gibt es nicht oder er ist gesperrt"));
    }
    Ok(())
}

/// Darf `me` die Liste sehen? Ergebnis: ob sie privat ist
async fn check_list(c: &mut SqliteConnection, id: i64, me: i64) -> AppResult<bool> {
    let found: Option<bool> = sqlx::query_scalar(&format!("SELECT private_to IS NOT NULL FROM todo_lists WHERE id = ?2 AND {VISIBLE}"))
        .bind(me)
        .bind(id)
        .fetch_optional(c)
        .await?;
    found.ok_or_else(|| AppError::bad_request("Diese Aufgabenliste gibt es nicht mehr"))
}

/// In einer privaten Liste gibt es keine anderen Zuständigen
fn check_private(private: bool, assignee: i64, me: i64) -> AppResult<()> {
    if private && assignee != 0 && assignee != assignee_of(me) {
        return Err(AppError::bad_request("Aufgaben einer privaten Liste lassen sich nicht anderen zuweisen"));
    }
    Ok(())
}

/// Liste ist jetzt privat für `me` bzw. bekam eine Aufgabe dazu: Zuweisungen an andere und deren „Mein Tag“ entfernen
async fn seal(c: &mut SqliteConnection, list: i64, me: i64) -> AppResult<()> {
    for sql in [
        "UPDATE todos SET assignee_id = NULL WHERE list_id = ? AND assignee_id <> ?",
        "UPDATE todos SET for_main = 0 WHERE list_id = ? AND ? <> 0",
        "DELETE FROM todo_days WHERE todo_id IN (SELECT id FROM todos WHERE list_id = ?) AND user_id <> ?",
    ] {
        sqlx::query(sql).bind(list).bind(me).execute(&mut *c).await?;
    }
    Ok(())
}

/// Eine gemeinsame Liste nehmen nur Verwalter den anderen weg
fn only_admin(me: &CurrentUser) -> AppResult<()> {
    if !me.admin {
        return Err(AppError::new(StatusCode::FORBIDDEN, "Gemeinsame Listen löschen oder privat machen dürfen nur Verwalter"));
    }
    Ok(())
}

/// Mindestens eine gemeinsame Liste bleibt: Dorthin kommen Aufgaben ohne Angabe
async fn keep_shared(c: &mut SqliteConnection, id: i64, message: &str) -> AppResult<()> {
    let others: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM todo_lists WHERE private_to IS NULL AND id <> ?").bind(id).fetch_one(c).await?;
    if others == 0 {
        return Err(AppError::bad_request(message));
    }
    Ok(())
}

async fn check_column(c: &mut SqliteConnection, column: i64, list: i64) -> AppResult<()> {
    let found: Option<i64> =
        sqlx::query_scalar("SELECT id FROM todo_columns WHERE id = ? AND list_id = ?").bind(column).bind(list).fetch_optional(c).await?;
    found.map(|_| ()).ok_or_else(|| AppError::bad_request("Diese Spalte gehört nicht zur Liste der Aufgabe"))
}

/// Stelle vor allen Aufgaben der Liste
pub(super) async fn top(c: &mut SqliteConnection, list: i64) -> AppResult<i64> {
    Ok(sqlx::query_scalar("SELECT IFNULL(MIN(position), 0) - 1 FROM todos WHERE list_id = ?").bind(list).fetch_one(c).await?)
}

/// „Mein Tag“ einer Person setzen bzw. leeren
async fn set_day(c: &mut SqliteConnection, todo: i64, user: i64, day: Option<String>) -> AppResult<()> {
    match day {
        Some(d) => sqlx::query("INSERT OR REPLACE INTO todo_days (todo_id, user_id, day) VALUES (?, ?, ?)").bind(todo).bind(user).bind(d),
        None => sqlx::query("DELETE FROM todo_days WHERE todo_id = ? AND user_id = ?").bind(todo).bind(user),
    }
    .execute(c)
    .await?;
    Ok(())
}

/// Leer = keine
fn check_repeat(r: &str) -> AppResult<()> {
    if !r.is_empty() && shared::parse_repeat(r).is_none() {
        return Err(AppError::bad_request("Ungültige Wiederholung (z. B. 1d, 2w, 1m, 1y oder 1t für Werktage)"));
    }
    Ok(())
}

/// Teilschritte einer Aufgabe, die noch keine hat; leere entfallen
pub(super) async fn add_steps(c: &mut SqliteConnection, todo: i64, steps: &[TodoStep]) -> AppResult<()> {
    for (n, s) in steps.iter().filter(|s| !s.title.trim().is_empty()).enumerate() {
        sqlx::query("INSERT INTO todo_steps (todo_id, position, title, done) VALUES (?, ?, ?, ?)")
            .bind(todo)
            .bind(n as i64)
            .bind(s.title.trim())
            .bind(s.done)
            .execute(&mut *c)
            .await?;
    }
    Ok(())
}

/// Verknüpfungen anlegen; was es nicht (mehr) gibt, wird übergangen
async fn link(c: &mut SqliteConnection, rights: &Rights, todo: i64, documents: &[i64], farm: &[i64]) -> AppResult<()> {
    for d in documents {
        sqlx::query(&format!("INSERT OR IGNORE INTO todo_documents (todo_id, document_id) SELECT ?, id FROM {} WHERE id = ?", rights.docs()))
            .bind(todo)
            .bind(d)
            .execute(&mut *c)
            .await?;
    }
    for o in farm {
        sqlx::query("INSERT OR IGNORE INTO todo_farm (todo_id, object_id) SELECT ?, id FROM farm_objects WHERE id = ?")
            .bind(todo)
            .bind(o)
            .execute(&mut *c)
            .await?;
    }
    Ok(())
}

/// Nächste Fälligkeit einer wiederkehrenden Aufgabe: der erste Termin nach `due`, der auch nach
/// `today` liegt. `day` ist der gewünschte Tag im Monat; kürzere Monate enden früher.
fn next_due(due: &str, day: i64, repeat: &str, today: &str) -> Option<String> {
    let (n, unit) = shared::parse_repeat(repeat)?;
    let n = i64::from(n);
    let (due_day, today) = (date_to_ts(due)? / 86400, date_to_ts(today)? / 86400);
    let next = match unit {
        'd' | 'w' => {
            let step = if unit == 'w' { 7 * n } else { n };
            due_day + step * ((today - due_day).max(0) / step + 1)
        }
        't' => {
            // Tag 0 (1.1.1970) war ein Donnerstag: 0 = Sonntag
            let weekday = |d: i64| (d + 4).rem_euclid(7);
            (due_day.max(today) + 1..).find(|d| !matches!(weekday(*d), 0 | 6))?
        }
        _ => {
            let step = if unit == 'y' { 12 * n } else { n };
            let first = due[..4].parse::<i64>().ok()? * 12 + due[5..7].parse::<i64>().ok()? - 1;
            let start = |month: i64| date_to_ts(&format!("{:04}-{:02}-01", month.div_euclid(12), month.rem_euclid(12) + 1)).map(|t| t / 86400);
            (1..).map(|k| first + k * step).map(|m| Some((start(m)? + day - 1).min(start(m + 1)? - 1))).find(|d| d.is_none_or(|d| d > today))??
        }
    };
    Some(fmt_date(next * 86400))
}

/// Eben abgehakt: Kehrt die Aufgabe wieder, entsteht die nächste. Die Wiederholung geht auf sie über.
async fn succeed(c: &mut SqliteConnection, id: i64) -> AppResult<()> {
    let row: Option<(String, Option<i64>, String, Option<String>)> =
        sqlx::query_as("SELECT due, repeat_day, repeat, remind FROM todos WHERE id = ? AND due IS NOT NULL AND repeat IS NOT NULL")
            .bind(id)
            .fetch_optional(&mut *c)
            .await?;
    let Some((due, day, repeat, remind)) = row else { return Ok(()) };
    let day = day.or_else(|| due[8..].parse().ok()).unwrap_or(1);
    let today = local_date_time(now()).0;
    let Some(next) = next_due(&due, day, &repeat, &today) else { return Ok(()) };
    let remind = remind.and_then(|r| shift_remind(&r, &due, &next));
    let new: i64 = sqlx::query_scalar(
        "INSERT INTO todos (list_id, title, note, due, remind, reminded, repeat, repeat_day, starred, assignee_id, for_main, position, created_at) \
         SELECT list_id, title, note, ?, ?, ?, repeat, ?, starred, assignee_id, for_main, position, ? FROM todos WHERE id = ? RETURNING id",
    )
    .bind(next)
    .bind(&remind)
    .bind(remind.as_ref().is_some_and(|r| *r <= minute(now())))
    .bind(day)
    .bind(now())
    .bind(id)
    .fetch_one(&mut *c)
    .await?;
    for sql in [
        "INSERT INTO todo_steps (todo_id, position, title) SELECT ?, position, title FROM todo_steps WHERE todo_id = ?",
        "INSERT INTO todo_documents (todo_id, document_id) SELECT ?, document_id FROM todo_documents WHERE todo_id = ? ORDER BY rowid",
        "INSERT INTO todo_farm (todo_id, object_id) SELECT ?, object_id FROM todo_farm WHERE todo_id = ? ORDER BY rowid",
        "UPDATE todos SET successor_id = ?, repeat = NULL WHERE id = ?",
    ] {
        sqlx::query(sql).bind(new).bind(id).execute(&mut *c).await?;
    }
    Ok(())
}

/// Vor dem Wiederöffnen: die beim Abhaken angelegte nächste Aufgabe zurücknehmen, sofern sie noch niemand angefasst hat
async fn take_back(c: &mut SqliteConnection, id: i64) -> AppResult<()> {
    let next: Option<i64> =
        sqlx::query_scalar("SELECT successor_id FROM todos WHERE id = ? AND done_at IS NOT NULL").bind(id).fetch_optional(&mut *c).await?.flatten();
    if let Some(next) = next {
        sqlx::query("UPDATE todos SET (repeat, repeat_day) = (SELECT repeat, repeat_day FROM todos WHERE id = ?) WHERE id = ?")
            .bind(next)
            .bind(id)
            .execute(&mut *c)
            .await?;
        sqlx::query("DELETE FROM todos WHERE id = ?").bind(next).execute(c).await?;
    }
    Ok(())
}

/// Die Aufgabe wird geändert: ab jetzt nimmt sie kein Wiederöffnen der vorigen mehr zurück
async fn touch(c: &mut SqliteConnection, id: i64) -> AppResult<()> {
    sqlx::query("UPDATE todos SET successor_id = NULL WHERE successor_id = ?").bind(id).execute(c).await?;
    Ok(())
}

/// Dem neuen Zuständigen Bescheid geben, außer er hat es selbst getan
async fn notify_assigned(st: &AppState, me: &CurrentUser, id: i64, user: i64) {
    if user == 0 || user == assignee_of(me.id) {
        return;
    }
    let user = if user == MAIN_ASSIGNEE { 0 } else { user };
    let row: Result<Option<(String, Option<String>)>, _> =
        sqlx::query_as("SELECT title, due FROM todos WHERE id = ? AND done_at IS NULL").bind(id).fetch_optional(&st.pool).await;
    if let Ok(Some((title, due))) = row {
        let head = if me.id == 0 { "Neue Aufgabe für dich".into() } else { format!("Neue Aufgabe von {}", me.name) };
        let due = due.map(|d| format!("\nFällig am {}.{}.{}", &d[8..], &d[5..7], &d[..4])).unwrap_or_default();
        let msg = Message::new(&head, &format!("{}{due}", push::shorten(&title, 300)), format!("/#/aufgaben/mir/aufgabe/{id}"), "");
        push::notify(st, push::Kind::Todos(user), msg).await;
    }
}

/// Ab dieser Stunde (deutsche Zeit) werden fällige Aufgaben gemeldet
const REMIND_HOUR: i64 = 7;

/// Hintergrundaufgabe: morgens fällige Aufgaben melden und zur gewünschten Zeit an einzelne erinnern
pub fn spawn(st: AppState) {
    tokio::spawn(async move {
        loop {
            if let Err(e) = remind(&st, now()).await {
                tracing::warn!("Fällige Aufgaben nicht gemeldet: {e:#}");
            }
            if let Err(e) = remind_single(&st, now()).await {
                tracing::warn!("Erinnerungen an Aufgaben nicht verschickt: {e:#}");
            }
            if let Err(e) = super::work_times::remind_running(&st, now()).await {
                tracing::warn!("Laufende Arbeitszeiten nicht gemeldet: {e:#}");
            }
            tokio::select! {
                _ = st.restart.cancelled() => break,
                _ = tokio::time::sleep(std::time::Duration::from_secs(15)) => {}
            }
        }
    });
}

/// Einmal am Tag je Benutzer eine Nachricht, wenn seit der letzten etwas fällig geworden ist.
/// Überfälliges steht mit darin, führt aber allein nicht jeden Tag zu einer neuen.
async fn remind(st: &AppState, now: i64) -> anyhow::Result<()> {
    let (today, time) = local_date_time(now);
    let early = time[..2].parse::<i64>()? < REMIND_HOUR;
    let last: Option<String> = sqlx::query_scalar("SELECT todos_day FROM push_settings WHERE id = 1").fetch_one(&st.pool).await?;
    let reached = if early { local_date_time(now - 86400).0 } else { today.clone() };
    if last.as_ref().is_some_and(|l| early || *l >= today) {
        return Ok(());
    }
    // Vor dem Versand merken: lieber eine Erinnerung zu wenig als jede Minute eine
    sqlx::query("UPDATE push_settings SET todos_day = ? WHERE id = 1").bind(&reached).execute(&st.pool).await?;
    // Allererster Lauf: nicht mitten am Tag melden
    let Some(last) = last else { return Ok(()) };
    let users: Vec<i64> = sqlx::query_scalar("SELECT DISTINCT IFNULL(user_id, 0) FROM push_devices WHERE todos").fetch_all(&st.pool).await?;
    for user in users {
        let due: Vec<(i64, String, String)> = sqlx::query_as(&format!(
            "SELECT id, title, due FROM todos WHERE done_at IS NULL AND due <= ?2 AND CASE WHEN for_main THEN 0 ELSE IFNULL(assignee_id, ?1) END = ?1 AND {IN_VISIBLE} \
             ORDER BY due DESC, list_id, position"
        ))
        .bind(user)
        .bind(&today)
        .fetch_all(&st.pool)
        .await?;
        if due.iter().any(|t| t.2 > last) {
            push::notify(st, push::Kind::Todos(user), due_message(&due, &today)).await;
        }
    }
    Ok(())
}

/// Erinnerungen, deren Zeit gekommen ist: an den Zuständigen, sonst an alle, die die Aufgabe sehen.
/// War der Server aus, kommen sie danach.
async fn remind_single(st: &AppState, now: i64) -> anyhow::Result<()> {
    type Due = (i64, String, Option<String>, bool, bool, Option<i64>, Option<i64>);
    // Schon vor dem Versand vermerken, siehe [`remind`]; Erledigtes gleich mit, damit es nach dem Wiederöffnen still bleibt
    let list: Vec<Due> = sqlx::query_as(
        "UPDATE todos SET reminded = 1 WHERE remind IS NOT NULL AND NOT reminded AND remind <= ? \
         RETURNING id, title, due, done_at IS NOT NULL, for_main, assignee_id, (SELECT private_to FROM todo_lists WHERE id = list_id)",
    )
    .bind(minute(now))
    .fetch_all(&st.pool)
    .await?;
    for (id, title, due, done, for_main, assignee, private) in list {
        if done {
            continue;
        }
        let users: Vec<i64> = match if for_main { Some(0) } else { assignee.or(private) } {
            Some(user) => vec![user],
            None => sqlx::query_scalar("SELECT DISTINCT IFNULL(user_id, 0) FROM push_devices WHERE todos").fetch_all(&st.pool).await?,
        };
        let msg = reminder(id, &title, due);
        for user in users {
            push::notify(st, push::Kind::Todos(user), msg.clone()).await;
        }
    }
    // Verschobene: nur an den, der sie verschoben hat
    let again: Vec<(i64, i64)> = sqlx::query_as("DELETE FROM todo_snoozes WHERE at <= ? RETURNING todo_id, user_id").bind(now).fetch_all(&st.pool).await?;
    for (id, user) in again {
        let row: Option<(String, Option<String>)> =
            sqlx::query_as(&format!("SELECT title, due FROM todos WHERE id = ?2 AND done_at IS NULL AND {IN_VISIBLE}")).bind(user).bind(id).fetch_optional(&st.pool).await?;
        if let Some((title, due)) = row {
            push::notify(st, push::Kind::Todos(user), reminder(id, &title, due)).await;
        }
    }
    Ok(())
}

fn reminder(id: i64, title: &str, due: Option<String>) -> Message {
    let due = due.map(|d| format!("\nFällig am {}.{}.{}", &d[8..], &d[5..7], &d[..4])).unwrap_or_default();
    let body = format!("{}{due}", push::shorten(title, 300));
    Message { todo: Some(id), ..Message::new("Erinnerung", &body, format!("/#/aufgaben/alle/aufgabe/{id}"), &format!("aufgabe-{id}")) }
}

/// „Erledigt“ in der Erinnerung; schon Erledigtes bleibt, wie es ist
pub(super) async fn finish(st: &AppState, me: CurrentUser, id: i64) -> AppResult<StatusCode> {
    check_visible(st, id, me.id).await?;
    let done: bool = sqlx::query_scalar("SELECT done_at IS NOT NULL FROM todos WHERE id = ?").bind(id).fetch_one(&st.pool).await?;
    if done {
        return Ok(StatusCode::NO_CONTENT);
    }
    let rights = Rights::load(&st.pool, &me).await?;
    update(State(st.clone()), rights, Extension(me), Path(id), Json(TodoUpdate { done: Some(true), ..Default::default() })).await
}

/// „In 1 Stunde“ in der Erinnerung: Zeitpunkt der Aufgabe und die übrigen Benutzer bleiben unberührt
pub(super) async fn snooze(st: &AppState, me: &CurrentUser, id: i64) -> AppResult<StatusCode> {
    check_visible(st, id, me.id).await?;
    sqlx::query("INSERT OR REPLACE INTO todo_snoozes (todo_id, user_id, at) SELECT id, ?, ? FROM todos WHERE id = ? AND done_at IS NULL")
        .bind(me.id)
        .bind(now() + 3600)
        .bind(id)
        .execute(&st.pool)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn due_message(due: &[(i64, String, String)], today: &str) -> Message {
    let mut lines: Vec<String> =
        due.iter().take(4).map(|(_, title, d)| format!("{}{}", push::shorten(title, 80), if d.as_str() < today { " (überfällig)" } else { "" })).collect();
    if due.len() > 4 {
        lines.push(format!("und {} weitere", due.len() - 4));
    }
    let (head, url) = match due {
        [(id, ..)] => ("Aufgabe fällig".into(), format!("/#/aufgaben/mein-tag/aufgabe/{id}")),
        _ => (format!("{} Aufgaben fällig", due.len()), "/#/aufgaben/mein-tag".into()),
    };
    Message::new(&head, &lines.join("\n"), url, "aufgaben")
}

/// Die Aufgabe und ihre beim Abhaken angelegte nächste
async fn with_next(st: &AppState, id: i64) -> AppResult<Vec<i64>> {
    let next: Option<i64> = sqlx::query_scalar("SELECT successor_id FROM todos WHERE id = ?").bind(id).fetch_optional(&st.pool).await?.flatten();
    Ok([id].into_iter().chain(next).collect())
}

/// Sieht der Benutzer die Aufgabe? Sonst „nicht gefunden“
pub(super) async fn check_visible(st: &AppState, id: i64, me: i64) -> AppResult<()> {
    list_of_todo(&mut *st.pool.acquire().await?, id, me).await.map(|_| ())
}

/// Aufgabe anlegen; Antwort ist ihre Nummer
pub async fn create(State(st): State<AppState>, rights: Rights, Extension(me): Extension<CurrentUser>, Json(i): Json<TodoInput>) -> AppResult<Json<i64>> {
    let title = clean_name(Some(&i.title), "Titel fehlt")?;
    let repeat = i.repeat.as_deref().map(str::trim).filter(|r| !r.is_empty());
    check_repeat(repeat.unwrap_or(""))?;
    let due = clean_date(i.due.as_deref())?.or_else(|| repeat.map(|_| local_date_time(now()).0));
    let remind = clean_remind(i.remind.as_deref())?;
    let my_day = clean_date(i.my_day.as_deref())?;
    let assignee = i.assignee_id.unwrap_or(0);
    check_assignee(&st, assignee).await?;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let list = match i.list_id {
        Some(l) => l,
        None => sqlx::query_scalar("SELECT MIN(id) FROM todo_lists WHERE private_to IS NULL").fetch_one(&mut *tx).await?,
    };
    check_private(check_list(&mut tx, list, me.id).await?, assignee, me.id)?;
    if let Some(col) = i.column_id {
        check_column(&mut tx, col, list).await?;
    }
    let position = top(&mut tx, list).await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO todos (list_id, column_id, title, note, due, remind, reminded, repeat, starred, assignee_id, for_main, position, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(list)
    .bind(i.column_id)
    .bind(title)
    .bind(&i.note)
    .bind(due)
    .bind(&remind)
    .bind(remind.as_ref().is_some_and(|r| *r <= minute(now())))
    .bind(repeat)
    .bind(i.starred)
    .bind(Some(assignee).filter(|a| *a > 0))
    .bind(assignee == MAIN_ASSIGNEE)
    .bind(position)
    .bind(now())
    .fetch_one(&mut *tx)
    .await?;
    set_day(&mut tx, id, me.id, my_day).await?;
    add_steps(&mut tx, id, &i.steps).await?;
    link(&mut tx, &rights, id, &i.document_ids, &i.farm_ids).await?;
    tx.commit().await?;
    history::event(&st.pool, Kind::Todo, &[id], "created", None).await;
    notify_assigned(&st, &me, id, assignee).await;
    Ok(Json(id))
}

pub async fn update(
    State(st): State<AppState>,
    rights: Rights,
    Extension(me): Extension<CurrentUser>,
    Path(id): Path<i64>,
    Json(u): Json<TodoUpdate>,
) -> AppResult<StatusCode> {
    let ids = with_next(&st, id).await?;
    let before = history::take(&st.pool, Kind::Todo, &ids).await;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let list = list_of_todo(&mut tx, id, me.id).await?;
    let (was_done, assignee): (bool, i64) =
        sqlx::query_as(&format!("SELECT done_at IS NOT NULL, IFNULL({ASSIGNEE}, 0) FROM todos WHERE id = ?")).bind(id).fetch_one(&mut *tx).await?;
    touch(&mut tx, id).await?;
    if let Some(t) = &u.title {
        let t = clean_name(Some(t), "Titel fehlt")?;
        sqlx::query("UPDATE todos SET title = ? WHERE id = ?").bind(t).bind(id).execute(&mut *tx).await?;
    }
    if let Some(n) = &u.note {
        sqlx::query("UPDATE todos SET note = ? WHERE id = ?").bind(n).bind(id).execute(&mut *tx).await?;
    }
    if let Some(d) = &u.due {
        // Ohne Datum gibt es auch keine Wiederholung
        sqlx::query("UPDATE todos SET due = ?1, repeat_day = CAST(substr(?1, 9) AS INTEGER), repeat = CASE WHEN ?1 IS NOT NULL THEN repeat END WHERE id = ?2")
            .bind(clean_date(Some(d))?)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(r) = &u.remind {
        let r = clean_remind(Some(r))?;
        sqlx::query("UPDATE todos SET remind = ?1, reminded = IFNULL(?1 <= ?2, 0) WHERE id = ?3").bind(r).bind(minute(now())).bind(id).execute(&mut *tx).await?;
    }
    if u.remind.is_some() || u.done == Some(true) {
        sqlx::query("DELETE FROM todo_snoozes WHERE todo_id = ?").bind(id).execute(&mut *tx).await?;
    }
    if let Some(r) = u.repeat.as_deref().map(str::trim) {
        check_repeat(r)?;
        sqlx::query("UPDATE todos SET repeat = NULLIF(?1, ''), due = CASE WHEN ?1 = '' THEN due ELSE IFNULL(due, ?2) END WHERE id = ?3")
            .bind(r)
            .bind(local_date_time(now()).0)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(d) = &u.my_day {
        set_day(&mut tx, id, me.id, clean_date(Some(d))?).await?;
    }
    if let Some(s) = u.starred {
        sqlx::query("UPDATE todos SET starred = ? WHERE id = ?").bind(s).bind(id).execute(&mut *tx).await?;
    }
    if let Some(a) = u.assignee_id {
        check_assignee(&st, a).await?;
        sqlx::query("UPDATE todos SET assignee_id = ?, for_main = ? WHERE id = ?")
            .bind(Some(a).filter(|a| *a > 0))
            .bind(a == MAIN_ASSIGNEE)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(done) = u.done {
        if !done {
            take_back(&mut tx, id).await?;
        }
        // Ein schon gesetzter Zeitpunkt bleibt stehen
        sqlx::query("UPDATE todos SET done_at = CASE WHEN ? THEN IFNULL(done_at, ?) END WHERE id = ?")
            .bind(done)
            .bind(now())
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    let target = u.list_id.unwrap_or(list);
    let private = check_list(&mut tx, target, me.id).await?;
    check_private(private, u.assignee_id.unwrap_or(0), me.id)?;
    if let Some(l) = u.list_id.filter(|l| *l != list) {
        let position = top(&mut tx, l).await?;
        sqlx::query("UPDATE todos SET list_id = ?, column_id = NULL, position = ? WHERE id = ?")
            .bind(l)
            .bind(position)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    if private {
        seal(&mut tx, target, me.id).await?;
    }
    if let Some(steps) = &u.steps {
        sqlx::query("DELETE FROM todo_steps WHERE todo_id = ?").bind(id).execute(&mut *tx).await?;
        add_steps(&mut tx, id, steps).await?;
    }
    for d in &u.remove_documents {
        sqlx::query("DELETE FROM todo_documents WHERE todo_id = ? AND document_id = ?").bind(id).bind(d).execute(&mut *tx).await?;
    }
    for o in &u.remove_farm {
        sqlx::query("DELETE FROM todo_farm WHERE todo_id = ? AND object_id = ?").bind(id).bind(o).execute(&mut *tx).await?;
    }
    link(&mut tx, &rights, id, &u.add_documents, &u.add_farm).await?;
    if u.done == Some(true) && !was_done {
        succeed(&mut tx, id).await?;
    }
    tx.commit().await?;
    before.record(&st.pool).await;
    let next: Vec<i64> = with_next(&st, id).await?.into_iter().filter(|n| !ids.contains(n)).collect();
    history::event(&st.pool, Kind::Todo, &next, "created", None).await;
    if let Some(a) = u.assignee_id.filter(|a| *a != assignee && !private) {
        notify_assigned(&st, &me, id, a).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Karte in eine Spalte ihrer Liste schieben, vor eine andere oder ans Ende
pub async fn move_to(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Path(id): Path<i64>, Json(m): Json<TodoMove>) -> AppResult<StatusCode> {
    let ids = with_next(&st, id).await?;
    let before = history::take(&st.pool, Kind::Todo, &ids).await;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let list = list_of_todo(&mut tx, id, me.id).await?;
    check_column(&mut tx, m.column_id, list).await?;
    touch(&mut tx, id).await?;
    take_back(&mut tx, id).await?;
    sqlx::query("UPDATE todos SET column_id = ?, done_at = NULL WHERE id = ?").bind(m.column_id).bind(id).execute(&mut *tx).await?;
    // Vor sich selbst: nur die Spalte wechselt
    if m.before != Some(id) {
        let mut order: Vec<i64> = sqlx::query_scalar("SELECT id FROM todos WHERE list_id = ? AND id <> ? ORDER BY position, id DESC")
            .bind(list)
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
        let at = m.before.and_then(|b| order.iter().position(|x| *x == b)).unwrap_or(order.len());
        order.insert(at, id);
        for (n, t) in order.iter().enumerate() {
            sqlx::query("UPDATE todos SET position = ? WHERE id = ? AND position <> ?")
                .bind(n as i64)
                .bind(t)
                .bind(n as i64)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;
    before.record(&st.pool).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let before = history::take(&st.pool, Kind::Todo, &[id]).await;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    list_of_todo(&mut tx, id, me.id).await?;
    sqlx::query("DELETE FROM todos WHERE id = ?").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    before.record(&st.pool).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Liste anlegen; Antwort ist ihre Nummer
/// Liste mit den üblichen Spalten; `private_to`: nur für diese Person
pub(super) async fn insert_list(c: &mut SqliteConnection, name: &str, color: Option<String>, private_to: Option<i64>) -> AppResult<i64> {
    let id: i64 = sqlx::query_scalar("INSERT INTO todo_lists (name, color, private_to, created_at) VALUES (?, ?, ?, ?) RETURNING id")
        .bind(name)
        .bind(color)
        .bind(private_to)
        .bind(now())
        .fetch_one(&mut *c)
        .await?;
    for (n, name) in DEFAULT_COLUMNS.iter().enumerate() {
        sqlx::query("INSERT INTO todo_columns (list_id, name, position) VALUES (?, ?, ?)")
            .bind(id)
            .bind(name)
            .bind(n as i64)
            .execute(&mut *c)
            .await?;
    }
    Ok(id)
}

pub async fn create_list(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Json(i): Json<TodoListInput>) -> AppResult<Json<i64>> {
    let name = clean_name(i.name.as_deref(), "Name fehlt")?;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let id = insert_list(&mut tx, &name, i.color.filter(|c| !c.is_empty()), i.private.unwrap_or(false).then_some(me.id)).await?;
    set_group(&mut tx, id, i.group.as_deref()).await?;
    tx.commit().await?;
    history::event(&st.pool, Kind::TodoList, &[id], "created", None).await;
    Ok(Json(id))
}

async fn set_group(c: &mut SqliteConnection, id: i64, group: Option<&str>) -> AppResult<()> {
    if let Some(g) = group {
        sqlx::query("UPDATE todo_lists SET folder = ? WHERE id = ?").bind(g.trim()).bind(id).execute(c).await?;
    }
    Ok(())
}

pub async fn update_list(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Path(id): Path<i64>, Json(i): Json<TodoListInput>) -> AppResult<StatusCode> {
    let before = history::take(&st.pool, Kind::TodoList, &[id]).await;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let private = check_list(&mut tx, id, me.id).await?;
    if i.name.is_some() {
        let name = clean_name(i.name.as_deref(), "Name fehlt")?;
        sqlx::query("UPDATE todo_lists SET name = ? WHERE id = ?").bind(name).bind(id).execute(&mut *tx).await?;
    }
    if let Some(c) = &i.color {
        sqlx::query("UPDATE todo_lists SET color = NULLIF(?, '') WHERE id = ?").bind(c).bind(id).execute(&mut *tx).await?;
    }
    set_group(&mut tx, id, i.group.as_deref()).await?;
    if let Some(p) = i.private.filter(|p| *p != private) {
        if p {
            only_admin(&me)?;
            keep_shared(&mut tx, id, "Mindestens eine Liste muss gemeinsam bleiben").await?;
            seal(&mut tx, id, me.id).await?;
        }
        sqlx::query("UPDATE todo_lists SET private_to = ? WHERE id = ?").bind(p.then_some(me.id)).bind(id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    before.record(&st.pool).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Löscht die Liste samt ihren Aufgaben; die letzte gemeinsame bleibt immer bestehen
pub async fn delete_list(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let todos: Vec<i64> = sqlx::query_scalar("SELECT id FROM todos WHERE list_id = ?").bind(id).fetch_all(&st.pool).await?;
    let before_todos = history::take(&st.pool, Kind::Todo, &todos).await;
    let before = history::take(&st.pool, Kind::TodoList, &[id]).await;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    if !check_list(&mut tx, id, me.id).await? {
        only_admin(&me)?;
        keep_shared(&mut tx, id, "Die letzte gemeinsame Liste lässt sich nicht löschen").await?;
    }
    sqlx::query("DELETE FROM todo_lists WHERE id = ?").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    before_todos.record(&st.pool).await;
    before.record(&st.pool).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Spalte am Ende anfügen; Antwort ist ihre Nummer
pub async fn create_column(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Path(list): Path<i64>, Json(i): Json<TodoColumnInput>) -> AppResult<Json<i64>> {
    let name = clean_name(i.name.as_deref(), "Name fehlt")?;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    check_list(&mut tx, list, me.id).await?;
    let id = sqlx::query_scalar(
        "INSERT INTO todo_columns (list_id, name, position) \
         SELECT ?1, ?2, IFNULL(MAX(position), -1) + 1 FROM todo_columns WHERE list_id = ?1 RETURNING id",
    )
    .bind(list)
    .bind(name)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(id))
}

/// Liste einer Spalte und deren Spalten in Reihenfolge
async fn siblings(c: &mut SqliteConnection, column: i64, me: i64) -> AppResult<(i64, Vec<i64>)> {
    let list: i64 = sqlx::query_scalar(&format!("SELECT list_id FROM todo_columns WHERE id = ?2 AND {IN_VISIBLE}"))
        .bind(me)
        .bind(column)
        .fetch_optional(&mut *c)
        .await?
        .ok_or_else(AppError::not_found)?;
    let ids = sqlx::query_scalar("SELECT id FROM todo_columns WHERE list_id = ? ORDER BY position, id").bind(list).fetch_all(c).await?;
    Ok((list, ids))
}

/// Aufgaben ohne Spalte stehen in der ersten; bevor eine andere die erste wird,
/// bekommen sie diese fest zugewiesen
async fn pin_to_first(c: &mut SqliteConnection, list: i64, first: i64) -> AppResult<()> {
    sqlx::query("UPDATE todos SET column_id = ? WHERE list_id = ? AND column_id IS NULL").bind(first).bind(list).execute(c).await?;
    Ok(())
}

pub async fn update_column(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Path(id): Path<i64>, Json(i): Json<TodoColumnInput>) -> AppResult<StatusCode> {
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let (list, mut ids) = siblings(&mut tx, id, me.id).await?;
    if i.name.is_some() {
        let name = clean_name(i.name.as_deref(), "Name fehlt")?;
        sqlx::query("UPDATE todo_columns SET name = ? WHERE id = ?").bind(name).bind(id).execute(&mut *tx).await?;
    }
    if let Some(index) = i.index {
        pin_to_first(&mut tx, list, ids[0]).await?;
        ids.retain(|x| *x != id);
        ids.insert(index.min(ids.len()), id);
        for (n, c) in ids.iter().enumerate() {
            sqlx::query("UPDATE todo_columns SET position = ? WHERE id = ?").bind(n as i64).bind(c).execute(&mut *tx).await?;
        }
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Löscht die Spalte; ihre Aufgaben rücken in die erste verbleibende
pub async fn delete_column(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let (_, ids) = siblings(&mut tx, id, me.id).await?;
    if ids.len() <= 1 {
        return Err(AppError::bad_request("Die letzte Spalte lässt sich nicht löschen"));
    }
    // column_id wird per Fremdschlüssel NULL = erste Spalte
    sqlx::query("DELETE FROM todo_columns WHERE id = ?").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{cleanup_test_state, test_state};

    async fn add(st: &AppState, title: &str) -> i64 {
        create(State(st.clone()), Rights::full(), Extension(CurrentUser::main()), Json(TodoInput { title: title.into(), ..Default::default() })).await.unwrap().0
    }

    async fn all(st: &AppState) -> Todos {
        load(&st.pool, &Rights::full(), 0).await.unwrap()
    }

    async fn one(st: &AppState, id: i64) -> Todo {
        all(st).await.todos.into_iter().find(|t| t.id == id).unwrap()
    }

    async fn change(st: &AppState, id: i64, u: TodoUpdate) -> AppResult<StatusCode> {
        update(State(st.clone()), Rights::full(), Extension(CurrentUser::main()), Path(id), Json(u)).await
    }

    async fn shift(st: &AppState, id: i64, column_id: i64, before: Option<i64>) -> AppResult<StatusCode> {
        move_to(State(st.clone()), Extension(CurrentUser::main()), Path(id), Json(TodoMove { column_id, before })).await
    }

    fn open_ids(t: &Todos) -> Vec<i64> {
        t.todos.iter().filter(|t| !t.is_done()).map(|t| t.id).collect()
    }

    #[tokio::test]
    async fn board_moves_and_done() {
        let (st, _rx) = test_state().await;
        let cols: Vec<i64> = all(&st).await.lists[0].columns.iter().map(|c| c.id).collect();
        let (a, b, c) = (add(&st, " A ").await, add(&st, "B").await, add(&st, "C").await);
        assert_eq!(one(&st, a).await.title, "A");
        // Neue zuoberst, ohne Spalte = erste
        assert_eq!(open_ids(&all(&st).await), [c, b, a]);
        assert_eq!(one(&st, a).await.column_id, cols[0]);

        shift(&st, a, cols[1], Some(b)).await.unwrap();
        assert_eq!(open_ids(&all(&st).await), [c, a, b]);
        assert_eq!(one(&st, a).await.column_id, cols[1]);
        shift(&st, c, cols[0], None).await.unwrap();
        assert_eq!(open_ids(&all(&st).await), [a, b, c]);

        // Erledigt merkt sich die Spalte, Verschieben öffnet wieder
        change(&st, a, TodoUpdate { done: Some(true), ..Default::default() }).await.unwrap();
        assert_eq!(open_ids(&all(&st).await), [b, c]);
        assert_eq!(one(&st, a).await.column_id, cols[1]);
        shift(&st, a, cols[0], Some(a)).await.unwrap();
        assert!(!one(&st, a).await.is_done());

        // Spalte einer fremden Liste
        let other = create_list(State(st.clone()), Extension(CurrentUser::main()), Json(TodoListInput { name: Some("Hof".into()), color: None, private: None, group: None })).await.unwrap().0;
        let foreign = all(&st).await.lists.iter().find(|l| l.id == other).unwrap().columns[0].id;
        assert_eq!(shift(&st, a, foreign, None).await.unwrap_err().status, StatusCode::BAD_REQUEST);
        change(&st, a, TodoUpdate { list_id: Some(other), ..Default::default() }).await.unwrap();
        assert_eq!(one(&st, a).await.column_id, foreign);
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn columns_and_lists() {
        let (st, _rx) = test_state().await;
        let s = || State(st.clone());
        let a = add(&st, "A").await;
        let cols: Vec<i64> = all(&st).await.lists[0].columns.iter().map(|c| c.id).collect();
        let review = create_column(s(), Extension(CurrentUser::main()), Path(1), Json(TodoColumnInput { name: Some("Prüfen".into()), index: None })).await.unwrap().0;
        // Umsortieren ändert die Spalte der Aufgabe nicht
        update_column(s(), Extension(CurrentUser::main()), Path(review), Json(TodoColumnInput { name: None, index: Some(0) })).await.unwrap();
        let t = all(&st).await;
        assert_eq!(t.lists[0].columns.iter().map(|c| c.id).collect::<Vec<_>>(), [review, cols[0], cols[1]]);
        assert_eq!(t.todos[0].column_id, cols[0]);
        // Gelöschte Spalte: Aufgabe rückt in die erste
        delete_column(s(), Extension(CurrentUser::main()), Path(cols[0])).await.unwrap();
        assert_eq!(one(&st, a).await.column_id, review);
        delete_column(s(), Extension(CurrentUser::main()), Path(cols[1])).await.unwrap();
        assert!(delete_column(s(), Extension(CurrentUser::main()), Path(review)).await.is_err());

        assert!(delete_list(s(), Extension(CurrentUser::main()), Path(1)).await.is_err());
        let _ = create_list(s(), Extension(CurrentUser::main()), Json(TodoListInput { name: Some("Hof".into()), color: None, private: None, group: None })).await.unwrap();
        delete_list(s(), Extension(CurrentUser::main()), Path(1)).await.unwrap();
        assert!(all(&st).await.todos.is_empty());
        // Ohne Liste landet Neues in der ersten vorhandenen
        add(&st, "B").await;
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn my_day_and_assignee_per_user() {
        let (st, _rx) = test_state().await;
        let anna: i64 = sqlx::query_scalar("INSERT INTO users (name, password_hash, created_at) VALUES ('Anna', '', 1) RETURNING id")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        let me = CurrentUser { id: anna, name: "Anna".into(), admin: false, scoped: false };
        let id = add(&st, "A").await;
        let day = "2026-03-04";
        let u = TodoUpdate { my_day: Some(day.into()), assignee_id: Some(anna), ..Default::default() };
        update(State(st.clone()), Rights::full(), Extension(me), Path(id), Json(u)).await.unwrap();
        let hers = load(&st.pool, &Rights::full(), anna).await.unwrap().todos.remove(0);
        assert_eq!((hers.my_day.as_deref(), hers.assignee_id), (Some(day), Some(anna)));
        assert_eq!(one(&st, id).await.my_day, None);
        assert!(change(&st, id, TodoUpdate { assignee_id: Some(99), ..Default::default() }).await.is_err());

        // Fälliges gehört nur zum Zuständigen
        change(&st, id, TodoUpdate { due: Some(day.into()), ..Default::default() }).await.unwrap();
        let t = one(&st, id).await;
        assert!(t.in_my_day(day, anna) && !t.in_my_day(day, 0));

        // Hauptanmeldung: steht zur Auswahl, geht beim Abhaken mit und fällt in fremden privaten Listen weg
        let main = TodoUpdate { assignee_id: Some(MAIN_ASSIGNEE), repeat: Some("1w".into()), ..Default::default() };
        change(&st, id, main).await.unwrap();
        let all = load(&st.pool, &Rights::full(), 0).await.unwrap();
        assert_eq!(all.users.iter().map(|u| (u.id, u.name.as_str())).collect::<Vec<_>>(), [(-1, "Hauptanmeldung"), (anna, "Anna")]);
        assert_eq!(all.todos[0].assignee_id, Some(MAIN_ASSIGNEE));
        assert!(all.todos[0].in_my_day(day, 0) && !all.todos[0].in_my_day(day, anna));
        change(&st, id, TodoUpdate { done: Some(true), ..Default::default() }).await.unwrap();
        let next = load(&st.pool, &Rights::full(), 0).await.unwrap().todos.into_iter().find(|t| !t.is_done()).unwrap();
        assert_eq!(next.assignee_id, Some(MAIN_ASSIGNEE));
        for (owner, stays) in [(0, Some(MAIN_ASSIGNEE)), (anna, None)] {
            let mut tx = st.pool.begin().await.unwrap();
            seal(&mut tx, 1, owner).await.unwrap();
            tx.commit().await.unwrap();
            assert_eq!(one(&st, next.id).await.assignee_id, stays);
        }
        // Von einer Person zur anderen: nie beide zugleich
        for a in [MAIN_ASSIGNEE, anna, MAIN_ASSIGNEE, 0, anna] {
            change(&st, id, TodoUpdate { assignee_id: Some(a), ..Default::default() }).await.unwrap();
            assert_eq!(one(&st, id).await.assignee_id, Some(a).filter(|a| *a != 0));
        }
        let new = TodoInput { title: "Neu".into(), assignee_id: Some(MAIN_ASSIGNEE), ..Default::default() };
        let new = create(State(st.clone()), Rights::full(), Extension(CurrentUser::main()), Json(new)).await.unwrap().0;
        assert_eq!(one(&st, new).await.assignee_id, Some(MAIN_ASSIGNEE));

        // Gelöschter Benutzer: Aufgabe bleibt ohne Zuständigen
        sqlx::query("DELETE FROM users").execute(&st.pool).await.unwrap();
        assert_eq!(one(&st, id).await.assignee_id, None);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM todo_days").fetch_one(&st.pool).await.unwrap(), 0);
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn list_groups() {
        let (st, _rx) = test_state().await;
        let main = || Extension(CurrentUser::main());
        let input = |name: Option<&str>, group: Option<&str>| Json(TodoListInput { name: name.map(Into::into), group: group.map(Into::into), ..Default::default() });
        let id = create_list(State(st.clone()), main(), input(Some("Zaun"), Some(" Hof "))).await.unwrap().0;
        let group = || async { load(&st.pool, &Rights::full(), 0).await.unwrap().lists.into_iter().find(|l| l.id == id).unwrap().group };
        assert_eq!(group().await, "Hof");
        // Umbenennen lässt die Gruppe stehen, leer nimmt die Liste heraus
        for (i, want) in [(input(Some("Zäune"), None), "Hof"), (input(None, Some("Büro")), "Büro"), (input(None, Some("")), "")] {
            update_list(State(st.clone()), main(), Path(id), i).await.unwrap();
            assert_eq!(group().await, want);
        }
        let log: Vec<(Option<String>, Option<String>)> =
            sqlx::query_as("SELECT old, new FROM changes WHERE kind = 'todo_list' AND field = 'group' ORDER BY id").fetch_all(&st.pool).await.unwrap();
        assert_eq!(log, [(Some("Hof".into()), Some("Büro".into())), (Some("Büro".into()), None)]);
    }

    #[tokio::test]
    async fn private_lists() {
        use crate::push::tests::{browser, fake, wait_for};
        let (st, _rx) = test_state().await;
        let s = || State(st.clone());
        sqlx::query("INSERT INTO users (id, name, password_hash, admin, created_at) VALUES (1, 'Anna', '', 0, 1), (2, 'Chef', '', 1, 1)").execute(&st.pool).await.unwrap();
        let anna = || Extension(CurrentUser { id: 1, name: "Anna".into(), admin: false, scoped: false });
        let chef = || Extension(CurrentUser { id: 2, name: "Chef".into(), admin: true, scoped: false });
        let input = |private| TodoListInput { name: Some("Geheim".into()), color: None, private: Some(private), group: None };
        let sees = |user: i64| { let st = st.clone(); async move { load(&st.pool, &Rights::full(), user).await.unwrap() } };

        let list = create_list(s(), anna(), Json(input(true))).await.unwrap().0;
        let new = |list, assignee| TodoInput { title: "Geschenk".into(), list_id: Some(list), assignee_id: assignee, due: Some("2026-03-04".into()), ..Default::default() };
        let id = create(s(), Rights::full(), anna(), Json(new(list, None))).await.unwrap().0;
        let own = sees(1).await;
        assert_eq!((own.lists.len(), own.lists[1].private, own.todos.len()), (2, true, 1));
        let column = own.lists[1].columns[0].id;

        // Alle anderen, auch Verwalter und Hauptanmeldung: nichts zu sehen und nichts zu ändern
        for (n, other) in [(2, chef()), (0, Extension(CurrentUser::main()))] {
            let t = sees(n).await;
            assert_eq!((t.lists.len(), t.todos.len()), (1, 0));
            let o = || other.clone();
            let name = || Json(TodoColumnInput { name: Some("x".into()), index: None });
            assert!(create(s(), Rights::full(), o(), Json(new(list, None))).await.is_err());
            assert!(update(s(), Rights::full(), o(), Path(id), Json(TodoUpdate { note: Some("x".into()), ..Default::default() })).await.is_err());
            assert!(move_to(s(), o(), Path(id), Json(TodoMove { column_id: column, before: None })).await.is_err());
            assert!(delete(s(), o(), Path(id)).await.is_err());
            assert!(update_list(s(), o(), Path(list), Json(input(false))).await.is_err());
            assert!(delete_list(s(), o(), Path(list)).await.is_err());
            assert!(create_column(s(), o(), Path(list), name()).await.is_err());
            assert!(update_column(s(), o(), Path(column), name()).await.is_err());
            assert!(delete_column(s(), o(), Path(column)).await.is_err());
            // Eigenes nicht in die fremde Liste schieben
            let mine = add(&st, "Offen").await;
            assert!(update(s(), Rights::full(), o(), Path(mine), Json(TodoUpdate { list_id: Some(list), ..Default::default() })).await.is_err());
            delete(s(), o(), Path(mine)).await.unwrap();
        }

        // Fälliges aus der privaten Liste nur an sie
        let (base, seen) = fake().await;
        for (path, user) in [("anna", 1), ("chef", 2), ("haupt", 0)] {
            browser(&st, format!("{base}/{path}"), "", true).await;
            sqlx::query("UPDATE push_devices SET user_id = NULLIF(?, 0) WHERE endpoint LIKE '%/' || ?").bind(user).bind(path).execute(&st.pool).await.unwrap();
        }
        sqlx::query("UPDATE push_settings SET todos_day = '2026-03-03'").execute(&st.pool).await.unwrap();
        remind(&st, date_to_ts("2026-03-04").unwrap() + 8 * 3600).await.unwrap();
        wait_for(&seen, 1).await;
        assert_eq!(seen.lock().unwrap().remove(0).0, "/anna");

        // Nicht anderen zuweisen, weder dort noch beim Hineinschieben
        assert!(create(s(), Rights::full(), anna(), Json(new(list, Some(2)))).await.is_err());
        let give = TodoUpdate { assignee_id: Some(2), ..Default::default() };
        assert!(update(s(), Rights::full(), anna(), Path(id), Json(give)).await.is_err());
        let moved = add(&st, "Zaun").await;
        let u = TodoUpdate { assignee_id: Some(2), my_day: Some("2026-03-04".into()), ..Default::default() };
        update(s(), Rights::full(), chef(), Path(moved), Json(u)).await.unwrap();
        update(s(), Rights::full(), anna(), Path(moved), Json(TodoUpdate { list_id: Some(list), ..Default::default() })).await.unwrap();
        assert_eq!(sees(1).await.todos.iter().find(|t| t.id == moved).unwrap().assignee_id, None);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM todo_days").fetch_one(&st.pool).await.unwrap(), 0);

        // Teilen und wieder privat; eine gemeinsame Liste muss bleiben
        update_list(s(), anna(), Path(list), Json(input(false))).await.unwrap();
        assert_eq!(sees(2).await.todos.len(), 2);
        // Gemeinsames nehmen nur Verwalter weg; umbenennen darf jeder
        assert_eq!(update_list(s(), anna(), Path(list), Json(input(true))).await.unwrap_err().status, StatusCode::FORBIDDEN);
        assert_eq!(delete_list(s(), anna(), Path(list)).await.unwrap_err().status, StatusCode::FORBIDDEN);
        update_list(s(), anna(), Path(list), Json(input(false))).await.unwrap();
        update_list(s(), chef(), Path(1), Json(input(true))).await.unwrap();
        assert_eq!(update_list(s(), chef(), Path(list), Json(input(true))).await.unwrap_err().status, StatusCode::BAD_REQUEST);
        assert_eq!(delete_list(s(), chef(), Path(list)).await.unwrap_err().status, StatusCode::BAD_REQUEST);
        // Eigene private Listen darf jeder löschen
        let own = create_list(s(), anna(), Json(input(true))).await.unwrap().0;
        delete_list(s(), anna(), Path(own)).await.unwrap();
        assert_eq!(sees(1).await.lists.len(), 1);
        // Ohne Angabe nie in eine private Liste
        assert_eq!(one(&st, add(&st, "A").await).await.list_id, list);
        delete_list(s(), chef(), Path(1)).await.unwrap();
        cleanup_test_state(&st);
    }

    #[test]
    fn next_dates() {
        let next = |due: &str, day, r: &str, today: &str| next_due(due, day, r, today).unwrap();
        assert_eq!(next("2026-03-04", 4, "1d", "2026-03-04"), "2026-03-05");
        // Zu früh erledigt: nach dem Termin; verspätet: nicht in der Vergangenheit, im Rhythmus
        assert_eq!(next("2026-03-09", 9, "1w", "2026-03-04"), "2026-03-16");
        assert_eq!(next("2026-03-02", 2, "2w", "2026-03-20"), "2026-03-30");
        assert_eq!(next("2026-03-02", 2, "1w", "2026-03-09"), "2026-03-16");
        // Freitag -> Montag
        assert_eq!(next("2026-03-06", 6, "1t", "2026-03-06"), "2026-03-09");
        // Monatsende bleibt Monatsende
        assert_eq!(next("2026-01-31", 31, "1m", "2026-01-31"), "2026-02-28");
        assert_eq!(next("2026-02-28", 31, "1m", "2026-02-28"), "2026-03-31");
        assert_eq!(next("2026-11-15", 15, "3m", "2026-11-15"), "2027-02-15");
        assert_eq!(next("2024-02-29", 29, "1y", "2024-02-29"), "2025-02-28");
        assert_eq!(next("2027-02-28", 29, "1y", "2027-02-28"), "2028-02-29");
        for bad in ["", "w", "0d", "+1d", "1x", "2t", "999d", "1ä"] {
            assert!(shared::parse_repeat(bad).is_none(), "{bad}");
        }
    }

    #[tokio::test]
    async fn repeating() {
        let (st, _rx) = test_state().await;
        let done = |d| TodoUpdate { done: Some(d), ..Default::default() };
        let today = local_date_time(now()).0;
        let tomorrow = fmt_date(date_to_ts(&today).unwrap() + 86400);
        let id = add(&st, "Füttern").await;
        assert!(change(&st, id, TodoUpdate { repeat: Some("oft".into()), ..Default::default() }).await.is_err());
        // Ohne Datum: ab heute
        let steps = vec![TodoStep { title: "Kälber".into(), done: true }];
        change(&st, id, TodoUpdate { repeat: Some("1d".into()), steps: Some(steps), starred: Some(true), ..Default::default() }).await.unwrap();
        assert_eq!(one(&st, id).await.due.as_deref(), Some(today.as_str()));

        change(&st, id, done(true)).await.unwrap();
        change(&st, id, done(true)).await.unwrap();
        let t = all(&st).await.todos;
        assert_eq!(t.len(), 2);
        let next = t[0].clone();
        assert_eq!((next.due.as_deref(), next.repeat.as_deref(), next.starred), (Some(tomorrow.as_str()), Some("1d"), true));
        assert!(!next.steps[0].done && t[1].repeat.is_none() && t[1].is_done());

        // Versehentlich abgehakt: Die nächste verschwindet wieder …
        change(&st, id, done(false)).await.unwrap();
        let t = all(&st).await.todos;
        assert_eq!((t.len(), t[0].id, t[0].repeat.as_deref()), (1, id, Some("1d")));
        // … auch beim Zurückschieben im Board
        change(&st, id, done(true)).await.unwrap();
        let col = t[0].column_id;
        shift(&st, id, col, None).await.unwrap();
        assert_eq!(all(&st).await.todos.len(), 1);
        // … aber nicht, wenn sie schon geändert wurde
        change(&st, id, done(true)).await.unwrap();
        let next = all(&st).await.todos[0].id;
        change(&st, next, TodoUpdate { note: Some("neu".into()), ..Default::default() }).await.unwrap();
        change(&st, id, done(false)).await.unwrap();
        assert_eq!(all(&st).await.todos.len(), 2);
        assert_eq!((one(&st, id).await.repeat, one(&st, next).await.repeat.as_deref()), (None, Some("1d")));

        // Datum entfernt: keine Wiederholung mehr
        change(&st, next, TodoUpdate { due: Some(String::new()), ..Default::default() }).await.unwrap();
        assert_eq!(one(&st, next).await.repeat, None);
        change(&st, next, done(true)).await.unwrap();
        assert_eq!(all(&st).await.todos.len(), 2);
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn notifications() {
        use crate::push::tests::{browser, fake, wait_for};
        let (st, _rx) = test_state().await;
        let (base, seen) = fake().await;
        sqlx::query("INSERT INTO users (id, name, password_hash, active, created_at) VALUES (1, 'Anna', '', 1, 1), (2, 'Ben', '', 1, 1), (3, 'Weg', '', 0, 1)")
            .execute(&st.pool)
            .await
            .unwrap();
        let anna = browser(&st, format!("{base}/anna"), "", true).await;
        for b in ["haupt", "ben", "weg", "stumm"] {
            browser(&st, format!("{base}/{b}x"), "", true).await;
        }
        for (path, user, todos) in [("anna", 1, 1), ("benx", 2, 1), ("wegx", 3, 1), ("stummx", 1, 0)] {
            sqlx::query("UPDATE push_devices SET user_id = ?, todos = ? WHERE endpoint LIKE '%/' || ?").bind(user).bind(todos).bind(path).execute(&st.pool).await.unwrap();
        }
        let paths = || {
            let mut v: Vec<String> = seen.lock().unwrap().drain(..).map(|s| s.0).collect();
            v.sort();
            v
        };

        // Zuweisen meldet sich beim neuen Zuständigen, einmal
        let id = add(&st, "Zaun").await;
        let give = |a| TodoUpdate { assignee_id: Some(a), due: Some("2026-03-04".into()), ..Default::default() };
        change(&st, id, give(1)).await.unwrap();
        change(&st, id, give(1)).await.unwrap();
        wait_for(&seen, 1).await;
        let body = seen.lock().unwrap()[0].2.clone();
        let m = anna.open(&body);
        assert_eq!(m["body"], "Zaun\nFällig am 04.03.2026");
        assert_eq!(m["url"], format!("/#/aufgaben/mir/aufgabe/{id}"));
        assert_eq!(paths(), ["/anna"]);
        // Sich selbst: nichts
        let ben = CurrentUser { id: 2, name: "Ben".into(), admin: false, scoped: false };
        update(State(st.clone()), Rights::full(), Extension(ben), Path(id), Json(give(2))).await.unwrap();
        change(&st, id, give(1)).await.unwrap();
        wait_for(&seen, 1).await;
        assert_eq!(paths(), ["/anna"]);

        // Morgens (Winterzeit: 6 Uhr UTC = 7 Uhr)
        let at = |day: &str, hour: i64| date_to_ts(day).unwrap() + hour * 3600;
        remind(&st, at("2026-03-03", 12)).await.unwrap();
        remind(&st, at("2026-03-04", 5)).await.unwrap();
        wait_for(&seen, 0).await;
        remind(&st, at("2026-03-04", 6)).await.unwrap();
        remind(&st, at("2026-03-04", 7)).await.unwrap();
        wait_for(&seen, 1).await;
        assert_eq!(paths(), ["/anna"]);
        // Nur Überfälliges: keine neue Nachricht
        remind(&st, at("2026-03-05", 8)).await.unwrap();
        wait_for(&seen, 0).await;
        // Ohne Zuständigen: an alle Aktiven; auch nach Tagen ohne Server
        let all_of = add(&st, "Wasser").await;
        change(&st, all_of, TodoUpdate { due: Some("2026-03-06".into()), ..Default::default() }).await.unwrap();
        remind(&st, at("2026-03-08", 8)).await.unwrap();
        wait_for(&seen, 3).await;
        assert_eq!(paths(), ["/anna", "/benx", "/hauptx"]);

        // Hauptanmeldung zugewiesen: Nachricht nur an sie, beim Zuweisen und wenn es fällig wird
        let ben = CurrentUser { id: 2, name: "Ben".into(), admin: false, scoped: false };
        let u = TodoUpdate { assignee_id: Some(MAIN_ASSIGNEE), due: Some("2026-03-10".into()), ..Default::default() };
        update(State(st.clone()), Rights::full(), Extension(ben), Path(all_of), Json(u.clone())).await.unwrap();
        change(&st, all_of, u).await.unwrap();
        wait_for(&seen, 1).await;
        assert_eq!(paths(), ["/hauptx"]);
        remind(&st, at("2026-03-10", 8)).await.unwrap();
        wait_for(&seen, 1).await;
        assert_eq!(paths(), ["/hauptx"]);

        let row = |id, t: &str, d: &str| (id, t.to_string(), d.to_string());
        let m = due_message(&[row(1, "A", "2026-03-04"), row(2, "B", "2026-03-01")], "2026-03-04");
        assert_eq!((m.title.as_str(), m.body.as_str()), ("2 Aufgaben fällig", "A\nB (überfällig)"));
        cleanup_test_state(&st);
    }

    /// Knöpfe in der Erinnerung: ohne Anmeldung, aber nur mit dem Schlüssel aus der Nachricht
    #[tokio::test]
    async fn reminder_buttons() {
        use crate::api::users::tests::call;
        use crate::push::tests::{browser, fake, wait_for};
        use serde_json::{json, Value};
        let (st, _rx) = test_state().await;
        let app = crate::api::router(st.clone());
        let (base, seen) = fake().await;
        sqlx::query("INSERT INTO users (id, name, password_hash, active, created_at) VALUES (1, 'Anna', '', 1, 1)").execute(&st.pool).await.unwrap();
        let anna = browser(&st, format!("{base}/anna"), "", true).await;
        browser(&st, format!("{base}/haupt"), "", true).await;
        sqlx::query("UPDATE push_devices SET user_id = 1 WHERE endpoint LIKE '%/anna'").execute(&st.pool).await.unwrap();
        let nine = date_to_ts("2099-03-04").unwrap() + 8 * 3600;
        let id = add(&st, "Zaun").await;
        change(&st, id, TodoUpdate { due: Some("2099-03-04".into()), repeat: Some("1d".into()), remind: Some("2099-03-04T09:00".into()), ..Default::default() }).await.unwrap();
        remind_single(&st, nine).await.unwrap();
        wait_for(&seen, 2).await;
        let body = seen.lock().unwrap().drain(..).find(|s| s.0 == "/anna").unwrap().2;
        let key = anna.open(&body)["todo"].as_str().unwrap().to_string();
        let press = |key: &str, action: &str| {
            let (app, i) = (app.clone(), json!({ "key": key, "action": action }));
            async move { call(&app, "POST", "/api/public/todo-action", "", i).await.0 }
        };
        let ok = StatusCode::NO_CONTENT;

        // Gefälscht oder für eine andere Aufgabe
        let other = add(&st, "Andere").await;
        let p: Vec<&str> = key.split('.').collect();
        for bad in ["", "1.2.3", &format!("{}.{other}.{}.{}", p[0], p[2], p[3]), &format!("{}.{}.{}9.{}", p[0], p[1], p[2], p[3]), &format!("2.{}.{}.{}", p[1], p[2], p[3])] {
            assert_eq!(press(bad, "done").await, StatusCode::FORBIDDEN, "{bad}");
        }
        assert_eq!(press(&key, "delete").await, StatusCode::BAD_REQUEST);

        // Später: nur Anna, die Erinnerung der Aufgabe bleibt
        let again = |user: i64| {
            let st = st.clone();
            async move { load(&st.pool, &Rights::full(), user).await.unwrap().todos.into_iter().find(|t| t.id == id).unwrap().remind_again }
        };
        assert_eq!(press(&key, "later").await, ok);
        assert!(again(1).await.is_some() && again(0).await.is_none());
        assert_eq!(one(&st, id).await.remind.as_deref(), Some("2099-03-04T09:00"));
        remind_single(&st, now() + 3500).await.unwrap();
        wait_for(&seen, 0).await;
        remind_single(&st, now() + 3700).await.unwrap();
        remind_single(&st, now() + 3800).await.unwrap();
        wait_for(&seen, 1).await;
        assert_eq!(seen.lock().unwrap().remove(0).0, "/anna");
        assert!(again(1).await.is_none());

        // Erledigt: wie abgehakt, zweimal schadet nicht; verschoben ist es dann auch nicht mehr
        assert_eq!(press(&key, "later").await, ok);
        assert_eq!(press(&key, "done").await, ok);
        assert_eq!(press(&key, "done").await, ok);
        assert_eq!(press(&key, "later").await, ok);
        assert!(one(&st, id).await.is_done() && again(1).await.is_none());
        assert_eq!(all(&st).await.todos.iter().filter(|t| t.title == "Zaun").count(), 2);
        let v = history::of(&st.pool, Kind::Todo, id).await.unwrap();
        assert_eq!((v[0].field.as_str(), v[0].actor.as_str()), ("done", "Anna"));

        // Privat geworden, gesperrt, abgemeldet
        change(&st, id, TodoUpdate { done: Some(false), ..Default::default() }).await.unwrap();
        assert_eq!(press(&key, "later").await, ok);
        let set = |sql: &'static str| sqlx::query(sql).execute(&st.pool);
        set("UPDATE todo_lists SET private_to = 0").await.unwrap();
        assert_eq!(press(&key, "done").await, StatusCode::NOT_FOUND);
        remind_single(&st, now() + 3700).await.unwrap();
        wait_for(&seen, 0).await;
        set("UPDATE todo_lists SET private_to = NULL").await.unwrap();
        set("UPDATE users SET active = 0").await.unwrap();
        assert_eq!(press(&key, "done").await, StatusCode::FORBIDDEN);
        set("UPDATE users SET active = 1").await.unwrap();
        set("DELETE FROM push_devices WHERE user_id = 1").await.unwrap();
        assert_eq!(press(&key, "done").await, StatusCode::FORBIDDEN);
        assert_eq!(call(&app, "GET", "/api/public/todo-action", "", Value::Null).await.0, StatusCode::METHOD_NOT_ALLOWED);
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn single_reminders() {
        use crate::push::tests::{browser, fake, wait_for};
        let (st, _rx) = test_state().await;
        let (base, seen) = fake().await;
        sqlx::query("INSERT INTO users (id, name, password_hash, active, created_at) VALUES (1, 'Anna', '', 1, 1)").execute(&st.pool).await.unwrap();
        let anna = browser(&st, format!("{base}/anna"), "", true).await;
        browser(&st, format!("{base}/haupt"), "", true).await;
        sqlx::query("UPDATE push_devices SET user_id = 1 WHERE endpoint LIKE '%/anna'").execute(&st.pool).await.unwrap();
        let paths = || {
            let mut v: Vec<String> = seen.lock().unwrap().drain(..).map(|s| s.0).collect();
            v.sort();
            v
        };
        for bad in ["2099-03-04", "2099-03-04T24:00", "2099-03-04T09:60", "2099-02-30T09:00", "2099-03-04T9:00", "2099-03-04 09:00", "2099-03-04T0é:0"] {
            assert!(clean_remind(Some(bad)).is_err(), "{bad}");
        }
        let at = |r: &str| TodoUpdate { remind: Some(r.into()), ..Default::default() };
        // 8 Uhr UTC = 9 Uhr im Winter
        let nine = date_to_ts("2099-03-04").unwrap() + 8 * 3600;
        let id = add(&st, "Zaun").await;
        change(&st, id, TodoUpdate { due: Some("2099-03-05".into()), repeat: Some("1w".into()), ..at("2099-03-04T09:00") }).await.unwrap();
        assert_eq!(one(&st, id).await.remind.as_deref(), Some("2099-03-04T09:00"));
        remind_single(&st, nine - 60).await.unwrap();
        wait_for(&seen, 0).await;
        remind_single(&st, nine).await.unwrap();
        remind_single(&st, nine + 60).await.unwrap();
        wait_for(&seen, 2).await;
        let body = seen.lock().unwrap().iter().find(|s| s.0 == "/anna").unwrap().2.clone();
        let m = anna.open(&body);
        assert_eq!((m["title"].as_str(), m["body"].as_str()), (Some("Erinnerung"), Some("Zaun\nFällig am 05.03.2099")));
        assert_eq!(m["url"], format!("/#/aufgaben/alle/aufgabe/{id}"));
        assert_eq!(paths(), ["/anna", "/haupt"]);

        // Neu gestellt, nur an die Zuständige
        change(&st, id, TodoUpdate { assignee_id: Some(1), ..at("2099-03-04T10:00") }).await.unwrap();
        wait_for(&seen, 1).await;
        paths();
        remind_single(&st, nine + 3600).await.unwrap();
        wait_for(&seen, 1).await;
        assert_eq!(paths(), ["/anna"]);

        // Die nächste erinnert wieder einen Tag vorher
        change(&st, id, TodoUpdate { done: Some(true), ..Default::default() }).await.unwrap();
        let next = all(&st).await.todos.into_iter().find(|t| t.id != id).unwrap();
        assert_eq!((next.due.as_deref(), next.remind.as_deref()), (Some("2099-03-12"), Some("2099-03-11T10:00")));
        assert_eq!(shift_remind("2026-02-28T07:30", "2026-03-01", "2026-04-01").as_deref(), Some("2026-03-31T07:30"));
        // Erledigtes schweigt, auch nach dem Wiederöffnen; Vergangenes meldet sich nicht sofort
        change(&st, next.id, TodoUpdate { repeat: Some(String::new()), done: Some(true), ..Default::default() }).await.unwrap();
        remind_single(&st, nine + 8 * 86400).await.unwrap();
        change(&st, next.id, TodoUpdate { done: Some(false), ..Default::default() }).await.unwrap();
        change(&st, id, at("2020-01-01T08:00")).await.unwrap();
        change(&st, id, TodoUpdate { done: Some(false), ..Default::default() }).await.unwrap();
        remind_single(&st, nine + 9 * 86400).await.unwrap();
        wait_for(&seen, 0).await;
        change(&st, id, at("")).await.unwrap();
        assert!(one(&st, id).await.remind.is_none());

        // Private Liste: nur an die Besitzerin
        let mut c = st.pool.acquire().await.unwrap();
        let list = insert_list(&mut c, "Meins", None, Some(1)).await.unwrap();
        drop(c);
        let new = TodoInput { title: "Geheim".into(), list_id: Some(list), remind: Some("2099-05-01T09:00".into()), ..Default::default() };
        let owner = CurrentUser { id: 1, name: "Anna".into(), admin: false, scoped: false };
        let _ = create(State(st.clone()), Rights::full(), Extension(owner), Json(new)).await.unwrap();
        remind_single(&st, date_to_ts("2099-05-02").unwrap()).await.unwrap();
        wait_for(&seen, 1).await;
        assert_eq!(paths(), ["/anna"]);
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn fields_and_links() {
        let (st, _rx) = test_state().await;
        let doc: i64 = sqlx::query_scalar(
            "INSERT INTO documents (title, original_filename, mime, size, sha256, created_at, updated_at) VALUES ('Rechnung', 'r.pdf', 'x', 1, 'x', 1, 1) RETURNING id",
        )
        .fetch_one(&st.pool)
        .await
        .unwrap();
        let cow: i64 = sqlx::query_scalar("INSERT INTO farm_objects (kind, name, created_at) VALUES ('animal', 'Berta', 1) RETURNING id")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        let input = TodoInput { title: "Zahlen".into(), document_ids: vec![doc, 999], farm_ids: vec![cow], ..Default::default() };
        let id = create(State(st.clone()), Rights::full(), Extension(CurrentUser::main()), Json(input)).await.unwrap().0;
        let t = one(&st, id).await;
        assert_eq!((t.documents.len(), t.farm_ids.as_slice()), (1, [cow].as_slice()));

        let steps = vec![TodoStep { title: "a".into(), done: true }, TodoStep { title: " ".into(), done: false }];
        change(&st, id, TodoUpdate { due: Some("2026-01-15".into()), steps: Some(steps), ..Default::default() }).await.unwrap();
        let t = one(&st, id).await;
        assert_eq!(t.steps, [TodoStep { title: "a".into(), done: true }]);
        assert!(t.is_due("2026-01-15") && !t.is_due("2026-01-14"));
        // Ein Fehler lässt alles beim Alten
        let bad = TodoUpdate { title: Some("Neu".into()), due: Some("morgen".into()), ..Default::default() };
        assert!(change(&st, id, bad).await.is_err());
        assert_eq!(one(&st, id).await.title, "Zahlen");
        change(&st, id, TodoUpdate { due: Some(String::new()), ..Default::default() }).await.unwrap();
        assert_eq!(one(&st, id).await.due, None);

        // Papierkorb blendet die Verknüpfung nur aus
        sqlx::query("UPDATE documents SET deleted_at = 1").execute(&st.pool).await.unwrap();
        assert!(one(&st, id).await.documents.is_empty());
        sqlx::query("UPDATE documents SET deleted_at = NULL").execute(&st.pool).await.unwrap();
        assert_eq!(one(&st, id).await.documents[0].title, "Rechnung");
        // Endgültig gelöscht: Die Aufgabe bleibt
        sqlx::query("DELETE FROM documents").execute(&st.pool).await.unwrap();
        sqlx::query("DELETE FROM farm_objects").execute(&st.pool).await.unwrap();
        let t = one(&st, id).await;
        assert!(t.documents.is_empty() && t.farm_ids.is_empty());
        cleanup_test_state(&st);
    }
}
