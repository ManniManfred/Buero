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
    Todo, TodoColumn, TodoColumnInput, TodoDocument, TodoInput, TodoList, TodoListInput, TodoMove, TodoStep, TodoUpdate, TodoUser, Todos,
};

use crate::auth::CurrentUser;
use crate::error::{AppError, AppResult};
use crate::rights::Rights;
use crate::state::AppState;
use crate::util::{now, valid_date};

/// So viele erledigte Aufgaben liefert die Übersicht höchstens (die neuesten)
const DONE_LIMIT: i64 = 500;

/// Spalten einer neuen Liste
const DEFAULT_COLUMNS: [&str; 2] = ["Offen", "In Arbeit"];

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    list_id: i64,
    column_id: Option<i64>,
    title: String,
    note: String,
    due: Option<String>,
    starred: bool,
    assignee_id: Option<i64>,
    created_at: i64,
    done_at: Option<i64>,
}

/// `user`: Person, deren „Mein Tag“ gilt (0 = Hauptanmeldung)
async fn load(pool: &SqlitePool, rights: &Rights, user: i64) -> AppResult<Todos> {
    // Alles aus demselben Stand lesen
    let mut tx = pool.begin().await?;
    let mut lists: Vec<TodoList> = sqlx::query_as::<_, (i64, String, Option<String>)>("SELECT id, name, color FROM todo_lists ORDER BY id")
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|(id, name, color)| TodoList { id, name, color, columns: Vec::new() })
        .collect();
    let columns: Vec<(i64, i64, String)> =
        sqlx::query_as("SELECT id, list_id, name FROM todo_columns ORDER BY list_id, position, id").fetch_all(&mut *tx).await?;
    for (id, list_id, name) in columns {
        if let Some(l) = lists.iter_mut().find(|l| l.id == list_id) {
            l.columns.push(TodoColumn { id, name });
        }
    }

    const COLS: &str = "id, list_id, column_id, title, note, due, starred, assignee_id, created_at, done_at";
    let mut rows: Vec<Row> = sqlx::query_as(&format!("SELECT {COLS} FROM todos WHERE done_at IS NULL ORDER BY list_id, position, id DESC"))
        .fetch_all(&mut *tx)
        .await?;
    rows.extend(
        sqlx::query_as::<_, Row>(&format!("SELECT {COLS} FROM todos WHERE done_at IS NOT NULL ORDER BY done_at DESC, id DESC LIMIT {DONE_LIMIT}"))
            .fetch_all(&mut *tx)
            .await?,
    );
    let mut days: HashMap<i64, String> =
        sqlx::query_as::<_, (i64, String)>("SELECT todo_id, day FROM todo_days WHERE user_id = ?").bind(user).fetch_all(&mut *tx).await?.into_iter().collect();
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

    let users = sqlx::query_as::<_, (i64, String, bool)>("SELECT id, name, active FROM users ORDER BY name")
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|(id, name, active)| TodoUser { id, name, active })
        .collect();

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

async fn list_of_todo(c: &mut SqliteConnection, id: i64) -> AppResult<i64> {
    sqlx::query_scalar("SELECT list_id FROM todos WHERE id = ?").bind(id).fetch_optional(c).await?.ok_or_else(AppError::not_found)
}

/// 0 = niemand
async fn check_assignee(st: &AppState, user: i64) -> AppResult<()> {
    if user != 0 && crate::auth::active_user(st, user).await.is_none() {
        return Err(AppError::bad_request("Diesen Benutzer gibt es nicht oder er ist gesperrt"));
    }
    Ok(())
}

async fn check_list(c: &mut SqliteConnection, id: i64) -> AppResult<()> {
    let found: Option<i64> = sqlx::query_scalar("SELECT id FROM todo_lists WHERE id = ?").bind(id).fetch_optional(c).await?;
    found.map(|_| ()).ok_or_else(|| AppError::bad_request("Diese Aufgabenliste gibt es nicht mehr"))
}

async fn check_column(c: &mut SqliteConnection, column: i64, list: i64) -> AppResult<()> {
    let found: Option<i64> =
        sqlx::query_scalar("SELECT id FROM todo_columns WHERE id = ? AND list_id = ?").bind(column).bind(list).fetch_optional(c).await?;
    found.map(|_| ()).ok_or_else(|| AppError::bad_request("Diese Spalte gehört nicht zur Liste der Aufgabe"))
}

/// Stelle vor allen Aufgaben der Liste
async fn top(c: &mut SqliteConnection, list: i64) -> AppResult<i64> {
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

/// Aufgabe anlegen; Antwort ist ihre Nummer
pub async fn create(State(st): State<AppState>, rights: Rights, Extension(me): Extension<CurrentUser>, Json(i): Json<TodoInput>) -> AppResult<Json<i64>> {
    let title = clean_name(Some(&i.title), "Titel fehlt")?;
    let due = clean_date(i.due.as_deref())?;
    let my_day = clean_date(i.my_day.as_deref())?;
    let assignee = i.assignee_id.unwrap_or(0);
    check_assignee(&st, assignee).await?;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let list = match i.list_id {
        Some(l) => l,
        None => sqlx::query_scalar("SELECT MIN(id) FROM todo_lists").fetch_one(&mut *tx).await?,
    };
    check_list(&mut tx, list).await?;
    if let Some(col) = i.column_id {
        check_column(&mut tx, col, list).await?;
    }
    let position = top(&mut tx, list).await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO todos (list_id, column_id, title, due, starred, assignee_id, position, created_at) VALUES (?, ?, ?, ?, ?, NULLIF(?, 0), ?, ?) RETURNING id",
    )
    .bind(list)
    .bind(i.column_id)
    .bind(title)
    .bind(due)
    .bind(i.starred)
    .bind(assignee)
    .bind(position)
    .bind(now())
    .fetch_one(&mut *tx)
    .await?;
    set_day(&mut tx, id, me.id, my_day).await?;
    link(&mut tx, &rights, id, &i.document_ids, &i.farm_ids).await?;
    tx.commit().await?;
    Ok(Json(id))
}

pub async fn update(
    State(st): State<AppState>,
    rights: Rights,
    Extension(me): Extension<CurrentUser>,
    Path(id): Path<i64>,
    Json(u): Json<TodoUpdate>,
) -> AppResult<StatusCode> {
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let list = list_of_todo(&mut tx, id).await?;
    if let Some(t) = &u.title {
        let t = clean_name(Some(t), "Titel fehlt")?;
        sqlx::query("UPDATE todos SET title = ? WHERE id = ?").bind(t).bind(id).execute(&mut *tx).await?;
    }
    if let Some(n) = &u.note {
        sqlx::query("UPDATE todos SET note = ? WHERE id = ?").bind(n).bind(id).execute(&mut *tx).await?;
    }
    if let Some(d) = &u.due {
        sqlx::query("UPDATE todos SET due = ? WHERE id = ?").bind(clean_date(Some(d))?).bind(id).execute(&mut *tx).await?;
    }
    if let Some(d) = &u.my_day {
        set_day(&mut tx, id, me.id, clean_date(Some(d))?).await?;
    }
    if let Some(s) = u.starred {
        sqlx::query("UPDATE todos SET starred = ? WHERE id = ?").bind(s).bind(id).execute(&mut *tx).await?;
    }
    if let Some(a) = u.assignee_id {
        check_assignee(&st, a).await?;
        sqlx::query("UPDATE todos SET assignee_id = NULLIF(?, 0) WHERE id = ?").bind(a).bind(id).execute(&mut *tx).await?;
    }
    if let Some(done) = u.done {
        // Ein schon gesetzter Zeitpunkt bleibt stehen
        sqlx::query("UPDATE todos SET done_at = CASE WHEN ? THEN IFNULL(done_at, ?) END WHERE id = ?")
            .bind(done)
            .bind(now())
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(l) = u.list_id.filter(|l| *l != list) {
        check_list(&mut tx, l).await?;
        let position = top(&mut tx, l).await?;
        sqlx::query("UPDATE todos SET list_id = ?, column_id = NULL, position = ? WHERE id = ?")
            .bind(l)
            .bind(position)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(steps) = &u.steps {
        sqlx::query("DELETE FROM todo_steps WHERE todo_id = ?").bind(id).execute(&mut *tx).await?;
        for (n, s) in steps.iter().filter(|s| !s.title.trim().is_empty()).enumerate() {
            sqlx::query("INSERT INTO todo_steps (todo_id, position, title, done) VALUES (?, ?, ?, ?)")
                .bind(id)
                .bind(n as i64)
                .bind(s.title.trim())
                .bind(s.done)
                .execute(&mut *tx)
                .await?;
        }
    }
    for d in &u.remove_documents {
        sqlx::query("DELETE FROM todo_documents WHERE todo_id = ? AND document_id = ?").bind(id).bind(d).execute(&mut *tx).await?;
    }
    for o in &u.remove_farm {
        sqlx::query("DELETE FROM todo_farm WHERE todo_id = ? AND object_id = ?").bind(id).bind(o).execute(&mut *tx).await?;
    }
    link(&mut tx, &rights, id, &u.add_documents, &u.add_farm).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Karte in eine Spalte ihrer Liste schieben, vor eine andere oder ans Ende
pub async fn move_to(State(st): State<AppState>, Path(id): Path<i64>, Json(m): Json<TodoMove>) -> AppResult<StatusCode> {
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let list = list_of_todo(&mut tx, id).await?;
    check_column(&mut tx, m.column_id, list).await?;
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
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let n = sqlx::query("DELETE FROM todos WHERE id = ?").bind(id).execute(&st.pool).await?.rows_affected();
    if n == 0 {
        return Err(AppError::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Liste anlegen; Antwort ist ihre Nummer
pub async fn create_list(State(st): State<AppState>, Json(i): Json<TodoListInput>) -> AppResult<Json<i64>> {
    let name = clean_name(i.name.as_deref(), "Name fehlt")?;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let id: i64 = sqlx::query_scalar("INSERT INTO todo_lists (name, color, created_at) VALUES (?, ?, ?) RETURNING id")
        .bind(name)
        .bind(i.color.filter(|c| !c.is_empty()))
        .bind(now())
        .fetch_one(&mut *tx)
        .await?;
    for (n, name) in DEFAULT_COLUMNS.iter().enumerate() {
        sqlx::query("INSERT INTO todo_columns (list_id, name, position) VALUES (?, ?, ?)")
            .bind(id)
            .bind(name)
            .bind(n as i64)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(id))
}

pub async fn update_list(State(st): State<AppState>, Path(id): Path<i64>, Json(i): Json<TodoListInput>) -> AppResult<StatusCode> {
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    check_list(&mut tx, id).await?;
    if i.name.is_some() {
        let name = clean_name(i.name.as_deref(), "Name fehlt")?;
        sqlx::query("UPDATE todo_lists SET name = ? WHERE id = ?").bind(name).bind(id).execute(&mut *tx).await?;
    }
    if let Some(c) = &i.color {
        sqlx::query("UPDATE todo_lists SET color = NULLIF(?, '') WHERE id = ?").bind(c).bind(id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Löscht die Liste samt ihren Aufgaben; die letzte bleibt immer bestehen
pub async fn delete_list(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    check_list(&mut tx, id).await?;
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM todo_lists").fetch_one(&mut *tx).await?;
    if n <= 1 {
        return Err(AppError::bad_request("Die letzte Liste lässt sich nicht löschen"));
    }
    sqlx::query("DELETE FROM todo_lists WHERE id = ?").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Spalte am Ende anfügen; Antwort ist ihre Nummer
pub async fn create_column(State(st): State<AppState>, Path(list): Path<i64>, Json(i): Json<TodoColumnInput>) -> AppResult<Json<i64>> {
    let name = clean_name(i.name.as_deref(), "Name fehlt")?;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    check_list(&mut tx, list).await?;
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
async fn siblings(c: &mut SqliteConnection, column: i64) -> AppResult<(i64, Vec<i64>)> {
    let list: i64 = sqlx::query_scalar("SELECT list_id FROM todo_columns WHERE id = ?")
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

pub async fn update_column(State(st): State<AppState>, Path(id): Path<i64>, Json(i): Json<TodoColumnInput>) -> AppResult<StatusCode> {
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let (list, mut ids) = siblings(&mut tx, id).await?;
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
pub async fn delete_column(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let (_, ids) = siblings(&mut tx, id).await?;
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
        move_to(State(st.clone()), Path(id), Json(TodoMove { column_id, before })).await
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
        let other = create_list(State(st.clone()), Json(TodoListInput { name: Some("Hof".into()), color: None })).await.unwrap().0;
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
        let review = create_column(s(), Path(1), Json(TodoColumnInput { name: Some("Prüfen".into()), index: None })).await.unwrap().0;
        // Umsortieren ändert die Spalte der Aufgabe nicht
        update_column(s(), Path(review), Json(TodoColumnInput { name: None, index: Some(0) })).await.unwrap();
        let t = all(&st).await;
        assert_eq!(t.lists[0].columns.iter().map(|c| c.id).collect::<Vec<_>>(), [review, cols[0], cols[1]]);
        assert_eq!(t.todos[0].column_id, cols[0]);
        // Gelöschte Spalte: Aufgabe rückt in die erste
        delete_column(s(), Path(cols[0])).await.unwrap();
        assert_eq!(one(&st, a).await.column_id, review);
        delete_column(s(), Path(cols[1])).await.unwrap();
        assert!(delete_column(s(), Path(review)).await.is_err());

        assert!(delete_list(s(), Path(1)).await.is_err());
        let _ = create_list(s(), Json(TodoListInput { name: Some("Hof".into()), color: None })).await.unwrap();
        delete_list(s(), Path(1)).await.unwrap();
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

        // Gelöschter Benutzer: Aufgabe bleibt ohne Zuständigen
        sqlx::query("DELETE FROM users").execute(&st.pool).await.unwrap();
        assert_eq!(one(&st, id).await.assignee_id, None);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM todo_days").fetch_one(&st.pool).await.unwrap(), 0);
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
