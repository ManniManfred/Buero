// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Text aus MuseScore-Partituren (`.mscz`, `.mscx`) für die Volltextsuche.
//!
//! Erfasst werden die Angaben zum Werk (Titel, Komponist, …), alle Texte in den
//! Noten, die Instrumente und der Liedtext. Dessen Silben werden wieder zu
//! Wörtern zusammengesetzt, je Notenzeile, Stimme und Strophe ein Absatz.

use std::collections::{BTreeMap, HashSet};

use anyhow::{bail, Result};
use quick_xml::events::{BytesStart, Event};

/// Technische Angaben, nach denen niemand sucht
const SKIP_META: &[&str] = &["creationDate", "originalFormat", "platform", "mscVersion", "audioComUrl"];

/// Beschriftungen, die kein Text im eigentlichen Sinn sind (Fingersätze,
/// Dynamik, Taktnummern, …)
const SKIP_TEXT_OF: &[&[u8]] = &[b"Fingering", b"Dynamic", b"MeasureNumber", b"MMRestRange", b"FiguredBass", b"Tuplet"];

/// Pfad der Partitur laut `META-INF/container.xml`
pub fn score_path(container: &str) -> Option<String> {
    let mut reader = crate::util::xml_reader(container);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) if e.local_name().as_ref() == b"rootfile" => {
                if let Some(p) = attr(&e, b"full-path").filter(|p| p.to_ascii_lowercase().ends_with(".mscx")) {
                    return Some(p);
                }
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

fn attr(e: &BytesStart, name: &[u8]) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.as_ref() == name)
        .and_then(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|v| v.into_owned()))
}

/// Zeilen in Reihenfolge, jede nur einmal (Titel stehen meist doppelt in der
/// Datei, der Liedtext oft unter jeder Stimme)
#[derive(Default)]
struct Lines {
    seen: HashSet<String>,
    list: Vec<String>,
}

impl Lines {
    fn add(&mut self, s: &str) {
        let line = s.split_whitespace().collect::<Vec<_>>().join(" ");
        // „I“, „1.“ oder „= 66“ sagen nichts aus
        if line.chars().filter(|c| c.is_alphabetic()).count() >= 2 && self.seen.insert(line.clone()) {
            self.list.push(line);
        }
    }
}

#[derive(Default)]
struct Syllable {
    text: String,
    verse: u32,
    /// Das Wort geht mit der nächsten Silbe weiter
    open: bool,
}

pub fn text(xml: &str) -> Result<String> {
    let mut reader = crate::util::xml_reader(xml);
    let mut stack: Vec<Vec<u8>> = Vec::new();
    let mut is_score = false;
    // Gerade gelesener Text und die Tiefe seines Elements
    let mut capture: Option<(usize, String)> = None;
    let mut syllable = Syllable::default();
    let (mut staff, mut voice) = (0u32, 0u32);
    let mut lines = Lines::default();
    let mut instruments = Lines::default();
    let mut lyrics: BTreeMap<(u32, u32, u32), String> = BTreeMap::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.local_name().as_ref().to_vec();
                let parent = stack.last().map(Vec::as_slice).unwrap_or_default();
                if capture.is_none() {
                    let wanted = match name.as_slice() {
                        b"museScore" => {
                            is_score = true;
                            false
                        }
                        // MuseScore 3 legt die Einzelstimmen als Partitur in der
                        // Partitur ab: dieselben Noten noch einmal
                        b"Score" if stack.iter().any(|n| n == b"Score") => {
                            if reader.read_to_end(e.name()).is_err() {
                                break;
                            }
                            continue;
                        }
                        b"Staff" if parent == b"Score" => {
                            staff += 1;
                            false
                        }
                        b"Measure" => {
                            voice = 0;
                            false
                        }
                        b"voice" => {
                            voice += 1;
                            false
                        }
                        b"Lyrics" => {
                            syllable = Syllable::default();
                            false
                        }
                        b"metaTag" => attr(&e, b"name").is_none_or(|n| !SKIP_META.contains(&n.as_str())),
                        b"longName" | b"trackName" => matches!(parent, b"Instrument" | b"Part"),
                        b"no" | b"syllabic" => parent == b"Lyrics",
                        b"text" => !SKIP_TEXT_OF.contains(&parent),
                        b"beginText" => true,
                        _ => false,
                    };
                    if wanted {
                        capture = Some((stack.len(), String::new()));
                    }
                }
                stack.push(name);
            }
            Ok(Event::Text(t)) => {
                if let Some((_, buf)) = &mut capture {
                    // <sym> nennt ein Notenzeichen beim Namen („metNoteQuarterUp“)
                    if stack.last().is_some_and(|n| n == b"sym") {
                        buf.push(' ');
                    } else if let Ok(s) = t.decode() {
                        buf.push_str(&s);
                    }
                }
            }
            Ok(Event::GeneralRef(r)) => {
                if let Some((_, buf)) = capture.as_mut().filter(|_| stack.last().is_none_or(|n| n != b"sym")) {
                    buf.push_str(&crate::util::xml_ref(&r, quick_xml::escape::resolve_predefined_entity));
                }
            }
            Ok(Event::Empty(e)) => {
                if let (Some((_, buf)), b"br") = (&mut capture, e.local_name().as_ref()) {
                    buf.push('\n');
                }
            }
            Ok(Event::End(_)) => {
                let Some(name) = stack.pop() else { break };
                let parent = stack.last().map(Vec::as_slice).unwrap_or_default();
                if capture.as_ref().is_some_and(|(depth, _)| *depth == stack.len()) {
                    let (_, s) = capture.take().unwrap_or_default();
                    match (name.as_slice(), parent) {
                        (b"text", b"Lyrics") => syllable.text = s,
                        (b"no", _) => syllable.verse = s.trim().parse().unwrap_or(0),
                        (b"syllabic", _) => syllable.open = matches!(s.trim(), "begin" | "middle"),
                        (b"longName" | b"trackName", _) => instruments.add(&s),
                        _ => lines.add(&s),
                    }
                } else if name == b"Lyrics" {
                    let line = lyrics.entry((staff, voice, syllable.verse)).or_default();
                    // Bindebogen: zwei Silben auf einer Note
                    line.push_str(syllable.text.replace('‿', " ").trim());
                    if !syllable.open {
                        line.push(' ');
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    if !is_score {
        bail!("Keine MuseScore-Partitur");
    }

    for i in instruments.list {
        lines.add(&i);
    }
    let mut out = lines.list.join("\n");
    let mut verses = Lines::default();
    for l in lyrics.values() {
        verses.add(l);
    }
    for v in verses.list {
        out.push_str("\n\n");
        out.push_str(&v);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCORE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<museScore version="4.70"><programVersion>4.7.7</programVersion><Score>
<metaTag name="composer">Käthe &amp; Co</metaTag><metaTag name="platform">Linux</metaTag><metaTag name="workTitle">Das hohe Wecken</metaTag>
<Part id="1"><Staff><StaffType group="pitched"><name>stdNormal</name></StaffType></Staff><trackName>I</trackName>
<Instrument id="x"><longName>I</longName><trackName>Jagdhorn in B</trackName><instrumentId>brass.natural-horn</instrumentId></Instrument></Part>
<Staff id="1"><VBox><Text><style>title</style><text><font size="28"/>Das <b>hohe</b> Wecken</text></Text></VBox>
<Measure><voice><Tempo><text><sym>metNoteQuarterUp</sym> = 66</text></Tempo><StaffText><text>Lebhaft</text></StaffText>
<Chord><Lyrics><syllabic>begin</syllabic><text>Wa</text></Lyrics><Lyrics><no>1</no><text>Auf</text></Lyrics>
<Note><Fingering><text>Daumen</text></Fingering></Note></Chord></voice></Measure>
<Measure><voice><Chord><Lyrics><syllabic>end</syllabic><text>chet</text></Lyrics><Lyrics><no>1</no><syllabic>begin</syllabic><text>Jä</text></Lyrics></Chord>
<Chord><Lyrics><text>auf!</text></Lyrics><Lyrics><no>1</no><syllabic>end</syllabic><text>ger</text></Lyrics></Chord></voice></Measure></Staff>
<Staff id="2"><Measure><voice><Chord><Lyrics><syllabic>begin</syllabic><text>Wa</text></Lyrics></Chord>
<Chord><Lyrics><syllabic>end</syllabic><text>chet</text></Lyrics></Chord><Chord><Lyrics><text>auf!</text></Lyrics></Chord></voice></Measure></Staff>
<Score><Staff id="1"><VBox><Text><text>Einzelstimme</text></Text></VBox></Staff></Score>
</Score></museScore>"#;

    #[test]
    fn score_text() {
        assert_eq!(
            text(SCORE).unwrap(),
            "Käthe & Co\nDas hohe Wecken\nLebhaft\nJagdhorn in B\n\nWachet auf!\n\nAuf Jäger"
        );
        assert!(text("<html><text>nein</text></html>").is_err());
    }

    #[test]
    fn container() {
        let c = r#"<container><rootfiles><rootfile full-path="score_style.mss"/><rootfile full-path="Hoch &amp; tief.mscx"/></rootfiles></container>"#;
        assert_eq!(score_path(c).as_deref(), Some("Hoch & tief.mscx"));
        assert_eq!(score_path("<container/>"), None);
    }
}
