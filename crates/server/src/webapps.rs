// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Web-Anwendungen, die Büro ausliefert und selbst aktuell hält: die Craft-Editoren
//! (WordCraft, GridCraft, DeckCraft) und der Tupfer Designer.
//!
//! Jede Anwendung gibt es in bis zu zwei Fassungen:
//! - **mitgeliefert** (von Hand abgelegt, nicht im Docker-Image): `BUERO_CRAFT_DIR/<app>/` bzw. `BUERO_TUPFER_DIR`,
//!   Version in der Datei `VERSION` (fehlt sie, gilt `0`);
//! - **nachgeladen**: `<Datenverzeichnis>/webapps/<app>/<version>/` aus dem neuesten
//!   GitHub-Release. Fehlt eine Anwendung noch ganz, lädt der Server sie gleich nach dem
//!   Start, sonst sucht er alle `BUERO_WEBAPP_UPDATES` Stunden (Standard 6)
//!   danach, prüft die SHA-256-Prüfsumme, die GitHub zur Datei angibt, packt aus,
//!   legt `.gz`-Fassungen an und schaltet erst danach um. Die kleineren `.br`-Fassungen
//!   entstehen anschließend im Hintergrund.
//!
//! Verwendet wird die höchste vorhandene Version, außer `BUERO_WEBAPP_PIN` legt eine
//! fest (`wordcraft=0.21.0`) oder schaltet eine Anwendung ab (`deckcraft=off`). Von den
//! nachgeladenen Versionen bleibt außer der verwendeten die nächstältere liegen.
//!
//! Die Craft-Editoren liegen unter `/webapps/<app>/<version>/`: Eine Adresse gehört immer
//! zu genau einer Version, Browser und Service Worker dürfen sie also unbegrenzt
//! zwischenspeichern. Der Tupfer Designer bleibt unter `/tupfer/` (dort gilt seine eigene
//! Zwischenspeicher-Regel, siehe `api::tupfer_cache`).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::StreamExt;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use shared::WebAppInfo;
use tower::ServiceExt;
use tower_http::services::ServeDir;

use crate::config::Config;
use crate::state::AppState;

/// Größte Release-Datei, die nachgeladen wird
const MAX_DOWNLOAD: u64 = 1024 * 1024 * 1024;
/// Höchstens so viele Bytes werden aus einem Archiv ausgepackt
const MAX_UNPACKED: u64 = 4 * 1024 * 1024 * 1024;
/// Datei im Versionsordner, die ihn als vollständig ausgepackt kennzeichnet
const MARKER: &str = ".buero-version";
/// Erste Prüfung nach dem Start, wenn alle Anwendungen da sind (sonst sofort)
const FIRST_CHECK: Duration = Duration::from_secs(30);
/// Nächster Versuch, solange eine fehlt. GitHub erlaubt 60 Anfragen je Stunde, jede Prüfung braucht vier.
const RETRY: Duration = Duration::from_secs(600);

/// Archivformat der Release-Datei
#[derive(Clone, Copy)]
enum Archive {
    Zip,
    TarGz,
}

/// Eine Web-Anwendung und ihr GitHub-Release
pub struct AppDef {
    pub id: &'static str,
    repo: &'static str,
    archive: Archive,
    /// Name der Release-Datei mit der Web-Version
    asset: fn(&str) -> bool,
    /// Ordner im Archiv mit der Web-Version; `None` = der Ordner mit der obersten `index.html`
    inner: Option<&'static str>,
    /// Craft-Editor (unter `/webapps/`), sonst Tupfer (unter `/tupfer/`)
    pub craft: bool,
}

fn craft_asset(app: &str, name: &str) -> bool {
    name.strip_prefix(app).and_then(|r| r.strip_prefix("-web-")).is_some_and(|r| r.ends_with(".zip"))
}

pub const APPS: &[AppDef] = &[
    AppDef {
        id: "wordcraft",
        repo: "storytold/wordcraft",
        archive: Archive::Zip,
        asset: |n| craft_asset("wordcraft", n),
        inner: None,
        craft: true,
    },
    AppDef {
        id: "gridcraft",
        repo: "storytold/gridcraft",
        archive: Archive::Zip,
        asset: |n| craft_asset("gridcraft", n),
        inner: None,
        craft: true,
    },
    AppDef {
        id: "deckcraft",
        repo: "storytold/deckcraft",
        archive: Archive::Zip,
        asset: |n| craft_asset("deckcraft", n),
        inner: None,
        craft: true,
    },
    AppDef {
        id: "tupfer",
        repo: "ManniManfred/Tupfer",
        archive: Archive::TarGz,
        asset: |n| n == "Tupfer-Designer-Nextcloud.tar.gz",
        inner: Some("tupfer/editor"),
        craft: false,
    },
];

fn def(id: &str) -> Option<&'static AppDef> {
    APPS.iter().find(|a| a.id == id)
}

/// Eine vorhandene Fassung
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub version: String,
    pub dir: PathBuf,
    pub bundled: bool,
}

#[derive(Default)]
struct Status {
    current: Option<Installed>,
    latest: Option<String>,
    checked_at: Option<i64>,
    error: Option<String>,
}

pub struct WebApps {
    /// Mitgelieferte Fassung je Anwendung
    bundled: HashMap<&'static str, PathBuf>,
    /// Nachgeladene Fassungen (`<app>/<version>/`)
    store: PathBuf,
    pins: HashMap<String, String>,
    interval: Option<Duration>,
    status: RwLock<HashMap<&'static str, Status>>,
    /// Nur eine Prüfung zugleich
    checking: tokio::sync::Mutex<()>,
    /// Nur ein Komprimieren zugleich
    compressing: AtomicBool,
}

impl WebApps {
    pub fn new(config: &Config) -> Self {
        let mut bundled = HashMap::new();
        for a in APPS {
            let dir = if a.craft { config.craft_dir.join(a.id) } else { config.tupfer_dir.clone() };
            bundled.insert(a.id, dir);
        }
        let this = WebApps {
            bundled,
            store: config.data_dir.join("webapps"),
            pins: config.webapp_pins.clone(),
            interval: config.webapp_updates,
            status: RwLock::new(HashMap::new()),
            checking: tokio::sync::Mutex::new(()),
            compressing: AtomicBool::new(false),
        };
        // Reste abgebrochener Downloads
        if let Ok(rd) = std::fs::read_dir(&this.store) {
            for app in rd.flatten() {
                for e in std::fs::read_dir(app.path()).into_iter().flatten().flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if name.ends_with(".tmp") || name.ends_with(".download") {
                        let _ = remove(&e.path());
                    }
                }
            }
        }
        for a in APPS {
            this.select(a);
        }
        this
    }

    fn pin(&self, id: &str) -> Option<&str> {
        self.pins.get(id).map(String::as_str)
    }

    /// Alle vorhandenen Fassungen einer Anwendung
    fn on_disk(&self, a: &AppDef) -> Vec<Installed> {
        let mut out = Vec::new();
        if let Some(dir) = self.bundled.get(a.id).filter(|d| d.join("index.html").is_file()) {
            let version = std::fs::read_to_string(dir.join("VERSION"))
                .ok()
                .map(|v| v.trim().trim_start_matches('v').to_string())
                .filter(|v| valid_version(v))
                .unwrap_or_else(|| "0".into());
            out.push(Installed { version, dir: dir.clone(), bundled: true });
        }
        for e in std::fs::read_dir(self.store.join(a.id)).into_iter().flatten().flatten() {
            let version = e.file_name().to_string_lossy().into_owned();
            let dir = e.path();
            if valid_version(&version) && dir.join(MARKER).is_file() && dir.join("index.html").is_file() {
                out.push(Installed { version, dir, bundled: false });
            }
        }
        out
    }

    /// Zu verwendende Fassung neu bestimmen
    fn select(&self, a: &AppDef) -> Option<Installed> {
        let list = self.on_disk(a);
        let chosen = choose(&list, self.pin(a.id));
        self.status.write().unwrap().entry(a.id).or_default().current = chosen.clone();
        chosen
    }

    /// Verwendete Fassung
    pub fn current(&self, id: &str) -> Option<Installed> {
        self.status.read().unwrap().get(id).and_then(|s| s.current.clone())
    }

    /// Ordner einer bestimmten Version (auch einer nicht mehr verwendeten, solange sie noch liegt)
    pub fn dir_for(&self, id: &str, version: &str) -> Option<PathBuf> {
        let a = def(id)?;
        if self.pin(id) == Some("off") || !valid_version(version) {
            return None;
        }
        if let Some(c) = self.current(id).filter(|c| c.version == version) {
            return Some(c.dir);
        }
        let dir = self.store.join(id).join(version);
        if dir.join(MARKER).is_file() {
            return Some(dir);
        }
        self.on_disk(a).into_iter().find(|i| i.version == version).map(|i| i.dir)
    }

    /// Craft-Editoren mit ihrer aktuellen Version (für `/api/features`)
    pub fn craft_versions(&self) -> std::collections::BTreeMap<String, String> {
        APPS.iter()
            .filter(|a| a.craft)
            .filter_map(|a| self.current(a.id).map(|c| (a.id.to_string(), c.version)))
            .collect()
    }

    /// Fehlt eine Anwendung, die nachgeladen werden soll?
    pub fn incomplete(&self) -> bool {
        self.interval.is_some() && APPS.iter().any(|a| self.pin(a.id) != Some("off") && self.current(a.id).is_none())
    }

    pub fn infos(&self) -> Vec<WebAppInfo> {
        let status = self.status.read().unwrap();
        APPS.iter()
            .map(|a| {
                let s = status.get(a.id);
                let cur = s.and_then(|s| s.current.as_ref());
                WebAppInfo {
                    id: a.id.into(),
                    name: shared::craft_name(a.id).into(),
                    version: cur.map(|c| c.version.clone()),
                    bundled: cur.is_some_and(|c| c.bundled),
                    latest: s.and_then(|s| s.latest.clone()),
                    checked_at: s.and_then(|s| s.checked_at),
                    error: s.and_then(|s| s.error.clone()),
                    pinned: self.pin(a.id).map(str::to_string),
                    auto_update: self.interval.is_some(),
                }
            })
            .collect()
    }

    /// Alle Anwendungen prüfen und neue Versionen nachladen
    pub async fn check_all(&self, http: &reqwest::Client) {
        let _guard = self.checking.lock().await;
        for a in APPS {
            if self.pin(a.id) == Some("off") {
                continue;
            }
            let res = self.check(a, http).await;
            let mut status = self.status.write().unwrap();
            let s = status.entry(a.id).or_default();
            s.checked_at = Some(crate::util::now());
            match res {
                Ok(latest) => {
                    s.latest = Some(latest);
                    s.error = None;
                }
                Err(e) => {
                    tracing::warn!("{}: Suche nach neuer Version fehlgeschlagen: {e:#}", shared::craft_name(a.id));
                    s.error = Some(format!("{e:#}"));
                }
            }
        }
    }

    /// Eine Anwendung prüfen; Ergebnis: neueste (bzw. festgelegte) Version
    async fn check(&self, a: &AppDef, http: &reqwest::Client) -> anyhow::Result<String> {
        let pinned = self.pin(a.id).map(str::to_string);
        let release = fetch_release(http, a.repo, pinned.as_deref()).await?;
        let version = release.tag_name.trim().trim_start_matches('v').to_string();
        anyhow::ensure!(valid_version(&version), "ungültige Versionsangabe „{}“", release.tag_name);
        if self.on_disk(a).iter().any(|i| i.version == version) {
            self.select(a);
            return Ok(version);
        }
        if pinned.is_none() {
            if let Some(cur) = self.current(a.id) {
                if !newer(&version, &cur.version) {
                    return Ok(version);
                }
            }
        }
        let asset = release
            .assets
            .iter()
            .find(|x| (a.asset)(&x.name))
            .ok_or_else(|| anyhow::anyhow!("Release {version} enthält keine Web-Version"))?;
        let digest = asset
            .digest
            .as_deref()
            .and_then(|d| d.strip_prefix("sha256:"))
            .ok_or_else(|| anyhow::anyhow!("GitHub nennt keine Prüfsumme für {}", asset.name))?
            .to_ascii_lowercase();
        anyhow::ensure!(asset.size <= MAX_DOWNLOAD, "{} ist zu groß ({} MB)", asset.name, asset.size / 1_000_000);

        tracing::info!("{} {version}: wird geladen ({} MB)", shared::craft_name(a.id), asset.size / 1_000_000);
        let app_dir = self.store.join(a.id);
        tokio::fs::create_dir_all(&app_dir).await?;
        let file = app_dir.join(format!("{version}.download"));
        let tmp = app_dir.join(format!("{version}.tmp"));
        let res = async {
            download(http, &asset.browser_download_url, &file, &digest).await?;
            let (file2, tmp2, archive, inner, v) = (file.clone(), tmp.clone(), a.archive, a.inner, version.clone());
            tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
                let _ = remove(&tmp2);
                unpack(&file2, archive, inner, &tmp2)?;
                anyhow::ensure!(tmp2.join("index.html").is_file(), "Archiv enthält keine index.html");
                // Schlägt es fehl, komprimiert der Server bei jeder Anfrage
                let _ = precompress(&tmp2, Codec::Gzip);
                std::fs::write(tmp2.join(MARKER), &v)?;
                Ok(())
            })
            .await??;
            let dest = app_dir.join(&version);
            let _ = remove(&dest);
            tokio::fs::rename(&tmp, &dest).await?;
            anyhow::Ok(())
        }
        .await;
        let _ = tokio::fs::remove_file(&file).await;
        if res.is_err() {
            let _ = remove(&tmp);
        }
        res?;
        let cur = self.select(a);
        tracing::info!(
            "{} {version} nachgeladen, verwendet wird {}",
            shared::craft_name(a.id),
            cur.as_ref().map_or("keine", |c| c.version.as_str())
        );
        self.cleanup(a);
        Ok(version)
    }

    /// Nachgeladene Versionen außer der verwendeten und der nächstälteren löschen
    fn cleanup(&self, a: &AppDef) {
        let current = self.current(a.id);
        let mut others: Vec<Installed> = self
            .on_disk(a)
            .into_iter()
            .filter(|i| !i.bundled && Some(&i.version) != current.as_ref().map(|c| &c.version))
            .collect();
        others.sort_by(|x, y| cmp_versions(&y.version, &x.version));
        for old in others.iter().skip(1) {
            tracing::info!("{} {}: alte Version entfernt", shared::craft_name(a.id), old.version);
            let _ = remove(&old.dir);
        }
    }
}

/// Höchste Version, bzw. die festgelegte, sofern vorhanden (sonst die höchste, bis sie geladen ist)
fn choose(list: &[Installed], pin: Option<&str>) -> Option<Installed> {
    if pin == Some("off") {
        return None;
    }
    if let Some(p) = pin {
        if let Some(i) = list.iter().find(|i| i.version == p) {
            return Some(i.clone());
        }
    }
    list.iter()
        .max_by(|a, b| cmp_versions(&a.version, &b.version).then_with(|| a.bundled.cmp(&b.bundled)))
        .cloned()
}

/// Nur Ziffern, Buchstaben, `.`, `-`, `+` (wird als Ordnername verwendet)
fn valid_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 64
        && !v.starts_with('.')
        && !v.contains("..")
        && v.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
}

fn parse_version(v: &str) -> Vec<u64> {
    v.split(['-', '+']).next().unwrap_or("").split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

fn cmp_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut x, mut y) = (parse_version(a), parse_version(b));
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    x.cmp(&y)
}

fn newer(a: &str, b: &str) -> bool {
    cmp_versions(a, b) == std::cmp::Ordering::Greater
}

fn remove(p: &Path) -> std::io::Result<()> {
    if p.is_dir() {
        std::fs::remove_dir_all(p)
    } else {
        std::fs::remove_file(p)
    }
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    size: u64,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

/// Neuestes Release (ohne Vorabversionen) bzw. das zur festgelegten Version
async fn fetch_release(http: &reqwest::Client, repo: &str, version: Option<&str>) -> anyhow::Result<GhRelease> {
    let get = |url: String| async move {
        http.get(url)
            .header("Accept", "application/vnd.github+json")
            .timeout(Duration::from_secs(30))
            .send()
            .await
    };
    let resp = match version {
        None => get(format!("https://api.github.com/repos/{repo}/releases/latest")).await?,
        Some(v) => {
            let r = get(format!("https://api.github.com/repos/{repo}/releases/tags/v{v}")).await?;
            if r.status() == reqwest::StatusCode::NOT_FOUND {
                get(format!("https://api.github.com/repos/{repo}/releases/tags/{v}")).await?
            } else {
                r
            }
        }
    };
    let status = resp.status();
    anyhow::ensure!(status.is_success(), "GitHub antwortet mit {status}");
    Ok(resp.json().await?)
}

/// Release-Datei laden und die Prüfsumme vergleichen
async fn download(http: &reqwest::Client, url: &str, dest: &Path, sha256: &str) -> anyhow::Result<()> {
    let resp = http.get(url).timeout(Duration::from_secs(1800)).send().await?.error_for_status()?;
    let mut out = tokio::fs::File::create(dest).await?;
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        total += chunk.len() as u64;
        anyhow::ensure!(total <= MAX_DOWNLOAD, "Download zu groß");
        hasher.update(&chunk);
        tokio::io::AsyncWriteExt::write_all(&mut out, &chunk).await?;
    }
    tokio::io::AsyncWriteExt::flush(&mut out).await?;
    let got = hex::encode(hasher.finalize());
    anyhow::ensure!(got == sha256, "Prüfsumme stimmt nicht (erwartet {sha256}, erhalten {got})");
    Ok(())
}

/// Relativer Pfad ohne `..`, Wurzel oder Laufwerksbuchstaben
fn safe_relative(p: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => out.push(s),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// Pfad im Archiv → Pfad im Zielordner (nur Einträge unterhalb von `root`)
fn below(path: &Path, root: &Path) -> Option<PathBuf> {
    path.strip_prefix(root).ok().and_then(safe_relative)
}

fn write_entry(dest: &Path, rel: &Path, mut reader: impl Read, budget: &mut u64) -> anyhow::Result<()> {
    let target = dest.join(rel);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = std::fs::File::create(&target)?;
    let n = std::io::copy(&mut (&mut reader).take(*budget + 1), &mut out)?;
    anyhow::ensure!(n <= *budget, "Archiv ist ausgepackt zu groß");
    *budget -= n;
    Ok(())
}

fn unpack(file: &Path, archive: Archive, inner: Option<&str>, dest: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dest)?;
    let mut budget = MAX_UNPACKED;
    match archive {
        Archive::Zip => {
            let mut zip = zip::ZipArchive::new(std::fs::File::open(file)?)?;
            let root = match inner {
                Some(r) => PathBuf::from(r),
                // Ordner mit der obersten index.html
                None => (0..zip.len())
                    .filter_map(|i| zip.by_index_raw(i).ok().and_then(|f| f.enclosed_name()))
                    .filter(|p| p.file_name().is_some_and(|n| n == "index.html"))
                    .min_by_key(|p| p.components().count())
                    .and_then(|p| p.parent().map(Path::to_path_buf))
                    .ok_or_else(|| anyhow::anyhow!("Archiv enthält keine index.html"))?,
            };
            for i in 0..zip.len() {
                let f = zip.by_index(i)?;
                if !f.is_file() || f.is_symlink() {
                    continue;
                }
                let Some(rel) = f.enclosed_name().and_then(|p| below(&p, &root)) else { continue };
                write_entry(dest, &rel, f, &mut budget)?;
            }
        }
        Archive::TarGz => {
            let root = PathBuf::from(inner.unwrap_or(""));
            let gz = flate2::read::GzDecoder::new(std::fs::File::open(file)?);
            let mut tar = tar::Archive::new(gz);
            for entry in tar.entries()? {
                let entry = entry?;
                if entry.header().entry_type() != tar::EntryType::Regular {
                    continue;
                }
                let Some(rel) = below(&entry.path()?, &root) else { continue };
                write_entry(dest, &rel, entry, &mut budget)?;
            }
        }
    }
    Ok(())
}

/// Endungen, für die eine `.gz`-Fassung angelegt wird
const COMPRESS: &[&str] = &["wasm", "js", "mjs", "html", "css", "json", "svg", "dat", "dll", "pdb", "ttf", "otf"];

/// Verfahren der vorkomprimierten Fassungen
#[derive(Clone, Copy)]
enum Codec {
    Gzip,
    /// Mit Qualität (0–11)
    Brotli(i32),
}

impl Codec {
    fn suffix(self) -> &'static str {
        match self {
            Codec::Gzip => ".gz",
            Codec::Brotli(_) => ".br",
        }
    }
}

/// Brotli für nachgeladene Editoren: 11 wäre noch kleiner, bräuchte für die über 100 MB
/// der WordCraft-wasm aber mehrere Minuten
const BROTLI_APPS: Codec = Codec::Brotli(9);

fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.to_path_buf().into_os_string();
    s.push(suffix);
    s.into()
}

fn compress_file(src: &Path, dest: &Path, codec: Codec) -> std::io::Result<()> {
    let mut input = std::fs::File::open(src)?;
    let out = std::io::BufWriter::new(std::fs::File::create(dest)?);
    match codec {
        Codec::Gzip => {
            let mut enc = flate2::write::GzEncoder::new(out, flate2::Compression::new(6));
            std::io::copy(&mut input, &mut enc)?;
            enc.finish()?.flush()
        }
        Codec::Brotli(quality) => {
            // Fenster 2^24: das größte, das Browser verstehen
            let mut enc = brotli::CompressorWriter::new(out, 1 << 16, quality as u32, 24);
            std::io::copy(&mut input, &mut enc)?;
            enc.flush()?;
            enc.into_inner().flush()
        }
    }
}

/// Vorkomprimierte Fassungen neben die Dateien legen, soweit sie fehlen (ServeDir liefert sie
/// dann aus, statt bei jeder Anfrage neu und nur flüchtig zu komprimieren – die WordCraft-wasm
/// hat über 100 MB). Ergebnis: Zahl der neuen Dateien
fn precompress(dir: &Path, codec: Codec) -> std::io::Result<usize> {
    let mut count = 0;
    let mut first_error = None;
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d)?.flatten() {
            let p = e.path();
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                dirs.push(p);
                continue;
            }
            let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
            let dest = with_suffix(&p, codec.suffix());
            if meta.len() < 1024 || !COMPRESS.contains(&ext.as_str()) || dest.exists() {
                continue;
            }
            // Erst fertig umbenennen: Der Ordner wird womöglich schon ausgeliefert
            let tmp = with_suffix(&dest, ".tmp");
            match compress_file(&p, &tmp, codec).and_then(|()| std::fs::rename(&tmp, &dest)) {
                Ok(()) => count += 1,
                Err(e) => {
                    tracing::warn!("{}: Komprimieren fehlgeschlagen: {e}", p.display());
                    let _ = std::fs::remove_file(&tmp);
                    first_error.get_or_insert(e);
                }
            }
        }
    }
    first_error.map_or(Ok(count), Err)
}

/// `buero-server precompress <Ordner>`: Weboberfläche beim Bauen des Docker-Images gründlich
/// komprimieren (`.br` und `.gz`)
pub fn precompress_web(dir: &Path) -> anyhow::Result<()> {
    let br = precompress(dir, Codec::Brotli(11))?;
    let gz = precompress(dir, Codec::Gzip)?;
    anyhow::ensure!(br > 0, "nichts zu komprimieren in {}", dir.display());
    println!("{}: {br} × Brotli, {gz} × Gzip", dir.display());
    Ok(())
}

/// `.br`-Fassungen der verwendeten nachgeladenen Anwendungen im Hintergrund anlegen. Eigener
/// Thread statt `spawn_blocking`: Darauf würde der Server beim Beenden warten.
fn compress_in_background(st: &AppState) {
    if st.webapps.compressing.swap(true, Ordering::SeqCst) {
        return;
    }
    let st = st.clone();
    std::thread::spawn(move || {
        for a in APPS {
            let Some(cur) = st.webapps.current(a.id).filter(|c| !c.bundled) else { continue };
            let start = std::time::Instant::now();
            match precompress(&cur.dir, BROTLI_APPS) {
                Ok(0) => {}
                Ok(n) => tracing::info!(
                    "{} {}: {n} Dateien mit Brotli komprimiert ({} s)",
                    shared::craft_name(a.id),
                    cur.version,
                    start.elapsed().as_secs()
                ),
                Err(e) => tracing::warn!("{}: Komprimieren unvollständig: {e}", shared::craft_name(a.id)),
            }
        }
        st.webapps.compressing.store(false, Ordering::SeqCst);
    });
}

/// Regelmäßig nach neuen Versionen suchen (sofern nicht abgeschaltet)
pub fn spawn(st: AppState) {
    let Some(interval) = st.webapps.interval else {
        tracing::info!("Web-Anwendungen: automatisches Nachladen ist aus (BUERO_WEBAPP_UPDATES)");
        return;
    };
    let stop = st.restart.clone();
    tokio::spawn(async move {
        let mut wait = if st.webapps.incomplete() { Duration::ZERO } else { FIRST_CHECK };
        loop {
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = stop.cancelled() => return,
            }
            st.webapps.check_all(&st.http).await;
            compress_in_background(&st);
            wait = if st.webapps.incomplete() { RETRY.min(interval) } else { interval };
        }
    });
}

// ---------------------------------------------------------------------------
// HTTP

/// `GET /api/webapps`: Stand der Web-Anwendungen
pub async fn list(State(st): State<AppState>) -> Json<Vec<WebAppInfo>> {
    Json(st.webapps.infos())
}

/// `POST /api/webapps/check`: jetzt nach neuen Versionen suchen (und nachladen)
pub async fn check_now(State(st): State<AppState>) -> Json<Vec<WebAppInfo>> {
    st.webapps.check_all(&st.http).await;
    compress_in_background(&st);
    Json(st.webapps.infos())
}

/// `GET /api/public/webapp-versions`: aktuelle Versionen der Craft-Editoren (`[{app, version}]`).
/// Der Service Worker entfernt damit alte Versionen aus seinem Cache; ohne Anmeldung lesbar,
/// damit das auch vor dem Anmelden klappt (wie `/api/public/web-files`). Solange noch eine
/// Anwendung geladen wird, 503: Sonst löschte er offline gespeicherte Editoren.
pub async fn versions(State(st): State<AppState>) -> Response {
    if st.webapps.incomplete() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let list: Vec<serde_json::Value> = st
        .webapps
        .craft_versions()
        .into_iter()
        .map(|(app, version)| serde_json::json!({ "app": app, "version": version }))
        .collect();
    ([(header::CACHE_CONTROL, "no-cache")], Json(list)).into_response()
}

/// Anfrage an einen Ordner weiterreichen (`rest`: Pfad darin, ohne führenden `/`)
async fn serve_from(dir: &Path, rest: &str, req: Request) -> Response {
    let query = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let Ok(uri) = format!("/{rest}{query}").parse::<Uri>() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (mut parts, body) = req.into_parts();
    parts.uri = uri;
    let req = Request::from_parts(parts, body);
    match ServeDir::new(dir).precompressed_br().precompressed_gzip().oneshot(req).await {
        Ok(r) => r.map(Body::new),
        Err(e) => match e {},
    }
}

/// `GET /webapps/<app>/<version>/<pfad>`: Dateien eines Craft-Editors
pub async fn serve_craft(State(st): State<AppState>, req: Request) -> Response {
    let path = req.uri().path().to_string();
    let mut parts = path.trim_start_matches("/webapps/").splitn(3, '/');
    let (Some(app), Some(version)) = (parts.next(), parts.next()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let rest = match parts.next() {
        Some(r) => r.to_string(),
        // `/webapps/wordcraft/0.22.0` → mit `/`, damit relative Adressen stimmen
        None => return axum::response::Redirect::permanent(&format!("{path}/")).into_response(),
    };
    if !def(app).is_some_and(|a| a.craft) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(dir) = st.webapps.dir_for(app, version) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Nur die eigentlichen Dateien, nicht Kennzeichen oder Beispielregeln für andere Server
    let name = rest.rsplit('/').next().unwrap_or("");
    if name.starts_with('.') || name == "_headers" || name == "VERSION" {
        return StatusCode::NOT_FOUND.into_response();
    }
    let index = rest.is_empty() || rest.ends_with("index.html");
    let mut res = serve_from(&dir, &rest, req).await;
    if res.status().is_success() || res.status() == StatusCode::NOT_MODIFIED {
        let h = res.headers_mut();
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(if index { "no-cache" } else { "public, max-age=31536000, immutable" }),
        );
        h.append(header::VARY, HeaderValue::from_static("accept-encoding"));
        let html = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("text/html"));
        if html {
            let page = tokio::fs::read_to_string(dir.join("index.html")).await.unwrap_or_default();
            if let Ok(v) = HeaderValue::from_str(&craft_csp(&page)) {
                h.insert(header::CONTENT_SECURITY_POLICY, v);
            }
        }
        // Eigene Regeln (frame-ancestors) statt der der Oberfläche
        h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    }
    res
}

/// Content-Security-Policy eines Craft-Editors: nur eigene Dateien, das Startskript per Hash.
/// Einbetten darf ihn die Oberfläche bzw. die Vermittlungsseite (`/craft-host/`), auch im Desktop-Client.
fn craft_csp(index_html: &str) -> String {
    let mut scripts = vec!["'self'".to_string(), "'wasm-unsafe-eval'".to_string()];
    scripts.extend(crate::security::inline_script_hashes(index_html));
    format!(
        "default-src 'self'; script-src {}; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; \
         font-src 'self' data:; connect-src 'self' data: blob:; worker-src 'self' blob:; object-src 'none'; \
         base-uri 'self'; form-action 'self'; {}",
        scripts.join(" "),
        crate::security::file_frame_ancestors()
    )
}

/// `GET /tupfer/<pfad>`: der Tupfer Designer in seiner aktuellen Fassung
pub async fn serve_tupfer(State(st): State<AppState>, req: Request) -> Response {
    let path = req.uri().path().to_string();
    let Some(rest) = path.strip_prefix("/tupfer/") else {
        return axum::response::Redirect::permanent("/tupfer/").into_response();
    };
    let Some(cur) = st.webapps.current("tupfer") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let rest = rest.to_string();
    serve_from(&cur.dir, &rest, req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inst(v: &str, bundled: bool) -> Installed {
        Installed { version: v.into(), dir: PathBuf::from(v), bundled }
    }

    #[test]
    fn versions() {
        assert!(newer("0.22.0", "0.21.9"));
        assert!(newer("1.10.0", "1.9.0"));
        assert!(!newer("1.0", "1.0.0"));
        assert!(valid_version("0.22.0"));
        assert!(valid_version("1.0.0-beta.1"));
        assert!(!valid_version("../x"));
        assert!(!valid_version("1/2"));
        assert!(!valid_version(""));
        assert!(!valid_version(".hidden"));
    }

    #[test]
    fn choosing() {
        let list = [inst("0.21.0", true), inst("0.22.0", false), inst("0.20.0", false)];
        assert_eq!(choose(&list, None).unwrap().version, "0.22.0");
        assert_eq!(choose(&list, Some("0.20.0")).unwrap().version, "0.20.0");
        // Festgelegte Version noch nicht da: vorerst die höchste
        assert_eq!(choose(&list, Some("0.19.0")).unwrap().version, "0.22.0");
        assert_eq!(choose(&list, Some("off")), None);
        // Gleiche Version: lieber die mitgelieferte
        let same = [inst("0.22.0", false), inst("0.22.0", true)];
        assert!(choose(&same, None).unwrap().bundled);
        assert_eq!(choose(&[], None), None);
    }

    #[tokio::test]
    async fn missing_apps() {
        let (st, _rx) = crate::state::test_state().await;
        let mut config = st.config.clone();
        config.craft_dir = config.data_dir.join("craft");
        config.tupfer_dir = config.data_dir.join("tupfer");
        config.webapp_updates = Some(FIRST_CHECK);
        config.webapp_pins = [("tupfer".to_string(), "off".to_string())].into();
        assert!(WebApps::new(&config).incomplete());
        for app in ["wordcraft", "gridcraft", "deckcraft"] {
            let dir = config.data_dir.join("webapps").join(app).join("1.0.0");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("index.html"), "x").unwrap();
            std::fs::write(dir.join(MARKER), "1.0.0").unwrap();
        }
        // Abgeschaltetes fehlt nicht; ohne Nachladen gibt es nichts zu erwarten
        assert!(!WebApps::new(&config).incomplete());
        config.webapp_pins.clear();
        assert!(WebApps::new(&config).incomplete());
        config.webapp_updates = None;
        assert!(!WebApps::new(&config).incomplete());
        crate::state::cleanup_test_state(&st);
    }

    #[test]
    fn precompressing() {
        let dir = std::env::temp_dir().join(format!("buero-br-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let text = "Büro ".repeat(2000);
        std::fs::write(dir.join("sub/a.js"), &text).unwrap();
        std::fs::write(dir.join("klein.js"), "x").unwrap();
        std::fs::write(dir.join("bild.png"), &text).unwrap();
        assert_eq!(precompress(&dir, BROTLI_APPS).unwrap(), 1);
        assert_eq!(precompress(&dir, Codec::Gzip).unwrap(), 1);
        // Vorhandenes bleibt, `.br` und `.gz` werden nicht nochmals komprimiert
        assert_eq!(precompress(&dir, BROTLI_APPS).unwrap(), 0);
        let mut out = String::new();
        brotli::Decompressor::new(std::fs::File::open(dir.join("sub/a.js.br")).unwrap(), 4096)
            .read_to_string(&mut out)
            .unwrap();
        assert_eq!(out, text);
        assert_eq!(std::fs::read_dir(dir.join("sub")).unwrap().count(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn asset_names() {
        assert!(craft_asset("wordcraft", "wordcraft-web-0.22.0.zip"));
        assert!(!craft_asset("wordcraft", "wordcraft-0.22.0-linux-x86_64.tar.gz"));
        assert!(!craft_asset("wordcraft", "gridcraft-web-0.20.0.zip"));
        assert!(!craft_asset("wordcraft", "wordcraft-web-0.22.0.zip.asc"));
    }

    #[test]
    fn archive_paths() {
        assert_eq!(below(Path::new("w-0.1/index.html"), Path::new("w-0.1")), Some(PathBuf::from("index.html")));
        assert_eq!(below(Path::new("w-0.1/a/b.js"), Path::new("w-0.1")), Some(PathBuf::from("a/b.js")));
        assert_eq!(below(Path::new("other/index.html"), Path::new("w-0.1")), None);
        assert_eq!(below(Path::new("w-0.1/../../etc/x"), Path::new("w-0.1")), None);
        assert_eq!(below(Path::new("tupfer/editor/_framework/x.wasm"), Path::new("tupfer/editor")), Some(PathBuf::from("_framework/x.wasm")));
    }

    /// Zip mit Unterordner auspacken, `.gz` anlegen
    #[test]
    fn unpack_zip() {
        let dir = std::env::temp_dir().join(format!("buero-webapps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.zip");
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&file).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            z.start_file("app-web-1.0/index.html", o).unwrap();
            z.write_all(b"<html></html>").unwrap();
            z.start_file("app-web-1.0/app.wasm", o).unwrap();
            z.write_all(&vec![0u8; 4096]).unwrap();
            z.start_file("app-web-1.0/snippets/x/inline0.js", o).unwrap();
            z.write_all(b"export {}").unwrap();
            z.start_file("README.md", o).unwrap();
            z.write_all(b"outside").unwrap();
            z.finish().unwrap();
        }
        let dest = dir.join("out");
        unpack(&file, Archive::Zip, None, &dest).unwrap();
        precompress(&dest, Codec::Gzip).unwrap();
        assert!(dest.join("index.html").is_file());
        assert!(dest.join("snippets/x/inline0.js").is_file());
        assert!(dest.join("app.wasm.gz").is_file());
        assert!(!dest.join("README.md").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
