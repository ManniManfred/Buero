// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! PDF mit mehreren am Stück gescannten Schreiben trennen: Vorschlag (siehe
//! [`crate::split`]), Bilder der Seiten und das Trennen selbst.

use std::collections::HashSet;
use std::sync::Mutex;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use shared::{DocumentSummary, ScanPage, SplitPage, SplitRequest, SplitScan, SplitScanDocument, SplitSuggestion};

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
    let mut pages = match &texts {
        Some(t) => crate::split::suggest(t, &util::fmt_date(util::now())),
        None => (0..count).map(|i| SplitPage { start: i == 0, ..Default::default() }).collect(),
    };
    if let Some(texts) = &texts {
        let path = st.storage.file_path(&doc.sha256);
        let checks = texts.iter().enumerate().filter(|(_, t)| crate::split::maybe_blank(t)).map(|(i, _)| {
            let path = &path;
            async move {
                match blank(path, i as u32 + 1).await {
                    Ok(b) => b.then_some(i),
                    Err(e) => {
                        tracing::warn!("Seite {} von Dokument {id} nicht geprüft: {e:#}", i + 1);
                        None
                    }
                }
            }
        });
        for i in futures_util::future::join_all(checks).await.into_iter().flatten() {
            pages[i].blank = true;
        }
    }
    // Ganz ohne Text hilft auch keine Wiederholung; ohne Texterkennung ginge der vorhandene verloren
    let needs_text = st.config.ocr_enabled && !pending && texts.is_none() && !content.is_empty();
    Ok(Json(SplitSuggestion { version: doc.version, pending, needs_text, pages }))
}

/// Größtes Bild einer Seite; die Scan-Ansicht schickt rund 1 MB
pub const MAX_IMAGE: usize = 16 * 1024 * 1024;
/// So viele Seiten schlägt [`suggest_texts`] auf einmal vor
const MAX_TEXTS: usize = 1000;

/// Text einer Seite noch während des Scannens erkennen. Gespeichert wird nichts.
pub async fn read_page(State(st): State<AppState>, body: Bytes) -> AppResult<Json<ScanPage>> {
    // Einige Kerne bleiben für alles andere frei
    static BUSY: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    if !st.config.ocr_enabled {
        return Err(AppError::bad_request("Die Texterkennung ist auf diesem Server ausgeschaltet"));
    }
    // Tesseract nähme sonst auch eine Liste mit Dateinamen
    if !body.starts_with(&[0xff, 0xd8, 0xff]) {
        return Err(AppError::bad_request("Das ist kein JPEG-Bild"));
    }
    let job = async move {
        let _permit = BUSY.acquire().await?;
        let path = st.storage.tmp_dir().join(format!("seite-{:016x}.jpg", rand::random::<u64>()));
        let text = match tokio::fs::write(&path, &body).await {
            Ok(()) => extract::ocr_image(&path, &st.config.ocr_lang).await,
            Err(e) => Err(e.into()),
        };
        let _ = tokio::fs::remove_file(&path).await;
        let text = text?.replace(extract::PAGE_BREAK, "\n").trim().to_string();
        let blank = crate::split::maybe_blank(&text)
            && tokio::task::spawn_blocking(move || {
                image::load_from_memory(&body).is_ok_and(|i| crate::split::is_blank(&i.thumbnail(1000, 1000).into_luma8()))
            })
            .await?;
        anyhow::Ok(ScanPage { text, blank })
    };
    // Räumt auch auf, wenn der Client inzwischen weg ist
    let page = tokio::spawn(job).await?;
    page.map(Json).map_err(|e| {
        tracing::warn!("Gescannte Seite nicht erkannt: {e:#}");
        AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "Der Text ließ sich nicht erkennen")
    })
}

/// Trennvorschlag aus den Texten der Seiten, für noch nicht gespeicherte Scans
pub async fn suggest_texts(Json(texts): Json<Vec<String>>) -> AppResult<Json<Vec<SplitPage>>> {
    if texts.len() > MAX_TEXTS {
        return Err(AppError::bad_request("Zu viele Seiten"));
    }
    let today = util::fmt_date(util::now());
    let pages = tokio::task::spawn_blocking(move || {
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        crate::split::suggest(&texts, &today)
    });
    Ok(Json(pages.await?))
}

async fn blank(path: &std::path::Path, page: u32) -> anyhow::Result<bool> {
    let jpeg = extract::render_page(path, page, 1000).await?;
    tokio::task::spawn_blocking(move || Ok(crate::split::is_blank(&image::load_from_memory(&jpeg)?.into_luma8()))).await?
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

/// Laufende Suche im Bestand: gelesen, insgesamt, abbrechen
static SCAN: Mutex<Option<(i64, i64, bool)>> = Mutex::new(None);

/// Mehrseitige PDFs mit Text, neueste zuerst
const SCANNED: &str = "FROM active_documents WHERE lower(extension) = 'pdf' AND page_count > 1 AND extract_status = 'done' \
     AND IFNULL(content, '') <> ''";

#[derive(Deserialize)]
pub struct ScanParams {
    /// Nur fragen, ob eine Suche läuft, ohne den Bestand auszuwerten
    #[serde(default, deserialize_with = "crate::util::de_flag")]
    status: bool,
}

pub async fn scan(State(st): State<AppState>, Query(p): Query<ScanParams>) -> AppResult<Json<SplitScan>> {
    if let Some((done, total, _)) = *SCAN.lock().unwrap() {
        return Ok(Json(SplitScan { running: true, done, total, ..Default::default() }));
    }
    if p.status {
        return Ok(Json(SplitScan::default()));
    }
    let rejected: HashSet<i64> =
        sqlx::query_scalar("SELECT document_id FROM suggestion_split_rejects").fetch_all(&st.pool).await?.into_iter().collect();
    let ids: Vec<i64> = sqlx::query_scalar(&format!("SELECT id {SCANNED} ORDER BY id DESC")).fetch_all(&st.pool).await?;
    let mut out = SplitScan { checked: ids.len() as i64, ..Default::default() };
    for id in ids {
        // Einzeln, damit nicht alle Texte zugleich im Speicher liegen
        let row: Option<(String, i64, String)> =
            sqlx::query_as(&format!("SELECT title, page_count, content {SCANNED} AND id = ?")).bind(id).fetch_optional(&st.pool).await?;
        let Some((title, pages, text)) = row else { continue };
        let Some(texts) = extract::split_pages(&text, pages) else {
            out.unread += 1;
            continue;
        };
        let split_into = crate::split::starts(&texts).iter().flatten().count();
        if split_into > 1 && !rejected.contains(&id) {
            out.documents.push(SplitScanDocument { id, title, pages, split_into });
        }
    }
    Ok(Json(out))
}

/// Ältere PDFs, deren Text sich den Seiten nicht zuordnen lässt, im Hintergrund neu lesen
pub async fn start_scan(State(st): State<AppState>) -> AppResult<StatusCode> {
    {
        let mut scan = SCAN.lock().unwrap();
        if scan.is_some() {
            return Ok(StatusCode::ACCEPTED);
        }
        *scan = Some((0, 0, false));
    }
    tokio::spawn(async move {
        // Auch nach einem Absturz des Auftrags wieder freigeben
        struct Done;
        impl Drop for Done {
            fn drop(&mut self) {
                *SCAN.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
        }
        let _done = Done;
        if let Err(e) = reread(&st).await {
            tracing::warn!("Bestand nach Stapeln durchsuchen: {e:#}");
        }
    });
    Ok(StatusCode::ACCEPTED)
}

/// Bereits Gelesenes bleibt erhalten; eine neue Suche macht dort weiter
pub async fn stop_scan() -> StatusCode {
    if let Some(s) = SCAN.lock().unwrap().as_mut() {
        s.2 = true;
    }
    StatusCode::NO_CONTENT
}

async fn reread(st: &AppState) -> anyhow::Result<()> {
    // Seitengrenzen gleich in der Datenbank zählen
    let ids: Vec<i64> = sqlx::query_scalar(&format!(
        "SELECT id {SCANNED} AND length(content) - length(replace(content, char(12), '')) + 1 <> page_count ORDER BY id DESC"
    ))
    .fetch_all(&st.pool)
    .await?;
    if ids.is_empty() {
        return Ok(());
    }
    let task = crate::tasks::start("document", "Ältere PDFs neu lesen", "", None);
    let opts = extract::ExtractOptions::new(st);
    for (i, id) in ids.iter().enumerate() {
        if let Some(s) = SCAN.lock().unwrap().as_mut() {
            if s.2 {
                break;
            }
            *s = (i as i64, ids.len() as i64, false);
        }
        task.phase(format!("{} von {}", i + 1, ids.len()));
        tokio::select! {
            _ = st.restart.cancelled() => break,
            r = reread_doc(st, *id, &opts) => if let Err(e) = r {
                tracing::warn!("Dokument {id} nicht neu gelesen: {e:#}");
            }
        }
    }
    Ok(())
}

/// Ersetzt nur den Text, und nur durch mindestens gleichwertigen. Das Dokument bleibt währenddessen auffindbar.
async fn reread_doc(st: &AppState, id: i64, opts: &extract::ExtractOptions) -> anyhow::Result<()> {
    let row: Option<(String, i64, String)> =
        sqlx::query_as(&format!("SELECT sha256, page_count, content {SCANNED} AND id = ?")).bind(id).fetch_optional(&st.pool).await?;
    let Some((sha, pages, old)) = row else { return Ok(()) };
    let new = extract::extract(&st.storage.file_path(&sha), "pdf", opts).await?.text;
    let letters = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).count();
    if extract::split_pages(&new, pages).is_none() || letters(&new) * 10 < letters(&old) * 9 {
        anyhow::bail!("neuer Text ist unvollständig, der bisherige bleibt");
    }
    // Inzwischen neue Version oder in Verarbeitung: nichts überschreiben
    let n = sqlx::query("UPDATE documents SET content = ? WHERE id = ? AND sha256 = ? AND extract_status = 'done'")
        .bind(new)
        .bind(id)
        .bind(sha)
        .execute(&st.pool)
        .await?
        .rows_affected();
    if n > 0 {
        st.reindex(&[id]).await?;
    }
    Ok(())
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
    async fn while_scanning() {
        let (st, _rx) = test_state_with_password().await;
        let app = crate::api::router(st.clone());
        let main = login(&app, "", "haupt").await.unwrap();
        let texts = json!(["Praxis Meier\nRechnung Nr. 1\nSeite 1 von 2", "Seite 2 von 2", "Stadtwerke GmbH\nSeite 1 von 1"]);
        let (s, v) = call(&app, "POST", "/api/scan/split", &main, texts.clone()).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let starts: Vec<bool> = v.as_array().unwrap().iter().map(|p| p["start"].as_bool().unwrap()).collect();
        assert_eq!(starts, [true, false, true]);
        assert_eq!(call(&app, "POST", "/api/scan/split", &main, json!([])).await.1, json!([]));
        assert_eq!(call(&app, "POST", "/api/scan/split", "", texts).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&app, "POST", "/api/scan/page", "", json!(null)).await.0, StatusCode::UNAUTHORIZED);
        // In den Tests ist die Texterkennung aus
        assert_eq!(call(&app, "POST", "/api/scan/page", &main, json!(null)).await.0, StatusCode::BAD_REQUEST);
        cleanup_test_state(&st);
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
        let blank: Vec<bool> = v["pages"].as_array().unwrap().iter().map(|p| p["blank"].as_bool().unwrap()).collect();
        assert_eq!(blank, [false, false, true, false]);
        assert_eq!(v["pages"][0]["title"], "Stadtwerke GmbH – Abrechnung Strom");
        assert_eq!(v["pages"][3]["date"], "2026-02-01");

        // Suche im Bestand: älteren Text neu lesen, aber nie durch schlechteren ersetzen
        let scan = "/api/admin/split-scan";
        let store = |text: String| sqlx::query("UPDATE documents SET content = ? WHERE id = ?").bind(text).bind(id).execute(&st.pool);
        let text: String = sqlx::query_scalar("SELECT content FROM documents WHERE id = ?").bind(id).fetch_one(&st.pool).await.unwrap();
        for (old, unread, found) in [(text.replace('\u{c}', ""), 0, 1), ("Viel mehr alter Text ".repeat(100), 1, 0)] {
            store(old.clone()).await.unwrap();
            assert_eq!(call(&app, "GET", scan, &main, json!(null)).await.1["unread"], 1);
            assert_eq!(call(&app, "POST", scan, &main, json!(null)).await.0, StatusCode::ACCEPTED);
            let mut v = json!(null);
            for _ in 0..200 {
                v = call(&app, "GET", scan, &main, json!(null)).await.1;
                if v["running"] == false {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            assert_eq!((&v["checked"], &v["unread"]), (&json!(1), &json!(unread)), "{v}");
            assert_eq!(v["documents"].as_array().unwrap().len(), found);
            let now: String = sqlx::query_scalar("SELECT content FROM documents WHERE id = ?").bind(id).fetch_one(&st.pool).await.unwrap();
            assert_eq!(now, if found == 1 { text.clone() } else { old });
        }
        store(text).await.unwrap();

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
        assert_eq!(call(&app, "POST", scan, &anna, json!(null)).await.0, StatusCode::FORBIDDEN);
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
