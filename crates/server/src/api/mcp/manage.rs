// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Verwaltende MCP-Werkzeuge: Versionen, Verknüpfungen, Pflege von
//! Sammlungen und Tags sowie Schläge und Tiere (Betrieb).
//!
//! - Ändern braucht `can_edit`, Löschen `can_delete`.
//! - Tags sowie Schläge und Tiere gelten für den ganzen Bestand: Eingeschränkte
//!   Schlüssel dürfen sie nicht pflegen bzw. (Betrieb) gar nicht sehen.
//! - Gelöscht wird nichts, woran Dokumente oder Sammlungen hängen, die der
//!   Schlüssel nicht sieht.
//! - Die KI-Sperre einer Sammlung lässt sich hier weder setzen noch aufheben.

use super::*;

use axum::extract::Query;
use shared::{BulkUpdate, CollectionInput, DocumentSummary, FarmObject, FarmObjectInput, LinkInput, TagInput};

use crate::api::{collections, documents, farm, links, tags};

fn msg(e: AppError) -> String {
    e.message
}

/// Wie `msg`, aber ohne zu verraten, dass der Name an eine unsichtbare Sammlung
/// oder einen unsichtbaren Tag vergeben ist
fn name_msg(e: AppError) -> String {
    if e.status == StatusCode::CONFLICT { "Dieser Name ist hier nicht verfügbar".into() } else { e.message }
}

/// Welches Recht ein Werkzeug braucht, falls es hier verwaltet wird
pub(super) fn denied(name: &str, perm: Perm) -> Option<&'static str> {
    match name {
        "upload_version" | "link_documents" | "unlink_documents" | "update_collection" | "update_tag"
        | "save_farm_object" | "assign_farm_objects"
            if !perm.can_edit =>
        {
            Some("Dieser Zugangsschlüssel darf nicht bearbeiten")
        }
        "delete_collection" | "delete_tag" | "delete_farm_object" if !perm.can_delete => {
            Some("Dieser Zugangsschlüssel darf nicht löschen")
        }
        "update_tag" | "delete_tag" if perm.scoped => {
            Some("Tags gelten für alle Dokumente – ein eingeschränkter Zugangsschlüssel darf sie nicht ändern")
        }
        "list_farm_objects" | "farm_overview" | "save_farm_object" | "assign_farm_objects" | "delete_farm_object"
            if !perm.farm =>
        {
            Some("Der Bereich „Betrieb“ ist ausgeschaltet oder für diesen Zugangsschlüssel nicht sichtbar")
        }
        _ => None,
    }
}

/// Werkzeug ausführen; `None`, wenn es hier keines mit diesem Namen gibt
pub(super) async fn call(st: &AppState, lock: &Access, name: &str, args: &Value) -> Option<Result<Value, String>> {
    Some(match name {
        "get_document_links" => get_links(st, lock, args).await,
        "upload_version" => upload_version(st, lock, args).await,
        "link_documents" => link(st, lock, args).await,
        "unlink_documents" => unlink(st, lock, args).await,
        "update_collection" => update_collection(st, lock, args).await,
        "delete_collection" => delete_collection(st, lock, args).await,
        "update_tag" => update_tag(st, lock, args).await,
        "delete_tag" => delete_tag(st, lock, args).await,
        "list_farm_objects" => list_farm(st, lock, args).await,
        "farm_overview" => farm_overview(st).await,
        "save_farm_object" => save_farm(st, lock, args).await,
        "assign_farm_objects" => assign_farm(st, lock, args).await,
        "delete_farm_object" => delete_farm(st, lock, args).await,
        _ => return None,
    })
}

pub(super) fn tool_defs(perm: Perm) -> Vec<Value> {
    let ro = json!({ "readOnlyHint": true, "openWorldHint": false });
    let edit = json!({ "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false });
    // Legt bei jedem Aufruf Neues an bzw. nimmt nichts weg
    let add = json!({ "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false });
    let ids = |d: &str| json!({ "type": "array", "items": { "type": "integer" }, "description": d });
    let color = json!({ "type": "string", "description": "Farbe als #rrggbb; leer entfernt sie" });
    let mut out = vec![json!({
        "name": "get_document_links",
        "title": "Verknüpfungen eines Dokuments",
        "description": "Übergeordnetes Dokument, Unterdokumente (z. B. Mail-Anhänge) und verwandte Dokumente.",
        "inputSchema": { "type": "object", "properties": { "id": { "type": "integer" } }, "required": ["id"] },
        "annotations": ro
    })];
    if perm.farm {
        out.push(json!({
            "name": "list_farm_objects",
            "title": "Schläge und Tiere",
            "description": "Schläge (Feldstücke, kind=field) und Tiere (kind=animal) des Betriebs mit ID. Die Dokumente \
                dazu liefert search_documents mit farm_id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["field", "animal"] },
                    "query": { "type": "string", "description": "Teil von Name, Nummer (FLIK, Ohrmarke), Kultur, Tierart oder Notiz" },
                    "include_archived": { "type": "boolean", "default": false, "description": "Auch abgegebene" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 100 },
                    "offset": { "type": "integer", "minimum": 0, "default": 0 }
                }
            },
            "annotations": ro
        }));
        out.push(json!({
            "name": "farm_overview",
            "title": "Betriebsübersicht",
            "description": "Kennzahlen des Betriebs: Anzahl und Fläche (ha) der Schläge je Kultur, Tierbestand je Tierart.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": ro
        }));
    }
    if perm.can_edit {
        out.push(json!({
            "name": "upload_version",
            "title": "Neue Version hochladen",
            "description": "Neue Fassung der Datei eines vorhandenen Dokuments speichern (Base64, max. ca. 24 MB). Ältere \
                Versionen bleiben erhalten; Titel, Tags und Sammlungen ändern sich nicht. Größere Dateien per \
                multipart (Feld file) an POST /mcp/documents/{id}/versions?basis=… mit demselben Schlüssel.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer" },
                    "content_base64": { "type": "string" },
                    "filename": { "type": "string", "description": "Dateiname mit Endung; sonst wie bisher" },
                    "base_version": { "type": "integer", "description": "Version, auf der die Datei beruht (version aus \
                        get_document). Gibt es inzwischen eine neuere, wird abgelehnt." }
                },
                "required": ["id", "content_base64", "base_version"]
            },
            "annotations": add.clone()
        }));
        out.push(json!({
            "name": "link_documents",
            "title": "Dokumente verknüpfen",
            "description": "Zwei Dokumente verknüpfen. Jedes Dokument hat höchstens ein übergeordnetes; ein bisheriges \
                wird dabei ersetzt.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer" },
                    "target_id": { "type": "integer" },
                    "kind": { "type": "string", "enum": ["related", "child", "parent"],
                              "description": "Was target_id für id ist: verwandt, Unterdokument oder übergeordnet" }
                },
                "required": ["id", "target_id", "kind"]
            },
            "annotations": edit.clone()
        }));
        out.push(json!({
            "name": "unlink_documents",
            "title": "Verknüpfung lösen",
            "description": "Verknüpfung zwischen zwei Dokumenten lösen (gleich welcher Art). Die Dokumente bleiben.",
            "inputSchema": {
                "type": "object",
                "properties": { "id": { "type": "integer" }, "target_id": { "type": "integer" } },
                "required": ["id", "target_id"]
            },
            "annotations": edit.clone()
        }));
        out.push(json!({
            "name": "update_collection",
            "title": "Sammlung ändern",
            "description": "Sammlung umbenennen, verschieben oder ihre Farbe ändern. Nur übergebene Felder werden geändert.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer" },
                    "name": { "type": "string" },
                    "parent_id": { "type": "integer", "description": "Neue übergeordnete Sammlung; 0 = ganz nach oben" },
                    "color": color.clone()
                },
                "required": ["id"]
            },
            "annotations": edit.clone()
        }));
        if !perm.scoped {
            out.push(json!({
                "name": "update_tag",
                "title": "Tag ändern",
                "description": "Tag umbenennen oder seine Farbe ändern – gilt für alle Dokumente mit diesem Tag.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "id": { "type": "integer" }, "name": { "type": "string" }, "color": color },
                    "required": ["id"]
                },
                "annotations": edit.clone()
            }));
        }
        if perm.farm {
            out.push(json!({
                "name": "save_farm_object",
                "title": "Schlag oder Tier speichern",
                "description": "Schlag oder Tier anlegen (ohne id, dann kind angeben) oder ändern (mit id; nur \
                    übergebene Felder werden geändert).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "integer" },
                        "kind": { "type": "string", "enum": ["field", "animal"], "description": "Nur beim Anlegen" },
                        "name": { "type": "string" },
                        "number": { "type": "string", "description": "Feldblock/FLIK bzw. Ohrmarke" },
                        "area": { "type": ["number", "null"], "description": "Schlag: Fläche in Hektar" },
                        "crop": { "type": "string", "description": "Schlag: Kultur" },
                        "species": { "type": "string", "description": "Tier: Tierart/Rasse" },
                        "sex": { "type": "string", "enum": ["", "weiblich", "männlich", "kastriert"] },
                        "birth_date": { "type": "string", "description": "Tier: JJJJ-MM-TT; leer löscht es" },
                        "note": { "type": "string" },
                        "archived": { "type": "boolean", "description": "Abgegeben" }
                    }
                },
                "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false }
            }));
            out.push(json!({
                "name": "assign_farm_objects",
                "title": "Dokumente Schlägen und Tieren zuordnen",
                "description": "Dokumenten Schläge bzw. Tiere zuordnen oder die Zuordnung lösen; übrige bleiben.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "document_ids": ids("Dokument-IDs"),
                        "add": ids("IDs aus list_farm_objects"),
                        "remove": ids("IDs aus list_farm_objects")
                    },
                    "required": ["document_ids"]
                },
                "annotations": edit.clone()
            }));
        }
    }
    if perm.can_delete {
        out.push(json!({
            "name": "delete_collection",
            "title": "Sammlung löschen",
            "description": "Sammlung löschen; ihre Dokumente bleiben erhalten (ggf. ohne Sammlung im Eingang). \
                Freigabelinks der Sammlung werden ungültig. Nur auf ausdrücklichen Wunsch des Nutzers verwenden.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer" },
                    "with_subcollections": { "type": "boolean", "default": false,
                                             "description": "Nötig, wenn es Untersammlungen gibt: Sie werden mit gelöscht" }
                },
                "required": ["id"]
            },
            "annotations": edit.clone()
        }));
        if !perm.scoped {
            out.push(json!({
                "name": "delete_tag",
                "title": "Tag löschen",
                "description": "Tag löschen und von allen Dokumenten entfernen; die Dokumente bleiben. Nur auf \
                    ausdrücklichen Wunsch des Nutzers verwenden.",
                "inputSchema": { "type": "object", "properties": { "id": { "type": "integer" } }, "required": ["id"] },
                "annotations": edit.clone()
            }));
        }
        if perm.farm {
            out.push(json!({
                "name": "delete_farm_object",
                "title": "Schlag oder Tier löschen",
                "description": "Schlag oder Tier löschen; die Dokumente bleiben. Für Abgegebenes besser \
                    save_farm_object mit archived. Nur auf ausdrücklichen Wunsch des Nutzers verwenden.",
                "inputSchema": { "type": "object", "properties": { "id": { "type": "integer" } }, "required": ["id"] },
                "annotations": edit
            }));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Hilfen
// ---------------------------------------------------------------------------

fn need(args: &Value, key: &str) -> Result<i64, String> {
    int(args, key).ok_or_else(|| format!("Parameter {key} fehlt"))
}

fn text(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(|s| s.trim().to_string())
}

/// Neuer Name: darf fehlen, aber nicht leer sein
fn new_name(args: &Value, max: usize) -> Result<Option<String>, String> {
    match text(args, "name") {
        Some(n) if n.is_empty() => Err("Name darf nicht leer sein".into()),
        n => Ok(n.map(|n| n.chars().take(max).collect())),
    }
}

fn new_color(args: &Value) -> Result<Option<String>, String> {
    match text(args, "color") {
        Some(c) if !c.is_empty() => {
            let ok = c.strip_prefix('#').is_some_and(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()));
            if ok { Ok(Some(c)) } else { Err(format!("Ungültige Farbe: {c} (erwartet #rrggbb)")) }
        }
        c => Ok(c),
    }
}

async fn need_doc(st: &AppState, lock: &Access, id: i64) -> Result<db::DocRow, String> {
    visible_doc(st, lock, id).await.map_err(msg)?.ok_or_else(|| format!("Dokument {id} nicht gefunden"))
}

/// Dokumente, die dieser Schlüssel sieht
pub(super) async fn visible_only(st: &AppState, lock: &Access, ids: &[i64]) -> Result<Vec<DocumentSummary>, String> {
    let mut docs = db::summaries(&st.pool, ids).await.map_err(err)?;
    docs.retain(|d| !lock.blocks(&d.collection_ids));
    Ok(docs)
}

/// Fehler, wenn darunter Dokumente sind, die der Schlüssel nicht sieht
async fn no_hidden_docs(st: &AppState, lock: &Access, ids: &[i64]) -> Result<(), String> {
    if visible_only(st, lock, ids).await?.len() < ids.len() {
        return Err("Daran hängen auch Dokumente, die dieser Zugang nicht sieht – bitte in Büro selbst löschen".into());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Versionen
// ---------------------------------------------------------------------------

/// Gestagte Datei als neue Version speichern, sofern `basis` noch aktuell ist
async fn save_version(
    st: &AppState,
    doc: &db::DocRow,
    basis: Option<i64>,
    upload: documents::Upload,
    file_mtime: Option<i64>,
) -> AppResult<Value> {
    if basis.is_some_and(|b| b != doc.version) {
        st.storage.discard(&upload.staged).await;
        return Err(AppError::new(
            StatusCode::CONFLICT,
            format!("Inzwischen gibt es eine andere Version ({}) – bitte neu laden", doc.version),
        ));
    }
    let changed = documents::add_version(st, doc, upload, file_mtime).await?;
    if changed {
        // Eine evtl. offene Euro-Office-Sitzung bezieht sich auf die alte Fassung
        sqlx::query("UPDATE documents SET office_key = NULL WHERE id = ?").bind(doc.id).execute(&st.pool).await?;
    }
    let version = if changed { doc.version + 1 } else { doc.version };
    // unverändert: gleicher Inhalt wie die aktuelle Version
    Ok(json!({ "id": doc.id, "version": version, "changed": changed }))
}

async fn upload_version(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let doc = need_doc(st, lock, need(args, "id")?).await?;
    let basis = need(args, "base_version")?;
    let filename = match text(args, "filename").filter(|f| !f.is_empty()) {
        Some(f) => documents::sanitize_filename(&f),
        None => doc.original_filename.clone(),
    };
    let upload = decode_upload(st, args, filename).await?;
    save_version(st, &doc, Some(basis), upload, None).await.map_err(msg)
}

#[derive(serde::Deserialize)]
pub struct BasisParams {
    basis: Option<i64>,
}

/// `POST /mcp/documents/{id}/versions`: neue Version per multipart (Feld `file`)
pub async fn upload_version_multipart(
    State(st): State<AppState>,
    Path(id): Path<i64>,
    Query(p): Query<BasisParams>,
    req: Request,
) -> Response {
    let perm = match check_token(&st, bearer(&req)).await {
        Ok(p) if p.can_edit => p,
        Ok(_) => {
            return AppError::new(StatusCode::FORBIDDEN, "Dieser Zugangsschlüssel darf nicht bearbeiten").into_response()
        }
        Err(e) => return unauthorized(e),
    };
    let result: AppResult<Value> = async {
        let lock = Access::load(&st, perm).await?;
        visible_doc(&st, &lock, id).await?.ok_or_else(AppError::not_found)?;
        let mut mp = <Multipart as axum::extract::FromRequest<AppState>>::from_request(req, &st)
            .await
            .map_err(|e| AppError::bad_request(e.to_string()))?;
        let mut form = documents::read_upload_form(&st, &mut mp, st.config.max_upload_bytes, false).await?;
        // Das Hochladen kann dauern: erst danach den aktuellen Stand und die Sichtbarkeit prüfen
        let doc = async {
            let lock = Access::load(&st, perm).await?;
            visible_doc(&st, &lock, id).await?.ok_or_else(AppError::not_found)
        }
        .await;
        let doc = match doc {
            Ok(d) if form.uploads.len() == 1 => d,
            other => {
                for u in &form.uploads {
                    st.storage.discard(&u.staged).await;
                }
                other?;
                return Err(AppError::bad_request("Genau eine Datei erwartet"));
            }
        };
        let upload = form.uploads.remove(0);
        save_version(&st, &doc, p.basis, upload, form.file_mtime).await
    }
    .await;
    result.map(Json).into_response()
}

// ---------------------------------------------------------------------------
// Verknüpfungen
// ---------------------------------------------------------------------------

async fn get_links(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let id = need(args, "id")?;
    need_doc(st, lock, id).await?;
    let l = links::get(State(st.clone()), crate::rights::Rights::full(), Path(id)).await.map_err(msg)?.0;
    let brief = |d: &DocumentSummary| {
        json!({ "id": d.id, "title": d.title, "filename": d.original_filename, "kind": d.kind, "document_date": d.document_date })
    };
    let seen = |ds: &[DocumentSummary]| -> Vec<Value> {
        ds.iter().filter(|d| !lock.blocks(&d.collection_ids)).map(brief).collect()
    };
    Ok(json!({
        "id": id,
        "parent": l.parent.as_ref().filter(|d| !lock.blocks(&d.collection_ids)).map(brief),
        "children": seen(&l.children),
        "related": seen(&l.related),
    }))
}

async fn link(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let (id, target) = (need(args, "id")?, need(args, "target_id")?);
    let doc = need_doc(st, lock, id).await?;
    let other = need_doc(st, lock, target).await?;
    let kind = string(args, "kind");
    // Eine Verknüpfung zu einem unsichtbaren Dokument nicht unbemerkt ersetzen
    let child = match kind.as_str() {
        "child" => Some(&other),
        "parent" => Some(&doc),
        _ => None,
    };
    if let Some(old) = child.and_then(|c| c.parent_id) {
        if visible_doc(st, lock, old).await.map_err(msg)?.is_none() {
            return Err("Das Unterdokument hängt schon unter einem Dokument, das dieser Zugang nicht sieht".into());
        }
    }
    links::add(State(st.clone()), crate::rights::Rights::full(), Path(id), Json(LinkInput { target, kind })).await.map_err(msg)?;
    get_links(st, lock, args).await
}

async fn unlink(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let (id, target) = (need(args, "id")?, need(args, "target_id")?);
    need_doc(st, lock, id).await?;
    need_doc(st, lock, target).await?;
    links::remove(State(st.clone()), crate::rights::Rights::full(), Path((id, target))).await.map_err(msg)?;
    get_links(st, lock, args).await
}

// ---------------------------------------------------------------------------
// Sammlungen
// ---------------------------------------------------------------------------

type Tree = std::collections::HashMap<i64, (Option<i64>, String)>;

async fn need_collection(st: &AppState, lock: &Access, id: i64) -> Result<Tree, String> {
    let tree = db::collection_tree(&st.pool).await.map_err(err)?;
    if !tree.contains_key(&id) || !lock.sees(id) {
        return Err(format!("Sammlung {id} nicht gefunden"));
    }
    Ok(tree)
}

/// Freigegebene Sammlungen eines eingeschränkten Schlüssels bleiben, wo sie sind
fn not_scope_root(lock: &Access, id: i64) -> Result<(), String> {
    if lock.scope_roots.contains(&id) {
        return Err("Die freigegebene Sammlung selbst kann dieser Zugangsschlüssel nicht verschieben oder löschen".into());
    }
    Ok(())
}

async fn update_collection(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let id = need(args, "id")?;
    let tree = need_collection(st, lock, id).await?;
    let parent = int(args, "parent_id").map(|p| p.max(0));
    if let Some(p) = parent {
        not_scope_root(lock, id)?;
        if p == 0 && lock.scope.is_some() {
            return Err("Dieser Zugangsschlüssel darf Sammlungen nur innerhalb seiner freigegebenen verschieben".into());
        }
        if p > 0 && (!tree.contains_key(&p) || !lock.sees(p)) {
            return Err(format!("Sammlung {p} nicht gefunden"));
        }
    }
    let input = CollectionInput {
        name: new_name(args, 200)?,
        parent_id: parent,
        color: new_color(args)?,
        ai_locked: None,
    };
    if input.name.is_none() && input.parent_id.is_none() && input.color.is_none() {
        return Err("Nichts zu ändern angegeben".into());
    }
    let c = collections::update(State(st.clone()), crate::rights::Rights::full(), Path(id), Json(input)).await.map_err(name_msg)?.0;
    let tree = db::collection_tree(&st.pool).await.map_err(err)?;
    Ok(json!({ "id": id, "path": paths(&tree, &[id]).remove(0), "color": c.color }))
}

async fn delete_collection(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let id = need(args, "id")?;
    let tree = need_collection(st, lock, id).await?;
    not_scope_root(lock, id)?;
    let subtree = db::descendants(&tree, id);
    if subtree.iter().any(|c| !lock.sees(*c)) {
        return Err("Darunter liegen Sammlungen, die dieser Zugang nicht sieht – bitte in Büro selbst löschen".into());
    }
    if subtree.len() > 1 && !args.get("with_subcollections").and_then(Value::as_bool).unwrap_or(false) {
        return Err(format!(
            "Die Sammlung hat {} Untersammlung(en) – zum Mitlöschen with_subcollections angeben",
            subtree.len() - 1
        ));
    }
    let docs = db::docs_in_collections(&st.pool, &subtree).await.map_err(err)?;
    no_hidden_docs(st, lock, &docs).await?;
    if lock.scope.is_some() {
        // Sonst fielen Dokumente aus dem Sichtbereich dieses Schlüssels
        let stays = |d: &DocumentSummary| d.collection_ids.iter().any(|c| !subtree.contains(c) && lock.sees(*c));
        let lost = visible_only(st, lock, &docs).await?.iter().filter(|d| !stays(d)).count();
        if lost > 0 {
            return Err(format!(
                "{lost} Dokument(e) liegen nur hier und wären danach nicht mehr sichtbar – erst in eine andere \
                 freigegebene Sammlung einordnen"
            ));
        }
    }
    let path = paths(&tree, &[id]).remove(0);
    collections::delete(State(st.clone()), crate::rights::Rights::full(), Path(id)).await.map_err(msg)?;
    Ok(json!({ "deleted": path, "collections": subtree.len(), "documents_kept": docs.len() }))
}

// ---------------------------------------------------------------------------
// Tags
// ---------------------------------------------------------------------------

/// Tags, die dieser Schlüssel sieht, mit der Anzahl sichtbarer Dokumente: alle an
/// sichtbaren Dokumenten; ohne Einschränkung auch die, die noch nirgends vergeben sind.
pub(super) async fn visible_tags(st: &AppState, lock: &Access) -> Result<Vec<(i64, String, Option<String>, usize)>, String> {
    let all: Vec<(i64, String, Option<String>)> =
        sqlx::query_as("SELECT id, name, color FROM tags ORDER BY name COLLATE NOCASE")
            .fetch_all(&st.pool)
            .await
            .map_err(err)?;
    let used: Vec<(i64, i64, bool)> = sqlx::query_as(
        "SELECT dt.tag_id, dt.document_id, d.deleted_at IS NOT NULL FROM document_tags dt JOIN documents d ON d.id = dt.document_id",
    )
    .fetch_all(&st.pool)
    .await
    .map_err(err)?;
    let hidden = hidden_docs(st, lock).await?;
    let mut total: std::collections::HashMap<i64, (usize, usize)> = std::collections::HashMap::new();
    for (t, d, trashed) in used {
        // Papierkorb zählt nicht mit; hängt der Tag dort an einem gesperrten Dokument, bleibt er verborgen
        if trashed && !hidden.contains(&d) {
            continue;
        }
        let n = total.entry(t).or_default();
        n.0 += 1;
        n.1 += usize::from(!hidden.contains(&d));
    }
    Ok(all
        .into_iter()
        .map(|(id, name, color)| (id, name, color, total.get(&id).copied().unwrap_or_default()))
        .filter(|(_, _, _, (all, seen))| *seen > 0 || (*all == 0 && lock.scope.is_none()))
        .map(|(id, name, color, (_, seen))| (id, name, color, seen))
        .collect())
}

/// Alle Dokumente, die dieser Schlüssel nicht sieht
async fn hidden_docs(st: &AppState, lock: &Access) -> Result<HashSet<i64>, String> {
    if lock.locked.is_empty() && lock.scope.is_none() {
        return Ok(HashSet::new());
    }
    let rows: Vec<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT d.id, dc.collection_id FROM documents d LEFT JOIN document_collections dc ON dc.document_id = d.id",
    )
    .fetch_all(&st.pool)
    .await
    .map_err(err)?;
    let mut colls: std::collections::HashMap<i64, Vec<i64>> = std::collections::HashMap::new();
    for (d, c) in rows {
        colls.entry(d).or_default().extend(c);
    }
    Ok(colls.into_iter().filter(|(_, c)| lock.blocks(c)).map(|(d, _)| d).collect())
}

async fn need_tag(st: &AppState, lock: &Access, id: i64) -> Result<String, String> {
    let tags = visible_tags(st, lock).await?;
    tags.into_iter().find(|t| t.0 == id).map(|t| t.1).ok_or_else(|| format!("Tag {id} nicht gefunden"))
}

async fn update_tag(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let id = need(args, "id")?;
    need_tag(st, lock, id).await?;
    let input = TagInput { name: new_name(args, 100)?, color: new_color(args)? };
    if input.name.is_none() && input.color.is_none() {
        return Err("Nichts zu ändern angegeben".into());
    }
    let t = tags::update(State(st.clone()), crate::rights::Rights::full(), Path(id), Json(input)).await.map_err(name_msg)?.0;
    Ok(json!({ "id": id, "name": t.name, "color": t.color }))
}

async fn delete_tag(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let id = need(args, "id")?;
    let name = need_tag(st, lock, id).await?;
    let docs = db::docs_with_tag(&st.pool, id).await.map_err(err)?;
    no_hidden_docs(st, lock, &docs).await?;
    tags::delete(State(st.clone()), crate::rights::Rights::full(), Path(id)).await.map_err(msg)?;
    Ok(json!({ "deleted": name, "documents_kept": docs.len() }))
}

// ---------------------------------------------------------------------------
// Betrieb: Schläge und Tiere
// ---------------------------------------------------------------------------

/// Nur die Felder, die zur Art passen; `documents` zählt sichtbare Dokumente
fn farm_json(o: &FarmObject, documents: usize) -> Value {
    let mut v = json!({
        "id": o.id, "kind": o.kind, "name": o.name, "number": o.number, "note": o.note,
        "archived": o.archived, "documents": documents,
    });
    if o.is_field() {
        v["area"] = json!(o.area);
        v["crop"] = json!(o.crop);
    } else {
        v["species"] = json!(o.species);
        v["sex"] = json!(o.sex);
        v["birth_date"] = json!(o.birth_date);
    }
    v
}

async fn all_farm(st: &AppState) -> Result<Vec<FarmObject>, String> {
    Ok(farm::list(State(st.clone()), crate::rights::Rights::full()).await.map_err(msg)?.0)
}

/// Zugeordnete Schläge und Tiere eines Dokuments (für `get_document`)
pub(super) async fn farm_of(st: &AppState, ids: &[i64]) -> Result<Vec<Value>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let all = all_farm(st).await?;
    Ok(all
        .iter()
        .filter(|o| ids.contains(&o.id))
        .map(|o| json!({ "id": o.id, "kind": o.kind, "name": o.label() }))
        .collect())
}

async fn list_farm(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let kind = string(args, "kind");
    let query = string(args, "query").trim().to_lowercase();
    let archived = args.get("include_archived").and_then(Value::as_bool).unwrap_or(false);
    let limit = int(args, "limit").unwrap_or(100).clamp(1, 500) as usize;
    let offset = int(args, "offset").unwrap_or(0).max(0) as usize;
    let hidden = hidden_docs(st, lock).await?;
    let used: Vec<(i64, i64)> =
        sqlx::query_as("SELECT object_id, document_id FROM document_farm").fetch_all(&st.pool).await.map_err(err)?;
    let mut counts: std::collections::HashMap<i64, usize> = std::collections::HashMap::new();
    for (o, d) in used {
        if !hidden.contains(&d) {
            *counts.entry(o).or_default() += 1;
        }
    }
    let matches = |o: &FarmObject| {
        (kind.is_empty() || o.kind == kind)
            && (archived || !o.archived)
            && (query.is_empty()
                || [&o.name, &o.number, &o.crop, &o.species, &o.note].iter().any(|f| f.to_lowercase().contains(&query)))
    };
    let hits: Vec<FarmObject> = all_farm(st).await?.into_iter().filter(matches).collect();
    let results: Vec<Value> = hits
        .iter()
        .skip(offset)
        .take(limit)
        .map(|o| farm_json(o, counts.get(&o.id).copied().unwrap_or(0)))
        .collect();
    Ok(json!({ "total": hits.len(), "offset": offset, "results": results }))
}

async fn farm_overview(st: &AppState) -> Result<Value, String> {
    // Ohne die Dokumentlisten der Übersicht: Sie enthielten auch gesperrte Dokumente
    let d = farm::dashboard(State(st.clone()), crate::rights::Rights::full()).await.map_err(msg)?.0;
    Ok(json!({
        "fields": d.fields,
        "area": (d.area * 10_000.0).round() / 10_000.0,
        "fields_without_area": d.fields_without_area,
        "crops": d.crops,
        "animals": d.animals,
        "species": d.species,
        "archived_fields": d.archived_fields,
        "archived_animals": d.archived_animals,
    }))
}

async fn save_farm(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let id = int(args, "id");
    let mut i = match id {
        Some(id) => {
            let all = all_farm(st).await?;
            let old = all.iter().find(|o| o.id == id).ok_or_else(|| format!("Schlag oder Tier {id} nicht gefunden"))?;
            if text(args, "kind").is_some_and(|k| k != old.kind) {
                return Err("Die Art (Schlag oder Tier) lässt sich nicht ändern".into());
            }
            FarmObjectInput::from(old)
        }
        None => FarmObjectInput { kind: string(args, "kind"), ..Default::default() },
    };
    for (key, field) in [
        ("name", &mut i.name),
        ("number", &mut i.number),
        ("crop", &mut i.crop),
        ("species", &mut i.species),
        ("sex", &mut i.sex),
        ("note", &mut i.note),
    ] {
        if let Some(v) = text(args, key) {
            *field = v;
        }
    }
    if let Some(d) = text(args, "birth_date") {
        i.birth_date = Some(d);
    }
    match args.get("area") {
        None => {}
        Some(Value::Null) => i.area = None,
        Some(v) => i.area = Some(v.as_f64().ok_or("Ungültige Fläche (erwartet eine Zahl in Hektar)")?),
    }
    if let Some(a) = args.get("archived").and_then(Value::as_bool) {
        i.archived = a;
    }
    let saved = match id {
        Some(id) => farm::update(State(st.clone()), Path(id), Json(i)).await,
        None => farm::create(State(st.clone()), Json(i)).await,
    }
    .map_err(msg)?
    .0;
    let docs = db::docs_with_farm_object(&st.pool, saved.id).await.map_err(err)?;
    Ok(farm_json(&saved, visible_only(st, lock, &docs).await?.len()))
}

async fn assign_farm(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let ids = id_list(args, "document_ids");
    let (add, remove) = (id_list(args, "add"), id_list(args, "remove"));
    if ids.is_empty() {
        return Err("Parameter document_ids fehlt".into());
    }
    if add.is_empty() && remove.is_empty() {
        return Err("Parameter add oder remove fehlt".into());
    }
    if ids.len() > 1000 {
        return Err("Höchstens 1000 Dokumente auf einmal".into());
    }
    let docs: Vec<i64> = visible_only(st, lock, &ids).await?.iter().map(|d| d.id).collect();
    let missing: Vec<i64> = ids.iter().copied().filter(|i| !docs.contains(i)).collect();
    if !missing.is_empty() {
        return Err(format!("Dokument(e) nicht gefunden: {missing:?}"));
    }
    let known: HashSet<i64> = all_farm(st).await?.iter().map(|o| o.id).collect();
    let missing: Vec<i64> = add.iter().chain(&remove).copied().filter(|i| !known.contains(i)).collect();
    if !missing.is_empty() {
        return Err(format!("Schlag oder Tier nicht gefunden: {missing:?}"));
    }
    let n = docs.len();
    let input = BulkUpdate { ids: docs, add_farm: add.clone(), remove_farm: remove.clone(), ..Default::default() };
    documents::bulk(State(st.clone()), crate::rights::Rights::full(), Json(input)).await.map_err(msg)?;
    Ok(json!({ "documents": n, "added": add, "removed": remove }))
}

async fn delete_farm(st: &AppState, lock: &Access, args: &Value) -> Result<Value, String> {
    let id = need(args, "id")?;
    let all = all_farm(st).await?;
    let o = all.iter().find(|o| o.id == id).ok_or_else(|| format!("Schlag oder Tier {id} nicht gefunden"))?;
    let docs = db::docs_with_farm_object(&st.pool, id).await.map_err(err)?;
    no_hidden_docs(st, lock, &docs).await?;
    farm::delete(State(st.clone()), Path(id)).await.map_err(msg)?;
    Ok(json!({ "deleted": o.label(), "documents_kept": docs.len() }))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::state::{cleanup_test_state, test_state};

    pub(in crate::api::mcp) const ALL: Perm = Perm {
        id: 1,
        can_upload: true,
        can_tag: true,
        can_file: true,
        can_date: true,
        can_edit: true,
        can_delete: true,
        can_todos: true,
        scoped: false,
        farm: true,
    };
    const READ: Perm = Perm {
        can_upload: false,
        can_tag: false,
        can_file: false,
        can_date: false,
        can_edit: false,
        can_delete: false,
        can_todos: false,
        ..ALL
    };

    pub(in crate::api::mcp) async fn run(st: &AppState, perm: Perm, name: &str, args: Value) -> Result<Value, String> {
        call_tool(st, name, &args, perm).await.map(|s| serde_json::from_str(&s).unwrap())
    }

    pub(in crate::api::mcp) async fn sql(st: &AppState, q: &str) {
        sqlx::raw_sql(q).execute(&st.pool).await.unwrap();
    }

    /// Sammlungen: 1 Offen (2 Unter), 3 Gesperrt, 4 Andere; Dokumente: 1 in Offen, 2 in Gesperrt,
    /// 3 in Unter, 4 in Andere; Tags: 1 an Dokument 1, 2 nur am gesperrten, 3 an beiden, 4 unbenutzt.
    /// Schlüssel 2 ist auf „Offen“ beschränkt.
    pub(in crate::api::mcp) async fn sample() -> AppState {
        let (st, _rx) = test_state().await;
        sql(
            &st,
            "INSERT INTO collections (id, parent_id, name, created_at, ai_locked) VALUES \
               (1, NULL, 'Offen', 0, 0), (2, 1, 'Unter', 0, 0), (3, NULL, 'Gesperrt', 0, 1), (4, NULL, 'Andere', 0, 0); \
             INSERT INTO documents (id, title, original_filename, mime, size, sha256, created_at, updated_at) VALUES \
               (1, 'Eins', 'a.txt', 'text/plain', 1, 'a', 0, 0), (2, 'Zwei', 'b.txt', 'text/plain', 1, 'b', 0, 0), \
               (3, 'Drei', 'c.txt', 'text/plain', 1, 'c', 0, 0), (4, 'Vier', 'd.txt', 'text/plain', 1, 'd', 0, 0); \
             INSERT INTO document_versions (document_id, version, original_filename, size, sha256, created_at) \
               SELECT id, 1, original_filename, size, sha256, 0 FROM documents; \
             INSERT INTO document_collections (document_id, collection_id) VALUES (1, 1), (2, 3), (3, 2), (4, 4); \
             INSERT INTO tags (id, name) VALUES (1, 'offen'), (2, 'geheim'), (3, 'beide'), (4, 'frei'); \
             INSERT INTO document_tags (document_id, tag_id) VALUES (1, 1), (2, 2), (1, 3), (2, 3); \
             INSERT INTO api_tokens (id, name, token_hash, created_at, scoped) VALUES (2, 'x', 'x', 0, 1); \
             INSERT INTO api_token_collections (token_id, collection_id) VALUES (2, 1);",
        )
        .await;
        st
    }

    pub(in crate::api::mcp) fn scoped() -> Perm {
        Perm { id: 2, scoped: true, farm: false, ..ALL }
    }

    #[tokio::test]
    async fn every_offered_tool_is_known_and_rights_apply() {
        let st = sample().await;
        let single = [
            Perm { can_upload: true, ..READ },
            Perm { can_tag: true, ..READ },
            Perm { can_file: true, ..READ },
            Perm { can_date: true, ..READ },
            Perm { can_edit: true, ..READ },
            Perm { can_delete: true, ..READ },
            Perm { can_todos: true, ..READ },
        ];
        for perm in [ALL, scoped(), READ].into_iter().chain(single) {
            for t in super::super::tool_defs(perm).as_array().unwrap() {
                let name = t["name"].as_str().unwrap();
                assert!(denied(name, perm).is_none(), "{name} angeboten, aber verboten");
                if name != "download_document" {
                    if let Err(e) = run(&st, perm, name, json!({})).await {
                        assert!(!e.contains("Unbekanntes Werkzeug"), "{name}: {e}");
                    }
                }
            }
        }
        // Nicht angebotene Werkzeuge lassen sich auch nicht direkt aufrufen
        let offered = |p| super::super::tool_defs(p).as_array().unwrap().iter().map(|t| t["name"].clone()).collect::<Vec<_>>();
        for perm in [READ, scoped()].into_iter().chain(single) {
            let names = offered(perm);
            for t in offered(ALL).iter().filter(|t| !names.contains(t)) {
                let e = run(&st, perm, t.as_str().unwrap(), json!({ "id": 1 })).await.unwrap_err();
                assert!(e.contains("Zugangsschlüssel"), "{t}: {e}");
            }
        }
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn upload_right_alone_leaves_existing_documents_alone() {
        use base64::Engine;
        let st = sample().await;
        let b64 = base64::engine::general_purpose::STANDARD.encode("neu");
        let only = Perm { can_upload: true, ..READ };
        let up = |extra: Value| {
            let mut a = json!({ "filename": "n.txt", "content_base64": b64 });
            a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            a
        };
        assert!(run(&st, only, "upload_document", up(json!({ "tags": ["x"] }))).await.is_err());
        // Neues Dokument: Sammlung und Datum gehören zum Hochladen
        let d = run(&st, only, "upload_document", up(json!({ "collection_id": 1, "document_date": "2024-01-02" }))).await.unwrap();
        let id = d["id"].as_i64().unwrap();
        let cols = |st: AppState| async move { db::summary(&st.pool, id).await.unwrap().unwrap().collection_ids };
        assert_eq!(cols(st.clone()).await, [1]);
        // Gleiche Datei noch einmal: ohne „Einordnen“ keine weitere Sammlung, mit schon
        let d = run(&st, only, "upload_document", up(json!({ "collection_id": 4 }))).await.unwrap();
        assert_eq!((d["id"].as_i64(), d["duplicate"].as_bool()), (Some(id), Some(true)));
        assert_eq!(cols(st.clone()).await, [1]);
        run(&st, Perm { can_file: true, ..only }, "upload_document", up(json!({ "collection_id": 4 }))).await.unwrap();
        assert_eq!(cols(st.clone()).await, [1, 4]);
        // Tags allein: vergeben ja, hochladen nein
        let tag = Perm { can_tag: true, ..READ };
        run(&st, tag, "add_tags", json!({ "document_ids": [id], "tags": ["x"] })).await.unwrap();
        assert!(run(&st, tag, "upload_document", up(json!({}))).await.is_err());
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn token_rights_are_set_one_by_one() {
        let (st, _rx) = test_state().await;
        let rights = |t: &ApiToken| [t.can_upload, t.can_tag, t.can_file, t.can_date, t.can_edit, t.can_delete, t.can_todos];
        let input = |v: Value| Json(serde_json::from_value::<ApiTokenInput>(v).unwrap());
        let new = json!({ "name": "a", "can_upload": true, "can_tag": false, "can_file": true, "can_date": false, "can_delete": true, "can_todos": true });
        let a = create_token(State(st.clone()), input(new)).await.unwrap().0;
        assert_eq!(rights(&a.info), [true, false, true, false, false, true, true]);
        // Älterer Desktop-Client: „Hochladen“ umfasst dort noch alles Ergänzende
        let b = create_token(State(st.clone()), input(json!({ "name": "b", "can_upload": true }))).await.unwrap().0;
        assert_eq!(rights(&b.info), [true, true, true, true, false, false, false]);

        let change = ApiTokenUpdate { can_tag: Some(true), can_upload: Some(false), ..Default::default() };
        update_token(State(st.clone()), Path(a.info.id), Json(change)).await.unwrap();
        let list = list_tokens(State(st.clone())).await.unwrap().0;
        assert_eq!(rights(&list[0]), [false, true, true, false, false, true, true]);
        assert_eq!(rights(&list[1]), rights(&b.info));
        let p = check_token(&st, Some(a.token)).await.unwrap();
        assert!(!p.can_upload && p.can_tag && p.can_file && !p.can_date && !p.can_edit && p.can_delete && p.can_todos);
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn versions_keep_old_file_and_check_basis() {
        use base64::Engine;
        let st = sample().await;
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
        let v = run(&st, ALL, "upload_version", json!({ "id": 1, "base_version": 1, "content_base64": b64("neu") })).await.unwrap();
        assert_eq!((v["version"].as_i64(), v["changed"].as_bool()), (Some(2), Some(true)));
        // gleicher Inhalt: nichts geändert; veraltete Grundlage: abgelehnt
        let v = run(&st, ALL, "upload_version", json!({ "id": 1, "base_version": 2, "content_base64": b64("neu") })).await.unwrap();
        assert_eq!((v["version"].as_i64(), v["changed"].as_bool()), (Some(2), Some(false)));
        assert!(run(&st, ALL, "upload_version", json!({ "id": 1, "base_version": 1, "content_base64": b64("alt") })).await.is_err());
        assert!(run(&st, ALL, "upload_version", json!({ "id": 2, "base_version": 1, "content_base64": b64("x") })).await.is_err());
        run(&st, ALL, "upload_version", json!({ "id": 1, "base_version": 2, "content_base64": b64("drei") })).await.unwrap();

        let d = run(&st, ALL, "get_document", json!({ "id": 1 })).await.unwrap();
        assert_eq!(d["versions"].as_array().unwrap().len(), 3);
        let old = download_document(&st, &json!({ "id": 1, "version": 2 }), ALL).await.unwrap();
        assert_eq!(old[1]["resource"]["blob"], b64("neu"));
        let new = download_document(&st, &json!({ "id": 1 }), ALL).await.unwrap();
        assert_eq!(new[1]["resource"]["blob"], b64("drei"));
        assert!(download_document(&st, &json!({ "id": 1, "version": 9 }), ALL).await.is_err());
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn links_hide_locked_documents() {
        let st = sample().await;
        let l = run(&st, ALL, "link_documents", json!({ "id": 1, "target_id": 3, "kind": "child" })).await.unwrap();
        assert_eq!(l["children"][0]["id"], 3);
        assert!(run(&st, ALL, "link_documents", json!({ "id": 3, "target_id": 1, "kind": "child" })).await.is_err(), "Kreis");
        assert!(run(&st, ALL, "link_documents", json!({ "id": 1, "target_id": 2, "kind": "related" })).await.is_err());
        // In Büro gesetzte Verknüpfungen zu gesperrten Dokumenten bleiben unsichtbar und unangetastet
        sql(&st, "INSERT INTO document_links (a_id, b_id, created_at) VALUES (1, 2, 0); UPDATE documents SET parent_id = 2 WHERE id = 4").await;
        let l = run(&st, ALL, "get_document_links", json!({ "id": 1 })).await.unwrap();
        assert_eq!(l["related"], json!([]));
        assert_eq!(run(&st, ALL, "get_document_links", json!({ "id": 4 })).await.unwrap()["parent"], Value::Null);
        assert!(run(&st, ALL, "link_documents", json!({ "id": 1, "target_id": 4, "kind": "child" })).await.is_err());
        let l = run(&st, ALL, "unlink_documents", json!({ "id": 3, "target_id": 1 })).await.unwrap();
        assert_eq!(l["parent"], Value::Null);
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn collections_respect_lock_and_scope() {
        let st = sample().await;
        let c = run(&st, ALL, "update_collection", json!({ "id": 2, "name": "Neu", "parent_id": 4, "color": "#aabbcc" })).await.unwrap();
        assert_eq!(c["path"], "Andere / Neu");
        run(&st, ALL, "update_collection", json!({ "id": 2, "parent_id": 1 })).await.unwrap();
        for bad in [
            json!({ "id": 3, "name": "x" }),
            json!({ "id": 2, "parent_id": 3 }),
            json!({ "id": 1, "parent_id": 2 }),
            json!({ "id": 4, "name": "Gesperrt" }),
            json!({ "id": 4, "color": "red;x" }),
            json!({ "id": 4 }),
        ] {
            assert!(run(&st, ALL, "update_collection", bad.clone()).await.is_err(), "{bad}");
        }
        // Scheitert das Verschieben am Namen, bleibt alles beim Alten
        sql(&st, "INSERT INTO collections (id, parent_id, name, created_at) VALUES (5, 4, 'Doppelt', 0)").await;
        assert!(run(&st, ALL, "update_collection", json!({ "id": 2, "name": "Doppelt", "parent_id": 4 })).await.is_err());
        let name: String = sqlx::query_scalar("SELECT name FROM collections WHERE id = 2").fetch_one(&st.pool).await.unwrap();
        assert_eq!(name, "Neu");

        // Eingeschränkter Schlüssel: nur innerhalb von „Offen“
        for bad in [json!({ "id": 2, "parent_id": 0 }), json!({ "id": 2, "parent_id": 4 }), json!({ "id": 1, "parent_id": 0 }), json!({ "id": 4, "name": "x" })] {
            assert!(run(&st, scoped(), "update_collection", bad.clone()).await.is_err(), "{bad}");
        }
        assert!(run(&st, scoped(), "delete_collection", json!({ "id": 1, "with_subcollections": true })).await.is_err());
        // Dokument 3 liegt nur in „Neu“ und fiele sonst aus dem Sichtbereich
        assert!(run(&st, scoped(), "delete_collection", json!({ "id": 2 })).await.is_err());

        // Untersammlungen nur ausdrücklich, gesperrte nie; Dokumente bleiben
        assert!(run(&st, ALL, "delete_collection", json!({ "id": 1 })).await.is_err());
        sql(&st, "UPDATE collections SET parent_id = 4 WHERE id = 3").await;
        assert!(run(&st, ALL, "delete_collection", json!({ "id": 4, "with_subcollections": true })).await.is_err());
        let r = run(&st, ALL, "delete_collection", json!({ "id": 1, "with_subcollections": true })).await.unwrap();
        assert_eq!((r["collections"].as_i64(), r["documents_kept"].as_i64()), (Some(2), Some(2)));
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM documents").fetch_one(&st.pool).await.unwrap();
        assert_eq!(n, 4);
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn tags_of_hidden_documents_stay_hidden() {
        let st = sample().await;
        let names = |v: Value| v.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let all = run(&st, ALL, "list_tags", json!({})).await.unwrap();
        assert_eq!(all[0]["documents"], 1, "nur sichtbare Dokumente zählen: {all}");
        assert_eq!(names(all), ["beide", "frei", "offen"]);
        assert_eq!(names(run(&st, scoped(), "list_tags", json!({})).await.unwrap()), ["beide", "offen"]);

        assert!(run(&st, ALL, "update_tag", json!({ "id": 2, "name": "x" })).await.is_err());
        let e = run(&st, ALL, "update_tag", json!({ "id": 1, "name": "geheim" })).await.unwrap_err();
        assert_eq!(e, "Dieser Name ist hier nicht verfügbar");
        assert_eq!(run(&st, ALL, "update_tag", json!({ "id": 1, "name": "neu" })).await.unwrap()["name"], "neu");
        assert!(run(&st, ALL, "delete_tag", json!({ "id": 3 })).await.is_err(), "hängt auch am gesperrten Dokument");
        run(&st, ALL, "delete_tag", json!({ "id": 1 })).await.unwrap();
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn farm_objects_and_assignment() {
        let st = sample().await;
        assert!(run(&st, Perm { farm: false, ..ALL }, "list_farm_objects", json!({})).await.is_err());
        let f = run(&st, ALL, "save_farm_object", json!({ "kind": "field", "name": "Hinterm Hof", "area": 2.5, "crop": "Mais" })).await.unwrap();
        let id = f["id"].as_i64().unwrap();
        // Nur übergebene Felder ändern sich
        let f = run(&st, ALL, "save_farm_object", json!({ "id": id, "crop": "Weizen" })).await.unwrap();
        assert_eq!((f["area"].as_f64(), f["crop"].as_str(), f["name"].as_str()), (Some(2.5), Some("Weizen"), Some("Hinterm Hof")));
        assert!(run(&st, ALL, "save_farm_object", json!({ "id": id, "kind": "animal" })).await.is_err());

        run(&st, ALL, "assign_farm_objects", json!({ "document_ids": [1], "add": [id] })).await.unwrap();
        assert!(run(&st, ALL, "assign_farm_objects", json!({ "document_ids": [2], "add": [id] })).await.is_err());
        assert!(run(&st, ALL, "assign_farm_objects", json!({ "document_ids": [1], "add": [99] })).await.is_err());
        let hits = run(&st, ALL, "search_documents", json!({ "farm_id": id })).await.unwrap();
        assert_eq!((hits["total"].as_i64(), hits["results"][0]["id"].as_i64()), (Some(1), Some(1)));
        assert_eq!(run(&st, ALL, "get_document", json!({ "id": 1 })).await.unwrap()["farm"][0]["name"], "Hinterm Hof");

        // Gesperrtes Dokument zählt nicht mit und verhindert das Löschen
        sql(&st, &format!("INSERT INTO document_farm (document_id, object_id) VALUES (2, {id})")).await;
        let l = run(&st, ALL, "list_farm_objects", json!({ "query": "weizen" })).await.unwrap();
        assert_eq!((l["total"].as_i64(), l["results"][0]["documents"].as_i64()), (Some(1), Some(1)));
        assert!(run(&st, ALL, "delete_farm_object", json!({ "id": id })).await.is_err());
        sql(&st, "DELETE FROM document_farm WHERE document_id = 2").await;
        assert_eq!(run(&st, ALL, "farm_overview", json!({})).await.unwrap()["area"], 2.5);
        run(&st, ALL, "delete_farm_object", json!({ "id": id })).await.unwrap();
        cleanup_test_state(&st);
    }
}
