// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Vorschläge zum Einsortieren (siehe [`crate::suggest`]). Angenommen werden sie
//! über `/api/documents/bulk` bzw. `/api/contracts/{id}/documents/{doc}`, wie jede
//! andere Zuordnung.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use shared::{Suggestion, SuggestionCheck, SuggestionReject, SuggestionRequest, SuggestionScan};

use crate::auth::CurrentUser;
use crate::error::AppResult;
use crate::rights::Rights;
use crate::state::AppState;

/// Höchstens so viele Dokumente je Anfrage
const MAX: usize = 200;

pub async fn list(
    State(st): State<AppState>,
    rights: Rights,
    Extension(me): Extension<CurrentUser>,
    Json(mut r): Json<SuggestionRequest>,
) -> AppResult<Json<Vec<Suggestion>>> {
    r.ids.truncate(MAX);
    let ids = rights.editable(&st.pool, &r.ids).await?;
    let mut out = crate::suggest::for_docs(&st, &ids, me.admin, rights.is_full()).await?;
    crate::suggest::add_splits(&st, &ids, &mut out).await?;
    Ok(Json(out))
}

pub async fn reject(
    State(st): State<AppState>,
    rights: Rights,
    Extension(me): Extension<CurrentUser>,
    Path(id): Path<i64>,
    Json(r): Json<SuggestionReject>,
) -> AppResult<StatusCode> {
    rights.doc(&st.pool, id).await?;
    rights.check_edit(&st.pool, &[id]).await?;
    // Nur, was diesem Benutzer auch vorgeschlagen wird
    let collections = if rights.is_full() { r.collection_ids } else { Vec::new() };
    let contracts = r.contract_id.filter(|_| me.admin).into_iter().collect();
    for (table, col, from, ids) in [
        ("suggestion_rejects", "collection_id", "collections", collections),
        ("suggestion_contract_rejects", "contract_id", "contracts", contracts),
        ("suggestion_person_rejects", "person_id", "persons", r.person_ids),
    ] {
        for x in ids {
            sqlx::query(&format!("INSERT OR IGNORE INTO {table} (document_id, {col}) SELECT ?, id FROM {from} WHERE id = ?"))
                .bind(id)
                .bind(x)
                .execute(&st.pool)
                .await?;
        }
    }
    if r.split {
        sqlx::query("INSERT OR IGNORE INTO suggestion_split_rejects (document_id) VALUES (?)").bind(id).execute(&st.pool).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn check(State(st): State<AppState>) -> AppResult<Json<SuggestionCheck>> {
    Ok(Json(crate::suggest::check(&st).await?))
}

pub async fn scan(State(st): State<AppState>) -> AppResult<Json<SuggestionScan>> {
    Ok(Json(crate::suggest::scan(&st).await?))
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::{json, Value};

    use crate::api::users::tests::{call, login, test_state_with_password};
    use crate::state::cleanup_test_state;

    #[tokio::test]
    async fn rights() {
        let (st, _rx) = test_state_with_password().await;
        let app = crate::api::router(st.clone());
        let main = login(&app, "", "haupt").await.unwrap();
        let (_, coll) = call(&app, "POST", "/api/collections", &main, json!({ "name": "Strom" })).await;
        let words = "Stromrechnung Zählerstand Verbrauch Kilowattstunden Abschlag Netzentgelt Arbeitspreis Jahresabrechnung Grundpreis";
        let mut ids = Vec::new();
        for n in 0..4 {
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO documents (title, original_filename, mime, extension, size, sha256, created_at, updated_at, extract_status, content) \
                 VALUES ('Strom', 's.pdf', 'application/pdf', 'pdf', 1, ?, 0, 0, 'done', ?) RETURNING id",
            )
            .bind(n.to_string())
            .bind(words)
            .fetch_one(&st.pool)
            .await
            .unwrap();
            ids.push(id);
        }
        call(&app, "POST", "/api/documents/bulk", &main, json!({ "ids": ids[..3], "add_collections": [coll["id"]] })).await;
        st.reindex_all().await.unwrap();

        let ask = json!({ "ids": ids });
        let (s, v) = call(&app, "POST", "/api/suggestions", &main, ask.clone()).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!((v.as_array().unwrap().len(), &v[0]["document_id"], &v[0]["collection_ids"][0]), (1, &json!(ids[3]), &coll["id"]));

        // Eingeschränkte Benutzer: nichts über den Eingang, keine Prüfung
        let user = json!({ "name": "Anna", "password": "geheim-anna", "scope": { "collections": [{ "id": coll["id"], "write": true }] } });
        let (s, v) = call(&app, "POST", "/api/users", &main, user).await;
        assert!(s.is_success(), "{v}");
        let anna = login(&app, "Anna", "geheim-anna").await.unwrap();
        let reject = format!("/api/documents/{}/suggestion/reject", ids[3]);
        let body = json!({ "collection_ids": [coll["id"]] });
        assert_eq!(call(&app, "POST", "/api/suggestions", &anna, ask.clone()).await, (StatusCode::OK, json!([])));
        assert_eq!(call(&app, "POST", &reject, &anna, body.clone()).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&app, "POST", "/api/admin/check-suggestions", &anna, Value::Null).await.0, StatusCode::FORBIDDEN);

        // Personen in Dokumenten, die sie bearbeiten darf, aber keine Verträge
        let (_, p) = call(&app, "POST", "/api/persons", &main, json!({ "name": "Erika Mustermann" })).await;
        sqlx::query("INSERT INTO contracts (name, number, created_at) VALUES ('Geheim', 'AB-12345', 0)").execute(&st.pool).await.unwrap();
        sqlx::query("UPDATE documents SET content = content || ' Erika Mustermann AB-12345' WHERE id = ?").bind(ids[0]).execute(&st.pool).await.unwrap();
        let one = json!({ "ids": [ids[0]] });
        let (_, v) = call(&app, "POST", "/api/suggestions", &anna, one.clone()).await;
        assert_eq!((&v[0]["persons"][0]["id"], &v[0]["contract"]), (&p, &Value::Null));
        let (_, v) = call(&app, "POST", "/api/suggestions", &main, one.clone()).await;
        assert_eq!(v[0]["contract"]["name"], "Geheim");
        // Bestand durchsuchen und gemeinsam verknüpfen: nur Verwalter
        assert_eq!(call(&app, "POST", "/api/admin/scan-suggestions", &anna, Value::Null).await.0, StatusCode::FORBIDDEN);
        let (_, v) = call(&app, "POST", "/api/admin/scan-suggestions", &main, Value::Null).await;
        assert_eq!((&v["checked"], v["groups"].as_array().unwrap().len()), (&json!(4), 2));
        let contract = format!("/api/contracts/{}/documents", v["groups"][0]["id"]);
        assert_eq!(call(&app, "POST", &contract, &anna, one.clone()).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call(&app, "POST", &contract, &main, json!({ "ids": [ids[0], 9999] })).await.0, StatusCode::NOT_FOUND);
        let (_, v) = call(&app, "POST", "/api/admin/scan-suggestions", &main, Value::Null).await;
        assert_eq!(v["groups"][0]["kind"], "contract", "nichts halb verknüpft");
        assert_eq!(call(&app, "POST", &contract, &main, one.clone()).await.0, StatusCode::NO_CONTENT);
        let (_, v) = call(&app, "POST", "/api/admin/scan-suggestions", &main, Value::Null).await;
        assert_eq!((v["groups"].as_array().unwrap().len(), &v["groups"][0]["kind"]), (1, &json!("person")));

        let path = format!("/api/documents/{}/suggestion/reject", ids[0]);
        assert_eq!(call(&app, "POST", &path, &anna, json!({ "person_ids": [p] })).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "POST", "/api/suggestions", &anna, one).await.1, json!([]));

        assert_eq!(call(&app, "POST", &reject, &main, body).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "POST", "/api/suggestions", &main, json!({ "ids": [ids[3]] })).await.1, json!([]));
        let (_, v) = call(&app, "POST", "/api/admin/check-suggestions", &main, Value::Null).await;
        assert_eq!((&v["checked"], &v["correct"]), (&json!(3), &json!(3)));
        cleanup_test_state(&st);
    }
}
