// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Verlauf: wer wann was geändert hat (Tabelle `changes`).
//!
//! Vor einer Änderung [`take`], nach dem Speichern [`Snapshot::record`]: Eingetragen
//! wird, was sich unterscheidet. Für Neues und Ereignisse ohne Feld gibt es [`event`].
//! Wer handelt, setzt [`act_as`] um die ganze Anfrage; ohne ist es Büro selbst.
//!
//! - Private Aufgabenlisten werden nie aufgezeichnet.
//! - Von Notizen, Teilschritten, Passwörtern, PINs und Kontaktdaten steht nur da, dass sie geändert wurden.
//! - Misslingt ein Eintrag, bleibt die Änderung selbst gültig (Warnung im Protokoll).

use std::collections::{BTreeMap, HashMap};
use std::future::Future;

use shared::Change;
use sqlx::SqlitePool;

use crate::auth::CurrentUser;
use crate::util::now;

tokio::task_local! {
    static ACTOR: String;
}

pub async fn act_as<F: Future>(actor: impl Into<String>, f: F) -> F::Output {
    ACTOR.scope(actor.into(), f).await
}

pub fn user_name(u: &CurrentUser) -> String {
    if u.id == 0 { "Hauptanmeldung".into() } else { u.name.clone() }
}

pub fn actor() -> String {
    ACTOR.try_with(Clone::clone).unwrap_or_else(|_| "Büro (automatisch)".into())
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Document,
    Collection,
    Tag,
    Farm,
    Person,
    Todo,
    TodoList,
    User,
    WorkTime,
    Project,
    Contract,
    /// Bankzugang
    Bank,
}

/// Felder, deren Inhalt nicht in den Verlauf kommt
const SECRET: [&str; 7] = ["note", "steps", "password", "email", "phone", "address", "attributes"];

/// Längere Namen kürzen
const MAX_LEN: usize = 300;

impl Kind {
    pub fn code(self) -> &'static str {
        match self {
            Kind::Document => "document",
            Kind::Collection => "collection",
            Kind::Tag => "tag",
            Kind::Farm => "farm",
            Kind::Person => "person",
            Kind::Todo => "todo",
            Kind::TodoList => "todo_list",
            Kind::User => "user",
            Kind::WorkTime => "work_time",
            Kind::Project => "project",
            Kind::Contract => "contract",
            Kind::Bank => "bank",
        }
    }

    fn table(self) -> &'static str {
        match self {
            Kind::Document => "documents",
            Kind::Collection => "collections",
            Kind::Tag => "tags",
            Kind::Farm => "farm_objects",
            Kind::Person => "persons",
            Kind::Todo => "todos",
            Kind::TodoList => "todo_lists",
            Kind::User => "users",
            Kind::WorkTime => "work_times",
            Kind::Project => "projects",
            Kind::Contract => "contracts",
            Kind::Bank => "bank_connections",
        }
    }

    /// Nummer und Name der aufzuzeichnenden Objekte; `ids` ist die Auswahl
    fn titles(self) -> &'static str {
        match self {
            Kind::Document => "SELECT id, title FROM documents WHERE id IN ids",
            Kind::Collection => "SELECT id, name FROM collections WHERE id IN ids",
            Kind::Tag => "SELECT id, name FROM tags WHERE id IN ids",
            Kind::Farm => "SELECT id, trim(name || ' ' || number) FROM farm_objects WHERE id IN ids",
            Kind::Person => "SELECT id, name FROM persons WHERE id IN ids",
            Kind::Todo => "SELECT t.id, t.title FROM todos t JOIN todo_lists l ON l.id = t.list_id WHERE l.private_to IS NULL AND t.id IN ids",
            Kind::TodoList => "SELECT id, name FROM todo_lists WHERE private_to IS NULL AND id IN ids",
            Kind::User => "SELECT id, name FROM users WHERE id IN ids",
            Kind::WorkTime => {
                "SELECT w.id, COALESCE(u.name, w.user_name, 'Hauptanmeldung') || ', ' || strftime('%d.%m.%Y', w.date) \
                 FROM work_times w LEFT JOIN users u ON u.id = w.user_id WHERE w.id IN ids"
            }
            Kind::Project => "SELECT id, name FROM projects WHERE id IN ids",
            Kind::Contract => "SELECT id, name FROM contracts WHERE id IN ids",
            Kind::Bank => "SELECT id, name FROM bank_connections WHERE id IN ids",
        }
    }

    /// Objekt, Feld, Bezug, Wert. Kein Eintrag = leer; Schalter haben den Wert ''.
    fn fields(self) -> &'static str {
        match self {
            Kind::Document => {
                "SELECT id, 'title', NULL, title FROM documents WHERE id IN ids \
                 UNION ALL SELECT id, 'note', NULL, description FROM documents WHERE id IN ids AND IFNULL(description, '') <> '' \
                 UNION ALL SELECT id, 'date', NULL, document_date FROM documents WHERE id IN ids AND IFNULL(document_date, '') <> '' \
                 UNION ALL SELECT d.id, 'parent', p.id, p.title FROM documents d JOIN documents p ON p.id = d.parent_id WHERE d.id IN ids \
                 UNION ALL SELECT l.a_id, 'related', d.id, d.title FROM document_links l JOIN documents d ON d.id = l.b_id WHERE l.a_id IN ids \
                 UNION ALL SELECT l.b_id, 'related', d.id, d.title FROM document_links l JOIN documents d ON d.id = l.a_id WHERE l.b_id IN ids \
                 UNION ALL SELECT x.document_id, 'collection', c.id, c.name FROM document_collections x JOIN collections c ON c.id = x.collection_id WHERE x.document_id IN ids \
                 UNION ALL SELECT x.document_id, 'tag', t.id, t.name FROM document_tags x JOIN tags t ON t.id = x.tag_id WHERE x.document_id IN ids \
                 UNION ALL SELECT x.document_id, 'farm', o.id, trim(o.name || ' ' || o.number) FROM document_farm x JOIN farm_objects o ON o.id = x.object_id WHERE x.document_id IN ids \
                 UNION ALL SELECT x.document_id, 'person', p.id, p.name FROM document_persons x JOIN persons p ON p.id = x.person_id WHERE x.document_id IN ids \
                 UNION ALL SELECT document_id, 'share', id, '' FROM shares WHERE document_id IN ids"
            }
            Kind::Collection => {
                "SELECT id, 'name', NULL, name FROM collections WHERE id IN ids \
                 UNION ALL SELECT c.id, 'in', p.id, p.name FROM collections c JOIN collections p ON p.id = c.parent_id WHERE c.id IN ids \
                 UNION ALL SELECT id, 'locked', NULL, '' FROM collections WHERE id IN ids AND ai_locked \
                 UNION ALL SELECT collection_id, 'share', id, '' FROM shares WHERE collection_id IN ids"
            }
            Kind::Tag => "SELECT id, 'name', NULL, name FROM tags WHERE id IN ids",
            Kind::Farm => {
                "SELECT id, 'name', NULL, name FROM farm_objects WHERE id IN ids AND name <> '' \
                 UNION ALL SELECT id, 'number', NULL, number FROM farm_objects WHERE id IN ids AND number <> '' \
                 UNION ALL SELECT id, 'area', NULL, replace(CAST(area AS TEXT), '.', ',') || ' ha' FROM farm_objects WHERE id IN ids AND area IS NOT NULL \
                 UNION ALL SELECT id, 'crop', NULL, crop FROM farm_objects WHERE id IN ids AND crop <> '' \
                 UNION ALL SELECT id, 'species', NULL, species FROM farm_objects WHERE id IN ids AND species <> '' \
                 UNION ALL SELECT id, 'sex', NULL, sex FROM farm_objects WHERE id IN ids AND sex <> '' \
                 UNION ALL SELECT id, 'birth_date', NULL, birth_date FROM farm_objects WHERE id IN ids AND IFNULL(birth_date, '') <> '' \
                 UNION ALL SELECT id, 'note', NULL, note FROM farm_objects WHERE id IN ids AND note <> '' \
                 UNION ALL SELECT id, 'archived', NULL, '' FROM farm_objects WHERE id IN ids AND archived"
            }
            // Verknüpfte Dokumente stehen im Verlauf der Dokumente
            Kind::Person => {
                "SELECT id, 'name', NULL, name FROM persons WHERE id IN ids \
                 UNION ALL SELECT id, 'birth_date', NULL, birth_date FROM persons WHERE id IN ids AND birth_date IS NOT NULL \
                 UNION ALL SELECT id, 'email', NULL, email FROM persons WHERE id IN ids AND email <> '' \
                 UNION ALL SELECT id, 'phone', NULL, phone FROM persons WHERE id IN ids AND phone <> '' \
                 UNION ALL SELECT id, 'address', NULL, address FROM persons WHERE id IN ids AND address <> '' \
                 UNION ALL SELECT id, 'note', NULL, note FROM persons WHERE id IN ids AND note <> '' \
                 UNION ALL SELECT id, 'attributes', NULL, attributes FROM persons WHERE id IN ids AND attributes <> '[]' \
                 UNION ALL SELECT p.id, 'user', NULL, u.name FROM persons p JOIN users u ON u.id = p.user_id WHERE p.id IN ids \
                 UNION ALL SELECT id, 'user', NULL, 'Hauptanmeldung' FROM persons WHERE id IN ids AND for_main \
                 UNION ALL SELECT x.person_id, 'contract', c.id, c.name FROM contract_persons x JOIN contracts c ON c.id = x.contract_id WHERE x.person_id IN ids \
                 UNION ALL SELECT x.person_id, 'account', a.id, COALESCE(NULLIF(a.name, ''), a.iban) FROM account_persons x JOIN bank_accounts a ON a.id = x.account_id WHERE x.person_id IN ids"
            }
            Kind::Todo => {
                "SELECT id, 'title', NULL, title FROM todos WHERE id IN ids \
                 UNION ALL SELECT id, 'note', NULL, note FROM todos WHERE id IN ids AND note <> '' \
                 UNION ALL SELECT id, 'due', NULL, due FROM todos WHERE id IN ids AND due IS NOT NULL \
                 UNION ALL SELECT id, 'remind', NULL, remind FROM todos WHERE id IN ids AND remind IS NOT NULL \
                 UNION ALL SELECT id, 'repeat', NULL, repeat FROM todos WHERE id IN ids AND repeat IS NOT NULL \
                 UNION ALL SELECT id, 'starred', NULL, '' FROM todos WHERE id IN ids AND starred \
                 UNION ALL SELECT id, 'done', NULL, '' FROM todos WHERE id IN ids AND done_at IS NOT NULL \
                 UNION ALL SELECT t.id, 'list', NULL, l.name FROM todos t JOIN todo_lists l ON l.id = t.list_id WHERE t.id IN ids \
                 UNION ALL SELECT t.id, 'column', NULL, IFNULL((SELECT name FROM todo_columns WHERE id = t.column_id), \
                     (SELECT name FROM todo_columns WHERE list_id = t.list_id ORDER BY position, id LIMIT 1)) FROM todos t WHERE t.id IN ids \
                 UNION ALL SELECT t.id, 'assignee', NULL, u.name FROM todos t JOIN users u ON u.id = t.assignee_id WHERE t.id IN ids \
                 UNION ALL SELECT id, 'assignee', NULL, 'Hauptanmeldung' FROM todos WHERE id IN ids AND for_main \
                 UNION ALL SELECT todo_id, 'steps', NULL, group_concat(done || title, char(10)) FROM \
                     (SELECT * FROM todo_steps WHERE todo_id IN ids ORDER BY todo_id, position) GROUP BY todo_id \
                 UNION ALL SELECT x.todo_id, 'document', d.id, d.title FROM todo_documents x JOIN documents d ON d.id = x.document_id WHERE x.todo_id IN ids \
                 UNION ALL SELECT x.todo_id, 'farm', o.id, trim(o.name || ' ' || o.number) FROM todo_farm x JOIN farm_objects o ON o.id = x.object_id WHERE x.todo_id IN ids"
            }
            Kind::TodoList => {
                "SELECT id, 'name', NULL, name FROM todo_lists WHERE id IN ids \
                 UNION ALL SELECT id, 'group', NULL, folder FROM todo_lists WHERE id IN ids AND folder <> ''"
            }
            Kind::User => {
                "SELECT id, 'name', NULL, name FROM users WHERE id IN ids \
                 UNION ALL SELECT id, 'password', NULL, password_hash FROM users WHERE id IN ids \
                 UNION ALL SELECT id, 'admin', NULL, '' FROM users WHERE id IN ids AND admin \
                 UNION ALL SELECT id, 'blocked', NULL, '' FROM users WHERE id IN ids AND NOT active \
                 UNION ALL SELECT id, 'scoped', NULL, '' FROM users WHERE id IN ids AND scoped \
                 UNION ALL SELECT x.user_id, 'collection', c.id, c.name || CASE WHEN x.can_write THEN ' (bearbeiten)' ELSE ' (nur lesen)' END \
                     FROM user_collections x JOIN collections c ON c.id = x.collection_id WHERE x.user_id IN ids"
            }
            Kind::WorkTime => {
                "SELECT id, 'date', NULL, date FROM work_times WHERE id IN ids \
                 UNION ALL SELECT id, 'start', NULL, printf('%02d:%02d', start_min / 60, start_min % 60) FROM work_times WHERE id IN ids \
                 UNION ALL SELECT id, 'end', NULL, printf('%02d:%02d', end_min / 60 % 24, end_min % 60) FROM work_times WHERE id IN ids AND end_min IS NOT NULL \
                 UNION ALL SELECT id, 'pause', NULL, pause_min || ' min' FROM work_times WHERE id IN ids AND pause_min > 0 \
                 UNION ALL SELECT w.id, 'project', NULL, p.name FROM work_times w JOIN projects p ON p.id = w.project_id WHERE w.id IN ids \
                 UNION ALL SELECT id, 'note', NULL, note FROM work_times WHERE id IN ids AND note <> ''"
            }
            Kind::Project => {
                "SELECT id, 'name', NULL, name FROM projects WHERE id IN ids \
                 UNION ALL SELECT id, 'archived', NULL, '' FROM projects WHERE id IN ids AND archived"
            }
            // Zugeordnete Personen stehen im Verlauf der Personen
            Kind::Contract => {
                "SELECT id, 'name', NULL, name FROM contracts WHERE id IN ids \
                 UNION ALL SELECT id, 'partner', NULL, partner FROM contracts WHERE id IN ids AND partner <> '' \
                 UNION ALL SELECT id, 'number', NULL, number FROM contracts WHERE id IN ids AND number <> '' \
                 UNION ALL SELECT id, 'start_date', NULL, start_date FROM contracts WHERE id IN ids AND start_date IS NOT NULL \
                 UNION ALL SELECT id, 'end_date', NULL, end_date FROM contracts WHERE id IN ids AND end_date IS NOT NULL \
                 UNION ALL SELECT id, 'cancel_by', NULL, cancel_by FROM contracts WHERE id IN ids AND cancel_by IS NOT NULL \
                 UNION ALL SELECT id, 'amount', NULL, CAST(amount AS TEXT) FROM contracts WHERE id IN ids AND amount IS NOT NULL \
                 UNION ALL SELECT id, 'months', NULL, CAST(months AS TEXT) FROM contracts WHERE id IN ids \
                 UNION ALL SELECT id, 'note', NULL, note FROM contracts WHERE id IN ids AND note <> '' \
                 UNION ALL SELECT contract_id, 'rule', id, COALESCE(NULLIF(mandate, ''), NULLIF(creditor, ''), NULLIF(iban, ''), name) \
                     FROM contract_rules WHERE contract_id IN ids \
                 UNION ALL SELECT x.contract_id, 'document', d.id, d.title FROM contract_documents x JOIN documents d ON d.id = x.document_id WHERE x.contract_id IN ids"
            }
            // Anmeldename und PIN liegen nicht in der Datenbank, siehe `api/bank.rs`
            Kind::Bank => {
                "SELECT id, 'name', NULL, name FROM bank_connections WHERE id IN ids \
                 UNION ALL SELECT id, 'auto', NULL, '' FROM bank_connections WHERE id IN ids AND auto"
            }
        }
    }
}

type Fields = BTreeMap<(String, Option<i64>), String>;

/// Stand einiger Objekte vor einer Änderung
pub struct Snapshot {
    kind: Kind,
    ids: Vec<i64>,
    /// `None`: Lesen misslungen
    state: Option<HashMap<i64, (String, Fields)>>,
}

struct Row {
    object: i64,
    title: String,
    field: String,
    reference: Option<i64>,
    old: Option<String>,
    new: Option<String>,
}

fn with_ids(sql: &str) -> String {
    format!("WITH ids(id) AS (SELECT value FROM json_each(?)) {sql}")
}

fn json_ids(ids: &[i64]) -> String {
    serde_json::to_string(ids).unwrap_or_else(|_| "[]".into())
}

async fn titles(pool: &SqlitePool, kind: Kind, ids: &[i64]) -> sqlx::Result<Vec<(i64, String)>> {
    sqlx::query_as(&with_ids(kind.titles())).bind(json_ids(ids)).fetch_all(pool).await
}

async fn read(pool: &SqlitePool, kind: Kind, ids: &[i64]) -> sqlx::Result<HashMap<i64, (String, Fields)>> {
    let mut out: HashMap<i64, (String, Fields)> =
        titles(pool, kind, ids).await?.into_iter().map(|(id, title)| (id, (title, Fields::new()))).collect();
    let rows: Vec<(i64, String, Option<i64>, Option<String>)> =
        sqlx::query_as(&with_ids(kind.fields())).bind(json_ids(ids)).fetch_all(pool).await?;
    for (id, field, reference, value) in rows {
        if let (Some(o), Some(value)) = (out.get_mut(&id), value) {
            o.1.insert((field, reference), value);
        }
    }
    Ok(out)
}

/// Stand vor der Änderung festhalten
pub async fn take(pool: &SqlitePool, kind: Kind, ids: &[i64]) -> Snapshot {
    let state = if ids.is_empty() { Ok(HashMap::new()) } else { read(pool, kind, ids).await };
    let state = state.inspect_err(|e| tracing::warn!("Verlauf nicht gelesen: {e}")).ok();
    Snapshot { kind, ids: ids.to_vec(), state }
}

impl Snapshot {
    /// Unterschiede zum jetzigen Stand eintragen
    pub async fn record(self, pool: &SqlitePool) {
        if self.ids.is_empty() || self.state.is_none() {
            return;
        }
        if let Err(e) = self.try_record(pool).await {
            tracing::warn!("Verlauf nicht gespeichert: {e}");
        }
    }

    async fn try_record(self, pool: &SqlitePool) -> sqlx::Result<()> {
        let mut before = self.state.unwrap_or_default();
        let mut after = read(pool, self.kind, &self.ids).await?;
        let mut rows = Vec::new();
        for id in self.ids {
            let (title, old, new) = match (before.remove(&id), after.remove(&id)) {
                (Some((title, old)), Some((_, new))) => (title, old, new),
                // Nicht mehr gemeinsam (private Liste) oder gelöscht
                (Some((title, _)), None) => {
                    let there: Option<i64> =
                        sqlx::query_scalar(&format!("SELECT id FROM {} WHERE id = ?", self.kind.table())).bind(id).fetch_optional(pool).await?;
                    let field = if there.is_some() { "private" } else { "deleted" };
                    rows.push(Row { object: id, title, field: field.into(), reference: None, old: None, new: None });
                    continue;
                }
                (None, Some((title, _))) => {
                    rows.push(Row { object: id, title, field: "shared".into(), reference: None, old: None, new: None });
                    continue;
                }
                (None, None) => continue,
            };
            // Beim Abhaken geht die Wiederholung auf die nächste Aufgabe über
            let done = ("done".to_string(), None);
            let ticked = old.contains_key(&done) != new.contains_key(&done);
            let mut keys: Vec<_> = old.keys().chain(new.keys()).collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                let (o, n) = (old.get(key), new.get(key));
                if o == n || ticked && key.0 == "repeat" {
                    continue;
                }
                let secret = SECRET.contains(&key.0.as_str());
                rows.push(Row {
                    object: id,
                    title: title.clone(),
                    field: key.0.clone(),
                    reference: key.1,
                    old: o.filter(|_| !secret).cloned(),
                    new: n.filter(|_| !secret).cloned(),
                });
            }
        }
        insert(pool, self.kind, rows).await
    }
}

/// Ein Ereignis eintragen, z. B. `created` nach dem Anlegen
pub async fn event(pool: &SqlitePool, kind: Kind, ids: &[i64], field: &str, new: Option<&str>) {
    if ids.is_empty() {
        return;
    }
    let result = async {
        let rows = titles(pool, kind, ids)
            .await?
            .into_iter()
            .map(|(object, title)| Row { object, title, field: field.into(), reference: None, old: None, new: new.map(Into::into) })
            .collect();
        insert(pool, kind, rows).await
    };
    if let Err(e) = result.await {
        tracing::warn!("Verlauf nicht gespeichert: {e}");
    }
}

async fn insert(pool: &SqlitePool, kind: Kind, rows: Vec<Row>) -> sqlx::Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let (at, actor) = (now(), actor());
    let short = |s: String| if s.chars().count() > MAX_LEN { s.chars().take(MAX_LEN).chain(['…']).collect() } else { s };
    let mut tx = pool.begin().await?;
    for r in rows {
        sqlx::query("INSERT INTO changes (at, actor, kind, object_id, title, field, ref_id, old, new) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(at)
            .bind(&actor)
            .bind(kind.code())
            .bind(r.object)
            .bind(short(r.title))
            .bind(r.field)
            .bind(r.reference)
            .bind(r.old.map(short))
            .bind(r.new.map(short))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

type ChangeRow = (i64, i64, String, String, i64, String, String, Option<i64>, Option<String>, Option<String>);

const COLUMNS: &str = "id, at, actor, kind, object_id, title, field, ref_id, old, new";

fn change((id, at, actor, kind, object_id, title, field, ref_id, old, new): ChangeRow) -> Change {
    Change { id, at, actor, kind, object_id, title, field, ref_id, old, new }
}

/// Verlauf eines Objekts, neueste zuerst
pub async fn of(pool: &SqlitePool, kind: Kind, id: i64) -> sqlx::Result<Vec<Change>> {
    let rows: Vec<ChangeRow> =
        sqlx::query_as(&format!("SELECT {COLUMNS} FROM changes WHERE kind = ? AND object_id = ? ORDER BY id DESC LIMIT 500"))
            .bind(kind.code())
            .bind(id)
            .fetch_all(pool)
            .await?;
    Ok(rows.into_iter().map(change).collect())
}

pub struct Filter {
    /// Nur ältere als dieser Eintrag; 0 = ab dem neuesten
    pub before: i64,
    /// Leer = alle
    pub actor: String,
    /// Kürzel wie [`Kind::code`], leer = alle
    pub kind: String,
    pub query: String,
}

/// Alle Änderungen, neueste zuerst
pub async fn search(pool: &SqlitePool, f: &Filter, limit: i64) -> sqlx::Result<Vec<Change>> {
    let like = format!("%{}%", f.query.trim().replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let rows: Vec<ChangeRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM changes WHERE (?1 = 0 OR id < ?1) AND (?2 = '' OR actor = ?2) \
         AND (?3 = '' OR kind = ?3 OR ?3 = 'todo' AND kind = 'todo_list') \
         AND (?4 = '%%' OR title LIKE ?4 ESCAPE '\\' OR old LIKE ?4 ESCAPE '\\' OR new LIKE ?4 ESCAPE '\\') ORDER BY id DESC LIMIT ?5"
    ))
    .bind(f.before)
    .bind(&f.actor)
    .bind(&f.kind)
    .bind(like)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(change).collect())
}

pub async fn actors(pool: &SqlitePool) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT DISTINCT actor FROM changes ORDER BY actor COLLATE NOCASE").fetch_all(pool).await
}
