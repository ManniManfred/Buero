// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! PDF mit mehreren am Stück gescannten Schreiben trennen: Vorschlag (siehe
//! [`crate::split`]), Bilder der Seiten und das Trennen selbst.

use std::collections::HashSet;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use shared::{DocumentSummary, SplitPage, SplitRequest, SplitSuggestion};

use super::documents::{sanitize_filename, store_uploads, Upload, UploadForm};
use super::trash::trash_docs;
use crate::db::DocRow;
use crate::error::{AppError, AppResult};
use crate::rights::Rights;
use crate::state::AppState;
use crate::{extract, util};

/// Seitenzahl der PDF; Fehler bei anderen Dateien
async fn page_count(st: &AppState, doc: &DocRow) -> AppResult<u32> {
    if !doc.extension.eq_ignore_ascii_case("pdf") {
        return Err(AppError::bad_request("Trennen lassen sich nur PDF-Dateien"));
    }
    let n = extract::pdf_page_count(&st.storage.file_path(&doc.sha256)).await.unwrap_or(0);
    u32::try_from(n).ok().filter(|n| *n > 0).ok_or_else(|| AppError::bad_request("Die PDF lässt sich nicht lesen"))
}

pub async fn suggest(State(st): State<AppState>, rights: Rights, Path(id): Path<i64>) -> AppResult<Json<SplitSuggestion>> {
    let doc = rights.doc(&st.pool, id).await?;
    rights.check_edit(&st.pool, &[id]).await?;
    let count = page_count(&st, &doc).await?;
    let (status, content): (String, Option<String>) =
        sqlx::query_as("SELECT extract_status, content FROM active_documents WHERE id = ?").bind(id).fetch_one(&st.pool).await?;
    let content = content.unwrap_or_default();
    let pending = matches!(status.as_str(), "pending" | "processing");
    let texts = if pending { None } else { extract::split_pages(&content, count.into()) };
    let pages = match &texts {
        Some(t) => crate::split::suggest(t, &util::fmt_date(util::now())),
        None => (0..count).map(|i| SplitPage { start: i == 0, ..Default::default() }).collect(),
    };
    // Ganz ohne Text (Texterkennung aus, nichts zu erkennen) hilft auch keine Wiederholung
    let needs_text = !pending && texts.is_none() && !content.is_empty();
    Ok(Json(SplitSuggestion { version: doc.version, pending, needs_text, pages }))
}

#[derive(Deserialize)]
pub struct PageParams {
    #[serde(default, deserialize_with = "crate::util::de_flag")]
    large: bool,
}

/// Bild einer Seite. Der Pfad endet auf `/thumbnail`, damit der Datei-Schlüssel gilt.
pub async fn page(
    State(st): State<AppState>,
    rights: Rights,
    Path((id, page)): Path<(i64, u32)>,
    Query(p): Query<PageParams>,
) -> AppResult<Response> {
    let doc = rights.doc(&st.pool, id).await?;
    if !doc.extension.eq_ignore_ascii_case("pdf") || page == 0 {
        return Err(AppError::not_found());
    }
    let jpeg = extract::render_page(&st.storage.file_path(&doc.sha256), page, if p.large { 1600 } else { 420 })
        .await
        .map_err(|_| AppError::not_found())?;
    Ok(([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "private, max-age=3600")], jpeg).into_response())
}

pub async fn split(
    State(st): State<AppState>,
    rights: Rights,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(r): Json<SplitRequest>,
) -> AppResult<Json<Vec<DocumentSummary>>> {
    let doc = rights.doc(&st.pool, id).await?;
    rights.check_edit(&st.pool, &[id]).await?;
    if r.trash_original {
        rights.check_delete(&st.pool, &[id]).await?;
    }
    if r.version != doc.version {
        return Err(AppError::new(StatusCode::CONFLICT, "Inzwischen gibt es eine neuere Version des Dokuments"));
    }
    let count = page_count(&st, &doc).await?;
    let mut seen = HashSet::new();
    if r.parts.is_empty() || r.parts.iter().any(|p| p.pages.is_empty()) {
        return Err(AppError::bad_request("Jedes Dokument braucht mindestens eine Seite"));
    }
    if !r.parts.iter().flat_map(|p| &p.pages).all(|p| (1..=count).contains(p) && seen.insert(*p)) {
        return Err(AppError::bad_request("Ungültige oder doppelte Seiten"));
    }
    if r.parts.len() == 1 && seen.len() == count as usize {
        return Err(AppError::bad_request("Es gibt nichts zu trennen"));
    }
    if r.parts.iter().filter_map(|p| p.date.as_deref()).any(|d| !d.is_empty() && !util::valid_date(d)) {
        return Err(AppError::bad_request("Ungültiges Datum (erwartet JJJJ-MM-TT)"));
    }
    let session = crate::auth::session_hash(&headers);
    // Läuft zu Ende, auch wenn der Browser inzwischen weg ist
    let job = async move {
        let dir = st.storage.tmp_dir().join(format!("trennen-{:016x}", rand::random::<u64>()));
        tokio::fs::create_dir_all(&dir).await?;
        let res = run(&st, &rights, &doc, &r, session, &dir).await;
        let _ = tokio::fs::remove_dir_all(&dir).await;
        res
    };
    tokio::spawn(crate::history::act_as(crate::history::actor(), job)).await?.map(Json)
}

async fn run(
    st: &AppState,
    rights: &Rights,
    doc: &DocRow,
    r: &SplitRequest,
    session: Option<String>,
    dir: &std::path::Path,
) -> AppResult<Vec<DocumentSummary>> {
    // Erst alle Dateien erzeugen, dann Dokumente anlegen
    let parts: Vec<Vec<u32>> = r.parts.iter().map(|p| p.pages.clone()).collect();
    let files = extract::split_pdf(&st.storage.file_path(&doc.sha256), &parts, dir)
        .await
        .map_err(|e| AppError::bad_request(format!("Die PDF lässt sich nicht trennen: {e:#}")))?;
    let collections: Vec<i64> = sqlx::query_scalar("SELECT collection_id FROM document_collections WHERE document_id = ?")
        .bind(doc.id)
        .fetch_all(&st.pool)
        .await?;
    let collections: Vec<i64> = collections.into_iter().filter(|c| rights.can_write(*c)).collect();

    let mut ids = Vec::with_capacity(files.len());
    for (i, (file, part)) in files.iter().zip(&r.parts).enumerate() {
        let title = match part.title.trim() {
            // Nicht der Titel: Den hat der Stapel womöglich schon vom ersten Schreiben
            "" => format!("{} ({})", util::title_from_filename(&doc.original_filename), i + 1),
            t => t.to_string(),
        };
        let safe: String = title.chars().map(|c| if r#"/\:*?"<>|"#.contains(c) { '_' } else { c }).take(200).collect();
        let stream = tokio_util::io::ReaderStream::new(tokio::fs::File::open(file).await?);
        let staged = st.storage.stage(stream, usize::MAX).await?;
        let form = UploadForm {
            uploads: vec![Upload { staged, filename: sanitize_filename(&format!("{safe}.pdf")), mime: "application/pdf".into() }],
            collections: collections.clone(),
            title: Some(title),
            date: part.date.clone().filter(|d| !d.is_empty()),
            file_mtime: doc.file_mtime,
            link_duplicates: true,
            // Zwei gleiche Seiten sind trotzdem zwei Dokumente
            always_new: true,
            rights: rights.clone(),
            // Das Dokument selbst wurde schon gemeldet
            silent: true,
            session: session.clone(),
            ..Default::default()
        };
        ids.extend(store_uploads(st, form).await?.into_iter().map(|u| u.document.id));
    }

    // Übrige Zuordnungen gelten für alle Teile
    let mut tx = st.pool.begin().await?;
    for id in &ids {
        for (table, col) in [("document_tags", "tag_id"), ("document_persons", "person_id"), ("document_farm", "object_id")] {
            sqlx::query(&format!("INSERT OR IGNORE INTO {table} (document_id, {col}) SELECT ?, {col} FROM {table} WHERE document_id = ?"))
                .bind(id)
                .bind(doc.id)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("UPDATE documents SET parent_id = (SELECT parent_id FROM documents WHERE id = ?) WHERE id = ?")
            .bind(doc.id)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    st.reindex(&ids).await?;
    if r.trash_original {
        trash_docs(st, &[doc.id]).await?;
    }
    rights.summaries(&st.pool, &ids).await
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::json;

    use crate::api::users::tests::{call, login, test_state_with_password};
    use crate::state::cleanup_test_state;

    /// Kleine PDF, je Seite die genannten Zeilen (die Querverweistabelle ergänzt poppler)
    fn pdf(pages: &[&[&str]]) -> Vec<u8> {
        let kids: String = (0..pages.len()).map(|i| format!("{} 0 R ", 4 + 2 * i)).collect();
        let mut s = format!(
            "%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [{kids}] /Count {} >>\nendobj\n\
             3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n",
            pages.len()
        );
        for (i, lines) in pages.iter().enumerate() {
            let text: String = lines.iter().map(|l| format!("({l}) Tj 0 -20 Td ")).collect();
            let text = format!("BT /F1 12 Tf 50 780 Td {text}ET");
            s += &format!(
                "{} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>\nendobj\n\
                 {} 0 obj\n<< /Length {} >>\nstream\n{text}\nendstream\nendobj\n",
                4 + 2 * i,
                5 + 2 * i,
                5 + 2 * i,
                text.len()
            );
        }
        (s + "trailer\n<< /Root 1 0 R >>\n%%EOF\n").into_bytes()
    }

    #[tokio::test]
    async fn suggest_and_split() {
        if std::process::Command::new("pdfseparate").arg("-v").output().is_err() {
            eprintln!("poppler fehlt, Test übersprungen");
            return;
        }
        let (st, rx) = test_state_with_password().await;
        let worker = crate::worker::spawn(st.clone(), rx);
        let app = crate::api::router(st.clone());
        let main = login(&app, "", "haupt").await.unwrap();
        let (_, coll) = call(&app, "POST", "/api/collections", &main, json!({ "name": "Post" })).await;
        let (_, tag) = call(&app, "POST", "/api/tags", &main, json!({ "name": "neu", "color": "" })).await;

        let data = pdf(&[
            &["Stadtwerke GmbH, Parkweg 24, 50823 Koeln", "Koeln, 12.03.2026", "Betreff: Abrechnung Strom", "Sehr geehrte Frau Muster,", "Seite 1 von 2"],
            &["Der Verbrauch lag bei 2400 Kilowattstunden im Jahr.", "Seite 2 von 2"],
            &[],
            &["Praxis Meier, Ringweg 5, 50667 Koeln", "Rechnung Nr. 4711", "Datum: 01.02.2026", "Sehr geehrte Frau Muster,", "Betrag 80 EUR"],
        ]);
        let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(axum::body::Bytes::from(data))]);
        let staged = st.storage.stage(stream, usize::MAX).await.unwrap();
        let form = super::UploadForm {
            uploads: vec![super::Upload { staged, filename: "Stapel.pdf".into(), mime: "application/pdf".into() }],
            tags: vec![tag["id"].as_i64().unwrap()],
            ..Default::default()
        };
        let id = super::store_uploads(&st, form).await.unwrap()[0].document.id;
        let url = format!("/api/documents/{id}/split");
        let mut v = json!(null);
        for _ in 0..200 {
            v = call(&app, "GET", &url, &main, json!(null)).await.1;
            if v["pending"] == false {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!((&v["pending"], &v["needs_text"], &v["version"]), (&json!(false), &json!(false), &json!(1)), "{v}");
        let starts: Vec<bool> = v["pages"].as_array().unwrap().iter().map(|p| p["start"].as_bool().unwrap()).collect();
        assert_eq!(starts, [true, false, false, true]);
        assert_eq!(v["pages"][0]["title"], "Stadtwerke GmbH – Abrechnung Strom");
        assert_eq!(v["pages"][3]["date"], "2026-02-01");

        // Hinweis, abgelehnt kommt er nicht wieder
        let ask = json!({ "ids": [id] });
        assert_eq!(call(&app, "POST", "/api/suggestions", &main, ask.clone()).await.1[0]["split_into"], 2);
        call(&app, "POST", &format!("/api/documents/{id}/suggestion/reject"), &main, json!({ "split": true })).await;
        assert_eq!(call(&app, "POST", "/api/suggestions", &main, ask).await.1, json!([]));

        // Wer nur liest, trennt nicht; Unsinniges wird abgelehnt und ändert nichts
        call(&app, "POST", "/api/documents/bulk", &main, json!({ "ids": [id], "add_collections": [coll["id"]] })).await;
        let user = json!({ "name": "Anna", "password": "geheim-anna", "scope": { "collections": [{ "id": coll["id"], "write": false }] } });
        assert!(call(&app, "POST", "/api/users", &main, user).await.0.is_success());
        let anna = login(&app, "Anna", "geheim-anna").await.unwrap();
        let good = json!({ "version": 1, "trash_original": true, "parts": [
            { "pages": [1, 2], "title": "Strom", "date": "2026-03-12" },
            { "pages": [4], "title": "" },
        ] });
        assert_eq!(call(&app, "POST", &url, &anna, good.clone()).await.0, StatusCode::FORBIDDEN);
        for parts in [json!([]), json!([{ "pages": [] }]), json!([{ "pages": [1, 1] }]), json!([{ "pages": [5] }]), json!([{ "pages": [1, 2, 3, 4] }])] {
            assert_eq!(call(&app, "POST", &url, &main, json!({ "version": 1, "parts": parts })).await.0, StatusCode::BAD_REQUEST);
        }
        assert_eq!(call(&app, "POST", &url, &main, json!({ "version": 2, "parts": [{ "pages": [1] }] })).await.0, StatusCode::CONFLICT);

        let (s, v) = call(&app, "POST", &url, &main, good.clone()).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!((&v[0]["title"], &v[0]["document_date"]), (&json!("Strom"), &json!("2026-03-12")));
        assert_eq!((&v[1]["title"], &v[1]["original_filename"]), (&json!("Stapel (2)"), &json!("Stapel (2).pdf")));
        for (d, pages) in [(&v[0], 2), (&v[1], 1)] {
            assert_eq!((&d["collection_ids"], &d["tag_ids"]), (&json!([coll["id"]]), &json!([tag["id"]])));
            let doc = crate::db::get_doc(&st.pool, d["id"].as_i64().unwrap()).await.unwrap().unwrap();
            assert_eq!(crate::extract::pdf_page_count(&st.storage.file_path(&doc.sha256)).await, Some(pages));
        }
        // Das alte liegt im Papierkorb, ein zweites Mal geht es nicht
        assert!(crate::db::get_doc(&st.pool, id).await.unwrap().is_none());
        assert_eq!(call(&app, "POST", &url, &main, good).await.0, StatusCode::NOT_FOUND);
        st.restart.cancel();
        let _ = worker.await;
        cleanup_test_state(&st);
    }
}
