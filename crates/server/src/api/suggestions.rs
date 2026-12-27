// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Vorschläge zum Einsortieren (siehe [`crate::suggest`]). Angenommen werden sie
//! über `/api/documents/bulk`, wie jede andere Zuordnung.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use shared::{Suggestion, SuggestionCheck, SuggestionReject, SuggestionRequest};

use crate::auth::CurrentUser;
use crate::error::{AppError, AppResult};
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
    // Den Eingang sieht nur, wer alles sieht
    if !rights.is_full() {
        return Ok(Json(Vec::new()));
    }
    r.ids.truncate(MAX);
    Ok(Json(crate::suggest::for_inbox(&st, &r.ids, me.admin).await?))
}

pub async fn reject(State(st): State<AppState>, rights: Rights, Path(id): Path<i64>, Json(r): Json<SuggestionReject>) -> AppResult<StatusCode> {
    if !rights.is_full() {
        return Err(AppError::not_found());
    }
    rights.doc(&st.pool, id).await?;
    for c in r.collection_ids {
        sqlx::query("INSERT OR IGNORE INTO suggestion_rejects (document_id, collection_id) SELECT ?, id FROM collections WHERE id = ?")
            .bind(id)
            .bind(c)
            .execute(&st.pool)
            .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn check(State(st): State<AppState>) -> AppResult<Json<SuggestionCheck>> {
    Ok(Json(crate::suggest::check(&st).await?))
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

        assert_eq!(call(&app, "POST", &reject, &main, body).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "POST", "/api/suggestions", &main, ask).await.1, json!([]));
        let (_, v) = call(&app, "POST", "/api/admin/check-suggestions", &main, Value::Null).await;
        assert_eq!((&v["checked"], &v["correct"]), (&json!(3), &json!(3)));
        cleanup_test_state(&st);
    }
}
