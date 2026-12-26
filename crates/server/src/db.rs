// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use std::collections::HashMap;
use std::path::Path;
use std::str::FromStr;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{FromRow, QueryBuilder, Sqlite, SqlitePool};

use shared::{DocumentSummary, VersionInfo};

use crate::search::IndexDoc;
use crate::util;

pub async fn connect(data_dir: &Path) -> anyhow::Result<SqlitePool> {
    let url = format!("sqlite://{}", data_dir.join("buero.db").display());
    let opts = SqliteConnectOptions::from_str(&url)?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .pragma("cache_size", "-64000")
        .pragma("temp_store", "memory")
        .busy_timeout(std::time::Duration::from_secs(10));
    let pool = SqlitePoolOptions::new().max_connections(16).connect_with(opts).await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}

#[derive(FromRow, Clone)]
pub struct DocRow {
    pub id: i64,
    pub title: String,
    pub description: String,
    pub original_filename: String,
    pub mime: String,
    pub extension: String,
    pub size: i64,
    pub sha256: String,
    pub version: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub document_date: Option<String>,
    pub extract_status: String,
    pub extract_error: Option<String>,
    pub page_count: Option<i64>,
    pub has_thumbnail: bool,
    pub parent_id: Option<i64>,
    pub file_mtime: Option<i64>,
}

pub const DOC_COLS: &str = "id, title, description, original_filename, mime, extension, size, sha256, \
    version, created_at, updated_at, document_date, extract_status, extract_error, page_count, has_thumbnail, parent_id, \
    file_mtime";

impl DocRow {
    pub fn summary(&self, collection_ids: Vec<i64>, tag_ids: Vec<i64>) -> DocumentSummary {
        DocumentSummary {
            id: self.id,
            title: self.title.clone(),
            original_filename: self.original_filename.clone(),
            mime: self.mime.clone(),
            kind: shared::kind_for(&self.extension, &self.mime).to_string(),
            size: self.size,
            created_at: self.created_at,
            updated_at: self.updated_at,
            document_date: self.document_date.clone(),
            file_mtime: self.file_mtime,
            version: self.version,
            extract_status: self.extract_status.clone(),
            page_count: self.page_count,
            has_thumbnail: self.has_thumbnail,
            collection_ids,
            tag_ids,
            farm_ids: Vec::new(),
            person_ids: Vec::new(),
            parent_id: self.parent_id,
            parent_title: None,
            child_count: 0,
            email_from: None,
            email_sent_at: None,
            snippet: None,
            score: None,
            read_only: false,
        }
    }
}

/// Dokument, sofern es nicht im Papierkorb liegt
pub async fn get_doc(pool: &SqlitePool, id: i64) -> sqlx::Result<Option<DocRow>> {
    sqlx::query_as::<_, DocRow>(&format!("SELECT {DOC_COLS} FROM active_documents WHERE id = ?"))
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Dokument, auch wenn es im Papierkorb liegt
pub async fn get_doc_any(pool: &SqlitePool, id: i64) -> sqlx::Result<Option<DocRow>> {
    sqlx::query_as::<_, DocRow>(&format!("SELECT {DOC_COLS} FROM documents WHERE id = ?"))
        .bind(id)
        .fetch_optional(pool)
        .await
}

fn push_ids(qb: &mut QueryBuilder<'_, Sqlite>, ids: &[i64]) {
    qb.push("(");
    let mut sep = qb.separated(",");
    for id in ids {
        sep.push_bind(*id);
    }
    sep.push_unseparated(")");
}

/// Lädt Zuordnungen (Sammlungen, Tags) für viele Dokumente auf einmal.
pub async fn memberships(
    pool: &SqlitePool,
    table: &str,
    col: &str,
    ids: &[i64],
) -> sqlx::Result<HashMap<i64, Vec<i64>>> {
    let mut map: HashMap<i64, Vec<i64>> = HashMap::new();
    if ids.is_empty() {
        return Ok(map);
    }
    for chunk in ids.chunks(500) {
        let mut qb = QueryBuilder::<Sqlite>::new(format!(
            "SELECT document_id, {col} FROM {table} WHERE document_id IN "
        ));
        push_ids(&mut qb, chunk);
        let rows: Vec<(i64, i64)> = qb.build_query_as().fetch_all(pool).await?;
        for (d, c) in rows {
            map.entry(d).or_default().push(c);
        }
    }
    Ok(map)
}

/// Lädt Zusammenfassungen in der Reihenfolge der übergebenen IDs (ohne Papierkorb).
pub async fn summaries(pool: &SqlitePool, ids: &[i64]) -> sqlx::Result<Vec<DocumentSummary>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut rows: HashMap<i64, DocRow> = HashMap::with_capacity(ids.len());
    for chunk in ids.chunks(500) {
        let mut qb = QueryBuilder::<Sqlite>::new(format!("SELECT {DOC_COLS} FROM active_documents WHERE id IN "));
        push_ids(&mut qb, chunk);
        for r in qb.build_query_as::<DocRow>().fetch_all(pool).await? {
            rows.insert(r.id, r);
        }
    }
    let mut colls = memberships(pool, "document_collections", "collection_id", ids).await?;
    let mut tags = memberships(pool, "document_tags", "tag_id", ids).await?;
    let mut farm = memberships(pool, "document_farm", "object_id", ids).await?;
    let mut persons = memberships(pool, "document_persons", "person_id", ids).await?;
    // Unterdokumente zählen, Titel der übergeordneten Dokumente
    let mut children: HashMap<i64, i64> = HashMap::new();
    let parents: Vec<i64> = rows.values().filter_map(|r| r.parent_id).collect();
    let mut parent_titles: HashMap<i64, String> = HashMap::new();
    for chunk in ids.chunks(500) {
        let mut qb = QueryBuilder::<Sqlite>::new("SELECT parent_id, COUNT(*) FROM active_documents WHERE parent_id IN ");
        push_ids(&mut qb, chunk);
        qb.push(" GROUP BY parent_id");
        children.extend(qb.build_query_as::<(i64, i64)>().fetch_all(pool).await?);
    }
    for chunk in parents.chunks(500) {
        let mut qb = QueryBuilder::<Sqlite>::new("SELECT id, title FROM documents WHERE id IN ");
        push_ids(&mut qb, chunk);
        parent_titles.extend(qb.build_query_as::<(i64, String)>().fetch_all(pool).await?);
    }
    let mut senders: HashMap<i64, (String, Option<i64>)> = HashMap::new();
    for chunk in ids.chunks(500) {
        let mut qb = QueryBuilder::<Sqlite>::new("SELECT document_id, sender, sent_at FROM emails WHERE document_id IN ");
        push_ids(&mut qb, chunk);
        let rows = qb.build_query_as::<(i64, String, Option<i64>)>().fetch_all(pool).await?;
        senders.extend(rows.into_iter().map(|(id, sender, sent)| (id, (sender, sent))));
    }
    Ok(ids
        .iter()
        .filter_map(|id| {
            rows.get(id).map(|r| {
                let mut s = r.summary(colls.remove(id).unwrap_or_default(), tags.remove(id).unwrap_or_default());
                s.farm_ids = farm.remove(id).unwrap_or_default();
                s.person_ids = persons.remove(id).unwrap_or_default();
                s.child_count = children.get(id).copied().unwrap_or(0);
                s.parent_title = r.parent_id.and_then(|p| parent_titles.get(&p).cloned());
                if let Some((sender, sent)) = senders.remove(id) {
                    s.email_from = Some(sender).filter(|f| !f.is_empty());
                    s.email_sent_at = sent;
                }
                s
            })
        })
        .collect())
}

pub async fn summary(pool: &SqlitePool, id: i64) -> sqlx::Result<Option<DocumentSummary>> {
    Ok(summaries(pool, &[id]).await?.into_iter().next())
}

pub async fn versions(pool: &SqlitePool, id: i64) -> sqlx::Result<Vec<VersionInfo>> {
    let rows: Vec<(i64, String, i64, String, i64)> = sqlx::query_as(
        "SELECT version, original_filename, size, sha256, created_at FROM document_versions \
         WHERE document_id = ? ORDER BY version DESC",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(version, original_filename, size, sha256, created_at)| VersionInfo {
            version,
            original_filename,
            size,
            sha256,
            created_at,
        })
        .collect())
}

pub async fn contents(pool: &SqlitePool, ids: &[i64]) -> sqlx::Result<Vec<(i64, String)>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut qb = QueryBuilder::<Sqlite>::new("SELECT id, content FROM documents WHERE id IN ");
    push_ids(&mut qb, ids);
    qb.build_query_as().fetch_all(pool).await
}

/// Sammlungsbaum: id -> (parent, name)
pub async fn collection_tree(pool: &SqlitePool) -> sqlx::Result<HashMap<i64, (Option<i64>, String)>> {
    let rows: Vec<(i64, Option<i64>, String)> =
        sqlx::query_as("SELECT id, parent_id, name FROM collections").fetch_all(pool).await?;
    Ok(rows.into_iter().map(|(id, p, n)| (id, (p, n))).collect())
}

/// Sammlung inkl. aller Vorfahren
pub fn with_ancestors(tree: &HashMap<i64, (Option<i64>, String)>, ids: &[i64]) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::new();
    for &id in ids {
        let mut cur = Some(id);
        let mut guard = 0;
        while let Some(c) = cur {
            if out.contains(&c) || guard > 64 {
                break;
            }
            out.push(c);
            cur = tree.get(&c).and_then(|(p, _)| *p);
            guard += 1;
        }
    }
    out
}

/// IDs einer Sammlung und aller Untersammlungen
pub fn descendants(tree: &HashMap<i64, (Option<i64>, String)>, root: i64) -> Vec<i64> {
    let mut out = vec![root];
    let mut i = 0;
    while i < out.len() {
        let cur = out[i];
        for (id, (p, _)) in tree {
            if *p == Some(cur) && !out.contains(id) {
                out.push(*id);
            }
        }
        i += 1;
    }
    out
}

/// Baut die Indexeinträge für die angegebenen Dokumente.
pub async fn index_docs(pool: &SqlitePool, ids: &[i64]) -> sqlx::Result<Vec<IndexDoc>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let tree = collection_tree(pool).await?;
    let tag_names: HashMap<i64, String> =
        sqlx::query_as::<_, (i64, String)>("SELECT id, name FROM tags")
            .fetch_all(pool)
            .await?
            .into_iter()
            .collect();
    // Schläge und Tiere: Name und Nummer (Ohrmarke, Feldblock) sind durchsuchbar
    let farm_names: HashMap<i64, Vec<String>> =
        sqlx::query_as::<_, (i64, String, String)>("SELECT id, name, number FROM farm_objects")
            .fetch_all(pool)
            .await?
            .into_iter()
            .map(|(id, name, number)| (id, farm_search_terms(&name, &number)))
            .collect();
    let person_names: HashMap<i64, String> =
        sqlx::query_as::<_, (i64, String)>("SELECT id, name FROM persons").fetch_all(pool).await?.into_iter().collect();
    let mut out = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(200) {
        let mut qb = QueryBuilder::<Sqlite>::new(
            "SELECT id, title, original_filename, description, content, extension, mime, created_at, document_date, \
             parent_id FROM active_documents WHERE id IN ",
        );
        push_ids(&mut qb, chunk);
        #[allow(clippy::type_complexity)]
        let rows: Vec<(i64, String, String, String, String, String, String, i64, Option<String>, Option<i64>)> =
            qb.build_query_as().fetch_all(pool).await?;
        let colls = memberships(pool, "document_collections", "collection_id", chunk).await?;
        let mut parents: Vec<i64> = rows.iter().filter_map(|r| r.9).collect();
        parents.sort_unstable();
        parents.dedup();
        let parent_colls = memberships(pool, "document_collections", "collection_id", &parents).await?;
        let tags = memberships(pool, "document_tags", "tag_id", chunk).await?;
        let farm = memberships(pool, "document_farm", "object_id", chunk).await?;
        let persons = memberships(pool, "document_persons", "person_id", chunk).await?;
        for (id, title, filename, description, content, ext, mime, created, date, parent) in rows {
            let parent_direct = parent.and_then(|p| parent_colls.get(&p).cloned()).unwrap_or_default();
            let direct = colls.get(&id).cloned().unwrap_or_default();
            let all = with_ancestors(&tree, &direct);
            let tag_ids = tags.get(&id).cloned().unwrap_or_default();
            let farm_ids = farm.get(&id).cloned().unwrap_or_default();
            let person_ids = persons.get(&id).cloned().unwrap_or_default();
            out.push(IndexDoc {
                id,
                title,
                filename,
                description,
                content,
                collection_names: all.iter().filter_map(|c| tree.get(c).map(|(_, n)| n.clone())).collect(),
                collection_ids: all,
                direct_collection_ids: direct,
                tag_names: tag_ids.iter().filter_map(|t| tag_names.get(t).cloned()).collect(),
                tag_ids,
                farm_names: farm_ids.iter().filter_map(|o| farm_names.get(o)).flatten().cloned().collect(),
                farm_ids,
                person_names: person_ids.iter().filter_map(|p| person_names.get(p).cloned()).collect(),
                person_ids,
                kind: shared::kind_for(&ext, &mime).to_string(),
                created,
                date: date.as_deref().and_then(util::date_to_ts).unwrap_or(created),
                is_child: parent.is_some(),
                parent_collection_ids: with_ancestors(&tree, &parent_direct),
                parent_direct_collection_ids: parent_direct,
            });
        }
    }
    Ok(out)
}

/// Suchbegriffe für einen Schlag bzw. ein Tier: Name, Nummer und die Nummer
/// ohne Leerzeichen (Ohrmarke „DE 01 234 56789“ auch als „DE0123456789“)
fn farm_search_terms(name: &str, number: &str) -> Vec<String> {
    let mut out = vec![name.to_string()];
    let number = number.trim();
    if !number.is_empty() {
        out.push(number.to_string());
        let compact: String = number.chars().filter(|c| !c.is_whitespace()).collect();
        if compact != number {
            out.push(compact);
        }
    }
    out
}

pub async fn docs_with_farm_object(pool: &SqlitePool, object: i64) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar("SELECT df.document_id FROM document_farm df JOIN active_documents d ON d.id = df.document_id WHERE df.object_id = ?")
        .bind(object)
        .fetch_all(pool)
        .await
}

pub async fn docs_with_person(pool: &SqlitePool, person: i64) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar("SELECT x.document_id FROM document_persons x JOIN active_documents d ON d.id = x.document_id WHERE x.person_id = ?")
        .bind(person)
        .fetch_all(pool)
        .await
}

pub async fn all_doc_ids(pool: &SqlitePool) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar("SELECT id FROM active_documents").fetch_all(pool).await
}

pub async fn docs_in_collections(pool: &SqlitePool, coll_ids: &[i64]) -> sqlx::Result<Vec<i64>> {
    if coll_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut qb = QueryBuilder::<Sqlite>::new(
        "SELECT DISTINCT dc.document_id FROM document_collections dc JOIN active_documents d ON d.id = dc.document_id \
         WHERE dc.collection_id IN ",
    );
    push_ids(&mut qb, coll_ids);
    qb.build_query_scalar().fetch_all(pool).await
}

pub async fn docs_with_tag(pool: &SqlitePool, tag: i64) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar("SELECT dt.document_id FROM document_tags dt JOIN active_documents d ON d.id = dt.document_id WHERE dt.tag_id = ?")
        .bind(tag)
        .fetch_all(pool)
        .await
}

/// Ältestes Dokument (nicht im Papierkorb), das diese Datei in irgendeiner Version enthält
pub const DOC_WITH_SHA: &str = "SELECT v.document_id FROM document_versions v \
    JOIN active_documents d ON d.id = v.document_id WHERE v.sha256 = ? ORDER BY v.id LIMIT 1";

/// Wird ein Datei-Hash noch von irgendeiner Version referenziert (auch im Papierkorb)?
pub async fn sha_in_use(pool: &SqlitePool, sha: &str) -> sqlx::Result<bool> {
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM document_versions WHERE sha256 = ?")
        .bind(sha)
        .fetch_one(pool)
        .await?;
    Ok(n > 0)
}

/// Alle Unterdokumente (beliebig tief) der angegebenen Dokumente, ohne diese selbst
pub async fn descendants_of(pool: &SqlitePool, ids: &[i64]) -> sqlx::Result<Vec<i64>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut qb = QueryBuilder::<Sqlite>::new(
        "WITH RECURSIVE d(id) AS (SELECT id FROM active_documents WHERE parent_id IN ",
    );
    push_ids(&mut qb, ids);
    qb.push(" UNION SELECT x.id FROM active_documents x JOIN d ON x.parent_id = d.id) SELECT id FROM d");
    let mut out: Vec<i64> = qb.build_query_scalar().fetch_all(pool).await?;
    out.retain(|i| !ids.contains(i));
    out.sort_unstable();
    out.dedup();
    Ok(out)
}
