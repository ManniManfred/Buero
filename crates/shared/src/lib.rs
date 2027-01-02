// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Gemeinsame Datentypen für Server, Web- und Desktop-Client.

use serde::{Deserialize, Serialize};

/// Grobe Dokumentart, abgeleitet aus Dateiendung / MIME-Typ.
pub const KINDS: &[(&str, &str)] = &[
    ("pdf", "PDF"),
    ("image", "Bilder / Scans"),
    ("word", "Textdokumente"),
    ("spreadsheet", "Tabellen"),
    ("presentation", "Präsentationen"),
    ("text", "Text"),
    ("markdown", "Markdown"),
    ("email", "E-Mails"),
    ("audio", "Audio"),
    ("video", "Videos"),
    ("other", "Sonstige"),
];

/// Ist auf dem Bild einer Seite nichts zu sehen? Im Zweifel nein: Schwache Bleistiftschrift
/// und Fotos zählen als Inhalt, Staub und leicht durchscheinende Vorderseiten nicht.
///
/// `lum` liefert die Helligkeit eines Punkts. Das Bild muss auf etwa 1000 Punkte Höhe
/// verkleinert sein, sonst zählt das Rauschen des Scanners mit.
pub fn is_blank_page(w: u32, h: u32, lum: impl Fn(u32, u32) -> u8) -> bool {
    // Rand auslassen: Schatten vom Scannen, seitlich auch die Lochung
    let (mx, my) = (w * 8 / 100, h * 4 / 100);
    let mut hist = [0u64; 256];
    for y in my..h - my {
        for x in mx..w - mx {
            hist[lum(x, y) as usize] += 1;
        }
    }
    let total: u64 = hist.iter().sum();
    // Papier: der mittlere Helligkeitswert, auch bei farbigem
    let mut sum = 0;
    let paper = hist.iter().position(|n| {
        sum += n;
        sum * 2 >= total
    });
    let Some(paper) = paper.filter(|p| total > 0 && *p >= 120) else { return false };
    let differing = |by: usize| hist.iter().enumerate().filter(|(v, _)| v.abs_diff(paper) > by).map(|(_, n)| n).sum::<u64>();
    differing(40) * 10_000 < total * 3 && differing(20) * 1000 < total * 3
}

pub fn kind_for(extension: &str, mime: &str) -> &'static str {
    match extension.to_ascii_lowercase().as_str() {
        "pdf" => "pdf",
        "png" | "jpg" | "jpeg" | "tif" | "tiff" | "bmp" | "gif" | "webp" | "heic" => "image",
        "doc" | "docx" | "odt" | "rtf" | "pages" => "word",
        "xls" | "xlsx" | "xlsm" | "xlsb" | "ods" | "csv" | "numbers" => "spreadsheet",
        "ppt" | "pptx" | "odp" | "key" => "presentation",
        "md" | "markdown" | "mdown" | "mkd" => "markdown",
        "txt" | "text" | "log" | "json" | "xml" | "html" | "htm" | "yaml"
        | "yml" | "toml" | "ini" | "rs" | "py" | "js" | "ts" | "sh" => "text",
        "eml" | "msg" => "email",
        // `.mpeg` ist in der Praxis meist MP3-Audio (Messenger, Diktiergeräte)
        "mp3" | "mpeg" | "wav" | "ogg" | "oga" | "opus" | "m4a" | "aac" | "flac" | "wma" => "audio",
        "mp4" | "m4v" | "webm" | "mov" | "mkv" | "avi" | "mpg" | "ogv" | "3gp" => "video",
        _ => {
            if mime.starts_with("image/") {
                "image"
            } else if mime.starts_with("audio/") {
                "audio"
            } else if mime.starts_with("video/") {
                "video"
            } else if mime == "text/markdown" {
                "markdown"
            } else if mime.starts_with("text/") {
                "text"
            } else {
                "other"
            }
        }
    }
}

pub fn kind_label(kind: &str) -> &'static str {
    KINDS
        .iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, l)| *l)
        .unwrap_or("Sonstige")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DocumentSummary {
    pub id: i64,
    pub title: String,
    pub original_filename: String,
    pub mime: String,
    pub kind: String,
    pub size: i64,
    /// Unix-Zeit in Sekunden
    pub created_at: i64,
    pub updated_at: i64,
    /// Fachliches Datum des Dokuments (z. B. Rechnungsdatum), `YYYY-MM-DD`
    pub document_date: Option<String>,
    /// Änderungsdatum der hochgeladenen Datei (Unix-Sekunden), falls bekannt;
    /// der Sync-Ordner gibt Dateien dieses Datum
    #[serde(default)]
    pub file_mtime: Option<i64>,
    pub version: i64,
    /// pending | processing | done | failed
    pub extract_status: String,
    pub page_count: Option<i64>,
    pub has_thumbnail: bool,
    pub collection_ids: Vec<i64>,
    pub tag_ids: Vec<i64>,
    /// Zugeordnete Schläge und Tiere (Landwirtschaft)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub farm_ids: Vec<i64>,
    /// Zugeordnete Personen
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub person_ids: Vec<i64>,
    /// Übergeordnetes Dokument (bei Unterdokumenten, z. B. Mail-Anhängen)
    #[serde(default)]
    pub parent_id: Option<i64>,
    #[serde(default)]
    pub parent_title: Option<String>,
    /// Anzahl direkter Unterdokumente
    #[serde(default)]
    pub child_count: i64,
    /// Absender (nur bei E-Mails)
    #[serde(default)]
    pub email_from: Option<String>,
    /// Sendezeitpunkt (Unix-Sekunden, nur bei E-Mails)
    #[serde(default)]
    pub email_sent_at: Option<i64>,
    /// HTML-Snippet mit `<b>`-Hervorhebungen (nur bei Suche)
    pub snippet: Option<String>,
    pub score: Option<f32>,
    /// Der angemeldete Benutzer darf es nur lesen
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VersionInfo {
    pub version: i64,
    pub original_filename: String,
    pub size: i64,
    pub sha256: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DocumentDetail {
    #[serde(flatten)]
    pub summary: DocumentSummary,
    pub description: String,
    pub extract_error: Option<String>,
    pub content_length: i64,
    pub versions: Vec<VersionInfo>,
}

/// Gescannte PDF durchsuchbar machen (`GET`/`POST /api/documents/{id}/searchable`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SearchableStatus {
    /// Die PDF hat keine Textebene und ließe sich umwandeln
    pub available: bool,
    pub running: bool,
    /// Warum der letzte Durchgang gescheitert ist
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ListResponse {
    pub total: u64,
    pub items: Vec<DocumentSummary>,
    pub took_ms: f64,
    /// true, wenn die exakte Suche nichts fand und unscharf gesucht wurde
    pub fuzzy: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SearchParams {
    #[serde(default)]
    pub q: String,
    /// Kommagetrennte Sammlungs-IDs (UND-verknüpft, inkl. Untersammlungen)
    #[serde(default)]
    pub collections: String,
    /// Sammlungen nur direkt, ohne Dokumente aus Untersammlungen
    #[serde(default)]
    pub direct: bool,
    /// Unterdokumente (z. B. Mail-Anhänge) nicht einzeln aufführen
    #[serde(default)]
    pub hide_children: bool,
    /// Kommagetrennte Tag-IDs (UND-verknüpft)
    #[serde(default)]
    pub tags: String,
    /// Kommagetrennte IDs von Schlägen bzw. Tieren (UND-verknüpft)
    #[serde(default)]
    pub farm: String,
    /// Kommagetrennte IDs von Personen (UND-verknüpft)
    #[serde(default)]
    pub persons: String,
    #[serde(default)]
    pub kind: String,
    /// Nur Dokumente ohne Sammlung ("Eingang")
    #[serde(default)]
    pub unfiled: bool,
    /// relevance | newest | oldest | date_desc | date_asc | title_asc | title_desc
    #[serde(default)]
    pub sort: String,
    #[serde(default)]
    pub offset: usize,
    #[serde(default)]
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Collection {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
    pub color: Option<String>,
    pub document_count: i64,
    /// Für den KI-Zugang (MCP) gesperrt – gilt auch für alle Untersammlungen
    #[serde(default)]
    pub ai_locked: bool,
    /// Der angemeldete Benutzer darf sie nur lesen
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
}

/// Stand aller Dokumente und Sammlungen für den Sync-Ordner (`/api/sync`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SyncListing {
    /// Kennung dieses Stands, beim nächsten Mal als `since` mitschicken
    pub state: String,
    /// Seit `since` hat sich nichts geändert (Listen bleiben leer)
    pub unchanged: bool,
    pub collections: Vec<SyncCollection>,
    pub documents: Vec<SyncDocument>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SyncCollection {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SyncDocument {
    pub id: i64,
    pub title: String,
    pub original_filename: String,
    pub size: i64,
    pub version: i64,
    /// Datum der Datei (Unix-Sekunden), ersatzweise der letzten Änderung
    pub mtime: i64,
    pub collection_ids: Vec<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CollectionInput {
    pub name: Option<String>,
    /// `Some(None)` wird als `0` übertragen: 0 = Wurzel
    pub parent_id: Option<i64>,
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_locked: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Tag {
    pub id: i64,
    pub name: String,
    pub color: Option<String>,
    pub document_count: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TagInput {
    pub name: Option<String>,
    pub color: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DocumentUpdate {
    pub title: Option<String>,
    pub description: Option<String>,
    /// Leerer String löscht das Datum
    pub document_date: Option<String>,
    pub collection_ids: Option<Vec<i64>>,
    pub tag_ids: Option<Vec<i64>>,
    /// Schläge und Tiere (Landwirtschaft)
    #[serde(default)]
    pub farm_ids: Option<Vec<i64>>,
    #[serde(default)]
    pub person_ids: Option<Vec<i64>>,
    /// Sammlungsänderungen auch auf alle Unterdokumente anwenden
    #[serde(default)]
    pub with_children: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BulkUpdate {
    pub ids: Vec<i64>,
    #[serde(default)]
    pub add_collections: Vec<i64>,
    #[serde(default)]
    pub remove_collections: Vec<i64>,
    #[serde(default)]
    pub add_tags: Vec<i64>,
    #[serde(default)]
    pub remove_tags: Vec<i64>,
    /// Schläge und Tiere zuordnen bzw. entfernen (nur die gewählten Dokumente)
    #[serde(default)]
    pub add_farm: Vec<i64>,
    #[serde(default)]
    pub remove_farm: Vec<i64>,
    /// Personen zuordnen bzw. entfernen (nur die gewählten Dokumente)
    #[serde(default)]
    pub add_persons: Vec<i64>,
    #[serde(default)]
    pub remove_persons: Vec<i64>,
    /// In den Papierkorb verschieben
    #[serde(default)]
    pub delete: bool,
    /// Sammlungsänderungen bzw. Löschen auch für alle Unterdokumente
    #[serde(default)]
    pub with_children: bool,
}

/// Dokumente, zu denen Vorschläge gefragt sind (`POST /api/suggestions`)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SuggestionRequest {
    pub ids: Vec<i64>,
}

/// Vorschläge zu einem Dokument: Sammlung (nur im Eingang), Vertrag und Personen,
/// einzeln anzunehmen
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Suggestion {
    pub document_id: i64,
    /// Passendste zuerst; leer = kein Vorschlag
    pub collection_ids: Vec<i64>,
    /// Tags, die mit der Sammlung vergeben werden
    pub tag_ids: Vec<i64>,
    /// Begründung der Sammlung für die Anzeige
    pub reason: String,
    /// Nur für Verwalter
    #[serde(default)]
    pub contract: Option<LinkSuggestion>,
    #[serde(default)]
    pub persons: Vec<LinkSuggestion>,
    /// PDF mit vermutlich so vielen einzelnen Dokumenten; 0 = kein Vorschlag
    #[serde(default)]
    pub split_into: usize,
}

/// Seiten einer PDF mit dem Vorschlag, wo getrennt wird (`GET /api/documents/{id}/split`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SplitSuggestion {
    /// Version, für die der Vorschlag gilt
    pub version: i64,
    /// Texterkennung läuft noch; `pages` ist dann schon vollständig, aber ohne Vorschlag
    pub pending: bool,
    /// Text je Seite fehlt (älteres Dokument): Texterkennung wiederholen, um einen Vorschlag zu bekommen
    pub needs_text: bool,
    pub pages: Vec<SplitPage>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SplitPage {
    /// Hier beginnt vermutlich ein neues Dokument (bei der ersten Seite immer)
    pub start: bool,
    /// Begründung für die Anzeige
    pub reason: String,
    /// Titel und Datum (`JJJJ-MM-TT`), falls hier ein Dokument beginnt; leer = nicht erkannt
    pub title: String,
    pub date: String,
    /// Leere Seite (kein Text und auch im Bild nichts zu sehen)
    #[serde(default)]
    pub blank: bool,
}

/// Erkannter Text einer gerade gescannten Seite (`POST /api/scan/page`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScanPage {
    pub text: String,
    /// Leere Seite (kaum Text und auch im Bild nichts zu sehen)
    pub blank: bool,
}

/// Suche nach Stapeln im ganzen Bestand (`/api/admin/split-scan`). Solange `running`,
/// werden ältere PDFs neu gelesen (`done` von `total`), das Ergebnis folgt danach.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SplitScan {
    pub running: bool,
    pub done: i64,
    pub total: i64,
    /// Durchsuchte mehrseitige PDFs
    #[serde(default)]
    pub checked: i64,
    /// Davon ohne Text je Seite, also nicht beurteilt
    #[serde(default)]
    pub unread: i64,
    /// Neueste zuerst
    #[serde(default)]
    pub documents: Vec<SplitScanDocument>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SplitScanDocument {
    pub id: i64,
    pub title: String,
    pub pages: i64,
    /// Vermutete Zahl der Dokumente
    pub split_into: usize,
}

/// PDF trennen (`POST /api/documents/{id}/split`); Antwort: die neuen Dokumente
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SplitRequest {
    pub version: i64,
    pub parts: Vec<SplitPart>,
    /// Bisheriges Dokument danach in den Papierkorb verschieben
    #[serde(default)]
    pub trash_original: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SplitPart {
    /// Seitenzahlen ab 1; jede Seite höchstens einmal
    pub pages: Vec<u32>,
    /// Leer: Dateiname des bisherigen Dokuments mit laufender Nummer
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub date: Option<String>,
}

/// Vorgeschlagener Vertrag bzw. vorgeschlagene Person
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct LinkSuggestion {
    pub id: i64,
    pub name: String,
    pub reason: String,
}

/// Vorschlag ablehnen (`POST /api/documents/{id}/suggestion/reject`)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SuggestionReject {
    #[serde(default)]
    pub collection_ids: Vec<i64>,
    #[serde(default)]
    pub contract_id: Option<i64>,
    #[serde(default)]
    pub person_ids: Vec<i64>,
    /// Trennen in einzelne Dokumente
    #[serde(default)]
    pub split: bool,
}

/// Vorschläge für den ganzen Bestand (`POST /api/admin/scan-suggestions`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SuggestionScan {
    /// Durchsuchte Dokumente
    pub checked: i64,
    /// Verträge, dann Personen, jeweils nach Name
    pub groups: Vec<SuggestionGroup>,
}

/// Dokumente, die zu einem Vertrag bzw. einer Person gehören dürften
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SuggestionGroup {
    /// `contract` oder `person`
    pub kind: String,
    pub id: i64,
    pub name: String,
    /// Neueste zuerst
    pub documents: Vec<SuggestionDocument>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SuggestionDocument {
    pub id: i64,
    pub title: String,
}

/// Mehrere Dokumente mit einem Vertrag verknüpfen (`POST /api/contracts/{id}/documents`)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContractDocuments {
    pub ids: Vec<i64>,
}

/// Trefferquote der Vorschläge, geprüft an schon einsortierten Dokumenten
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SuggestionCheck {
    /// Geprüfte Dokumente
    pub checked: i64,
    /// Davon mit Vorschlag
    pub suggested: i64,
    /// Davon lag das Dokument wirklich in allen vorgeschlagenen Sammlungen
    pub correct: i64,
    /// Je vorgeschlagener Sammlung, häufigste zuerst
    pub collections: Vec<SuggestionCheckRow>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SuggestionCheckRow {
    pub collection_id: i64,
    pub suggested: i64,
    pub correct: i64,
}

/// Vor dem Hochladen: Gibt es in der Zielsammlung schon ein Dokument mit
/// diesem Namen? (`POST /api/documents/same-name`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SameNameItem {
    pub filename: String,
    /// Zielsammlung; ohne: Eingang (Dokumente ohne Sammlung)
    #[serde(default)]
    pub collection_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadResult {
    pub document: DocumentSummary,
    pub duplicate: bool,
    /// Als neue Version eines gleichnamigen Dokuments gespeichert
    /// (Formularfeld `same_name=version`)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new_version: bool,
    /// Nur bei Duplikaten: Sammlungen, denen das vorhandene Dokument durch
    /// diesen Upload neu zugeordnet wurde (zum Rückgängigmachen, wenn doch ein
    /// eigenes Dokument gewünscht ist)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked_collections: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    /// Leer = Hauptanmeldung (`BUERO_PASSWORD`)
    #[serde(default)]
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginResponse {
    pub token: String,
}

/// Kurzlebiger Schlüssel für Datei-Links (Vorschau, Vorschaubilder, Download),
/// damit das Sitzungs-Token nie in einer URL steht.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileKey {
    /// Leer, wenn keine Anmeldung nötig ist
    pub key: String,
    pub expires_at: i64,
}

/// Signierter, wenige Minuten gültiger Link (z. B. Backup-Download)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedLink {
    /// Pfad samt Abfrage, relativ zur Server-Adresse
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AuthStatus {
    pub auth_required: bool,
    pub authenticated: bool,
    /// Angemeldeter Benutzer; 0 und leerer Name = Hauptanmeldung
    #[serde(default)]
    pub user_id: i64,
    #[serde(default)]
    pub user: String,
    /// Darf Einstellungen, Sicherung und Benutzer ändern (Server ohne Benutzerverwaltung: immer)
    #[serde(default = "yes")]
    pub admin: bool,
    /// Sieht nur ausgewählte Sammlungen (und keinen Eingang)
    #[serde(default)]
    pub scoped: bool,
}

/// Mindestlänge der Passwörter von Benutzern
pub const MIN_PASSWORD_LEN: usize = 8;

/// Benutzer (`/api/users`, nur für Verwalter)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub admin: bool,
    /// `false` = gesperrt
    pub active: bool,
    pub created_at: i64,
    pub last_login: Option<i64>,
    /// Freigegebene Sammlungen (samt Untersammlungen); `None` = alle.
    /// Verwalter sehen unabhängig davon immer alles.
    #[serde(default)]
    pub collections: Option<Vec<UserCollection>>,
}

/// Recht eines Benutzers an einer Sammlung samt Untersammlungen
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UserCollection {
    pub id: i64,
    /// Bearbeiten, sonst nur lesen
    #[serde(default)]
    pub write: bool,
}

/// `collections`: `None` = alle Sammlungen und der Eingang
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UserScope {
    pub collections: Option<Vec<UserCollection>>,
}

/// Benutzer anlegen (Name und Passwort nötig) oder ändern (nur angegebene Felder)
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct UserInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
    /// Rechte an Sammlungen ersetzen
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<UserScope>,
}

/// Eigenes Passwort ändern (`POST /api/auth/password`)
#[derive(Clone, Serialize, Deserialize)]
pub struct PasswordChange {
    pub current: String,
    pub new: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Stats {
    pub documents: i64,
    pub total_size: i64,
    pub pending: i64,
    pub failed: i64,
    pub unfiled: i64,
    /// Dokumente im Papierkorb (in den anderen Zahlen nicht enthalten)
    #[serde(default)]
    pub trash: i64,
}

/// Dokument im Papierkorb (`GET /api/trash`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TrashItem {
    pub id: i64,
    pub title: String,
    pub original_filename: String,
    pub kind: String,
    pub size: i64,
    pub has_thumbnail: bool,
    /// Zeitpunkt des Löschens (Unix-Sekunden)
    pub deleted_at: i64,
    /// Sammlungen, in denen es nach dem Wiederherstellen wieder liegt
    pub collection_ids: Vec<i64>,
}

/// Dokumente im Papierkorb wiederherstellen bzw. endgültig löschen
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrashIds {
    pub ids: Vec<i64>,
}

/// Übersicht (Dashboard): Speicherplatz und Kennzahlen
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Dashboard {
    /// Größe und freier Platz des Datenträgers mit dem Datenordner (`None`: unbekannt)
    pub disk_total: Option<u64>,
    pub disk_free: Option<u64>,
    /// Belegung des Datenordners auf dem Datenträger
    pub storage: StorageUsage,
    pub documents: i64,
    /// Summe der aktuellen Fassungen
    pub documents_size: i64,
    /// Ältere Fassungen (ohne die aktuellen)
    pub old_versions: i64,
    pub old_versions_size: i64,
    pub collections: i64,
    pub tags: i64,
    pub shares: i64,
    pub pending: i64,
    pub failed: i64,
    pub unfiled: i64,
    /// Nach Dokumentart, größte zuerst
    pub kinds: Vec<KindStat>,
    /// Neu hinzugekommene Dokumente der letzten 12 Monate (ältester zuerst, `YYYY-MM`)
    pub months: Vec<MonthStat>,
    pub largest: Vec<DocumentBrief>,
    pub recent: Vec<DocumentBrief>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct StorageUsage {
    /// Dateien aller Fassungen (gleiche Inhalte nur einmal)
    pub files: u64,
    pub thumbnails: u64,
    pub index: u64,
    pub database: u64,
    /// Sonstiges im Datenordner (z. B. vorbereitete Wiederherstellung)
    pub other: u64,
}

impl StorageUsage {
    pub fn total(&self) -> u64 {
        self.files + self.thumbnails + self.index + self.database + self.other
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KindStat {
    pub kind: String,
    pub count: i64,
    pub size: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MonthStat {
    pub month: String,
    pub count: i64,
    pub size: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DocumentBrief {
    pub id: i64,
    pub title: String,
    pub kind: String,
    pub size: i64,
    pub created_at: i64,
}

/// Begonnener Upload in Teilstücken (`POST /api/uploads`)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkedUpload {
    pub id: String,
}

/// Stand eines Uploads in Teilstücken: bisher empfangene Bytes
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkedUploadStatus {
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
}

// ---------------------------------------------------------------------------
// Freigaben
// ---------------------------------------------------------------------------

/// Freigabelink (Ansicht für den Besitzer)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Share {
    pub id: i64,
    pub token: String,
    pub document_id: Option<i64>,
    pub collection_id: Option<i64>,
    /// Titel des Dokuments bzw. Name der Sammlung
    pub target_name: String,
    pub has_password: bool,
    pub allow_upload: bool,
    pub expires_at: Option<i64>,
    pub note: String,
    pub created_at: i64,
    pub access_count: i64,
    pub last_access_at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShareInput {
    pub document_id: Option<i64>,
    pub collection_id: Option<i64>,
    /// Leer / None = ohne Passwort
    pub password: Option<String>,
    /// Unix-Zeit; None = unbegrenzt
    pub expires_at: Option<i64>,
    /// Nur bei Sammlungen: Empfänger dürfen Dateien hochladen
    #[serde(default)]
    pub allow_upload: bool,
    #[serde(default)]
    pub note: String,
}

/// Was ein Empfänger über den Link sieht
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PublicShare {
    pub title: String,
    pub is_collection: bool,
    pub allow_upload: bool,
    pub expires_at: Option<i64>,
    pub documents: Vec<PublicDocument>,
    /// Klänge für die Wiedergabe in der Noten-Ansicht vorhanden (sonst synthetisch)
    #[serde(default)]
    pub notenleser_sounds: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PublicDocument {
    pub id: i64,
    pub title: String,
    pub original_filename: String,
    pub kind: String,
    pub mime: String,
    pub size: i64,
    pub document_date: Option<String>,
    pub updated_at: i64,
    pub has_thumbnail: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShareUnlock {
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShareKey {
    pub key: String,
}

// ---------------------------------------------------------------------------
// Euro-Office
// ---------------------------------------------------------------------------

/// Vom Server aktivierte Zusatzfunktionen
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Features {
    /// Euro-Office (OnlyOffice-kompatibler Document Server) ist angebunden
    pub office: bool,
    /// Der Tupfer Designer liegt bei (Bearbeiten von `.tupfer`-Projekten unter `/tupfer/`)
    #[serde(default)]
    pub tupfer: bool,
    /// Klänge für die Wiedergabe in der Noten-Ansicht liegen bei (`/notenleser/sounds/`);
    /// ohne sie spielt die Ansicht mit einfachen synthetischen Klängen
    #[serde(default)]
    pub notenleser_sounds: bool,
    /// Landwirtschaft: Schläge und Tiere (Einstellungen → Betrieb)
    #[serde(default)]
    pub farm: bool,
    /// Mindestens ein Bankzugang ist eingerichtet (Einstellungen → Bankkonten)
    #[serde(default)]
    pub bank: bool,
    /// Shelly ist verbunden oder es gibt Messwerte (Einstellungen → Strom)
    #[serde(default)]
    pub power: bool,
    /// Verfügbare Craft-Editoren (`wordcraft`, `gridcraft`, `deckcraft`) mit ihrer aktuellen
    /// Version; ausgeliefert unter `/webapps/<app>/<version>/`
    #[serde(default)]
    pub webapps: std::collections::BTreeMap<String, String>,
}

/// Stand einer Web-Anwendung, die Büro mitbringt und selbst aktuell hält
/// (WordCraft, GridCraft, DeckCraft, Tupfer Designer)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WebAppInfo {
    pub id: String,
    pub name: String,
    /// Verwendete Version, `None` = nicht vorhanden oder abgeschaltet
    pub version: Option<String>,
    /// Die verwendete Version ist von Hand abgelegt (nicht nachgeladen)
    pub bundled: bool,
    /// Neueste Version laut GitHub bei der letzten Prüfung
    pub latest: Option<String>,
    /// Zeitpunkt der letzten Prüfung (Unix-Sekunden)
    pub checked_at: Option<i64>,
    /// Fehler der letzten Prüfung bzw. des Nachladens
    pub error: Option<String>,
    /// Feste Version oder `off` (`BUERO_WEBAPP_PIN`)
    pub pinned: Option<String>,
    /// Lädt der Server neue Versionen selbst nach (`BUERO_WEBAPP_UPDATES`)
    pub auto_update: bool,
}

/// Craft-Editor für eine Dateiendung: WordCraft (Text), GridCraft (Tabellen), DeckCraft (Präsentationen)
pub fn craft_app(extension: &str) -> Option<&'static str> {
    Some(match extension.to_ascii_lowercase().as_str() {
        "docx" | "docm" | "dotx" | "dotm" | "doc" | "odt" | "rtf" => "wordcraft",
        "xlsx" | "xlsm" | "xltx" => "gridcraft",
        "pptx" | "potx" | "ppsx" | "ppt" | "pot" | "pps" | "deckcraft" => "deckcraft",
        _ => return None,
    })
}

/// Anzeigename eines Craft-Editors
pub fn craft_name(app: &str) -> &'static str {
    match app {
        "wordcraft" => "WordCraft",
        "gridcraft" => "GridCraft",
        "deckcraft" => "DeckCraft",
        "tupfer" => "Tupfer Designer",
        _ => "Editor",
    }
}

/// Eigener Titel und eigenes Logo der Oberfläche (ohne Anmeldung lesbar)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Branding {
    /// Titel statt „Büro“
    pub title: Option<String>,
    /// Stand des eigenen Logos (für `/api/public/branding/logo?v=…`), `None` = Standard-Logo
    pub logo: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrandingInput {
    /// Leer oder `None` = wieder „Büro“
    pub title: Option<String>,
}

/// Installationsdatei des Desktop-Clients, die der Server zum Herunterladen anbietet
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DesktopDownload {
    pub name: String,
    pub size: u64,
    /// Download-Adresse (GitHub-Release); fehlt sie, liegt die Datei auf dem
    /// Server unter `/desktop/{name}`
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfficeConfig {
    /// Adresse von `api.js` des Document Servers
    pub script_url: String,
    /// Editor-Konfiguration als JSON (inkl. signiertem `token`)
    pub config: String,
    pub can_edit: bool,
}

/// Dateiendungen, die Euro-Office öffnen kann, mit Dokumenttyp
pub fn office_document_type(extension: &str) -> Option<&'static str> {
    Some(match extension.to_ascii_lowercase().as_str() {
        "doc" | "docx" | "docm" | "dot" | "dotx" | "odt" | "ott" | "rtf" | "txt" => "word",
        "xls" | "xlsx" | "xlsm" | "ods" | "ots" | "csv" => "cell",
        "ppt" | "pptx" | "ppsx" | "pps" | "odp" | "otp" => "slide",
        _ => return None,
    })
}

/// Dateiendungen, für die Euro-Office eine PDF-Vorschau erzeugt (Text und CSV
/// zeigt die Oberfläche direkt an)
pub fn office_previewable(extension: &str) -> bool {
    office_document_type(extension).is_some() && !matches!(extension.to_ascii_lowercase().as_str(), "txt" | "csv")
}

/// Dateiendungen, die Euro-Office bearbeiten und im selben Format speichern kann
pub fn office_editable(extension: &str) -> bool {
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "docx" | "docm" | "dotx" | "odt" | "ott" | "rtf" | "txt" | "xlsx" | "xlsm" | "ods" | "ots" | "csv"
            | "pptx" | "ppsx" | "odp" | "otp"
    )
}

pub fn extension_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i + 1 < name.len() => &name[i + 1..],
        _ => "",
    }
}

/// Zeichen ersetzen, die unter Windows (oder Linux) nicht in Dateinamen erlaubt sind.
/// Gilt auf beiden Systemen, damit die Namen überall gleich aussehen.
pub fn sanitize_file_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    let s = s.trim_start().to_string();
    if s.is_empty() || s == "." || s == ".." {
        "_".into()
    } else {
        s
    }
}

/// Endung eines Dateinamens, wie sie Laufwerk und Sync-Ordner verstehen
/// (höchstens 10 Zeichen, ohne Leerzeichen)
pub fn file_extension(filename: &str) -> Option<&str> {
    let (stem, ext) = filename.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty() && ext.len() <= 10 && !ext.contains(' ')).then_some(ext)
}

/// Dateiname eines Dokuments im Laufwerk und Sync-Ordner: Titel + Endung der
/// Originaldatei. Gleichnamige Dokumente einer Sammlung bekommen dort die
/// Dokument-ID angehängt; der Server vergleicht beim Hochladen mit diesem Namen.
pub fn drive_file_name(title: &str, original_filename: &str) -> String {
    let title = title.trim();
    let base = if title.is_empty() { original_filename } else { title };
    let mut name = sanitize_file_name(base);
    if let Some(ext) = file_extension(original_filename) {
        if !name.to_lowercase().ends_with(&format!(".{}", ext.to_lowercase())) {
            name.push('.');
            name.push_str(ext);
        }
    }
    name
}

/// Ergebnis einer vorbereiteten Wiederherstellung (der Server startet danach neu).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RestoreResult {
    pub documents: i64,
    /// Dokumentdateien, die im Backup fehlen
    pub missing_files: i64,
    /// Zeitpunkt des Backups
    pub created_at: Option<i64>,
}

/// Stand der Sicherung nach OneDrive
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct OneDriveStatus {
    /// Anwendungs-ID (Client) der eigenen App-Registrierung bei Microsoft
    pub client_id: String,
    /// Firmen-/Schulkonto statt privatem Microsoft-Konto
    pub business: bool,
    pub connected: bool,
    /// Automatisch sichern: täglich bzw. wöchentlich ab `hour` Uhr
    pub enabled: bool,
    pub weekly: bool,
    pub hour: i64,
    /// So viele Sicherungen bleiben erhalten
    pub keep: i64,
    /// Neue Sicherungen werden verschlüsselt
    pub encrypted: bool,
    pub last_success: Option<i64>,
    pub last_result: String,
    pub last_error: String,
    pub error_since: Option<i64>,
    /// Laufende Anmeldung
    pub login: Option<OneDriveLogin>,
    pub login_error: String,
    pub running: bool,
    pub restoring: bool,
    /// Aktueller Schritt
    pub phase: String,
    pub restore_error: String,
}

/// Anmeldung bei Microsoft: `code` auf der Seite `url` eingeben
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct OneDriveLogin {
    pub code: String,
    pub url: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OneDriveSettingsInput {
    pub client_id: Option<String>,
    pub business: Option<bool>,
    pub enabled: Option<bool>,
    pub weekly: Option<bool>,
    pub hour: Option<i64>,
    pub keep: Option<i64>,
    /// Passwort für verschlüsselte Sicherungen setzen; leer = Verschlüsselung aus
    pub password: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OneDriveRestoreInput {
    /// Nur für Sicherungen, deren Schlüssel der Server nicht kennt
    pub password: Option<String>,
}

/// Eine Sicherung in OneDrive
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct OneDriveBackup {
    pub name: String,
    pub created_at: i64,
    pub documents: i64,
    /// Datenbank und alle Dateien (Dateien teilen sich die Sicherungen)
    pub size: u64,
    /// Von dieser Installation
    pub own: bool,
    pub encrypted: bool,
    /// Verschlüsselt, und der Server kennt das Passwort nicht
    pub locked: bool,
}

// ---------------------------------------------------------------------------
// KI-Zugang (MCP)
// ---------------------------------------------------------------------------

/// Zugangsschlüssel für den MCP-Endpunkt (der Schlüssel selbst wird nur beim Anlegen gezeigt)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApiToken {
    pub id: i64,
    pub name: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    /// Darf Dokumente hochladen
    #[serde(default)]
    pub can_upload: bool,
    /// Darf Tags vergeben (nur hinzufügen)
    #[serde(default)]
    pub can_tag: bool,
    /// Darf Dokumente in Sammlungen einordnen und dafür Sammlungen anlegen
    #[serde(default)]
    pub can_file: bool,
    /// Darf ein fehlendes Dokumentdatum eintragen
    #[serde(default)]
    pub can_date: bool,
    /// Darf Dokumente bearbeiten (Titel, Notiz, Datum, Tags, Sammlungen)
    #[serde(default)]
    pub can_edit: bool,
    /// Darf Dokumente in den Papierkorb verschieben sowie Sammlungen, Tags, Schläge und Tiere löschen
    #[serde(default)]
    pub can_delete: bool,
    /// Darf Aufgaben der gemeinsamen Listen lesen, anlegen und abhaken
    #[serde(default)]
    pub can_todos: bool,
    /// Nur diese Sammlungen (samt Untersammlungen); `None` = alle nicht gesperrten
    #[serde(default)]
    pub collections: Option<Vec<i64>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ApiTokenInput {
    pub name: String,
    #[serde(default)]
    pub can_upload: bool,
    /// Ohne Angabe wie `can_upload` (ältere Desktop-Clients kennen nur dieses eine Recht)
    #[serde(default)]
    pub can_tag: Option<bool>,
    #[serde(default)]
    pub can_file: Option<bool>,
    #[serde(default)]
    pub can_date: Option<bool>,
    #[serde(default)]
    pub can_edit: bool,
    #[serde(default)]
    pub can_delete: bool,
    /// Darf Aufgaben der gemeinsamen Listen lesen, anlegen und abhaken
    #[serde(default)]
    pub can_todos: bool,
    /// Nur diese Sammlungen (samt Untersammlungen); `None` = alle
    #[serde(default)]
    pub collections: Option<Vec<i64>>,
}

/// Berechtigung eines bestehenden Zugangsschlüssels ändern
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ApiTokenUpdate {
    #[serde(default)]
    pub can_upload: Option<bool>,
    #[serde(default)]
    pub can_tag: Option<bool>,
    #[serde(default)]
    pub can_file: Option<bool>,
    #[serde(default)]
    pub can_date: Option<bool>,
    #[serde(default)]
    pub can_edit: Option<bool>,
    #[serde(default)]
    pub can_delete: Option<bool>,
    #[serde(default)]
    pub can_todos: Option<bool>,
}

/// Sammlungen eines bestehenden Zugangsschlüssels festlegen; `None` = alle
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ApiTokenScope {
    #[serde(default)]
    pub collections: Option<Vec<i64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApiTokenCreated {
    #[serde(flatten)]
    pub info: ApiToken,
    pub token: String,
}

// ---------------------------------------------------------------------------
// E-Mail
// ---------------------------------------------------------------------------

/// Verweis auf eine E-Mail (z. B. in einer Konversation)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EmailRef {
    pub id: i64,
    pub subject: String,
    pub sender: String,
    /// Unix-Zeit
    pub sent_at: Option<i64>,
}

/// E-Mail-Angaben zu einem Dokument: bei einer Mail Kopfdaten, Anhänge und
/// Konversation; bei einem Anhang die Mails, an denen er hängt.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct EmailInfo {
    pub email: Option<EmailHeader>,
    #[serde(default)]
    pub attachments: Vec<DocumentSummary>,
    /// Alle Mails der Konversation in zeitlicher Reihenfolge (inkl. dieser)
    #[serde(default)]
    pub thread: Vec<EmailRef>,
    /// Mails, an denen dieses Dokument als Anhang hängt
    #[serde(default)]
    pub attached_to: Vec<EmailRef>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct EmailHeader {
    pub subject: String,
    pub sender: String,
    pub recipients: String,
    pub cc: String,
    pub sent_at: Option<i64>,
}

/// IMAP-Postfach (das Passwort wird nie ausgeliefert)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MailAccount {
    pub id: i64,
    pub name: String,
    pub host: String,
    pub port: i64,
    pub username: String,
    pub has_password: bool,
    pub enabled: bool,
    pub interval_min: i64,
    pub collection_id: Option<i64>,
    pub last_run: Option<i64>,
    pub last_error: Option<String>,
    /// Beim letzten Abruf übernommene Mails
    pub last_imported: i64,
    pub running: bool,
    /// Fortschritt eines laufenden Abrufs
    #[serde(default)]
    pub progress: Option<MailProgress>,
    pub folders: Vec<MailFolder>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MailProgress {
    /// Lesbarer Ordnername
    pub folder: String,
    /// Ordner n von m
    pub folder_index: i64,
    pub folder_count: i64,
    /// Was gerade passiert, z. B. „Mails prüfen“
    pub phase: String,
    pub done: i64,
    pub total: i64,
    /// Bisher übernommene Mails in diesem Abruf
    pub imported: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MailFolder {
    pub name: String,
    /// "all" | "replies"
    pub mode: String,
    /// Feste Sammlung für diesen Ordner; sonst die des Postfachs
    pub collection_id: Option<i64>,
    /// Ohne feste Sammlung: eigene Unter-Sammlung (Name des Ordners) in der
    /// Sammlung des Postfachs anlegen statt direkt dort ablegen
    #[serde(default = "yes")]
    pub own_collection: bool,
}

fn yes() -> bool {
    true
}

/// Name der Unter-Sammlung für einen IMAP-Ordner:
/// `INBOX` → „Posteingang“, `[Gmail]/Gesendet` → „Gesendet“, `INBOX.Rechnungen` → „Rechnungen“
pub fn mail_folder_collection_name(name: &str) -> String {
    let label = imap_folder_label(name);
    if label.eq_ignore_ascii_case("INBOX") {
        return "Posteingang".into();
    }
    let leaf = match label.rsplit_once('/') {
        Some((_, l)) => l,
        None => match label.get(..6) {
            Some(p) if p.eq_ignore_ascii_case("INBOX.") => &label[6..],
            _ => &label,
        },
    };
    let leaf = leaf.trim();
    if leaf.is_empty() { label.trim().to_string() } else { leaf.to_string() }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MailAccountInput {
    pub name: Option<String>,
    pub host: Option<String>,
    pub port: Option<i64>,
    pub username: Option<String>,
    /// Leer/fehlend = unverändert
    pub password: Option<String>,
    pub enabled: Option<bool>,
    pub interval_min: Option<i64>,
    /// 0 = keine
    pub collection_id: Option<i64>,
    /// Ersetzt die Ordnerliste
    pub folders: Option<Vec<MailFolder>>,
}

/// Mails (samt Anhängen) von einer Sammlung in eine andere verschieben
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MailMove {
    pub from: i64,
    /// 0 = nur aus `from` entfernen
    pub to: i64,
}

/// Verknüpfungen eines Dokuments
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DocumentLinks {
    pub parent: Option<DocumentSummary>,
    pub children: Vec<DocumentSummary>,
    /// Verweise (gegenseitig)
    pub related: Vec<DocumentSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkInput {
    pub target: i64,
    /// "child": Ziel wird Unterdokument; "parent": Ziel wird übergeordnet; "related": Verweis
    pub kind: String,
}

/// Ordner auf dem Mailserver
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServerFolder {
    pub name: String,
    /// "sent", "inbox", "drafts", "trash", "junk", "archive" oder ""
    pub special: String,
}

/// IMAP-Ordnername (modifiziertes UTF-7, RFC 3501) lesbar machen: `B&APw-ro` → `Büro`
pub fn imap_folder_label(name: &str) -> String {
    fn b64(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b',' => 63,
            _ => return None,
        } as u32)
    }
    let mut out = String::new();
    let mut rest = name;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let Some(end) = after.find('-') else {
            out.push_str(&rest[i..]);
            return out;
        };
        let enc = &after[..end];
        if enc.is_empty() {
            out.push('&');
        } else {
            let (mut bits, mut n, mut units) = (0u32, 0u32, Vec::new());
            for c in enc.bytes() {
                let Some(v) = b64(c) else { return name.to_string() };
                bits = (bits << 6) | v;
                n += 6;
                if n >= 16 {
                    n -= 16;
                    units.push(((bits >> n) & 0xffff) as u16);
                }
            }
            out.push_str(&String::from_utf16_lossy(&units));
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn imap_utf7() {
        assert_eq!(super::imap_folder_label("B&APw-ro"), "Büro");
        assert_eq!(super::imap_folder_label("INBOX"), "INBOX");
        assert_eq!(super::imap_folder_label("A&-B"), "A&B");
        assert_eq!(super::imap_folder_label("Gel&APY-schte Elemente"), "Gelöschte Elemente");
        assert_eq!(super::imap_folder_label("&ZeVnLIqe-"), "日本語");
        assert_eq!(super::mail_folder_collection_name("INBOX"), "Posteingang");
        assert_eq!(super::mail_folder_collection_name("[Gmail]/Gesendet"), "Gesendet");
        assert_eq!(super::mail_folder_collection_name("INBOX.Rechnungen"), "Rechnungen");
        assert_eq!(super::mail_folder_collection_name("Gel&APY-schte Elemente"), "Gelöschte Elemente");
    }
}

/// Eine laufende Hintergrundaufgabe des Servers
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BackgroundTask {
    pub id: u64,
    /// `document`, `mail`, `preview`, `index` oder `blink`
    pub kind: String,
    /// Worum es geht, z. B. der Dokumenttitel oder das Postfach
    pub title: String,
    /// Was gerade passiert, z. B. „Text erkennen“
    pub phase: String,
    /// Unix-Sekunden
    pub started_at: i64,
    /// Dokument, um das es geht (zum Öffnen)
    pub document_id: Option<i64>,
}

/// Laufende Hintergrundaufgaben und Warteschlange
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BackgroundTasks {
    pub tasks: Vec<BackgroundTask>,
    /// Dokumente, die auf ihre Verarbeitung warten
    pub queued: i64,
    /// Serverzeit (Unix-Sekunden), für die Laufzeit der Aufgaben
    pub now: i64,
}

// ---------------------------------------------------------------------------
// Blink-Kameras: Aufnahme auf Zuruf
// ---------------------------------------------------------------------------

/// Eine Kamera im Blink-Konto (vom Kamera-Helfer gemeldet)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BlinkCamera {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub network_id: i64,
    pub name: String,
    /// `camera` (mit Sync-Modul), `mini` oder `doorbell`
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub serial: String,
}

/// Stand der Blink-Anbindung. Mit Blink spricht der Kamera-Helfer (blinki) im
/// Heimnetz, Büro verteilt nur die Aufträge und legt die Videos ab.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BlinkStatus {
    /// Der Helfer hat sich in den letzten 90 Sekunden gemeldet
    pub helper_online: bool,
    pub helper_seen_at: Option<i64>,
    pub helper_version: Option<String>,
    /// Ein Schlüssel für den Helfer ist eingerichtet
    pub has_helper_key: bool,
    pub helper_created_at: Option<i64>,
    /// Kameras, die der Helfer zuletzt gemeldet hat
    pub cameras: Vec<BlinkCamera>,
    /// Länge einer Aufnahme in Sekunden
    pub duration_secs: i64,
    /// Ziel-Sammlung (ohne: Eingang)
    pub collection_id: Option<i64>,
    /// Kamera, wenn der Aufruf keine nennt ("" = alle)
    pub camera: String,
    /// Ein Schlüssel für den Auslöser ist eingerichtet
    pub has_trigger: bool,
    pub trigger_created_at: Option<i64>,
    pub last_trigger_at: Option<i64>,
    pub last_error: Option<String>,
    /// Kameras, die gerade aufnehmen (oder auf den Helfer warten)
    pub recording: Vec<String>,
    /// ffmpeg ist auf dem Server vorhanden (zum Umwandeln in MP4)
    pub ffmpeg: bool,
}

/// Aufnahme-Einstellungen ändern (nur gesetzte Felder)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BlinkSettingsInput {
    pub duration_secs: Option<i64>,
    /// 0 = Eingang
    pub collection_id: Option<i64>,
    pub camera: Option<String>,
}

/// Neuer Schlüssel für den Auslöser oder den Helfer (wird nur einmal angezeigt)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BlinkTriggerKey {
    pub token: String,
}

/// Aufnahme starten (aus der Oberfläche)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BlinkRecordInput {
    /// Kameraname ("" = Standard aus den Einstellungen)
    pub camera: String,
    pub seconds: Option<i64>,
}

// ---------------------------------------------------------------------------
// Landwirtschaft: Schläge und Tiere
// ---------------------------------------------------------------------------

/// Art eines Betriebsobjekts: Schlag (Feldstück)
pub const FARM_FIELD: &str = "field";
/// Art eines Betriebsobjekts: Tier
pub const FARM_ANIMAL: &str = "animal";

/// Schlag oder Tier, dem Dokumente zugeordnet werden
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FarmObject {
    pub id: i64,
    /// [`FARM_FIELD`] oder [`FARM_ANIMAL`]
    pub kind: String,
    pub name: String,
    /// Schlag: Feldblock / FLIK; Tier: Ohrmarke
    pub number: String,
    /// Schlag: Fläche in Hektar
    pub area: Option<f64>,
    /// Schlag: aktuelle Kultur
    pub crop: String,
    /// Tier: Tierart / Rasse
    pub species: String,
    /// Tier: leer, „weiblich“, „männlich“ oder „kastriert“
    pub sex: String,
    /// Tier: Geburtsdatum `YYYY-MM-DD`
    pub birth_date: Option<String>,
    pub note: String,
    /// Schlag abgegeben bzw. Tier abgegangen
    pub archived: bool,
    pub document_count: i64,
}

impl FarmObject {
    pub fn is_field(&self) -> bool {
        self.kind == FARM_FIELD
    }

    /// Name, bei Bedarf mit Nummer: „Berta (DE 01 234 56789)“
    pub fn label(&self) -> String {
        if self.number.trim().is_empty() || self.name.contains(self.number.trim()) {
            self.name.clone()
        } else {
            format!("{} ({})", self.name, self.number.trim())
        }
    }
}

/// Anlegen bzw. Ändern eines Schlags oder Tiers (alle Felder werden übernommen)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FarmObjectInput {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub number: String,
    #[serde(default)]
    pub area: Option<f64>,
    #[serde(default)]
    pub crop: String,
    #[serde(default)]
    pub species: String,
    #[serde(default)]
    pub sex: String,
    #[serde(default)]
    pub birth_date: Option<String>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub archived: bool,
}

impl From<&FarmObject> for FarmObjectInput {
    fn from(o: &FarmObject) -> Self {
        FarmObjectInput {
            kind: o.kind.clone(),
            name: o.name.clone(),
            number: o.number.clone(),
            area: o.area,
            crop: o.crop.clone(),
            species: o.species.clone(),
            sex: o.sex.clone(),
            birth_date: o.birth_date.clone(),
            note: o.note.clone(),
            archived: o.archived,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FarmEnabled {
    pub enabled: bool,
}

/// Fläche je Kultur (nur bewirtschaftete Schläge)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CropStat {
    /// Leer = ohne Angabe
    pub crop: String,
    pub fields: i64,
    pub area: f64,
}

/// Bestand je Tierart (ohne abgegangene Tiere)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SpeciesStat {
    /// Leer = ohne Angabe
    pub species: String,
    pub count: i64,
    pub female: i64,
    pub male: i64,
    pub castrated: i64,
    /// Jünger als ein Jahr (laut Geburtsdatum)
    pub young: i64,
}

/// Dokument mit seinen Schlägen bzw. Tieren
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FarmDocument {
    #[serde(flatten)]
    pub doc: DocumentBrief,
    pub farm_ids: Vec<i64>,
}

/// Betriebs-Übersicht (`GET /api/farm/dashboard`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FarmDashboard {
    /// Bewirtschaftete Schläge und ihre Fläche in Hektar
    pub fields: i64,
    pub area: f64,
    /// Schläge ohne Flächenangabe
    pub fields_without_area: i64,
    pub crops: Vec<CropStat>,
    pub animals: i64,
    pub species: Vec<SpeciesStat>,
    /// Abgegebene Schläge bzw. abgegangene Tiere
    pub archived_fields: i64,
    pub archived_animals: i64,
    /// Schläge und Tiere ohne ein einziges Dokument (höchstens 12)
    pub without_documents: Vec<FarmObject>,
    pub without_documents_count: i64,
    /// Zuletzt hinzugefügte Dokumente mit Schlag oder Tier
    pub recent: Vec<FarmDocument>,
    /// Neue Dokumente der letzten 30 Tage ohne Schlag oder Tier (höchstens 8)
    pub unassigned: Vec<DocumentBrief>,
    pub unassigned_count: i64,
}

/// Was ein Import mit einer Zeile macht bzw. gemacht hat
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FarmImportRow {
    /// Zeile in der Datei (ab 1, Kopfzeile mitgezählt)
    pub line: usize,
    /// `new`, `update`, `same` oder `error`
    pub action: String,
    /// Vorhandener Schlag bzw. vorhandenes Tier (bei `update` und `same`)
    pub id: Option<i64>,
    pub name: String,
    pub number: String,
    /// Kurzinfo bzw. geänderte Felder („Fläche 2,5 → 2,75“)
    pub details: String,
    /// Fehler oder Hinweis (z. B. unbekanntes Geschlecht)
    pub message: String,
}

/// Ergebnis von `POST /api/farm/import` (Vorschau oder Übernahme)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FarmImport {
    /// [`FARM_FIELD`] oder [`FARM_ANIMAL`] (erkannt oder vorgegeben)
    pub kind: String,
    /// Erkanntes Format, z. B. „CSV (Semikolon)“ oder „Excel“
    pub format: String,
    /// Erkannte Spalten: „Spalte in der Datei → Feld“
    pub columns: Vec<String>,
    /// Spalten, mit denen nichts geschieht
    pub ignored: Vec<String>,
    pub rows: Vec<FarmImportRow>,
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub failed: usize,
    /// `false` = nur Vorschau, nichts gespeichert
    pub applied: bool,
}

/// Zugang zu HI-Tier (`GET /api/farm/hit`); die PIN wird nie ausgeliefert
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct HitSettings {
    /// Betriebsnummer, 15-stellig (leer = nicht eingerichtet)
    pub bnr: String,
    /// Mitbenutzerkennung, i. d. R. „0“
    pub mbn: String,
    /// PIN ist gespeichert
    pub has_pin: bool,
    /// Testsystem statt Produktion
    pub test: bool,
    /// Letzter übernommener Abruf (`JJJJ-MM-TT`)
    pub last_sync: Option<String>,
    /// Täglich automatisch abrufen und übernehmen (braucht gespeicherte PIN)
    pub auto: bool,
    /// Ab dieser Stunde (deutsche Zeit, 0–23)
    pub auto_hour: i64,
    /// Letzter automatischer Abruf (Unix-Zeit)
    pub auto_last_run: Option<i64>,
    /// Fehler des letzten automatischen Abrufs (leer = erfolgreich)
    pub auto_error: String,
    /// Ergebnis des letzten automatischen Abrufs, z. B. „2 neu, 1 geändert“
    pub auto_result: String,
}

/// Zugang ändern (`PUT /api/farm/hit`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct HitSettingsInput {
    #[serde(default)]
    pub bnr: String,
    #[serde(default)]
    pub mbn: String,
    /// `None` = gespeicherte PIN behalten, `""` = löschen, sonst speichern
    #[serde(default)]
    pub pin: Option<String>,
    #[serde(default)]
    pub test: bool,
    #[serde(default)]
    pub auto: bool,
    #[serde(default = "default_auto_hour")]
    pub auto_hour: i64,
}

fn default_auto_hour() -> i64 {
    5
}

/// Bestandsregister abrufen (`POST /api/farm/hit/fetch`): Vorschau oder Übernahme
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct HitFetch {
    /// PIN für diesen Abruf; leer = gespeicherte verwenden
    #[serde(default)]
    pub pin: String,
    /// Abgänge seit diesem Tag einbeziehen (`JJJJ-MM-TT`); leer = nur der heutige Bestand
    #[serde(default)]
    pub since: String,
    /// `false` = nur Vorschau
    #[serde(default)]
    pub apply: bool,
}

// ---------------------------------------------------------------------------
// Aufgaben (To-dos) – nicht zu verwechseln mit [`BackgroundTask`]
// ---------------------------------------------------------------------------

/// Spalte im Board einer Liste. „Erledigt“ ist keine Spalte, sondern folgt aus [`Todo::done_at`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TodoColumn {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TodoList {
    pub id: i64,
    pub name: String,
    pub color: Option<String>,
    /// Nur der angemeldete Benutzer sieht sie
    #[serde(default)]
    pub private: bool,
    /// Gruppe in der Seitenleiste, leer = keine
    #[serde(default)]
    pub group: String,
    /// Mindestens eine, in Anzeigereihenfolge
    pub columns: Vec<TodoColumn>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TodoStep {
    pub title: String,
    #[serde(default)]
    pub done: bool,
}

/// Verknüpftes Dokument einer Aufgabe
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TodoDocument {
    pub id: i64,
    pub title: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Todo {
    pub id: i64,
    pub list_id: i64,
    /// Spalte im Board (bei erledigten: die, in die sie beim Wiederöffnen zurückkehrt)
    pub column_id: i64,
    pub title: String,
    pub note: String,
    /// Fällig am `YYYY-MM-DD`
    pub due: Option<String>,
    /// Erinnerung `YYYY-MM-DDTHH:MM` in deutscher Zeit
    #[serde(default)]
    pub remind: Option<String>,
    /// In der Benachrichtigung verschoben: Dann wird der angemeldete Benutzer noch einmal erinnert (wie `remind`)
    #[serde(default)]
    pub remind_again: Option<String>,
    pub starred: bool,
    /// Wiederholung, siehe [`parse_repeat`]
    #[serde(default)]
    pub repeat: Option<String>,
    /// Zuständiger Benutzer oder [`MAIN_ASSIGNEE`]
    #[serde(default)]
    pub assignee_id: Option<i64>,
    /// Tag `YYYY-MM-DD`, für den die Aufgabe in „Mein Tag“ des angemeldeten Benutzers steht
    pub my_day: Option<String>,
    pub created_at: i64,
    pub done_at: Option<i64>,
    pub steps: Vec<TodoStep>,
    /// Ohne Dokumente im Papierkorb
    pub documents: Vec<TodoDocument>,
    /// Schläge und Tiere
    pub farm_ids: Vec<i64>,
}

impl Todo {
    pub fn is_done(&self) -> bool {
        self.done_at.is_some()
    }
    /// Worauf „Geplant“ sortiert: Fälligkeit, sonst Erinnerung (`YYYY-MM-DD`, ggf. mit `THH:MM`)
    pub fn planned(&self) -> Option<&str> {
        self.due.as_deref().or(self.remind.as_deref())
    }
    /// Offen und fällig (heute oder früher)
    pub fn is_due(&self, today: &str) -> bool {
        !self.is_done() && self.due.as_deref().is_some_and(|d| d <= today)
    }
    /// Gehört in „Mein Tag“ von Benutzer `me`: dafür vorgemerkt oder fällig (und niemand anderem zugewiesen)
    pub fn in_my_day(&self, today: &str, me: i64) -> bool {
        self.my_day.as_deref() == Some(today) || (self.is_due(today) && self.concerns(me))
    }
    /// Benutzer `me` oder niemandem zugewiesen
    pub fn concerns(&self, me: i64) -> bool {
        self.assignee_id.is_none_or(|a| a == assignee_of(me))
    }
}

/// Wie die Dokumentsuche (`sw.js`): Groß-/Kleinschreibung und Umlaute sind egal, „Dünger“ = „duenger“ = „dunger“
pub fn fold(s: &str) -> String {
    s.to_lowercase()
        .replace('ß', "ss")
        .replace(['ä', 'á', 'à', 'â'], "a")
        .replace(['ö', 'ó', 'ò', 'ô'], "o")
        .replace(['ü', 'ú', 'ù', 'û'], "u")
        .replace(['é', 'è', 'ê', 'ë'], "e")
        .replace("ae", "a")
        .replace("oe", "o")
        .replace("ue", "u")
}

/// Wiederholung einer Aufgabe: Anzahl und Einheit `d` (Tage), `w` (Wochen), `m` (Monate) oder
/// `y` (Jahre), z. B. `2w`; `1t` = jeden Werktag (Montag bis Freitag)
pub fn parse_repeat(s: &str) -> Option<(u32, char)> {
    let unit = s.chars().last()?;
    let digits = &s[..s.len() - unit.len_utf8()];
    let n = digits.parse().ok().filter(|_| digits.bytes().all(|b| b.is_ascii_digit()))?;
    let max = match unit {
        'd' => 365,
        'w' => 52,
        'm' => 60,
        'y' => 20,
        't' => 1,
        _ => return None,
    };
    (1..=max).contains(&n).then_some((n, unit))
}

/// Hauptanmeldung als Zuständige einer Aufgabe (0 heißt beim Ändern schon „niemand“)
pub const MAIN_ASSIGNEE: i64 = -1;

/// Benutzer `user` (0 = Hauptanmeldung) als Zuständiger
pub fn assignee_of(user: i64) -> i64 {
    if user == 0 { MAIN_ASSIGNEE } else { user }
}

/// Zur Auswahl als Zuständiger: Benutzer und, sobald es welche gibt, die Hauptanmeldung ([`MAIN_ASSIGNEE`])
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TodoUser {
    pub id: i64,
    pub name: String,
    pub active: bool,
}

/// `GET /api/todos`: alle Listen, alle offenen und die zuletzt erledigten Aufgaben
/// (offene in der Reihenfolge ihrer Liste, danach erledigte, neueste zuerst)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Todos {
    pub lists: Vec<TodoList>,
    /// Benutzer, denen sich Aufgaben zuweisen lassen (gesperrte nur zur Anzeige)
    #[serde(default)]
    pub users: Vec<TodoUser>,
    pub todos: Vec<Todo>,
}

/// Aufgabe anlegen (`POST /api/todos`); sie kommt an den Anfang der Liste
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TodoInput {
    pub title: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub steps: Vec<TodoStep>,
    /// Wiederholung, siehe [`parse_repeat`]. Ohne Datum wird die Aufgabe heute fällig.
    #[serde(default)]
    pub repeat: Option<String>,
    /// Ohne Angabe die erste Liste
    #[serde(default)]
    pub list_id: Option<i64>,
    /// Ohne Angabe die erste Spalte
    #[serde(default)]
    pub column_id: Option<i64>,
    #[serde(default)]
    pub due: Option<String>,
    /// Erinnerung `YYYY-MM-DDTHH:MM` in deutscher Zeit
    #[serde(default)]
    pub remind: Option<String>,
    #[serde(default)]
    pub starred: bool,
    #[serde(default)]
    pub my_day: Option<String>,
    /// Zuständiger Benutzer oder [`MAIN_ASSIGNEE`]
    #[serde(default)]
    pub assignee_id: Option<i64>,
    #[serde(default)]
    pub document_ids: Vec<i64>,
    #[serde(default)]
    pub farm_ids: Vec<i64>,
}

/// Aufgabe ändern (`PATCH /api/todos/{id}`); nur angegebene Felder
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TodoUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// In eine andere Liste (dort in die erste Spalte)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_id: Option<i64>,
    /// Leer = kein Datum (beendet auch die Wiederholung)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    /// Erinnerung `YYYY-MM-DDTHH:MM` in deutscher Zeit; leer = keine
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remind: Option<String>,
    /// Wiederholung, siehe [`parse_repeat`]; leer = keine. Ohne Datum wird die Aufgabe heute fällig.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starred: Option<bool>,
    /// Leer = aus „Mein Tag“ nehmen
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub my_day: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<bool>,
    /// Zuständiger Benutzer; 0 = niemand, [`MAIN_ASSIGNEE`] = Hauptanmeldung
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee_id: Option<i64>,
    /// Ersetzt alle Teilschritte
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<TodoStep>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_documents: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_documents: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_farm: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_farm: Vec<i64>,
}

/// Karte im Board verschieben (`POST /api/todos/{id}/move`); öffnet erledigte wieder
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TodoMove {
    pub column_id: i64,
    /// Vor diese Aufgabe derselben Liste; ohne Angabe ans Ende
    #[serde(default)]
    pub before: Option<i64>,
}

/// Liste anlegen oder ändern (`/api/todo-lists`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TodoListInput {
    #[serde(default)]
    pub name: Option<String>,
    /// Leer = keine Farbe
    #[serde(default)]
    pub color: Option<String>,
    /// Nur für den angemeldeten Benutzer sichtbar
    #[serde(default)]
    pub private: Option<bool>,
    /// Leer = keine Gruppe
    #[serde(default)]
    pub group: Option<String>,
}

/// Import aus Microsoft To Do (`GET /api/todo-import`), je angemeldeter Person
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TodoImport {
    /// Anwendungs-ID eingetragen (dieselbe wie für die Sicherung nach OneDrive)
    pub ready: bool,
    pub business: bool,
    /// Laufende Anmeldung
    pub login: Option<OneDriveLogin>,
    /// Aufgaben werden gerade geholt: aktueller Schritt
    pub phase: String,
    pub error: String,
    /// Geholt und bereit zur Auswahl
    pub lists: Option<Vec<TodoImportList>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TodoImportList {
    pub id: String,
    pub name: String,
    /// Offene und erledigte Aufgaben, die noch nicht importiert sind
    pub open: i64,
    pub done: i64,
    pub known: i64,
}

/// Anmeldung beginnen (`POST /api/todo-import`)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TodoImportStart {
    /// Firmen-/Schulkonto statt privatem Microsoft-Konto
    pub business: bool,
}

/// Ausgewähltes übernehmen (`POST /api/todo-import/run`)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TodoImportInput {
    pub lists: Vec<String>,
    /// Auch erledigte Aufgaben
    #[serde(default)]
    pub done: bool,
    /// In private Listen
    #[serde(default)]
    pub private: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TodoImportResult {
    pub todos: i64,
    /// Neu angelegte Listen
    pub lists: i64,
    /// Wiederholung nur annähernd übernommen (steht in der Notiz)
    pub adjusted: i64,
    /// Aufgaben mit Anhängen, die in Microsoft To Do bleiben (steht in der Notiz)
    pub attachments: i64,
}

/// Lassen sich Aufgaben aus einem Foto lesen? (`GET /api/todo-photo`)
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct TodoPhotoStatus {
    pub ocr: bool,
}

/// Auf einem Foto erkannte Aufgabe (`POST /api/todo-photo`, mit `?handwriting=true` für Handschrift)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TodoFound {
    pub title: String,
    /// Kästchen auf dem Zettel schon angekreuzt
    #[serde(default)]
    pub done: bool,
}

/// Spalte anlegen (`POST /api/todo-lists/{id}/columns`) oder ändern (`PATCH /api/todo-columns/{id}`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TodoColumnInput {
    #[serde(default)]
    pub name: Option<String>,
    /// Neue Stelle in der Reihenfolge (ab 0)
    #[serde(default)]
    pub index: Option<usize>,
}

/// Ort der Wettervorhersage (`PUT /api/farm/weather/place`, Treffer von `GET /api/farm/places`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WeatherPlace {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

/// Wetter jetzt (letzte volle Stunde)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WeatherNow {
    /// Symbol von Bright Sky, z. B. `clear-day`, `rain` (leer = unbekannt)
    pub icon: String,
    pub temperature: Option<f64>,
    /// Relative Luftfeuchte in %
    pub humidity: Option<f64>,
    /// km/h
    pub wind: Option<f64>,
}

/// Vorhersage für einen Tag (deutsche Zeit)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WeatherDay {
    /// `JJJJ-MM-TT`
    pub date: String,
    pub icon: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Niederschlag in mm (Summe) und höchste stündliche Wahrscheinlichkeit in %
    pub rain: Option<f64>,
    pub rain_probability: Option<f64>,
    /// Höchste Windgeschwindigkeit und stärkste Böe in km/h
    pub wind: Option<f64>,
    pub gusts: Option<f64>,
    /// Sonnenschein in Stunden
    pub sunshine: Option<f64>,
}

/// Amtliche Warnung des Deutschen Wetterdienstes
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WeatherAlert {
    pub headline: String,
    pub description: String,
    /// Unix-Zeit
    pub onset: Option<i64>,
    pub expires: Option<i64>,
}

/// Wetter für die Betriebs-Übersicht (`GET /api/farm/weather`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FarmWeather {
    /// `None` = noch kein Ort gewählt
    pub place: Option<WeatherPlace>,
    pub now: Option<WeatherNow>,
    pub days: Vec<WeatherDay>,
    pub alerts: Vec<WeatherAlert>,
    /// Stand der Daten (Unix-Zeit)
    pub updated_at: Option<i64>,
    /// Letzter Abruf fehlgeschlagen (leer = in Ordnung); `days` ist dann ggf. veraltet
    pub error: String,
}

/// Eine Meldung aus einem RSS- oder Atom-Feed
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct NewsItem {
    pub title: String,
    pub url: String,
    /// Name der Quelle, z. B. „agrarheute.com“
    pub source: String,
    pub published: Option<i64>,
}

/// Nachrichten für die Betriebs-Übersicht (`GET /api/farm/news`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FarmNews {
    pub feeds: Vec<String>,
    /// Neueste zuerst
    pub items: Vec<NewsItem>,
    /// Quellen, die sich nicht abrufen ließen: „agrarheute.com: HTTP 404“
    pub errors: Vec<String>,
}

/// Nachrichtenquellen ändern (`PUT /api/farm/news/feeds`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FarmFeeds {
    pub feeds: Vec<String>,
}

/// Anlässe für Push-Benachrichtigungen (je Gerät)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PushEvents {
    /// Neue Blink-Aufnahme
    pub blink: bool,
    /// Sicherung nach OneDrive fehlgeschlagen
    pub backup: bool,
    /// Neue Dokumente
    pub documents: bool,
    /// Neue Dokumente nur aus diesen Sammlungen (samt Untersammlungen), 0 = Eingang
    /// (ohne Sammlung); `None` = überall
    #[serde(default)]
    pub documents_in: Option<Vec<i64>>,
    /// Aufgabe zugewiesen, morgens fällige Aufgaben (fehlt bei älteren Anmeldungen)
    #[serde(default = "yes")]
    pub todos: bool,
    /// Arbeitszeit läuft auffällig lange (fehlt bei älteren Anmeldungen)
    #[serde(default = "yes")]
    pub work: bool,
}

impl Default for PushEvents {
    fn default() -> Self {
        PushEvents { blink: true, backup: true, documents: true, documents_in: None, todos: true, work: true }
    }
}

/// Browser für Push-Benachrichtigungen anmelden (Angaben aus `PushSubscription`)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushDeviceInput {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    pub name: String,
    #[serde(default)]
    pub events: PushEvents,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushEndpoint {
    pub endpoint: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PushStatus {
    /// Öffentlicher Schlüssel des Servers (base64url)
    pub public_key: String,
    pub devices: Vec<PushDevice>,
}

/// Für Benachrichtigungen angemeldetes Gerät
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushDevice {
    pub name: String,
    pub created_at: i64,
    pub last_sent_at: Option<i64>,
    pub last_error: Option<String>,
}

/// Eintrag im Verlauf: wer wann was geändert hat
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Change {
    pub id: i64,
    pub at: i64,
    /// Benutzer, „Hauptanmeldung“, „KI-Zugang …“, „Postfach“ …
    pub actor: String,
    /// `document`, `collection`, `tag`, `farm`, `person`, `todo`, `todo_list` oder `user`
    pub kind: String,
    pub object_id: i64,
    /// Name des Objekts vor der Änderung
    pub title: String,
    /// Geändertes Feld bzw. Ereignis, z. B. `title`, `collection`, `created`
    pub field: String,
    /// Nummer der Sammlung, des Dokuments, Tags … um das es geht
    pub ref_id: Option<i64>,
    /// `None` = vorher leer bzw. nicht zugeordnet
    pub old: Option<String>,
    pub new: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ChangeList {
    /// Neueste zuerst
    pub items: Vec<Change>,
    pub more: bool,
    /// Alle, die etwas geändert haben
    pub actors: Vec<String>,
}

/// Bankkonten (FinTS): Zugänge, Konten und Stand laufender Abrufe (nur Verwalter)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BankOverview {
    /// Produkt-ID der Deutschen Kreditwirtschaft (leer = fehlt noch)
    pub product_id: String,
    pub connections: Vec<BankConnection>,
    pub accounts: Vec<BankAccount>,
}

/// Zugang zu einer Bank (die PIN wird nie ausgeliefert)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BankConnection {
    pub id: i64,
    pub name: String,
    pub blz: String,
    /// Leer: Zugangsdaten fehlen (z. B. nach einer Wiederherstellung)
    pub username: String,
    pub has_pin: bool,
    /// Täglich abrufen (nur mit gespeicherter PIN)
    pub auto: bool,
    /// Automatischer Abruf ruht, bis jemand selbst abruft
    pub needs_user: bool,
    pub last_run: Option<i64>,
    pub last_success: Option<i64>,
    pub last_error: Option<String>,
    /// Neue Buchungen beim letzten Abruf
    pub last_new: i64,
    /// TAN-Verfahren, die die Bank erlaubt (bekannt nach der ersten Anmeldung)
    pub tan_methods: Vec<BankTanMethod>,
    pub tan_method: String,
    /// Name des TAN-Geräts, falls das Verfahren einen braucht
    pub tan_medium: String,
    /// Laufender Abruf
    pub run: Option<BankRun>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BankTanMethod {
    pub id: String,
    pub name: String,
    pub needs_medium: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BankRun {
    /// Was gerade passiert
    pub phase: String,
    /// Die Bank wartet auf eine TAN oder Freigabe
    pub challenge: Option<BankChallenge>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BankChallenge {
    /// Text der Bank (ohne Formatierung)
    pub text: String,
    /// TAN eintippen; sonst Freigabe in der App
    pub typed: bool,
    /// Freigabe muss in Büro bestätigt werden, weil die Bank kein selbsttätiges Nachfragen erlaubt
    pub confirm: bool,
    /// Bild für die TAN-App als `data:`-Adresse
    pub image: Option<String>,
    /// Die vorige TAN wurde abgelehnt
    pub rejected: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BankAccount {
    pub id: i64,
    pub connection_id: i64,
    pub name: String,
    pub owner: String,
    pub iban: String,
    pub number: String,
    pub currency: String,
    /// Beträge in Hundertsteln
    pub balance: Option<i64>,
    pub balance_date: Option<String>,
    pub available: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BankTransaction {
    pub id: i64,
    pub account_id: i64,
    pub date: String,
    pub value_date: Option<String>,
    /// In Hundertsteln, negativ = Abbuchung
    pub amount: i64,
    pub currency: String,
    /// Gegenseite
    pub name: String,
    pub iban: String,
    pub purpose: String,
    pub posting_text: String,
    pub end_to_end: String,
    pub mandate: String,
    pub creditor: String,
    /// Vorgemerkt, noch nicht gebucht
    pub pending: bool,
    #[serde(default)]
    pub contract_id: Option<i64>,
    /// Von Hand zugeordnet (ohne Vertrag: gehört zu keinem)
    #[serde(default)]
    pub contract_manual: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BankTransactions {
    pub items: Vec<BankTransaction>,
    pub total: i64,
    /// Summe der Eingänge und Ausgänge aller Treffer in Euro (ohne Vorgemerktes)
    pub income: i64,
    pub expenses: i64,
}

/// Bank aus dem Verzeichnis der FinTS-Zugänge
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BankInfo {
    pub blz: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BankSettingsInput {
    pub product_id: String,
}

/// Zugang anlegen (BLZ und Anmeldename nötig) oder ändern (nur Angegebenes)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BankConnectionInput {
    pub name: Option<String>,
    pub blz: Option<String>,
    pub username: Option<String>,
    pub auto: Option<bool>,
    /// Gespeicherte PIN löschen
    pub forget_pin: bool,
    pub tan_method: Option<String>,
    pub tan_medium: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BankRunInput {
    /// Leer: gespeicherte PIN
    pub pin: Option<String>,
    pub save_pin: bool,
    /// Umsätze so vieler Tage zurück; sonst seit dem letzten Abruf (beim ersten Mal 90 Tage)
    pub days: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BankTanInput {
    /// Leer bei Freigabe in der App
    pub tan: String,
}

/// `-123456` → `-1.234,56`
pub fn format_amount(cents: i64) -> String {
    let abs = cents.unsigned_abs();
    let whole = (abs / 100).to_string();
    let mut s = String::from(if cents < 0 { "-" } else { "" });
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            s.push('.');
        }
        s.push(c);
    }
    s.push_str(&format!(",{:02}", abs % 100));
    s
}

/// `1.234,56`, `-12,5` oder `80` → Hundertstel ohne Vorzeichen
pub fn parse_amount(s: &str) -> Option<i64> {
    let s = s.trim().trim_start_matches(['-', '+']).trim_end_matches('€').trim().replace('.', "");
    let (whole, frac) = s.split_once(',').unwrap_or((&s, ""));
    let digits = |x: &str| x.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || whole.len() > 12 || frac.len() > 2 || !digits(whole) || !digits(frac) {
        return None;
    }
    Some(whole.parse::<i64>().ok()? * 100 + format!("{frac:0<2}").parse::<i64>().ok()?)
}

/// Rolle eines Messkanals: einzelner Verbraucher
pub const METER_CONSUMER: &str = "consumer";
/// Zähler für das ganze Haus: Er allein bestimmt den Gesamtverbrauch, die Verbraucher sind darin enthalten
pub const METER_MAIN: &str = "main";
/// Erzeugung, z. B. ein Balkonkraftwerk
pub const METER_PRODUCTION: &str = "production";
/// Zählt nirgends mit
pub const METER_IGNORED: &str = "ignored";

/// Shelly-Anbindung mit allen Messkanälen (nur Verwalter; der Schlüssel wird nie ausgeliefert)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ShellyStatus {
    /// Adresse der Shelly-Cloud, leer = nicht verbunden
    pub server: String,
    /// Strompreis je kWh in Hundertstel Cent, 0 = nicht angegeben
    pub price: i64,
    pub last_success: Option<i64>,
    pub last_error: Option<String>,
    pub meters: Vec<ShellyMeter>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ShellyMeter {
    pub id: i64,
    /// Eigener Name, sonst der aus der Shelly-App, sonst Modell und Kennung
    pub name: String,
    /// Nur der eigene Name
    pub own_name: String,
    pub device: String,
    pub channel: String,
    pub model: String,
    /// Eine der `METER_…`-Rollen
    pub kind: String,
    pub online: bool,
    /// Watt beim letzten Abruf
    pub power: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShellyConnect {
    pub server: String,
    pub auth_key: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShellySettingsInput {
    pub price: i64,
}

/// Nur Angegebenes ändern
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellyMeterInput {
    pub name: Option<String>,
    pub kind: Option<String>,
}

/// Energie eines Tages, Monats oder Jahres, alles in Wh
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ShellyStats {
    pub used: f64,
    /// Ins Netz eingespeist (nur Zähler fürs ganze Haus)
    pub returned: f64,
    pub produced: f64,
    /// `used` stammt vom Zähler fürs ganze Haus statt aus der Summe der Verbraucher
    pub main: bool,
    /// Verbrauch im Zeitraum davor, beim laufenden Zeitraum nur bis zur gleichen Stelle
    pub previous: Option<f64>,
    /// Tage mit Messwerten
    pub days: i64,
    /// Lückenlos: Stunden (0–23), Tage oder Monate (ab 1)
    pub buckets: Vec<ShellyBucket>,
    /// Summe je Messkanal, größte zuerst
    pub meters: Vec<ShellyMeterSum>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ShellyBucket {
    pub index: i64,
    pub used: f64,
    pub returned: f64,
    pub produced: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ShellyMeterSum {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub wh: f64,
}

/// `1234567.0` Wh → `1.234,57 kWh`
pub fn format_kwh(wh: f64) -> String {
    format!("{} kWh", format_amount((wh / 10.0).round() as i64))
}

/// Kosten in Cent; `price` je kWh in Hundertstel Cent
pub fn energy_cost(wh: f64, price: i64) -> i64 {
    (wh / 1000.0 * price as f64 / 100.0).round() as i64
}

/// Vertrag mit Dokumenten und zugeordneten Buchungen (nur Verwalter)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Contract {
    pub id: i64,
    #[serde(flatten)]
    pub data: ContractInput,
    /// Ohne Dokumente im Papierkorb
    pub documents: Vec<TodoDocument>,
    pub rules: Vec<ContractRule>,
    /// Offene Aufgabe, die an die Kündigung erinnert (evtl. in der privaten Liste eines anderen)
    pub todo_id: Option<i64>,
    /// Zugeordnete Buchungen (ohne Vorgemerktes)
    pub bookings: i64,
    /// Ihre Summe in Euro in den letzten 12 Monaten
    pub year_sum: i64,
    pub last_date: Option<String>,
    pub last_amount: Option<i64>,
}

impl Contract {
    pub fn is_active(&self, today: &str) -> bool {
        self.data.end_date.as_deref().is_none_or(|d| d >= today)
    }
    /// Betrag je Monat, soweit regelmäßig
    pub fn monthly(&self) -> Option<i64> {
        let (a, m) = (self.data.amount?, self.data.months);
        (m > 0).then(|| (a as f64 / m as f64).round() as i64)
    }
}

/// Angaben zu einem Vertrag (Anlegen und Ändern: immer alle)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ContractInput {
    pub name: String,
    pub partner: String,
    /// Vertragsnummer; steht sie im Verwendungszweck, gehört die Buchung hierher
    pub number: String,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    /// Spätester Tag für die Kündigung
    pub cancel_by: Option<String>,
    /// Erwarteter Betrag in Hundertsteln (negativ = Ausgabe) …
    pub amount: Option<i64>,
    /// … alle so viele Monate (0 = unregelmäßig)
    pub months: i64,
    pub note: String,
}

/// Merkmale, an denen Büro Buchungen erkennt: Alles Ausgefüllte muss passen
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ContractRule {
    pub id: i64,
    pub mandate: String,
    pub creditor: String,
    pub iban: String,
    pub name: String,
    pub amount: Option<i64>,
}

/// Buchung zuordnen
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AssignInput {
    /// Leer: gehört zu keinem Vertrag
    pub contract_id: Option<i64>,
    /// Zuordnung von Hand aufheben und wieder der Erkennung überlassen
    pub automatic: bool,
    /// Gleichartige Buchungen ebenso zuordnen, auch künftige …
    pub remember: bool,
    /// … aber nur bei gleichem Betrag
    pub same_amount: bool,
}

/// Person, der Dokumente, Verträge und Bankkonten zugeordnet werden
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Person {
    pub id: i64,
    /// Nur der Name, wenn der Angemeldete weder Verwalter noch diese Person ist
    #[serde(flatten)]
    pub data: PersonInput,
    /// Mit dem angemeldeten Benutzer gekoppelt
    pub own: bool,
    /// Nur Dokumente, die der Benutzer sieht
    pub document_count: i64,
    /// Nur für Verwalter
    pub contracts: Vec<PersonLink>,
    pub accounts: Vec<PersonLink>,
}

/// Zugeordneter Vertrag bzw. zugeordnetes Bankkonto
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PersonLink {
    pub id: i64,
    pub name: String,
}

/// Angaben zu einer Person (Anlegen und Ändern: immer alle)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PersonInput {
    pub name: String,
    /// `YYYY-MM-DD`
    pub birth_date: Option<String>,
    pub email: String,
    pub phone: String,
    pub address: String,
    pub note: String,
    /// Weitere Angaben mit frei gewähltem Namen, in dieser Reihenfolge
    pub attributes: Vec<PersonAttribute>,
    /// Gekoppelter Benutzer oder [`MAIN_ASSIGNEE`]
    pub user_id: Option<i64>,
}

/// Frei benannte Angabe zu einer Person, z. B. „Steuer-ID“
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PersonAttribute {
    pub name: String,
    pub value: String,
}

/// Angabe, die es bei allen Personen gibt; die Werte stehen in [`PersonInput::attributes`]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PersonField {
    pub id: i64,
    pub name: String,
    pub kind: FieldKind,
    /// Werte zur Auswahl, nur bei [`FieldKind::Choice`]
    pub options: Vec<String>,
}

/// Typ eines [`PersonField`]. Gespeichert wird immer Text: Datum als `YYYY-MM-DD`, „Ja“ bzw. „Nein“, Zahlen wie eingegeben.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    #[default]
    Text,
    Multiline,
    Number,
    Date,
    Bool,
    Choice,
}

impl FieldKind {
    pub const ALL: [FieldKind; 6] =
        [FieldKind::Text, FieldKind::Multiline, FieldKind::Number, FieldKind::Date, FieldKind::Bool, FieldKind::Choice];

    /// Wie in der API und der Datenbank
    pub fn key(self) -> &'static str {
        match self {
            FieldKind::Text => "text",
            FieldKind::Multiline => "multiline",
            FieldKind::Number => "number",
            FieldKind::Date => "date",
            FieldKind::Bool => "bool",
            FieldKind::Choice => "choice",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FieldKind::Text => "Text",
            FieldKind::Multiline => "Mehrzeiliger Text",
            FieldKind::Number => "Zahl",
            FieldKind::Date => "Datum",
            FieldKind::Bool => "Ja/Nein",
            FieldKind::Choice => "Auswahl",
        }
    }

    pub fn from_key(key: &str) -> Self {
        Self::ALL.into_iter().find(|k| k.key() == key).unwrap_or_default()
    }
}

/// Statt eines Benutzers: die Arbeitszeiten aller (nur Verwalter)
pub const WORK_ALL: i64 = -1;

/// Arbeitszeit eines Benutzers
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WorkTime {
    pub id: i64,
    /// Name des Benutzers
    pub user: String,
    /// Name des Projekts
    #[serde(default)]
    pub project: Option<String>,
    #[serde(flatten)]
    pub data: WorkTimeInput,
}

/// Angaben zu einer Arbeitszeit (Anlegen und Ändern: immer alle), deutsche Ortszeit
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WorkTimeInput {
    /// 0 = Hauptanmeldung; ohne Angabe der angemeldete Benutzer, beim Ändern ohne Wirkung
    pub user_id: Option<i64>,
    /// Tag des Beginns, `YYYY-MM-DD`
    pub date: String,
    /// Minuten ab Mitternacht dieses Tages …
    pub start: i64,
    /// … über 1440 = am nächsten Tag; leer = läuft noch
    pub end: Option<i64>,
    /// Pause in Minuten
    pub pause: i64,
    pub note: String,
    pub project_id: Option<i64>,
}

/// Arbeitszeit ab jetzt laufen lassen
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WorkStart {
    pub project_id: Option<i64>,
}

/// Schlüssel zum automatischen Stempeln vom Handy aus
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WorkKey {
    pub id: i64,
    #[serde(flatten)]
    pub data: WorkKeyInput,
    /// Name des Projekts
    pub project: Option<String>,
    pub created_at: i64,
    pub last_used: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WorkKeyInput {
    pub name: String,
    /// Nur in diesem WLAN kommen (`*` = beliebige Zeichen); leer = ohne Prüfung
    pub wlan: String,
    pub project_id: Option<i64>,
}

/// Neuer Schlüssel; der Server zeigt ihn nur dieses eine Mal
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WorkKeyNew {
    pub token: String,
}

/// Projekt, dem Arbeitszeiten zugeordnet werden
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Project {
    pub id: i64,
    #[serde(flatten)]
    pub data: ProjectInput,
    /// Summe aller beendeten Zeiten (nur für Verwalter, sonst 0)
    pub minutes: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProjectInput {
    pub name: String,
    /// Abgeschlossen: nicht mehr zur Auswahl
    pub archived: bool,
}

impl WorkTimeInput {
    /// Gearbeitete Minuten ohne Pause, sobald beendet
    pub fn minutes(&self) -> Option<i64> {
        self.end.map(|e| e - self.start - self.pause)
    }
}

/// Arbeitszeiten eines Monats; Summen in Minuten ohne laufende
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WorkMonth {
    /// Älteste zuerst
    pub entries: Vec<WorkTime>,
    /// Heute und in der laufenden Woche, unabhängig vom Monat
    pub today: i64,
    pub week: i64,
    /// Nur für Verwalter: alle Benutzer
    pub people: Vec<WorkPerson>,
}

/// Benutzer mit seiner Summe im Monat
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WorkPerson {
    pub id: i64,
    pub name: String,
    pub minutes: i64,
}

/// Uhrzeit aus Minuten ab Mitternacht, z. B. `06:00` (auch für den nächsten Tag)
pub fn format_clock(min: i64) -> String {
    format!("{:02}:{:02}", min / 60 % 24, min % 60)
}

/// Dauer in Stunden und Minuten, z. B. `7:30`
pub fn format_minutes(min: i64) -> String {
    format!("{}:{:02}", min / 60, min % 60)
}

#[cfg(test)]
mod bank_tests {
    #[test]
    fn parsing() {
        for (s, v) in [("12,50", Some(1250)), ("-12,5", Some(1250)), ("1.234,56 €", Some(123456)), ("80", Some(8000)), ("a", None), (",5", None), ("1,234", None)] {
            assert_eq!(super::parse_amount(s), v, "{s}");
        }
    }

    #[test]
    fn energy() {
        assert_eq!(super::format_kwh(1234567.0), "1.234,57 kWh");
        assert_eq!(super::format_kwh(4.0), "0,00 kWh");
        // 10 kWh zu 32,45 ct
        assert_eq!(super::energy_cost(10_000.0, 3245), 325);
    }

    #[test]
    fn amounts() {
        for (cents, text) in [(0, "0,00"), (-5, "-0,05"), (99999, "999,99"), (-123456, "-1.234,56"), (123456789, "1.234.567,89")] {
            assert_eq!(super::format_amount(cents), text);
        }
    }
}
