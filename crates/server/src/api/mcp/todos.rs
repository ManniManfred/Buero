// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! MCP-Werkzeuge für Aufgaben: lesen, anlegen und abhaken, alles nur mit `can_todos`.
//!
//! - Private Listen bleiben für jeden Schlüssel unsichtbar.
//! - Aufgaben gehören zu keiner Sammlung: Auch ein eingeschränkter Schlüssel sieht alle
//!   gemeinsamen. Verknüpfte Dokumente erscheinen aber nur, wenn er sie sehen darf, Schläge
//!   und Tiere nur mit `farm`.
//! - Ändern, löschen und zuweisen geht nur in Büro selbst.

use super::*;

use axum::Extension;
use shared::{Todo, TodoInput, TodoStep, TodoUpdate, Todos};

use crate::api::todos;
use crate::auth::CurrentUser;
use crate::rights::Rights;

pub(super) const DENIED: &str = "Dieser Zugangsschlüssel darf keine Aufgaben sehen oder ändern";

/// Handelnder ohne eigene Listen: sieht nur die gemeinsamen
fn actor() -> CurrentUser {
    CurrentUser { id: todos::SHARED_ONLY, name: "KI-Zugang".into(), admin: false, scoped: false }
}

/// Gehört das Werkzeug hierher?
pub(super) fn is_tool(name: &str) -> bool {
    matches!(name, "list_todos" | "create_todo" | "complete_todos")
}

pub(super) async fn call(st: &AppState, lock: &Access, name: &str, args: &Value, perm: Perm) -> Result<Value, String> {
    match name {
        "list_todos" => list(st, lock, args, perm).await,
        "create_todo" => create(st, lock, args, perm).await,
        _ => complete(st, args).await,
    }
}

pub(super) fn tool_defs(perm: Perm) -> Vec<Value> {
    if !perm.can_todos {
        return Vec::new();
    }
    let mut new = json!({
        "title": { "type": "string" },
        "list_id": { "type": "integer", "description": "Aufgabenliste (siehe lists in list_todos), sonst die erste" },
        "due": { "type": "string", "description": "Fällig am, YYYY-MM-DD" },
        "remind": { "type": "string", "description": "Erinnerung per Push-Nachricht, YYYY-MM-DDTHH:MM (deutsche Zeit)" },
        "repeat": { "type": "string", "description": "Wiederholung: Anzahl und Einheit d, w, m oder y, z. B. 2w; 1t = werktags. \
            Ohne due ab heute" },
        "note": { "type": "string" },
        "starred": { "type": "boolean", "default": false, "description": "Als wichtig markieren" },
        "steps": { "type": "array", "items": { "type": "string" }, "description": "Teilschritte" },
        "document_ids": { "type": "array", "items": { "type": "integer" }, "description": "Dokumente, um die es geht" }
    });
    if perm.farm {
        new["farm_ids"] = json!({ "type": "array", "items": { "type": "integer" }, "description": "Schläge und Tiere (list_farm_objects)" });
    }
    vec![
        json!({
            "name": "list_todos",
            "title": "Aufgaben",
            "description": "Aufgaben der gemeinsamen Listen, nach Fälligkeit sortiert, dazu alle Listen mit ID und das heutige Datum. \
                Private Listen der Nutzer sind nicht dabei.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Wörter aus Titel, Notiz oder Teilschritten" },
                    "list_id": { "type": "integer" },
                    "due_until": { "type": "string", "description": "Nur bis zu diesem Tag (YYYY-MM-DD) Fälliges, auch Überfälliges" },
                    "include_done": { "type": "boolean", "default": false, "description": "Auch die letzten 500 erledigten" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 50 },
                    "offset": { "type": "integer", "minimum": 0, "default": 0 }
                }
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false }
        }),
        json!({
            "name": "create_todo",
            "title": "Aufgabe anlegen",
            "description": "Aufgabe in einer gemeinsamen Liste anlegen. Vorher mit list_todos nachsehen, ob es sie schon gibt.",
            "inputSchema": { "type": "object", "properties": new, "required": ["title"] },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false }
        }),
        json!({
            "name": "complete_todos",
            "title": "Aufgaben abhaken",
            "description": "Aufgaben als erledigt markieren oder mit done=false wieder öffnen. Bei wiederkehrenden entsteht dabei \
                die nächste (next in der Antwort).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ids": { "type": "array", "items": { "type": "integer" } },
                    "done": { "type": "boolean", "default": true }
                },
                "required": ["ids"]
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
        }),
    ]
}

async fn load(st: &AppState) -> Result<Todos, String> {
    todos::load(&st.pool, &Rights::full(), todos::SHARED_ONLY).await.map_err(|e| e.message)
}

/// Aufgaben für die Antwort; Verknüpftes nur, soweit der Schlüssel es sieht
async fn to_json(st: &AppState, lock: &Access, all: &Todos, list: &[&Todo], perm: Perm) -> Result<Vec<Value>, String> {
    let ids: Vec<i64> = list.iter().flat_map(|t| t.documents.iter().map(|d| d.id)).collect::<HashSet<_>>().into_iter().collect();
    let docs: HashSet<i64> = manage::visible_only(st, lock, &ids).await?.into_iter().map(|d| d.id).collect();
    let farm = if perm.farm {
        let ids: Vec<i64> = list.iter().flat_map(|t| t.farm_ids.iter().copied()).collect();
        manage::farm_of(st, &ids).await?
    } else {
        Vec::new()
    };
    Ok(list
        .iter()
        .map(|t| {
            let mut v = json!({
                "id": t.id,
                "title": t.title,
                "list": all.lists.iter().find(|l| l.id == t.list_id).map(|l| &l.name),
                "status": all.lists.iter().flat_map(|l| &l.columns).find(|c| c.id == t.column_id && !t.is_done()).map_or("Erledigt", |c| &c.name),
                "due": t.due,
                "remind": t.remind,
                "repeat": t.repeat,
                "starred": t.starred,
                "done": t.is_done(),
                "assignee": all.users.iter().find(|u| Some(u.id) == t.assignee_id).map(|u| &u.name),
                "note": t.note,
                "steps": t.steps,
                "documents": t.documents.iter().filter(|d| docs.contains(&d.id)).collect::<Vec<_>>(),
            });
            if perm.farm {
                v["farm"] = farm.iter().filter(|o| t.farm_ids.iter().any(|f| o["id"] == *f)).cloned().collect();
            }
            v
        })
        .collect())
}

async fn list(st: &AppState, lock: &Access, args: &Value, perm: Perm) -> Result<Value, String> {
    let query = shared::fold(&string(args, "query"));
    let words: Vec<&str> = query.split_whitespace().collect();
    let list_id = int(args, "list_id");
    let until = string(args, "due_until").trim().to_string();
    if !until.is_empty() && !crate::util::valid_date(&until) {
        return Err("due_until: ungültiges Datum (erwartet YYYY-MM-DD)".into());
    }
    let done = args.get("include_done").and_then(Value::as_bool).unwrap_or(false);
    let limit = int(args, "limit").unwrap_or(50).clamp(1, 200) as usize;
    let offset = int(args, "offset").unwrap_or(0).max(0) as usize;
    let all = load(st).await?;
    let mut hits: Vec<&Todo> = all
        .todos
        .iter()
        .filter(|t| {
            let mut text = format!("{}\n{}", t.title, t.note);
            for s in &t.steps {
                text = format!("{text}\n{}", s.title);
            }
            let text = shared::fold(&text);
            (done || !t.is_done())
                && list_id.is_none_or(|l| l == t.list_id)
                && (until.is_empty() || t.due.as_ref().is_some_and(|d| *d <= until))
                && words.iter().all(|w| text.contains(w))
        })
        .collect();
    // Offene zuerst nach Fälligkeit, ohne Datum danach; Erledigte bleiben in ihrer Reihenfolge (neueste zuerst)
    hits.sort_by_key(|t| if t.is_done() { (true, true, None) } else { (false, t.due.is_none(), t.due.clone()) });
    let page: Vec<&Todo> = hits.iter().skip(offset).take(limit).copied().collect();
    Ok(json!({
        "today": crate::blink::local_date_time(now()).0,
        "lists": all.lists.iter().map(|l| json!({ "id": l.id, "name": l.name })).collect::<Vec<_>>(),
        "total": hits.len(),
        "offset": offset,
        "results": to_json(st, lock, &all, &page, perm).await?,
    }))
}

async fn create(st: &AppState, lock: &Access, args: &Value, perm: Perm) -> Result<Value, String> {
    let document_ids = id_list(args, "document_ids");
    let visible = manage::visible_only(st, lock, &document_ids).await?;
    if let Some(d) = document_ids.iter().find(|d| !visible.iter().any(|v| v.id == **d)) {
        return Err(format!("Dokument {d} nicht gefunden"));
    }
    let farm_ids = id_list(args, "farm_ids");
    if !farm_ids.is_empty() {
        if !perm.farm {
            return Err("Der Bereich „Betrieb“ ist ausgeschaltet oder für diesen Zugangsschlüssel nicht sichtbar".into());
        }
        let known = manage::farm_of(st, &farm_ids).await?;
        if let Some(f) = farm_ids.iter().find(|f| !known.iter().any(|o| o["id"] == **f)) {
            return Err(format!("Schlag oder Tier {f} nicht gefunden"));
        }
    }
    let text = |key: &str| Some(string(args, key)).filter(|s| !s.trim().is_empty());
    let input = TodoInput {
        title: string(args, "title"),
        list_id: int(args, "list_id"),
        due: text("due"),
        remind: text("remind"),
        repeat: text("repeat"),
        note: string(args, "note"),
        starred: args.get("starred").and_then(Value::as_bool).unwrap_or(false),
        steps: string_list(args, "steps").into_iter().map(|title| TodoStep { title, done: false }).collect(),
        document_ids,
        farm_ids,
        ..Default::default()
    };
    let id = todos::create(State(st.clone()), Rights::full(), Extension(actor()), Json(input)).await.map_err(|e| e.message)?.0;
    let all = load(st).await?;
    let new: Vec<&Todo> = all.todos.iter().filter(|t| t.id == id).collect();
    to_json(st, lock, &all, &new, perm).await?.pop().ok_or_else(|| "Aufgabe nicht gefunden".into())
}

async fn complete(st: &AppState, args: &Value) -> Result<Value, String> {
    let ids = id_list(args, "ids");
    if ids.is_empty() {
        return Err("Parameter ids fehlt".into());
    }
    let done = args.get("done").and_then(Value::as_bool).unwrap_or(true);
    let (mut changed, mut next, mut missing) = (Vec::new(), Vec::new(), Vec::new());
    for id in ids {
        let u = TodoUpdate { done: Some(done), ..Default::default() };
        match todos::update(State(st.clone()), Rights::full(), Extension(actor()), Path(id), Json(u)).await {
            Ok(_) => changed.push(id),
            Err(e) if e.status == StatusCode::NOT_FOUND => {
                missing.push(id);
                continue;
            }
            Err(e) => return Err(format!("Aufgabe {id}: {}", e.message)),
        }
        if done {
            let n: Option<(i64, String, Option<String>)> =
                sqlx::query_as("SELECT n.id, n.title, n.due FROM todos t JOIN todos n ON n.id = t.successor_id WHERE t.id = ?")
                    .bind(id)
                    .fetch_optional(&st.pool)
                    .await
                    .map_err(err)?;
            next.extend(n.map(|(id, title, due)| json!({ "id": id, "title": title, "due": due })));
        }
    }
    if changed.is_empty() {
        return Err("Keine dieser Aufgaben gefunden".into());
    }
    Ok(json!({ "done": done, "changed": changed, "next": next, "not_found": missing }))
}

#[cfg(test)]
mod tests {
    use super::super::manage::tests::{run, sample, scoped, sql, ALL};
    use super::*;
    use crate::state::cleanup_test_state;

    #[tokio::test]
    async fn read_create_and_complete() {
        let st = sample().await;
        // Liste 2 ist privat für die Hauptanmeldung, 3 für einen Benutzer
        sql(
            &st,
            "INSERT INTO farm_objects (id, kind, name, created_at) VALUES (1, 'animal', 'Berta', 1); \
             INSERT INTO todo_lists (id, name, private_to, created_at) VALUES (2, 'Geheim', 0, 0), (3, 'Privat', 7, 0); \
             INSERT INTO todo_columns (id, list_id, name, position) VALUES (20, 2, 'x', 0), (30, 3, 'x', 0); \
             INSERT INTO todos (id, list_id, title, created_at) VALUES (1, 1, 'Dünger', 0), (2, 2, 'Geschenk', 0), (3, 3, 'Arzt', 0); \
             INSERT INTO todo_documents (todo_id, document_id) VALUES (1, 1), (1, 2), (1, 4); \
             INSERT INTO todo_farm (todo_id, object_id) VALUES (1, 1);",
        )
        .await;
        let titles = |v: &Value| v["results"].as_array().unwrap().iter().map(|t| t["title"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let docs = |t: &Value| t["documents"].as_array().unwrap().iter().map(|d| d["id"].as_i64().unwrap()).collect::<Vec<_>>();

        // Private Listen fehlen, Verknüpftes nur soweit sichtbar
        let v = run(&st, ALL, "list_todos", json!({})).await.unwrap();
        assert_eq!((titles(&v), v["lists"].as_array().unwrap().len()), (vec!["Dünger".to_string()], 1));
        assert_eq!((docs(&v["results"][0]), v["results"][0]["farm"][0]["id"].as_i64()), (vec![1, 4], Some(1)));
        let v = run(&st, scoped(), "list_todos", json!({ "query": "duenger" })).await.unwrap();
        assert_eq!((docs(&v["results"][0]), v["results"][0].get("farm")), (vec![1], None));

        // Anlegen, aber nicht in private Listen und nicht mit Unsichtbarem
        for bad in [
            json!({ "title": " " }),
            json!({ "title": "x", "list_id": 2 }),
            json!({ "title": "x", "document_ids": [2] }),
            json!({ "title": "x", "farm_ids": [9] }),
            json!({ "title": "x", "due": "morgen" }),
            json!({ "title": "x", "repeat": "oft" }),
        ] {
            assert!(run(&st, ALL, "create_todo", bad.clone()).await.is_err(), "{bad}");
        }
        assert!(run(&st, scoped(), "create_todo", json!({ "title": "x", "document_ids": [4] })).await.is_err());
        assert!(run(&st, scoped(), "create_todo", json!({ "title": "x", "farm_ids": [1] })).await.is_err());
        let new = json!({ "title": "Klauen", "due": "2026-03-04", "repeat": "1w", "note": "n", "steps": ["a", "b"], "document_ids": [1], "farm_ids": [1] });
        let t = run(&st, ALL, "create_todo", new).await.unwrap();
        assert_eq!((t["list"].as_str(), t["status"].as_str(), t["repeat"].as_str(), t["note"].as_str()), (Some("Aufgaben"), Some("Offen"), Some("1w"), Some("n")));
        assert_eq!((t["steps"][1]["title"].as_str(), docs(&t), t["farm"][0]["id"].as_i64()), (Some("b"), vec![1], Some(1)));
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM todos").fetch_one(&st.pool).await.unwrap(), 4);
        let v = run(&st, ALL, "list_todos", json!({ "due_until": "2026-03-04" })).await.unwrap();
        assert_eq!(titles(&v), ["Klauen"]);

        // Abhaken legt die nächste an, Wiederöffnen nimmt sie zurück; Privates bleibt unberührt
        let id = t["id"].as_i64().unwrap();
        let v = run(&st, ALL, "complete_todos", json!({ "ids": [id, 2] })).await.unwrap();
        assert_eq!((v["changed"].clone(), v["not_found"].clone(), v["next"][0]["title"].as_str()), (json!([id]), json!([2]), Some("Klauen")));
        assert_eq!(titles(&run(&st, ALL, "list_todos", json!({ "include_done": true })).await.unwrap()), ["Klauen", "Dünger", "Klauen"]);
        run(&st, ALL, "complete_todos", json!({ "ids": [id], "done": false })).await.unwrap();
        assert_eq!(titles(&run(&st, ALL, "list_todos", json!({ "include_done": true })).await.unwrap()), ["Klauen", "Dünger"]);
        assert!(run(&st, ALL, "complete_todos", json!({ "ids": [2, 3] })).await.is_err());
        cleanup_test_state(&st);
    }
}
