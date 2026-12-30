// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Hintergrundverarbeitung: Textextraktion, OCR, Vorschaubilder, Indexierung.

use std::sync::Arc;

use tokio::sync::{mpsc, Semaphore};

use crate::extract::{self, ExtractOptions};
use crate::state::AppState;

/// Startet die Verarbeitung; endet mit `state.restart` erst, wenn alle
/// laufenden Aufträge fertig sind.
pub fn spawn(state: AppState, mut rx: mpsc::UnboundedReceiver<i64>) -> tokio::task::JoinHandle<()> {
    let workers = state.config.workers;
    let sem = Arc::new(Semaphore::new(workers));
    tokio::spawn(async move {
        loop {
            let id = tokio::select! {
                _ = state.restart.cancelled() => break,
                id = rx.recv() => match id {
                    Some(id) => id,
                    None => break,
                },
            };
            let permit = sem.clone().acquire_owned().await.expect("semaphore");
            let st = state.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if let Err(e) = process(&st, id).await {
                    tracing::error!("Verarbeitung von Dokument {id} fehlgeschlagen: {e:#}");
                    let _ = sqlx::query(
                        "UPDATE documents SET extract_status = 'failed', extract_error = ? WHERE id = ?",
                    )
                    .bind(format!("{e:#}"))
                    .bind(id)
                    .execute(&st.pool)
                    .await;
                }
            });
        }
        let _ = sem.acquire_many(workers as u32).await;
    })
}

/// Unvollständige Aufträge nach einem Neustart wieder einreihen.
pub async fn requeue_pending(state: &AppState) -> anyhow::Result<()> {
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM active_documents WHERE extract_status IN ('pending', 'processing') ORDER BY id",
    )
    .fetch_all(&state.pool)
    .await?;
    if !ids.is_empty() {
        tracing::info!("{} Dokumente werden (erneut) verarbeitet", ids.len());
    }
    for id in ids {
        let _ = state.jobs.send(id);
    }
    Ok(())
}

async fn process(state: &AppState, id: i64) -> anyhow::Result<()> {
    let Some(doc) = crate::db::get_doc(&state.pool, id).await? else {
        return Ok(());
    };
    sqlx::query("UPDATE documents SET extract_status = 'processing' WHERE id = ?")
        .bind(id)
        .execute(&state.pool)
        .await?;

    let started = std::time::Instant::now();
    let ext = doc.extension.to_ascii_lowercase();
    let first = match ext.as_str() {
        "jpg" | "jpeg" | "png" | "tif" | "tiff" | "webp" | "bmp" | "gif" if state.config.ocr_enabled => "Texterkennung (OCR)",
        "pdf" if state.config.ocr_enabled => "Text auslesen, ggf. Texterkennung",
        _ => "Text auslesen",
    };
    let task = crate::tasks::start("document", &doc.title, first, Some(id));
    let path = state.storage.file_path(&doc.sha256);
    let (text, pages, err, has_thumb, scan) = if let Some(r) = reuse(state, &doc).await? {
        r
    } else {
        let opts = ExtractOptions::new(state);
        let (text, pages, err, scan) = match extract::extract(&path, &doc.extension, &opts).await {
            Ok(e) => (e.text, e.page_count, None, e.scan),
            Err(e) => (String::new(), None, Some(format!("{e:#}")), false),
        };

        task.phase("Vorschaubild");
        let thumb = state.storage.thumb_path(id);
        let mut has_thumb = match extract::thumbnail(&path, &doc.extension, &thumb, &state.storage.tmp_dir()).await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!("Kein Vorschaubild für {id}: {e:#}");
                false
            }
        };
        // Office-Dateien: PDF-Vorschau über Euro-Office, daraus das Vorschaubild.
        // Ohne bekannte Adresse (kein BUERO_PUBLIC_URL, noch keine Anfrage seit dem
        // Start) entsteht sie beim ersten Ansehen.
        if !has_thumb && crate::preview::available(state, &doc) {
            if let Some(base) = state.background_base() {
                match crate::preview::ensure(state, &doc, &base, Some(&task)).await {
                    Ok(pdf) => {
                        has_thumb = extract::thumbnail(&pdf, "pdf", &thumb, &state.storage.tmp_dir())
                            .await
                            .unwrap_or_else(|e| {
                                tracing::warn!("Kein Vorschaubild für {id}: {e:#}");
                                false
                            })
                    }
                    Err(e) => tracing::warn!("Keine PDF-Vorschau für {id}: {e:#}"),
                }
            }
        }
        (text, pages, err, has_thumb, scan)
    };

    // Datei könnte während der Verarbeitung ersetzt worden sein (neue Version)
    let current: Option<String> = sqlx::query_scalar("SELECT sha256 FROM documents WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?;
    if current.as_deref() != Some(doc.sha256.as_str()) {
        return Ok(());
    }

    // Vor dem Status: Die Oberfläche lädt nur bis „done“ nach
    if scan {
        if let Err(e) = tag_scan(state, id).await {
            tracing::warn!("Scan {id} ohne Tag: {e:#}");
        }
    }
    sqlx::query(
        "UPDATE documents SET content = ?, page_count = ?, has_thumbnail = ?, extract_status = ?, extract_error = ? WHERE id = ?",
    )
    .bind(&text)
    .bind(pages)
    .bind(has_thumb)
    .bind(if err.is_some() { "failed" } else { "done" })
    .bind(&err)
    .bind(id)
    .execute(&state.pool)
    .await?;

    if err.is_none() && crate::autotitle::scannable(&doc.extension) && crate::autotitle::is_scan_name(&doc.title) {
        task.phase("Titel aus dem Inhalt");
        if let Err(e) = name_scan(state, id, &doc.title, &text).await {
            tracing::warn!("Kein Titel aus dem Inhalt für {id}: {e:#}");
        }
    }
    if doc.extension.eq_ignore_ascii_case("eml") {
        if let Err(e) = crate::email::register(state, id).await {
            tracing::warn!("E-Mail {id} nicht vollständig erfasst: {e:#}");
        }
    }
    task.phase("Suchindex");
    state.reindex(&[id]).await?;
    drop(task);
    tracing::info!(
        "Dokument {id} verarbeitet ({} Zeichen) in {:.1?}",
        text.len(),
        started.elapsed()
    );
    Ok(())
}

/// Versieht eine gescannte PDF mit dem Tag aus `BUERO_SCAN_TAG`
async fn tag_scan(state: &AppState, id: i64) -> anyhow::Result<()> {
    let Some(name) = &state.config.scan_tag else { return Ok(()) };
    let before = crate::history::take(&state.pool, crate::history::Kind::Document, &[id]).await;
    sqlx::query("INSERT OR IGNORE INTO tags (name) VALUES (?)").bind(name).execute(&state.pool).await?;
    sqlx::query("INSERT OR IGNORE INTO document_tags (document_id, tag_id) SELECT ?, id FROM tags WHERE name = ? COLLATE NOCASE")
        .bind(id)
        .bind(name)
        .execute(&state.pool)
        .await?;
    before.record(&state.pool).await;
    Ok(())
}

/// Gibt es schon ein fertig verarbeitetes Dokument mit gleichem Inhalt und
/// gleicher Dateiendung, werden dessen Text, Seitenzahl und Vorschaubild
/// übernommen statt alles (womöglich per OCR) neu zu berechnen. Zuletzt: Trägt es
/// den Scan-Tag?
async fn reuse(
    state: &AppState,
    doc: &crate::db::DocRow,
) -> anyhow::Result<Option<(String, Option<i64>, Option<String>, bool, bool)>> {
    let other: Option<(i64, Option<String>, Option<i64>, bool)> = sqlx::query_as(
        "SELECT id, content, page_count, has_thumbnail FROM documents \
         WHERE sha256 = ? AND id <> ? AND extract_status = 'done' AND lower(extension) = lower(?) \
         ORDER BY id LIMIT 1",
    )
    .bind(&doc.sha256)
    .bind(doc.id)
    .bind(&doc.extension)
    .fetch_optional(&state.pool)
    .await?;
    let Some((src, text, pages, src_thumb)) = other else { return Ok(None) };
    // Vor längerer Zeit erkannt: Der Text lässt sich den Seiten nicht zuordnen (nötig zum Trennen)
    let old = |t: &str| !t.is_empty() && extract::split_pages(t, pages.unwrap_or(1)).is_none();
    if doc.extension.eq_ignore_ascii_case("pdf") && text.as_deref().is_some_and(old) {
        return Ok(None);
    }
    let has_thumb = src_thumb
        && tokio::fs::copy(state.storage.thumb_path(src), state.storage.thumb_path(doc.id)).await.is_ok();
    tracing::info!("Dokument {}: Text und Vorschau von Dokument {src} übernommen (gleicher Inhalt)", doc.id);
    let scan: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM document_tags dt JOIN tags t ON t.id = dt.tag_id WHERE dt.document_id = ? AND t.name = ? COLLATE NOCASE)",
    )
    .bind(src)
    .bind(&state.config.scan_tag)
    .fetch_one(&state.pool)
    .await?;
    Ok(Some((text.unwrap_or_default(), pages, None, has_thumb, scan)))
}

/// Scan mit automatischem Namen: Titel und Datum aus dem Inhalt. Der Titel
/// wird nur ersetzt, wenn ihn niemand inzwischen geändert hat, das Datum nur,
/// wenn noch keins gesetzt ist.
/// Liefert, ob sich etwas geändert hat.
async fn name_scan(state: &AppState, id: i64, title: &str, text: &str) -> anyhow::Result<bool> {
    let today = crate::util::fmt_date(crate::util::now());
    let guess = crate::autotitle::guess(text, &today);
    let before = crate::history::take(&state.pool, crate::history::Kind::Document, &[id]).await;
    let mut changed = false;
    if let Some(t) = &guess.title {
        let done = sqlx::query("UPDATE documents SET title = ?, updated_at = ? WHERE id = ? AND title = ?")
            .bind(t)
            .bind(crate::util::now())
            .bind(id)
            .bind(title)
            .execute(&state.pool)
            .await?;
        if done.rows_affected() > 0 {
            tracing::info!("Dokument {id}: Titel „{t}“ aus dem Inhalt");
            changed = true;
        }
    }
    if let Some(d) = &guess.date {
        let done = sqlx::query("UPDATE documents SET document_date = ? WHERE id = ? AND IFNULL(document_date, '') = ''")
            .bind(d)
            .bind(id)
            .execute(&state.pool)
            .await?;
        changed |= done.rows_affected() > 0;
    }
    before.record(&state.pool).await;
    Ok(changed)
}

/// Nach dem Start: bereits verarbeitete Scans, die noch ihren automatischen
/// Namen tragen (z. B. aus der Zeit vor der Benennung aus dem Inhalt), nach
/// denselben Regeln benennen. Findet sich nichts, bleibt der Name.
pub fn spawn_name_scans(state: AppState) {
    tokio::spawn(async move {
        tokio::select! {
            _ = state.restart.cancelled() => return,
            _ = tokio::time::sleep(std::time::Duration::from_secs(20)) => {}
        }
        if let Err(e) = name_scans(&state).await {
            tracing::warn!("Scans nachträglich benennen: {e:#}");
        }
    });
}

async fn name_scans(state: &AppState) -> anyhow::Result<()> {
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT id, title, extension FROM active_documents WHERE extract_status = 'done' AND IFNULL(content, '') <> ''",
    )
    .fetch_all(&state.pool)
    .await?;
    let ids: Vec<(i64, String)> = rows
        .into_iter()
        .filter(|(_, title, ext)| crate::autotitle::scannable(ext) && crate::autotitle::is_scan_name(title))
        .map(|(id, title, _)| (id, title))
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let task = crate::tasks::start("document", "Scans benennen", "", None);
    let mut changed = Vec::new();
    for (i, (id, title)) in ids.iter().enumerate() {
        if state.restart.is_cancelled() {
            break;
        }
        task.phase(format!("{} von {}", i + 1, ids.len()));
        let text: String = sqlx::query_scalar("SELECT IFNULL(content, '') FROM documents WHERE id = ?")
            .bind(id)
            .fetch_one(&state.pool)
            .await?;
        if name_scan(state, *id, title, &text).await? {
            changed.push(*id);
        }
    }
    if !changed.is_empty() {
        task.phase("Suchindex");
        state.reindex(&changed).await?;
    }
    tracing::info!("Scans nachträglich benannt: {} von {}", changed.len(), ids.len());
    Ok(())
}

/// Nach dem Start: gescannte PDFs aus der Zeit vor dem Scan-Tag einmalig damit
/// versehen (Tabelle `scan_checks`). Unterbrochenes geht beim nächsten Start weiter.
pub fn spawn_tag_scans(state: AppState) {
    if state.config.scan_tag.is_none() {
        return;
    }
    tokio::spawn(async move {
        tokio::select! {
            _ = state.restart.cancelled() => return,
            _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => {}
        }
        if let Err(e) = tag_scans(&state).await {
            tracing::warn!("Scans nachträglich mit Tag versehen: {e:#}");
        }
    });
}

async fn tag_scans(state: &AppState) -> anyhow::Result<()> {
    let ids: Vec<i64> = sqlx::query_scalar("SELECT document_id FROM scan_checks ORDER BY document_id").fetch_all(&state.pool).await?;
    if ids.is_empty() {
        return Ok(());
    }
    let task = crate::tasks::start("document", "Gescannte PDFs suchen", "", None);
    let mut found = 0;
    for (i, id) in ids.iter().enumerate() {
        if state.restart.is_cancelled() {
            break;
        }
        task.phase(format!("{} von {}", i + 1, ids.len()));
        // Fehler (z. B. Zeitlimit): bleibt für den nächsten Start vorgemerkt
        match tag_old_scan(state, *id).await {
            Ok(scan) => found += scan as usize,
            Err(e) => tracing::warn!("Dokument {id} nicht auf Scan geprüft: {e:#}"),
        }
    }
    tracing::info!("Gescannte PDFs nachträglich mit Tag versehen: {found} von {}", ids.len());
    Ok(())
}

async fn tag_old_scan(state: &AppState, id: i64) -> anyhow::Result<bool> {
    // Inzwischen neu verarbeitet: Dann ist der Tag schon vergeben
    let row: Option<(String, Option<i64>, String)> = sqlx::query_as(
        "SELECT sha256, page_count, content FROM documents WHERE id = ? AND lower(extension) = 'pdf' \
         AND extract_status = 'done' AND IFNULL(content, '') <> ''",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    let scan = match row {
        Some((sha, pages, text)) => extract::is_scan(&state.storage.file_path(&sha), pages, &text).await?,
        None => false,
    };
    if scan {
        tag_scan(state, id).await?;
        state.reindex(&[id]).await?;
    }
    sqlx::query("DELETE FROM scan_checks WHERE document_id = ?").bind(id).execute(&state.pool).await?;
    Ok(scan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{cleanup_test_state, test_state};

    async fn insert(st: &AppState, sha: &str, ext: &str, status: &str, content: &str) -> i64 {
        sqlx::query_scalar(
            "INSERT INTO documents (title, original_filename, mime, extension, size, sha256, version, created_at, updated_at, \
             extract_status, content, page_count) VALUES ('t', 'f', 'text/plain', ?, 1, ?, 1, 0, 0, ?, ?, 3) RETURNING id",
        )
        .bind(ext)
        .bind(sha)
        .bind(status)
        .bind(content)
        .fetch_one(&st.pool)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn reuses_text_of_same_content() {
        let (st, _rx) = test_state().await;
        let src = insert(&st, "abc", "pdf", "done", "Erkannter\n\u{c}\n\u{c}Text").await;
        let new = insert(&st, "abc", "PDF", "pending", "").await;
        let doc = crate::db::get_doc(&st.pool, new).await.unwrap().unwrap();
        let (text, pages, err, thumb, scan) = reuse(&st, &doc).await.unwrap().expect("übernommen");
        assert_eq!(text, "Erkannter\n\u{c}\n\u{c}Text");
        assert_eq!(pages, Some(3));
        assert!(err.is_none());
        assert!(!thumb && !scan);

        // Scan-Tag der Quelle gilt auch hier, ein vorhandener Tag wird verwendet
        sqlx::query("INSERT INTO tags (name) VALUES ('scan')").execute(&st.pool).await.unwrap();
        tag_scan(&st, src).await.unwrap();
        assert!(reuse(&st, &doc).await.unwrap().unwrap().4);
        let tags: Vec<(i64, String)> = sqlx::query_as("SELECT dt.document_id, t.name FROM tags t LEFT JOIN document_tags dt ON dt.tag_id = t.id")
            .fetch_all(&st.pool)
            .await
            .unwrap();
        assert_eq!(tags, [(src, "scan".to_string())]);

        // andere Endung, anderer Inhalt oder Quelle nicht fertig: nichts übernehmen
        let other_ext = insert(&st, "abc", "txt", "pending", "").await;
        let other_sha = insert(&st, "xyz", "pdf", "pending", "").await;
        for id in [other_ext, other_sha] {
            let d = crate::db::get_doc(&st.pool, id).await.unwrap().unwrap();
            assert!(reuse(&st, &d).await.unwrap().is_none());
        }
        sqlx::query("UPDATE documents SET extract_status = 'failed' WHERE id = ?").bind(src).execute(&st.pool).await.unwrap();
        let d = crate::db::get_doc(&st.pool, new).await.unwrap().unwrap();
        assert!(reuse(&st, &d).await.unwrap().is_none());

        // Text aus der Zeit ohne Seitengrenzen: neu erkennen
        sqlx::query("UPDATE documents SET extract_status = 'done', content = 'Erkannter Text' WHERE id = ?").bind(src).execute(&st.pool).await.unwrap();
        assert!(reuse(&st, &d).await.unwrap().is_none());
        cleanup_test_state(&st);
    }
}
