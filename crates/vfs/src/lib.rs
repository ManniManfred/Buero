// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Büro – Sammlungen im Dateimanager.
//!
//! Zwei Arten:
//! - **Sync-Ordner** (Windows, wie OneDrive/Nextcloud): ein normaler Ordner mit
//!   Platzhaltern, die erst beim Öffnen geladen werden (Cloud Files API)
//! - **Laufwerk** (nur Linux, FUSE): virtuelles Dateisystem
//!
//! Die Struktur der Sammlungen erscheint in beiden Fällen als Ordnerbaum.
//! Sync-Ordner können außerdem genau einer Sammlung zugeordnet sein (mehrere
//! Ordner gleichzeitig möglich).

mod activity;
pub mod client;
// Unter Windows nutzt nur der Sync-Ordner Teile davon (das Laufwerk gibt es dort nicht)
#[cfg_attr(windows, allow(dead_code))]
mod core;
pub mod sync;

#[cfg(windows)]
mod cloud;
#[cfg(any(windows, test))]
mod icon;
#[cfg(windows)]
mod list;
#[cfg(target_os = "linux")]
mod fuse;

use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::sync::Arc;

pub use crate::activity::{ActivityEntry, SyncState};
pub use crate::core::{set_excludes, INBOX_NAME};
pub use crate::sync::ActKind;
#[cfg(target_os = "linux")]
use crate::core::Vfs;

/// Art der Einbindung
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Echter Ordner mit Platzhaltern (nur Windows)
    SyncFolder,
    /// Virtuelles Laufwerk (nur Linux, FUSE)
    Drive,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::SyncFolder => "sync",
            Mode::Drive => "drive",
        }
    }

    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "sync" => Some(Mode::SyncFolder),
            "drive" => Some(Mode::Drive),
            _ => None,
        }
    }
}

/// Auf diesem System mögliche Arten, die empfohlene zuerst
pub fn modes() -> Vec<Mode> {
    if cfg!(windows) {
        vec![Mode::SyncFolder]
    } else if cfg!(target_os = "linux") {
        vec![Mode::Drive]
    } else {
        Vec::new()
    }
}

/// Server, zu dem ein Sync-Ordner bzw. Laufwerk gehört. `id` 0 ist der zuerst
/// eingerichtete; er behält Ordner, Zwischenspeicher und Windows-Anmeldung aus
/// der Zeit, als Büro nur einen Server kannte.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    pub id: u32,
    pub name: String,
    /// Adresse, unter der die Sync-Ordner bei Windows angemeldet sind, falls
    /// der Server seither umgezogen ist
    pub origin: Option<String>,
}

impl Profile {
    /// Eigener Bereich in einem gemeinsamen Zwischenspeicher
    pub fn dir(&self, base: &Path) -> PathBuf {
        match self.id {
            0 => base.to_path_buf(),
            id => base.join(format!("server-{id}")),
        }
    }
}

/// Einstellungen zum Einbinden
pub struct Options {
    /// Zugehöriger Server (trennt die Ordner mehrerer Server)
    pub profile: Profile,
    /// Server-Adresse, z. B. `https://buero.example.com`
    pub server: String,
    pub token: Option<String>,
    pub mode: Mode,
    /// Sync-Ordner (Windows) bzw. Einhängepunkt (Linux)
    pub mount_point: PathBuf,
    /// Zwischenspeicher für geladene Dateien
    pub cache_dir: PathBuf,
    /// Nur Sync-Ordner: zugeordnete Sammlung (ID, Name); `None` = alle Sammlungen
    pub collection: Option<(i64, String)>,
}

#[allow(clippy::large_enum_variant)]
enum Inner {
    #[cfg(target_os = "linux")]
    #[allow(dead_code)]
    Vfs { vfs: Arc<Vfs>, mount: fuse::Mount, log: activity::SharedLog },
    /// Andere Systeme: nichts einbindbar
    #[cfg(not(any(target_os = "linux", windows)))]
    #[allow(dead_code)]
    Unsupported,
    #[cfg(windows)]
    #[allow(dead_code)]
    Sync { mount: cloud::Mount, log: activity::SharedLog },
}

/// Eingebundene Sammlungen. Beim Verwerfen wird ausgehängt bzw. getrennt.
pub struct Drive {
    mode: Mode,
    collection: Option<i64>,
    mount_point: PathBuf,
    inner: Inner,
}

impl Drive {
    pub fn mount_point(&self) -> &Path {
        &self.mount_point
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Zugeordnete Sammlung (nur Sync-Ordner)
    pub fn collection(&self) -> Option<i64> {
        self.collection
    }

    /// Letzter Fehler beim Hochladen oder Abgleichen
    pub fn last_error(&self) -> Option<String> {
        match &self.inner {
            #[cfg(target_os = "linux")]
            Inner::Vfs { vfs, .. } => vfs.last_error(),
            #[cfg(windows)]
            Inner::Sync { log, .. } => {
                let l = log.lock().ok()?;
                (!l.errors().is_empty()).then(|| l.errors().join("\n"))
            }
            #[cfg(not(any(target_os = "linux", windows)))]
            Inner::Unsupported => None,
        }
    }

    /// Zustand und letzte Aktivitäten
    pub fn activity(&self) -> Option<SyncState> {
        match &self.inner {
            #[cfg(windows)]
            Inner::Sync { log, .. } => log.lock().ok().map(|l| l.state()),
            #[cfg(target_os = "linux")]
            Inner::Vfs { log, .. } => log.lock().ok().map(|l| l.state()),
            #[allow(unreachable_patterns)]
            _ => None,
        }
    }

    /// Sofort abgleichen (Laufwerk: Stand vom Server neu laden)
    pub fn sync_now(&self) {
        #[cfg(windows)]
        {
            let Inner::Sync { mount, .. } = &self.inner;
            mount.sync_now();
        }
        #[cfg(target_os = "linux")]
        {
            let Inner::Vfs { vfs, .. } = &self.inner;
            let vfs = vfs.clone();
            std::thread::spawn(move || {
                let _ = vfs.refresh(true);
            });
        }
    }
}

/// Protokolldatei der Sync-Ordner bzw. des Laufwerks (Aktivitäten und Fehler)
pub fn log_file(cache_dir: &Path) -> PathBuf {
    cache_dir.join("sync.log")
}

/// So oft prüft das Laufwerk, ob der Stand vom Server neu zu laden ist
/// (bei Zugriffen nach 5 Sekunden, sonst alle 30 Sekunden)
#[cfg(target_os = "linux")]
const DRIVE_POLL: std::time::Duration = std::time::Duration::from_secs(1);

/// Wird das Einbinden auf diesem System unterstützt?
pub const SUPPORTED: bool = cfg!(any(target_os = "linux", windows));

/// Vorgeschlagener Ort
pub fn default_mount_point(mode: Mode) -> PathBuf {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(if cfg!(windows) { "C:\\" } else { "/tmp" }));
    match mode {
        Mode::SyncFolder | Mode::Drive => home.join("Büro"),
    }
}

/// Prüft, ob die Systemvoraussetzungen erfüllt sind (FUSE bzw. Windows-Version).
pub fn check_available(mode: Mode) -> Result<(), String> {
    match mode {
        Mode::SyncFolder => {
            #[cfg(windows)]
            {
                cloud::check_available()
            }
            #[cfg(not(windows))]
            {
                Err("Den Sync-Ordner gibt es nur unter Windows.".into())
            }
        }
        Mode::Drive => {
            #[cfg(target_os = "linux")]
            {
                let found = ["fusermount3", "fusermount"].iter().any(|b| {
                    std::env::var_os("PATH")
                        .map(|p| std::env::split_paths(&p).any(|d| d.join(b).exists()))
                        .unwrap_or(false)
                });
                if found && Path::new("/dev/fuse").exists() {
                    Ok(())
                } else {
                    Err("FUSE ist nicht installiert (Paket „fuse3“).".into())
                }
            }
            #[cfg(windows)]
            {
                Err("Unter Windows gibt es nur den Sync-Ordner.".into())
            }
            #[cfg(not(any(target_os = "linux", windows)))]
            {
                Err("Das Laufwerk gibt es nur unter Linux.".into())
            }
        }
    }
}

/// Name im gemeinsamen Protokoll
#[cfg(any(target_os = "linux", windows))]
fn log_name(profile: &Profile, name: &str) -> String {
    match profile.id {
        0 => name.to_string(),
        _ => format!("{}: {name}", profile.name),
    }
}

/// Bindet die Sammlungen ein.
pub fn mount(o: Options) -> Result<Drive, String> {
    check_available(o.mode)?;
    let client = client::Client::new(&o.server, o.token);
    client.ping().map_err(|e| e.to_string())?;
    if o.mode == Mode::SyncFolder {
        #[cfg(windows)]
        {
            let coll = o.collection.as_ref().map(|(c, _)| *c);
            let cache = o.profile.dir(&o.cache_dir).join(match coll {
                Some(c) => format!("sync-{c}"),
                None => "sync".into(),
            });
            let name = o.collection.as_ref().map(|(_, n)| n.clone()).unwrap_or_else(|| "Alle Sammlungen".into());
            let log = activity::ActivityLog::new(log_name(&o.profile, &name), Some(log_file(&o.cache_dir)));
            let icon = cloud::folder_icon(&client, &cache);
            let mount = cloud::mount(client, o.profile.origin.as_deref().unwrap_or(&o.server), &o.profile, &o.mount_point, &cache, o.collection, log.clone(), icon.as_deref())?;
            return Ok(Drive {
                mode: o.mode,
                collection: coll,
                mount_point: o.mount_point,
                inner: Inner::Sync { mount, log },
            });
        }
        #[cfg(not(windows))]
        {
            return Err("Den Sync-Ordner gibt es nur unter Windows.".into());
        }
    }
    #[cfg(target_os = "linux")]
    {
        let log = activity::ActivityLog::new(log_name(&o.profile, "Laufwerk"), Some(log_file(&o.cache_dir)));
        let icon = folder_icon(&client, &o.profile.dir(&o.cache_dir));
        let vfs = Vfs::new(client, o.profile.dir(&o.cache_dir), false).map_err(|e| format!("Zwischenspeicher: {e}"))?;
        let vfs = Arc::new(vfs.with_log(log.clone()));
        vfs.refresh(true).map_err(|e| format!("Laden fehlgeschlagen: {e:?}"))?;
        let mount = fuse::mount(vfs.clone(), &o.mount_point, icon)?;
        // Stand vom Server im Hintergrund aktuell halten (Zugriffe warten
        // nicht darauf); endet mit dem Aushängen
        let weak = Arc::downgrade(&vfs);
        std::thread::spawn(move || loop {
            std::thread::sleep(DRIVE_POLL);
            let Some(vfs) = weak.upgrade() else { break };
            vfs.poll();
        });
        Ok(Drive { mode: o.mode, collection: None, mount_point: o.mount_point, inner: Inner::Vfs { vfs, mount, log } })
    }
    #[cfg(not(target_os = "linux"))]
    {
        // Unerreichbar: check_available lehnt das Laufwerk hier ab
        let _ = client;
        Err("Das Laufwerk gibt es nur unter Linux.".into())
    }
}

/// Ordnersymbol des Laufwerks: das eigene Logo des Servers, im
/// Zwischenspeicher abgelegt. Liefert den Inhalt der `.directory`-Datei, über
/// die KDE (Dolphin) das Symbol eines Ordners findet; `None` ohne Logo.
#[cfg(target_os = "linux")]
fn folder_icon(client: &client::Client, cache: &Path) -> Option<Vec<u8>> {
    let old = |keep: Option<&Path>| {
        for ext in ["png", "svg", "jpg", "gif", "webp"] {
            let p = cache.join(format!("ordnersymbol.{ext}"));
            if Some(p.as_path()) != keep {
                let _ = std::fs::remove_file(p);
            }
        }
    };
    let client::Logo { bytes, ext, .. } = match client.branding_logo() {
        Ok(Some(l)) => l,
        Ok(None) => {
            old(None);
            return None;
        }
        Err(e) => {
            log::warn!("Logo für das Ordnersymbol: {}", e.message);
            return None;
        }
    };
    let path = cache.join(format!("ordnersymbol.{ext}"));
    std::fs::create_dir_all(cache).and_then(|_| std::fs::write(&path, bytes)).ok()?;
    old(Some(&path));
    Some(format!("[Desktop Entry]\nIcon={}\n", path.display()).into_bytes())
}

/// Sync-Ordner bei Windows abmelden, nachdem er getrennt wurde (Ordner
/// entfernt). Geladene Dateien bleiben, nur online vorhandene verschwinden.
pub fn forget_sync_folder(profile: u32, collection: Option<i64>) -> Result<(), String> {
    #[cfg(windows)]
    {
        cloud::unregister(profile, collection)
    }
    #[cfg(not(windows))]
    {
        let _ = (profile, collection);
        Ok(())
    }
}

/// Vorgeschlagener Ort: `Büro`, bei weiteren Servern `Büro (<Server>)`, für
/// eine einzelne Sammlung ergänzt um ` - <Sammlung>`
pub fn default_folder(profile: &Profile, mode: Mode, collection: Option<&str>) -> PathBuf {
    let base = default_mount_point(mode);
    let mut name = base.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    if profile.id != 0 {
        name.push_str(&format!(" ({})", clean_name(&profile.name)));
    }
    if let Some(c) = collection {
        name.push_str(&format!(" - {}", clean_name(c)));
    }
    base.with_file_name(name)
}

/// Als Teil eines Ordnernamens brauchbar machen
fn clean_name(name: &str) -> String {
    let clean: String =
        name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    clean.trim().trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_are_kept_apart() {
        let first = Profile::default();
        let second = Profile { id: 2, name: "Hof: Süd/West".into(), origin: None };
        let name = |p: PathBuf| p.file_name().unwrap().to_string_lossy().into_owned();
        // Der erste Server behält die bisherigen Orte
        assert_eq!(name(default_folder(&first, Mode::SyncFolder, None)), "Büro");
        assert_eq!(name(default_folder(&first, Mode::SyncFolder, Some("Steuer"))), "Büro - Steuer");
        assert_eq!(first.dir(Path::new("cache")), Path::new("cache"));
        assert_eq!(name(default_folder(&second, Mode::SyncFolder, None)), "Büro (Hof_ Süd_West)");
        assert_eq!(name(default_folder(&second, Mode::SyncFolder, Some("Steuer"))), "Büro (Hof_ Süd_West) - Steuer");
        assert_eq!(second.dir(Path::new("cache")), Path::new("cache").join("server-2"));
    }
}
