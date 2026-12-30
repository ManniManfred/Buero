// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Suche in den Einstellungen: Verzeichnis der Abschnitte mit Stichwörtern und
//! Sprung zur gefundenen Stelle. Neue Abschnitte hier eintragen; `title` ist
//! zugleich der (Anfang vom) Text der Überschrift, Beschriftung oder des Knopfs.

use wasm_bindgen::prelude::*;

use super::settings::Pane;
use super::sidebar::norm;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Entry {
    pub pane: Pane,
    pub title: &'static str,
    /// Weitere Wörter, unter denen man es suchen könnte
    words: &'static str,
    only: Only,
}

/// Wo es den Abschnitt gibt (ganze Bereiche regelt schon [`Pane::all`])
#[derive(Clone, Copy, PartialEq, Debug)]
enum Only {
    All,
    Web,
    Desktop,
}

const fn e(pane: Pane, title: &'static str, words: &'static str) -> Entry {
    Entry { pane, title, words, only: Only::All }
}

const fn on(only: Only, pane: Pane, title: &'static str, words: &'static str) -> Entry {
    Entry { pane, title, words, only }
}

const ENTRIES: &[Entry] = &[
    on(Only::Desktop, Pane::General, "Server", "Adresse verbinden wechseln mehrere hinzufügen"),
    on(Only::Desktop, Pane::General, "Beim Anmelden am Computer starten", "Autostart Infobereich Hintergrund"),
    on(Only::Desktop, Pane::General, "Updates", "Aktualisierung neue Version installieren"),
    on(Only::Web, Pane::General, "Desktop-App", "herunterladen installieren Windows Linux Programm Download Client"),
    e(Pane::General, "Anmeldung", "abmelden Logout Passwort Kennwort ändern Sitzung Benutzer"),
    e(Pane::General, "Überall abmelden", "Logout alle Geräte verloren Handy Sicherheit"),
    e(Pane::Users, "Benutzer", "Zugang Konto anlegen sperren löschen Verwalter Passwort Rechte an Sammlungen lesen bearbeiten Mitarbeiter Familie Person koppeln"),
    e(Pane::Appearance, "Titel", "Name umbenennen Branding"),
    e(Pane::Appearance, "Logo", "Symbol Bild Icon Branding Favicon"),
    e(Pane::Sync, "Sync-Ordner", "Laufwerk Synchronisieren Abgleich Dateimanager Explorer Ordner ausschließen Muster"),
    e(Pane::Sync, "Sync-Ordner für einzelne Sammlungen", "Ordner Abgleich Synchronisieren"),
    e(Pane::Offline, "Offline", "ohne Internet Verbindung Speicher Speicherplatz abgleichen Cache löschen"),
    e(Pane::Push, "Benachrichtigungen auf diesem Gerät", "Push Meldung Hinweis Handy App einschalten iPhone Test senden angemeldete Geräte"),
    e(Pane::Push, "Benachrichtigen bei", "Push Anlass Aufnahme neue Dokumente Sammlungen Eingang Sicherung Alarm Bewegung Aufgaben fällig zugewiesen Erinnerung"),
    e(Pane::Todos, "Aus Microsoft To Do importieren", "Aufgaben Import übernehmen Todo Outlook Wunderlist Listen umziehen"),
    e(Pane::Shares, "Freigaben", "teilen Link Links verwalten öffentlich"),
    e(Pane::Mail, "E-Mails abrufen", "Mail IMAP Postfach Konto Ordner Posteingang Anhänge Port"),
    e(Pane::Bank, "Bankkonten", "Bank Konto Volksbank Sparkasse FinTS HBCI Umsätze Kontostand PIN TAN Buchungen Online-Banking"),
    e(Pane::Bank, "Produkt-ID", "FinTS Registrierung Deutsche Kreditwirtschaft"),
    e(Pane::Power, "Strom (Shelly)", "Stromverbrauch Energie Zähler Steckdose Cloud Schlüssel verbinden trennen kWh Solar Balkonkraftwerk"),
    e(Pane::Power, "Strompreis", "Kosten Cent kWh Tarif"),
    e(Pane::Camera, "Kameras (Blink)", "Video Überwachung Bewegung"),
    e(Pane::Camera, "Kamera-Helfer", "blinki Raspberry Pi Schlüssel verbinden trennen"),
    e(Pane::Camera, "Aufnahme", "Video Länge Dauer Sekunden Sammlung ablegen Standard-Kamera"),
    e(Pane::Camera, "Auslöser", "Schlüssel Handy MacroDroid Bewegung curl HTTP"),
    e(Pane::Farm, "Betrieb: Schläge und Tiere", "Landwirtschaft Feld Acker Herde Rinder Ohrmarke Feldblock HI-Tier HIT Import Export Wetter Vorhersage Nachrichten RSS"),
    e(Pane::Mcp, "KI-Zugang (MCP)", "Claude ChatGPT Assistent Schlüssel Token API Rechte gesperrte Sammlungen Aufgaben"),
    e(Pane::History, "Verlauf", "Änderungen Protokoll nachvollziehen wer wann was geändert gelöscht Historie Audit"),
    e(Pane::Backup, "Datensicherung", "Backup herunterladen wiederherstellen einspielen Export tar"),
    e(Pane::Backup, "Automatisch nach OneDrive", "Backup Sicherung Microsoft Cloud verschlüsseln Passwort Zeitplan täglich wöchentlich aufbewahren wiederherstellen"),
    e(Pane::Maintenance, "Editoren", "WordCraft GridCraft DeckCraft Tupfer Designer Word Excel PowerPoint Versionen aktualisieren"),
    e(Pane::Maintenance, "Suchindex neu aufbauen", "Suche reparieren Reindex"),
    e(Pane::Maintenance, "Fehlgeschlagene erneut verarbeiten", "OCR Texterkennung Fehler wiederholen Dokumente"),
    e(Pane::Maintenance, "Vorschläge zum Einsortieren", "automatisch einordnen Eingang Sammlung Trefferquote prüfen ähnliche Dokumente"),
    e(Pane::Maintenance, "Gescannte Stapel finden", "trennen aufteilen mehrere Schreiben Dokumente Scan PDF Bestand durchsuchen"),
    e(Pane::Maintenance, "Verträge und Personen zuordnen", "Bestand durchsuchen automatisch Vorschläge Vertragsnummer Name alle Dokumente"),
    e(Pane::Search, "Suche – Tipps", "Hilfe Suchbegriffe Phrase ausschließen OR title tags filename content Tippfehler"),
    e(Pane::About, "Über Büro", "Version Lizenz AGPL Quellcode Copyright Drittanbieter GitHub"),
];

/// Treffer: alle Wörter müssen vorkommen; wer sie schon im Titel hat, steht vorn
pub fn find(query: &str, desktop: bool, admin: bool) -> Vec<Entry> {
    let query = norm(query);
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let panes = Pane::all(desktop, admin);
    let other = if desktop { Only::Web } else { Only::Desktop };
    let mut hits: Vec<(bool, Entry)> = ENTRIES
        .iter()
        .filter(|e| e.only != other && panes.contains(&e.pane))
        .filter_map(|e| {
            let title = norm(e.title);
            let all = format!("{title} {} {}", norm(e.pane.label()), norm(e.words));
            words.iter().all(|w| all.contains(w)).then(|| (!words.iter().all(|w| title.contains(w)), *e))
        })
        .collect();
    // Stabil: sonst bleibt die Reihenfolge des Verzeichnisses
    hits.sort_by_key(|(only_words, _)| *only_words);
    hits.into_iter().map(|(_, e)| e).collect()
}

#[wasm_bindgen(inline_js = r#"
let current = 0;

// Zur Stelle mit diesem Text rollen und sie kurz hervorheben. Manche Abschnitte laden erst
// ihren Stand vom Server, deshalb einige Sekunden lang suchen.
export function settings_reveal(text) {
  const run = ++current;
  const until = Date.now() + 4000;
  const look = () => {
    if (run !== current) return;
    const pane = document.querySelector(".settings-pane");
    const el = pane && Array.from(pane.querySelectorAll("h3, h4, label, button"))
      .find((x) => x.textContent.trim().startsWith(text));
    if (!el) {
      if (pane && Date.now() < until) setTimeout(look, 60);
      return;
    }
    el.scrollIntoView({ block: "start" });
    el.classList.add("settings-found");
    setTimeout(() => el.classList.remove("settings-found"), 1800);
  };
  setTimeout(look, 0);
}
"#)]
extern "C" {
    fn settings_reveal(text: &str);
}

pub fn reveal(e: Entry) {
    settings_reveal(e.title);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(q: &str, desktop: bool) -> Vec<&'static str> {
        find(q, desktop, true).iter().map(|e| e.title).collect()
    }

    #[test]
    fn finds_sections() {
        assert!(find("  ", false, true).is_empty());
        assert!(find("quatschwort", false, true).is_empty());
        // Stichwort, Groß-/Kleinschreibung und Umlaute egal
        assert_eq!(titles("imap", false), ["E-Mails abrufen"]);
        assert_eq!(titles("UBERALL", false), ["Überall abmelden"]);
        // Alle Wörter, auch der Name des Bereichs zählt
        assert_eq!(titles("wartung ocr", false), ["Fehlgeschlagene erneut verarbeiten"]);
        // Treffer im Titel zuerst
        assert_eq!(titles("aufnahme", false)[0], "Aufnahme");
        assert_eq!(titles("backup", false).len(), 2);
    }

    #[test]
    fn only_what_exists_here() {
        assert!(titles("autostart", false).is_empty());
        assert_eq!(titles("autostart", true), ["Beim Anmelden am Computer starten"]);
        assert!(titles("push", true).is_empty());
        assert!(titles("desktop-app", true).is_empty());
        // Verwaltung nur für Verwalter
        assert_eq!(titles("rechte sammlungen", false)[0], "Benutzer");
        assert!(find("rechte sammlungen", false, false).is_empty());
        assert!(find("backup", false, false).is_empty());
    }

    #[test]
    fn every_pane_is_listed() {
        for desktop in [false, true] {
            for p in Pane::all(desktop, true) {
                assert!(ENTRIES.iter().any(|e| e.pane == p), "{}", p.label());
            }
        }
    }
}
