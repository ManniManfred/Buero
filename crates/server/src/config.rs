// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    pub bind: String,
    pub data_dir: PathBuf,
    pub web_dir: PathBuf,
    pub password: Option<String>,
    pub ocr_enabled: bool,
    pub ocr_lang: String,
    /// Tag für PDFs, deren Text per OCR erkannt wurde; `None` = aus
    pub scan_tag: Option<String>,
    pub max_upload_bytes: usize,
    /// Höchstgröße einer Datei beim Hochladen über einen Freigabelink
    pub share_max_upload_bytes: usize,
    /// Höchstens so viele Dateien pro Stunde und Freigabelink
    pub share_uploads_per_hour: u32,
    /// Höchstens so viele PDF-Seiten per OCR erkennen
    pub ocr_max_pages: u32,
    pub workers: usize,
    pub session_days: i64,
    /// Öffentliche Adresse von Büro (z. B. `https://buero.example.com`), wird für
    /// Freigabelinks und Euro-Office gebraucht. Ohne Angabe aus den Anfrage-Headern.
    pub public_url: Option<String>,
    /// Adresse des Euro-Office/OnlyOffice Document Servers
    pub office_url: Option<String>,
    /// JWT-Schlüssel des Document Servers (`JWT_SECRET`)
    pub office_jwt_secret: Option<String>,
    /// Web-Version des Tupfer Designers (Bearbeiten von `.tupfer`-Projekten), wird unter `/tupfer/` ausgeliefert
    pub tupfer_dir: PathBuf,
    /// Klänge der Noten-Ansicht (aus dem NotenLeser, `<Programm>.wav`), werden unter `/notenleser/sounds/` ausgeliefert
    pub notenleser_sounds_dir: PathBuf,
    /// Installationsdateien des Desktop-Clients, werden unter `/desktop/` zum Herunterladen angeboten
    pub desktop_dir: PathBuf,
    /// GitHub-Repository (`besitzer/name`), dessen Release zur Server-Version die
    /// Installationsdateien liefert, wenn `desktop_dir` keine enthält; `None` = aus
    pub desktop_repo: Option<String>,
    /// Mitgelieferte Web-Versionen von WordCraft, GridCraft und DeckCraft (`<app>/` mit `VERSION`)
    pub craft_dir: PathBuf,
    /// Abstand der Suche nach neuen Releases der Web-Anwendungen; `None` = aus
    pub webapp_updates: Option<std::time::Duration>,
    /// Microsoft-Anmeldung und Graph für die Sicherung nach OneDrive (abweichend
    /// nur für nationale Clouds und Tests)
    pub onedrive_login_url: String,
    pub onedrive_graph_url: String,
    /// Wettervorhersage (Bright Sky, Daten des Deutschen Wetterdienstes) und Ortssuche
    /// (Nominatim) der Betriebs-Übersicht; abweichend für eigene Instanzen und Tests
    pub weather_url: String,
    pub geocoder_url: String,
    /// Feste Versionen bzw. abgeschaltete Web-Anwendungen (`wordcraft=0.21.0,deckcraft=off`)
    pub webapp_pins: std::collections::HashMap<String, String>,
}

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

impl Config {
    pub fn from_env() -> Self {
        let port = env("PORT").unwrap_or_else(|| "8080".into());
        Config {
            bind: env("BUERO_BIND").unwrap_or_else(|| format!("0.0.0.0:{port}")),
            data_dir: env("BUERO_DATA_DIR").unwrap_or_else(|| "./data".into()).into(),
            web_dir: env("BUERO_WEB_DIR")
                .unwrap_or_else(|| "./crates/web/dist".into())
                .into(),
            password: env("BUERO_PASSWORD"),
            ocr_enabled: env("BUERO_OCR").map(|v| v != "0" && v != "false").unwrap_or(true),
            ocr_lang: env("BUERO_OCR_LANG").unwrap_or_else(|| "deu+eng".into()),
            scan_tag: match env("BUERO_SCAN_TAG") {
                Some(t) if matches!(t.trim(), "0" | "off" | "false") => None,
                Some(t) => Some(t.trim().to_string()),
                None => Some("Scan".into()),
            },
            max_upload_bytes: env("BUERO_MAX_UPLOAD_MB")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(1024)
                * 1024
                * 1024,
            share_max_upload_bytes: env("BUERO_SHARE_MAX_UPLOAD_MB")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(100)
                * 1024
                * 1024,
            share_uploads_per_hour: env("BUERO_SHARE_UPLOADS_PER_HOUR").and_then(|v| v.parse().ok()).unwrap_or(50),
            ocr_max_pages: env("BUERO_OCR_MAX_PAGES").and_then(|v| v.parse().ok()).unwrap_or(100),
            workers: env("BUERO_WORKERS")
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(|| num_cpus::get().clamp(1, 8)),
            session_days: env("BUERO_SESSION_DAYS")
                .and_then(|v| v.parse().ok())
                .unwrap_or(90),
            public_url: env("BUERO_PUBLIC_URL").map(|u| u.trim_end_matches('/').to_string()),
            office_url: env("BUERO_OFFICE_URL").map(|u| u.trim_end_matches('/').to_string()),
            office_jwt_secret: env("BUERO_OFFICE_JWT_SECRET"),
            tupfer_dir: env("BUERO_TUPFER_DIR").unwrap_or_else(|| "./tupfer".into()).into(),
            notenleser_sounds_dir: env("BUERO_NOTENLESER_SOUNDS_DIR").unwrap_or_else(|| "./notenleser-sounds".into()).into(),
            desktop_dir: env("BUERO_DESKTOP_DIR").unwrap_or_else(|| "./desktop-dist".into()).into(),
            desktop_repo: match env("BUERO_DESKTOP_REPO") {
                Some(r) if matches!(r.trim(), "0" | "off" | "false") => None,
                Some(r) => Some(r.trim().trim_matches('/').to_string()),
                None => Some(env!("CARGO_PKG_REPOSITORY").trim_start_matches("https://github.com/").to_string()),
            },
            craft_dir: env("BUERO_CRAFT_DIR").unwrap_or_else(|| "./craft".into()).into(),
            webapp_updates: parse_updates(env("BUERO_WEBAPP_UPDATES").as_deref()),
            onedrive_login_url: env("BUERO_ONEDRIVE_LOGIN_URL")
                .map(|u| u.trim_end_matches('/').to_string())
                .unwrap_or_else(|| "https://login.microsoftonline.com".into()),
            onedrive_graph_url: env("BUERO_ONEDRIVE_GRAPH_URL")
                .map(|u| u.trim_end_matches('/').to_string())
                .unwrap_or_else(|| "https://graph.microsoft.com/v1.0".into()),
            weather_url: env("BUERO_WEATHER_URL")
                .map(|u| u.trim_end_matches('/').to_string())
                .unwrap_or_else(|| "https://api.brightsky.dev".into()),
            geocoder_url: env("BUERO_GEOCODER_URL")
                .map(|u| u.trim_end_matches('/').to_string())
                .unwrap_or_else(|| "https://nominatim.openstreetmap.org".into()),
            webapp_pins: parse_pins(env("BUERO_WEBAPP_PIN").as_deref().unwrap_or("")),
        }
    }
}

/// `BUERO_WEBAPP_UPDATES`: `off`/`0`/`false` = aus, Zahl = Stunden, sonst alle 6 Stunden
fn parse_updates(v: Option<&str>) -> Option<std::time::Duration> {
    let hours = match v.map(str::trim) {
        Some("off" | "0" | "false" | "aus") => return None,
        Some(h) => h.parse::<f64>().ok().filter(|h| *h > 0.0).unwrap_or(6.0),
        None => 6.0,
    };
    Some(std::time::Duration::from_secs_f64((hours * 3600.0).max(600.0)))
}

/// `wordcraft=0.21.0, tupfer=off` → Zuordnung (Namen klein geschrieben)
fn parse_pins(v: &str) -> std::collections::HashMap<String, String> {
    v.split([',', ';', ' '])
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().trim_start_matches('v').to_string()))
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_and_pins() {
        assert_eq!(parse_updates(None), Some(std::time::Duration::from_secs(6 * 3600)));
        assert_eq!(parse_updates(Some("off")), None);
        assert_eq!(parse_updates(Some("2")), Some(std::time::Duration::from_secs(2 * 3600)));
        let p = parse_pins("WordCraft=v0.21.0, deckcraft=off;x");
        assert_eq!(p.get("wordcraft").map(String::as_str), Some("0.21.0"));
        assert_eq!(p.get("deckcraft").map(String::as_str), Some("off"));
        assert_eq!(p.len(), 2);
    }
}
