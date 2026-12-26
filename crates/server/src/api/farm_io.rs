// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Austausch der Schläge und Tiere mit anderen Programmen.
//!
//! * **Import** (`POST /api/farm/import`): CSV (Semikolon, Komma oder Tab;
//!   UTF-8 oder Windows-1252) oder Excel/OpenDocument. Die Spalten werden an
//!   ihren Überschriften erkannt – passend für die eigene Ausgabe, den
//!   Bestandsregister-Auszug aus HI-Tier, das Flächen- bzw. Schlagverzeichnis
//!   aus dem Agrarantrag und die CSV-Ausgabe gängiger Herden- und
//!   Ackerschlagprogramme. Erst kommt eine Vorschau (`apply=0`), dann die
//!   Übernahme (`apply=1`). Vorhandene Tiere werden an der Ohrmarke erkannt,
//!   Schläge am Namen (ohne Namensspalte am Feldblock); leere Zellen ändern
//!   nichts.
//! * **Export** (`GET /api/farm/export/{field|animal}`): CSV für Excel
//!   (Semikolon, UTF-8 mit BOM), lässt sich unverändert wieder einlesen.

use std::collections::HashMap;
use std::io::Cursor;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;

use shared::{FarmImport, FarmImportRow, FarmObject, FarmObjectInput, SignedLink, FARM_ANIMAL, FARM_FIELD};

use super::farm::{clean, format_area, list};
use crate::db;
use crate::error::{AppError, AppResult};
use crate::history::{self, Kind};
use crate::state::AppState;
use crate::util::{fmt_date, now, valid_date};

/// Größte Importdatei
pub const MAX_IMPORT: usize = 10 * 1024 * 1024;
/// Höchstens so viele Zeilen je Import
const MAX_ROWS: usize = 20_000;

// ---------------------------------------------------------------------------
// Datei lesen
// ---------------------------------------------------------------------------

pub(super) struct Table {
    pub(super) format: String,
    pub(super) rows: Vec<Vec<String>>,
}

/// UTF-8 (mit oder ohne BOM), sonst Windows-1252 (ältere Excel- und HI-Tier-Ausgaben)
fn decode_text(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    const CP1252: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}', '\u{90}', '‘',
        '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž', 'Ÿ',
    ];
    bytes
        .iter()
        .map(|&b| if (0x80..0xA0).contains(&b) { CP1252[(b - 0x80) as usize] } else { b as char })
        .collect()
}

/// Trennzeichen aus den ersten Zeilen (außerhalb von Anführungszeichen)
fn detect_delimiter(text: &str) -> char {
    let mut best = (';', 0);
    for d in [';', '\t', ','] {
        let n: usize = text
            .lines()
            .take(15)
            .map(|l| {
                let mut quoted = false;
                l.chars()
                    .filter(|&c| {
                        if c == '"' {
                            quoted = !quoted;
                        }
                        c == d && !quoted
                    })
                    .count()
            })
            .max()
            .unwrap_or(0);
        if n > best.1 {
            best = (d, n);
        }
    }
    best.0
}

/// CSV nach RFC 4180 (Anführungszeichen, verdoppelte Anführungszeichen, Zeilenumbrüche in Feldern)
pub(super) fn parse_csv(text: &str, delim: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' && field.trim().is_empty() {
            field.clear();
            quoted = true;
        } else if c == delim {
            row.push(std::mem::take(&mut field));
        } else if c == '\n' || c == '\r' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
        } else {
            field.push(c);
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// Excel-Datum (Tage seit 30.12.1899) → `JJJJ-MM-TT`
fn excel_date(serial: f64) -> String {
    fmt_date(((serial.floor() as i64) - 25_569) * 86_400)
}

fn cell_text(c: &calamine::Data) -> String {
    use calamine::Data;
    match c {
        Data::Empty | Data::Error(_) => String::new(),
        Data::String(s) => s.clone(),
        Data::Int(i) => i.to_string(),
        Data::Float(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", *f as i64),
        Data::Float(f) => f.to_string(),
        Data::Bool(b) => if *b { "ja" } else { "nein" }.into(),
        Data::DateTime(d) => excel_date(d.as_f64()),
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
    }
}

fn read_table(bytes: &[u8]) -> AppResult<Table> {
    let is_zip = bytes.starts_with(b"PK\x03\x04");
    let is_ole = bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]);
    if is_zip || is_ole {
        use calamine::Reader;
        let mut wb = calamine::open_workbook_auto_from_rs(Cursor::new(bytes.to_vec()))
            .map_err(|e| AppError::bad_request(format!("Tabelle konnte nicht gelesen werden: {e}")))?;
        let format = match &wb {
            calamine::Sheets::Ods(_) => "OpenDocument-Tabelle",
            _ => "Excel",
        };
        // Erstes Blatt mit erkennbaren Spalten (sonst das erste)
        let mut first = None;
        for name in wb.sheet_names().to_owned() {
            let Ok(range) = wb.worksheet_range(&name) else { continue };
            let rows: Vec<Vec<String>> = range.rows().map(|r| r.iter().map(cell_text).collect()).collect();
            if find_header(&rows).is_some() {
                return Ok(Table { format: format!("{format}, Blatt „{name}“"), rows });
            }
            first.get_or_insert(rows);
        }
        return Ok(Table { format: format.into(), rows: first.unwrap_or_default() });
    }
    let text = decode_text(bytes);
    if text.contains('\0') {
        return Err(AppError::bad_request("Unbekanntes Dateiformat – erwartet CSV oder Excel"));
    }
    let delim = detect_delimiter(&text);
    let name = match delim {
        ';' => "CSV (Semikolon)",
        ',' => "CSV (Komma)",
        _ => "CSV (Tabulator)",
    };
    Ok(Table { format: name.into(), rows: parse_csv(&text, delim) })
}

// ---------------------------------------------------------------------------
// Spalten erkennen
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Col {
    Name,
    /// Schlagnummer: wird zum Namen „Schlag 12“, wenn es keinen Namen gibt
    FieldNr,
    /// Feldblock bzw. Ohrmarke
    Number,
    /// Fläche mit Umrechnungsfaktor nach Hektar
    Area(f64),
    Crop,
    /// Nutzcode, nur wenn es keine Kultur als Text gibt
    CropCode,
    Species,
    Breed,
    Sex,
    Birth,
    Note,
    Archived,
    /// Abgangsdatum oder -grund: ausgefüllt = abgegangen
    Exit,
}

impl Col {
    fn label(self, kind: &str) -> &'static str {
        let field = kind == FARM_FIELD;
        match self {
            Col::Name => "Name",
            Col::FieldNr => "Name (Schlag-Nr.)",
            Col::Number if field => "Feldblock",
            Col::Number => "Ohrmarke",
            Col::Area(_) => "Fläche (ha)",
            Col::Crop => "Kultur",
            Col::CropCode => "Kultur (Nutzcode)",
            Col::Species => "Tierart",
            Col::Breed => "Rasse",
            Col::Sex => "Geschlecht",
            Col::Birth => "Geburtsdatum",
            Col::Note => "Notiz",
            Col::Archived if field => "Abgegeben",
            Col::Archived => "Abgegangen",
            Col::Exit => "Abgegangen (Abgang)",
        }
    }

    /// Spalte gehört nur zu Schlägen (`Some(true)`) bzw. nur zu Tieren (`Some(false)`)
    fn for_fields(self) -> Option<bool> {
        match self {
            Col::FieldNr | Col::Area(_) | Col::Crop | Col::CropCode => Some(true),
            Col::Species | Col::Breed | Col::Sex | Col::Birth | Col::Exit => Some(false),
            _ => None,
        }
    }
}

/// Klein, Umlaute ausgeschrieben, nur Buchstaben und Ziffern
fn norm_header(h: &str) -> String {
    let mut s = String::new();
    for c in h.trim().to_lowercase().chars() {
        match c {
            'ä' => s.push_str("ae"),
            'ö' => s.push_str("oe"),
            'ü' => s.push_str("ue"),
            'ß' => s.push_str("ss"),
            '²' => s.push('2'),
            c if c.is_alphanumeric() => s.push(c),
            _ => {}
        }
    }
    s
}

fn column(header: &str) -> Option<(Col, bool)> {
    let n = norm_header(header);
    let has = |s: &str| n.contains(s);
    // zweiter Wert: Überschrift deutet auf Tiere (`true`) – für die Erkennung der Art
    let col = match n.as_str() {
        "" => return None,
        "name" | "bezeichnung" | "schlagname" | "schlagbezeichnung" | "feldstueckname" | "feldstueck"
        | "feldstueckbezeichnung" | "schlag" | "tiername" | "rufname" => Col::Name,
        "schlagnr" | "schlagnummer" | "nr" => Col::FieldNr,
        "ohrmarke" | "ohrmarkennummer" | "ohrmarkennr" | "lom" | "tierkennzeichen" | "kennzeichen" | "tiernummer"
        | "tiernr" | "nummer" => Col::Number,
        "feldblock" | "flik" | "flek" | "feldblockident" | "feldblocknr" | "feldblocknummer" | "feldblockid" => Col::Number,
        "kultur" | "kulturart" | "nutzung" | "nutzungsart" | "fruchtart" | "frucht" | "hauptfrucht" | "hauptkultur"
        | "kulturbezeichnung" | "nutzungbezeichnung" | "nutzcodebezeichnung" | "nutzcodetext" | "nutzungstext" => Col::Crop,
        "nutzcode" | "nc" | "kulturcode" | "nutzungscode" | "codenutzung" => Col::CropCode,
        "tierart" | "art" => Col::Species,
        "rasse" | "rassebezeichnung" | "rassetext" => Col::Breed,
        "geschlecht" | "geschl" | "sex" => Col::Sex,
        "geburtsdatum" | "geburt" | "geborenam" | "geboren" | "gebdatum" | "gebdat" => Col::Birth,
        "notiz" | "bemerkung" | "bemerkungen" | "kommentar" | "anmerkung" => Col::Note,
        "abgegeben" | "abgegangen" | "archiviert" => Col::Archived,
        "abgangsdatum" | "abgang" | "abgangam" | "abgangsgrund" => Col::Exit,
        "ha" => Col::Area(1.0),
        _ if has("flaeche") || has("groesse") => {
            let factor = if has("m2") || has("qm") {
                1e-4
            } else if n.ends_with("ar") && !n.ends_with("haar") {
                0.01
            } else {
                1.0
            };
            Col::Area(factor)
        }
        _ if has("ohrmarke") => Col::Number,
        _ if has("feldblock") || has("flik") => Col::Number,
        _ if has("geburtsdat") => Col::Birth,
        _ => return None,
    };
    let animal_hint = has("ohrmarke") || n == "lom" || has("tier");
    Some((col, animal_hint))
}

struct Header {
    /// Zeile der Überschriften (ab 0)
    row: usize,
    cols: Vec<Option<Col>>,
    animal_hints: usize,
}

/// Überschriftenzeile in den ersten Zeilen suchen (manche Ausgaben haben einen Vorspann)
fn find_header(rows: &[Vec<String>]) -> Option<Header> {
    let mut fallback = None;
    for (i, row) in rows.iter().enumerate().take(20) {
        let mut cols = Vec::new();
        let mut animal_hints = 0;
        for h in row {
            // Jede Art von Spalte nur einmal (z. B. Brutto- und Nettofläche: die erste zählt)
            let c = column(h).filter(|(c, _)| {
                !cols.iter().flatten().any(|x: &Col| std::mem::discriminant(x) == std::mem::discriminant(c))
            });
            if let Some((_, true)) = c {
                animal_hints += 1;
            }
            cols.push(c.map(|(c, _)| c));
        }
        let found = cols.iter().flatten().count();
        let key = cols.iter().flatten().any(|c| matches!(c, Col::Name | Col::Number | Col::FieldNr));
        if found >= 2 && key {
            return Some(Header { row: i, cols, animal_hints });
        }
        if found >= 1 && key && fallback.is_none() {
            fallback = Some(Header { row: i, cols, animal_hints });
        }
    }
    fallback
}

/// Art an den Spalten erkennen
fn detect_kind(h: &Header) -> Option<&'static str> {
    let (mut fields, mut animals) = (0, h.animal_hints);
    for c in h.cols.iter().flatten() {
        match c.for_fields() {
            Some(true) => fields += 1,
            Some(false) => animals += 1,
            None => {}
        }
    }
    match fields.cmp(&animals) {
        std::cmp::Ordering::Greater => Some(FARM_FIELD),
        std::cmp::Ordering::Less => Some(FARM_ANIMAL),
        std::cmp::Ordering::Equal => None,
    }
}

// ---------------------------------------------------------------------------
// Werte
// ---------------------------------------------------------------------------

/// Fläche: „2,5“, „1.234,56“, „2.5“, „2,5 ha“
fn parse_number(s: &str) -> Option<f64> {
    let s = s.trim().trim_end_matches("ha").trim_end_matches("ar").trim().replace([' ', '\u{a0}'], "");
    let s = if s.contains(',') { s.replace('.', "").replace(',', ".") } else { s };
    s.parse::<f64>().ok().filter(|f| f.is_finite())
}

/// Datum: `JJJJ-MM-TT`, `TT.MM.JJJJ`, `T.M.JJ`, `JJJJMMTT` (Uhrzeit dahinter wird ignoriert)
pub(super) fn parse_date(s: &str) -> Option<String> {
    let s = s.trim().split([' ', 'T']).next().unwrap_or("").trim();
    let iso = if s.contains('.') {
        let mut p = s.split('.');
        let d: u32 = p.next()?.trim().parse().ok()?;
        let m: u32 = p.next()?.trim().parse().ok()?;
        let y = p.next()?.trim();
        let mut y: u32 = y.parse().ok()?;
        if y < 100 {
            // zweistellig: bis zum laufenden Jahr 20xx, sonst 19xx
            let this_year = fmt_date(now())[2..4].parse::<u32>().unwrap_or(99);
            y += if y <= this_year { 2000 } else { 1900 };
        }
        format!("{y:04}-{m:02}-{d:02}")
    } else if s.len() == 8 && s.chars().all(|c| c.is_ascii_digit()) {
        format!("{}-{}-{}", &s[..4], &s[4..6], &s[6..])
    } else if s.contains('/') {
        // TT/MM/JJJJ
        let mut p = s.split('/');
        let d: u32 = p.next()?.parse().ok()?;
        let m: u32 = p.next()?.parse().ok()?;
        let y: u32 = p.next()?.parse().ok()?;
        format!("{y:04}-{m:02}-{d:02}")
    } else {
        let mut p = s.split('-');
        let y: u32 = p.next()?.parse().ok()?;
        let m: u32 = p.next()?.parse().ok()?;
        let d: u32 = p.next()?.parse().ok()?;
        format!("{y:04}-{m:02}-{d:02}")
    };
    let (y, m, d): (u32, u32, u32) = (iso[..4].parse().ok()?, iso[5..7].parse().ok()?, iso[8..].parse().ok()?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match m {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (iso.len() == 10 && d >= 1 && d <= days && valid_date(&iso)).then_some(iso)
}

/// Geschlecht: Wörter, Abkürzungen und HI-Tier-Schlüssel (1 = männlich, 2 = weiblich)
fn parse_sex(s: &str) -> Option<&'static str> {
    let n = norm_header(s);
    Some(match n.as_str() {
        "1" | "m" | "maennlich" | "maennl" | "mannlich" | "male" | "bulle" | "stier" | "eber" | "bock" | "hengst"
        | "kater" | "ruede" | "hahn" => "männlich",
        "2" | "w" | "f" | "weiblich" | "weibl" | "female" | "kuh" | "faerse" | "sau" | "stute" | "zibbe" | "huendin"
        | "henne" => "weiblich",
        "k" | "kastriert" | "kastr" | "ochse" | "wallach" | "hammel" | "borg" | "kapaun" => "kastriert",
        _ => return None,
    })
}

fn parse_bool(s: &str) -> Option<bool> {
    match norm_header(s).as_str() {
        "" | "nein" | "n" | "0" | "false" | "falsch" | "no" | "aktiv" => Some(false),
        "ja" | "j" | "x" | "1" | "true" | "wahr" | "yes" | "abgegeben" | "abgegangen" | "archiviert" => Some(true),
        _ => None,
    }
}

/// Was eine Zeile setzt; `None` = Zelle leer bzw. Spalte fehlt → bleibt, wie es ist
#[derive(Debug, Default, PartialEq)]
struct Patch {
    name: Option<String>,
    number: Option<String>,
    area: Option<f64>,
    crop: Option<String>,
    species: Option<String>,
    sex: Option<String>,
    birth_date: Option<String>,
    note: Option<String>,
    archived: Option<bool>,
}

/// Eine Zeile lesen. `Err`: Fehler; `Ok((patch, hinweise))`
fn read_row(cols: &[Option<Col>], row: &[String]) -> Result<(Patch, Vec<String>), String> {
    let mut p = Patch::default();
    let mut hints = Vec::new();
    let (mut field_nr, mut crop_code, mut species, mut breed) = (None, None, None, None);
    for (col, cell) in cols.iter().zip(row) {
        let (Some(col), v) = (col, cell.trim()) else { continue };
        if v.is_empty() {
            continue;
        }
        // Apostroph, den der Export vor Formelzeichen setzt
        let v = match v.strip_prefix('\'') {
            Some(rest) if rest.starts_with(FORMULA) => rest.to_string(),
            _ => v.to_string(),
        };
        match *col {
            Col::Name => p.name = Some(v),
            Col::FieldNr => field_nr = Some(v),
            Col::Number => p.number = Some(v),
            Col::Area(f) => match parse_number(&v) {
                Some(a) if a >= 0.0 => p.area = Some((a * f * 10_000.0).round() / 10_000.0),
                _ => return Err(format!("Fläche „{v}“ ist keine Zahl")),
            },
            Col::Crop => p.crop = Some(v),
            Col::CropCode => crop_code = Some(v),
            Col::Species => species = Some(v),
            Col::Breed => breed = Some(v),
            Col::Sex => match parse_sex(&v) {
                Some(s) => p.sex = Some(s.into()),
                None => hints.push(format!("Geschlecht „{v}“ unbekannt, nicht übernommen")),
            },
            Col::Birth => match parse_date(&v) {
                Some(d) => p.birth_date = Some(d),
                None => return Err(format!("Geburtsdatum „{v}“ nicht lesbar (erwartet TT.MM.JJJJ)")),
            },
            Col::Note => p.note = Some(v),
            Col::Archived => match parse_bool(&v) {
                Some(b) => p.archived = Some(b),
                None => hints.push(format!("„{v}“ bei abgegeben/abgegangen unbekannt, nicht übernommen")),
            },
            Col::Exit => p.archived = Some(true),
        }
    }
    if p.name.is_none() {
        p.name = field_nr.map(|n| format!("Schlag {n}"));
    }
    if p.crop.is_none() {
        p.crop = crop_code.map(|c| format!("NC {c}"));
    }
    p.species = match (species, breed) {
        (Some(s), Some(b)) if !s.eq_ignore_ascii_case(&b) => Some(format!("{s}, {b}")),
        (s, b) => s.or(b),
    };
    Ok((p, hints))
}

impl Patch {
    fn apply(&self, mut i: FarmObjectInput) -> FarmObjectInput {
        fn set(dst: &mut String, v: &Option<String>) {
            if let Some(v) = v {
                *dst = v.clone();
            }
        }
        set(&mut i.name, &self.name);
        set(&mut i.number, &self.number);
        set(&mut i.crop, &self.crop);
        set(&mut i.species, &self.species);
        set(&mut i.sex, &self.sex);
        set(&mut i.note, &self.note);
        if self.area.is_some() {
            i.area = self.area;
        }
        if self.birth_date.is_some() {
            i.birth_date = self.birth_date.clone();
        }
        if let Some(a) = self.archived {
            i.archived = a;
        }
        i
    }
}

/// Für den Abgleich: Ohrmarken und Feldblöcke ohne Leerzeichen, groß
pub(super) fn key_number(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_uppercase).collect()
}

fn key_name(s: &str) -> String {
    norm_header(s)
}

/// Unterschiede für die Vorschau
fn diff(kind: &str, old: &FarmObjectInput, new: &FarmObjectInput) -> Vec<String> {
    let field = kind == FARM_FIELD;
    let area = |a: Option<f64>| a.map(|a| format!("{} ha", format_area(a))).unwrap_or_else(|| "–".into());
    let date = |d: &Option<String>| d.as_deref().map(german_date).unwrap_or_else(|| "–".into());
    let txt = |s: &str| if s.is_empty() { "–".to_string() } else { s.to_string() };
    let mut out = Vec::new();
    let mut cmp = |label: &str, a: String, b: String| {
        if a != b {
            out.push(format!("{label}: {a} → {b}"));
        }
    };
    cmp("Name", txt(&old.name), txt(&new.name));
    cmp(if field { "Feldblock" } else { "Ohrmarke" }, txt(&old.number), txt(&new.number));
    if field {
        cmp("Fläche", area(old.area), area(new.area));
        cmp("Kultur", txt(&old.crop), txt(&new.crop));
    } else {
        cmp("Tierart", txt(&old.species), txt(&new.species));
        cmp("Geschlecht", txt(&old.sex), txt(&new.sex));
        cmp("Geburtsdatum", date(&old.birth_date), date(&new.birth_date));
    }
    if old.note != new.note {
        out.push("Notiz geändert".into());
    }
    if old.archived != new.archived {
        let what = match (field, new.archived) {
            (true, true) => "wird abgegeben",
            (true, false) => "wird wieder bewirtschaftet",
            (false, true) => "wird abgegangen",
            (false, false) => "wieder im Bestand",
        };
        out.push(what.into());
    }
    out
}

/// `JJJJ-MM-TT` → `TT.MM.JJJJ`
fn german_date(d: &str) -> String {
    match (d.get(0..4), d.get(5..7), d.get(8..10)) {
        (Some(y), Some(m), Some(t)) => format!("{t}.{m}.{y}"),
        _ => d.to_string(),
    }
}

fn summary(i: &FarmObjectInput) -> String {
    let mut parts = Vec::new();
    if i.kind == FARM_FIELD {
        if !i.crop.is_empty() {
            parts.push(i.crop.clone());
        }
        if let Some(a) = i.area {
            parts.push(format!("{} ha", format_area(a)));
        }
    } else {
        for s in [&i.species, &i.sex] {
            if !s.is_empty() {
                parts.push(s.clone());
            }
        }
        if let Some(d) = &i.birth_date {
            parts.push(format!("geb. {}", german_date(d)));
        }
    }
    if i.archived {
        parts.push(if i.kind == FARM_FIELD { "abgegeben" } else { "abgegangen" }.into());
    }
    parts.join(" · ")
}

/// Was mit einer Zeile geschieht (geplant)
pub(super) enum Plan {
    New(FarmObjectInput),
    Update(i64, FarmObjectInput),
}

/// Datei gegen den vorhandenen Bestand abgleichen
pub(super) fn plan(table: &Table, kind_param: Option<&str>, existing: &[FarmObject]) -> AppResult<(FarmImport, Vec<Option<Plan>>)> {
    let Some(header) = find_header(&table.rows) else {
        return Err(AppError::bad_request(
            "Keine bekannten Spalten gefunden. Erwartet wird eine Überschriftenzeile, z. B. „Name“, „Ohrmarke“, \
             „Geburtsdatum“ oder „Schlagname“, „Feldblock“, „Fläche (ha)“, „Kultur“.",
        ));
    };
    let kind = match kind_param {
        Some(k) if k == FARM_FIELD || k == FARM_ANIMAL => if k == FARM_FIELD { FARM_FIELD } else { FARM_ANIMAL },
        Some(_) => return Err(AppError::bad_request("Unbekannte Art (erwartet „field“ oder „animal“)")),
        None => detect_kind(&header).ok_or_else(|| {
            AppError::bad_request("Ob die Datei Schläge oder Tiere enthält, ist nicht zu erkennen – bitte die Art wählen.")
        })?,
    };
    let head = &table.rows[header.row];
    let mut result = FarmImport { kind: kind.into(), format: table.format.clone(), ..Default::default() };
    // Spalten, die nicht zur Art passen, zählen nicht
    let cols: Vec<Option<Col>> = header
        .cols
        .iter()
        .map(|c| c.filter(|c| c.for_fields().is_none_or(|f| f == (kind == FARM_FIELD))))
        .collect();
    for (i, h) in head.iter().enumerate() {
        let h = h.trim();
        match cols.get(i).copied().flatten() {
            Some(c) => result.columns.push(format!("{h} → {}", c.label(kind))),
            None if !h.is_empty() => result.ignored.push(h.to_string()),
            None => {}
        }
    }

    let mine: Vec<&FarmObject> = existing.iter().filter(|o| o.kind == kind).collect();
    let by_number = |n: &str| {
        let k = key_number(n);
        let hits: Vec<&&FarmObject> = mine.iter().filter(|o| !k.is_empty() && key_number(&o.number) == k).collect();
        if hits.len() == 1 { Some(hits[0].id) } else { None }
    };
    let by_name = |n: &str| {
        let k = key_name(n);
        let hits: Vec<&&FarmObject> = mine.iter().filter(|o| key_name(&o.name) == k).collect();
        if hits.len() == 1 { Some(hits[0].id) } else { None }
    };

    let body = &table.rows[header.row + 1..];
    if body.len() > MAX_ROWS {
        return Err(AppError::bad_request(format!("Zu viele Zeilen (höchstens {MAX_ROWS})")));
    }
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut plans = Vec::new();
    for (i, row) in body.iter().enumerate() {
        let line = header.row + i + 2;
        if row.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let mut r = FarmImportRow { line, ..Default::default() };
        let (patch, hints) = match read_row(&cols, row) {
            Ok(x) => x,
            Err(e) => {
                r.action = "error".into();
                r.message = e;
                r.name = row.iter().find(|c| !c.trim().is_empty()).cloned().unwrap_or_default();
                result.rows.push(r);
                plans.push(None);
                continue;
            }
        };
        let name = patch.name.clone().unwrap_or_default();
        let number = patch.number.clone().unwrap_or_default();
        let total = matches!(key_name(&name).as_str(), "summe" | "gesamt" | "insgesamt" | "gesamtsumme");
        if (name.is_empty() || total) && number.is_empty() {
            // Summen- und Leerzeilen
            continue;
        }
        r.name = name.clone();
        r.number = number.clone();
        r.message = hints.join("; ");

        // Abgleich: Tiere über die Ohrmarke, Schläge über den Namen
        let (key, id) = if kind == FARM_ANIMAL && !number.is_empty() {
            (format!("n:{}", key_number(&number)), by_number(&number))
        } else if !name.is_empty() {
            (format!("m:{}", key_name(&name)), by_name(&name))
        } else {
            (format!("n:{}", key_number(&number)), by_number(&number))
        };
        if let Some(first) = seen.get(&key) {
            r.action = "error".into();
            r.message = format!("Doppelt – schon in Zeile {first}");
            result.rows.push(r);
            plans.push(None);
            continue;
        }
        seen.insert(key, line);

        let old = id.and_then(|id| mine.iter().find(|o| o.id == id)).map(|o| FarmObjectInput::from(*o));
        let base = old.clone().unwrap_or_else(|| FarmObjectInput { kind: kind.into(), ..Default::default() });
        let input = match clean(patch.apply(base)) {
            Ok(i) => i,
            Err(e) => {
                r.action = "error".into();
                r.message = e.message;
                result.rows.push(r);
                plans.push(None);
                continue;
            }
        };
        r.name = input.name.clone();
        r.number = input.number.clone();
        match (id, old) {
            (Some(id), Some(old)) => {
                r.id = Some(id);
                let changes = diff(kind, &old, &input);
                if changes.is_empty() {
                    r.action = "same".into();
                    r.details = summary(&input);
                    plans.push(None);
                } else {
                    r.action = "update".into();
                    r.details = changes.join(" · ");
                    plans.push(Some(Plan::Update(id, input)));
                }
            }
            _ => {
                r.action = "new".into();
                r.details = summary(&input);
                plans.push(Some(Plan::New(input)));
            }
        }
        result.rows.push(r);
    }
    for r in &result.rows {
        match r.action.as_str() {
            "new" => result.created += 1,
            "update" => result.updated += 1,
            "same" => result.unchanged += 1,
            _ => result.failed += 1,
        }
    }
    Ok((result, plans))
}

#[derive(Deserialize)]
pub struct ImportQuery {
    /// `field` oder `animal`; fehlt = an den Spalten erkennen
    #[serde(default)]
    kind: Option<String>,
    /// `1` = übernehmen, sonst nur Vorschau
    #[serde(default)]
    apply: Option<String>,
}

/// Datei einlesen: Vorschau oder Übernahme
pub async fn import(State(st): State<AppState>, Query(q): Query<ImportQuery>, body: Bytes) -> AppResult<Json<FarmImport>> {
    if body.is_empty() {
        return Err(AppError::bad_request("Leere Datei"));
    }
    let table = tokio::task::spawn_blocking(move || read_table(&body))
        .await
        .map_err(|e| AppError::new(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    let existing = list(State(st.clone()), crate::rights::Rights::full()).await?.0;
    let kind = q.kind.as_deref().map(str::trim).filter(|k| !k.is_empty());
    let (mut result, plans) = plan(&table, kind, &existing)?;
    if q.apply.as_deref() == Some("1") {
        apply(&st, &mut result, plans).await?;
    }
    Ok(Json(result))
}

/// Geplante Änderungen speichern (eine Transaktion) und den Suchindex nachziehen
pub(super) async fn apply(st: &AppState, result: &mut FarmImport, plans: Vec<Option<Plan>>) -> AppResult<()> {
    let known: Vec<i64> = plans.iter().filter_map(|p| if let Some(Plan::Update(id, _)) = p { Some(*id) } else { None }).collect();
    let before = history::take(&st.pool, Kind::Farm, &known).await;
    let mut added = Vec::new();
    let mut tx = st.pool.begin().await?;
    let mut changed = Vec::new();
    for (row, plan) in result.rows.iter_mut().zip(plans) {
        match plan {
            Some(Plan::New(i)) => {
                let id: i64 = sqlx::query_scalar(
                    "INSERT INTO farm_objects (kind, name, number, area, crop, species, sex, birth_date, note, archived, created_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
                )
                .bind(&i.kind)
                .bind(&i.name)
                .bind(&i.number)
                .bind(i.area)
                .bind(&i.crop)
                .bind(&i.species)
                .bind(&i.sex)
                .bind(&i.birth_date)
                .bind(&i.note)
                .bind(i.archived)
                .bind(now())
                .fetch_one(&mut *tx)
                .await?;
                row.id = Some(id);
                added.push(id);
            }
            Some(Plan::Update(id, i)) => {
                sqlx::query(
                    "UPDATE farm_objects SET name = ?, number = ?, area = ?, crop = ?, species = ?, sex = ?, \
                     birth_date = ?, note = ?, archived = ? WHERE id = ?",
                )
                .bind(&i.name)
                .bind(&i.number)
                .bind(i.area)
                .bind(&i.crop)
                .bind(&i.species)
                .bind(&i.sex)
                .bind(&i.birth_date)
                .bind(&i.note)
                .bind(i.archived)
                .bind(id)
                .execute(&mut *tx)
                .await?;
                changed.push(id);
            }
            None => {}
        }
    }
    tx.commit().await?;
    before.record(&st.pool).await;
    history::event(&st.pool, Kind::Farm, &added, "created", None).await;
    // Name und Nummer stehen im Suchindex der zugeordneten Dokumente
    let mut docs = Vec::new();
    for id in changed {
        docs.extend(db::docs_with_farm_object(&st.pool, id).await?);
    }
    docs.sort_unstable();
    docs.dedup();
    st.reindex(&docs).await?;
    result.applied = true;
    Ok(())
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

/// Zeichen, mit denen Excel eine Zelle als Formel liest
const FORMULA: [char; 3] = ['=', '+', '@'];

pub(super) fn csv_field(s: &str) -> String {
    if s.contains([';', '"', '\n', '\r']) || s.starts_with(FORMULA) {
        // Text nicht als Formel öffnen lassen: Apostroph davor (beim Einlesen wieder entfernt)
        let s = if s.starts_with(FORMULA) { format!("'{s}") } else { s.to_string() };
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// CSV für Excel: Semikolon, Dezimalkomma, Datum TT.MM.JJJJ, UTF-8 mit BOM
fn to_csv(kind: &str, objects: &[FarmObject]) -> String {
    let field = kind == FARM_FIELD;
    let head: &[&str] = if field {
        &["Name", "Feldblock", "Fläche (ha)", "Kultur", "Notiz", "Abgegeben", "Dokumente"]
    } else {
        &["Name", "Ohrmarke", "Tierart", "Geschlecht", "Geburtsdatum", "Notiz", "Abgegangen", "Dokumente"]
    };
    let mut out = String::from("\u{feff}");
    out.push_str(&head.join(";"));
    out.push_str("\r\n");
    for o in objects.iter().filter(|o| o.kind == kind) {
        let yes = if o.archived { "ja" } else { "nein" }.to_string();
        let cells: Vec<String> = if field {
            vec![
                o.name.clone(),
                o.number.clone(),
                o.area.map(format_area).unwrap_or_default(),
                o.crop.clone(),
                o.note.clone(),
                yes,
                o.document_count.to_string(),
            ]
        } else {
            vec![
                o.name.clone(),
                o.number.clone(),
                o.species.clone(),
                o.sex.clone(),
                o.birth_date.as_deref().map(german_date).unwrap_or_default(),
                o.note.clone(),
                yes,
                o.document_count.to_string(),
            ]
        };
        out.push_str(&cells.iter().map(|c| csv_field(c)).collect::<Vec<_>>().join(";"));
        out.push_str("\r\n");
    }
    out
}

fn export_kind(kind: &str) -> AppResult<&'static str> {
    match kind.trim_end_matches(".csv") {
        FARM_FIELD => Ok(FARM_FIELD),
        FARM_ANIMAL => Ok(FARM_ANIMAL),
        _ => Err(AppError::not_found()),
    }
}

/// Schläge bzw. Tiere als CSV-Datei
pub async fn export(State(st): State<AppState>, Path(kind): Path<String>) -> AppResult<impl IntoResponse> {
    let kind = export_kind(&kind)?;
    let objects = list(State(st), crate::rights::Rights::full()).await?.0;
    let name = if kind == FARM_FIELD { "Schlaege" } else { "Tiere" };
    let date = fmt_date(now());
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}-{date}.csv\"")),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        to_csv(kind, &objects),
    ))
}

/// Fünf Minuten gültiger Link zum Herunterladen (Browser bzw. Standardbrowser im Desktop-Client)
pub async fn export_link(State(st): State<AppState>, Path(kind): Path<String>) -> AppResult<Json<SignedLink>> {
    let kind = export_kind(&kind)?;
    Ok(Json(SignedLink { path: crate::security::signed_path(&st, &format!("/api/farm/export/{kind}"), 300) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(text: &str) -> Table {
        read_table(text.as_bytes()).unwrap()
    }

    fn obj(id: i64, kind: &str, name: &str, number: &str) -> FarmObject {
        FarmObject { id, kind: kind.into(), name: name.into(), number: number.into(), ..Default::default() }
    }

    #[test]
    fn csv_quotes_and_delimiters() {
        let rows = parse_csv("a;\"b;c\";\"d \"\"e\"\"\"\r\n1;2\n\"x\ny\";", ';');
        assert_eq!(rows, vec![vec!["a", "b;c", "d \"e\""], vec!["1", "2"], vec!["x\ny", ""]]);
        assert_eq!(detect_delimiter("Name,Ohrmarke\nBerta,DE 1"), ',');
        assert_eq!(detect_delimiter("Name;\"a,b,c\"\nx;y"), ';');
        assert_eq!(detect_delimiter("Name\tOhrmarke"), '\t');
    }

    #[test]
    fn windows_1252() {
        assert_eq!(decode_text(b"Fl\xe4che;Gr\xfcnland \x80"), "Fläche;Grünland €");
        assert_eq!(decode_text("\u{feff}Fläche".as_bytes()), "Fläche");
    }

    #[test]
    fn values() {
        assert_eq!(parse_number("1.234,56"), Some(1234.56));
        assert_eq!(parse_number("2,5 ha"), Some(2.5));
        assert_eq!(parse_number("2.5"), Some(2.5));
        assert_eq!(parse_number("zwei"), None);
        assert_eq!(parse_date("01.03.2024").as_deref(), Some("2024-03-01"));
        assert_eq!(parse_date("1.3.24").as_deref(), Some("2024-03-01"));
        assert_eq!(parse_date("2024-03-01 00:00:00").as_deref(), Some("2024-03-01"));
        assert_eq!(parse_date("20240301").as_deref(), Some("2024-03-01"));
        assert_eq!(parse_date("13.13.2024"), None);
        assert_eq!(parse_date("29.02.2023"), None);
        assert_eq!(parse_date("29.02.2024").as_deref(), Some("2024-02-29"));
        assert_eq!(parse_sex("2"), Some("weiblich"));
        assert_eq!(parse_sex("M"), Some("männlich"));
        assert_eq!(parse_sex("Ochse"), Some("kastriert"));
        assert_eq!(parse_sex("?"), None);
        assert_eq!(excel_date(45352.0), "2024-03-01");
    }

    #[test]
    fn hit_animals_with_preamble() {
        // Bestandsregister-Auszug: Vorspann, Ohrmarke als LOM, Geschlecht als Schlüssel, Abgang
        let t = table(
            "Bestandsregister Betrieb 05 123 456 7890\n\n\
             LOM;Geburtsdatum;Geschlecht;Rasse;Zugangsdatum;Abgangsdatum\n\
             DE 05 123 45678;01.03.2024;2;FL;01.03.2024;\n\
             DE 05 123 45679;15.04.2023;1;SBT;15.04.2023;30.11.2026\n\
             DE 05 123 45680;31.02.2024;2;FL;;\n",
        );
        let existing = vec![obj(7, FARM_ANIMAL, "Berta", "DE0512345678")];
        let (r, plans) = plan(&t, None, &existing).unwrap();
        assert_eq!(r.kind, FARM_ANIMAL);
        assert!(r.columns.contains(&"LOM → Ohrmarke".to_string()));
        assert_eq!(r.ignored, vec!["Zugangsdatum"]);
        assert_eq!((r.created, r.updated, r.unchanged, r.failed), (1, 1, 0, 1));
        // vorhandenes Tier: Name bleibt, Ohrmarke wird wie in der Datei geschrieben
        assert_eq!(r.rows[0].action, "update");
        assert_eq!(r.rows[0].id, Some(7));
        assert_eq!(r.rows[0].name, "Berta");
        assert!(r.rows[0].details.contains("Geschlecht: – → weiblich"), "{}", r.rows[0].details);
        // neues Tier ohne Namen: Ohrmarke wird zum Namen, abgegangen
        let Some(Plan::New(i)) = &plans[1] else { panic!() };
        assert_eq!((i.name.as_str(), i.sex.as_str(), i.species.as_str(), i.archived), ("DE 05 123 45679", "männlich", "SBT", true));
        assert_eq!(i.birth_date.as_deref(), Some("2023-04-15"));
        assert_eq!(r.rows[2].action, "error");
        assert_eq!(r.rows[2].line, 6);
    }

    #[test]
    fn field_list_from_application() {
        let t = table(
            "Schlag-Nr.,Schlagbezeichnung,FLIK,Bruttofläche (ha),Nettofläche [m²],Nutzcode,Kultur\n\
             1,Hinterm Hof,DENWLI0512345678,\"2,5\",24000,115,Winterweizen\n\
             2,,DENWLI0512345679,\"1,2\",,411,\n\
             ,Summe,,\"3,7\",,,\n",
        );
        let existing = vec![obj(3, FARM_FIELD, "hinterm hof", "")];
        let (r, plans) = plan(&t, None, &existing).unwrap();
        assert_eq!(r.kind, FARM_FIELD);
        assert_eq!(r.ignored, vec!["Nettofläche [m²]"]);
        assert_eq!((r.created, r.updated, r.failed), (1, 1, 0), "{:?}", r.rows);
        let Some(Plan::Update(3, i)) = &plans[0] else { panic!() };
        assert_eq!((i.name.as_str(), i.area, i.crop.as_str()), ("Hinterm Hof", Some(2.5), "Winterweizen"));
        let Some(Plan::New(i)) = &plans[1] else { panic!() };
        assert_eq!((i.name.as_str(), i.crop.as_str()), ("Schlag 2", "NC 411"));
        // Summenzeile übersprungen
        assert_eq!(r.rows.len(), 2);
    }

    #[test]
    fn duplicates_and_missing_kind() {
        let t = table("Name;Notiz\nA;x\na;y\n");
        assert!(plan(&t, None, &[]).is_err(), "Art nicht erkennbar");
        let (r, _) = plan(&t, Some(FARM_FIELD), &[]).unwrap();
        assert_eq!(r.rows[1].action, "error");
        assert!(r.rows[1].message.contains("Zeile 2"));
        assert!(plan(&table("foo;bar\n1;2"), Some(FARM_FIELD), &[]).is_err());
    }

    #[test]
    fn export_round_trip() {
        let objects = vec![
            FarmObject { kind: FARM_FIELD.into(), name: "Große Wiese; Süd".into(), number: "DE1".into(), area: Some(2.25), crop: "Grünland".into(), ..Default::default() },
            FarmObject {
                id: 2,
                kind: FARM_ANIMAL.into(),
                name: "Berta".into(),
                number: "DE 01 234 56789".into(),
                species: "Rind".into(),
                sex: "weiblich".into(),
                birth_date: Some("2021-04-02".into()),
                note: "=1+1".into(),
                archived: true,
                ..Default::default()
            },
        ];
        let csv = to_csv(FARM_FIELD, &objects);
        assert!(csv.contains("\"Große Wiese; Süd\";DE1;2,25;Grünland;;nein;0"), "{csv}");
        let (r, plans) = plan(&table(&csv), None, &[]).unwrap();
        let Some(Plan::New(i)) = &plans[0] else { panic!("{r:?}") };
        assert_eq!((i.name.as_str(), i.area), ("Große Wiese; Süd", Some(2.25)));
        assert_eq!(r.ignored, vec!["Dokumente"]);

        let csv = to_csv(FARM_ANIMAL, &objects);
        assert!(csv.contains("02.04.2021"));
        assert!(csv.contains("\"'=1+1\""));
        let (r, plans) = plan(&table(&csv), None, &objects).unwrap();
        assert_eq!(r.kind, FARM_ANIMAL);
        // unverändert wieder eingelesen (der Apostroph vor der Formel fällt weg)
        assert_eq!(r.rows[0].action, "same", "{r:?}");
        assert!(plans[0].is_none());
    }
}
