// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Verlauf abrufen: je Dokument, Aufgabe und Vertrag für alle, die sie sehen; alles nur für Verwalter.

use axum::extract::{Path, Query, State};
use axum::{Extension, Json};
use serde::Deserialize;
use shared::{Change, ChangeList};

use crate::auth::CurrentUser;
use crate::error::AppResult;
use crate::history::{self, Filter, Kind};
use crate::rights::Rights;
use crate::state::AppState;

/// Einträge je Abruf der Gesamtübersicht
const PAGE: usize = 100;

pub async fn document(State(st): State<AppState>, rights: Rights, Path(id): Path<i64>) -> AppResult<Json<Vec<Change>>> {
    rights.doc(&st.pool, id).await?;
    Ok(Json(allowed(&st, &rights, history::of(&st.pool, Kind::Document, id).await?).await?))
}

pub async fn todo(State(st): State<AppState>, rights: Rights, Extension(me): Extension<CurrentUser>, Path(id): Path<i64>) -> AppResult<Json<Vec<Change>>> {
    super::todos::check_visible(&st, id, me.id).await?;
    Ok(Json(allowed(&st, &rights, history::of(&st.pool, Kind::Todo, id).await?).await?))
}

/// Nur Verwalter kommen hierher, sie sehen alle Dokumente
pub async fn contract(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<Json<Vec<Change>>> {
    Ok(Json(history::of(&st.pool, Kind::Contract, id).await?))
}

/// Namen von Sammlungen und Dokumenten weglassen, die der Benutzer nicht sieht
async fn allowed(st: &AppState, rights: &Rights, mut list: Vec<Change>) -> AppResult<Vec<Change>> {
    if rights.is_full() {
        return Ok(list);
    }
    let is_doc = |c: &Change| matches!(c.field.as_str(), "parent" | "related" | "document");
    let docs: Vec<i64> = list.iter().filter(|c| is_doc(c)).filter_map(|c| c.ref_id).collect();
    let docs = rights.visible(&st.pool, &docs).await?;
    list.retain(|c| match c.ref_id {
        Some(r) if is_doc(c) => docs.contains(&r),
        Some(r) if c.field == "collection" => rights.sees(r),
        _ => true,
    });
    Ok(list)
}

#[derive(Deserialize)]
pub struct Params {
    #[serde(default)]
    before: i64,
    #[serde(default)]
    actor: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    q: String,
}

pub async fn all(State(st): State<AppState>, Query(p): Query<Params>) -> AppResult<Json<ChangeList>> {
    let f = Filter { before: p.before, actor: p.actor, kind: p.kind, query: p.q };
    let mut items = history::search(&st.pool, &f, PAGE as i64 + 1).await?;
    let more = items.len() > PAGE;
    items.truncate(PAGE);
    Ok(Json(ChangeList { items, more, actors: history::actors(&st.pool).await? }))
}

#[cfg(test)]
mod tests {
    use crate::api::users::tests::{call, login, test_state_with_password, upload};
    use crate::state::cleanup_test_state;
    use axum::http::StatusCode;
    use serde_json::{json, Value};

    /// „Feld alt>neu“ je Eintrag, älteste zuerst
    fn rows(v: &Value) -> Vec<String> {
        let list = v.get("items").unwrap_or(v).as_array().unwrap();
        let s = |c: &Value, k: &str| c[k].as_str().unwrap_or("-").to_string();
        list.iter().rev().map(|c| format!("{}: {} {}>{}", s(c, "actor"), s(c, "field"), s(c, "old"), s(c, "new"))).collect()
    }

    #[tokio::test]
    async fn who_changed_what() {
        let (st, _rx) = test_state_with_password().await;
        let app = crate::api::router(st.clone());
        let main = login(&app, "", "haupt").await.unwrap();
        let mut colls = Vec::new();
        for name in ["Offen", "Geheim"] {
            colls.push(call(&app, "POST", "/api/collections", &main, json!({ "name": name })).await.1["id"].as_i64().unwrap());
        }
        let scope = json!({ "collections": [{ "id": colls[0], "write": true }] });
        let (_, anna) = call(&app, "POST", "/api/users", &main, json!({ "name": "Anna", "password": "geheim-anna", "scope": scope })).await;
        let anna_t = login(&app, "Anna", "geheim-anna").await.unwrap();

        // Dokument: anlegen, ändern (nichts Gleiches), Unsichtbares fehlt für Anna
        let (s, v) = upload(&app, &anna_t, "Scan.txt", "x", &colls[0].to_string()).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let id = v[0]["document"]["id"].as_i64().unwrap();
        let path = format!("/api/documents/{id}");
        let tag = call(&app, "POST", "/api/tags", &main, json!({ "name": "offen" })).await.1["id"].as_i64().unwrap();
        let (s, _) = call(&app, "PATCH", &path, &anna_t, json!({ "title": "Rechnung", "description": "vertraulich", "tag_ids": [tag] })).await;
        assert_eq!(s, StatusCode::OK);
        call(&app, "PATCH", &path, &main, json!({ "title": "Rechnung", "collection_ids": colls })).await;
        call(&app, "DELETE", &path, &main, Value::Null).await;
        call(&app, "POST", "/api/trash/restore", &main, json!({ "ids": [id] })).await;
        let want = [
            "Anna: created ->Scan.txt",
            "Anna: note ->-",
            "Anna: tag ->offen",
            "Anna: title Scan>Rechnung",
            "Hauptanmeldung: collection ->Geheim",
            "Hauptanmeldung: trashed ->-",
            "Hauptanmeldung: restored ->-",
        ];
        assert_eq!(rows(&call(&app, "GET", &format!("{path}/history"), &main, Value::Null).await.1), want);
        let seen: Vec<_> = want.iter().filter(|w| !w.contains("Geheim")).collect();
        assert_eq!(rows(&call(&app, "GET", &format!("{path}/history"), &anna_t, Value::Null).await.1).iter().collect::<Vec<_>>(), seen);

        // Aufgabe: Abhaken einer wiederkehrenden legt eine neue an; Privates bleibt draußen
        let (_, t) = call(&app, "POST", "/api/todos", &anna_t, json!({ "title": "Düngen", "due": "2026-03-01", "repeat": "1w" })).await;
        let (_, p) = call(&app, "POST", "/api/todo-lists", &anna_t, json!({ "name": "Meine", "private": true })).await;
        let (_, q) = call(&app, "POST", "/api/todos", &anna_t, json!({ "title": "Geschenk", "list_id": p })).await;
        let todo = format!("/api/todos/{t}");
        call(&app, "PATCH", &todo, &main, json!({ "done": true })).await;
        assert_eq!(rows(&call(&app, "GET", &format!("{todo}/history"), &anna_t, Value::Null).await.1), ["Anna: created ->-", "Hauptanmeldung: done ->"]);
        assert_eq!(call(&app, "GET", &format!("/api/todos/{q}/history"), &main, Value::Null).await.0, StatusCode::NOT_FOUND);
        call(&app, "PATCH", &format!("/api/todos/{q}"), &anna_t, json!({ "title": "Geschenk 2", "starred": true })).await;
        call(&app, "PATCH", &todo, &anna_t, json!({ "list_id": p, "title": "Heimlich" })).await;

        // Übersicht nur für Verwalter, ohne Privates und ohne Inhalt von Notizen und Passwörtern
        assert_eq!(call(&app, "GET", "/api/history", &anna_t, Value::Null).await.0, StatusCode::FORBIDDEN);
        let user = format!("/api/users/{}", anna["id"]);
        call(&app, "PATCH", &user, &main, json!({ "password": "ganz-neu-anna", "scope": { "collections": null } })).await;
        let (_, all) = call(&app, "GET", "/api/history", &main, Value::Null).await;
        for no in ["Geschenk", "Heimlich", "Meine", "vertraulich", "argon2"] {
            assert!(!all.to_string().contains(no), "{no}");
        }
        assert_eq!(all["actors"], json!(["Anna", "Hauptanmeldung"]));
        let (_, v) = call(&app, "GET", "/api/history?kind=user", &main, Value::Null).await;
        assert_eq!(rows(&v), [
            "Hauptanmeldung: created ->-",
            "Hauptanmeldung: collection Offen (bearbeiten)>-",
            "Hauptanmeldung: password ->-",
            "Hauptanmeldung: scoped >-",
        ]);
        let (_, v) = call(&app, "GET", "/api/history?kind=todo&actor=Anna", &main, Value::Null).await;
        assert_eq!(rows(&v), ["Anna: created ->-", "Anna: private ->-"]);

        // Sammlung löschen: steht auch beim Dokument; endgültig Gelöschtes bleibt in der Übersicht
        call(&app, "DELETE", &format!("/api/collections/{}", colls[1]), &main, Value::Null).await;
        call(&app, "DELETE", &path, &main, Value::Null).await;
        call(&app, "POST", "/api/trash/delete", &main, json!({ "ids": [id] })).await;
        let (_, v) = call(&app, "GET", "/api/history?q=Rechnung", &main, Value::Null).await;
        let r = rows(&v);
        assert_eq!(r[r.len() - 3..], ["Hauptanmeldung: collection Geheim>-", "Hauptanmeldung: trashed ->-", "Hauptanmeldung: deleted ->-"]);
        let last = v["items"].as_array().unwrap().last().unwrap()["id"].as_i64().unwrap();
        assert!(rows(&call(&app, "GET", &format!("/api/history?q=Rechnung&before={last}"), &main, Value::Null).await.1).is_empty());

        // KI-Zugang mit Namen des Schlüssels
        let (_, key) = call(&app, "POST", "/api/mcp/tokens", &main, json!({ "name": "Claude", "can_todos": true })).await;
        let rpc = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "create_todo", "arguments": { "title": "Von der KI" } } });
        assert_eq!(call(&app, "POST", "/mcp", key["token"].as_str().unwrap(), rpc).await.0, StatusCode::OK);
        let (_, v) = call(&app, "GET", "/api/history?q=Von%20der%20KI", &main, Value::Null).await;
        assert_eq!(rows(&v), ["KI-Zugang „Claude“: created ->-"]);
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn contracts_and_bank() {
        let (st, _rx) = test_state_with_password().await;
        let app = crate::api::router(st.clone());
        let t = login(&app, "", "haupt").await.unwrap();
        let a = upload(&app, &t, "Police.txt", "a", "").await.1[0]["document"]["id"].as_i64().unwrap();
        let (_, id) = call(&app, "POST", "/api/contracts", &t, json!({ "name": "Kfz", "months": 1, "amount": -4500 })).await;
        let path = format!("/api/contracts/{id}");
        let new = json!({ "name": "Kfz", "partner": "R+V", "number": "123456", "months": 12, "amount": -5000, "start_date": "2026-01-01", "note": "vertraulich" });
        let (s, v) = call(&app, "PUT", &path, &t, new).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        call(&app, "POST", &format!("{path}/documents"), &t, json!({ "ids": [a] })).await;
        call(&app, "DELETE", &format!("{path}/documents/{a}"), &t, Value::Null).await;

        // Merkmale: gelernt, an einen anderen Vertrag gegeben, gelöscht
        let (_, other) = call(&app, "POST", "/api/contracts", &t, json!({ "name": "Haus", "months": 1 })).await;
        for sql in [
            "INSERT INTO bank_connections (id, secret_key, name, blz) VALUES (9, 'x', 'VB', '1')",
            "INSERT INTO bank_accounts (id, connection_id, account_key) VALUES (9, 9, 'k')",
            "INSERT INTO bank_transactions (id, account_id, date, amount, currency, mandate, creditor) VALUES (9, 9, '2026-01-02', -5000, 'EUR', 'M-17', 'DE1')",
        ] {
            sqlx::query(sql).execute(&st.pool).await.unwrap();
        }
        for c in [&id, &other] {
            let (s, v) = call(&app, "POST", "/api/bank/transactions/9/contract", &t, json!({ "contract_id": c, "remember": true })).await;
            assert_eq!(s, StatusCode::OK, "{v}");
        }
        let (_, v) = call(&app, "GET", &format!("/api/contracts/{other}/history"), &t, Value::Null).await;
        assert_eq!(rows(&v), ["Hauptanmeldung: created ->-", "Hauptanmeldung: rule ->M-17"]);
        let (_, v) = call(&app, "GET", &format!("{path}/history"), &t, Value::Null).await;
        let h: Vec<String> = rows(&v).iter().map(|r| r.replace("Hauptanmeldung: ", "")).collect();
        assert_eq!(h, [
            "created ->-", "amount -4500>-5000", "months 1>12", "note ->-", "number ->123456", "partner ->R+V", "start_date ->2026-01-01",
            "document ->Police", "document Police>-", "rule ->M-17", "rule M-17>-",
        ]);
        call(&app, "DELETE", &path, &t, Value::Null).await;
        let (_, v) = call(&app, "GET", "/api/history?kind=contract&q=Kfz", &t, Value::Null).await;
        assert_eq!(rows(&v).last().unwrap(), "Hauptanmeldung: deleted ->-");

        // Bankzugang: ohne Anmeldename und PIN
        let bank = "/api/bank/connections/9";
        crate::bank::update_secrets(&st, |s| {
            s.insert("x".into(), crate::bank::Secret { username: "alt".into(), pin: Some("98765".into()), session: None });
        })
        .await
        .unwrap();
        call(&app, "PATCH", bank, &t, json!({ "name": "Volksbank", "auto": true })).await;
        call(&app, "PATCH", bank, &t, json!({ "forget_pin": true })).await;
        call(&app, "PATCH", bank, &t, json!({ "forget_pin": true })).await;
        call(&app, "PATCH", bank, &t, json!({ "username": "geheimname" })).await;
        call(&app, "DELETE", bank, &t, Value::Null).await;
        let (_, v) = call(&app, "GET", "/api/history?kind=bank", &t, Value::Null).await;
        let h: Vec<String> = rows(&v).iter().map(|r| r.replace("Hauptanmeldung: ", "")).collect();
        assert_eq!(h, ["auto ->", "name VB>Volksbank", "pin ->-", "login ->-", "deleted ->-"]);
        let (_, v) = call(&app, "GET", "/api/history", &t, Value::Null).await;
        for no in ["vertraulich", "geheimname", "98765"] {
            assert!(!v.to_string().contains(no), "{no}");
        }
        cleanup_test_state(&st);
    }

    /// Alle Abfragen laufen, auch für Arten ohne eigenen Fall oben
    #[tokio::test]
    async fn farm_shares_and_links() {
        let (st, _rx) = test_state_with_password().await;
        let app = crate::api::router(st.clone());
        let t = login(&app, "", "haupt").await.unwrap();
        let (_, f) = call(&app, "POST", "/api/farm", &t, json!({ "kind": "field", "name": "Berg", "area": 2.5 })).await;
        let farm = format!("/api/farm/{}", f["id"]);
        let (s, v) = call(&app, "PATCH", &farm, &t, json!({ "kind": "field", "name": "Berg", "area": 3.5, "crop": "Weizen" })).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let (_, v) = call(&app, "GET", "/api/history?kind=farm", &t, Value::Null).await;
        assert_eq!(rows(&v), ["Hauptanmeldung: created ->-", "Hauptanmeldung: area 2,5 ha>3,5 ha", "Hauptanmeldung: crop ->Weizen"]);

        let a = upload(&app, &t, "A.txt", "a", "").await.1[0]["document"]["id"].as_i64().unwrap();
        let b = upload(&app, &t, "B.txt", "b", "").await.1[0]["document"]["id"].as_i64().unwrap();
        call(&app, "POST", &format!("/api/documents/{a}/links"), &t, json!({ "target": b, "kind": "child" })).await;
        call(&app, "PATCH", &format!("/api/documents/{b}"), &t, json!({ "farm_ids": [f["id"]] })).await;
        call(&app, "DELETE", &farm, &t, Value::Null).await;
        let (_, share) = call(&app, "POST", "/api/shares", &t, json!({ "document_id": b })).await;
        call(&app, "DELETE", &format!("/api/shares/{}", share["id"]), &t, Value::Null).await;
        let (_, v) = call(&app, "GET", &format!("/api/documents/{b}/history"), &t, Value::Null).await;
        let h: Vec<String> = rows(&v).iter().map(|r| r.replace("Hauptanmeldung: ", "")).collect();
        assert_eq!(h, ["created ->B.txt", "parent ->A", "farm ->Berg", "farm Berg>-", "share ->", "share >-"]);
        cleanup_test_state(&st);
    }
}
