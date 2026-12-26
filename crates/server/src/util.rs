// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use std::time::{SystemTime, UNIX_EPOCH};

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn parse_ids(s: &str) -> Vec<i64> {
    s.split(',')
        .filter_map(|p| p.trim().parse::<i64>().ok())
        .collect()
}

/// `YYYY-MM-DD` -> Unix-Zeit (Mitternacht UTC)
pub fn date_to_ts(date: &str) -> Option<i64> {
    let mut it = date.trim().splitn(3, '-');
    let y: i64 = it.next()?.parse().ok()?;
    let m: i64 = it.next()?.parse().ok()?;
    let d: i64 = it.next()?.get(..2)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Algorithmus "days from civil" (Howard Hinnant)
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146097 + doe - 719468) * 86400)
}

/// Unix-Zeit -> `YYYY-MM-DD` (UTC), Umkehrung von [`date_to_ts`]
pub fn fmt_date(ts: i64) -> String {
    // Algorithmus "civil from days" (Howard Hinnant)
    let z = ts.div_euclid(86400) + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn valid_date(date: &str) -> bool {
    date.len() == 10 && date_to_ts(date).is_some()
}

/// Leser für XML; ein einzelnes `&` im Text ist kein Grund abzubrechen
pub fn xml_reader(xml: &str) -> quick_xml::Reader<&[u8]> {
    let mut r = quick_xml::Reader::from_str(xml);
    r.config_mut().allow_dangling_amp = true;
    r
}

/// Verweis im Text (`&amp;`, `&#252;`), den der Leser getrennt vom Text meldet.
/// Unbekanntes bleibt stehen.
pub fn xml_ref(r: &quick_xml::events::BytesRef, entity: impl Fn(&str) -> Option<&'static str>) -> String {
    let raw = format!("&{};", String::from_utf8_lossy(r));
    quick_xml::escape::unescape_with(&raw, entity).map(|c| c.into_owned()).unwrap_or(raw)
}

/// Titel aus Dateiname ableiten: Endung entfernen, Unterstriche zu Leerzeichen.
pub fn title_from_filename(name: &str) -> String {
    let stem = match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    };
    let t = stem.replace(['_'], " ");
    let t = t.trim();
    if t.is_empty() { name.to_string() } else { t.to_string() }
}

pub fn extension_of(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i + 1 < name.len() => name[i + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// Datei mit Zugangsdaten am Stück ersetzen; nur der Server darf sie lesen
pub async fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let tmp = path.with_extension("json.tmp");
    let _ = tokio::fs::remove_file(&tmp).await;
    let mut o = tokio::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    o.mode(0o600);
    let mut file = o.open(&tmp).await?;
    file.write_all(data).await?;
    file.sync_all().await?;
    drop(file);
    tokio::fs::rename(&tmp, path).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dates() {
        assert_eq!(date_to_ts("1970-01-01"), Some(0));
        assert_eq!(date_to_ts("2024-03-01"), Some(1709251200));
        assert!(date_to_ts("2024-13-01").is_none());
    }
    #[test]
    fn titles() {
        assert_eq!(title_from_filename("Rechnung_2024.pdf"), "Rechnung 2024");
        assert_eq!(extension_of("a.Tar.GZ"), "gz");
        assert_eq!(extension_of("README"), "");
    }
}

#[cfg(test)]
mod date_tests {
    use super::*;

    #[test]
    fn fmt_date_roundtrip() {
        for d in ["1970-01-01", "2000-02-29", "2026-11-22", "2100-12-31"] {
            assert_eq!(fmt_date(date_to_ts(d).unwrap()), d);
        }
        assert_eq!(fmt_date(date_to_ts("2026-11-22").unwrap() + 86399), "2026-11-22");
    }
}

/// Tolerantes Bool für Query-Parameter: akzeptiert `1`/`0`, `true`/`false`,
/// `yes`/`no`, `on`/`off` sowie einen leeren Wert (`?download`) als `true`.
pub fn de_flag<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let s = <std::borrow::Cow<'de, str> as serde::Deserialize>::deserialize(d)?;
    match s.trim().to_ascii_lowercase().as_str() {
        "" | "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        other => Err(serde::de::Error::custom(format!("ungültiger Wahrheitswert: {other}"))),
    }
}

#[cfg(test)]
mod flag_tests {
    #[derive(serde::Deserialize)]
    struct P {
        #[serde(default, deserialize_with = "super::de_flag")]
        download: bool,
    }

    fn parse(v: &str) -> Result<bool, serde_json::Error> {
        serde_json::from_str::<P>(&format!(r#"{{"download":"{v}"}}"#)).map(|p| p.download)
    }

    #[test]
    fn flags() {
        for v in ["1", "true", "TRUE", "yes", "on", ""] {
            assert!(parse(v).unwrap(), "{v}");
        }
        for v in ["0", "false", "no", "off"] {
            assert!(!parse(v).unwrap(), "{v}");
        }
        assert!(parse("vielleicht").is_err());
        assert!(!serde_json::from_str::<P>("{}").unwrap().download);
    }
}

/// Abstand der deutschen Zeit (Europe/Berlin) zu UTC in Sekunden: MEZ +1 h,
/// MESZ +2 h (letzter Sonntag im März 01:00 UTC bis letzter Sonntag im Oktober 01:00 UTC)
pub fn berlin_offset(ts: i64) -> i64 {
    let year: i64 = fmt_date(ts)[..4].parse().unwrap_or(1970);
    // letzter Sonntag eines Monats, 01:00 UTC
    let last_sunday = |month: u32| {
        let last = date_to_ts(&format!("{year:04}-{month:02}-31")).unwrap_or(0);
        let weekday = (last.div_euclid(86_400) + 4).rem_euclid(7); // 0 = Sonntag (1.1.1970 war Donnerstag)
        last - weekday * 86_400 + 3_600
    };
    if ts >= last_sunday(3) && ts < last_sunday(10) { 7_200 } else { 3_600 }
}

/// Deutsche Ortszeit: (`JJJJ-MM-TT`, Stunde)
pub fn berlin_date_hour(ts: i64) -> (String, i64) {
    let local = ts + berlin_offset(ts);
    (fmt_date(local), local.rem_euclid(86_400) / 3_600)
}
