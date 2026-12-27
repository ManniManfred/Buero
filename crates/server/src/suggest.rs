// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Vorschläge, in welche Sammlung ein Dokument im Eingang gehört.
//!
//! Gelernt wird aus dem, was schon einsortiert ist, alles auf dem eigenen Server:
//! 1. Steht die Nummer eines Vertrags im Text und liegen dessen Dokumente
//!    (mindestens zwei) fast alle in einer Sammlung, zählt das.
//! 2. Sonst stimmen die ähnlichsten einsortierten Dokumente ab, gewichtet nach
//!    Ähnlichkeit; gleicher Absender zählt mehr.
//!
//! Vorschläge entstehen bei der Abfrage neu und sind deshalb immer auf dem Stand
//! der Ablage. Ohne klares Ergebnis gibt es keinen.

use std::collections::{HashMap, HashSet};

use shared::{Suggestion, SuggestionCheck, SuggestionCheckRow};

use crate::api::contracts::contains_number;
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

/// Was für alle Dokumente gleich ist
struct Shelf {
    /// Pfad jeder Sammlung in Kleinschreibung
    paths: HashMap<i64, String>,
    by_path: HashMap<String, i64>,
    contracts: Vec<Contract>,
}

/// Ein Dokument, das mit abstimmt
struct Voter {
    doc: Doc,
    weight: f32,
    collections: Vec<i64>,
    tags: Vec<i64>,
}

/// Gewicht und Zahl der Stimmen
type Votes = Vec<(i64, f32, usize)>;

/// Letzte Jahreszahl (1900–2099) im Text
fn year_in(s: &str) -> Option<i64> {
    s.split(|c: char| !c.is_ascii_digit()).filter(|d| d.len() == 4).filter_map(|d| d.parse().ok()).rfind(|y| (1900..2100).contains(y))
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
        Ok(Shelf { paths, by_path, contracts })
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
    Ok(docs(st, &ids)
        .await?
        .into_iter()
        .filter_map(|doc| {
            let collections = colls.remove(&doc.id)?;
            Some(Voter { weight: weights[&doc.id], collections, tags: tags.remove(&doc.id).unwrap_or_default(), doc })
        })
        .collect())
}

fn plural(n: usize) -> String {
    if n == 1 { "Ein ähnliches Dokument liegt".into() } else { format!("{n} ähnliche Dokumente liegen") }
}

async fn suggest(st: &AppState, shelf: &Shelf, doc: &Doc, rejected: &[i64]) -> anyhow::Result<Option<Suggestion>> {
    let picked = |votes: &Votes, min: f32| -> Vec<i64> {
        votes.iter().filter(|(c, w, _)| *w >= min && !rejected.contains(c)).map(|v| v.0).collect()
    };
    let tags = |voters: &[Voter]| -> Vec<i64> {
        share(voters, |v| v.tags.iter().copied().collect()).iter().filter(|(_, w, n)| *w >= MIN_TAG_SHARE && *n >= 2).map(|v| v.0).collect()
    };

    let mut found = shelf.contracts.iter().filter(|c| contains_number(&doc.head, &c.number));
    if let (Some(contract), None) = (found.next(), found.next()) {
        let ids: Vec<i64> = sqlx::query_scalar("SELECT document_id FROM contract_documents WHERE contract_id = ? AND document_id <> ?")
            .bind(contract.id)
            .bind(doc.id)
            .fetch_all(&st.pool)
            .await?;
        let voters = voters(st, &ids.into_iter().map(|id| (id, 1.0)).collect()).await?;
        if voters.len() >= 2 {
            let collection_ids = picked(&shelf.count(doc, &voters), MIN_CONTRACT_SHARE);
            if !collection_ids.is_empty() {
                return Ok(Some(Suggestion {
                    document_id: doc.id,
                    collection_ids,
                    tag_ids: tags(&voters),
                    reason: format!("Nummer des Vertrags „{}“ gefunden, dessen Dokumente dort liegen", contract.name),
                }));
            }
        }
    }

    let (state, id, title, head) = (st.clone(), doc.id, doc.title.clone(), doc.head.clone());
    let mails = doc.extension.eq_ignore_ascii_case("eml");
    let similar = tokio::task::spawn_blocking(move || state.search.similar(id, &title, &head, mails, NEIGHBOURS)).await??;
    let similar: HashMap<i64, f32> = similar.into_iter().filter(|(_, s)| *s >= MIN_SIMILARITY).collect();
    if similar.is_empty() {
        return Ok(None);
    }
    let sender = sender_of(&doc.head).map(|s| s.to_lowercase());
    let mut voters = voters(st, &similar).await?;
    for v in &mut voters {
        let same = sender.is_some() && sender_of(&v.doc.head).map(|s| s.to_lowercase()) == sender;
        // Quadrat: Sehr Ähnliches überstimmt viel entfernt Ähnliches
        v.weight = v.weight * v.weight * if same { SAME_SENDER } else { 1.0 };
    }
    let year = doc.year();
    let supports = |v: &Voter, c: i64| v.collections.iter().any(|x| shelf.for_year(*x, v.doc.year(), year) == Some(c));
    let mut votes = shelf.count(doc, &voters);
    votes.retain(|(c, _, n)| *n >= 2 || voters.iter().any(|v| supports(v, *c) && similar[&v.doc.id] >= ALONE));
    let collection_ids = picked(&votes, MIN_SHARE);
    let Some(&first) = collection_ids.first() else { return Ok(None) };
    let n = votes.iter().find(|v| v.0 == first).map_or(0, |v| v.2);
    let best = voters.iter().filter(|v| supports(v, first)).max_by(|a, b| a.weight.total_cmp(&b.weight));
    let reason = match best {
        // Für ein neues Jahr liegen die ähnlichen in der Sammlung des alten
        Some(v) if !v.collections.contains(&first) => format!("Ähnlich wie „{}“ aus einem anderen Jahr", v.doc.title),
        Some(v) => format!("{} dort, z. B. „{}“", plural(n), v.doc.title),
        None => return Ok(None),
    };
    Ok(Some(Suggestion { document_id: doc.id, collection_ids, tag_ids: tags(&voters), reason }))
}

/// Vorschläge für die genannten Dokumente, soweit sie fertig verarbeitet im
/// Eingang liegen. Unterdokumente gehören zu ihrem Dokument und bekommen keinen.
pub async fn for_inbox(st: &AppState, ids: &[i64], contracts: bool) -> anyhow::Result<Vec<Suggestion>> {
    let open: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM active_documents d WHERE id IN (SELECT value FROM json_each(?)) AND extract_status = 'done' AND parent_id IS NULL \
         AND NOT EXISTS (SELECT 1 FROM document_collections dc WHERE dc.document_id = d.id)",
    )
    .bind(serde_json::to_string(ids)?)
    .fetch_all(&st.pool)
    .await?;
    if open.is_empty() {
        return Ok(Vec::new());
    }
    let shelf = Shelf::load(st, contracts).await?;
    let rejected = db::memberships(&st.pool, "suggestion_rejects", "collection_id", &open).await?;
    let mut out = Vec::new();
    for doc in docs(st, &open).await? {
        out.extend(suggest(st, &shelf, &doc, rejected.get(&doc.id).map_or(&[], Vec::as_slice)).await?);
    }
    Ok(out)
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
            let Some(s) = suggest(st, &shelf, &doc, &[]).await? else { continue };
            let is = |c: &i64| actual.get(&doc.id).is_some_and(|a| a.contains(c));
            out.suggested += 1;
            out.correct += i64::from(s.collection_ids.iter().all(is));
            for c in &s.collection_ids {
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
        // Wer Verträge nicht sehen darf, erfährt auch hier nichts von ihnen
        assert!(for_inbox(&st, &[new], false).await.unwrap().is_empty());
        cleanup_test_state(&st);
    }
}
