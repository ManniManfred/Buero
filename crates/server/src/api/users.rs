// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Benutzerverwaltung (nur für Verwalter) und eigenes Passwort. Benutzer
//! sehen alle oder nur ausgewählte Sammlungen (siehe [`crate::rights`]); Verwalter dürfen zusätzlich Einstellungen,
//! Sicherung und Benutzer ändern (siehe `admin` in [`super::router`]).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};

use shared::{PasswordChange, User, UserCollection, UserInput, UserScope, MIN_PASSWORD_LEN};

use crate::auth::{hash_token, CurrentUser};
use crate::error::{AppError, AppResult};
use crate::history::{self, Kind};
use crate::security::{hash_password, verify_password_async};
use crate::state::AppState;
use crate::util::now;

type Row = (i64, String, bool, bool, i64, Option<i64>, bool);

const SELECT: &str = "SELECT id, name, admin, active, created_at, last_login, scoped FROM users";

async fn from_row(st: &AppState, (id, name, admin, active, created_at, last_login, scoped): Row) -> AppResult<User> {
    let collections = if scoped {
        let rows: Vec<(i64, bool)> =
            sqlx::query_as("SELECT collection_id, can_write FROM user_collections WHERE user_id = ? ORDER BY collection_id").bind(id).fetch_all(&st.pool).await?;
        Some(rows.into_iter().map(|(id, write)| UserCollection { id, write }).collect())
    } else {
        None
    };
    Ok(User { id, name, admin, active, created_at, last_login, collections })
}

/// Rechte an Sammlungen ersetzen; unbekannte Sammlungen werden übergangen
async fn store_scope(tx: &mut sqlx::SqliteConnection, user: i64, scope: &UserScope) -> AppResult<()> {
    sqlx::query("DELETE FROM user_collections WHERE user_id = ?").bind(user).execute(&mut *tx).await?;
    sqlx::query("UPDATE users SET scoped = ? WHERE id = ?").bind(scope.collections.is_some()).bind(user).execute(&mut *tx).await?;
    for c in scope.collections.iter().flatten() {
        sqlx::query("INSERT OR REPLACE INTO user_collections (user_id, collection_id, can_write) SELECT ?, id, ? FROM collections WHERE id = ?")
            .bind(user)
            .bind(c.write)
            .bind(c.id)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

pub async fn list(State(st): State<AppState>) -> AppResult<Json<Vec<User>>> {
    let rows: Vec<Row> = sqlx::query_as(&format!("{SELECT} ORDER BY name")).fetch_all(&st.pool).await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(from_row(&st, r).await?);
    }
    Ok(Json(out))
}

async fn get_one(st: &AppState, id: i64) -> AppResult<User> {
    let row: Option<Row> = sqlx::query_as(&format!("{SELECT} WHERE id = ?")).bind(id).fetch_optional(&st.pool).await?;
    from_row(st, row.ok_or_else(AppError::not_found)?).await
}

fn clean_name(name: &str) -> AppResult<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::bad_request("Name fehlt"));
    }
    if name.chars().count() > 60 || name.chars().any(char::is_control) {
        return Err(AppError::bad_request("Der Name darf höchstens 60 Zeichen lang sein"));
    }
    Ok(name.to_string())
}

/// Länge prüfen und hashen (dauert absichtlich, daher nicht im Async-Thread)
async fn new_hash(password: String) -> AppResult<String> {
    if password.chars().count() < MIN_PASSWORD_LEN {
        return Err(AppError::bad_request(format!("Das Passwort braucht mindestens {MIN_PASSWORD_LEN} Zeichen")));
    }
    let hash = tokio::task::spawn_blocking(move || hash_password(&password)).await?;
    if hash.is_empty() {
        return Err(AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "Passwort konnte nicht gespeichert werden"));
    }
    Ok(hash)
}

fn name_taken(e: sqlx::Error) -> AppError {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => AppError::bad_request("Diesen Namen gibt es schon"),
        _ => e.into(),
    }
}

pub async fn create(State(st): State<AppState>, Json(i): Json<UserInput>) -> AppResult<Json<User>> {
    if st.config.password.is_none() {
        return Err(AppError::bad_request("Ohne BUERO_PASSWORD ist Büro ohne Anmeldung offen – Benutzer hätten keine Wirkung"));
    }
    let name = clean_name(i.name.as_deref().unwrap_or_default())?;
    let hash = new_hash(i.password.unwrap_or_default()).await?;
    let mut tx = st.pool.begin().await?;
    let id: i64 = sqlx::query_scalar("INSERT INTO users (name, password_hash, admin, active, created_at) VALUES (?, ?, ?, ?, ?) RETURNING id")
        .bind(&name)
        .bind(hash)
        .bind(i.admin.unwrap_or(false))
        .bind(i.active.unwrap_or(true))
        .bind(now())
        .fetch_one(&mut *tx)
        .await
        .map_err(name_taken)?;
    if let Some(s) = &i.scope {
        store_scope(&mut tx, id, s).await?;
    }
    tx.commit().await?;
    history::event(&st.pool, Kind::User, &[id], "created", None).await;
    tracing::info!("Benutzer „{name}“ angelegt");
    Ok(Json(get_one(&st, id).await?))
}

/// Sich selbst aussperren geht nicht; die Hauptanmeldung bleibt ohnehin immer
fn not_self(me: &CurrentUser, id: i64) -> AppResult<()> {
    if me.id == id {
        return Err(AppError::bad_request("Das geht nicht mit dem eigenen Zugang"));
    }
    Ok(())
}

pub async fn update(
    State(st): State<AppState>,
    Extension(me): Extension<CurrentUser>,
    Path(id): Path<i64>,
    Json(i): Json<UserInput>,
) -> AppResult<Json<User>> {
    if i.admin == Some(false) || i.active == Some(false) || i.password.is_some() {
        not_self(&me, id)?;
    }
    let name = i.name.as_deref().map(clean_name).transpose()?;
    let hash = match i.password {
        Some(p) => Some(new_hash(p).await?),
        None => None,
    };
    let before = history::take(&st.pool, Kind::User, &[id]).await;
    let mut tx = st.pool.begin().await?;
    let n = sqlx::query(
        "UPDATE users SET name = IFNULL(?, name), password_hash = IFNULL(?, password_hash), admin = IFNULL(?, admin), \
         active = IFNULL(?, active) WHERE id = ?",
    )
    .bind(name)
    .bind(&hash)
    .bind(i.admin)
    .bind(i.active)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(name_taken)?
    .rows_affected();
    if n == 0 {
        return Err(AppError::not_found());
    }
    if let Some(s) = &i.scope {
        store_scope(&mut tx, id, s).await?;
    }
    // Neues Passwort oder gesperrt: überall abmelden
    if hash.is_some() || i.active == Some(false) {
        for sql in ["DELETE FROM sessions WHERE user_id = ?", "DELETE FROM push_devices WHERE user_id = ?"] {
            sqlx::query(sql).bind(id).execute(&mut *tx).await?;
        }
    }
    tx.commit().await?;
    before.record(&st.pool).await;
    Ok(Json(get_one(&st, id).await?))
}

/// Löscht den Zugang samt Anmeldungen; Dokumente und Aufgaben bleiben
pub async fn delete(State(st): State<AppState>, Extension(me): Extension<CurrentUser>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    not_self(&me, id)?;
    let before = history::take(&st.pool, Kind::User, &[id]).await;
    let mut tx = st.pool.begin_with("BEGIN IMMEDIATE").await?;
    let n = sqlx::query("DELETE FROM users WHERE id = ?").bind(id).execute(&mut *tx).await?.rows_affected();
    if n == 0 {
        return Err(AppError::not_found());
    }
    // Private Aufgabenlisten sieht sonst niemand; teilen darf sie nur ihr Besitzer
    sqlx::query("DELETE FROM todo_lists WHERE private_to = ?").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    before.record(&st.pool).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Eigenes Passwort ändern; beendet die Anmeldungen auf anderen Geräten
pub async fn change_password(
    State(st): State<AppState>,
    Extension(me): Extension<CurrentUser>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    Json(i): Json<PasswordChange>,
) -> AppResult<StatusCode> {
    if me.id == 0 {
        return Err(AppError::bad_request("Das Passwort der Hauptanmeldung steht in BUERO_PASSWORD und wird dort geändert"));
    }
    let attempt = st.login_limit.begin(crate::security::client_ip(peer, &headers))?;
    let stored: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = ?").bind(me.id).fetch_one(&st.pool).await?;
    if !verify_password_async(i.current, stored).await {
        attempt.failed().await;
        return Err(AppError::bad_request("Das bisherige Passwort stimmt nicht"));
    }
    attempt.success();
    let hash = new_hash(i.new).await?;
    let token = headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    let before = history::take(&st.pool, Kind::User, &[me.id]).await;
    let mut tx = st.pool.begin().await?;
    sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?").bind(hash).bind(me.id).execute(&mut *tx).await?;
    let current = hash_token(token.unwrap_or_default().trim());
    for sql in ["DELETE FROM sessions WHERE user_id = ? AND token_hash <> ?", "DELETE FROM push_devices WHERE user_id = ? AND session_hash <> ?"] {
        sqlx::query(sql).bind(me.id).bind(&current).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    before.record(&st.pool).await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::state::{cleanup_test_state, test_state};
    use axum::body::Body;
    use axum::http::Request;
    use serde_json::{json, Value};
    use std::net::SocketAddr;
    use tower::ServiceExt;

    pub(in crate::api) async fn call(app: &axum::Router, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if !token.is_empty() {
            req = req.header("authorization", format!("Bearer {token}"));
        }
        let mut req = req.body(Body::from(body.to_string())).unwrap();
        req.extensions_mut().insert(axum::extract::ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1))));
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    pub(in crate::api) async fn login(app: &axum::Router, name: &str, password: &str) -> Option<String> {
        let (s, v) = call(app, "POST", "/api/auth/login", "", json!({ "username": name, "password": password })).await;
        s.is_success().then(|| v["token"].as_str().unwrap().to_string())
    }

    #[tokio::test]
    async fn logins_and_rights() {
        let (st, _rx) = test_state_with_password().await;
        let app = crate::api::router(st.clone());
        // Ohne Namen wie bisher (ältere Clients schicken das Feld gar nicht)
        let (s, v) = call(&app, "POST", "/api/auth/login", "", json!({ "password": "haupt" })).await;
        assert_eq!(s, StatusCode::OK);
        let main = v["token"].as_str().unwrap().to_string();

        let (s, _) = call(&app, "POST", "/api/users", &main, json!({ "name": "Anna", "password": "kurz" })).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, anna) = call(&app, "POST", "/api/users", &main, json!({ "name": " Anna ", "password": "geheim-anna" })).await;
        assert_eq!((s, anna["name"].as_str()), (StatusCode::OK, Some("Anna")));
        assert!(anna.get("password_hash").is_none());
        let (s, _) = call(&app, "POST", "/api/users", &main, json!({ "name": "anna", "password": "geheim-anna" })).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let path = format!("/api/users/{}", anna["id"]);

        // Weder Hauptpasswort mit Namen noch Benutzerpasswort ohne Namen
        assert!(login(&app, "Anna", "haupt").await.is_none());
        assert!(login(&app, "", "geheim-anna").await.is_none());
        let t = login(&app, "anna", "geheim-anna").await.unwrap();
        let (_, me) = call(&app, "GET", "/api/auth/status", &t, Value::Null).await;
        assert_eq!((me["authenticated"].as_bool(), me["admin"].as_bool(), me["user"].as_str()), (Some(true), Some(false), Some("Anna")));

        // Mit dem Bestand arbeiten ja, verwalten nein
        for p in ["/api/documents", "/api/collections", "/api/todos", "/api/farm", "/api/dashboard"] {
            assert_eq!(call(&app, "GET", p, &t, Value::Null).await.0, StatusCode::OK, "{p}");
        }
        for (m, p) in [
            ("GET", "/api/users"), ("POST", "/api/users"), ("PATCH", path.as_str()), ("DELETE", path.as_str()),
            ("GET", "/api/admin/backup"), ("POST", "/api/admin/backup-link"), ("POST", "/api/admin/restore"), ("POST", "/api/admin/reindex"),
            ("GET", "/api/mcp/tokens"), ("POST", "/api/mcp/tokens"), ("GET", "/api/mail/accounts"), ("GET", "/api/onedrive"),
            ("GET", "/api/blink"), ("PUT", "/api/branding"), ("GET", "/api/farm/hit"), ("PUT", "/api/farm/enabled"),
        ] {
            assert_eq!(call(&app, m, p, &t, json!({})).await.0, StatusCode::FORBIDDEN, "{m} {p}");
            assert_eq!(call(&app, m, p, "", json!({})).await.0, StatusCode::UNAUTHORIZED, "{m} {p}");
        }

        // „Überall abmelden“ beendet nur die eigenen Anmeldungen
        call(&app, "POST", "/api/auth/logout-all", &t, Value::Null).await;
        assert_eq!(call(&app, "GET", "/api/tags", &t, Value::Null).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&app, "GET", "/api/tags", &main, Value::Null).await.0, StatusCode::OK);

        // Eigenes Passwort: andere Anmeldungen enden, diese bleibt
        let (a, b) = (login(&app, "Anna", "geheim-anna").await.unwrap(), login(&app, "Anna", "geheim-anna").await.unwrap());
        let (s, _) = call(&app, "POST", "/api/auth/password", &a, json!({ "current": "falsch", "new": "neues-passwort" })).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _) = call(&app, "POST", "/api/auth/password", &a, json!({ "current": "geheim-anna", "new": "neues-passwort" })).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "GET", "/api/tags", &a, Value::Null).await.0, StatusCode::OK);
        assert_eq!(call(&app, "GET", "/api/tags", &b, Value::Null).await.0, StatusCode::UNAUTHORIZED);

        // Sperren beendet Anmeldung und Datei-Schlüssel sofort
        let (_, key) = call(&app, "GET", "/api/auth/file-key", &a, Value::Null).await;
        let file = format!("/api/documents/1/file?fk={}", key["key"].as_str().unwrap());
        assert_eq!(call(&app, "GET", &file, "", Value::Null).await.0, StatusCode::NOT_FOUND);
        // Der Schlüssel gilt nicht für andere Benutzer
        let forged = file.replacen(&format!(".{}.", anna["id"]), ".0.", 1);
        assert_ne!(forged, file);
        assert_eq!(call(&app, "GET", &forged, "", Value::Null).await.0, StatusCode::UNAUTHORIZED);
        let (s, _) = call(&app, "PATCH", &path, &main, json!({ "active": false })).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(call(&app, "GET", "/api/tags", &a, Value::Null).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&app, "GET", &file, "", Value::Null).await.0, StatusCode::UNAUTHORIZED);
        assert!(login(&app, "Anna", "neues-passwort").await.is_none());

        // Verwalter: darf alles, sich aber nicht selbst entfernen
        call(&app, "PATCH", &path, &main, json!({ "active": true, "admin": true })).await;
        let a = login(&app, "Anna", "neues-passwort").await.unwrap();
        assert_eq!(call(&app, "GET", "/api/users", &a, Value::Null).await.0, StatusCode::OK);
        assert_eq!(call(&app, "DELETE", &path, &a, Value::Null).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&app, "PATCH", &path, &a, json!({ "admin": false })).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&app, "DELETE", &path, &main, Value::Null).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "GET", "/api/users", &a, Value::Null).await.0, StatusCode::UNAUTHORIZED);
        cleanup_test_state(&st);
    }

    pub(in crate::api) async fn upload(app: &axum::Router, token: &str, name: &str, content: &str, collections: &str) -> (StatusCode, Value) {
        let body = format!(
            "--X\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\r\n{content}\r\n\
             --X\r\nContent-Disposition: form-data; name=\"collection_ids\"\r\n\r\n{collections}\r\n--X--\r\n"
        );
        let req = Request::post("/api/documents")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "multipart/form-data; boundary=X")
            .body(Body::from(body))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn ids(v: &Value) -> Vec<i64> {
        let mut ids: Vec<i64> = v.as_array().unwrap().iter().map(|x| x["id"].as_i64().unwrap()).collect();
        ids.sort_unstable();
        ids
    }

    const OK: StatusCode = StatusCode::OK;
    const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;
    const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;
    const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
    const UNFILED: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;

    /// Hof (1, bearbeiten) mit Rechnungen (2); Info (3, lesen); Privat (4) mit Arzt (5, lesen)
    #[tokio::test]
    async fn rights_per_collection() {
        let (st, _rx) = test_state_with_password().await;
        let app = crate::api::router(st.clone());
        let main = login(&app, "", "haupt").await.unwrap();
        for (name, parent) in [("Hof", 0), ("Rechnungen", 1), ("Info", 0), ("Privat", 0), ("Arzt", 4)] {
            let (s, _) = call(&app, "POST", "/api/collections", &main, json!({ "name": name, "parent_id": parent })).await;
            assert_eq!(s, OK);
        }
        let mut docs = Vec::new();
        for (name, colls) in [("hof", "1"), ("rechnung", "2"), ("info", "3"), ("privat", "4"), ("arzt", "5"), ("beide", "1,4"), ("eingang", "")] {
            let (s, v) = upload(&app, &main, &format!("{name}.txt"), &format!("Geheimwort {name}"), colls).await;
            assert_eq!(s, OK);
            docs.push(v[0]["document"]["id"].as_i64().unwrap());
        }
        let [hof, rechnung, info, privat, arzt, beide, eingang] = docs[..] else { panic!() };
        for id in &docs {
            sqlx::query("UPDATE documents SET content = 'Geheimwort' WHERE id = ?").bind(id).execute(&st.pool).await.unwrap();
        }
        st.reindex(&docs).await.unwrap();
        let scope = json!({ "collections": [{ "id": 1, "write": true }, { "id": 3 }, { "id": 5 }, { "id": 99, "write": true }] });
        let (s, u) = call(&app, "POST", "/api/users", &main, json!({ "name": "Ben", "password": "geheim-ben", "scope": scope })).await;
        assert_eq!((s, u["collections"].as_array().unwrap().len()), (OK, 3));
        let ben = login(&app, "Ben", "geheim-ben").await.unwrap();
        let get = |p: String| {
            let (app, ben) = (app.clone(), ben.clone());
            async move { call(&app, "GET", &p, &ben, Value::Null).await }
        };
        let send = |m: &'static str, p: String, v: Value| {
            let (app, ben) = (app.clone(), ben.clone());
            async move { call(&app, m, &p, &ben, v).await.0 }
        };

        // Sehen: Listen, Suche, Zahlen
        let seen = vec![hof, rechnung, info, arzt, beide];
        for q in ["", "?q=Geheimwort", "?hide_children=true"] {
            let (_, v) = get(format!("/api/documents{q}")).await;
            assert_eq!((ids(&v["items"]), v["total"].as_i64()), (seen.clone(), Some(5)), "{q}");
        }
        for q in ["?collections=4", "?unfiled=true"] {
            assert_eq!(get(format!("/api/documents{q}")).await.1["total"], 0, "{q}");
        }
        let (_, v) = get("/api/collections".into()).await;
        assert_eq!(ids(&v), [1, 2, 3, 5]);
        let coll = |id: i64| v.as_array().unwrap().iter().find(|c| c["id"] == id).unwrap().clone();
        assert_eq!((coll(2)["parent_id"].as_i64(), coll(5)["parent_id"].as_i64()), (Some(1), None));
        assert_eq!((coll(2).get("read_only"), coll(3)["read_only"].as_bool()), (None, Some(true)));
        let (_, v) = get("/api/sync".into()).await;
        assert_eq!((ids(&v["collections"]), ids(&v["documents"])), (vec![1, 2, 3, 5], seen.clone()));
        assert!(!v.to_string().contains("rivat"), "{v}");
        assert_eq!(v["documents"].as_array().unwrap().iter().find(|d| d["id"] == beide).unwrap()["collection_ids"], json!([1]));
        let (_, v) = get("/api/stats".into()).await;
        assert_eq!((v["documents"].as_i64(), v["unfiled"].as_i64()), (Some(5), Some(0)));
        let (_, v) = get("/api/dashboard".into()).await;
        assert_eq!((v["documents"].as_i64(), v["collections"].as_i64(), v["disk_total"].as_i64()), (Some(5), Some(4), None));
        for p in ["/api/dashboard", "/api/farm/dashboard", "/api/tasks", "/api/trash", "/api/todos", "/api/shares"] {
            // Das Feld `private` der Aufgabenlisten ist nicht gemeint
            let v = get(p.into()).await.1.to_string().replace("\"private\":", "");
            assert!(!v.contains("privat") && !v.contains("eingang"), "{p}: {v}");
        }

        // Kein Zugriff auf Fremdes, auch nicht über die Nummer
        for d in [privat, eingang] {
            for p in ["", "/file", "/thumbnail", "/preview", "/text", "/email", "/links"] {
                assert_eq!(get(format!("/api/documents/{d}{p}")).await.0, NOT_FOUND, "{d}{p}");
            }
            assert_eq!(send("PATCH", format!("/api/documents/{d}"), json!({ "title": "x" })).await, NOT_FOUND);
            assert_eq!(send("DELETE", format!("/api/documents/{d}"), Value::Null).await, NOT_FOUND);
            assert_eq!(send("POST", format!("/api/documents/{d}/reprocess"), Value::Null).await, NOT_FOUND);
            assert_eq!(send("POST", "/api/documents/bulk".into(), json!({ "ids": [hof, d], "add_collections": [1] })).await, NOT_FOUND);
            assert_eq!(send("POST", format!("/api/documents/{hof}/links"), json!({ "target": d, "kind": "related" })).await, NOT_FOUND);
            assert_eq!(send("POST", "/api/shares".into(), json!({ "document_id": d })).await, NOT_FOUND);
        }
        let (_, key) = get("/api/auth/file-key".into()).await;
        let file = |d: i64| format!("/api/documents/{d}/file?fk={}", key["key"].as_str().unwrap());
        assert_eq!(call(&app, "GET", &file(info), "", Value::Null).await.0, OK);
        assert_eq!(call(&app, "GET", &file(privat), "", Value::Null).await.0, NOT_FOUND);

        // Nur lesen
        assert_eq!(get(format!("/api/documents/{info}")).await.1["read_only"], true);
        assert_eq!(get(format!("/api/documents/{info}/text")).await.0, OK);
        assert_eq!(send("PATCH", format!("/api/documents/{info}"), json!({ "title": "x" })).await, FORBIDDEN);
        assert_eq!(send("DELETE", format!("/api/documents/{info}"), Value::Null).await, FORBIDDEN);
        // … auch nicht über den Umweg einer eigenen Sammlung oder Freigabe
        assert_eq!(send("POST", "/api/documents/bulk".into(), json!({ "ids": [info], "add_collections": [1] })).await, FORBIDDEN);
        assert_eq!(send("POST", "/api/shares".into(), json!({ "collection_id": 3, "allow_upload": true })).await, FORBIDDEN);
        assert_eq!(send("PATCH", "/api/collections/3".into(), json!({ "name": "x" })).await, FORBIDDEN);
        for c in ["", "3", "4", "1,4"] {
            assert_eq!(upload(&app, &ben, "neu.txt", "neu", c).await.0, FORBIDDEN, "{c}");
            let c: Vec<i64> = crate::util::parse_ids(c);
            assert_eq!(send("POST", "/api/documents/new".into(), json!({ "kind": "text", "title": "x", "collection_ids": c })).await, FORBIDDEN);
        }

        // Bearbeiten; unsichtbare Sammlungen bleiben dabei erhalten
        assert_eq!(send("PATCH", format!("/api/documents/{beide}"), json!({ "title": "Neu", "collection_ids": [2] })).await, OK);
        let of = |d: i64| {
            let pool = st.pool.clone();
            async move {
                sqlx::query_scalar::<_, i64>("SELECT collection_id FROM document_collections WHERE document_id = ? ORDER BY 1").bind(d).fetch_all(&pool).await.unwrap()
            }
        };
        assert_eq!(of(beide).await, [2, 4]);
        assert_eq!(send("PATCH", format!("/api/documents/{hof}"), json!({ "collection_ids": [1, 4] })).await, FORBIDDEN);
        assert_eq!(send("PATCH", format!("/api/documents/{hof}"), json!({ "collection_ids": [] })).await, UNFILED);
        assert_eq!(send("POST", "/api/documents/bulk".into(), json!({ "ids": [hof], "remove_collections": [1] })).await, UNFILED);
        assert_eq!(of(hof).await, [1]);
        // Löschen nur, was nicht auch anderen gehört
        assert_eq!(send("DELETE", format!("/api/documents/{beide}"), Value::Null).await, FORBIDDEN);
        assert_eq!(send("DELETE", format!("/api/documents/{rechnung}"), Value::Null).await, NO_CONTENT);
        call(&app, "DELETE", &format!("/api/documents/{privat}"), &main, Value::Null).await;
        assert_eq!(ids(&get("/api/trash".into()).await.1), [rechnung]);
        assert_eq!(get("/api/stats".into()).await.1["trash"], 1);
        assert_eq!(send("POST", "/api/trash/delete".into(), json!({ "ids": [rechnung] })).await, FORBIDDEN);
        assert_eq!(send("POST", "/api/trash/restore".into(), json!({ "ids": [privat] })).await, NOT_FOUND);
        assert_eq!(send("POST", "/api/trash/restore".into(), json!({ "ids": [rechnung] })).await, NO_CONTENT);

        // Gleicher Inhalt wie ein fremdes Dokument: eigenes Dokument, kein Hinweis
        let (s, v) = upload(&app, &ben, "kopie.txt", "Geheimwort eingang", "1").await;
        assert_eq!((s, v[0]["duplicate"].as_bool()), (OK, Some(false)));
        assert_ne!(v[0]["document"]["id"], eingang);

        // Sammlungen: nur innerhalb der freigegebenen
        assert_eq!(send("POST", "/api/collections".into(), json!({ "name": "Oben" })).await, FORBIDDEN);
        assert_eq!(send("POST", "/api/collections".into(), json!({ "name": "Unten", "parent_id": 2 })).await, OK);
        assert_eq!(send("PATCH", "/api/collections/1".into(), json!({ "name": "x" })).await, FORBIDDEN);
        assert_eq!(send("PATCH", "/api/collections/2".into(), json!({ "parent_id": 0 })).await, FORBIDDEN);
        assert_eq!(send("PATCH", "/api/collections/2".into(), json!({ "ai_locked": true })).await, FORBIDDEN);
        assert_eq!(send("PATCH", "/api/collections/2".into(), json!({ "name": "Belege" })).await, OK);
        assert_eq!(send("DELETE", "/api/collections/2".into(), Value::Null).await, UNFILED);
        assert_eq!(send("DELETE", "/api/collections/4".into(), Value::Null).await, NOT_FOUND);

        // Unterdokument eines unsichtbaren Dokuments steht für sich
        let kind = json!({ "target": arzt, "kind": "child" });
        assert_eq!(call(&app, "POST", &format!("/api/documents/{eingang}/links"), &main, kind).await.0, NO_CONTENT);
        let (_, v) = get("/api/documents?hide_children=true".into()).await;
        let d = v["items"].as_array().unwrap().iter().find(|d| d["id"] == arzt).expect("sichtbar").clone();
        assert!(d["parent_id"].is_null() && d["parent_title"].is_null(), "{d}");
        assert!(get(format!("/api/documents/{arzt}/links")).await.1["parent"].is_null());

        // … und lässt sich ihm nicht wegnehmen
        let kind = json!({ "target": hof, "kind": "child" });
        assert_eq!(call(&app, "POST", &format!("/api/documents/{privat}/links"), &main, kind.clone()).await.0, NOT_FOUND);
        assert_eq!(call(&app, "POST", &format!("/api/documents/{eingang}/links"), &main, kind.clone()).await.0, NO_CONTENT);
        assert_eq!(send("POST", format!("/api/documents/{rechnung}/links"), kind).await, FORBIDDEN);
        // Einstellungen des Betriebs nur für Verwalter (die Quellen ruft der Server ab)
        assert_eq!(send("PUT", "/api/farm/news/feeds".into(), json!({ "feeds": [] })).await, FORBIDDEN);
        assert_eq!(send("PUT", "/api/farm/weather/place".into(), json!({ "name": "x", "lat": 1.0, "lon": 1.0 })).await, FORBIDDEN);
        assert_eq!(get("/api/farm/places?q=".into()).await.0, FORBIDDEN);

        // Entzug wirkt sofort, auch für den Sync-Ordner
        let state = get("/api/sync".into()).await.1["state"].as_str().unwrap().to_string();
        assert_eq!(get(format!("/api/sync?since={state}")).await.1["unchanged"], true);
        let path = format!("/api/users/{}", u["id"]);
        call(&app, "PATCH", &path, &main, json!({ "scope": { "collections": [] } })).await;
        let (_, v) = get(format!("/api/sync?since={state}")).await;
        assert_eq!((v["unchanged"].as_bool(), v["documents"].as_array().unwrap().len()), (Some(false), 0));
        assert_eq!(get("/api/documents".into()).await.1["total"], 0);
        assert_eq!(call(&app, "GET", &file(info), "", Value::Null).await.0, NOT_FOUND);
        // Alles freigeben
        call(&app, "PATCH", &path, &main, json!({ "scope": { "collections": null } })).await;
        assert_eq!(get(format!("/api/documents/{eingang}")).await.0, OK);
        cleanup_test_state(&st);
    }

    pub(in crate::api) async fn test_state_with_password() -> (AppState, tokio::sync::mpsc::UnboundedReceiver<i64>) {
        let (mut st, rx) = test_state().await;
        std::sync::Arc::get_mut(&mut st.inner).unwrap().config.password = Some("haupt".into());
        (st, rx)
    }
}
