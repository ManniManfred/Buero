// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Gespeicherte Einstellungen der Sync-Ordner bzw. Laufwerke (`laufwerk.json`),
//! getrennt nach Server.
//!
//! Früher kannte Büro nur einen Server, und die Datei nannte ihn nicht. Dessen
//! Felder stehen weiter auf oberster Ebene ([`Settings::first`]), weitere
//! Server unter `servers`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// Sync-Ordner für eine Sammlung
#[derive(Clone, Serialize, Deserialize)]
pub struct FolderSetting {
    pub collection_id: i64,
    /// Name der Sammlung beim Einrichten (für Anzeige und Explorer)
    pub name: String,
    pub path: String,
}

/// Sync-Ordner bzw. Laufwerk eines Servers
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct ServerSettings {
    /// Kennung für Zwischenspeicher und Windows-Anmeldung, wird nie neu
    /// vergeben (0: der zuerst eingerichtete Server)
    #[serde(default)]
    pub id: u32,
    /// Adresse; leer, solange der Server aus einer älteren Datei nicht bekannt ist
    #[serde(default)]
    pub server: String,
    /// Bisherige Adresse, wenn derselbe Server umgezogen ist (siehe
    /// [`buero_vfs::Profile::origin`])
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Anzeigename
    #[serde(default)]
    pub label: String,
    /// Beim Start automatisch einbinden
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub mount_point: Option<String>,
    /// „sync“ oder „drive“ (fehlt bei älteren Einstellungen: Laufwerk)
    #[serde(default)]
    pub mode: Option<String>,
    /// Weitere Sync-Ordner, je einer Sammlung zugeordnet
    #[serde(default)]
    pub folders: Vec<FolderSetting>,
}

impl ServerSettings {
    /// Gespeicherte Art (ältere Einstellungen ohne Art: wer schon eingebunden
    /// hat, hatte ein Laufwerk)
    fn saved_mode(&self) -> Option<buero_vfs::Mode> {
        match self.mode.as_deref().and_then(buero_vfs::Mode::parse) {
            Some(m) => Some(m),
            None if self.enabled || self.mount_point.is_some() => Some(buero_vfs::Mode::Drive),
            None => None,
        }
    }

    pub fn mode(&self) -> buero_vfs::Mode {
        let modes = buero_vfs::modes();
        // Nicht (mehr) vorhandene Art (z. B. das frühere WinFsp-Laufwerk): die Empfehlung
        self.saved_mode()
            .filter(|m| modes.contains(m))
            .or_else(|| modes.first().copied())
            .unwrap_or(buero_vfs::Mode::Drive)
    }

    /// Gespeicherter Ort, sofern er zur Art passt (ein früherer Laufwerks-
    /// buchstabe taugt nicht als Sync-Ordner)
    pub fn mount_point(&self) -> Option<String> {
        self.mount_point.clone().filter(|_| self.saved_mode() == Some(self.mode()))
    }

    /// Beim Start einbinden? Nicht, wenn die eingerichtete Art weggefallen ist
    /// (dann soll nicht ungefragt ein Sync-Ordner entstehen)
    pub fn enabled(&self) -> bool {
        self.enabled && self.saved_mode() == Some(self.mode())
    }

    /// Ist etwas eingerichtet, das beim Start zu verbinden ist?
    pub fn active(&self) -> bool {
        self.enabled() || !self.folders.is_empty()
    }

    pub fn profile(&self) -> buero_vfs::Profile {
        let name = if self.label.is_empty() { host(&self.server) } else { self.label.clone() };
        buero_vfs::Profile { id: self.id, name, origin: self.origin.clone() }
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Settings {
    /// Der zuerst eingerichtete Server
    #[serde(flatten)]
    pub first: ServerSettings,
    #[serde(default)]
    pub servers: Vec<ServerSettings>,
    /// Nächste freie Kennung; 0: Datei aus der Zeit mit nur einem Server
    #[serde(default)]
    pub next_id: u32,
    /// Eigene Ausschlussmuster (Datei- oder Ordnernamen, `*` und `?`): bleiben
    /// nur lokal (gelten für alle Server)
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// Rechnername aus der Adresse
fn host(server: &str) -> String {
    let s = server.split_once("://").map_or(server, |(_, r)| r);
    s.split('/').next().unwrap_or(s).to_string()
}

fn same_server(a: &str, b: &str) -> bool {
    let n = |s: &str| s.trim().trim_end_matches('/').to_lowercase();
    n(a) == n(b)
}

impl Settings {
    /// Alle bekannten Server
    pub fn all(&self) -> impl Iterator<Item = &ServerSettings> {
        std::iter::once(&self.first).chain(&self.servers).filter(|s| !s.server.is_empty())
    }

    pub fn find(&self, server: &str) -> Option<&ServerSettings> {
        self.all().find(|s| same_server(&s.server, server))
    }

    /// Einstellungen eines Servers, bei Bedarf neu angelegt. Der erste, der nach
    /// der Umstellung genannt wird, übernimmt die bisherigen Einstellungen.
    pub fn entry(&mut self, server: &str) -> &mut ServerSettings {
        let server = server.trim();
        if self.next_id == 0 {
            self.first.server = server.into();
            self.next_id = 1;
        }
        if self.find(server).is_none() {
            let id = self.next_id;
            self.next_id += 1;
            self.servers.push(ServerSettings { id, server: server.into(), ..Default::default() });
        }
        std::iter::once(&mut self.first)
            .chain(&mut self.servers)
            .find(|s| !s.server.is_empty() && same_server(&s.server, server))
            .expect("eben angelegt")
    }

    /// Neue Adresse eines Servers. `same`: nachweislich derselbe, seine
    /// Sync-Ordner bleiben verbunden; sonst sind sie neu einzurichten.
    pub fn relocate(&mut self, from: &str, to: &str, same: bool) {
        let e = self.entry(from);
        e.origin = same.then(|| e.origin.take().unwrap_or_else(|| from.trim().to_string()));
        e.server = to.trim().to_string();
    }

    /// Server vergessen
    pub fn remove(&mut self, server: &str) -> Option<ServerSettings> {
        let id = self.find(server)?.id;
        if id == 0 {
            return Some(std::mem::take(&mut self.first));
        }
        let i = self.servers.iter().position(|s| s.id == id)?;
        Some(self.servers.remove(i))
    }

    /// Überschneidet sich `path` mit einem anderen eingerichteten Ordner (gleich,
    /// darin oder darüber)? `own`: der Ordner selbst (Server, Sammlung).
    pub fn path_taken(&self, path: &str, own: (u32, Option<i64>)) -> bool {
        let norm = |p: &str| {
            let mut p = p.trim().replace('/', "\\").trim_end_matches('\\').to_lowercase();
            p.push('\\');
            p
        };
        let new = norm(path);
        self.all()
            .flat_map(|s| {
                let whole = s.mount_point().filter(|_| s.enabled()).map(|p| ((s.id, None), p));
                whole.into_iter().chain(s.folders.iter().map(|f| ((s.id, Some(f.collection_id)), f.path.clone())))
            })
            .filter(|(key, _)| *key != own)
            .map(|(_, p)| norm(&p))
            .any(|p| p.starts_with(&new) || new.starts_with(&p))
    }
}

/// Lesen, Ändern und Schreiben als ein Schritt (mehrere Server melden sich gleichzeitig)
static LOCK: Mutex<()> = Mutex::new(());

pub fn load(file: Option<&Path>) -> Settings {
    file.and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Einstellungen ändern und speichern
pub fn update<T>(file: Option<PathBuf>, change: impl FnOnce(&mut Settings) -> T) -> Result<T, String> {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let p = file.ok_or("Kein Konfigurationsordner")?;
    let mut s = load(Some(&p));
    let out = change(&mut s);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    // Erst daneben schreiben: ein halb geschriebener Stand ginge sonst als leer durch
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&s).unwrap_or_default()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = r#"{"enabled":true,"mount_point":"C:\\Users\\x\\Büro","mode":"sync",
        "folders":[{"collection_id":5,"name":"Steuer","path":"D:\\Steuer"}],"exclude":["*.bak"]}"#;

    #[test]
    fn old_settings_go_to_the_first_server() {
        let mut s: Settings = serde_json::from_str(OLD).unwrap();
        assert_eq!(s.all().count(), 0, "Adresse noch unbekannt");
        let e = s.entry("https://a.example/");
        assert_eq!((e.id, e.enabled, e.folders.len()), (0, true, 1));
        let e = s.entry("https://b.example");
        assert_eq!((e.id, e.enabled, e.folders.len()), (1, false, 0));
        assert_eq!(e.profile().name, "b.example");

        // Speichern und Laden ändert nichts; alte Felder bleiben an ihrem Platz
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["mount_point"], "C:\\Users\\x\\Büro");
        assert_eq!(v["exclude"][0], "*.bak");
        let mut s: Settings = serde_json::from_value(v).unwrap();
        assert_eq!(s.entry("https://A.example").id, 0);
        assert_eq!(s.all().count(), 2);
    }

    #[test]
    fn ids_are_not_reused() {
        let mut s = Settings::default();
        assert_eq!(s.entry("https://a").id, 0);
        assert_eq!(s.entry("https://b").id, 1);
        assert_eq!(s.remove("https://b").unwrap().id, 1);
        assert_eq!(s.entry("https://c").id, 2);
        assert_eq!(s.remove("https://a").unwrap().id, 0);
        assert!(s.find("https://a").is_none());
        assert_eq!(s.entry("https://a").id, 3);
        assert!(s.remove("https://x").is_none());
    }

    #[test]
    fn relocated_server_keeps_its_origin() {
        let mut s: Settings = serde_json::from_str(OLD).unwrap();
        s.entry("http://a");
        s.relocate("http://a", "https://a", true);
        assert!(s.find("http://a").is_none());
        // Auch nach mehreren Umzügen zählt die Adresse der Windows-Anmeldung
        s.relocate("https://a", "https://b", true);
        let s2: Settings = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        let e = s2.find("https://b").unwrap();
        assert_eq!((e.id, e.enabled, e.profile().origin.as_deref()), (0, true, Some("http://a")));
        // Anderer Server: die alte Anmeldung gilt nicht mehr
        s.relocate("https://b", "https://c", false);
        assert_eq!(s.find("https://c").unwrap().profile().origin, None);
    }

    #[test]
    fn overlapping_folders() {
        let mut s: Settings = serde_json::from_str(OLD).unwrap();
        s.entry("https://a");
        s.entry("https://b");
        if s.first.enabled() {
            assert!(s.path_taken("c:\\users\\x\\büro\\", (1, None)));
            assert!(s.path_taken("C:/Users/x/Büro/Unterordner", (1, None)));
            assert!(!s.path_taken("C:\\Users\\x\\Büro", (0, None)), "der eigene Ordner");
        }
        assert!(s.path_taken("D:\\", (1, Some(5))));
        assert!(!s.path_taken("D:\\Steuer 2", (1, Some(5))));
        assert!(!s.path_taken("C:\\Users\\x\\Büro (b)", (1, None)));
    }
}
