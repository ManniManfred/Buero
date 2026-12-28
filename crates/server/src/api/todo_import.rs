// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Aufgaben aus Microsoft To Do übernehmen (Microsoft Graph).
//!
//! Die Anmeldung läuft wie bei der Sicherung nach OneDrive über einen Code und
//! dieselbe App-Registrierung, aber nur mit Leserecht auf die Aufgaben. Zugang
//! und geholte Aufgaben stehen nur im Speicher und verfallen nach `KEEP`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use axum::extract::State;
use axum::http::StatusCode;
use axum::{Extension, Json};
use futures_util::{StreamExt, TryStreamExt};
use serde_json::Value;
use shared::{OneDriveLogin, TodoImport, TodoImportInput, TodoImportList, TodoImportResult, TodoImportStart, TodoStep};

use super::todos::{add_steps, insert_list, top};
use crate::auth::CurrentUser;
use crate::blink::local_date_time;
use crate::error::{AppError, AppResult};
use crate::history::{self, Kind};
use crate::onedrive::{self, Device};
use crate::state::AppState;
use crate::util::{now, valid_date};

const SCOPE: &str = "Tasks.Read";
/// So lange bleiben geholte Aufgaben zur Auswahl stehen
const KEEP: Duration = Duration::from_secs(30 * 60);
const PARALLEL: usize = 4;

#[derive(Debug, Clone, Default, PartialEq)]
struct Task {
    source: String,
    title: String,
    note: String,
    due: Option<String>,
    remind: Option<String>,
    repeat: Option<String>,
    starred: bool,
    steps: Vec<TodoStep>,
    created_at: i64,
    done_at: Option<i64>,
    adjusted: bool,
    attachments: bool,
}

struct List {
    id: String,
    name: String,
    /// Älteste zuerst
    tasks: Vec<Task>,
}

#[derive(Default)]
struct Session {
    id: u64,
    login: Option<OneDriveLogin>,
    phase: String,
    error: String,
    lists: Option<Arc<Vec<List>>>,
}

/// Je Person (0 = Hauptanmeldung) höchstens ein Import
static SESSIONS: Mutex<Option<HashMap<i64, Session>>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(1);

fn sessions<R>(f: impl FnOnce(&mut HashMap<i64, Session>) -> R) -> R {
    f(SESSIONS.lock().unwrap().get_or_insert_with(HashMap::new))
}

/// Ändert den Import, falls er noch läuft; sonst `false`
fn alter(user: i64, id: u64, f: impl FnOnce(&mut Session)) -> bool {
    sessions(|s| s.get_mut(&user).filter(|s| s.id == id).map(f).is_some())
}

pub async fn status(State(st): State<AppState>, Extension(me): Extension<CurrentUser>) -> AppResult<Json<TodoImport>> {
    let (client_id, business) = onedrive::registration(&st).await?;
    let (mut out, lists) = sessions(|s| match s.get(&me.id) {
        Some(s) => (TodoImport { login: s.login.clone(), phase: s.phase.clone(), error: s.error.clone(), ..Default::default() }, s.lists.clone()),
        None => Default::default(),
    });
    out.ready = !client_id.is_empty();
    out.business = business;
    if let Some(lists) = lists {
        let known: HashSet<String> =
            sqlx::query_scalar("SELECT source_id FROM todo_imports WHERE user_id = ?").bind(me.id).fetch_all(&st.pool).await?.into_iter().collect();
        let count = |l: &List, f: &dyn Fn(&Task) -> bool| l.tasks.iter().filter(|t| f(t)).count() as i64;
        out.lists = Some(
            lists
                .iter()
                .map(|l| TodoImportList {
                    id: l.id.clone(),
                    name: l.name.clone(),
                    open: count(l, &|t| t.done_at.is_none() && !known.contains(&t.source)),
                    done: count(l, &|t| t.done_at.is_some() && !known.contains(&t.source)),
                    known: count(l, &|t| known.contains(&t.source)),
                })
                .collect(),
        );
    }
    Ok(Json(out))
}

pub async fn start(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Json(i): Json<TodoImportStart>) -> AppResult<StatusCode> {
    let (client_id, _) = onedrive::registration(&st).await?;
    if client_id.is_empty() {
        return Err(AppError::bad_request("Ein Verwalter muss zuerst die Anwendungs-ID eintragen"));
    }
    let device = Device::request(&st, &client_id, i.business, SCOPE).await.map_err(|e| AppError::bad_request(format!("{e:#}")))?;
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    sessions(|s| s.insert(me.id, Session { id, login: Some(device.login.clone()), ..Default::default() }));
    tokio::spawn(async move {
        let user = me.id;
        let res = tokio::select! {
            r = fetch(&st, user, id, device) => r,
            _ = st.restart.cancelled() => return,
        };
        let kept = alter(user, id, |s| {
            s.login = None;
            s.phase.clear();
            match res {
                Ok(lists) => s.lists = lists.map(Arc::new),
                Err(e) => s.error = format!("{e:#}"),
            }
        });
        if kept {
            tokio::time::sleep(KEEP).await;
            sessions(|s| {
                if s.get(&user).is_some_and(|s| s.id == id) {
                    s.remove(&user);
                }
            });
        }
    });
    Ok(StatusCode::ACCEPTED)
}

pub async fn cancel(Extension(me): Extension<CurrentUser>) -> StatusCode {
    sessions(|s| s.remove(&me.id));
    StatusCode::NO_CONTENT
}

pub async fn run(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Json(i): Json<TodoImportInput>) -> AppResult<Json<TodoImportResult>> {
    let gone = || AppError::bad_request("Die geholten Aufgaben sind nicht mehr da – bitte erneut anmelden");
    let (id, lists) = sessions(|s| s.get(&me.id).and_then(|s| Some((s.id, s.lists.clone()?)))).ok_or_else(gone)?;
    let private_to = i.private.then_some(me.id);
    let mut out = TodoImportResult::default();
    let (mut new_lists, mut new_todos) = (Vec::new(), Vec::new());
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let mut known: HashSet<String> =
        sqlx::query_scalar("SELECT source_id FROM todo_imports WHERE user_id = ?").bind(me.id).fetch_all(&mut *tx).await?.into_iter().collect();
    for l in lists.iter().filter(|l| i.lists.contains(&l.id)) {
        let tasks: Vec<&Task> = l.tasks.iter().filter(|t| (i.done || t.done_at.is_none()) && known.insert(t.source.clone())).collect();
        if tasks.is_empty() {
            continue;
        }
        let found: Option<i64> = sqlx::query_scalar("SELECT id FROM todo_lists WHERE name = ? AND private_to IS ? ORDER BY id LIMIT 1")
            .bind(&l.name)
            .bind(private_to)
            .fetch_optional(&mut *tx)
            .await?;
        let list = match found {
            Some(id) => id,
            None => {
                let id = insert_list(&mut tx, &l.name, None, private_to).await?;
                new_lists.push(id);
                id
            }
        };
        let mut position = top(&mut tx, list).await?;
        for t in tasks {
            let todo: i64 = sqlx::query_scalar(
                "INSERT INTO todos (list_id, title, note, due, remind, reminded, repeat, starred, position, created_at, done_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
            )
            .bind(list)
            .bind(&t.title)
            .bind(&t.note)
            .bind(&t.due)
            .bind(&t.remind)
            // Vergangenes hat Microsoft schon gemeldet
            .bind(t.remind.as_ref().is_some_and(|r| *r <= super::todos::minute(now())))
            .bind(&t.repeat)
            .bind(t.starred)
            .bind(position)
            .bind(t.created_at)
            .bind(t.done_at)
            .fetch_one(&mut *tx)
            .await?;
            position -= 1;
            add_steps(&mut tx, todo, &t.steps).await?;
            sqlx::query("INSERT INTO todo_imports (user_id, source_id, todo_id) VALUES (?, ?, ?)").bind(me.id).bind(&t.source).bind(todo).execute(&mut *tx).await?;
            new_todos.push(todo);
            out.adjusted += t.adjusted as i64;
            out.attachments += t.attachments as i64;
        }
    }
    tx.commit().await?;
    out.todos = new_todos.len() as i64;
    out.lists = new_lists.len() as i64;
    history::event(&st.pool, Kind::TodoList, &new_lists, "created", None).await;
    history::event(&st.pool, Kind::Todo, &new_todos, "created", None).await;
    sessions(|s| {
        if s.get(&me.id).is_some_and(|s| s.id == id) {
            s.remove(&me.id);
        }
    });
    Ok(Json(out))
}

// ---------------------------------------------------------------------------
// Microsoft Graph

struct Graph<'a> {
    st: &'a AppState,
    token: String,
}

impl Graph<'_> {
    /// `None`: Microsoft lehnt die Anfrage in dieser Form ab (400)
    async fn get(&self, url: &str) -> Result<Option<Value>> {
        let mut n = 0;
        loop {
            let res = self.st.http.get(url).bearer_auth(&self.token).timeout(Duration::from_secs(60)).send().await;
            n += 1;
            let wait = match res {
                Ok(r) if r.status().is_success() => return Ok(Some(r.json().await.map_err(onedrive::net_error)?)),
                Ok(r) if r.status() == reqwest::StatusCode::BAD_REQUEST => return Ok(None),
                Ok(r) if onedrive::retryable(r.status()) && n < onedrive::ATTEMPTS => onedrive::backoff(n, Some(&r)),
                Ok(r) => {
                    let status = r.status().as_u16();
                    let v: Value = r.json().await.unwrap_or_default();
                    let e = &v["error"];
                    let msg: String = e["message"].as_str().or(e["code"].as_str()).unwrap_or("").chars().take(300).collect();
                    bail!("Microsoft To Do meldet Fehler {status}: {msg}");
                }
                Err(_) if n < onedrive::ATTEMPTS => onedrive::backoff(n, None),
                Err(e) => return Err(onedrive::net_error(e)),
            };
            tokio::time::sleep(wait).await;
        }
    }

    /// Alle Seiten einer Auflistung
    async fn all(&self, url: &str) -> Result<Option<Vec<Value>>> {
        let (mut url, mut out) = (url.to_string(), Vec::new());
        loop {
            let Some(mut v) = self.get(&url).await? else {
                if out.is_empty() {
                    return Ok(None);
                }
                bail!("Microsoft To Do liefert die Aufgaben nicht vollständig");
            };
            match v["value"].take() {
                Value::Array(a) => out.extend(a),
                _ => bail!("Unerwartete Antwort von Microsoft To Do"),
            }
            match v["@odata.nextLink"].as_str() {
                Some(next) => url = next.to_string(),
                None => return Ok(Some(out)),
            }
        }
    }
}

const REFUSED: &str = "Microsoft To Do lehnt die Anfrage ab";

/// Auf die Anmeldung warten, dann alles holen; `None`: abgebrochen
async fn fetch(st: &AppState, user: i64, id: u64, device: Device) -> Result<Option<Vec<List>>> {
    let Some(v) = device.wait(st, || alter(user, id, |_| {})).await? else { return Ok(None) };
    let token = v["access_token"].as_str().context("Antwort der Anmeldung ohne access_token")?.to_string();
    let g = Graph { st, token };
    let phase = |p: String| {
        alter(user, id, |s| {
            s.login = None;
            s.phase = p;
        })
    };
    phase("Listen".into());
    // Ohne `$top` liefert Microsoft unter Umständen nur die erste Seite
    let base = format!("{}/me/todo/lists", st.config.onedrive_graph_url);
    let lists = g.all(&format!("{base}?$top=100")).await?.context(REFUSED)?;
    let mut out = Vec::new();
    for l in &lists {
        let Some(list) = l["id"].as_str() else { continue };
        let name = Some(l["displayName"].as_str().unwrap_or("").trim()).filter(|n| !n.is_empty()).unwrap_or("Aufgaben").to_string();
        if !phase(name.clone()) {
            return Ok(None);
        }
        let url = format!("{base}/{list}/tasks?$top=100");
        let tasks = match g.all(&format!("{url}&$expand=checklistItems")).await? {
            Some(t) => t,
            None => g.all(&url).await?.context(REFUSED)?,
        };
        let (g, base) = (&g, &base);
        let mut tasks: Vec<Task> = futures_util::stream::iter(tasks)
            .map(|mut t| async move {
                let more = t["checklistItems@odata.nextLink"].as_str().is_some();
                if let (true, Some(id)) = (more || !t["checklistItems"].is_array(), t["id"].as_str()) {
                    let items = g.all(&format!("{base}/{list}/tasks/{id}/checklistItems?$top=100")).await?.context(REFUSED)?;
                    t["checklistItems"] = Value::Array(items);
                }
                anyhow::Ok(parse_task(&t))
            })
            .buffered(PARALLEL)
            .try_filter_map(|t| async move { Ok(t) })
            .try_collect()
            .await?;
        tasks.sort_by_key(|t| t.created_at);
        out.push(List { id: list.into(), name, tasks });
    }
    Ok(Some(out))
}

// ---------------------------------------------------------------------------
// Umrechnen

/// `dateTimeTimeZone` → (Tag, Uhrzeit) in deutscher Zeit. Microsoft liefert UTC, Mitternacht
/// in Deutschland also als 22 oder 23 Uhr des Vortags.
fn local(v: &Value) -> Option<(String, String)> {
    let s = v["dateTime"].as_str()?;
    if matches!(v["timeZone"].as_str(), None | Some("" | "UTC")) {
        return onedrive::parse_time(s).map(local_date_time);
    }
    let day = s.get(..10).filter(|d| valid_date(d))?;
    Some((day.into(), s.get(11..19).unwrap_or("00:00:00").into()))
}

fn german(day: &str) -> String {
    match (day.get(8..10), day.get(5..7), day.get(..4)) {
        (Some(d), Some(m), Some(y)) => format!("{d}.{m}.{y}"),
        _ => day.into(),
    }
}

fn parse_task(t: &Value) -> Option<Task> {
    let source = t["id"].as_str()?.to_string();
    let title = t["title"].as_str().unwrap_or("").trim();
    let content = t["body"]["content"].as_str().unwrap_or("");
    let html = t["body"]["contentType"].as_str().is_some_and(|c| c.eq_ignore_ascii_case("html"));
    let text = if html { crate::extract::strip_html(content) } else { content.replace("\r\n", "\n") };
    let mut note = vec![text.trim().to_string()];

    let done_at = (t["status"].as_str() == Some("completed")).then(|| {
        let done = &t["completedDateTime"];
        done["dateTime"].as_str().and_then(onedrive::parse_time).unwrap_or_else(now)
    });
    let mut due = local(&t["dueDateTime"]).map(|d| d.0);
    let (mut repeat, mut remind, mut adjusted) = (None, None, false);
    if done_at.is_none() {
        if t["recurrence"].is_object() {
            let (r, exact) = parse_recurrence(&t["recurrence"]);
            if !exact {
                adjusted = true;
                note.push(format!("Wiederholung in Microsoft To Do: {}", describe(&t["recurrence"])));
            }
            repeat = r;
            if repeat.is_some() && due.is_none() {
                due = Some(local_date_time(now()).0);
            }
        }
        if let (Some(true), Some((day, time))) = (t["isReminderOn"].as_bool(), local(&t["reminderDateTime"])) {
            remind = Some(format!("{day}T{}", &time[..5]));
        }
    }
    let attachments = t["hasAttachments"].as_bool() == Some(true);
    if attachments {
        note.push("Anhänge liegen noch in Microsoft To Do".into());
    }
    note.retain(|n| !n.is_empty());
    Some(Task {
        source,
        title: if title.is_empty() { "Ohne Titel".into() } else { title.into() },
        note: note.join("\n\n"),
        due,
        remind,
        repeat,
        starred: t["importance"].as_str() == Some("high"),
        steps: t["checklistItems"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| TodoStep { title: s["displayName"].as_str().unwrap_or("").into(), done: s["isChecked"].as_bool() == Some(true) })
            .collect(),
        created_at: t["createdDateTime"].as_str().and_then(onedrive::parse_time).unwrap_or_else(now),
        done_at,
        adjusted,
        attachments,
    })
}

fn days(p: &Value) -> Vec<&str> {
    p["daysOfWeek"].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

/// Wiederholung in der Form von [`shared::parse_repeat`] und ob sie genau passt
fn parse_recurrence(r: &Value) -> (Option<String>, bool) {
    let p = &r["pattern"];
    let n = p["interval"].as_i64().unwrap_or(1).max(1);
    let days = days(p);
    let workdays = days.len() == 5 && !days.contains(&"saturday") && !days.contains(&"sunday");
    let (repeat, exact) = match p["type"].as_str().unwrap_or("") {
        "daily" => (format!("{n}d"), true),
        "weekly" if n == 1 && days.len() == 7 => ("1d".into(), true),
        "weekly" if n == 1 && workdays => ("1t".into(), true),
        "weekly" => (format!("{n}w"), days.len() < 2),
        "absoluteMonthly" => (format!("{n}m"), true),
        "relativeMonthly" => (format!("{n}m"), false),
        "absoluteYearly" => (format!("{n}y"), true),
        "relativeYearly" => (format!("{n}y"), false),
        _ => return (None, false),
    };
    let endless = matches!(r["range"]["type"].as_str(), None | Some("noEnd"));
    let repeat = Some(repeat).filter(|r| shared::parse_repeat(r).is_some());
    let exact = exact && endless && repeat.is_some();
    (repeat, exact)
}

/// Wiederholung in Worten, z. B. „alle 2 Wochen am Montag und Freitag, bis 31.12.2026“
fn describe(r: &Value) -> String {
    let p = &r["pattern"];
    let n = p["interval"].as_i64().unwrap_or(1).max(1);
    let kind = p["type"].as_str().unwrap_or("");
    let every = |one: &str, many: &str| if n == 1 { one.to_string() } else { format!("alle {n} {many}") };
    let mut out = match kind {
        "daily" => every("jeden Tag", "Tage"),
        "weekly" => every("jede Woche", "Wochen"),
        "absoluteMonthly" | "relativeMonthly" => every("jeden Monat", "Monate"),
        "absoluteYearly" | "relativeYearly" => every("jedes Jahr", "Jahre"),
        other => format!("unbekannt ({other})"),
    };
    let names: Vec<&str> = days(p)
        .into_iter()
        .map(|d| match d {
            "monday" => "Montag",
            "tuesday" => "Dienstag",
            "wednesday" => "Mittwoch",
            "thursday" => "Donnerstag",
            "friday" => "Freitag",
            "saturday" => "Samstag",
            "sunday" => "Sonntag",
            other => other,
        })
        .collect();
    let names = match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} und {last}", rest.join(", ")),
        Some((last, _)) => last.to_string(),
        None => String::new(),
    };
    if kind.starts_with("relative") && !names.is_empty() {
        let index = match p["index"].as_str().unwrap_or("first") {
            "second" => "zweiten",
            "third" => "dritten",
            "fourth" => "vierten",
            "last" => "letzten",
            _ => "ersten",
        };
        out += &format!(" am {index} {names}");
    } else if kind == "weekly" && !names.is_empty() {
        out += &format!(" am {names}");
    }
    const MONTHS: [&str; 12] = ["Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August", "September", "Oktober", "November", "Dezember"];
    if let (true, Some(m)) = (kind == "relativeYearly", p["month"].as_u64().and_then(|m| MONTHS.get((m as usize).checked_sub(1)?))) {
        out += &format!(" im {m}");
    }
    let range = &r["range"];
    match range["type"].as_str() {
        Some("endDate") => out += &format!(", bis {}", german(range["endDate"].as_str().unwrap_or(""))),
        Some("numbered") => out += &format!(", insgesamt {}-mal", range["numberOfOccurrences"].as_i64().unwrap_or(0)),
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Request;
    use axum::response::{IntoResponse, Response};
    use serde_json::json;

    fn repeat(pattern: Value, range: Value) -> (Option<String>, bool, String) {
        let r = json!({ "pattern": pattern, "range": range });
        let (a, b) = parse_recurrence(&r);
        (a, b, describe(&r))
    }

    #[test]
    fn recurrence() {
        let end = json!({ "type": "noEnd", "endDate": "0001-01-01" });
        let get = |p: Value| repeat(p, end.clone());
        let is = |p: Value, r: &str| assert_eq!((get(p.clone()).0.as_deref(), get(p).1), (Some(r), true));
        is(json!({ "type": "daily", "interval": 3 }), "3d");
        is(json!({ "type": "weekly", "interval": 2, "daysOfWeek": ["monday"] }), "2w");
        is(json!({ "type": "weekly", "interval": 1, "daysOfWeek": ["monday", "tuesday", "wednesday", "thursday", "friday"] }), "1t");
        is(json!({ "type": "absoluteMonthly", "interval": 1, "dayOfMonth": 5 }), "1m");
        is(json!({ "type": "absoluteYearly", "interval": 1, "dayOfMonth": 5, "month": 3 }), "1y");
        assert_eq!(
            get(json!({ "type": "weekly", "interval": 1, "daysOfWeek": ["monday", "wednesday", "friday"] })),
            (Some("1w".into()), false, "jede Woche am Montag, Mittwoch und Freitag".into())
        );
        assert_eq!(
            get(json!({ "type": "relativeYearly", "interval": 1, "daysOfWeek": ["friday"], "index": "last", "month": 3 })),
            (Some("1y".into()), false, "jedes Jahr am letzten Freitag im März".into())
        );
        assert_eq!(get(json!({ "type": "daily", "interval": 999 })), (None, false, "alle 999 Tage".into()));
        assert_eq!(
            repeat(json!({ "type": "daily", "interval": 1 }), json!({ "type": "endDate", "endDate": "2026-12-31" })),
            (Some("1d".into()), false, "jeden Tag, bis 31.12.2026".into())
        );
    }

    #[test]
    fn dates() {
        let day = |t: &str, z: &str| local(&json!({ "dateTime": t, "timeZone": z })).unwrap().0;
        // Mitternacht in Deutschland, Winter und Sommer, sowie Mitternacht UTC
        assert_eq!(day("2026-03-03T23:00:00.0000000", "UTC"), "2026-03-04");
        assert_eq!(day("2026-07-03T22:00:00.0000000", "UTC"), "2026-07-04");
        assert_eq!(day("2026-07-04T00:00:00.0000000", "UTC"), "2026-07-04");
        assert_eq!(day("2026-07-04T00:00:00.0000000", "W. Europe Standard Time"), "2026-07-04");
        assert!(local(&Value::Null).is_none());
    }

    /// Nachgebautes Microsoft: `$expand` geht nur bei Liste A, bei B kommen Teilschritte einzeln
    async fn fake(State(base): State<String>, req: Request) -> Response {
        let (path, query) = (req.uri().path().to_string(), req.uri().query().unwrap_or("").to_string());
        let ok = |v: Value| Json(v).into_response();
        if path.ends_with("/devicecode") {
            assert_eq!(path, "/login/consumers/oauth2/v2.0/devicecode");
            let body = axum::body::to_bytes(req.into_body(), 9999).await.unwrap();
            assert!(String::from_utf8_lossy(&body).contains("scope=Tasks.Read"));
            return ok(json!({ "device_code": "dev", "user_code": "ABC-123", "verification_uri": "https://example.com/link", "interval": 1 }));
        }
        if path.ends_with("/token") {
            return ok(json!({ "access_token": "zugang", "expires_in": 3600 }));
        }
        assert_eq!(req.headers()["authorization"], "Bearer zugang");
        let step = json!({ "displayName": "Schritt", "isChecked": true });
        match path.strip_prefix("/graph/me/todo/lists").unwrap() {
            "" if query.contains("page=2") => ok(json!({ "value": [{ "id": "B", "displayName": "Hof" }, { "id": "C", "displayName": "Leer" }] })),
            "" => ok(json!({ "value": [{ "id": "A", "displayName": "Aufgaben" }], "@odata.nextLink": format!("{base}/graph/me/todo/lists?page=2") })),
            "/A/tasks" => ok(json!({ "value": [
                { "id": "a2", "title": "Neuer", "status": "notStarted", "importance": "high", "createdDateTime": "2026-02-02T08:00:00.1Z", "checklistItems": [step],
                  "body": { "content": "<html><body>Hallo &amp; mehr</body></html>", "contentType": "html" }, "hasAttachments": true,
                  "dueDateTime": { "dateTime": "2026-03-03T23:00:00.0000000", "timeZone": "UTC" },
                  "isReminderOn": true, "reminderDateTime": { "dateTime": "2026-03-04T08:30:00.0000000", "timeZone": "UTC" },
                  "recurrence": { "pattern": { "type": "weekly", "interval": 1, "daysOfWeek": ["monday", "friday"] }, "range": { "type": "noEnd" } } },
                { "id": "a1", "title": "Älter", "status": "inProgress", "importance": "normal", "createdDateTime": "2026-01-01T08:00:00Z", "checklistItems": [] },
                { "id": "a0", "title": "Fertig", "status": "completed", "createdDateTime": "2025-01-01T08:00:00Z", "checklistItems": [],
                  "completedDateTime": { "dateTime": "2025-02-01T00:00:00.0000000", "timeZone": "UTC" } },
            ] })),
            "/B/tasks" if query.contains("expand") => (StatusCode::BAD_REQUEST, "{}").into_response(),
            "/B/tasks" => ok(json!({ "value": [{ "id": "b1", "title": " ", "status": "notStarted" }] })),
            "/B/tasks/b1/checklistItems" => ok(json!({ "value": [step] })),
            "/C/tasks" => ok(json!({ "value": [] })),
            other => panic!("{other}"),
        }
    }

    #[tokio::test]
    async fn import() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().fallback(fake).with_state(base.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (mut st, _rx) = crate::state::test_state().await;
        {
            let c = &mut Arc::get_mut(&mut st.inner).unwrap().config;
            c.onedrive_login_url = format!("{base}/login");
            c.onedrive_graph_url = format!("{base}/graph");
        }
        let me = CurrentUser::main;
        let get = || async { status(State(st.clone()), Extension(me())).await.unwrap().0 };
        let begin = || start(State(st.clone()), Extension(me()), Json(TodoImportStart::default()));
        let input = |done, private| TodoImportInput { lists: vec!["A".into(), "B".into(), "C".into()], done, private };
        let run = |i| run(State(st.clone()), Extension(me()), Json(i));
        assert!(!get().await.ready);
        assert!(begin().await.is_err());
        let id = "00000000-0000-0000-0000-000000000001".to_string();
        onedrive::configure(&st, shared::OneDriveSettingsInput { client_id: Some(id), ..Default::default() }).await.unwrap();
        assert!(run(input(false, false)).await.is_err());

        let fetched = || async {
            begin().await.unwrap();
            assert_eq!(get().await.login.unwrap().code, "ABC-123");
            for _ in 0..200 {
                let s = get().await;
                assert_eq!(s.error, "");
                if let Some(l) = s.lists {
                    return l.into_iter().map(|l| (l.name, l.open, l.done, l.known)).collect::<Vec<_>>();
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("hängt");
        };
        assert_eq!(fetched().await, [("Aufgaben".into(), 2, 1, 0), ("Hof".into(), 1, 0, 0), ("Leer".into(), 0, 0, 0)]);
        // „Aufgaben“ gibt es schon, für eine leere Liste entsteht keine
        assert_eq!(run(input(false, false)).await.unwrap().0, TodoImportResult { todos: 3, lists: 1, adjusted: 1, attachments: 1 });
        assert!(get().await.lists.is_none());
        let all = super::super::todos::load(&st.pool, &crate::rights::Rights::full(), 0).await.unwrap();
        assert_eq!(all.lists.iter().map(|l| (l.name.as_str(), l.columns.len())).collect::<Vec<_>>(), [("Aufgaben", 2), ("Hof", 2)]);
        assert_eq!(all.todos.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["Neuer", "Älter", "Ohne Titel"]);
        let t = &all.todos[0];
        assert_eq!((t.due.as_deref(), t.repeat.as_deref(), t.starred), (Some("2026-03-04"), Some("1w"), true));
        assert_eq!(
            t.note,
            "Hallo & mehr\n\nWiederholung in Microsoft To Do: jede Woche am Montag und Freitag\n\nAnhänge liegen noch in Microsoft To Do"
        );
        assert_eq!(t.remind.as_deref(), Some("2026-03-04T09:30"));
        assert_eq!(all.todos[2].steps, [TodoStep { title: "Schritt".into(), done: true }]);

        // Erneut: nur noch das Erledigte, diesmal privat; gelöschte Aufgaben kommen wieder
        sqlx::query("DELETE FROM todos WHERE title = 'Älter'").execute(&st.pool).await.unwrap();
        assert_eq!(fetched().await[0], ("Aufgaben".into(), 1, 1, 1));
        assert_eq!(run(input(true, true)).await.unwrap().0, TodoImportResult { todos: 2, lists: 1, ..Default::default() });
        let all = super::super::todos::load(&st.pool, &crate::rights::Rights::full(), 0).await.unwrap();
        assert!(all.lists[2].private && all.lists[2].name == "Aufgaben");
        let done = all.todos.last().unwrap();
        assert_eq!((done.title.as_str(), done.done_at, done.list_id), ("Fertig", onedrive::parse_time("2025-02-01T00:00:00Z"), all.lists[2].id));

        // Abbrechen
        begin().await.unwrap();
        cancel(Extension(me())).await;
        assert!(get().await.login.is_none());
    }
}
