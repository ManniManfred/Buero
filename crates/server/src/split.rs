// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Mehrere am Stück gescannte Schreiben in einer PDF: Wo beginnt ein neues?
//!
//! Sicher ist es bei „Seite 1 von 3“ und ausgeschlossen bei „Seite 2 von 3“. Sonst
//! sprechen Merkmale einer ersten Seite dafür (Absender, Anschrift, Anrede, Betreff,
//! Datum) und das Ende davor (letzte Seite, Grußformel, leere Rückseite); erst
//! mehrere zusammen genügen. Leere Seiten gehören zum Schreiben davor.

use shared::SplitPage;

use crate::autotitle::{self, clean_lines, has_postcode, kind, letter_date, organisation, return_address, subject};

/// So viele Punkte sprechen für ein neues Schreiben
const THRESHOLD: i32 = 3;

/// Seitenangabe, ggf. mit Gesamtzahl
type Number = (u32, Option<u32>);

/// Zahl am Anfang und der Rest dahinter
fn leading_number(s: &str) -> Option<(u32, &str)> {
    let s = s.trim_start_matches([' ', ':', '.', '-']);
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let n = s[..end].parse().ok().filter(|n| (1..=500).contains(n))?;
    Some((n, &s[end..]))
}

/// „Seite 2 von 5“, „Blatt 2/5“ irgendwo in der Zeile; „Seite 2“ und „- 2 -“ nur allein
fn number_in(line: &str) -> Option<Number> {
    let low = line.to_lowercase();
    for word in ["seite", "blatt", "page"] {
        for (at, _) in low.match_indices(word) {
            // Nicht „Rückseite 2“
            if low[..at].chars().next_back().is_some_and(char::is_alphanumeric) {
                continue;
            }
            let Some((n, rest)) = leading_number(&low[at + word.len()..]) else { continue };
            let after = rest.trim_start();
            let total = ["von", "of", "/"].iter().find_map(|sep| after.strip_prefix(sep)).and_then(leading_number).map(|t| t.0);
            if let Some(total) = total.filter(|t| *t >= n) {
                return Some((n, Some(total)));
            }
            if low[..at].chars().chain(after.chars()).all(|c| !c.is_alphanumeric()) {
                return Some((n, None));
            }
        }
    }
    let inner = low.strip_prefix(['-', '–'])?.strip_suffix(['-', '–'])?.trim();
    let (n, rest) = leading_number(inner)?;
    (rest.is_empty() && inner.starts_with(|c: char| c.is_ascii_digit())).then_some((n, None))
}

/// Seitenangabe am Kopf oder Fuß einer Seite
fn page_number(lines: &[String]) -> Option<Number> {
    let head = lines.iter().take(20);
    let foot = lines.iter().skip(20.max(lines.len().saturating_sub(12)));
    let found: Vec<Number> = head.chain(foot).filter_map(|l| number_in(l)).collect();
    // Mit Gesamtzahl ist es eindeutiger
    found.iter().find(|n| n.1.is_some()).or(found.first()).copied()
}

/// Zeile „12345 Musterstadt“ einer Anschrift
fn is_town(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    (2..=5).contains(&words.len()) && words[0].len() == 5 && has_postcode(words[0]) && words[1].starts_with(char::is_alphabetic)
}

fn starts_with_any(lines: &[String], words: &[&str]) -> bool {
    lines.iter().any(|l| {
        let l = l.to_lowercase();
        words.iter().any(|w| l.starts_with(w))
    })
}

struct Page {
    number: Option<Number>,
    /// Absender im Briefkopf
    sender: Option<String>,
    /// Punkte für Merkmale einer ersten Seite, ohne den Absender
    first: i32,
    salutation: bool,
    /// Grußformel
    closing: bool,
}

fn read(lines: &[String], today_year: i32) -> Page {
    let top = &lines[..lines.len().min(25)];
    let address = top.iter().find_map(|l| return_address(l));
    let salutation = starts_with_any(&lines[..lines.len().min(45)], &["sehr geehrte", "guten tag", "liebe ", "lieber ", "hallo "]);
    let mut first = i32::from(address.is_some());
    first += i32::from(top.iter().any(|l| is_town(l)));
    first += i32::from(subject(top).is_some() || kind(top).is_some());
    first += i32::from(letter_date(top, today_year + 1).is_some());
    first += if salutation { 2 } else { 0 };
    Page {
        number: page_number(lines),
        sender: address.or_else(|| lines.iter().take(15).find_map(|l| organisation(l, true))),
        first,
        salutation,
        closing: starts_with_any(lines, &["mit freundlichen gr", "freundliche gr", "mit besten gr", "viele gr", "hochachtungsvoll"]),
    }
}

/// Je Seite die Begründung, falls dort ein neues Schreiben beginnt (bei der ersten immer)
pub fn starts(texts: &[&str]) -> Vec<Option<String>> {
    let year = crate::util::fmt_date(crate::util::now()).get(..4).and_then(|y| y.parse().ok()).unwrap_or(2100);
    let mut out: Vec<Option<String>> = Vec::with_capacity(texts.len());
    // Letzte nicht leere Seite, Absender und Beginn des laufenden Schreibens
    let mut last: Option<(usize, Page)> = None;
    let mut sender: Option<String> = None;
    let mut begin = 0;
    for (i, text) in texts.iter().enumerate() {
        let lines = clean_lines(text);
        if lines.is_empty() {
            out.push((i == 0).then(String::new));
            continue;
        }
        let page = read(&lines, year);
        let reason = match &last {
            None => (i == 0).then(String::new),
            Some((at, before)) => {
                let pages = (i - begin) as u32;
                reason(&page, before, i - at > 1, pages, sender.as_deref())
            }
        };
        if reason.is_some() {
            begin = i;
            sender = None;
        }
        sender = sender.or_else(|| page.sender.clone());
        out.push(reason);
        last = Some((i, page));
    }
    out
}

/// Begründung, falls `page` ein neues Schreiben beginnt. `gap`: leere Seite davor,
/// `pages`: bisherige Seiten des laufenden Schreibens, `sender`: dessen Absender
fn reason(page: &Page, before: &Page, gap: bool, pages: u32, sender: Option<&str>) -> Option<String> {
    let mut score = page.first;
    match (page.number, before.number) {
        (Some((1, total)), _) => {
            return Some(total.map_or("Seite 1".into(), |t| format!("Seite 1 von {t}")));
        }
        // Zählt weiter, oder die Seite davor hat keine Angabe
        (Some((n, total)), Some((m, t))) if n == m + 1 && (total == t || total.is_none() || t.is_none()) => return None,
        (Some(_), None) => return None,
        (Some((n, _)), Some(_)) => {
            // Andere Zählung: Blatt aus einem anderen Schreiben
            return Some(format!("Seitenzählung springt auf {n}"));
        }
        (None, Some((m, Some(t)))) if m == t => score += 2,
        (None, Some((_, Some(t)))) if pages < t => score -= 2,
        _ => {}
    }
    let new_sender = page.sender.as_deref().filter(|s| sender.is_none_or(|o| !o.eq_ignore_ascii_case(s)));
    score += i32::from(new_sender.is_some()) + i32::from(before.closing) + i32::from(gap);
    // Nur Hinweise auf das Ende davor genügen nicht
    if score < THRESHOLD || page.first == 0 && new_sender.is_none() {
        return None;
    }
    Some(match new_sender {
        Some(s) => format!("Neuer Absender: {s}"),
        None if page.salutation => "Neue Anrede".into(),
        None => "Neuer Briefkopf".into(),
    })
}

/// Vorschlag mit Titel und Datum. Auf Seiten ohne Beginn gelten sie, falls man dort selbst trennt.
pub fn suggest(texts: &[&str], today: &str) -> Vec<SplitPage> {
    let starts = starts(texts);
    let mut out = Vec::with_capacity(texts.len());
    for (i, reason) in starts.iter().enumerate() {
        let end = if reason.is_some() { (i + 1..texts.len()).find(|j| starts[*j].is_some()).unwrap_or(texts.len()) } else { i + 1 };
        let guess = autotitle::guess(&texts[i..end].join("\n"), today);
        out.push(SplitPage {
            start: reason.is_some(),
            reason: reason.clone().unwrap_or_default(),
            title: guess.title.unwrap_or_default(),
            date: guess.date.unwrap_or_default(),
            blank: false,
        });
    }
    out
}

/// So wenig Text kann auch von Staub und Flecken stammen, die die Texterkennung für Zeichen hält
pub fn maybe_blank(text: &str) -> bool {
    text.chars().filter(|c| c.is_alphanumeric()).count() <= 10
}

/// Ist auf dem Bild einer Seite nichts zu sehen? Im Zweifel nein: Schwache Bleistiftschrift
/// und Fotos zählen als Inhalt, Staub und leicht durchscheinende Vorderseiten nicht.
pub fn is_blank(img: &image::GrayImage) -> bool {
    // Rand auslassen: Schatten vom Scannen, seitlich auch die Lochung
    let (w, h) = img.dimensions();
    let (mx, my) = (w * 8 / 100, h * 4 / 100);
    let mut hist = [0u64; 256];
    for y in my..h - my {
        for x in mx..w - mx {
            hist[img.get_pixel(x, y).0[0] as usize] += 1;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_pages() {
        let page = |paper: u8| image::GrayImage::from_fn(700, 1000, |x, y| image::Luma([paper - ((x * 7 + y * 13) % 5) as u8]));
        let rect = |mut img: image::GrayImage, x0: u32, y0: u32, w: u32, h: u32, v: u8| {
            for y in y0..y0 + h {
                for x in x0..x0 + w {
                    img.put_pixel(x, y, image::Luma([v]));
                }
            }
            img
        };
        assert!(is_blank(&page(250)));
        assert!(is_blank(&page(170)), "farbiges Papier");
        assert!(is_blank(&rect(page(250), 300, 500, 6, 6, 0)), "Fleck");
        assert!(is_blank(&rect(rect(page(250), 30, 380, 20, 20, 0), 0, 0, 700, 20, 60)), "Lochung und Schatten");
        assert!(is_blank(&rect(page(250), 100, 100, 500, 800, 236)), "durchscheinend");
        assert!(!is_blank(&rect(page(250), 200, 500, 200, 3, 60)), "Strich");
        assert!(!is_blank(&rect(page(250), 200, 500, 300, 8, 222)), "schwacher Bleistift");
        assert!(!is_blank(&rect(page(250), 100, 100, 500, 800, 90)), "Foto");
        assert!(!is_blank(&page(20)));
        assert!(maybe_blank(" . ,l \u{c}") && !maybe_blank("Bitte wenden!"));
    }

    const STROM: &str = "Stadtwerke Köln GmbH · Parkgürtel 24 · 50823 Köln\nErika Mustermann\nHauptstraße 1\n12345 Musterstadt\n\
        Köln, 12.03.2026\nBetreff: Jahresabrechnung Strom\nSehr geehrte Frau Mustermann,\nanbei die Abrechnung.";
    const ARZT: &str = "Dr. Meier · Ringstraße 5 · 50667 Köln\nRechnung Nr. 4711\nErika Mustermann\n12345 Musterstadt\nDatum: 01.02.2026\nBetrag 80,00 EUR";
    const FOLGE: &str = "Der Verbrauch lag bei 2400 Kilowattstunden. Weitere Angaben zur Berechnung finden Sie unten.\nMit freundlichen Grüßen\nIhr Team";

    fn at(texts: &[&str]) -> Vec<usize> {
        starts(texts).iter().enumerate().filter(|(_, r)| r.is_some()).map(|(i, _)| i).collect()
    }

    #[test]
    fn numbers() {
        assert_eq!(number_in("Kundennr. 123   Seite 2 von 5"), Some((2, Some(5))));
        assert_eq!(number_in("Seite: 1/3"), Some((1, Some(3))));
        assert_eq!(number_in("Blatt 4"), Some((4, None)));
        assert_eq!(number_in("- 2 -"), Some((2, None)));
        assert_eq!(number_in("Fortsetzung auf Seite 2"), None);
        assert_eq!(number_in("siehe Rückseite 2 von 3"), None);
        assert_eq!(number_in("-12,50-"), None);
        assert_eq!(number_in("Seite 5 von 3"), None);
    }

    #[test]
    fn letters() {
        assert_eq!(at(&[STROM, FOLGE, ARZT]), [0, 2]);
        // Leere Rückseiten gehören zum Schreiben davor, auch ganz vorn
        assert_eq!(at(&[STROM, "", ARZT, ""]), [0, 2]);
        assert_eq!(at(&["", STROM, FOLGE]), [0]);
        // Zwei Briefe desselben Absenders
        assert_eq!(at(&[STROM, STROM]), [0, 1]);
        assert_eq!(at(&[FOLGE, FOLGE, "Nur Text"]), [0]);
        assert_eq!(at(&[]), Vec::<usize>::new());
    }

    #[test]
    fn page_numbers_decide() {
        let one = format!("{STROM}\nSeite 1 von 2");
        // Folgeseite wiederholt den Briefkopf
        let two = format!("{STROM}\nSeite 2 von 2");
        assert_eq!(at(&[&one, &two, &one, &two]), [0, 2]);
        assert_eq!(starts(&[&one, &two, &one])[2].as_deref(), Some("Seite 1 von 2"));
        assert_eq!(at(&["Text\nSeite 2 von 3", "Text\nSeite 5 von 9"]), [0, 1]);
        // Eine Seite ohne lesbare Angabe mittendrin
        assert_eq!(at(&["A\nSeite 1 von 3", FOLGE, "C\nSeite 3 von 3"]), [0]);
    }

    #[test]
    fn titles() {
        let p = suggest(&[STROM, FOLGE, ARZT], "2026-12-30");
        assert_eq!((p[0].title.as_str(), p[0].date.as_str()), ("Stadtwerke Köln GmbH – Jahresabrechnung Strom", "2026-03-12"));
        assert_eq!((p[2].title.as_str(), p[2].date.as_str()), ("Dr. Meier – Rechnung vom 01.02.2026", "2026-02-01"));
        assert_eq!(p[2].reason, "Neuer Absender: Dr. Meier");
    }
}
