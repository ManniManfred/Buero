// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Vorschläge, in welche Sammlung ein Dokument im Eingang gehört und zu welchem
//! Vertrag und welchen Personen ein beliebiges Dokument.
//!
//! Sammlungen: Gelernt wird aus dem, was schon einsortiert ist, alles auf dem eigenen Server:
//! 1. Steht die Nummer eines Vertrags im Text und liegen dessen Dokumente
//!    (mindestens zwei) fast alle in einer Sammlung, zählt das.
//! 2. Sonst stimmen die ähnlichsten einsortierten Dokumente ab, gewichtet nach
//!    Ähnlichkeit; gleicher Absender zählt mehr.
//!
//! Vertrag: Genau eine Vertragsnummer steht im Text. Personen: Der volle Name steht
//! im Text, sonst sind die ähnlichsten Dokumente fast alle derselben Person zugeordnet.
//!
//! Vorschläge entstehen bei der Abfrage neu und sind deshalb immer auf dem Stand
//! der Ablage. Ohne klares Ergebnis gibt es keinen.

use std::collections::{HashMap, HashSet};

use shared::{LinkSuggestion, Suggestion, SuggestionCheck, SuggestionCheckRow, SuggestionDocument, SuggestionGroup, SuggestionScan};

use crate::api::contracts::{has_number, lower_chars};
use crate::autotitle::sender_of;
use crate::state::AppState;
use crate::{db, util};

/// So viele ähnliche Dokumente stimmen ab
const NEIGHBOURS: usize = 10;
/// Unähnlichere zählen nicht
const MIN_SIMILARITY: f32 = 0.12;
/// Ein einzelnes Dokument genügt nur bei dieser Ähnlichkeit
const ALONE: f32 = 0.4;
/// Nötiger Anteil der Stimmen für eine Sammlung bzw. einen Tag
const MIN_SHARE: f32 = 0.6;
const MIN_TAG_SHARE: f32 = 0.75;
const MIN_PERSON_SHARE: f32 = 0.75;
/// Nötiger Anteil der Dokumente eines Vertrags
const MIN_CONTRACT_SHARE: f32 = 0.8;
const SAME_SENDER: f32 = 2.0;
/// Verglichen wird nur der Anfang langer Texte
const HEAD: i64 = 8000;
/// Höchstens so viele Dokumente prüft [`check`]
const CHECK_LIMIT: i64 = 500;

#[derive(sqlx::FromRow)]
struct Doc {
    id: i64,
    title: String,
    extension: String,
    document_date: Option<String>,
    created_at: i64,
    head: String,
}

impl Doc {
    fn year(&self) -> i64 {
        let date = self.document_date.clone().unwrap_or_else(|| util::fmt_date(self.created_at));
        date.get(..4).and_then(|y| y.parse().ok()).unwrap_or(0)
    }
}

struct Contract {
    id: i64,
    name: String,
    number: String,
}

struct Person {
    id: i64,
    name: String,
}

/// Was für alle Dokumente gleich ist
struct Shelf {
    /// Pfad jeder Sammlung in Kleinschreibung
    paths: HashMap<i64, String>,
    by_path: HashMap<String, i64>,
    contracts: Vec<Contract>,
    persons: Vec<Person>,
}

/// Ein Dokument, das mit abstimmt
struct Voter {
    doc: Doc,
    weight: f32,
    similarity: f32,
    collections: Vec<i64>,
    tags: Vec<i64>,
    persons: Vec<i64>,
}

/// Gewicht und Zahl der Stimmen
type Votes = Vec<(i64, f32, usize)>;

/// Letzte Jahreszahl (1900–2099) im Text
fn year_in(s: &str) -> Option<i64> {
    s.split(|c: char| !c.is_ascii_digit()).filter(|d| d.len() == 4).filter_map(|d| d.parse().ok()).rfind(|y| (1900..2100).contains(y))
}

/// Wörter in einheitlicher Schreibweise: klein, Umlaute ausgeschrieben
fn words(s: &str) -> Vec<String> {
    let s = s.to_lowercase().replace('ä', "ae").replace('ö', "oe").replace('ü', "ue").replace('ß', "ss");
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// Wo der Name im Text (als [`words`]) zuerst steht: vollständig, ohne weitere
/// Vornamen oder mit dem Nachnamen voran. Ein einzelnes Wort genügt nicht.
fn name_position(text: &[String], name: &str) -> Option<usize> {
    let name = words(name);
    let (first, last) = (name.first()?, name.last()?);
    if name.len() < 2 {
        return None;
    }
    let short = [first.clone(), last.clone()];
    let mut turned = vec![last.clone()];
    turned.extend_from_slice(&name[..name.len() - 1]);
    let turned_short = [last.clone(), first.clone()];
    [&name[..], &short, &turned, &turned_short].iter().filter_map(|n| text.windows(n.len()).position(|w| w == *n)).min()
}

impl Shelf {
    /// `contracts`: Verträge einbeziehen (ihre Namen dürfen nur Verwalter sehen)
    async fn load(st: &AppState, contracts: bool) -> sqlx::Result<Self> {
        let tree = db::collection_tree(&st.pool).await?;
        let paths: HashMap<i64, String> = tree
            .keys()
            .map(|&id| {
                let mut names: Vec<String> =
                    db::with_ancestors(&tree, &[id]).iter().filter_map(|c| tree.get(c)).map(|(_, n)| n.to_lowercase()).collect();
                names.reverse();
                (id, names.join("\u{1f}"))
            })
            .collect();
        let by_path = paths.iter().map(|(id, p)| (p.clone(), *id)).collect();
        let contracts = if contracts {
            sqlx::query_as::<_, (i64, String, String)>("SELECT id, name, number FROM contracts WHERE number <> ''")
                .fetch_all(&st.pool)
                .await?
                .into_iter()
                .map(|(id, name, number)| Contract { id, name, number })
                .collect()
        } else {
            Vec::new()
        };
        let persons = sqlx::query_as::<_, (i64, String)>("SELECT id, name FROM persons ORDER BY name")
            .fetch_all(&st.pool)
            .await?
            .into_iter()
            .map(|(id, name)| Person { id, name })
            .collect();
        Ok(Shelf { paths, by_path, contracts, persons })
    }

    /// Der einzige Vertrag, dessen Nummer im Text steht
    fn contract(&self, doc: &Doc) -> Option<&Contract> {
        if self.contracts.is_empty() {
            return None;
        }
        let text = lower_chars(&doc.head);
        let mut found = self.contracts.iter().filter(|c| has_number(&text, &c.number));
        found.next().filter(|_| found.next().is_none())
    }

    /// Sammlungen je Jahr („Rechnungen / 2025“): die für das neue Dokument
    /// entsprechende. Abstand zwischen Dokument und Sammlung bleibt dabei gleich
    /// (Steuer 2025 mit Belegen aus 2026). `None`: gibt es nicht.
    fn for_year(&self, collection: i64, from: i64, to: i64) -> Option<i64> {
        let path = self.paths.get(&collection)?;
        let Some(year) = year_in(path).filter(|_| from != to) else { return Some(collection) };
        self.by_path.get(&path.replace(&year.to_string(), &(year + to - from).to_string())).copied()
    }

    /// Stimmen je Sammlung, meiste zuerst, als Anteil an allen
    fn count(&self, doc: &Doc, voters: &[Voter]) -> Votes {
        let year = doc.year();
        share(voters, |v| v.collections.iter().filter_map(|c| self.for_year(*c, v.doc.year(), year)).collect())
    }
}

fn share(voters: &[Voter], of: impl Fn(&Voter) -> HashSet<i64>) -> Votes {
    let total: f32 = voters.iter().map(|v| v.weight).sum();
    let mut sums: HashMap<i64, (f32, usize)> = HashMap::new();
    for v in voters {
        for c in of(v) {
            let e = sums.entry(c).or_default();
            e.0 += v.weight / total;
            e.1 += 1;
        }
    }
    let mut out: Votes = sums.into_iter().map(|(c, (w, n))| (c, w, n)).collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

const COLS: &str = "id, title, extension, document_date, created_at";

async fn docs(st: &AppState, ids: &[i64]) -> sqlx::Result<Vec<Doc>> {
    let ids = serde_json::to_string(ids).unwrap_or_default();
    sqlx::query_as(&format!(
        "SELECT {COLS}, substr(content, 1, {HEAD}) AS head FROM active_documents WHERE id IN (SELECT value FROM json_each(?))"
    ))
    .bind(ids)
    .fetch_all(&st.pool)
    .await
}

/// Dokumente mit Gewicht samt ihren Sammlungen und Tags; ohne Sammlung stimmt keins mit
async fn voters(st: &AppState, weights: &HashMap<i64, f32>) -> sqlx::Result<Vec<Voter>> {
    let ids: Vec<i64> = weights.keys().copied().collect();
    let mut colls = db::memberships(&st.pool, "document_collections", "collection_id", &ids).await?;
    let mut tags = db::memberships(&st.pool, "document_tags", "tag_id", &ids).await?;
    // Sagt nichts über den Inhalt: Ähnliches muss nicht gescannt sein
    let scan: Option<i64> = sqlx::query_scalar("SELECT id FROM tags WHERE name = ? COLLATE NOCASE")
        .bind(&st.config.scan_tag)
        .fetch_optional(&st.pool)
        .await?;
    tags.values_mut().for_each(|t| t.retain(|t| Some(*t) != scan));
    let mut persons = db::memberships(&st.pool, "document_persons", "person_id", &ids).await?;
    Ok(docs(st, &ids)
        .await?
        .into_iter()
        .filter_map(|doc| {
            let collections = colls.remove(&doc.id)?;
            let weight = weights[&doc.id];
            let (tags, persons) = (tags.remove(&doc.id).unwrap_or_default(), persons.remove(&doc.id).unwrap_or_default());
            Some(Voter { weight, similarity: weight, collections, tags, persons, doc })
        })
        .collect())
}

fn plural(n: usize) -> String {
    if n == 1 { "Ein ähnliches Dokument liegt".into() } else { format!("{n} ähnliche Dokumente liegen") }
}

/// Die ähnlichsten einsortierten Dokumente
async fn neighbours(st: &AppState, doc: &Doc) -> anyhow::Result<Vec<Voter>> {
    let (state, id, title, head) = (st.clone(), doc.id, doc.title.clone(), doc.head.clone());
    let mails = doc.extension.eq_ignore_ascii_case("eml");
    let similar = tokio::task::spawn_blocking(move || state.search.similar(id, &title, &head, mails, NEIGHBOURS)).await??;
    let similar: HashMap<i64, f32> = similar.into_iter().filter(|(_, s)| *s >= MIN_SIMILARITY).collect();
    let sender = sender_of(&doc.head).map(|s| s.to_lowercase());
    let mut voters = voters(st, &similar).await?;
    for v in &mut voters {
        let same = sender.is_some() && sender_of(&v.doc.head).map(|s| s.to_lowercase()) == sender;
        // Quadrat: Sehr Ähnliches überstimmt viel entfernt Ähnliches
        v.weight = v.weight * v.weight * if same { SAME_SENDER } else { 1.0 };
    }
    Ok(voters)
}

struct Place {
    collections: Vec<i64>,
    tags: Vec<i64>,
    reason: String,
}

/// Passende Sammlungen
async fn place(st: &AppState, shelf: &Shelf, doc: &Doc, contract: Option<&Contract>, near: &[Voter], rejected: &[i64]) -> anyhow::Result<Option<Place>> {
    let picked = |votes: &Votes, min: f32| -> Vec<i64> {
        votes.iter().filter(|(c, w, _)| *w >= min && !rejected.contains(c)).map(|v| v.0).collect()
    };
    let tags = |voters: &[Voter]| -> Vec<i64> {
        share(voters, |v| v.tags.iter().copied().collect()).iter().filter(|(_, w, n)| *w >= MIN_TAG_SHARE && *n >= 2).map(|v| v.0).collect()
    };

    if let Some(contract) = contract {
        let ids: Vec<i64> = sqlx::query_scalar("SELECT document_id FROM contract_documents WHERE contract_id = ? AND document_id <> ?")
            .bind(contract.id)
            .bind(doc.id)
            .fetch_all(&st.pool)
            .await?;
        let voters = voters(st, &ids.into_iter().map(|id| (id, 1.0)).collect()).await?;
        if voters.len() >= 2 {
            let collections = picked(&shelf.count(doc, &voters), MIN_CONTRACT_SHARE);
            if !collections.is_empty() {
                let reason = format!("Nummer des Vertrags „{}“ gefunden, dessen Dokumente dort liegen", contract.name);
                return Ok(Some(Place { collections, tags: tags(&voters), reason }));
            }
        }
    }

    let year = doc.year();
    let supports = |v: &Voter, c: i64| v.collections.iter().any(|x| shelf.for_year(*x, v.doc.year(), year) == Some(c));
    let mut votes = shelf.count(doc, near);
    votes.retain(|(c, _, n)| *n >= 2 || near.iter().any(|v| supports(v, *c) && v.similarity >= ALONE));
    let collections = picked(&votes, MIN_SHARE);
    let Some(&first) = collections.first() else { return Ok(None) };
    let n = votes.iter().find(|v| v.0 == first).map_or(0, |v| v.2);
    let best = near.iter().filter(|v| supports(v, first)).max_by(|a, b| a.weight.total_cmp(&b.weight));
    let reason = match best {
        // Für ein neues Jahr liegen die ähnlichen in der Sammlung des alten
        Some(v) if !v.collections.contains(&first) => format!("Ähnlich wie „{}“ aus einem anderen Jahr", v.doc.title),
        Some(v) => format!("{} dort, z. B. „{}“", plural(n), v.doc.title),
        None => return Ok(None),
    };
    Ok(Some(Place { collections, tags: tags(near), reason }))
}

/// Personen, deren Name im Text steht (in dieser Reihenfolge); steht keiner da,
/// die der ähnlichen Dokumente. `skip`: schon zugeordnet oder abgelehnt
fn persons(shelf: &Shelf, doc: &Doc, near: &[Voter], skip: &[i64]) -> Vec<LinkSuggestion> {
    let link = |p: &Person, reason: String| LinkSuggestion { id: p.id, name: p.name.clone(), reason };
    let text = words(&format!("{}\n{}", doc.title, doc.head));
    let mut named: Vec<(usize, &Person)> = shelf.persons.iter().filter_map(|p| Some((name_position(&text, &p.name)?, p))).collect();
    named.sort_by_key(|n| n.0);
    if !named.is_empty() {
        return named.into_iter().filter(|(_, p)| !skip.contains(&p.id)).map(|(_, p)| link(p, "Name steht im Text".into())).collect();
    }
    share(near, |v| v.persons.iter().copied().collect())
        .into_iter()
        .filter(|(p, w, n)| *w >= MIN_PERSON_SHARE && *n >= 2 && !skip.contains(p))
        .filter_map(|(p, _, n)| Some(link(shelf.persons.iter().find(|x| x.id == p)?, format!("Zugeordnet bei {n} ähnlichen Dokumenten"))))
        .collect()
}

/// Ergänzt PDFs, die vermutlich mehrere Dokumente enthalten, um deren Zahl
pub async fn add_splits(st: &AppState, ids: &[i64], out: &mut Vec<Suggestion>) -> anyhow::Result<()> {
    let rows: Vec<(i64, i64, String)> = sqlx::query_as(
        "SELECT id, page_count, content FROM active_documents WHERE id IN (SELECT value FROM json_each(?)) \
         AND lower(extension) = 'pdf' AND page_count > 1 AND extract_status = 'done' AND IFNULL(content, '') <> '' \
         AND id NOT IN (SELECT document_id FROM suggestion_split_rejects)",
    )
    .bind(serde_json::to_string(ids)?)
    .fetch_all(&st.pool)
    .await?;
    for (id, count, text) in rows {
        let Some(pages) = crate::extract::split_pages(&text, count) else { continue };
        let n = crate::split::starts(&pages).iter().flatten().count();
        if n < 2 {
            continue;
        }
        match out.iter_mut().find(|s| s.document_id == id) {
            Some(s) => s.split_into = n,
            None => out.push(Suggestion { document_id: id, split_into: n, ..Default::default() }),
        }
    }
    Ok(())
}

/// Vorschläge für die genannten Dokumente, soweit fertig verarbeitet. Sammlungen
/// nur im Eingang und nicht für Unterdokumente, die gehören zu ihrem Dokument.
///
/// `contracts`: auch Verträge (nur Verwalter). `compare`: ähnliche Dokumente
/// heranziehen (nur wer alle sehen darf, sonst verriete ein Vorschlag etwas über fremde).
pub async fn for_docs(st: &AppState, ids: &[i64], contracts: bool, compare: bool) -> anyhow::Result<Vec<Suggestion>> {
    // Dokument, und ob es im Eingang liegt
    let open: HashMap<i64, bool> = sqlx::query_as::<_, (i64, bool)>(
        "SELECT id, parent_id IS NULL AND NOT EXISTS (SELECT 1 FROM document_collections dc WHERE dc.document_id = d.id) \
         FROM active_documents d WHERE id IN (SELECT value FROM json_each(?)) AND extract_status = 'done'",
    )
    .bind(serde_json::to_string(ids)?)
    .fetch_all(&st.pool)
    .await?
    .into_iter()
    .collect();
    if open.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i64> = open.keys().copied().collect();
    let shelf = Shelf::load(st, contracts).await?;
    let rejected = db::memberships(&st.pool, "suggestion_rejects", "collection_id", &ids).await?;
    // Schon zugeordnet oder abgelehnt
    let mut no_contract = db::memberships(&st.pool, "contract_documents", "contract_id", &ids).await?;
    let mut no_person = db::memberships(&st.pool, "document_persons", "person_id", &ids).await?;
    for (id, v) in db::memberships(&st.pool, "suggestion_contract_rejects", "contract_id", &ids).await? {
        no_contract.entry(id).or_default().extend(v);
    }
    for (id, v) in db::memberships(&st.pool, "suggestion_person_rejects", "person_id", &ids).await? {
        no_person.entry(id).or_default().extend(v);
    }
    fn of(map: &HashMap<i64, Vec<i64>>, id: i64) -> &[i64] {
        map.get(&id).map_or(&[], Vec::as_slice)
    }
    let mut out = Vec::new();
    for doc in docs(st, &ids).await? {
        let near = if compare { neighbours(st, &doc).await? } else { Vec::new() };
        let mut s = Suggestion { document_id: doc.id, ..Default::default() };
        let contract = shelf.contract(&doc);
        if open[&doc.id] {
            if let Some(p) = place(st, &shelf, &doc, contract, &near, of(&rejected, doc.id)).await? {
                (s.collection_ids, s.tag_ids, s.reason) = (p.collections, p.tags, p.reason);
            }
        }
        s.contract = contract.filter(|c| !of(&no_contract, doc.id).contains(&c.id)).map(|c| LinkSuggestion {
            id: c.id,
            name: c.name.clone(),
            reason: format!("Nummer {} steht im Text", c.number),
        });
        s.persons = persons(&shelf, &doc, &near, of(&no_person, doc.id));
        if !s.collection_ids.is_empty() || s.contract.is_some() || !s.persons.is_empty() {
            out.push(s);
        }
    }
    Ok(out)
}

/// Verträge und Personen für den ganzen Bestand, nur nach dem, was im Text steht:
/// Bestätigt wird hier viel auf einmal, da zählen keine Vermutungen über Ähnliches.
pub async fn scan(st: &AppState) -> anyhow::Result<SuggestionScan> {
    let all: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, title FROM active_documents WHERE extract_status = 'done' ORDER BY id DESC").fetch_all(&st.pool).await?;
    let task = crate::tasks::start("document", "Bestand nach Verträgen und Personen durchsuchen", "", None);
    let mut groups: HashMap<(&str, i64), SuggestionGroup> = HashMap::new();
    for (i, chunk) in all.chunks(200).enumerate() {
        task.phase(format!("{} von {}", i * 200, all.len()));
        let ids: Vec<i64> = chunk.iter().map(|d| d.0).collect();
        let mut found: HashMap<i64, Suggestion> = for_docs(st, &ids, true, false).await?.into_iter().map(|s| (s.document_id, s)).collect();
        for (id, title) in chunk {
            let Some(s) = found.remove(id) else { continue };
            let links = s.contract.into_iter().map(|c| ("contract", c)).chain(s.persons.into_iter().map(|p| ("person", p)));
            for (kind, l) in links {
                groups
                    .entry((kind, l.id))
                    .or_insert_with(|| SuggestionGroup { kind: kind.into(), id: l.id, name: l.name, documents: Vec::new() })
                    .documents
                    .push(SuggestionDocument { id: *id, title: title.clone() });
            }
        }
    }
    let mut groups: Vec<SuggestionGroup> = groups.into_values().collect();
    groups.sort_by_cached_key(|g| (g.kind.clone(), g.name.to_lowercase(), g.id));
    Ok(SuggestionScan { checked: all.len() as i64, groups })
}

/// Trefferquote: Für schon einsortierte Dokumente (zufällige Auswahl) den Vorschlag
/// ohne ihre eigene Zuordnung bilden und mit ihr vergleichen. Ändert nichts.
pub async fn check(st: &AppState) -> anyhow::Result<SuggestionCheck> {
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM active_documents d WHERE extract_status = 'done' AND parent_id IS NULL AND content <> '' AND lower(extension) <> 'eml' \
         AND EXISTS (SELECT 1 FROM document_collections dc WHERE dc.document_id = d.id) ORDER BY random() LIMIT ?",
    )
    .bind(CHECK_LIMIT)
    .fetch_all(&st.pool)
    .await?;
    let task = crate::tasks::start("document", "Trefferquote der Vorschläge prüfen", "", None);
    let shelf = Shelf::load(st, true).await?;
    let actual = db::memberships(&st.pool, "document_collections", "collection_id", &ids).await?;
    let mut out = SuggestionCheck::default();
    let mut rows: HashMap<i64, SuggestionCheckRow> = HashMap::new();
    for chunk in ids.chunks(50) {
        task.phase(format!("{} von {}", out.checked, ids.len()));
        for doc in docs(st, chunk).await? {
            out.checked += 1;
            let near = neighbours(st, &doc).await?;
            let Some(p) = place(st, &shelf, &doc, shelf.contract(&doc), &near, &[]).await? else { continue };
            let is = |c: &i64| actual.get(&doc.id).is_some_and(|a| a.contains(c));
            out.suggested += 1;
            out.correct += i64::from(p.collections.iter().all(is));
            for c in &p.collections {
                let r = rows.entry(*c).or_insert(SuggestionCheckRow { collection_id: *c, ..Default::default() });
                r.suggested += 1;
                r.correct += i64::from(is(c));
            }
        }
    }
    out.collections = rows.into_values().collect();
    out.collections.sort_by_key(|r| (-r.suggested, r.collection_id));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{cleanup_test_state, test_state};

    async fn for_inbox(st: &AppState, ids: &[i64], contracts: bool) -> anyhow::Result<Vec<Suggestion>> {
        for_docs(st, ids, contracts, true).await
    }

    async fn collection(st: &AppState, parent: Option<i64>, name: &str) -> i64 {
        sqlx::query_scalar("INSERT INTO collections (parent_id, name, created_at) VALUES (?, ?, 0) RETURNING id")
            .bind(parent)
            .bind(name)
            .fetch_one(&st.pool)
            .await
            .unwrap()
    }

    async fn add(st: &AppState, title: &str, date: &str, content: &str, collections: &[i64]) -> i64 {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO documents (title, original_filename, mime, extension, size, sha256, created_at, updated_at, extract_status, content, document_date) \
             VALUES (?, 'x.pdf', 'application/pdf', 'pdf', 1, ?, 0, 0, 'done', ?, ?) RETURNING id",
        )
        .bind(title)
        .bind(title)
        .bind(content)
        .bind(date)
        .fetch_one(&st.pool)
        .await
        .unwrap();
        for c in collections {
            sqlx::query("INSERT INTO document_collections VALUES (?, ?)").bind(id).bind(c).execute(&st.pool).await.unwrap();
        }
        id
    }

    /// Briefe mit gemeinsamen Floskeln, die sich in Absender und Sache unterscheiden
    fn letter(kind: usize, n: usize) -> String {
        const BODY: [(&str, &str); 6] = [
            ("Stadtwerke Musterstadt GmbH · Werkstraße 1 · 12345 Musterstadt", "Stromrechnung Zählerstand Verbrauch Kilowattstunden Abschlag Netzentgelt Arbeitspreis"),
            ("Telefonfirma AG · Funkweg 2 · 54321 Netzdorf", "Mobilfunkrechnung Rufnummer Datenvolumen Verbindungen Tarif Grundgebühr Minuten"),
            ("Dr. Beispiel · Arztstraße 3 · 12345 Musterstadt", "Befund Patient Blutwerte Untersuchung Diagnose Therapie Labor Überweisung"),
            ("Finanzamt Musterstadt · Amtsplatz 4 · 12345 Musterstadt", "Einkommensteuerbescheid Festsetzung Vorauszahlung Einspruch Rechtsbehelfsbelehrung Einkünfte Solidaritätszuschlag"),
            ("Sicher Versicherung AG · Policenallee 5 · 99999 Schutzheim", "Haftpflicht Versicherungsschein Beitrag Deckungssumme Schadenfall Selbstbeteiligung Police"),
            ("Gymnasium Musterstadt · Schulweg 6 · 12345 Musterstadt", "Elternabend Klasse Zeugnis Unterricht Klassenfahrt Lehrer Schüler Ferien"),
        ];
        let (from, words) = BODY[kind];
        format!(
            "{from}\nErika Mustermann\nHauptstraße 7\n12345 Musterstadt\n\nSehr geehrte Frau Mustermann,\n\nanbei erhalten Sie unser Schreiben \
             Nummer {} zu {words}. Bitte prüfen Sie die Angaben und melden Sie sich bei Fragen. Der Betrag von {},{:02} Euro ist zu überweisen.\n\n\
             Mit freundlichen Grüßen",
            1000 + kind * 100 + n * 7,
            20 + n * 3,
            n * 11 % 100
        )
    }

    #[tokio::test]
    async fn learns_from_filed_documents() {
        let (st, _rx) = test_state().await;
        let mut colls = Vec::new();
        for name in ["Strom", "Telefon", "Arzt", "Steuer", "Versicherung", "Schule"] {
            colls.push(collection(&st, None, name).await);
        }
        for n in 0..6 {
            for (k, c) in colls.iter().enumerate() {
                add(&st, &format!("Brief {k}-{n}"), "2026-01-01", &letter(k, n), &[*c]).await;
            }
        }
        let mut new = Vec::new();
        for k in 0..6 {
            new.push(add(&st, &format!("Neu {k}"), "2026-02-01", &letter(k, 9), &[]).await);
        }
        let odd = add(&st, "Fremd", "2026-02-01", "Rezept für Apfelkuchen mit Zimt, Mehl, Butter und Zucker, bitte bei 180 Grad backen und prüfen", &[]).await;
        let photo = add(&st, "Brief 0-0 Foto", "2026-02-01", "", &[]).await;
        st.reindex_all().await.unwrap();

        let mut ask = new.clone();
        ask.extend([odd, photo]);
        let got = for_inbox(&st, &ask, false).await.unwrap();
        let of = |id: i64| got.iter().find(|s| s.document_id == id);
        for (id, c) in new.iter().zip(&colls) {
            let s = of(*id).expect("Vorschlag");
            assert_eq!(s.collection_ids, [*c]);
            assert!(s.reason.contains("dort, z. B. „Brief"), "{}", s.reason);
        }
        assert_eq!(of(odd), None);
        assert_eq!(of(photo), None);

        let c = check(&st).await.unwrap();
        assert_eq!((c.checked, c.suggested, c.correct), (36, 36, 36));
        assert_eq!(c.collections.len(), 6);

        // Abgelehnt: kein anderer Vorschlag aus Verlegenheit
        sqlx::query("INSERT INTO suggestion_rejects VALUES (?, ?)").bind(new[0]).bind(colls[0]).execute(&st.pool).await.unwrap();
        assert!(for_inbox(&st, &new[..1], false).await.unwrap().is_empty());
        // Schon einsortiert: kein Vorschlag
        sqlx::query("INSERT INTO document_collections VALUES (?, ?)").bind(new[1]).bind(colls[2]).execute(&st.pool).await.unwrap();
        assert!(for_inbox(&st, &new[1..2], false).await.unwrap().is_empty());
        cleanup_test_state(&st);
    }

    /// Dieselbe Art Brief mal hier, mal dort abgelegt: lieber nichts vorschlagen
    #[tokio::test]
    async fn undecided_without_majority() {
        let (st, _rx) = test_state().await;
        let (a, b) = (collection(&st, None, "A").await, collection(&st, None, "B").await);
        for n in 0..6 {
            add(&st, &format!("Brief {n}"), "2026-01-01", &letter(0, n), &[if n % 2 == 0 { a } else { b }]).await;
        }
        let new = add(&st, "Neu", "2026-02-01", &letter(0, 9), &[]).await;
        st.reindex_all().await.unwrap();
        assert!(for_inbox(&st, &[new], false).await.unwrap().is_empty());
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn collections_per_year() {
        let (st, _rx) = test_state().await;
        let bills = collection(&st, None, "Rechnungen").await;
        let (y25, y26) = (collection(&st, Some(bills), "2025").await, collection(&st, Some(bills), "2026").await);
        for n in 0..5 {
            add(&st, &format!("Strom {n}"), "2025-03-01", &letter(0, n), &[y25]).await;
        }
        let new = add(&st, "Neu", "2026-03-01", &letter(0, 8), &[]).await;
        let next = add(&st, "Übernächstes", "2027-03-01", &letter(0, 9), &[]).await;
        st.reindex_all().await.unwrap();
        let got = for_inbox(&st, &[new, next], false).await.unwrap();
        assert_eq!(got.len(), 1, "für 2027 gibt es keine Sammlung");
        assert_eq!((got[0].document_id, &got[0].collection_ids[..]), (new, &[y26][..]));
        assert!(got[0].reason.contains("anderen Jahr"));

        // Belege aus 2026 in „Steuer 2025“
        let shelf = Shelf {
            paths: [(1, "steuer 2025".to_string()), (2, "steuer 2026".to_string())].into(),
            by_path: [("steuer 2025".to_string(), 1), ("steuer 2026".to_string(), 2)].into(),
            contracts: Vec::new(),
            persons: Vec::new(),
        };
        assert_eq!(shelf.for_year(1, 2026, 2026), Some(1));
        assert_eq!(shelf.for_year(1, 2026, 2027), Some(2));
        assert_eq!(shelf.for_year(2, 2026, 2027), None);
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn contract_number() {
        let (st, _rx) = test_state().await;
        let car = collection(&st, None, "Auto").await;
        let contract: i64 = sqlx::query_scalar("INSERT INTO contracts (name, number, created_at) VALUES ('Kfz', 'KFZ-4711-88', 0) RETURNING id")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        for n in 0..2 {
            let d = add(&st, &format!("Police {n}"), "2026-01-01", "kurz", &[car]).await;
            sqlx::query("INSERT INTO contract_documents VALUES (?, ?)").bind(contract).bind(d).execute(&st.pool).await.unwrap();
        }
        let new = add(&st, "Neu", "2026-02-01", "Ihr Vertrag KFZ 4711 88", &[]).await;
        st.reindex_all().await.unwrap();
        let got = for_inbox(&st, &[new], true).await.unwrap();
        assert_eq!(got[0].collection_ids, [car]);
        assert!(got[0].reason.contains("„Kfz“"));
        assert_eq!(got[0].contract.as_ref().map(|c| (c.id, c.name.as_str())), Some((contract, "Kfz")));
        // Wer Verträge nicht sehen darf, erfährt auch hier nichts von ihnen
        assert!(for_inbox(&st, &[new], false).await.unwrap().is_empty());

        // Auch für Einsortiertes, dort ohne Sammlung; verknüpft oder abgelehnt nicht mehr
        sqlx::query("INSERT INTO document_collections VALUES (?, ?)").bind(new).bind(car).execute(&st.pool).await.unwrap();
        let got = for_inbox(&st, &[new], true).await.unwrap();
        assert!(got[0].collection_ids.is_empty() && got[0].contract.is_some());
        sqlx::query("INSERT INTO suggestion_contract_rejects VALUES (?, ?)").bind(new).bind(contract).execute(&st.pool).await.unwrap();
        assert!(for_inbox(&st, &[new], true).await.unwrap().is_empty());
        sqlx::query("DELETE FROM suggestion_contract_rejects").execute(&st.pool).await.unwrap();
        sqlx::query("INSERT INTO contract_documents VALUES (?, ?)").bind(contract).bind(new).execute(&st.pool).await.unwrap();
        assert!(for_inbox(&st, &[new], true).await.unwrap().is_empty());
        // Zwei Verträge mit derselben Nummer: unklar
        sqlx::query("DELETE FROM contract_documents WHERE document_id = ?").bind(new).execute(&st.pool).await.unwrap();
        sqlx::query("INSERT INTO contracts (name, number, created_at) VALUES ('Alt', 'KFZ471188', 0)").execute(&st.pool).await.unwrap();
        assert!(for_inbox(&st, &[new], true).await.unwrap().is_empty());
        cleanup_test_state(&st);
    }

    #[test]
    fn names_in_text() {
        let at = |text: &str, name: &str| name_position(&words(text), name);
        assert_eq!(at("Stadt X\nErika Mustermann\nHauptstr. 7", "Erika Mustermann"), Some(2));
        assert_eq!(at("ERIKA MUSTERMANN", "Erika Mustermann"), Some(0));
        assert_eq!(at("Patient: Mustermann, Erika", "Erika Mustermann"), Some(1));
        assert_eq!(at("Frau Erika Mustermann", "Erika Maria Mustermann"), Some(1));
        assert_eq!(at("Mustermann, Erika Maria", "Erika Maria Mustermann"), Some(0));
        assert_eq!(at("Jürgen Groß", "Juergen Gross"), Some(0));
        assert_eq!(at("Frau Mustermann, Erika-Straße", "Max Mustermann"), None);
        assert_eq!(at("Erika Mustermannhausen", "Erika Mustermann"), None);
        assert_eq!(at("Erika", "Erika"), None);
    }

    #[tokio::test]
    async fn persons_by_name_and_similarity() {
        let (st, _rx) = test_state().await;
        let school = collection(&st, None, "Schule").await;
        let mut p = Vec::new();
        for name in ["Erika Mustermann", "Tim Mustermann", "Otto"] {
            let id: i64 = sqlx::query_scalar("INSERT INTO persons (name, created_at) VALUES (?, 0) RETURNING id").bind(name).fetch_one(&st.pool).await.unwrap();
            p.push(id);
        }
        // Nennt nur die Mutter, gehört aber zum Kind; ohne Namen zählt die Ähnlichkeit
        let anon = |n| letter(5, n).replace("Erika Mustermann", "An die Eltern");
        for n in 0..4 {
            let d = add(&st, &format!("Schule {n}"), "2026-01-01", &anon(n), &[school]).await;
            sqlx::query("INSERT INTO document_persons VALUES (?, ?)").bind(d).bind(p[1]).execute(&st.pool).await.unwrap();
        }
        let both = add(&st, "Zeugnis Tim Mustermann Otto", "2026-01-01", &letter(5, 8), &[school]).await;
        let none = add(&st, "Elternbrief", "2026-01-01", &anon(9), &[]).await;
        st.reindex_all().await.unwrap();
        let ids = |s: &Suggestion| s.persons.iter().map(|p| p.id).collect::<Vec<_>>();
        let ask = |id, compare| { let st = st.clone(); async move { for_docs(&st, &[id], false, compare).await.unwrap() } };
        assert_eq!(ids(&ask(both, true).await[0]), [p[1], p[0]]);
        let got = ask(none, true).await;
        assert_eq!(ids(&got[0]), [p[1]]);
        assert_eq!(got[0].collection_ids, [school]);
        assert!(ask(none, false).await.is_empty(), "ohne Vergleich kein Hinweis auf andere Dokumente");

        sqlx::query("INSERT INTO suggestion_person_rejects VALUES (?, ?)").bind(both).bind(p[0]).execute(&st.pool).await.unwrap();
        assert_eq!(ids(&ask(both, true).await[0]), [p[1]]);
        sqlx::query("INSERT INTO document_persons VALUES (?, ?)").bind(both).bind(p[1]).execute(&st.pool).await.unwrap();
        assert!(ask(both, true).await.is_empty());
        cleanup_test_state(&st);
    }
}
