// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! MCP-Endpunkt (Model Context Protocol, Streamable HTTP) für KI-Assistenten.
//!
//! - Zugang nur mit eigenem Zugangsschlüssel (`api_tokens`), unabhängig vom
//!   Büro-Passwort; Sitzungen der Oberfläche gelten hier nicht und die
//!   Schlüssel gelten nirgends sonst.
//! - Nur lesend – außer der Schlüssel hat einzelne weitere Rechte: Dokumente
//!   hochladen (`can_upload`: `upload_document`, `POST /mcp/upload`), Tags
//!   vergeben (`can_tag`: `add_tags`, Tags beim Hochladen), Dokumente in
//!   Sammlungen einordnen, die bei Bedarf angelegt werden (`can_file`:
//!   `add_to_collection`), ein fehlendes Dokumentdatum eintragen (`can_date`:
//!   `set_document_dates`). Zum Hochladen gehören Titel, Datum und Sammlung des
//!   neuen Dokuments; an vorhandenen ändert es ohne die übrigen Rechte nichts.
//! - Originaldateien sichtbarer Dokumente liefert `download_document` (Base64)
//!   und für große Dateien `GET /mcp/documents/{id}/file` – auch bei nur
//!   lesenden Schlüsseln.
//! - Bearbeiten nur mit `can_edit` (`update_document`: Titel, Notiz, Datum,
//!   Tags und Sammlungen ändern), Löschen (in den Papierkorb) nur mit
//!   `can_delete` (`delete_documents`). Beides nur für sichtbare Dokumente.
//! - Versionen, Verknüpfungen, Pflege von Sammlungen und Tags sowie Schläge
//!   und Tiere: siehe [`manage`].
//! - Aufgaben lesen, anlegen und abhaken: siehe [`todos`].
//! - Dokumente aus gesperrten Sammlungen (samt Untersammlungen) werden nie
//!   ausgeliefert, auch nicht als Suchtreffer; gesperrte Sammlungen selbst
//!   tauchen nicht auf.
//! - Ein Schlüssel kann auf ausgewählte Sammlungen (samt Untersammlungen)
//!   eingeschränkt sein: dann sieht er nur deren Dokumente und Sammlungen,
//!   lädt nur dorthin hoch und legt neue Sammlungen nur darunter an. Die
//!   Sperre geht auch hier vor.

use std::collections::HashSet;

use axum::extract::{Multipart, Path, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use rand::RngCore;
use serde_json::{json, Value};

use shared::{ApiToken, ApiTokenCreated, ApiTokenInput, ApiTokenScope, ApiTokenUpdate};

use crate::auth::{hash_token, token_from_request};
use crate::db;
use crate::error::{AppError, AppResult};
use crate::history::{self, Kind};
use crate::search::Query_;
use crate::state::AppState;
use crate::util::now;

mod manage;
mod todos;
pub use manage::upload_version_multipart;

const PROTOCOLS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const TOKEN_PREFIX: &str = "bmcp_";
/// Größte Datei, die `download_document` in der Antwort mitschickt
const MAX_RPC_DOWNLOAD: i64 = 10 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Zugangsschlüssel verwalten (geschützte API der Oberfläche)
// ---------------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct TokenRow {
    id: i64,
    name: String,
    created_at: i64,
    last_used_at: Option<i64>,
    can_upload: bool,
    can_tag: bool,
    can_file: bool,
    can_date: bool,
    can_edit: bool,
    can_delete: bool,
    can_todos: bool,
    scoped: bool,
}

pub async fn list_tokens(State(st): State<AppState>) -> AppResult<Json<Vec<ApiToken>>> {
    let rows: Vec<TokenRow> = sqlx::query_as("SELECT * FROM api_tokens ORDER BY id").fetch_all(&st.pool).await?;
    let links: Vec<(i64, i64)> =
        sqlx::query_as("SELECT token_id, collection_id FROM api_token_collections ORDER BY collection_id")
            .fetch_all(&st.pool)
            .await?;
    Ok(Json(
        rows.into_iter()
            .map(|t| ApiToken {
                id: t.id,
                name: t.name,
                created_at: t.created_at,
                last_used_at: t.last_used_at,
                can_upload: t.can_upload,
                can_tag: t.can_tag,
                can_file: t.can_file,
                can_date: t.can_date,
                can_edit: t.can_edit,
                can_delete: t.can_delete,
                can_todos: t.can_todos,
                collections: t
                    .scoped
                    .then(|| links.iter().filter(|(token, _)| *token == t.id).map(|(_, c)| *c).collect()),
            })
            .collect(),
    ))
}

pub async fn update_token(
    State(st): State<AppState>,
    Path(id): Path<i64>,
    Json(i): Json<ApiTokenUpdate>,
) -> AppResult<StatusCode> {
    // Nicht angegebene Rechte bleiben unverändert
    let n = sqlx::query(
        "UPDATE api_tokens SET can_upload = IFNULL(?, can_upload), can_tag = IFNULL(?, can_tag), \
         can_file = IFNULL(?, can_file), can_date = IFNULL(?, can_date), can_edit = IFNULL(?, can_edit), \
         can_delete = IFNULL(?, can_delete), can_todos = IFNULL(?, can_todos) WHERE id = ?",
    )
    .bind(i.can_upload)
    .bind(i.can_tag)
    .bind(i.can_file)
    .bind(i.can_date)
    .bind(i.can_edit)
    .bind(i.can_delete)
    .bind(i.can_todos)
    .bind(id)
        .execute(&st.pool)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(AppError::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Freigegebene Sammlungen eines Schlüssels setzen (`None` = alle)
async fn store_scope(
    tx: &mut sqlx::SqliteConnection,
    id: i64,
    collections: &Option<Vec<i64>>,
) -> AppResult<Option<Vec<i64>>> {
    sqlx::query("DELETE FROM api_token_collections WHERE token_id = ?").bind(id).execute(&mut *tx).await?;
    sqlx::query("UPDATE api_tokens SET scoped = ? WHERE id = ?")
        .bind(collections.is_some())
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let Some(cs) = collections else { return Ok(None) };
    let mut out = Vec::new();
    for c in cs.iter().take(1000) {
        // Unbekannte Sammlungen stillschweigend auslassen
        let n = sqlx::query(
            "INSERT OR IGNORE INTO api_token_collections (token_id, collection_id) \
             SELECT ?, id FROM collections WHERE id = ?",
        )
        .bind(id)
        .bind(c)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if n > 0 {
            out.push(*c);
        }
    }
    out.sort_unstable();
    Ok(Some(out))
}

pub async fn set_token_collections(
    State(st): State<AppState>,
    Path(id): Path<i64>,
    Json(i): Json<ApiTokenScope>,
) -> AppResult<StatusCode> {
    let mut tx = st.pool.begin().await?;
    let exists: Option<i64> =
        sqlx::query_scalar("SELECT id FROM api_tokens WHERE id = ?").bind(id).fetch_optional(&mut *tx).await?;
    if exists.is_none() {
        return Err(AppError::not_found());
    }
    store_scope(&mut tx, id, &i.collections).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn create_token(
    State(st): State<AppState>,
    Json(i): Json<ApiTokenInput>,
) -> AppResult<Json<ApiTokenCreated>> {
    let name: String = i.name.trim().chars().take(100).collect();
    let name = if name.is_empty() { "KI-Zugang".to_string() } else { name };
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let token = format!("{TOKEN_PREFIX}{}", hex::encode(bytes));
    let ts = now();
    let (can_tag, can_file, can_date) =
        (i.can_tag.unwrap_or(i.can_upload), i.can_file.unwrap_or(i.can_upload), i.can_date.unwrap_or(i.can_upload));
    let mut tx = st.pool.begin().await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO api_tokens (name, token_hash, created_at, can_upload, can_tag, can_file, can_date, can_edit, can_delete, can_todos) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(&name)
    .bind(hash_token(&token))
    .bind(ts)
    .bind(i.can_upload)
    .bind(can_tag)
    .bind(can_file)
    .bind(can_date)
    .bind(i.can_edit)
    .bind(i.can_delete)
    .bind(i.can_todos)
    .fetch_one(&mut *tx)
    .await?;
    let collections = store_scope(&mut tx, id, &i.collections).await?;
    tx.commit().await?;
    Ok(Json(ApiTokenCreated {
        info: ApiToken {
            id,
            name,
            created_at: ts,
            last_used_at: None,
            can_upload: i.can_upload,
            can_tag,
            can_file,
            can_date,
            can_edit: i.can_edit,
            can_delete: i.can_delete,
            can_todos: i.can_todos,
            collections,
        },
        token,
    }))
}

pub async fn delete_token(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let n = sqlx::query("DELETE FROM api_tokens WHERE id = ?").bind(id).execute(&st.pool).await?.rows_affected();
    if n == 0 {
        return Err(AppError::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Schlüssel aus dem `Authorization`-Header, nie aus `?token=` (landet sonst in Logs)
fn bearer(req: &Request) -> Option<String> {
    let has_header = req.headers().contains_key(axum::http::header::AUTHORIZATION);
    token_from_request(req).filter(|t| has_header && t.starts_with(TOKEN_PREFIX))
}

/// Was ein gültiger Schlüssel darf
#[derive(Clone, Copy)]
struct Perm {
    id: i64,
    can_upload: bool,
    can_tag: bool,
    can_file: bool,
    can_date: bool,
    can_edit: bool,
    can_delete: bool,
    can_todos: bool,
    /// Nur auf freigegebene Sammlungen beschränkt
    scoped: bool,
    /// Sieht Schläge und Tiere: Bereich „Betrieb“ eingeschaltet, Schlüssel nicht
    /// eingeschränkt (sie gehören zu keiner Sammlung)
    farm: bool,
}

async fn check_token(st: &AppState, token: Option<String>) -> AppResult<Perm> {
    let token = token.ok_or_else(AppError::unauthorized)?;
    let row: Option<TokenRow> = sqlx::query_as("SELECT * FROM api_tokens WHERE token_hash = ?")
        .bind(hash_token(&token))
        .fetch_optional(&st.pool)
        .await?;
    let Some(t) = row else {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        return Err(AppError::unauthorized());
    };
    sqlx::query("UPDATE api_tokens SET last_used_at = ? WHERE id = ?").bind(now()).bind(t.id).execute(&st.pool).await?;
    Ok(Perm {
        id: t.id,
        can_upload: t.can_upload,
        can_tag: t.can_tag,
        can_file: t.can_file,
        can_date: t.can_date,
        can_edit: t.can_edit,
        can_delete: t.can_delete,
        can_todos: t.can_todos,
        scoped: t.scoped,
        farm: !t.scoped && super::farm::enabled(st).await,
    })
}

/// Name des Zugangsschlüssels für den Verlauf; geprüft wird der Schlüssel erst im Endpunkt
pub async fn name_actor(State(st): State<AppState>, req: Request, next: axum::middleware::Next) -> Response {
    let name: Option<String> = match bearer(&req) {
        Some(t) => sqlx::query_scalar("SELECT name FROM api_tokens WHERE token_hash = ?")
            .bind(hash_token(&t))
            .fetch_optional(&st.pool)
            .await
            .unwrap_or_default(),
        None => None,
    };
    history::act_as(format!("KI-Zugang „{}“", name.unwrap_or_default()), next.run(req)).await
}

fn unauthorized(e: AppError) -> Response {
    let mut r = e.into_response();
    r.headers_mut().insert("WWW-Authenticate", axum::http::HeaderValue::from_static("Bearer"));
    r
}

// ---------------------------------------------------------------------------
// Sperre und Freigabe
// ---------------------------------------------------------------------------

/// Welche Sammlungen ein Schlüssel sieht: alle außer den gesperrten (samt
/// Untersammlungen) und, bei eingeschränktem Schlüssel, nur die
/// freigegebenen (samt Untersammlungen). Die Sperre geht immer vor.
struct Access {
    /// Gesperrte Sammlungen samt Untersammlungen
    locked: HashSet<i64>,
    /// Nur die direkt gesperrten (der Suchindex kennt die Vorfahren jedes Dokuments)
    locked_roots: Vec<i64>,
    /// Bei eingeschränktem Schlüssel: freigegebene Sammlungen samt Untersammlungen
    scope: Option<HashSet<i64>>,
    /// Die direkt freigegebenen
    scope_roots: Vec<i64>,
}

impl Access {
    async fn load(st: &AppState, perm: Perm) -> AppResult<Access> {
        let locked_roots: Vec<i64> = sqlx::query_scalar("SELECT id FROM collections WHERE ai_locked <> 0")
            .fetch_all(&st.pool)
            .await?;
        let scope_roots: Vec<i64> = if perm.scoped {
            sqlx::query_scalar("SELECT collection_id FROM api_token_collections WHERE token_id = ?")
                .bind(perm.id)
                .fetch_all(&st.pool)
                .await?
        } else {
            Vec::new()
        };
        let mut locked = HashSet::new();
        let mut scope = perm.scoped.then(HashSet::new);
        if !locked_roots.is_empty() || !scope_roots.is_empty() {
            let tree = db::collection_tree(&st.pool).await?;
            for r in &locked_roots {
                locked.extend(db::descendants(&tree, *r));
            }
            if let Some(s) = scope.as_mut() {
                for r in &scope_roots {
                    s.extend(db::descendants(&tree, *r));
                }
            }
        }
        Ok(Access { locked, locked_roots, scope, scope_roots })
    }

    /// Sammlung sichtbar (und beschreibbar)
    fn sees(&self, collection: i64) -> bool {
        !self.locked.contains(&collection) && self.scope.as_ref().is_none_or(|s| s.contains(&collection))
    }

    /// Dokument mit diesen Sammlungen unsichtbar: in einer gesperrten oder,
    /// bei eingeschränktem Schlüssel, in keiner freigegebenen Sammlung
    fn blocks(&self, collection_ids: &[i64]) -> bool {
        collection_ids.iter().any(|c| self.locked.contains(c))
            || self.scope.as_ref().is_some_and(|s| !collection_ids.iter().any(|c| s.contains(c)))
    }

    /// Eingeschränkt, aber keine Sammlung freigegeben: sieht nichts
    fn sees_nothing(&self) -> bool {
        self.scope.as_ref().is_some_and(|s| s.iter().all(|c| self.locked.contains(c)))
    }
}

// ---------------------------------------------------------------------------
// JSON-RPC
// ---------------------------------------------------------------------------

pub async fn get_mcp() -> StatusCode {
    // Kein Server-Push (SSE)
    StatusCode::METHOD_NOT_ALLOWED
}

pub async fn post_mcp(State(st): State<AppState>, req: Request) -> Response {
    let token = bearer(&req);
    let perm = match check_token(&st, token).await {
        Ok(p) => p,
        Err(e) => return unauthorized(e),
    };
    // Mit Recht zum Hochladen oder Bearbeiten (neue Versionen) passen Dateien (Base64) in die Anfrage
    let limit = if perm.can_upload || perm.can_edit { MAX_RPC_UPLOAD } else { 1024 * 1024 };
    let body = match axum::body::to_bytes(req.into_body(), limit).await {
        Ok(b) => b,
        Err(_) => return rpc_error(Value::Null, -32700, "Anfrage zu groß oder unlesbar").into_response(),
    };
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return rpc_error(Value::Null, -32700, "Ungültiges JSON").into_response(),
    };
    if let Value::Array(batch) = msg {
        let mut out = Vec::new();
        for m in batch {
            if let Some(r) = handle(&st, m, perm).await {
                out.push(r);
            }
        }
        return if out.is_empty() { StatusCode::ACCEPTED.into_response() } else { Json(Value::Array(out)).into_response() };
    }
    match handle(&st, msg, perm).await {
        Some(r) => Json(r).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

fn rpc_error(id: Value, code: i64, msg: &str) -> Json<Value> {
    Json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } }))
}

/// Eine Nachricht verarbeiten; `None` für Benachrichtigungen und Antworten.
async fn handle(st: &AppState, msg: Value, perm: Perm) -> Option<Value> {
    let method = msg.get("method").and_then(Value::as_str)?.to_string();
    let id = msg.get("id").cloned()?;
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = match method.as_str() {
        "initialize" => {
            let requested = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
            let version = PROTOCOLS.iter().find(|v| **v == requested).copied().unwrap_or(PROTOCOLS[0]);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "buero", "title": "Büro", "version": super::desktop::server_version() },
                "instructions": instructions(perm)
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_defs(perm) })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let result = if name == "download_document" {
                download_document(st, &args, perm).await
            } else {
                call_tool(st, name, &args, perm).await.map(|text| json!([{ "type": "text", "text": text }]))
            };
            Ok(match result {
                Ok(content) => json!({ "content": content, "isError": false }),
                Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
            })
        }
        _ => Err((-32601, format!("Unbekannte Methode: {method}"))),
    };
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, m)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": m } }),
    })
}

fn instructions(perm: Perm) -> String {
    let mut s = String::from(
        "Zugriff auf die persönliche Dokumentenverwaltung Büro. \
         Mit search_documents suchen (Treffer enthalten kurze Ausschnitte), mit get_document \
         den erkannten Text eines Dokuments lesen. Den Volltext nur abrufen, wenn er für die \
         Frage nötig ist. Die Originaldatei liefert download_document (Base64), große Dateien \
         GET /mcp/documents/{id}/file mit demselben Schlüssel. Manche Sammlungen sind für diesen Zugang gesperrt und unsichtbar.",
    );
    if perm.scoped {
        s.push_str(
            " Dieser Zugang ist auf bestimmte Sammlungen (samt Untersammlungen) beschränkt; \
             list_collections zeigt sie. Dokumente ohne Sammlung und alle übrigen Sammlungen sind unsichtbar.",
        );
    }
    if perm.can_upload {
        if perm.scoped {
            s.push_str(" Beim Hochladen immer eine sichtbare Sammlung angeben (collection_id).");
        }
        s.push_str(
            " Dieser Zugang darf Dokumente hochladen (upload_document, Datei als Base64; \
             größere Dateien per multipart an POST /mcp/upload mit demselben Schlüssel).",
        );
    }
    if perm.can_tag {
        s.push_str(" Dieser Zugang darf Tags vergeben (add_tags).");
    }
    if perm.can_file {
        s.push_str(
            " Dieser Zugang darf Dokumente in Sammlungen einordnen (add_to_collection, fehlende Sammlungen \
             werden angelegt).",
        );
    }
    if perm.can_date {
        s.push_str(" Dieser Zugang darf ein fehlendes Dokumentdatum eintragen (set_document_dates).");
    }
    if perm.can_edit {
        s.push_str(
            " Dieser Zugang darf Dokumente bearbeiten (update_document: Titel, Notiz, Datum, \
             Tags und Sammlungen ändern), neue Versionen hochladen (upload_version), Dokumente \
             verknüpfen (link_documents, unlink_documents) und Sammlungen umbenennen oder \
             verschieben (update_collection).",
        );
        if !perm.scoped {
            s.push_str(" Tags umbenennen: update_tag.");
        }
    }
    if perm.can_delete {
        s.push_str(
            " Dieser Zugang darf Dokumente in den Papierkorb verschieben (delete_documents); wiederherstellen \
             oder endgültig löschen kann sie nur der Nutzer in Büro. Sammlungen und je nach Zugang Tags, \
             Schläge und Tiere (delete_…) werden dagegen sofort endgültig gelöscht. Nur löschen, wenn der \
             Nutzer es ausdrücklich verlangt.",
        );
    }
    if perm.farm {
        s.push_str(
            " Der landwirtschaftliche Betrieb ist eingeschaltet: list_farm_objects zeigt Schläge und Tiere, \
             farm_overview Kennzahlen, search_documents mit farm_id die Dokumente dazu.",
        );
    }
    if perm.can_todos {
        s.push_str(
            " Dieser Zugang darf Aufgaben der gemeinsamen Listen lesen (list_todos), anlegen (create_todo) und \
             abhaken (complete_todos). Private Listen sind unsichtbar.",
        );
    }
    let adds = perm.can_upload || perm.can_tag || perm.can_file || perm.can_date;
    if !adds && !perm.can_edit && !perm.can_delete {
        s.push_str(if perm.can_todos { " Dokumente kann der Zugang nur lesen." } else { " Der Zugang ist nur lesend." });
    } else if !perm.can_edit && !perm.can_delete {
        s.push_str(" Ändern oder Löschen vorhandener Angaben an Dokumenten geht nicht.");
    }
    s
}

fn tool_defs(perm: Perm) -> Value {
    let ro = json!({ "readOnlyHint": true, "openWorldHint": false });
    let mut tools = json!([
        {
            "name": "search_documents",
            "title": "Dokumente suchen",
            "description": "Volltextsuche über Titel, Dateiname, Notiz, Tags, Sammlungen und erkannten \
                Inhalt (OCR). Deutsche Wortstämme, Umlaute egal, tippfehlertolerant. Syntax: Phrasen \
                in Anführungszeichen, -wort schließt aus, OR, Felder title:, tags:, filename:, content:. \
                Leere Suche listet Dokumente (z. B. mit Filter). Liefert IDs, Metadaten und Ausschnitte.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Suchtext, darf leer sein" },
                    "collection_id": { "type": "integer", "description": "Nur diese Sammlung (inkl. Untersammlungen)" },
                    "tag_id": { "type": "integer" },
                    "kind": { "type": "string", "enum": ["pdf","image","word","spreadsheet","presentation","text","markdown","email","audio","video","other"] },
                    "unfiled": { "type": "boolean", "description": "Nur Dokumente ohne Sammlung (Eingang)" },
                    "sort": { "type": "string", "enum": ["relevance","newest","oldest","date_desc","date_asc","title_asc","title_desc"],
                              "description": "date_* = fachliches Dokumentdatum, title_* = Titel (Zahlen natürlich sortiert)" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 10 },
                    "offset": { "type": "integer", "minimum": 0, "default": 0 }
                }
            },
            "annotations": ro
        },
        {
            "name": "get_document",
            "title": "Dokument lesen",
            "description": "Metadaten (auch alle Versionen) und erkannten Text eines Dokuments. Lange Texte abschnittsweise \
                mit offset/max_chars lesen.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer" },
                    "offset": { "type": "integer", "minimum": 0, "default": 0, "description": "Startzeichen im Text" },
                    "max_chars": { "type": "integer", "minimum": 0, "maximum": 100000, "default": 20000,
                                   "description": "0 = nur Metadaten" }
                },
                "required": ["id"]
            },
            "annotations": ro
        },
        {
            "name": "download_document",
            "title": "Originaldatei herunterladen",
            "description": "Originaldatei eines Dokuments (sonst aktuelle Version) als eingebettete Ressource \
                (Base64), max. 10 MB. Nur verwenden, wenn die Datei selbst gebraucht wird – zum Lesen \
                genügt get_document. Größere Dateien per GET /mcp/documents/{id}/file (ggf. ?version=…) mit demselben Schlüssel.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer" },
                    "version": { "type": "integer", "description": "Ältere Version (siehe versions in get_document)" }
                },
                "required": ["id"]
            },
            "annotations": ro
        },
        {
            "name": "list_collections",
            "title": "Sammlungen",
            "description": "Alle für diesen Zugang sichtbaren Sammlungen mit Pfad, ID und Anzahl Dokumente.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": ro
        },
        {
            "name": "list_tags",
            "title": "Tags",
            "description": "Alle für diesen Zugang sichtbaren Tags mit ID, Farbe und Anzahl Dokumente.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": ro
        }
    ]);
    if perm.farm {
        tools[0]["inputSchema"]["properties"]["farm_id"] =
            json!({ "type": "integer", "description": "Nur Dokumente zu diesem Schlag oder Tier (siehe list_farm_objects)" });
    }
    {
        let w = json!({ "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false });
        let tags = json!({ "type": "array", "items": { "type": "string" },
                           "description": "Tag-Namen; fehlende Tags werden angelegt" });
        let arr = tools.as_array_mut().expect("Liste");
        if perm.can_upload {
        arr.push(json!({
            "name": "upload_document",
            "title": "Dokument hochladen",
            "description": "Datei als neues Dokument hochladen (Inhalt Base64-kodiert, max. ca. 24 MB). \
                Gleiche Dateien werden erkannt und nicht doppelt gespeichert; Tags und Sammlung werden \
                dann am vorhandenen Dokument ergänzt, soweit der Zugang das darf. Texterkennung läuft danach im Hintergrund.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filename": { "type": "string", "description": "Dateiname mit Endung" },
                    "content_base64": { "type": "string" },
                    "title": { "type": "string", "description": "Sonst aus dem Dateinamen" },
                    "document_date": { "type": "string", "description": "JJJJ-MM-TT" },
                    "collection_id": { "type": "integer" }
                },
                "required": ["filename", "content_base64"]
            },
            "annotations": w.clone()
        }));
            if perm.can_tag {
                if let Some(t) = arr.last_mut() {
                    t["inputSchema"]["properties"]["tags"] = tags.clone();
                }
            }
        }
        if perm.can_tag {
        arr.push(json!({
            "name": "add_tags",
            "title": "Tags vergeben",
            "description": "Tags zu Dokumenten hinzufügen (vorhandene Tags bleiben).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "document_ids": { "type": "array", "items": { "type": "integer" } },
                    "tags": tags
                },
                "required": ["document_ids", "tags"]
            },
            "annotations": w.clone()
        }));
        }
        if perm.can_file {
        arr.push(json!({
            "name": "add_to_collection",
            "title": "In Sammlung einordnen",
            "description": "Dokumente einer Sammlung hinzufügen (bisherige Sammlungen bleiben). Die Sammlung \
                per collection_id oder als Pfad von oben, z. B. [\"Musik\", \"Noten\"]; fehlende Sammlungen \
                im Pfad werden angelegt. Ohne document_ids wird nur die Sammlung angelegt. Liefert die ID.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "document_ids": { "type": "array", "items": { "type": "integer" } },
                    "collection_id": { "type": "integer" },
                    "path": { "type": "array", "items": { "type": "string" },
                              "description": "Namen von der obersten Sammlung abwärts" }
                }
            },
            "annotations": w.clone()
        }));
        }
        if perm.can_date {
        arr.push(json!({
            "name": "set_document_dates",
            "title": "Dokumentdatum eintragen",
            "description": "Fachliches Dokumentdatum (JJJJ-MM-TT) für Dokumente eintragen, die noch keins \
                haben. Ein vorhandenes Datum wird nie überschrieben (dann skipped).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "items": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": { "id": { "type": "integer" }, "date": { "type": "string" } },
                            "required": ["id", "date"]
                        }
                    }
                },
                "required": ["items"]
            },
            "annotations": w
        }));
        }
    }
    let arr = tools.as_array_mut().expect("Liste");
    if perm.can_edit {
        let names = |d: &str| json!({ "type": "array", "items": { "type": "string" }, "description": d });
        let ids = |d: &str| json!({ "type": "array", "items": { "type": "integer" }, "description": d });
        arr.push(json!({
            "name": "update_document",
            "title": "Dokument bearbeiten",
            "description": "Angaben eines Dokuments ändern. Nur übergebene Felder werden geändert. \
                Tags und Sammlungen werden hinzugefügt bzw. entfernt, die übrigen bleiben.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer" },
                    "title": { "type": "string" },
                    "note": { "type": "string", "description": "Notiz; leer löscht sie" },
                    "document_date": { "type": "string", "description": "JJJJ-MM-TT; leer löscht das Datum" },
                    "add_tags": names("Tag-Namen; fehlende Tags werden angelegt"),
                    "remove_tags": names("Tag-Namen"),
                    "add_collections": ids("Sammlungs-IDs"),
                    "remove_collections": ids("Sammlungs-IDs")
                },
                "required": ["id"]
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false }
        }));
    }
    if perm.can_delete {
        arr.push(json!({
            "name": "delete_documents",
            "title": "Dokumente löschen",
            "description": "Dokumente samt aller Versionen in den Papierkorb verschieben. Der Nutzer kann sie \
                in Büro wiederherstellen oder endgültig löschen. \
                Nur auf ausdrücklichen Wunsch des Nutzers verwenden. Unterdokumente bleiben \
                als eigenständige Dokumente erhalten, außer with_children ist gesetzt.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "document_ids": { "type": "array", "items": { "type": "integer" } },
                    "with_children": { "type": "boolean", "default": false,
                                       "description": "Auch alle Unterdokumente löschen" }
                },
                "required": ["document_ids"]
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false }
        }));
    }
    arr.extend(manage::tool_defs(perm));
    arr.extend(todos::tool_defs(perm));
    tools
}

async fn call_tool(st: &AppState, name: &str, args: &Value, perm: Perm) -> Result<String, String> {
    let lock = Access::load(st, perm).await.map_err(|e| e.message)?;
    if let Some(reason) = manage::denied(name, perm) {
        return Err(reason.into());
    }
    let r = match name {
        _ if todos::is_tool(name) && !perm.can_todos => return Err(todos::DENIED.into()),
        _ if todos::is_tool(name) => todos::call(st, &lock, name, args, perm).await,
        "upload_document" if !perm.can_upload => return Err("Dieser Zugangsschlüssel darf nicht hochladen".into()),
        "add_tags" if !perm.can_tag => return Err("Dieser Zugangsschlüssel darf keine Tags vergeben".into()),
        "add_to_collection" if !perm.can_file => {
            return Err("Dieser Zugangsschlüssel darf nicht in Sammlungen einordnen".into())
        }
        "set_document_dates" if !perm.can_date => {
            return Err("Dieser Zugangsschlüssel darf kein Dokumentdatum eintragen".into())
        }
        "update_document" if !perm.can_edit => return Err("Dieser Zugangsschlüssel darf nicht bearbeiten".into()),
        "delete_documents" if !perm.can_delete => return Err("Dieser Zugangsschlüssel darf nicht löschen".into()),
        "update_document" => update_document(st, &lock, args, perm.farm).await,
        "delete_documents" => delete_documents(st, &lock, args).await,
        "upload_document" => upload_document(st, &lock, args, perm).await,
        "add_tags" => add_tags(st, &lock, args).await,
        "add_to_collection" => add_to_collection(st, &lock, args).await,
        "set_document_dates" => set_document_dates(st, &lock, args).await,
        "search_documents" => search(st, &lock, args, perm.farm).await,
        "get_document" => get_document(st, &lock, args, perm.farm).await,
        "list_collections" => list_collections(st, &lock).await,
        "list_tags" => list_tags(st, &lock).await,
        _ => match manage::call(st, &lock, name, args).await {
            Some(r) => r,
            None => return Err(format!("Unbekanntes Werkzeug: {name}")),
        },
    };
    r.map(|v| serde_json::to_string_pretty(&v).unwrap_or_default())
}

fn int(args: &Value, key: &str) -> Option<i64> {
    args.get(key).and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
}

fn string(args: &Value, key: &str) -> String {
    args.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn err<E: std::fmt::Display>(e: E) -> String {
    tracing::error!("MCP: {e}");
    "Interner Fehler".to_string()
}

/// Pfade der Sammlungen („Finanzen / Rechnungen“)
fn paths(tree: &std::collections::HashMap<i64, (Option<i64>, String)>, ids: &[i64]) -> Vec<String> {
    ids.iter()
        .map(|id| {
            let mut parts = Vec::new();
            let mut cur = Some(*id);
            while let Some(c) = cur {
                let Some((p, n)) = tree.get(&c) else { break };
                parts.push(n.clone());
                cur = *p;
                if parts.len() > 64 {
                    break;
                }
            }
            parts.reverse();
            parts.join(" / ")
        })
        .collect()
}

async fn tag_names(st: &AppState) -> Result<std::collections::HashMap<i64, String>, String> {
    Ok(sqlx::query_as::<_, (i64, String)>("SELECT id, name FROM tags")
        .fetch_all(&st.pool)
        .await
        .map_err(err)?
        .into_iter()
        .collect())
}

/// HTML-Ausschnitt aus der Suche als Text, Treffer mit **…** markiert
fn plain_snippet(html: &str) -> String {
    let s = html.replace("<b>", "**").replace("</b>", "**");
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

async fn search(st: &AppState, lock: &Access, args: &Value, farm: bool) -> Result<Value, String> {
    let text: String = string(args, "query").chars().take(500).collect();
    let collection = int(args, "collection_id");
    if let Some(c) = collection {
        if !lock.sees(c) {
            return Err("Sammlung nicht gefunden".into());
        }
    }
    let limit = int(args, "limit").unwrap_or(10).clamp(1, 50) as usize;
    let q_offset = int(args, "offset").unwrap_or(0).clamp(0, 10_000) as usize;
    let q = Query_ {
        text: text.clone(),
        collections: collection.into_iter().collect(),
        direct: false,
        hide_children: false,
        tags: int(args, "tag_id").into_iter().collect(),
        farm: int(args, "farm_id").filter(|_| farm).into_iter().collect(),
        persons: Vec::new(),
        kind: string(args, "kind"),
        unfiled: args.get("unfiled").and_then(Value::as_bool).unwrap_or(false),
        exclude_collections: lock.locked_roots.clone(),
        any_collections: lock.scope_roots.clone(),
        sort: string(args, "sort"),
        offset: q_offset,
        limit,
    };
    if lock.sees_nothing() {
        return Ok(json!({ "total": 0, "offset": q_offset, "fuzzy": false, "results": [] }));
    }
    let st2 = st.clone();
    let hits = tokio::task::spawn_blocking(move || st2.search.search(&q)).await.map_err(err)?.map_err(err)?;
    let ids: Vec<i64> = hits.ids.iter().map(|(id, _)| *id).collect();
    // Zweite Prüfung gegen die Datenbank (Index kann kurz hinterherhinken)
    let items: Vec<_> = db::summaries(&st.pool, &ids)
        .await
        .map_err(err)?
        .into_iter()
        .filter(|d| !lock.blocks(&d.collection_ids))
        .collect();
    let ids: Vec<i64> = items.iter().map(|d| d.id).collect();

    let (total, fuzzy) = (hits.total, hits.fuzzy);
    let mut snippets = Vec::new();
    if !text.trim().is_empty() && !ids.is_empty() {
        let texts = db::contents(&st.pool, &ids).await.map_err(err)?;
        let st2 = st.clone();
        snippets = tokio::task::spawn_blocking(move || st2.search.snippets(&hits, &text, &texts))
            .await
            .map_err(err)?;
    }

    let tree = db::collection_tree(&st.pool).await.map_err(err)?;
    let tags = tag_names(st).await?;
    let results: Vec<Value> = items
        .iter()
        .map(|d| {
            json!({
                "id": d.id,
                "title": d.title,
                "filename": d.original_filename,
                "kind": d.kind,
                "document_date": d.document_date,
                "uploaded": crate::util::fmt_date(d.created_at),
                "collections": paths(&tree, &d.collection_ids),
                "tags": d.tag_ids.iter().filter_map(|t| tags.get(t)).collect::<Vec<_>>(),
                "snippet": snippets.iter().find(|(id, _)| *id == d.id).map(|(_, s)| plain_snippet(s)),
            })
        })
        .collect();
    Ok(json!({
        "total": total,
        "offset": q_offset,
        "fuzzy": fuzzy,
        "results": results,
    }))
}

async fn get_document(st: &AppState, lock: &Access, args: &Value, farm: bool) -> Result<Value, String> {
    let id = int(args, "id").ok_or("Parameter id fehlt")?;
    let not_found = || format!("Dokument {id} nicht gefunden");
    let row = db::get_doc(&st.pool, id).await.map_err(err)?.ok_or_else(not_found)?;
    let summary = db::summary(&st.pool, id).await.map_err(err)?.ok_or_else(not_found)?;
    if lock.blocks(&summary.collection_ids) {
        // Nicht verraten, dass es das Dokument gibt
        return Err(not_found());
    }
    let tree = db::collection_tree(&st.pool).await.map_err(err)?;
    let tags = tag_names(st).await?;
    let content = db::contents(&st.pool, &[id]).await.map_err(err)?.into_iter().next().map(|(_, c)| c).unwrap_or_default();
    let total = content.chars().count();
    let offset = int(args, "offset").unwrap_or(0).max(0) as usize;
    let max = int(args, "max_chars").unwrap_or(20000).clamp(0, 100_000) as usize;
    let part: String = content.chars().skip(offset).take(max).collect();
    let end = (offset + part.chars().count()).min(total);
    let versions: Vec<Value> = db::versions(&st.pool, id)
        .await
        .map_err(err)?
        .iter()
        .map(|v| {
            json!({ "version": v.version, "filename": v.original_filename, "size_bytes": v.size,
                    "uploaded": crate::util::fmt_date(v.created_at) })
        })
        .collect();
    let mut out = json!({
        "id": id,
        "title": row.title,
        "filename": row.original_filename,
        "mime": row.mime,
        "kind": summary.kind,
        "size_bytes": row.size,
        "pages": row.page_count,
        "version": row.version,
        "versions": versions,
        "document_date": row.document_date,
        "uploaded": crate::util::fmt_date(row.created_at),
        "updated": crate::util::fmt_date(row.updated_at),
        "note": row.description,
        "collections": paths(&tree, &summary.collection_ids),
        "tags": summary.tag_ids.iter().filter_map(|t| tags.get(t)).collect::<Vec<_>>(),
        "text_status": row.extract_status,
        "text_error": row.extract_error,
        "text_length": total,
        "text_range": [offset.min(total), end],
        "text_truncated": end < total,
        "text": part,
    });
    if farm {
        out["farm"] = json!(manage::farm_of(st, &summary.farm_ids).await?);
    }
    Ok(out)
}

/// Dokument, sofern für den Schlüssel sichtbar. Unsichtbare verhalten sich wie
/// nicht vorhandene, damit nicht erkennbar ist, dass es sie gibt.
async fn visible_doc(st: &AppState, lock: &Access, id: i64) -> AppResult<Option<db::DocRow>> {
    let Some(summary) = db::summary(&st.pool, id).await? else { return Ok(None) };
    if lock.blocks(&summary.collection_ids) {
        return Ok(None);
    }
    Ok(db::get_doc(&st.pool, id).await?)
}

/// Originaldatei als eingebettete Ressource; liefert die Inhaltsliste der Antwort
async fn download_document(st: &AppState, args: &Value, perm: Perm) -> Result<Value, String> {
    use base64::Engine;
    let id = int(args, "id").ok_or("Parameter id fehlt")?;
    let lock = Access::load(st, perm).await.map_err(|e| e.message)?;
    let doc = visible_doc(st, &lock, id)
        .await
        .map_err(|e| e.message)?
        .ok_or_else(|| format!("Dokument {id} nicht gefunden"))?;
    let number = int(args, "version").unwrap_or(doc.version);
    let v = db::versions(&st.pool, id)
        .await
        .map_err(err)?
        .into_iter()
        .find(|v| v.version == number)
        .ok_or_else(|| format!("Version {number} von Dokument {id} nicht gefunden"))?;
    if v.size > MAX_RPC_DOWNLOAD {
        return Err(format!(
            "Datei ist zu groß für diesen Weg ({} Bytes, höchstens {MAX_RPC_DOWNLOAD}). \
             Stattdessen GET /mcp/documents/{id}/file?version={number} mit demselben Schlüssel abrufen.",
            v.size
        ));
    }
    let bytes = tokio::fs::read(st.storage.file_path(&v.sha256)).await.map_err(err)?;
    let mime = super::documents::guess_mime(&v.original_filename, Some(&doc.mime));
    let meta = json!({
        "id": id,
        "filename": v.original_filename,
        "mime": mime,
        "size_bytes": bytes.len(),
        "sha256": v.sha256,
        "version": number,
    });
    Ok(json!([
        { "type": "text", "text": serde_json::to_string_pretty(&meta).unwrap_or_default() },
        { "type": "resource", "resource": {
            "uri": format!("buero://documents/{id}"),
            "mimeType": mime,
            "blob": base64::engine::general_purpose::STANDARD.encode(&bytes),
        } }
    ]))
}

#[derive(serde::Deserialize)]
pub struct DownloadParams {
    version: Option<i64>,
}

/// `GET /mcp/documents/{id}/file`: Originaldatei ohne Größengrenze, mit `?version=` eine ältere
pub async fn download_file(
    State(st): State<AppState>,
    Path(id): Path<i64>,
    axum::extract::Query(p): axum::extract::Query<DownloadParams>,
    req: Request,
) -> Response {
    let perm = match check_token(&st, bearer(&req)).await {
        Ok(p) => p,
        Err(e) => return unauthorized(e),
    };
    let result = async {
        let lock = Access::load(&st, perm).await?;
        let doc = visible_doc(&st, &lock, id).await?.ok_or_else(AppError::not_found)?;
        super::documents::serve_document(&st, &doc, p.version, true, req).await
    };
    result.await.unwrap_or_else(IntoResponse::into_response)
}

async fn list_collections(st: &AppState, lock: &Access) -> Result<Value, String> {
    // Mitgliedschaften zählen, ohne Dokumente, die (auch) in gesperrten Sammlungen liegen –
    // sonst verriete die Anzahl, dass es sie gibt
    let members: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT dc.document_id, dc.collection_id FROM document_collections dc \
         JOIN active_documents d ON d.id = dc.document_id",
    )
        .fetch_all(&st.pool)
        .await
        .map_err(err)?;
    let blocked: HashSet<i64> =
        members.iter().filter(|(_, c)| lock.locked.contains(c)).map(|(d, _)| *d).collect();
    let mut counts: std::collections::HashMap<i64, i64> = std::collections::HashMap::new();
    for (d, c) in &members {
        if !blocked.contains(d) {
            *counts.entry(*c).or_default() += 1;
        }
    }
    let tree = db::collection_tree(&st.pool).await.map_err(err)?;
    let mut out: Vec<(String, Value)> = tree
        .keys()
        .copied()
        .filter(|id| lock.sees(*id))
        .map(|id| (id, counts.get(&id).copied().unwrap_or(0)))
        .map(|(id, n)| {
            let path = paths(&tree, &[id]).remove(0);
            (path.clone(), json!({ "id": id, "path": path, "documents": n }))
        })
        .collect();
    out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    Ok(Value::Array(out.into_iter().map(|(_, v)| v).collect()))
}

async fn list_tags(st: &AppState, lock: &Access) -> Result<Value, String> {
    let tags = manage::visible_tags(st, lock).await?;
    Ok(tags
        .into_iter()
        .map(|(id, name, color, n)| json!({ "id": id, "name": name, "color": color, "documents": n }))
        .collect())
}

// ---------------------------------------------------------------------------
// Ergänzen (`can_upload`, `can_tag`, `can_file`, `can_date`)
// ---------------------------------------------------------------------------

/// Größte JSON-RPC-Anfrage mit Upload-Recht (Base64 braucht 4/3 der Dateigröße)
const MAX_RPC_UPLOAD: usize = 32 * 1024 * 1024;

/// Tags per Name finden oder anlegen
async fn resolve_tags(st: &AppState, names: &[String]) -> Result<Vec<i64>, String> {
    let mut ids = Vec::new();
    for n in names.iter().take(50) {
        let name: String = n.trim().chars().take(100).collect();
        if name.is_empty() {
            continue;
        }
        sqlx::query("INSERT OR IGNORE INTO tags (name) VALUES (?)").bind(&name).execute(&st.pool).await.map_err(err)?;
        let id: i64 = sqlx::query_scalar("SELECT id FROM tags WHERE name = ? COLLATE NOCASE")
            .bind(&name)
            .fetch_one(&st.pool)
            .await
            .map_err(err)?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

fn string_list(args: &Value, key: &str) -> Vec<String> {
    match args.get(key) {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        Some(Value::String(s)) => s.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect(),
        _ => Vec::new(),
    }
}

/// Hochgeladene (gestagte) Dateien speichern. Sammlungen müssen sichtbar sein
/// (bei eingeschränktem Schlüssel ist eine Pflicht); Duplikate unsichtbarer
/// Dokumente werden nicht angefasst und nicht beschrieben. Vorhandene Dokumente
/// (gleiche Datei) kommen nur mit `can_file` in weitere Sammlungen.
async fn store(
    st: &AppState,
    lock: &Access,
    mut form: super::documents::UploadForm,
    perm: Perm,
) -> Result<Vec<Value>, String> {
    let discard_all = |st: AppState, ups: Vec<super::documents::Upload>| async move {
        for u in &ups {
            st.storage.discard(&u.staged).await;
        }
    };
    if form.collections.iter().any(|c| !lock.sees(*c)) {
        discard_all(st.clone(), std::mem::take(&mut form.uploads)).await;
        return Err("Sammlung nicht gefunden".into());
    }
    if lock.scope.is_some() && form.collections.is_empty() {
        // Sonst landete das Dokument im Eingang, den dieser Schlüssel nicht sieht
        discard_all(st.clone(), std::mem::take(&mut form.uploads)).await;
        return Err("Dieser Zugangsschlüssel darf nur in seine freigegebenen Sammlungen hochladen – \
                    collection_id angeben (siehe list_collections)"
            .into());
    }
    let names = std::mem::take(&mut form.tag_names);
    if !names.is_empty() && !perm.can_tag {
        discard_all(st.clone(), std::mem::take(&mut form.uploads)).await;
        return Err("Dieser Zugangsschlüssel darf keine Tags vergeben – ohne Tags hochladen".into());
    }
    form.tags = match resolve_tags(st, &names).await {
        Ok(t) => t,
        Err(e) => {
            discard_all(st.clone(), std::mem::take(&mut form.uploads)).await;
            return Err(e);
        }
    };
    form.link_duplicates = true;
    if form.uploads.len() > 1 {
        // Titel und Dateidatum gelten nur für eine einzelne Datei, auch wenn unten aufgeteilt wird
        form.title = None;
        form.file_mtime = None;
    }

    let mut skipped = Vec::new();
    let mut keep = Vec::new();
    // Bereits vorhandene, deren Sammlungen dieser Schlüssel nicht ergänzen darf
    let mut present = Vec::new();
    for u in std::mem::take(&mut form.uploads) {
        let existing: Option<i64> =
            sqlx::query_scalar(db::DOC_WITH_SHA)
                .bind(&u.staged.sha256)
                .fetch_optional(&st.pool)
                .await
                .map_err(err)?;
        let blocked = match existing {
            Some(id) => db::summary(&st.pool, id).await.map_err(err)?.is_some_and(|d| lock.blocks(&d.collection_ids)),
            None => false,
        };
        if blocked {
            st.storage.discard(&u.staged).await;
            skipped.push(json!({ "filename": u.filename, "skipped": true,
                                 "reason": "Gleiche Datei liegt bereits in einer Sammlung, die dieser Zugang nicht sieht" }));
        } else if existing.is_some() && !perm.can_file {
            present.push(u);
        } else {
            keep.push(u);
        }
    }
    let unfiled = super::documents::UploadForm {
        uploads: present,
        tags: form.tags.clone(),
        link_duplicates: true,
        ..Default::default()
    };
    form.uploads = keep;
    let mut out = Vec::new();
    let tags = tag_names(st).await?;
    for form in [form, unfiled].into_iter().filter(|f| !f.uploads.is_empty()) {
        for r in super::documents::store_uploads(st, form).await.map_err(|e| e.message)? {
            let d = r.document;
            out.push(json!({
                "id": d.id,
                "title": d.title,
                "filename": d.original_filename,
                "duplicate": r.duplicate,
                "tags": d.tag_ids.iter().filter_map(|t| tags.get(t)).collect::<Vec<_>>(),
            }));
        }
    }
    out.extend(skipped);
    Ok(out)
}

/// `content_base64` dekodieren und als Datei zwischenlagern
async fn decode_upload(st: &AppState, args: &Value, filename: String) -> Result<super::documents::Upload, String> {
    use base64::Engine;
    let data = string(args, "content_base64");
    let data: String = data.split_once(";base64,").map(|(_, d)| d).unwrap_or(&data).chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|_| "content_base64 ist kein gültiges Base64".to_string())?;
    if bytes.is_empty() {
        return Err("Datei ist leer".into());
    }
    let stream = futures_util::stream::once(async move { Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(bytes)) });
    let staged = st.storage.stage(Box::pin(stream), st.config.max_upload_bytes).await.map_err(|e| e.to_string())?;
    let mime = super::documents::guess_mime(&filename, None);
    Ok(super::documents::Upload { staged, filename, mime })
}

async fn upload_document(st: &AppState, lock: &Access, args: &Value, perm: Perm) -> Result<Value, String> {
    let filename = super::documents::sanitize_filename(&string(args, "filename"));
    let upload = decode_upload(st, args, filename).await?;
    let date = Some(string(args, "document_date")).filter(|d| crate::util::valid_date(d));
    let title = Some(string(args, "title")).filter(|t| !t.trim().is_empty());
    let form = super::documents::UploadForm {
        uploads: vec![upload],
        collections: int(args, "collection_id").into_iter().collect(),
        tag_names: string_list(args, "tags"),
        title,
        date,
        ..Default::default()
    };
    let mut r = store(st, lock, form, perm).await?;
    Ok(r.pop().unwrap_or(Value::Null))
}

async fn add_tags(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let ids: Vec<i64> = match args.get("document_ids") {
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_i64()).collect(),
        _ => Vec::new(),
    };
    if ids.is_empty() {
        return Err("Parameter document_ids fehlt".into());
    }
    let names = string_list(args, "tags");
    // Nur sichtbare Dokumente; Unbekannte und Gesperrte gleich behandeln
    let docs: Vec<i64> = db::summaries(&st.pool, &ids)
        .await
        .map_err(err)?
        .into_iter()
        .filter(|d| !lock.blocks(&d.collection_ids))
        .map(|d| d.id)
        .collect();
    let missing: Vec<i64> = ids.iter().copied().filter(|i| !docs.contains(i)).collect();
    if !missing.is_empty() {
        return Err(format!("Dokument(e) nicht gefunden: {missing:?}"));
    }
    let tag_ids = resolve_tags(st, &names).await?;
    if tag_ids.is_empty() {
        return Err("Parameter tags fehlt".into());
    }
    let before = history::take(&st.pool, Kind::Document, &docs).await;
    for d in &docs {
        for t in &tag_ids {
            sqlx::query("INSERT OR IGNORE INTO document_tags (document_id, tag_id) VALUES (?, ?)")
                .bind(d)
                .bind(t)
                .execute(&st.pool)
                .await
                .map_err(err)?;
        }
    }
    before.record(&st.pool).await;
    st.reindex(&docs).await.map_err(err)?;
    Ok(json!({ "documents": docs.len(), "tags": names }))
}

/// Sammlung über ihren Pfad finden oder (samt fehlender Elternsammlungen)
/// anlegen. Unterwegs dürfen unsichtbare Vorfahren freigegebener Sammlungen
/// liegen; angelegt wird nur unter sichtbaren Sammlungen (ohne Einschränkung
/// auch ganz oben), und das Ziel muss sichtbar sein. Alle Fehler lauten gleich,
/// damit sich unsichtbare Sammlungen nicht ertasten lassen.
async fn collection_by_path(st: &AppState, lock: &Access, path: &[String]) -> Result<i64, String> {
    let hidden = || "Sammlung nicht gefunden".to_string();
    // Hier angelegt (unter einer sichtbaren Sammlung, also ebenfalls sichtbar)
    let mut created: HashSet<i64> = HashSet::new();
    let visible = |id: i64, created: &HashSet<i64>| created.contains(&id) || lock.sees(id);
    let mut parent: Option<i64> = None;
    for seg in path {
        let name: String = seg.trim().chars().take(200).collect();
        if name.is_empty() {
            return Err("Leerer Name im Pfad".into());
        }
        let find = || {
            sqlx::query_scalar::<_, i64>("SELECT id FROM collections WHERE IFNULL(parent_id, 0) = ? AND name = ?")
                .bind(parent.unwrap_or(0))
                .bind(name.clone())
                .fetch_optional(&st.pool)
        };
        let id = match find().await.map_err(err)? {
            Some(id) => id,
            None => {
                let may_create = match parent {
                    Some(p) => visible(p, &created),
                    None => lock.scope.is_none(),
                };
                if !may_create {
                    return Err(hidden());
                }
                sqlx::query("INSERT OR IGNORE INTO collections (parent_id, name, created_at) VALUES (?, ?, ?)")
                    .bind(parent)
                    .bind(&name)
                    .bind(now())
                    .execute(&st.pool)
                    .await
                    .map_err(err)?;
                let id = find().await.map_err(err)?.ok_or_else(hidden)?;
                history::event(&st.pool, Kind::Collection, &[id], "created", None).await;
                created.insert(id);
                id
            }
        };
        if lock.locked.contains(&id) {
            return Err(hidden());
        }
        parent = Some(id);
    }
    match parent {
        Some(id) if visible(id, &created) => Ok(id),
        Some(_) => Err(hidden()),
        None => Err("Parameter collection_id oder path fehlt".to_string()),
    }
}

async fn add_to_collection(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let collection = match int(args, "collection_id") {
        Some(c) => {
            let exists: Option<i64> = sqlx::query_scalar("SELECT id FROM collections WHERE id = ?")
                .bind(c)
                .fetch_optional(&st.pool)
                .await
                .map_err(err)?;
            if exists.is_none() || !lock.sees(c) {
                return Err("Sammlung nicht gefunden".into());
            }
            c
        }
        None => {
            let path: Vec<String> = match args.get("path") {
                Some(Value::String(s)) => s.split('/').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect(),
                _ => string_list(args, "path"),
            };
            if path.len() > 32 {
                return Err("Pfad zu tief".into());
            }
            collection_by_path(st, lock, &path).await?
        }
    };
    let ids: Vec<i64> = match args.get("document_ids") {
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_i64()).collect(),
        _ => Vec::new(),
    };
    let docs: Vec<i64> = db::summaries(&st.pool, &ids)
        .await
        .map_err(err)?
        .into_iter()
        .filter(|d| !lock.blocks(&d.collection_ids))
        .map(|d| d.id)
        .collect();
    let missing: Vec<i64> = ids.iter().copied().filter(|i| !docs.contains(i)).collect();
    if !missing.is_empty() {
        return Err(format!("Dokument(e) nicht gefunden: {missing:?}"));
    }
    let before = history::take(&st.pool, Kind::Document, &docs).await;
    for d in &docs {
        sqlx::query("INSERT OR IGNORE INTO document_collections (document_id, collection_id) VALUES (?, ?)")
            .bind(d)
            .bind(collection)
            .execute(&st.pool)
            .await
            .map_err(err)?;
    }
    before.record(&st.pool).await;
    st.reindex(&docs).await.map_err(err)?;
    let tree = db::collection_tree(&st.pool).await.map_err(err)?;
    Ok(json!({ "collection_id": collection, "path": paths(&tree, &[collection]).remove(0), "documents": docs.len() }))
}

async fn set_document_dates(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let items: Vec<(i64, String)> = match args.get("items") {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|v| Some((int(v, "id")?, string(v, "date").trim().to_string())))
            .collect(),
        _ => Vec::new(),
    };
    if items.is_empty() {
        return Err("Parameter items fehlt".into());
    }
    if items.len() > 1000 {
        return Err("Höchstens 1000 Einträge auf einmal".into());
    }
    if let Some((id, d)) = items.iter().find(|(_, d)| !crate::util::valid_date(d)) {
        return Err(format!("Ungültiges Datum für Dokument {id}: {d} (erwartet JJJJ-MM-TT)"));
    }
    let ids: Vec<i64> = items.iter().map(|(id, _)| *id).collect();
    let visible: HashSet<i64> = db::summaries(&st.pool, &ids)
        .await
        .map_err(err)?
        .into_iter()
        .filter(|d| !lock.blocks(&d.collection_ids))
        .map(|d| d.id)
        .collect();
    let missing: Vec<i64> = ids.iter().copied().filter(|i| !visible.contains(i)).collect();
    if !missing.is_empty() {
        return Err(format!("Dokument(e) nicht gefunden: {missing:?}"));
    }
    let before = history::take(&st.pool, Kind::Document, &ids).await;
    let (mut set, mut skipped) = (Vec::new(), Vec::new());
    for (id, date) in &items {
        let n = sqlx::query("UPDATE documents SET document_date = ? WHERE id = ? AND IFNULL(document_date, '') = ''")
            .bind(date)
            .bind(id)
            .execute(&st.pool)
            .await
            .map_err(err)?
            .rows_affected();
        if n > 0 { set.push(*id) } else { skipped.push(*id) }
    }
    before.record(&st.pool).await;
    st.reindex(&set).await.map_err(err)?;
    Ok(json!({ "set": set.len(), "skipped": skipped }))
}

// ---------------------------------------------------------------------------
// Bearbeiten (nur mit `can_edit`) und Löschen (nur mit `can_delete`)
// ---------------------------------------------------------------------------

fn id_list(args: &Value, key: &str) -> Vec<i64> {
    match args.get(key) {
        Some(Value::Array(a)) => {
            a.iter().filter_map(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))).collect()
        }
        Some(v) => v.as_i64().into_iter().collect(),
        None => Vec::new(),
    }
}

async fn update_document(st: &AppState, lock: &Access, args: &Value, farm: bool) -> Result<Value, String> {
    let id = int(args, "id").ok_or("Parameter id fehlt")?;
    let not_found = || format!("Dokument {id} nicht gefunden");
    let summary = db::summary(&st.pool, id).await.map_err(err)?.ok_or_else(not_found)?;
    if lock.blocks(&summary.collection_ids) {
        return Err(not_found());
    }
    let title = args.get("title").and_then(Value::as_str).map(|t| t.trim().chars().take(500).collect::<String>());
    if title.as_deref().is_some_and(str::is_empty) {
        return Err("Titel darf nicht leer sein".into());
    }
    let note = args.get("note").and_then(Value::as_str).map(str::to_string);
    let date = match args.get("document_date").and_then(Value::as_str).map(str::trim) {
        None => None,
        Some("") => Some(None),
        Some(d) if crate::util::valid_date(d) => Some(Some(d.to_string())),
        Some(d) => return Err(format!("Ungültiges Datum: {d} (erwartet JJJJ-MM-TT)")),
    };
    let add_c = id_list(args, "add_collections");
    let remove_c = id_list(args, "remove_collections");
    if let Some(c) = add_c.iter().chain(remove_c.iter()).find(|c| !lock.sees(**c)) {
        return Err(format!("Sammlung {c} nicht gefunden"));
    }
    let exists: Vec<i64> = sqlx::query_scalar("SELECT id FROM collections").fetch_all(&st.pool).await.map_err(err)?;
    if let Some(c) = add_c.iter().find(|c| !exists.contains(c)) {
        return Err(format!("Sammlung {c} nicht gefunden"));
    }
    let mut after: Vec<i64> = summary.collection_ids.iter().copied().filter(|c| !remove_c.contains(c)).collect();
    for c in &add_c {
        if !after.contains(c) {
            after.push(*c);
        }
    }
    if lock.scope.is_some() && !after.iter().any(|c| lock.sees(*c)) {
        // Sonst fiele das Dokument aus dem Sichtbereich dieses Schlüssels (ggf. in den Eingang)
        return Err("Das Dokument muss in mindestens einer freigegebenen Sammlung bleiben".into());
    }
    let add_t = resolve_tags(st, &string_list(args, "add_tags")).await?;
    let mut remove_t = Vec::new();
    for n in string_list(args, "remove_tags").iter().take(50) {
        let t: Option<i64> = sqlx::query_scalar("SELECT id FROM tags WHERE name = ? COLLATE NOCASE")
            .bind(n.trim())
            .fetch_optional(&st.pool)
            .await
            .map_err(err)?;
        remove_t.extend(t);
    }

    let before = history::take(&st.pool, Kind::Document, &[id]).await;
    let mut tx = st.pool.begin().await.map_err(err)?;
    if let Some(t) = &title {
        sqlx::query("UPDATE documents SET title = ? WHERE id = ?").bind(t).bind(id).execute(&mut *tx).await.map_err(err)?;
    }
    if let Some(n) = &note {
        sqlx::query("UPDATE documents SET description = ? WHERE id = ?").bind(n).bind(id).execute(&mut *tx).await.map_err(err)?;
    }
    if let Some(d) = &date {
        sqlx::query("UPDATE documents SET document_date = ? WHERE id = ?").bind(d).bind(id).execute(&mut *tx).await.map_err(err)?;
    }
    for c in &remove_c {
        sqlx::query("DELETE FROM document_collections WHERE document_id = ? AND collection_id = ?")
            .bind(id)
            .bind(c)
            .execute(&mut *tx)
            .await
            .map_err(err)?;
    }
    for c in &add_c {
        sqlx::query("INSERT OR IGNORE INTO document_collections (document_id, collection_id) VALUES (?, ?)")
            .bind(id)
            .bind(c)
            .execute(&mut *tx)
            .await
            .map_err(err)?;
    }
    for t in &remove_t {
        sqlx::query("DELETE FROM document_tags WHERE document_id = ? AND tag_id = ?")
            .bind(id)
            .bind(t)
            .execute(&mut *tx)
            .await
            .map_err(err)?;
    }
    for t in &add_t {
        sqlx::query("INSERT OR IGNORE INTO document_tags (document_id, tag_id) VALUES (?, ?)")
            .bind(id)
            .bind(t)
            .execute(&mut *tx)
            .await
            .map_err(err)?;
    }
    sqlx::query("UPDATE documents SET updated_at = ? WHERE id = ?").bind(now()).bind(id).execute(&mut *tx).await.map_err(err)?;
    tx.commit().await.map_err(err)?;
    before.record(&st.pool).await;
    st.reindex(&[id]).await.map_err(err)?;
    get_document(st, lock, &json!({ "id": id, "max_chars": 0 }), farm).await
}

async fn delete_documents(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let ids = id_list(args, "document_ids");
    if ids.is_empty() {
        return Err("Parameter document_ids fehlt".into());
    }
    if ids.len() > 1000 {
        return Err("Höchstens 1000 Dokumente auf einmal".into());
    }
    let visible = |docs: Vec<shared::DocumentSummary>| -> Vec<i64> {
        docs.into_iter().filter(|d| !lock.blocks(&d.collection_ids)).map(|d| d.id).collect()
    };
    let docs = visible(db::summaries(&st.pool, &ids).await.map_err(err)?);
    let missing: Vec<i64> = ids.iter().copied().filter(|i| !docs.contains(i)).collect();
    if !missing.is_empty() {
        return Err(format!("Dokument(e) nicht gefunden: {missing:?}"));
    }
    let mut all = docs.clone();
    let mut kept_children = 0;
    if args.get("with_children").and_then(Value::as_bool).unwrap_or(false) {
        let children = db::descendants_of(&st.pool, &docs).await.map_err(err)?;
        let seen = visible(db::summaries(&st.pool, &children).await.map_err(err)?);
        // Unsichtbare Unterdokumente bleiben (eigenständig) erhalten
        kept_children = children.iter().filter(|c| !seen.contains(c)).count();
        all.extend(seen.into_iter().filter(|c| !all.contains(c)).collect::<Vec<_>>());
    }
    super::trash::trash_docs(st, &all).await.map_err(|e| e.message)?;
    let mut out = json!({ "deleted": all });
    if kept_children > 0 {
        out["children_kept"] = json!(kept_children);
    }
    Ok(out)
}

/// `POST /mcp/upload`: Dateien per multipart hochladen (Felder wie bei
/// `/api/documents`: `file` (mehrfach), `tags` als Namen, `collection_ids`,
/// `title`, `document_date`). Nur mit Upload-Recht.
pub async fn upload_multipart(State(st): State<AppState>, req: Request) -> Response {
    let perm = match check_token(&st, bearer(&req)).await {
        Ok(p) if p.can_upload => p,
        Ok(_) => return AppError::new(StatusCode::FORBIDDEN, "Dieser Zugangsschlüssel darf nicht hochladen").into_response(),
        Err(e) => return unauthorized(e),
    };
    let mut mp = match <Multipart as axum::extract::FromRequest<AppState>>::from_request(req, &st).await {
        Ok(m) => m,
        Err(e) => return e.into_response(),
    };
    let mut form = match super::documents::read_upload_form(&st, &mut mp, st.config.max_upload_bytes, false).await {
        Ok(f) => f,
        Err(e) => return e.into_response(),
    };
    // Der KI-Zugang legt immer neue Dokumente an, überschreibt also nichts
    form.same_name_version = false;
    let lock = match Access::load(&st, perm).await {
        Ok(l) => l,
        Err(e) => return e.into_response(),
    };
    match store(&st, &lock, form, perm).await {
        Ok(v) => Json(Value::Array(v)).into_response(),
        Err(e) => AppError::bad_request(e).into_response(),
    }
}
