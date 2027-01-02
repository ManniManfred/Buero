// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use axum::body::Body;
use axum::extract::{Multipart, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use std::collections::HashMap;

use serde::Deserialize;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use shared::{
    BulkUpdate, DocumentDetail, DocumentSummary, DocumentUpdate, ListResponse, SearchParams,
    UploadResult,
};

use super::trash::trash_docs;
use crate::db;
use crate::error::{AppError, AppResult};
use crate::history::{self, Kind};
use crate::rights::Rights;
use crate::search::Query_;
use crate::state::AppState;
use crate::storage::StagedFile;
use crate::util::{self, now, parse_ids};

pub async fn list(
    State(st): State<AppState>,
    rights: Rights,
    Query(p): Query<SearchParams>,
) -> AppResult<Json<ListResponse>> {
    let started = std::time::Instant::now();
    // Fremde Sammlungen, der Eingang oder gar keine Freigabe: kein Treffer
    let collections = parse_ids(&p.collections);
    if let Some(roots) = rights.search_roots() {
        if roots.is_empty() || p.unfiled || !collections.iter().all(|c| rights.sees(*c)) {
            return Ok(Json(ListResponse { total: 0, items: Vec::new(), took_ms: 0.0, fuzzy: false }));
        }
    }
    let q = Query_ {
        text: p.q.chars().take(500).collect(),
        collections,
        direct: p.direct,
        hide_children: p.hide_children,
        tags: parse_ids(&p.tags),
        farm: parse_ids(&p.farm),
        persons: parse_ids(&p.persons),
        kind: p.kind.clone(),
        unfiled: p.unfiled,
        exclude_collections: Vec::new(),
        any_collections: rights.search_roots().unwrap_or_default().to_vec(),
        sort: p.sort.clone(),
        offset: p.offset,
        limit: if p.limit == 0 { 50 } else { p.limit },
    };
    let st2 = st.clone();
    let hits = tokio::task::spawn_blocking(move || st2.search.search(&q)).await??;
    let ids: Vec<i64> = hits.ids.iter().map(|(id, _)| *id).collect();
    let mut items = rights.summaries(&st.pool, &ids).await?;

    if !p.q.trim().is_empty() && !items.is_empty() {
        let texts = db::contents(&st.pool, &ids).await?;
        let st2 = st.clone();
        let qtext = p.q.clone();
        let (snips, hits) =
            tokio::task::spawn_blocking(move || (st2.search.snippets(&hits, &qtext, &texts), hits)).await?;
        for it in items.iter_mut() {
            it.snippet = snips.iter().find(|(id, _)| *id == it.id).map(|(_, s)| s.clone());
            it.score = hits.ids.iter().find(|(id, _)| *id == it.id).and_then(|(_, s)| *s);
        }
        return Ok(Json(ListResponse {
            total: hits.total as u64,
            items,
            took_ms: started.elapsed().as_secs_f64() * 1000.0,
            fuzzy: hits.fuzzy,
        }));
    }
    Ok(Json(ListResponse {
        total: hits.total as u64,
        items,
        took_ms: started.elapsed().as_secs_f64() * 1000.0,
        fuzzy: hits.fuzzy,
    }))
}

pub async fn get(State(st): State<AppState>, rights: Rights, Path(id): Path<i64>) -> AppResult<Json<DocumentDetail>> {
    let row = rights.doc(&st.pool, id).await?;
    let summary = rights.summary(&st.pool, id).await?;
    let content_length: i64 = sqlx::query_scalar("SELECT length(content) FROM active_documents WHERE id = ?")
        .bind(id)
        .fetch_one(&st.pool)
        .await?;
    Ok(Json(DocumentDetail {
        summary,
        description: row.description,
        extract_error: row.extract_error,
        content_length,
        versions: db::versions(&st.pool, id).await?,
    }))
}

pub(crate) fn guess_mime(filename: &str, declared: Option<&str>) -> String {
    // `.mpeg` ist meist MP3-Audio; als video/mpeg spielt es kein Browser ab
    if util::extension_of(filename).eq_ignore_ascii_case("mpeg") {
        return "audio/mpeg".to_string();
    }
    match mime_guess::from_path(filename).first() {
        Some(m) => m.essence_str().to_string(),
        None => declared
            .filter(|m| !m.is_empty())
            .unwrap_or("application/octet-stream")
            .to_string(),
    }
}

pub(crate) struct Upload {
    pub staged: StagedFile,
    pub filename: String,
    pub mime: String,
}

#[derive(Default)]
pub(crate) struct UploadForm {
    pub uploads: Vec<Upload>,
    pub collections: Vec<i64>,
    pub tags: Vec<i64>,
    /// Tags per Name (nur für den KI-Zugang, der sie bei Bedarf anlegt)
    pub tag_names: Vec<String>,
    pub title: Option<String>,
    pub date: Option<String>,
    /// Änderungsdatum der Datei (Unix-Sekunden), Feld `file_mtime`
    pub file_mtime: Option<i64>,
    /// Bereits vorhandene Dokumente (gleicher Inhalt) trotzdem den Sammlungen
    /// und Tags zuordnen. Für Uploads über Freigabelinks abgeschaltet, damit
    /// Fremde keine bestehenden Dokumente in die freigegebene Sammlung holen.
    pub link_duplicates: bool,
    /// Gleichen Inhalt nicht als Duplikat erkennen (neue, leere Dokumente)
    pub always_new: bool,
    /// Gibt es in der Zielsammlung schon ein Dokument mit demselben Namen
    /// (wie im Laufwerk: Titel + Endung, ohne Groß-/Kleinschreibung), wird die
    /// Datei dessen neue Version. Feld `same_name=version`; nur für angemeldete
    /// Benutzer, nicht für Freigabelinks und den KI-Zugang.
    pub same_name_version: bool,
    /// Wer hochlädt: Ein vorhandenes Dokument gleichen Inhalts zählt nur, wenn er es ändern darf
    pub rights: Rights,
    /// Neue Dokumente nicht als Push-Benachrichtigung melden (der Aufrufer meldet selbst)
    pub silent: bool,
    /// Anmeldung, über die hochgeladen wird: Dieses Gerät bekommt keine Benachrichtigung
    pub session: Option<String>,
}

/// Multipart-Formular lesen: beliebig viele Felder `file`, optional
/// `collection_ids`, `tag_ids` (kommagetrennt), `tags` (Namen, kommagetrennt),
/// `title`, `document_date`, `file_mtime` (Unix-Sekunden) und `always_new`
/// (`1`/`true`: gleichen Inhalt nicht als Duplikat erkennen, sondern ein
/// eigenes Dokument anlegen; die Datei selbst liegt trotzdem nur einmal vor)
/// sowie `same_name` (`version`: gleichnamiges Dokument der Zielsammlung
/// bekommt eine neue Version, siehe [`UploadForm::same_name_version`]; zusammen
/// mit `always_new` gilt das zuerst, nur sonst entsteht ein eigenes Dokument).
/// `max_bytes`: Höchstgröße pro Datei. `allow_chunked`: statt `file` auch
/// `upload_id` (in Teilstücken hochgeladene Datei, siehe `api::uploads`).
pub(crate) async fn read_upload_form(
    st: &AppState,
    mp: &mut Multipart,
    max_bytes: usize,
    allow_chunked: bool,
) -> AppResult<UploadForm> {
    let mut f = UploadForm { link_duplicates: true, ..Default::default() };
    let res: AppResult<()> = async {
        while let Some(field) = mp.next_field().await? {
            let name = field.name().unwrap_or("").to_string();
            match name.as_str() {
                "file" | "files" | "file[]" => {
                    let filename = field
                        .file_name()
                        .map(sanitize_filename)
                        .unwrap_or_else(|| "upload".into());
                    let mime = guess_mime(&filename, field.content_type());
                    let staged = st
                        .storage
                        .stage(Box::pin(field), max_bytes)
                        .await
                        .map_err(|e| AppError::bad_request(format!("{filename}: {e}")))?;
                    f.uploads.push(Upload { staged, filename, mime });
                }
                "upload_id" if allow_chunked => f.uploads.push(chunked_upload(st, field, None).await?),
                "collection_ids" => f.collections = parse_ids(&field.text().await?),
                "tag_ids" => f.tags = parse_ids(&field.text().await?),
                "tags" => {
                    f.tag_names.extend(field.text().await?.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()))
                }
                "title" => f.title = Some(field.text().await?).filter(|t| !t.trim().is_empty()),
                "document_date" => {
                    f.date = Some(field.text().await?).filter(|d| util::valid_date(d))
                }
                "file_mtime" => f.file_mtime = parse_mtime(&field.text().await?),
                "always_new" => f.always_new = parse_flag(&field.text().await?),
                "same_name" => f.same_name_version = field.text().await?.trim().eq_ignore_ascii_case("version"),
                _ => {}
            }
        }
        Ok(())
    }
    .await;
    if let Err(e) = res {
        for u in &f.uploads {
            st.storage.discard(&u.staged).await;
        }
        return Err(e);
    }
    if f.uploads.is_empty() {
        return Err(AppError::bad_request("Keine Datei übermittelt"));
    }
    Ok(f)
}

/// Formularfeld `upload_id` (Wert: Kennung, `filename`: Dateiname) in eine
/// gestagte Datei umwandeln. `fallback_name`: falls kein Dateiname mitkommt.
async fn chunked_upload(
    st: &AppState,
    field: axum::extract::multipart::Field<'_>,
    fallback_name: Option<&str>,
) -> AppResult<Upload> {
    let filename = field
        .file_name()
        .map(sanitize_filename)
        .or_else(|| fallback_name.map(str::to_string))
        .unwrap_or_else(|| "upload".into());
    let mime = guess_mime(&filename, None);
    let id = field.text().await?;
    let staged = st
        .storage
        .stage_chunked(id.trim())
        .await
        .map_err(|e| AppError::bad_request(format!("{filename}: {e}")))?;
    Ok(Upload { staged, filename, mime })
}

/// Ja/Nein-Feld aus dem Formular (`1`, `true`, `ja`, `on`)
fn parse_flag(s: &str) -> bool {
    matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "ja" | "yes" | "on")
}

/// Änderungsdatum aus dem Formular (Unix-Sekunden); Unsinniges wird ignoriert
fn parse_mtime(s: &str) -> Option<i64> {
    s.trim().parse::<i64>().ok().filter(|t| *t > 0)
}

pub async fn upload(State(st): State<AppState>, rights: Rights, headers: HeaderMap, mut mp: Multipart) -> AppResult<Json<Vec<UploadResult>>> {
    let mut form = read_upload_form(&st, &mut mp, st.config.max_upload_bytes, true).await?;
    if let Err(e) = rights.check_target(&form.collections) {
        for u in &form.uploads {
            st.storage.discard(&u.staged).await;
        }
        return Err(e);
    }
    form.rights = rights;
    form.session = crate::auth::session_hash(&headers);
    Ok(Json(store_uploads(&st, form).await?))
}

/// Gestagte Dateien als Dokumente anlegen (Duplikate werden erkannt).
pub(crate) async fn store_uploads(st: &AppState, form: UploadForm) -> AppResult<Vec<UploadResult>> {
    let UploadForm {
        uploads, collections, tags, title, date, file_mtime, link_duplicates, always_new, same_name_version, rights, silent, session, ..
    } =
        form;
    let single = uploads.len() == 1;
    let mut results = Vec::with_capacity(uploads.len());
    let mut touched = Vec::new();
    for u in uploads {
        let doc_title = if single { title.clone() } else { None }.unwrap_or_else(|| util::title_from_filename(&u.filename));
        // Gleichnamiges Dokument in der Zielsammlung: neue Version davon
        let same = if same_name_version {
            same_name_doc(&st.pool, &collections, &shared::drive_file_name(&doc_title, &u.filename)).await?
        } else {
            None
        };
        if let Some(doc) = same {
            let id = doc.id;
            let before = history::take(&st.pool, Kind::Document, &[id]).await;
            let changed = add_version(st, &doc, u, if single { file_mtime } else { None }).await?;
            if changed {
                // Eine evtl. offene Euro-Office-Sitzung bezieht sich auf die alte Fassung
                sqlx::query("UPDATE documents SET office_key = NULL WHERE id = ?").bind(id).execute(&st.pool).await?;
            }
            for t in &tags {
                sqlx::query("INSERT OR IGNORE INTO document_tags (document_id, tag_id) SELECT ?, id FROM tags WHERE id = ?")
                    .bind(id).bind(t).execute(&st.pool).await?;
            }
            before.record(&st.pool).await;
            touched.push(id);
            // Gleicher Inhalt wie die aktuelle Version: nichts geändert
            results.push((id, !changed, changed, Vec::new()));
            continue;
        }
        let existing: Option<i64> = if always_new {
            None
        } else if !rights.is_full() {
            // Fremde Dokumente weder verraten noch verknüpfen: dann ein eigenes anlegen
            let ids: Vec<i64> = sqlx::query_scalar(
                "SELECT DISTINCT v.document_id FROM document_versions v JOIN active_documents d ON d.id = v.document_id \
                 WHERE v.sha256 = ? ORDER BY v.document_id",
            )
            .bind(&u.staged.sha256)
            .fetch_all(&st.pool)
            .await?;
            rights.editable(&st.pool, &ids).await?.first().copied()
        } else {
            sqlx::query_scalar(db::DOC_WITH_SHA)
                .bind(&u.staged.sha256)
                .fetch_optional(&st.pool)
                .await?
        };

        let (id, duplicate) = if let Some(id) = existing {
            st.storage.discard(&u.staged).await;
            (id, true)
        } else {
            st.storage.commit(&u.staged).await?;
            let ts = now();
            let ext = util::extension_of(&u.filename);
            let mut tx = st.pool.begin().await?;
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO documents (title, original_filename, mime, extension, size, sha256, version, \
                 created_at, updated_at, document_date, file_mtime) VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?, ?, ?) RETURNING id",
            )
            .bind(&doc_title)
            .bind(&u.filename)
            .bind(&u.mime)
            .bind(&ext)
            .bind(u.staged.size)
            .bind(&u.staged.sha256)
            .bind(ts)
            .bind(ts)
            .bind(&date)
            .bind(if single { file_mtime } else { None })
            .fetch_one(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO document_versions (document_id, version, original_filename, size, sha256, created_at) \
                 VALUES (?, 1, ?, ?, ?, ?)",
            )
            .bind(id)
            .bind(&u.filename)
            .bind(u.staged.size)
            .bind(&u.staged.sha256)
            .bind(ts)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            history::event(&st.pool, Kind::Document, &[id], "created", Some(&u.filename)).await;
            (id, false)
        };
        if duplicate && !link_duplicates {
            results.push((id, duplicate, false, Vec::new()));
            continue;
        }
        // Zuordnungen auch bei Duplikaten ergänzen
        let before = if duplicate { Some(history::take(&st.pool, Kind::Document, &[id]).await) } else { None };
        let mut linked = Vec::new();
        for c in &collections {
            let r = sqlx::query("INSERT OR IGNORE INTO document_collections (document_id, collection_id) SELECT ?, id FROM collections WHERE id = ?")
                .bind(id).bind(c).execute(&st.pool).await?;
            if duplicate && r.rows_affected() > 0 {
                linked.push(*c);
            }
        }
        for t in &tags {
            sqlx::query("INSERT OR IGNORE INTO document_tags (document_id, tag_id) SELECT ?, id FROM tags WHERE id = ?")
                .bind(id).bind(t).execute(&st.pool).await?;
        }
        if let Some(b) = before {
            b.record(&st.pool).await;
        }
        touched.push(id);
        if !duplicate {
            if !silent {
                st.push.add(id, session.clone());
            }
            let _ = st.jobs.send(id);
        }
        results.push((id, duplicate, false, linked));
    }
    st.reindex(&touched).await?;

    let all: Vec<i64> = results.iter().map(|(id, ..)| *id).collect();
    let summaries = rights.summaries(&st.pool, &all).await?;
    Ok(results
        .into_iter()
        .filter_map(|(id, duplicate, new_version, linked_collections)| {
            summaries
                .iter()
                .find(|s| s.id == id)
                .map(|s| UploadResult { document: s.clone(), duplicate, new_version, linked_collections })
        })
        .collect())
}

/// Laufwerks-Namen (Titel + Endung, siehe [`shared::drive_file_name`], klein
/// geschrieben) der Dokumente in einer der Sammlungen bzw. ohne Sammlungen der
/// Dokumente im Eingang. Bei gleichen Namen gilt das zuletzt geänderte.
async fn drive_names(pool: &sqlx::SqlitePool, collections: &[i64]) -> AppResult<HashMap<String, i64>> {
    let rows: Vec<(i64, String, String)> = if collections.is_empty() {
        sqlx::query_as(
            "SELECT id, title, original_filename FROM active_documents d \
             WHERE NOT EXISTS (SELECT 1 FROM document_collections dc WHERE dc.document_id = d.id) \
             ORDER BY updated_at DESC, id DESC",
        )
        .fetch_all(pool)
        .await?
    } else {
        let marks = vec!["?"; collections.len()].join(",");
        let sql = format!(
            "SELECT id, title, original_filename FROM active_documents d WHERE EXISTS \
             (SELECT 1 FROM document_collections dc WHERE dc.document_id = d.id AND dc.collection_id IN ({marks})) \
             ORDER BY updated_at DESC, id DESC"
        );
        let mut q = sqlx::query_as(&sql);
        for c in collections {
            q = q.bind(c);
        }
        q.fetch_all(pool).await?
    };
    let mut names = HashMap::with_capacity(rows.len());
    for (id, title, file) in rows {
        names.entry(shared::drive_file_name(&title, &file).to_lowercase()).or_insert(id);
    }
    Ok(names)
}

/// Gleichnamiges Dokument (Laufwerks-Name `name`) in einer der Sammlungen
/// bzw. im Eingang; gibt es mehrere, das zuletzt geänderte
pub(crate) async fn same_name_doc(
    pool: &sqlx::SqlitePool,
    collections: &[i64],
    name: &str,
) -> AppResult<Option<db::DocRow>> {
    match drive_names(pool, collections).await?.get(&name.to_lowercase()) {
        Some(id) => Ok(db::get_doc(pool, *id).await?),
        None => Ok(None),
    }
}

/// Vor dem Hochladen fragen: Welche Dateien gäbe es in ihrer Zielsammlung
/// schon? Antwort in derselben Reihenfolge, `null` wo es keines gibt.
pub async fn same_name(
    State(st): State<AppState>,
    rights: Rights,
    Json(items): Json<Vec<shared::SameNameItem>>,
) -> AppResult<Json<Vec<Option<DocumentSummary>>>> {
    if items.len() > 10_000 {
        return Err(AppError::bad_request("Zu viele Dateien"));
    }
    let mut by_collection: HashMap<Option<i64>, HashMap<String, i64>> = HashMap::new();
    let mut found = Vec::with_capacity(items.len());
    for it in &items {
        if !by_collection.contains_key(&it.collection_id) {
            let colls: Vec<i64> = it.collection_id.into_iter().collect();
            by_collection.insert(it.collection_id, drive_names(&st.pool, &colls).await?);
        }
        let filename = sanitize_filename(&it.filename);
        let name = shared::drive_file_name(&util::title_from_filename(&filename), &filename).to_lowercase();
        let visible = it.collection_id.map_or(rights.is_full(), |c| rights.sees(c));
        found.push(by_collection[&it.collection_id].get(&name).copied().filter(|_| visible));
    }
    let ids: Vec<i64> = found.iter().flatten().copied().collect();
    let summaries = rights.summaries(&st.pool, &ids).await?;
    Ok(Json(found.into_iter().map(|id| id.and_then(|id| summaries.iter().find(|s| s.id == id).cloned())).collect()))
}

#[derive(Deserialize)]
pub struct NewDocument {
    /// word | spreadsheet | presentation | text | markdown
    kind: String,
    title: String,
    #[serde(default)]
    collection_ids: Vec<i64>,
}

/// Neues, leeres Dokument anlegen (Word, Excel, PowerPoint, Text, Markdown)
pub async fn create_blank(
    State(st): State<AppState>,
    rights: Rights,
    headers: HeaderMap,
    Json(n): Json<NewDocument>,
) -> AppResult<Json<DocumentSummary>> {
    rights.check_target(&n.collection_ids)?;
    let mut title = n.title.trim().to_string();
    let ext = crate::templates::NEW_TYPES
        .iter()
        .find(|(k, _, _)| *k == n.kind)
        .map(|(_, e, _)| *e)
        .ok_or_else(|| AppError::bad_request("Unbekannte Dokumentart"))?;
    // „Notizen.md“ eingetippt: Endung nicht doppelt
    if title.to_lowercase().ends_with(&format!(".{ext}")) {
        title.truncate(title.len() - ext.len() - 1);
        title = title.trim().to_string();
    }
    if title.is_empty() {
        return Err(AppError::bad_request("Bitte einen Namen angeben"));
    }
    let (_, bytes) = crate::templates::blank(&n.kind, &title).ok_or_else(|| AppError::bad_request("Unbekannte Dokumentart"))?;
    let safe: String = title.chars().map(|c| if r#"/\:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let filename = sanitize_filename(&format!("{safe}.{ext}"));
    let mime = guess_mime(&filename, None);
    let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(axum::body::Bytes::from(bytes))]);
    let staged = st.storage.stage(stream, usize::MAX).await.map_err(|e| AppError::bad_request(e.to_string()))?;
    let form = UploadForm {
        uploads: vec![Upload { staged, filename, mime }],
        collections: n.collection_ids,
        title: Some(title),
        link_duplicates: true,
        always_new: true,
        rights,
        session: crate::auth::session_hash(&headers),
        ..Default::default()
    };
    let r = store_uploads(&st, form).await?;
    r.into_iter().next().map(|u| Json(u.document)).ok_or_else(AppError::not_found)
}

pub(crate) fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = base.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() { "upload".into() } else { cleaned.chars().take(255).collect() }
}

#[derive(Deserialize)]
pub struct VersionParams {
    /// Version, auf der die hochgeladene Datei beruht: Gibt es inzwischen eine
    /// neuere, wird abgelehnt (409), statt fremde Änderungen zu überdecken.
    basis: Option<i64>,
}

pub async fn new_version(
    State(st): State<AppState>,
    rights: Rights,
    Path(id): Path<i64>,
    Query(p): Query<VersionParams>,
    mut mp: Multipart,
) -> AppResult<Json<DocumentSummary>> {
    rights.check_edit(&st.pool, &[id]).await?;
    let doc = db::get_doc(&st.pool, id).await?.ok_or_else(AppError::not_found)?;
    if let Some(basis) = p.basis {
        if basis != doc.version {
            return Err(AppError::new(
                StatusCode::CONFLICT,
                format!("Inzwischen gibt es eine neuere Version ({}, bearbeitet wurde {basis})", doc.version),
            ));
        }
    }
    let mut upload: Option<Upload> = None;
    let mut file_mtime = None;
    let res: AppResult<()> = async {
        while let Some(field) = mp.next_field().await? {
            match field.name() {
                Some("file") if upload.is_none() => {
                    let filename =
                        field.file_name().map(sanitize_filename).unwrap_or_else(|| doc.original_filename.clone());
                    let mime = guess_mime(&filename, field.content_type());
                    let staged = st
                        .storage
                        .stage(Box::pin(field), st.config.max_upload_bytes)
                        .await
                        .map_err(|e| AppError::bad_request(e.to_string()))?;
                    upload = Some(Upload { staged, filename, mime });
                }
                Some("upload_id") if upload.is_none() => {
                    upload = Some(chunked_upload(&st, field, Some(&doc.original_filename)).await?);
                }
                Some("file_mtime") => file_mtime = parse_mtime(&field.text().await?),
                _ => {}
            }
        }
        Ok(())
    }
    .await;
    if let Err(e) = res {
        if let Some(u) = &upload {
            st.storage.discard(&u.staged).await;
        }
        return Err(e);
    }
    let u = upload.ok_or_else(|| AppError::bad_request("Keine Datei übermittelt"))?;
    if add_version(&st, &doc, u, file_mtime).await? {
        // Eine evtl. offene Euro-Office-Sitzung bezieht sich auf die alte Fassung
        sqlx::query("UPDATE documents SET office_key = NULL WHERE id = ?").bind(id).execute(&st.pool).await?;
    }
    Ok(Json(rights.summary(&st.pool, id).await?))
}

/// Gestagte Datei als neue Version eines Dokuments speichern. Gleicher Inhalt
/// wie die aktuelle Version wird verworfen (Rückgabe `false`). `file_mtime`:
/// Änderungsdatum der Datei, falls bekannt (sonst gilt `updated_at`).
pub(crate) async fn add_version(
    st: &AppState,
    doc: &db::DocRow,
    u: Upload,
    file_mtime: Option<i64>,
) -> AppResult<bool> {
    let id = doc.id;
    if u.staged.sha256 == doc.sha256 {
        st.storage.discard(&u.staged).await;
        return Ok(false);
    }
    st.storage.commit(&u.staged).await?;
    let ts = now();
    let version = doc.version + 1;
    let mut tx = st.pool.begin().await?;
    sqlx::query(
        "INSERT INTO document_versions (document_id, version, original_filename, size, sha256, created_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(version)
    .bind(&u.filename)
    .bind(u.staged.size)
    .bind(&u.staged.sha256)
    .bind(ts)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE documents SET original_filename = ?, mime = ?, extension = ?, size = ?, sha256 = ?, version = ?, \
         updated_at = ?, file_mtime = ?, extract_status = 'pending', extract_error = NULL, has_thumbnail = 0 \
         WHERE id = ?",
    )
    .bind(&u.filename)
    .bind(&u.mime)
    .bind(util::extension_of(&u.filename))
    .bind(u.staged.size)
    .bind(&u.staged.sha256)
    .bind(version)
    .bind(ts)
    .bind(file_mtime)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    history::event(&st.pool, Kind::Document, &[id], "version", Some(&version.to_string())).await;
    let _ = tokio::fs::remove_file(st.storage.thumb_path(id)).await;
    let _ = st.jobs.send(id);
    Ok(true)
}

pub async fn update(
    State(st): State<AppState>,
    rights: Rights,
    Path(id): Path<i64>,
    Json(mut u): Json<DocumentUpdate>,
) -> AppResult<Json<DocumentSummary>> {
    rights.check_edit(&st.pool, &[id]).await?;
    db::get_doc(&st.pool, id).await?.ok_or_else(AppError::not_found)?;
    // Für Unterdokumente: Sammlungen vorher, um nur die Änderung zu übertragen
    let old_collections: Vec<i64> = sqlx::query_scalar("SELECT collection_id FROM document_collections WHERE document_id = ?")
        .bind(id)
        .fetch_all(&st.pool)
        .await?;
    if let Some(cs) = &mut u.collection_ids {
        *cs = rights.merge_collections(&old_collections, cs)?;
    }
    let children = if u.with_children && u.collection_ids.is_some() {
        rights.editable(&st.pool, &db::descendants_of(&st.pool, &[id]).await?).await?
    } else {
        Vec::new()
    };
    let mut touched = children.clone();
    touched.push(id);
    let before = history::take(&st.pool, Kind::Document, &touched).await;
    let mut tx = st.pool.begin().await?;
    if let Some(t) = u.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        sqlx::query("UPDATE documents SET title = ? WHERE id = ?").bind(t).bind(id).execute(&mut *tx).await?;
    }
    if let Some(d) = &u.description {
        sqlx::query("UPDATE documents SET description = ? WHERE id = ?").bind(d).bind(id).execute(&mut *tx).await?;
    }
    if let Some(d) = &u.document_date {
        let v = if d.trim().is_empty() {
            None
        } else if util::valid_date(d) {
            Some(d.trim().to_string())
        } else {
            return Err(AppError::bad_request("Ungültiges Datum (erwartet JJJJ-MM-TT)"));
        };
        sqlx::query("UPDATE documents SET document_date = ? WHERE id = ?").bind(v).bind(id).execute(&mut *tx).await?;
    }
    if let Some(cs) = &u.collection_ids {
        sqlx::query("DELETE FROM document_collections WHERE document_id = ?").bind(id).execute(&mut *tx).await?;
        for c in cs {
            sqlx::query("INSERT OR IGNORE INTO document_collections (document_id, collection_id) SELECT ?, id FROM collections WHERE id = ?")
                .bind(id).bind(c).execute(&mut *tx).await?;
        }
        for child in &children {
            for c in cs.iter().filter(|c| !old_collections.contains(c)) {
                sqlx::query("INSERT OR IGNORE INTO document_collections (document_id, collection_id) SELECT ?, id FROM collections WHERE id = ?")
                    .bind(child).bind(c).execute(&mut *tx).await?;
            }
            for c in old_collections.iter().filter(|c| !cs.contains(c)) {
                sqlx::query("DELETE FROM document_collections WHERE document_id = ? AND collection_id = ?")
                    .bind(child).bind(c).execute(&mut *tx).await?;
            }
        }
        rights.check_filed(&mut tx, &[children.as_slice(), &[id]].concat()).await?;
    }
    if let Some(ts) = &u.tag_ids {
        sqlx::query("DELETE FROM document_tags WHERE document_id = ?").bind(id).execute(&mut *tx).await?;
        for t in ts {
            sqlx::query("INSERT OR IGNORE INTO document_tags (document_id, tag_id) SELECT ?, id FROM tags WHERE id = ?")
                .bind(id).bind(t).execute(&mut *tx).await?;
        }
    }
    if let Some(os) = &u.farm_ids {
        sqlx::query("DELETE FROM document_farm WHERE document_id = ?").bind(id).execute(&mut *tx).await?;
        for o in os {
            sqlx::query("INSERT OR IGNORE INTO document_farm (document_id, object_id) SELECT ?, id FROM farm_objects WHERE id = ?")
                .bind(id).bind(o).execute(&mut *tx).await?;
        }
    }
    if let Some(ps) = &u.person_ids {
        sqlx::query("DELETE FROM document_persons WHERE document_id = ?").bind(id).execute(&mut *tx).await?;
        for p in ps {
            sqlx::query("INSERT OR IGNORE INTO document_persons (document_id, person_id) SELECT ?, id FROM persons WHERE id = ?")
                .bind(id).bind(p).execute(&mut *tx).await?;
        }
    }
    sqlx::query("UPDATE documents SET updated_at = ? WHERE id = ?").bind(now()).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    before.record(&st.pool).await;
    st.reindex(&touched).await?;
    Ok(Json(rights.summary(&st.pool, id).await?))
}

#[derive(Deserialize)]
pub struct DeleteParams {
    #[serde(default, deserialize_with = "crate::util::de_flag")]
    with_children: bool,
}

/// In den Papierkorb verschieben (endgültig löschen: `api::trash`)
pub async fn delete(State(st): State<AppState>, rights: Rights, Path(id): Path<i64>, Query(p): Query<DeleteParams>) -> AppResult<StatusCode> {
    rights.check_delete(&st.pool, &[id]).await?;
    let mut ids = vec![id];
    if p.with_children {
        ids.extend(rights.deletable(&st.pool, &db::descendants_of(&st.pool, &[id]).await?).await?);
    }
    trash_docs(&st, &ids).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn bulk(State(st): State<AppState>, rights: Rights, Json(mut b): Json<BulkUpdate>) -> AppResult<StatusCode> {
    let children = if b.with_children { db::descendants_of(&st.pool, &b.ids).await? } else { Vec::new() };
    if b.delete {
        rights.check_delete(&st.pool, &b.ids).await?;
        b.ids.extend(rights.deletable(&st.pool, &children).await?);
        trash_docs(&st, &b.ids).await?;
        return Ok(StatusCode::NO_CONTENT);
    }
    rights.check_edit(&st.pool, &b.ids).await?;
    rights.check_collections(&[b.add_collections.as_slice(), &b.remove_collections].concat())?;
    let children = rights.editable(&st.pool, &children).await?;
    let before = history::take(&st.pool, Kind::Document, &[b.ids.as_slice(), &children].concat()).await;
    let mut tx = st.pool.begin().await?;
    // Sammlungen auch für Unterdokumente, Tags, Personen, Schläge und Tiere nur für die gewählten Dokumente
    for &id in b.ids.iter().chain(children.iter()) {
        for c in &b.add_collections {
            sqlx::query("INSERT OR IGNORE INTO document_collections (document_id, collection_id) SELECT d.id, c.id FROM documents d, collections c WHERE d.id = ? AND c.id = ?")
                .bind(id).bind(c).execute(&mut *tx).await?;
        }
        for c in &b.remove_collections {
            sqlx::query("DELETE FROM document_collections WHERE document_id = ? AND collection_id = ?")
                .bind(id).bind(c).execute(&mut *tx).await?;
        }
        if !b.ids.contains(&id) {
            continue;
        }
        for t in &b.add_tags {
            sqlx::query("INSERT OR IGNORE INTO document_tags (document_id, tag_id) SELECT d.id, t.id FROM documents d, tags t WHERE d.id = ? AND t.id = ?")
                .bind(id).bind(t).execute(&mut *tx).await?;
        }
        for t in &b.remove_tags {
            sqlx::query("DELETE FROM document_tags WHERE document_id = ? AND tag_id = ?")
                .bind(id).bind(t).execute(&mut *tx).await?;
        }
        for o in &b.add_farm {
            sqlx::query("INSERT OR IGNORE INTO document_farm (document_id, object_id) SELECT d.id, o.id FROM documents d, farm_objects o WHERE d.id = ? AND o.id = ?")
                .bind(id).bind(o).execute(&mut *tx).await?;
        }
        for o in &b.remove_farm {
            sqlx::query("DELETE FROM document_farm WHERE document_id = ? AND object_id = ?")
                .bind(id).bind(o).execute(&mut *tx).await?;
        }
        for p in &b.add_persons {
            sqlx::query("INSERT OR IGNORE INTO document_persons (document_id, person_id) SELECT d.id, p.id FROM documents d, persons p WHERE d.id = ? AND p.id = ?")
                .bind(id).bind(p).execute(&mut *tx).await?;
        }
        for p in &b.remove_persons {
            sqlx::query("DELETE FROM document_persons WHERE document_id = ? AND person_id = ?")
                .bind(id).bind(p).execute(&mut *tx).await?;
        }
    }
    b.ids.extend(children);
    if !b.remove_collections.is_empty() {
        rights.check_filed(&mut tx, &b.ids).await?;
    }
    tx.commit().await?;
    before.record(&st.pool).await;
    st.reindex(&b.ids).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn reprocess(State(st): State<AppState>, rights: Rights, Path(id): Path<i64>) -> AppResult<StatusCode> {
    rights.check_edit(&st.pool, &[id]).await?;
    let n = sqlx::query("UPDATE documents SET extract_status = 'pending', extract_error = NULL WHERE id = ? AND deleted_at IS NULL")
        .bind(id)
        .execute(&st.pool)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(AppError::not_found());
    }
    let _ = st.jobs.send(id);
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize)]
pub struct FileParams {
    #[serde(default, deserialize_with = "crate::util::de_flag")]
    download: bool,
    version: Option<i64>,
}

fn content_disposition(inline: bool, filename: &str) -> HeaderValue {
    let ascii: String = filename
        .chars()
        .map(|c| if c.is_ascii() && c != '"' && !c.is_control() { c } else { '_' })
        .collect();
    let encoded = percent_encoding::utf8_percent_encode(filename, percent_encoding::NON_ALPHANUMERIC);
    let v = format!(
        "{}; filename=\"{}\"; filename*=UTF-8''{}",
        if inline { "inline" } else { "attachment" },
        ascii,
        encoded
    );
    HeaderValue::from_str(&v).unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

pub async fn file(
    State(st): State<AppState>,
    rights: Rights,
    Path(id): Path<i64>,
    Query(p): Query<FileParams>,
    req: Request,
) -> AppResult<Response> {
    let doc = rights.doc(&st.pool, id).await?;
    serve_document(&st, &doc, p.version, p.download, req).await
}

/// Liefert eine Dokumentdatei (optional eine ältere Version) aus.
pub(crate) async fn serve_document(
    st: &AppState,
    doc: &db::DocRow,
    version: Option<i64>,
    download: bool,
    req: Request,
) -> AppResult<Response> {
    let (sha, filename) = match version {
        Some(v) if v != doc.version => {
            let row: Option<(String, String)> = sqlx::query_as(
                "SELECT sha256, original_filename FROM document_versions WHERE document_id = ? AND version = ?",
            )
            .bind(doc.id)
            .bind(v)
            .fetch_optional(&st.pool)
            .await?;
            row.ok_or_else(AppError::not_found)?
        }
        _ => (doc.sha256.clone(), doc.original_filename.clone()),
    };
    let mime = guess_mime(&filename, Some(&doc.mime));
    let mut res = serve(st.storage.file_path(&sha), &mime, req).await?;
    res.headers_mut()
        .insert(header::CONTENT_DISPOSITION, content_disposition(!download, &filename));
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=3600"));
    res.headers_mut()
        .insert("X-Content-Type-Options", HeaderValue::from_static("nosniff"));
    // Einbetten (Vorschau) auch im Desktop-Client erlauben. Aktive Inhalte
    // (HTML, SVG, XML) außerdem nicht im Kontext der App ausführen.
    // (Keine Sandbox für PDF: Chrome zeigt PDFs in Sandbox-Kontexten nicht an.)
    let ancestors = crate::security::file_frame_ancestors();
    let csp = if mime.contains("html") || mime.contains("svg") || mime.contains("xml") || mime.contains("javascript") {
        format!("sandbox; default-src 'none'; img-src * data:; style-src 'unsafe-inline'; {ancestors}")
    } else {
        ancestors
    };
    if let Ok(v) = HeaderValue::from_str(&csp) {
        res.headers_mut().insert(header::CONTENT_SECURITY_POLICY, v);
    }
    Ok(res)
}

pub async fn thumbnail(
    State(st): State<AppState>,
    rights: Rights,
    Path(id): Path<i64>,
    req: Request,
) -> AppResult<Response> {
    if rights.visible(&st.pool, &[id]).await?.is_empty() {
        return Err(AppError::not_found());
    }
    let path = st.storage.thumb_path(id);
    if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
        return Err(AppError::not_found());
    }
    let mut res = serve(path, "image/jpeg", req).await?;
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=600"));
    Ok(res)
}

/// PDF-Vorschau einer Office-Datei (über Euro-Office, beim ersten Abruf erzeugt)
pub async fn preview(State(st): State<AppState>, rights: Rights, Path(id): Path<i64>, req: Request) -> AppResult<Response> {
    let doc = rights.doc(&st.pool, id).await?;
    if !crate::preview::available(&st, &doc) {
        return Err(AppError::not_found());
    }
    let base = st.public_base(req.headers());
    let ancestors = HeaderValue::from_str(&crate::security::file_frame_ancestors()).ok();
    let mut res = match crate::preview::ensure(&st, &doc, &base, None).await {
        Ok(pdf) => {
            // Vorschaubild nachholen (z. B. bei älteren Dokumenten)
            if !doc.has_thumbnail {
                let (st2, doc2, pdf2) = (st.clone(), doc.clone(), pdf.clone());
                tokio::spawn(async move {
                    if let Err(e) = crate::preview::make_thumbnail(&st2, &doc2, &pdf2).await {
                        tracing::warn!("Kein Vorschaubild für {}: {e:#}", doc2.id);
                    }
                });
            }
            let mut res = serve(pdf, "application/pdf", req).await?;
            res.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=3600"));
            res
        }
        Err(e) => {
            tracing::warn!("Keine PDF-Vorschau für {id}: {e:#}");
            (
                StatusCode::BAD_GATEWAY,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                format!("Vorschau konnte nicht erzeugt werden.\n\n{e:#}"),
            )
                .into_response()
        }
    };
    res.headers_mut().insert("X-Content-Type-Options", HeaderValue::from_static("nosniff"));
    if let Some(v) = ancestors {
        res.headers_mut().insert(header::CONTENT_SECURITY_POLICY, v);
    }
    Ok(res)
}

pub(crate) async fn serve(path: std::path::PathBuf, mime: &str, req: Request) -> AppResult<Response> {
    let mime = mime.parse().unwrap_or(mime_guess::mime::APPLICATION_OCTET_STREAM);
    let res = match ServeFile::new_with_mime(path, &mime).oneshot(req).await {
        Ok(r) => r,
        Err(never) => match never {},
    };
    if res.status() == StatusCode::NOT_FOUND {
        return Err(AppError::not_found());
    }
    Ok(res.map(Body::new))
}

pub async fn text(State(st): State<AppState>, rights: Rights, Path(id): Path<i64>) -> AppResult<Response> {
    rights.doc(&st.pool, id).await?;
    let content: Option<String> = sqlx::query_scalar("SELECT content FROM active_documents WHERE id = ?")
        .bind(id)
        .fetch_optional(&st.pool)
        .await?;
    let content = content.ok_or_else(AppError::not_found)?;
    Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], content).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{cleanup_test_state, test_state};

    async fn staged(st: &AppState, data: &'static [u8], filename: &str) -> Upload {
        let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(axum::body::Bytes::from_static(data))]);
        let staged = st.storage.stage(stream, usize::MAX).await.unwrap();
        Upload { staged, filename: filename.into(), mime: "application/octet-stream".into() }
    }

    async fn collection(st: &AppState, name: &str) -> i64 {
        sqlx::query_scalar("INSERT INTO collections (parent_id, name, color, created_at) VALUES (NULL, ?, '', 0) RETURNING id")
            .bind(name)
            .fetch_one(&st.pool)
            .await
            .unwrap()
    }

    fn form(u: Upload, collections: Vec<i64>, always_new: bool) -> UploadForm {
        UploadForm { uploads: vec![u], collections, link_duplicates: true, always_new, ..Default::default() }
    }

    #[test]
    fn flags() {
        for yes in ["1", "true", "TRUE", " ja ", "on"] {
            assert!(parse_flag(yes), "{yes}");
        }
        for no in ["", "0", "false", "nein", "x"] {
            assert!(!parse_flag(no), "{no}");
        }
    }

    /// Gleicher Inhalt ohne `always_new`: vorhandenes Dokument, neu zugeordnete
    /// Sammlung wird gemeldet. Mit `always_new`: eigenes Dokument mit eigenem
    /// Namen, Datei aber nur einmal gespeichert.
    #[tokio::test]
    async fn same_content_duplicate_or_own_document() {
        let (st, _rx) = test_state().await;
        let thesis = collection(&st, "Uni").await;
        let show = collection(&st, "Diashow").await;

        let first = store_uploads(&st, form(staged(&st, b"", "BachelorThesis.bbl").await, vec![thesis], false)).await.unwrap();
        assert!(!first[0].duplicate);
        let old = first[0].document.id;

        // bisheriges Verhalten (Weboberfläche): vorhandenes Dokument verknüpft
        let dup = store_uploads(&st, form(staged(&st, b"", "Diashow.pdf").await, vec![show], false)).await.unwrap();
        assert!(dup[0].duplicate);
        assert_eq!(dup[0].document.id, old);
        assert_eq!(dup[0].document.original_filename, "BachelorThesis.bbl");
        assert_eq!(dup[0].linked_collections, vec![show]);
        // schon zugeordnet: nichts neu verknüpft
        let again = store_uploads(&st, form(staged(&st, b"", "x.txt").await, vec![show], false)).await.unwrap();
        assert!(again[0].duplicate);
        assert!(again[0].linked_collections.is_empty());

        // Laufwerk bzw. „Eigenes Dokument“: neues Dokument mit eigenem Namen
        let own = store_uploads(&st, form(staged(&st, b"", "Diashow.pdf").await, vec![show], true)).await.unwrap();
        assert!(!own[0].duplicate);
        assert_ne!(own[0].document.id, old);
        assert_eq!(own[0].document.original_filename, "Diashow.pdf");
        assert_eq!(own[0].document.collection_ids, vec![show]);
        let sha = db::get_doc(&st.pool, old).await.unwrap().unwrap().sha256;
        assert_eq!(db::get_doc(&st.pool, own[0].document.id).await.unwrap().unwrap().sha256, sha);
        assert!(st.storage.file_path(&sha).exists());

        // Eins löschen: die Datei wird vom anderen noch gebraucht
        trash_docs(&st, &[old]).await.unwrap();
        crate::api::trash::purge_docs(&st, &[old]).await.unwrap();
        assert!(db::sha_in_use(&st.pool, &sha).await.unwrap());
        assert!(st.storage.file_path(&sha).exists());
        cleanup_test_state(&st);
    }

    /// `same_name=version`: gleichnamiges Dokument der Zielsammlung (Name wie
    /// im Laufwerk, ohne Groß-/Kleinschreibung) bekommt eine neue Version,
    /// bei mehreren das zuletzt geänderte. Andere Sammlung, andere Endung oder
    /// ohne die Option: eigenes Dokument.
    #[tokio::test]
    async fn same_name_becomes_new_version() {
        let (st, _rx) = test_state().await;
        let band = collection(&st, "G-Gruppe").await;
        let other = collection(&st, "Archiv").await;
        let versioned = |u: Upload, colls: Vec<i64>| UploadForm { same_name_version: true, ..form(u, colls, false) };

        let first = store_uploads(&st, form(staged(&st, b"alt", "Fasan tot.mscz").await, vec![band], false)).await.unwrap();
        let id = first[0].document.id;

        // Vor dem Hochladen fragen
        let ask = |filename: &str, collection_id: Option<i64>| shared::SameNameItem { filename: filename.into(), collection_id };
        let found = same_name(
            State(st.clone()),
            Rights::full(),
            Json(vec![ask("fasan TOT.mscz", Some(band)), ask("Fasan tot.mscz", Some(other)), ask("Fasan tot.pdf", Some(band))]),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(found.iter().map(|d| d.as_ref().map(|d| d.id)).collect::<Vec<_>>(), vec![Some(id), None, None]);

        // gleicher Name (andere Schreibweise): neue Version, Name bleibt
        let r = store_uploads(&st, versioned(staged(&st, b"neu", "fasan tot.mscz").await, vec![band])).await.unwrap();
        assert_eq!(r[0].document.id, id);
        assert!(r[0].new_version && !r[0].duplicate);
        assert_eq!(r[0].document.version, 2);
        assert_eq!(r[0].document.title, "Fasan tot");
        assert_eq!(db::versions(&st.pool, id).await.unwrap().len(), 2);

        // gleicher Inhalt wie die aktuelle Version: nichts Neues
        let same = store_uploads(&st, versioned(staged(&st, b"neu", "Fasan tot.mscz").await, vec![band])).await.unwrap();
        assert_eq!(same[0].document.id, id);
        assert!(!same[0].new_version && same[0].duplicate);
        assert_eq!(same[0].document.version, 2);

        // andere Endung, andere Sammlung: eigenes Dokument
        let pdf = store_uploads(&st, versioned(staged(&st, b"pdf", "Fasan tot.pdf").await, vec![band])).await.unwrap();
        assert_ne!(pdf[0].document.id, id);
        assert!(!pdf[0].new_version);
        let elsewhere = store_uploads(&st, versioned(staged(&st, b"anders", "Fasan tot.mscz").await, vec![other])).await.unwrap();
        assert_ne!(elsewhere[0].document.id, id);

        // mit `always_new`: gleichnamiges zuerst, sonst eigenes Dokument trotz gleichen Inhalts
        let both = |u: Upload| UploadForm { same_name_version: true, ..form(u, vec![other], true) };
        let copy = store_uploads(&st, both(staged(&st, b"anders", "Kopie.mscz").await)).await.unwrap();
        assert_ne!(copy[0].document.id, elsewhere[0].document.id);
        assert!(!copy[0].new_version && !copy[0].duplicate);
        let again = store_uploads(&st, both(staged(&st, b"geaendert", "Kopie.mscz").await)).await.unwrap();
        assert_eq!(again[0].document.id, copy[0].document.id);
        assert!(again[0].new_version);

        // ohne die Option (bisheriges Verhalten): zweites gleichnamiges Dokument
        let twin = store_uploads(&st, form(staged(&st, b"zwilling", "Fasan tot.mscz").await, vec![band], false)).await.unwrap();
        let twin = twin[0].document.id;
        assert_ne!(twin, id);
        // jetzt zwei gleichnamige: das zuletzt geänderte bekommt die Version
        sqlx::query("UPDATE documents SET updated_at = updated_at + 100 WHERE id = ?").bind(twin).execute(&st.pool).await.unwrap();
        let r = store_uploads(&st, versioned(staged(&st, b"dritte", "Fasan tot.mscz").await, vec![band])).await.unwrap();
        assert_eq!(r[0].document.id, twin);
        assert!(r[0].new_version);

        // Eingang (ohne Sammlung) für sich
        let inbox = store_uploads(&st, form(staged(&st, b"scan1", "Scan.pdf").await, vec![], false)).await.unwrap();
        let r = store_uploads(&st, versioned(staged(&st, b"scan2", "Scan.pdf").await, vec![])).await.unwrap();
        assert_eq!(r[0].document.id, inbox[0].document.id);
        assert!(r[0].new_version);
        cleanup_test_state(&st);
    }

    /// Schläge und Tiere: zuordnen (einzeln und mehrfach), filtern, über die
    /// Ohrmarke finden, Umbenennen und Löschen wirken auf den Suchindex.
    #[tokio::test]
    async fn farm_objects_filter_and_search() {
        use shared::{FarmObjectInput, FARM_ANIMAL, FARM_FIELD};
        let (st, _rx) = test_state().await;
        let up = |data: &'static [u8], name: &'static str| {
            let st = st.clone();
            async move { store_uploads(&st, form(staged(&st, data, name).await, vec![], false)).await.unwrap()[0].document.id }
        };
        let vet = up(b"Rechnung Tierarzt", "tierarzt.txt").await;
        let soil = up(b"Bodenprobe", "boden.txt").await;
        let other = up(b"Stromrechnung", "strom.txt").await;

        let field = crate::api::farm::create(
            State(st.clone()),
            Json(FarmObjectInput { kind: FARM_FIELD.into(), name: "Hinterm Hof".into(), area: Some(2.5), ..Default::default() }),
        )
        .await
        .unwrap()
        .0;
        let cow = crate::api::farm::create(
            State(st.clone()),
            Json(FarmObjectInput { kind: FARM_ANIMAL.into(), name: "Berta".into(), number: "DE 01 234 56789".into(), ..Default::default() }),
        )
        .await
        .unwrap()
        .0;

        // einzeln (Detailansicht) und per Mehrfachauswahl
        let _ = update(State(st.clone()), Rights::full(), Path(vet), Json(DocumentUpdate { farm_ids: Some(vec![cow.id]), ..Default::default() })).await.unwrap();
        bulk(State(st.clone()), Rights::full(), Json(BulkUpdate { ids: vec![soil, vet], add_farm: vec![field.id], ..Default::default() })).await.unwrap();
        let summary = db::summary(&st.pool, vet).await.unwrap().unwrap();
        assert_eq!(summary.farm_ids, vec![field.id, cow.id]);

        let find = |farm: String, q: &'static str| {
            let st = st.clone();
            async move {
                let p = SearchParams { farm, q: q.into(), ..Default::default() };
                let mut ids: Vec<i64> = list(State(st), Rights::full(), Query(p)).await.unwrap().0.items.iter().map(|d| d.id).collect();
                ids.sort_unstable();
                ids
            }
        };
        assert_eq!(find(field.id.to_string(), "").await, vec![vet, soil]);
        assert_eq!(find(format!("{},{}", field.id, cow.id), "").await, vec![vet]);
        assert_eq!(find(String::new(), "Berta").await, vec![vet]);
        assert_eq!(find(String::new(), "DE0123456789").await, vec![vet], "Ohrmarke ohne Leerzeichen");
        assert_eq!(find(String::new(), "\"DE 01 234 56789\"").await, vec![vet]);
        assert!(!find(String::new(), "").await.is_empty());

        // Umbenennen: neuer Name auffindbar
        let mut input = FarmObjectInput::from(&cow);
        input.name = "Liesel".into();
        let _ = crate::api::farm::update(State(st.clone()), Path(cow.id), Json(input)).await.unwrap();
        assert_eq!(find(String::new(), "Liesel").await, vec![vet]);
        assert!(find(String::new(), "Berta").await.is_empty());

        // Entfernen per Mehrfachauswahl, Löschen des Schlags: Dokumente bleiben
        bulk(State(st.clone()), Rights::full(), Json(BulkUpdate { ids: vec![vet], remove_farm: vec![field.id], ..Default::default() })).await.unwrap();
        assert_eq!(find(field.id.to_string(), "").await, vec![soil]);
        crate::api::farm::delete(State(st.clone()), Path(field.id)).await.unwrap();
        assert!(find(field.id.to_string(), "").await.is_empty());
        assert!(db::summary(&st.pool, soil).await.unwrap().unwrap().farm_ids.is_empty());
        let objects = crate::api::farm::list(State(st.clone()), Rights::full()).await.unwrap().0;
        assert_eq!(objects.len(), 1);
        assert_eq!(objects[0].document_count, 1);

        // Betriebs-Übersicht: das Tierarzt-Dokument ist zugeordnet, die anderen neu und ohne
        let d = crate::api::farm::dashboard(State(st.clone()), Rights::full()).await.unwrap().0;
        assert_eq!((d.animals, d.fields), (1, 0));
        assert_eq!(d.recent.iter().map(|r| (r.doc.id, r.farm_ids.clone())).collect::<Vec<_>>(), vec![(vet, vec![cow.id])]);
        let mut unassigned: Vec<i64> = d.unassigned.iter().map(|b| b.id).collect();
        unassigned.sort_unstable();
        assert_eq!(unassigned, vec![soil, other]);
        assert_eq!(d.unassigned_count, 2);
        cleanup_test_state(&st);
    }
}
