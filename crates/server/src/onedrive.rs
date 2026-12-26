// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Automatische Sicherung nach OneDrive (Microsoft Graph) und
//! Wiederherstellung von dort.
//!
//! Büro bekommt nur Zugriff auf seinen App-Ordner. Unter `sicherungen/` liegen:
//!
//! - `dateien-<Runde>-<Nr>.tar` – Archive mit Originaldateien (`files/ab/<sha256>`),
//!   dazu je ein Verzeichnis `.json`
//! - `buero-<Zeit>.tar.gz` – Datenbank, `secret.key`, Vorschaubilder
//! - `buero-<Zeit>.json` – Verzeichnis der Sicherung: Dateien und die Archive, in
//!   denen sie stecken; kommt zuletzt, erst damit gilt eine Sicherung als vollständig
//!
//! Eine Runde beginnt mit einem Komplettarchiv aller Dateien (ab `MAX_PACK` in
//! mehreren Teilen); danach kommt je Sicherung nur ein Archiv mit den neuen
//! Dateien dazu. Nach `ROUND_DAYS` beginnt eine neue Runde. Alte Sicherungen
//! werden nach der eingestellten Anzahl gelöscht, Archive erst, wenn keine
//! Sicherung sie mehr braucht.
//!
//! Die Archive entstehen beim Hochladen: Größe und Aufbau stehen vorher fest, weil
//! sich Originaldateien nie ändern. Auf dem Server braucht es keinen Platz dafür.
//!
//! Auf Wunsch sind Archive und Dateilisten verschlüsselt (siehe `crypt`). Offen
//! lesbar bleiben Zeitpunkt, Anzahl der Dokumente und Größe. Mit dem Passwort
//! wechselt auch die Runde, damit alle Archive einer Sicherung denselben Schlüssel haben.
//!
//! Einstellungen und Zugang stehen in `onedrive.json` im Datenverzeichnis statt
//! in der Datenbank: So bleibt der Zugang aus den Backups heraus und eine
//! Wiederherstellung ändert ihn nicht.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use anyhow::{anyhow, bail, Context, Result};
use futures_util::{StreamExt, TryStreamExt};
use reqwest::{header, Method, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use shared::{OneDriveBackup, OneDriveLogin, OneDriveSettingsInput, OneDriveStatus};
use tokio::io::AsyncWriteExt;
use tokio_util::io::{StreamReader, SyncIoBridge};

use crate::api::backup;
use crate::crypt::{self, Key};
use crate::state::AppState;
use crate::util::now;

const SETTINGS_FILE: &str = "onedrive.json";
const FORMAT: &str = "buero-onedrive";
/// Version 1 legte jede Datei einzeln unter `files/` ab
const FORMAT_VERSION: u64 = 2;
const OLD_FILES: &str = "files";
const SETS: &str = "sicherungen";
/// Größe der Stücke beim Hochladen (Graph verlangt Vielfache von 320 KiB)
const FRAGMENT: usize = 32 * 320 * 1024;
/// Bis zu dieser Größe geht eine Datei in einer einzigen Anfrage
const SIMPLE_MAX: u64 = 4 * 1024 * 1024;
const PARALLEL: usize = 4;
const MIN_PASSWORD: usize = 10;
/// Größere Komplettarchive aufteilen: Bricht die Übertragung ab, sind nur fertige Teile gesichert
const MAX_PACK: u64 = 4 * 1024 * 1024 * 1024;
/// So lange kommen nur Ergänzungen dazu, dann ein neues Komplettarchiv
const ROUND_DAYS: i64 = 30;
pub(crate) const ATTEMPTS: u32 = 6;
/// Archive ohne Verzeichnis erst nach dieser Zeit löschen: Sie könnten zu einer
/// noch laufenden Sicherung einer anderen Installation gehören
const ORPHAN_AGE: i64 = 2 * 86400;
const NOT_CONNECTED: &str = "Nicht mit OneDrive verbunden";

// ---------------------------------------------------------------------------
// Einstellungen

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    /// Kennung dieser Installation: Aufgeräumt werden nur eigene Sicherungen
    instance: String,
    client_id: String,
    business: bool,
    refresh_token: String,
    enabled: bool,
    weekly: bool,
    hour: i64,
    keep: i64,
    last_attempt: Option<i64>,
    last_success: Option<i64>,
    last_result: String,
    last_error: String,
    /// Seit wann es ununterbrochen nicht klappt
    error_since: Option<i64>,
    /// Laufende Runde (Teil der Archivnamen) und ihr Beginn
    round: String,
    round_start: i64,
    /// Schlüssel für neue Sicherungen (`None`: unverschlüsselt)
    key: Option<Key>,
    /// Frühere Schlüssel, damit ältere Sicherungen einspielbar bleiben
    old_keys: Vec<Key>,
}

impl Settings {
    fn keys(&self) -> Vec<Key> {
        self.key.iter().chain(&self.old_keys).cloned().collect()
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            instance: String::new(),
            client_id: String::new(),
            business: false,
            refresh_token: String::new(),
            enabled: false,
            weekly: false,
            hour: 3,
            keep: 14,
            last_attempt: None,
            last_success: None,
            last_result: String::new(),
            last_error: String::new(),
            error_since: None,
            round: String::new(),
            round_start: 0,
            key: None,
            old_keys: Vec::new(),
        }
    }
}

static SETTINGS_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn load(st: &AppState) -> Result<Settings> {
    match tokio::fs::read(st.config.data_dir.join(SETTINGS_FILE)).await {
        Ok(b) => serde_json::from_slice(&b).context("onedrive.json ist nicht lesbar"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e.into()),
    }
}

async fn update(st: &AppState, f: impl FnOnce(&mut Settings)) -> Result<Settings> {
    let _guard = SETTINGS_LOCK.lock().await;
    let mut s = load(st).await?;
    f(&mut s);
    if s.instance.is_empty() {
        s.instance = hex::encode(rand::random::<[u8; 8]>());
    }
    let path = st.config.data_dir.join(SETTINGS_FILE);
    let tmp = path.with_extension("json.tmp");
    let _ = tokio::fs::remove_file(&tmp).await;
    let mut o = tokio::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    o.mode(0o600);
    let mut file = o.open(&tmp).await?;
    file.write_all(&serde_json::to_vec_pretty(&s)?).await?;
    file.sync_all().await?;
    drop(file);
    tokio::fs::rename(&tmp, &path).await?;
    Ok(s)
}

// ---------------------------------------------------------------------------
// Laufender Zustand

#[derive(Default)]
struct Live {
    login: Option<(u64, OneDriveLogin)>,
    login_error: String,
    /// Sicherung oder Wiederherstellung läuft
    busy: Option<&'static str>,
    phase: String,
    restore_error: String,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);
static LOGIN_ID: AtomicU64 = AtomicU64::new(1);

fn live<R>(f: impl FnOnce(&mut Live) -> R) -> R {
    f(LIVE.lock().unwrap().get_or_insert_with(Live::default))
}

/// Belegt OneDrive für eine Sicherung oder Wiederherstellung
struct Busy(crate::tasks::Task);

impl Busy {
    fn start(kind: &'static str, title: &str) -> Result<Busy> {
        live(|l| {
            if l.busy.is_some() {
                bail!("Eine Sicherung oder Wiederherstellung läuft bereits");
            }
            l.busy = Some(kind);
            l.phase = "Vorbereiten".into();
            Ok(())
        })?;
        Ok(Busy(crate::tasks::start("backup", title, "Vorbereiten", None)))
    }

    fn phase(&self, p: impl Into<String>) {
        let p = p.into();
        live(|l| l.phase = p.clone());
        self.0.phase(p);
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        live(|l| {
            l.busy = None;
            l.phase.clear();
        });
    }
}

pub async fn status(st: &AppState) -> Result<OneDriveStatus> {
    let s = load(st).await?;
    Ok(live(|l| OneDriveStatus {
        connected: !s.refresh_token.is_empty(),
        client_id: s.client_id,
        business: s.business,
        enabled: s.enabled,
        weekly: s.weekly,
        hour: s.hour,
        keep: s.keep,
        encrypted: s.key.is_some(),
        last_success: s.last_success,
        last_result: s.last_result,
        last_error: s.last_error,
        error_since: s.error_since,
        login: l.login.as_ref().map(|(_, x)| x.clone()),
        login_error: l.login_error.clone(),
        running: l.busy == Some("backup"),
        restoring: l.busy == Some("restore"),
        phase: l.phase.clone(),
        restore_error: l.restore_error.clone(),
    }))
}

pub async fn configure(st: &AppState, i: OneDriveSettingsInput) -> Result<()> {
    let client_id = i.client_id.map(|c| c.trim().to_lowercase());
    if client_id.as_ref().is_some_and(|c| !c.is_empty() && !(c.len() == 36 && c.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))) {
        bail!("Die Anwendungs-ID hat die Form 00000000-0000-0000-0000-000000000000");
    }
    if i.hour.is_some_and(|h| !(0..24).contains(&h)) {
        bail!("Ungültige Uhrzeit");
    }
    if i.keep.is_some_and(|k| !(1..=365).contains(&k)) {
        bail!("Es lassen sich 1 bis 365 Sicherungen aufbewahren");
    }
    let key = match i.password {
        Some(p) if p.is_empty() => Some(None),
        Some(p) if p.chars().count() < MIN_PASSWORD => bail!("Das Passwort braucht mindestens {MIN_PASSWORD} Zeichen"),
        Some(p) => Some(Some(tokio::task::spawn_blocking(move || Key::new(&p)).await??)),
        None => None,
    };
    update(st, |s| {
        if let Some(k) = key {
            s.old_keys.extend(std::mem::replace(&mut s.key, k));
            // Neues Komplettarchiv mit dem neuen Schlüssel
            s.round.clear();
        }
        let id = client_id.unwrap_or_else(|| s.client_id.clone());
        let business = i.business.unwrap_or(s.business);
        if id != s.client_id || business != s.business {
            // Der Zugang gehört zur bisherigen Anwendung
            s.refresh_token.clear();
            s.client_id = id;
            s.business = business;
        }
        s.enabled = i.enabled.unwrap_or(s.enabled);
        s.weekly = i.weekly.unwrap_or(s.weekly);
        s.hour = i.hour.unwrap_or(s.hour);
        s.keep = i.keep.unwrap_or(s.keep);
    })
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Anmeldung (OAuth 2.0 Device Authorization Grant)

pub(crate) fn token_url(st: &AppState, business: bool, what: &str) -> String {
    let tenant = if business { "organizations" } else { "consumers" };
    format!("{}/{tenant}/oauth2/v2.0/{what}", st.config.onedrive_login_url)
}

fn scope(s: &Settings) -> &'static str {
    // Privat genügt der eigene App-Ordner; für Firmenkonten nennt Microsoft das
    // engere Recht beim Hochladen nicht
    if s.business {
        "offline_access Files.ReadWrite"
    } else {
        "offline_access Files.ReadWrite.AppFolder"
    }
}

pub(crate) async fn post_form(st: &AppState, url: &str, form: &[(&str, &str)]) -> Result<(bool, Value)> {
    let r = st.http.post(url).timeout(Duration::from_secs(60)).form(form).send().await.map_err(net_error)?;
    let ok = r.status().is_success();
    let v = r.json().await.context("Unerwartete Antwort der Microsoft-Anmeldung")?;
    Ok((ok, v))
}

fn login_message(v: &Value) -> String {
    let text = v["error_description"].as_str().or(v["error"].as_str()).unwrap_or("unbekannter Fehler");
    // Die Folgezeilen enthalten nur Kennungen für den Support
    text.lines().next().unwrap_or("").chars().take(300).collect()
}

/// Anmeldung beginnen: liefert den Code, der bei Microsoft einzugeben ist, und
/// wartet im Hintergrund auf die Bestätigung.
pub async fn connect(st: &AppState) -> Result<OneDriveLogin> {
    let s = load(st).await?;
    if s.client_id.is_empty() {
        bail!("Bitte zuerst die Anwendungs-ID eintragen");
    }
    let device = Device::request(st, &s.client_id, s.business, scope(&s)).await?;
    let login = device.login.clone();
    let id = LOGIN_ID.fetch_add(1, Ordering::Relaxed);
    live(|l| {
        l.login = Some((id, login.clone()));
        l.login_error.clear();
    });
    let st = st.clone();
    tokio::spawn(async move {
        let res = tokio::select! {
            r = wait_for_login(&st, &s, id, device) => r,
            _ = st.restart.cancelled() => Ok(()),
        };
        live(|l| {
            if l.login.as_ref().is_some_and(|(i, _)| *i == id) {
                l.login = None;
                l.login_error = res.err().map(|e| format!("{e:#}")).unwrap_or_default();
            }
        });
    });
    Ok(login)
}

async fn wait_for_login(st: &AppState, s: &Settings, id: u64, device: Device) -> Result<()> {
    let Some(v) = device.wait(st, || live(|l| l.login.as_ref().is_some_and(|(i, _)| *i == id))).await? else { return Ok(()) };
    let refresh = v["refresh_token"].as_str().context("Microsoft hat keinen dauerhaften Zugang erteilt")?.to_string();
    update(st, |x| {
        // Inzwischen andere Anwendung eingetragen: Zugang passt nicht mehr
        if x.client_id == s.client_id && x.business == s.business {
            x.refresh_token = refresh;
            x.last_error.clear();
            x.error_since = None;
            x.last_attempt = None;
        }
    })
    .await?;
    tracing::info!("OneDrive verbunden");
    Ok(())
}

/// Eingetragene App-Registrierung: Anwendungs-ID (leer = keine) und ob Firmenkonto
pub(crate) async fn registration(st: &AppState) -> Result<(String, bool)> {
    let s = load(st).await?;
    Ok((s.client_id, s.business))
}

/// Laufende Anmeldung mit einem Code, der bei Microsoft einzugeben ist
pub(crate) struct Device {
    pub login: OneDriveLogin,
    client_id: String,
    business: bool,
    code: String,
    interval: u64,
}

impl Device {
    pub async fn request(st: &AppState, client_id: &str, business: bool, scope: &str) -> Result<Device> {
        let (ok, v) = post_form(st, &token_url(st, business, "devicecode"), &[("client_id", client_id), ("scope", scope)]).await?;
        if !ok {
            bail!("Microsoft lehnt die Anmeldung ab: {}", login_message(&v));
        }
        let text = |k: &str| v[k].as_str().map(str::to_string).with_context(|| format!("Antwort der Anmeldung ohne {k}"));
        let expires_at = now() + v["expires_in"].as_i64().unwrap_or(900);
        Ok(Device {
            login: OneDriveLogin { code: text("user_code")?, url: text("verification_uri")?, expires_at },
            client_id: client_id.into(),
            business,
            code: text("device_code")?,
            interval: v["interval"].as_u64().unwrap_or(5).max(1),
        })
    }

    /// Auf die Bestätigung warten; `None`, sobald `current` nicht mehr gilt
    pub async fn wait(mut self, st: &AppState, current: impl Fn() -> bool) -> Result<Option<Value>> {
        loop {
            tokio::time::sleep(Duration::from_secs(self.interval)).await;
            if !current() {
                return Ok(None);
            }
            if now() > self.login.expires_at {
                bail!("Der Code ist abgelaufen – bitte erneut verbinden");
            }
            let form = [
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("client_id", self.client_id.as_str()),
                ("device_code", self.code.as_str()),
            ];
            // Kurze Netzstörung: beim nächsten Mal weiter
            let Ok((ok, v)) = post_form(st, &token_url(st, self.business, "token"), &form).await else { continue };
            if ok {
                return Ok(current().then_some(v));
            }
            match v["error"].as_str().unwrap_or("") {
                "authorization_pending" => {}
                "slow_down" => self.interval += 5,
                "authorization_declined" | "access_denied" => bail!("Der Zugriff wurde abgelehnt"),
                "expired_token" => bail!("Der Code ist abgelaufen – bitte erneut verbinden"),
                _ => bail!("Anmeldung fehlgeschlagen: {}", login_message(&v)),
            }
        }
    }
}

/// Verbindung trennen bzw. laufende Anmeldung abbrechen
pub async fn disconnect(st: &AppState) -> Result<()> {
    live(|l| {
        l.login = None;
        l.login_error.clear();
    });
    update(st, |s| {
        s.refresh_token.clear();
        s.last_error.clear();
        s.error_since = None;
    })
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Microsoft Graph

/// Ohne Adresse: Upload-Adressen enthalten einen Zugang und gehören nicht in Meldungen
pub(crate) fn net_error(e: reqwest::Error) -> anyhow::Error {
    anyhow::Error::from(e.without_url()).context("Microsoft ist nicht erreichbar")
}

struct Graph {
    st: AppState,
    settings: Settings,
    /// Zugriffsschlüssel und Ablaufzeit
    token: tokio::sync::Mutex<Option<(String, i64)>>,
}

#[derive(Debug, Clone)]
struct Item {
    id: String,
    size: u64,
    modified: i64,
}

impl Graph {
    async fn open(st: &AppState) -> Result<Graph> {
        let settings = load(st).await?;
        if settings.refresh_token.is_empty() {
            bail!(NOT_CONNECTED);
        }
        Ok(Graph { st: st.clone(), settings, token: Default::default() })
    }

    /// `stale`: dieser Zugriffsschlüssel wurde abgelehnt
    async fn access_token(&self, stale: Option<&str>) -> Result<String> {
        let mut t = self.token.lock().await;
        if let Some((token, until)) = t.as_ref() {
            if *until > now() + 120 && stale != Some(token.as_str()) {
                return Ok(token.clone());
            }
        }
        // Neu lesen: Microsoft tauscht den dauerhaften Schlüssel bei jeder Verwendung
        let s = load(&self.st).await?;
        if s.refresh_token.is_empty() {
            bail!(NOT_CONNECTED);
        }
        let form = [
            ("grant_type", "refresh_token"),
            ("client_id", s.client_id.as_str()),
            ("refresh_token", s.refresh_token.as_str()),
            ("scope", scope(&s)),
        ];
        let url = token_url(&self.st, s.business, "token");
        let mut n = 0;
        let v = loop {
            match post_form(&self.st, &url, &form).await {
                Ok((true, v)) => break v,
                Ok((false, v)) if v["error"] == "invalid_grant" => {
                    bail!("Der Zugang zu OneDrive ist abgelaufen oder wurde widerrufen – bitte neu verbinden")
                }
                Ok((false, v)) if v["error"] != "temporarily_unavailable" => bail!("Anmeldung bei OneDrive fehlgeschlagen: {}", login_message(&v)),
                r => {
                    n += 1;
                    if n >= ATTEMPTS {
                        r?;
                        bail!("Die Microsoft-Anmeldung ist gerade nicht verfügbar");
                    }
                    tokio::time::sleep(backoff(n, None)).await;
                }
            }
        };
        let access = v["access_token"].as_str().context("Antwort der Anmeldung ohne access_token")?.to_string();
        if let Some(r) = v["refresh_token"].as_str().map(str::to_string) {
            let old = s.refresh_token;
            update(&self.st, |x| {
                if x.refresh_token == old {
                    x.refresh_token = r;
                }
            })
            .await?;
        }
        *t = Some((access.clone(), now() + v["expires_in"].as_i64().unwrap_or(3600)));
        Ok(access)
    }

    fn path(&self, rel: &str, suffix: &str) -> String {
        format!("{}/me/drive/special/approot:/{rel}{suffix}", self.st.config.onedrive_graph_url)
    }

    /// Anfrage mit Wiederholung bei Drosselung, Serverfehlern und Netzstörungen.
    /// Fehler 404 kommt als `None` zurück.
    async fn send(&self, method: Method, url: &str, build: impl Fn(RequestBuilder) -> RequestBuilder) -> Result<Option<Response>> {
        let mut stale: Option<String> = None;
        let mut n = 0;
        loop {
            let token = self.access_token(stale.as_deref()).await?;
            let res = build(self.st.http.request(method.clone(), url).bearer_auth(&token)).send().await;
            n += 1;
            match res {
                Ok(r) if r.status().is_success() => return Ok(Some(r)),
                Ok(r) if r.status() == StatusCode::NOT_FOUND => return Ok(None),
                Ok(r) if r.status() == StatusCode::UNAUTHORIZED && stale.is_none() => stale = Some(token),
                Ok(r) if retryable(r.status()) && n < ATTEMPTS => tokio::time::sleep(backoff(n, Some(&r))).await,
                Ok(r) => return Err(graph_error(r).await),
                Err(_) if n < ATTEMPTS => tokio::time::sleep(backoff(n, None)).await,
                Err(e) => return Err(net_error(e)),
            }
        }
    }

    /// Dateien eines Ordners (leer, wenn es ihn noch nicht gibt)
    async fn list(&self, folder: &str) -> Result<HashMap<String, Item>> {
        let mut url = self.path(folder, ":/children?$top=1000&$select=id,name,size,file,lastModifiedDateTime");
        let mut out = HashMap::new();
        loop {
            let Some(r) = self.send(Method::GET, &url, |b| b).await? else { return Ok(out) };
            let v: Value = r.json().await.map_err(net_error)?;
            for e in v["value"].as_array().context("Unerwartete Antwort von OneDrive")? {
                if e["file"].is_null() {
                    continue;
                }
                let (Some(name), Some(id)) = (e["name"].as_str(), e["id"].as_str()) else { continue };
                let modified = e["lastModifiedDateTime"].as_str().and_then(parse_time).unwrap_or_else(now);
                out.insert(name.to_string(), Item { id: id.into(), size: e["size"].as_u64().unwrap_or(0), modified });
            }
            match v["@odata.nextLink"].as_str() {
                Some(next) => url = next.to_string(),
                None => return Ok(out),
            }
        }
    }

    async fn delete(&self, id: &str) -> Result<()> {
        self.send(Method::DELETE, &format!("{}/me/drive/items/{id}", self.st.config.onedrive_graph_url), |b| b).await?;
        Ok(())
    }

    async fn delete_folder(&self, name: &str) -> Result<()> {
        let Some(r) = self.send(Method::GET, &self.path(name, "?$select=id"), |b| b).await? else { return Ok(()) };
        let v: Value = r.json().await.map_err(net_error)?;
        self.delete(v["id"].as_str().context("Unerwartete Antwort von OneDrive")?).await
    }

    async fn json<T: serde::de::DeserializeOwned>(&self, item: &Item) -> Result<T> {
        let b = self.get(&item.id).await?.bytes().await.map_err(net_error)?;
        serde_json::from_slice(&b).context("Ein Verzeichnis in OneDrive ist nicht lesbar")
    }

    async fn get(&self, id: &str) -> Result<Response> {
        let url = format!("{}/me/drive/items/{id}/content", self.st.config.onedrive_graph_url);
        self.send(Method::GET, &url, |b| b.timeout(Duration::from_secs(6 * 3600))).await?.context("Datei fehlt in OneDrive")
    }

    /// Datei holen; liefert den SHA-256 des Inhalts
    async fn download(&self, id: &str, dest: &Path) -> Result<String> {
        let mut n = 0;
        loop {
            n += 1;
            let res: Result<String> = async {
                let mut body = self.get(id).await?.bytes_stream();
                let mut f = tokio::io::BufWriter::new(tokio::fs::File::create(dest).await?);
                let mut h = Sha256::new();
                while let Some(chunk) = body.try_next().await.map_err(net_error)? {
                    h.update(&chunk);
                    f.write_all(&chunk).await?;
                }
                f.flush().await?;
                Ok(hex::encode(h.finalize()))
            }
            .await;
            match res {
                // Verbindung mitten in der Übertragung abgerissen
                Err(e) if n < 3 && e.root_cause().downcast_ref::<std::io::Error>().is_none() => tokio::time::sleep(backoff(n, None)).await,
                r => return r,
            }
        }
    }

    async fn upload_bytes(&self, rel: &str, data: Vec<u8>) -> Result<()> {
        self.upload(rel, Source::bytes(data), |_| {}).await
    }

    /// Hochladen; `progress` bekommt die bisher übertragenen Bytes
    async fn upload(&self, rel: &str, source: Source, progress: impl Fn(u64)) -> Result<()> {
        let source = Arc::new(source);
        let size = source.size;
        if size <= SIMPLE_MAX {
            let data = bytes_of(read_source(&source, 0, size as usize).await?);
            self.send(Method::PUT, &self.path(rel, ":/content"), |b| {
                b.header(header::CONTENT_TYPE, "application/octet-stream").body(data.clone())
            })
            .await?
            .context("App-Ordner in OneDrive nicht gefunden")?;
            progress(size);
            return Ok(());
        }
        let body = json!({ "item": { "@microsoft.graph.conflictBehavior": "replace" } });
        let r = self
            .send(Method::POST, &self.path(rel, ":/createUploadSession"), |b| b.json(&body))
            .await?
            .context("App-Ordner in OneDrive nicht gefunden")?;
        let session: Value = r.json().await.map_err(net_error)?;
        // Diese Adresse trägt ihren Zugang selbst; ein Authorization-Header wäre falsch
        let url = session["uploadUrl"].as_str().context("OneDrive hat keine Upload-Adresse geliefert")?;
        let res = self.upload_fragments(url, &source, progress).await;
        if res.is_err() {
            let _ = self.st.http.delete(url).timeout(Duration::from_secs(30)).send().await;
        }
        res
    }

    async fn upload_fragments(&self, url: &str, source: &Arc<Source>, progress: impl Fn(u64)) -> Result<()> {
        let size = source.size;
        let mut pos = 0u64;
        let mut n = 0;
        while pos < size {
            let len = (FRAGMENT as u64).min(size - pos);
            let buf = read_source(source, pos, len as usize).await?;
            let range = format!("bytes {pos}-{}/{size}", pos + len - 1);
            let res = self.st.http.put(url).header(header::CONTENT_RANGE, range).body(buf).send().await;
            n += 1;
            match res {
                // 201/200: Datei fertig, 202: nächstes Stück
                Ok(r) if matches!(r.status(), StatusCode::OK | StatusCode::CREATED) => {
                    progress(size);
                    return Ok(());
                }
                Ok(r) if r.status().is_success() => {
                    pos += len;
                    n = 0;
                    progress(pos);
                    continue;
                }
                Ok(r) if r.status() == StatusCode::NOT_FOUND => bail!("OneDrive hat den Upload abgebrochen"),
                Ok(r) if (retryable(r.status()) || r.status() == StatusCode::RANGE_NOT_SATISFIABLE) && n < ATTEMPTS => {
                    tokio::time::sleep(backoff(n, Some(&r))).await
                }
                Ok(r) => return Err(graph_error(r).await),
                Err(_) if n < ATTEMPTS => tokio::time::sleep(backoff(n, None)).await,
                Err(e) => return Err(net_error(e)),
            }
            // Wo geht es weiter? Das Stück kann trotz Fehler angekommen sein.
            if let Ok(r) = self.st.http.get(url).timeout(Duration::from_secs(60)).send().await {
                if let Ok(v) = r.json::<Value>().await {
                    let next = v["nextExpectedRanges"][0].as_str().and_then(|x| x.split('-').next()?.parse::<u64>().ok());
                    pos = next.filter(|p| *p < size).unwrap_or(pos);
                }
            }
        }
        bail!("OneDrive hat den Upload nicht abgeschlossen")
    }
}

enum Part {
    Bytes(Vec<u8>),
    File(PathBuf),
    /// Verschlüsselte Blöcke eines anderen Inhalts
    Sealed(Box<Source>, crypt::FileKey),
}

/// Inhalt zum Hochladen, an jeder Stelle lesbar: Datei, Bytes oder ein tar-Archiv,
/// das es so nirgends auf der Platte gibt
#[derive(Default)]
struct Source {
    /// Anfang und Inhalt der Abschnitte, lückenlos hintereinander
    parts: Vec<(u64, Part)>,
    size: u64,
}

impl Source {
    fn bytes(data: Vec<u8>) -> Source {
        let mut s = Source::default();
        s.push(data.len() as u64, Part::Bytes(data));
        s
    }

    fn file(path: &Path) -> std::io::Result<Source> {
        let mut s = Source::default();
        s.push(std::fs::metadata(path)?.len(), Part::File(path.into()));
        Ok(s)
    }

    /// tar-Archiv mit `files/ab/<sha>` wie im Datenverzeichnis
    fn tar(files: &[PackFile]) -> Result<Source> {
        let mut s = Source::default();
        for f in files {
            let mut h = tar::Header::new_gnu();
            h.set_path(format!("files/{}/{}", &f.sha[..2], f.sha))?;
            h.set_size(f.size);
            h.set_mode(0o644);
            h.set_mtime(0);
            h.set_cksum();
            s.push(512, Part::Bytes(h.as_bytes().to_vec()));
            s.push(f.size, Part::File(f.path.clone()));
            let pad = f.size.next_multiple_of(512) - f.size;
            s.push(pad, Part::Bytes(vec![0; pad as usize]));
        }
        s.push(1024, Part::Bytes(vec![0; 1024]));
        Ok(s)
    }

    fn sealed(self, key: Option<&Key>) -> Result<Source> {
        let Some(key) = key else { return Ok(self) };
        let (header, file_key) = key.begin()?;
        let mut s = Source::bytes(header);
        s.push(crypt::sealed_size(self.size), Part::Sealed(Box::new(self), file_key));
        Ok(s)
    }

    fn push(&mut self, len: u64, part: Part) {
        if len > 0 {
            self.parts.push((self.size, part));
            self.size += len;
        }
    }

    fn read(&self, mut pos: u64, len: usize) -> std::io::Result<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        let mut out = vec![0; len];
        let mut done = 0;
        let mut i = self.parts.partition_point(|(start, _)| *start <= pos).saturating_sub(1);
        while done < len {
            let (start, part) = &self.parts[i];
            let end = self.parts.get(i + 1).map_or(self.size, |p| p.0);
            let n = (len - done).min((end - pos) as usize);
            let buf = &mut out[done..done + n];
            let offset = pos - start;
            match part {
                Part::Bytes(b) => buf.copy_from_slice(&b[offset as usize..offset as usize + n]),
                Part::File(p) => {
                    let mut f = std::fs::File::open(p)?;
                    f.seek(SeekFrom::Start(offset))?;
                    f.read_exact(buf)?;
                }
                Part::Sealed(s, key) => key.read_at(offset, buf, s.size, |p, n| s.read(p, n))?,
            }
            done += n;
            pos += n as u64;
            i += 1;
        }
        Ok(out)
    }
}

async fn read_source(s: &Arc<Source>, pos: u64, len: usize) -> Result<Vec<u8>> {
    let s = s.clone();
    Ok(tokio::task::spawn_blocking(move || s.read(pos, len)).await??)
}

fn bytes_of(v: Vec<u8>) -> axum::body::Bytes {
    v.into()
}

pub(crate) fn retryable(s: StatusCode) -> bool {
    s == StatusCode::TOO_MANY_REQUESTS || s == StatusCode::REQUEST_TIMEOUT || (s.is_server_error() && s != StatusCode::INSUFFICIENT_STORAGE)
}

pub(crate) fn backoff(attempt: u32, r: Option<&Response>) -> Duration {
    let asked = r.and_then(|r| r.headers().get(header::RETRY_AFTER)?.to_str().ok()?.parse::<u64>().ok());
    Duration::from_secs(asked.unwrap_or(1 << attempt.min(6)).min(300))
}

async fn graph_error(r: Response) -> anyhow::Error {
    let status = r.status();
    let v: Value = r.json().await.unwrap_or_default();
    let code = v["error"]["code"].as_str().unwrap_or("");
    if status == StatusCode::INSUFFICIENT_STORAGE || code == "quotaLimitReached" {
        return anyhow!("Der Speicherplatz in OneDrive ist voll");
    }
    let msg: String = v["error"]["message"].as_str().unwrap_or(code).chars().take(300).collect();
    anyhow!("OneDrive meldet Fehler {}: {msg}", status.as_u16())
}

/// `2026-12-24T03:00:00Z` (auch mit Sekundenbruchteilen) → Unix-Zeit
pub(crate) fn parse_time(s: &str) -> Option<i64> {
    let day = crate::util::date_to_ts(s.get(..10)?)?;
    let part = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    Some(day + part(11..13)? * 3600 + part(14..16)? * 60 + part(17..19)?)
}

// ---------------------------------------------------------------------------
// Sicherung

/// Verzeichnis einer Sicherung (`.json`)
#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    format: String,
    format_version: u64,
    instance: String,
    app_version: String,
    created_at: i64,
    documents: i64,
    /// Größe aller Originaldateien zusammen
    #[serde(default)]
    size: u64,
    /// SHA-256 und Größe aller Originaldateien (leer, wenn verschlüsselt)
    files: Vec<(String, u64)>,
    /// Verschlüsselte Fassung von `files` (Base64)
    #[serde(default)]
    sealed: Option<String>,
    /// Archive (ohne Endung), in denen sie stecken
    #[serde(default)]
    packs: Vec<String>,
}

/// Verzeichnis eines Archivs mit Originaldateien (`.json`)
#[derive(Debug, Serialize, Deserialize)]
struct PackIndex {
    instance: String,
    /// Größe des Archivs
    size: u64,
    files: Vec<String>,
    /// Verschlüsselte Fassung von `files` (Base64)
    #[serde(default)]
    sealed: Option<String>,
}

fn seal_list<T: Serialize>(key: Option<&Key>, list: Vec<T>) -> Result<(Vec<T>, Option<String>)> {
    match key {
        Some(k) => Ok((Vec::new(), Some(BASE64.encode(k.seal(&serde_json::to_vec(&list)?)?)))),
        None => Ok((list, None)),
    }
}

fn open_list<T: serde::de::DeserializeOwned>(keys: &[Key], list: Vec<T>, sealed: Option<&str>) -> Result<Vec<T>> {
    match sealed {
        Some(s) => Ok(serde_json::from_slice(&crypt::open(keys, &BASE64.decode(s)?)?)?),
        None => Ok(list),
    }
}

impl Manifest {
    /// Verschlüsselt, ohne dass einer der Schlüssel passt?
    fn locked(&self, keys: &[Key]) -> bool {
        let header = self.sealed.as_ref().and_then(|s| BASE64.decode(s).ok());
        self.sealed.is_some() && !header.is_some_and(|h| matches!(crypt::find(keys, &h), Ok(Some(_))))
    }
}

struct PackFile {
    sha: String,
    path: PathBuf,
    size: u64,
}

/// Feste Links auf Dateien im `tmp`-Ordner: So bleiben sie lesbar, auch wenn ein
/// Dokument während der Sicherung gelöscht wird.
struct Links(Vec<PathBuf>);

impl Drop for Links {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Auf Archive von höchstens `max` Bytes verteilen (größere Dateien allein)
fn split_packs(files: Vec<PackFile>, max: u64) -> Vec<Vec<PackFile>> {
    let mut out: Vec<Vec<PackFile>> = Vec::new();
    let mut sum = 0;
    for f in files {
        if out.is_empty() || sum + f.size > max {
            out.push(Vec::new());
            sum = 0;
        }
        sum += f.size;
        out.last_mut().unwrap().push(f);
    }
    out
}

/// Zeitstempel für Namen in OneDrive (deutsche Zeit)
fn stamp(ts: i64) -> String {
    let (date, time) = crate::blink::local_date_time(ts);
    format!("{date}-{}", time.replace(':', ""))
}

fn is_sha(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Läuft gerade etwas? Sonst Sicherung im Hintergrund starten.
pub async fn start_backup(st: &AppState) -> Result<()> {
    if load(st).await?.refresh_token.is_empty() {
        bail!(NOT_CONNECTED);
    }
    let busy = Busy::start("backup", "Sicherung nach OneDrive")?;
    let st = st.clone();
    tokio::spawn(async move {
        run_backup(&st, busy).await;
    });
    Ok(())
}

async fn run_backup(st: &AppState, busy: Busy) {
    let started = now();
    let res = tokio::select! {
        r = backup_inner(st, &busy) => r,
        // Kein Fehler: Nach dem Neustart geht es weiter, Hochgeladenes bleibt
        _ = st.restart.cancelled() => return,
    };
    let mut report = false;
    let saved = update(st, |s| {
        let before = s.last_attempt.replace(started);
        match &res {
            Ok(text) => {
                s.last_success = Some(started);
                s.last_result = text.clone();
                s.last_error.clear();
                s.error_since = None;
            }
            Err(e) => {
                s.last_error = format!("{e:#}");
                report = report_failure(s.error_since, before, started);
                s.error_since.get_or_insert(started);
            }
        }
    })
    .await;
    match res {
        Ok(text) => tracing::info!("Sicherung nach OneDrive: {text}"),
        Err(e) => {
            tracing::warn!("Sicherung nach OneDrive fehlgeschlagen: {e:#}");
            if report {
                let msg = crate::push::Message::new("Sicherung fehlgeschlagen", &format!("OneDrive: {e:#}"), "/#/einstellungen".into(), "backup");
                crate::push::notify(st, crate::push::Kind::Backup, msg).await;
            }
        }
    }
    if let Err(e) = saved {
        tracing::warn!("OneDrive: Stand nicht gespeichert: {e:#}");
    }
}

/// Fehler als Benachrichtigung melden? Beim ersten Mal und dann einmal am Tag,
/// solange es nicht klappt – nicht bei jedem stündlichen Versuch.
fn report_failure(since: Option<i64>, before: Option<i64>, now: i64) -> bool {
    match (since, before) {
        (Some(since), Some(before)) => (now - since) / 86400 > (before - since) / 86400,
        _ => true,
    }
}

async fn backup_inner(st: &AppState, busy: &Busy) -> Result<String> {
    let g = Graph::open(st).await?;
    busy.phase("Datenbank sichern");
    let archive = st.storage.tmp_dir().join(format!("onedrive-{:016x}.tar.gz", rand::random::<u64>()));
    let res = backup_with(st, busy, &g, &archive).await;
    let _ = tokio::fs::remove_file(&archive).await;
    res
}

async fn backup_with(st: &AppState, busy: &Busy, g: &Graph, archive: &Path) -> Result<String> {
    let snap = backup::snapshot(st).await.map_err(|e| anyhow!(e.message))?;
    let (created_at, documents) = (snap.created_at, snap.documents);
    let shas = snap.shas.clone();
    {
        let (data, archive) = (st.config.data_dir.clone(), archive.to_path_buf());
        tokio::task::spawn_blocking(move || -> Result<()> {
            let gz = flate2::write::GzEncoder::new(std::fs::File::create(&archive)?, flate2::Compression::fast());
            let gz = backup::write_archive(gz, &data, &snap, &["secret.key", "thumbs"])?;
            gz.finish()?;
            Ok(())
        })
        .await??;
    }

    busy.phase("Dateien vergleichen");
    let mut own = load(st).await?;
    if own.round.is_empty() || created_at - own.round_start >= ROUND_DAYS * 86400 {
        // Gleich merken: Nach einem Abbruch geht es in derselben Runde weiter
        own = update(st, |s| {
            s.round = stamp(created_at);
            s.round_start = created_at;
        })
        .await?;
    }
    let prefix = format!("dateien-{}-", own.round);
    let sets = g.list(SETS).await?;
    // Was schon in Archiven dieser Runde steckt
    let mut held: HashMap<String, String> = HashMap::new();
    let mut number = 0;
    for name in sets.keys().filter_map(|n| n.strip_suffix(".tar")).filter(|n| n.starts_with(&prefix)) {
        number = number.max(name[prefix.len()..].parse::<u32>().unwrap_or(0));
        let Some(item) = sets.get(&format!("{name}.json")) else { continue };
        let index: PackIndex = g.json(item).await?;
        if sets[&format!("{name}.tar")].size == index.size {
            // Nicht lesbar: Dateien lieber noch einmal hochladen
            match open_list(&own.keys(), index.files, index.sealed.as_deref()) {
                Ok(files) => held.extend(files.into_iter().map(|f| (f, name.to_string()))),
                Err(e) => tracing::warn!("OneDrive: Archiv {name}: {e:#}"),
            }
        }
    }
    let full = held.is_empty();

    let mut files = Vec::new();
    let mut packs = HashSet::new();
    let mut todo = Vec::new();
    let mut links = Links(Vec::new());
    let mut missing = 0;
    for sha in shas.into_iter().filter(|s| is_sha(s)) {
        let path = st.storage.file_path(&sha);
        // Seit dem Datenbankstand gelöscht
        let Ok(m) = tokio::fs::metadata(&path).await else {
            missing += 1;
            continue;
        };
        files.push((sha.clone(), m.len()));
        if let Some(pack) = held.get(&sha) {
            packs.insert(pack.clone());
            continue;
        }
        let link = st.storage.tmp_dir().join(format!("onedrive-{:016x}", rand::random::<u64>()));
        let path = if tokio::fs::hard_link(&path, &link).await.is_ok() {
            links.0.push(link.clone());
            link
        } else {
            path
        };
        todo.push(PackFile { sha, path, size: m.len() });
    }
    let bytes: u64 = todo.iter().map(|t| t.size).sum();
    let count = todo.len();
    let mut sent = 0;
    for part in split_packs(todo, MAX_PACK) {
        number += 1;
        let name = format!("{prefix}{number:03}");
        let source = Source::tar(&part)?.sealed(own.key.as_ref())?;
        let size = source.size;
        let what = if full { "Komplettarchiv" } else { "Neue Dateien" };
        g.upload(&format!("{SETS}/{name}.tar"), source, |n| busy.phase(format!("{what}: {} von {}", mb(sent + n), mb(bytes)))).await?;
        let (files, sealed) = seal_list(own.key.as_ref(), part.iter().map(|f| f.sha.clone()).collect())?;
        let index = PackIndex { instance: own.instance.clone(), size, files, sealed };
        g.upload_bytes(&format!("{SETS}/{name}.json"), serde_json::to_vec(&index)?).await?;
        sent += part.iter().map(|f| f.size).sum::<u64>();
        packs.insert(name);
    }
    drop(links);

    busy.phase("Datenbank hochladen");
    let name = format!("buero-{}", stamp(created_at));
    g.upload(&format!("{SETS}/{name}.tar.gz"), Source::file(archive)?.sealed(own.key.as_ref())?, |_| {}).await?;
    let mut packs: Vec<String> = packs.into_iter().collect();
    packs.sort();
    let size = files.iter().map(|f| f.1).sum();
    let (files, sealed) = seal_list(own.key.as_ref(), files)?;
    let manifest = Manifest {
        format: FORMAT.into(),
        format_version: FORMAT_VERSION,
        instance: own.instance,
        app_version: crate::api::server_version().to_string(),
        created_at,
        documents,
        size,
        files,
        sealed,
        packs,
    };
    g.upload_bytes(&format!("{SETS}/{name}.json"), serde_json::to_vec(&manifest)?).await?;

    busy.phase("Alte Sicherungen aufräumen");
    // Die Sicherung selbst ist da; Aufräumen holt der nächste Lauf nach
    if let Err(e) = clean_up(st, g).await {
        tracing::warn!("OneDrive: Aufräumen fehlgeschlagen: {e:#}");
    }
    let what = if full { "Komplettarchiv mit" } else { "Ergänzung mit" };
    let mut text = format!("{documents} Dokumente, {what} {count} Dateien ({})", mb(bytes));
    if missing > 0 {
        text.push_str(&format!(", {missing} Dateien fehlten auf dem Server"));
    }
    Ok(text)
}

fn mb(b: u64) -> String {
    format!("{:.1} MB", b as f64 / 1_048_576.0).replace('.', ",")
}

async fn read_manifest(g: &Graph, item: &Item) -> Result<Manifest> {
    let m: Manifest = g.json(item).await?;
    if m.format != FORMAT || m.format_version > FORMAT_VERSION {
        bail!("Die Sicherung stammt von einer neueren Büro-Version");
    }
    Ok(m)
}

/// Eigene Sicherungen über der gewünschten Anzahl löschen, danach eigene Archive,
/// die keine Sicherung mehr nennt. Lässt sich ein Verzeichnis nicht lesen, bleibt
/// alles liegen.
async fn clean_up(st: &AppState, g: &Graph) -> Result<()> {
    let own = load(st).await?;
    let keep = own.keep.max(1) as usize;
    let sets = g.list(SETS).await?;
    let mut all = Vec::new();
    for (name, item) in &sets {
        if let Some(name) = name.strip_suffix(".json").filter(|n| n.starts_with("buero-")) {
            all.push((name, read_manifest(g, item).await?));
        }
    }
    all.sort_by_key(|(_, m)| std::cmp::Reverse(m.created_at));
    // Verzeichnis zuerst: Ohne es gilt die Sicherung bzw. das Archiv nicht mehr
    let remove = |name: String, ext: &'static str| {
        let ids: Vec<String> = [".json", ext].iter().filter_map(|e| Some(sets.get(&format!("{name}{e}"))?.id.clone())).collect();
        async move {
            for id in ids {
                g.delete(&id).await?;
            }
            anyhow::Ok(())
        }
    };
    let mut used: HashSet<&str> = HashSet::new();
    let mut count = 0;
    let mut foreign_old = false;
    for (name, m) in &all {
        if m.instance == own.instance {
            count += 1;
            // Sicherungen im alten Aufbau (Dateien einzeln) ersetzt die neue
            if count > keep || m.format_version < 2 {
                remove(name.to_string(), ".tar.gz").await?;
                continue;
            }
        }
        foreign_old |= m.format_version < 2;
        used.extend(m.packs.iter().map(String::as_str));
    }
    let round = format!("dateien-{}-", own.round);
    for (file, item) in &sets {
        let Some(name) = file.strip_suffix(".json").filter(|n| n.starts_with("dateien-")) else { continue };
        // Archive der laufenden Runde braucht die nächste Sicherung noch
        if !used.contains(name) && !name.starts_with(&round) && g.json::<PackIndex>(item).await?.instance == own.instance {
            remove(name.to_string(), ".tar").await?;
        }
    }
    // Reste abgebrochener Sicherungen
    for (file, item) in &sets {
        let Some(name) = file.strip_suffix(".tar.gz").or(file.strip_suffix(".tar")) else { continue };
        if !sets.contains_key(&format!("{name}.json")) && item.modified < now() - ORPHAN_AGE {
            g.delete(&item.id).await?;
        }
    }
    if !foreign_old {
        g.delete_folder(OLD_FILES).await?;
    }
    Ok(())
}

/// Vorhandene Sicherungen, neueste zuerst
pub async fn backups(st: &AppState) -> Result<Vec<OneDriveBackup>> {
    let g = Graph::open(st).await?;
    let sets = g.list(SETS).await?;
    let g = &g;
    let sizes: HashMap<String, u64> = sets.iter().map(|(n, i)| (n.clone(), i.size)).collect();
    let sizes = &sizes;
    let mut out: Vec<OneDriveBackup> =
        futures_util::stream::iter(sets.into_iter().filter(|(n, _)| n.starts_with("buero-") && n.ends_with(".json")).map(|(n, item)| async move {
            let name = n.trim_end_matches(".json").to_string();
            let archive = *sizes.get(&format!("{name}.tar.gz"))?;
            // Nicht lesbare Verzeichnisse nicht anbieten
            let m = read_manifest(g, &item).await.map_err(|e| tracing::warn!("OneDrive: {n}: {e:#}")).ok()?;
            if m.format_version < 2 {
                return None;
            }
            Some(OneDriveBackup {
                name,
                created_at: m.created_at,
                documents: m.documents,
                size: archive + m.size,
                own: m.instance == g.settings.instance,
                encrypted: m.sealed.is_some(),
                locked: m.locked(&g.settings.keys()),
            })
        }))
        .buffer_unordered(PARALLEL)
        .filter_map(|x| async move { x })
        .collect()
        .await;
    out.sort_by_key(|b| std::cmp::Reverse(b.created_at));
    Ok(out)
}

// ---------------------------------------------------------------------------
// Wiederherstellung

/// Sicherung im Hintergrund holen und prüfen; danach startet der Server neu.
pub async fn start_restore(st: &AppState, name: String, password: Option<String>) -> Result<()> {
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        bail!("Ungültiger Name der Sicherung");
    }
    let busy = Busy::start("restore", "Wiederherstellung aus OneDrive")?;
    // Passwort gleich prüfen, damit die Meldung sofort kommt
    let g = Graph::open(st).await?;
    let sets = g.list(SETS).await?;
    let index = sets.get(&format!("{name}.json")).context("Die Sicherung gibt es in OneDrive nicht mehr")?;
    let mut manifest = read_manifest(&g, index).await?;
    let mut keys = g.settings.keys();
    if manifest.locked(&keys) {
        let Some(p) = password.filter(|p| !p.is_empty()) else { bail!("Diese Sicherung ist verschlüsselt – bitte das Passwort angeben") };
        let data = BASE64.decode(manifest.sealed.as_deref().unwrap_or_default())?;
        keys = vec![tokio::task::spawn_blocking(move || Key::for_data(&p, &data)).await??];
        if crypt::open(&keys, &BASE64.decode(manifest.sealed.as_deref().unwrap_or_default())?).is_err() {
            bail!("Das Passwort stimmt nicht");
        }
    }
    manifest.files = open_list(&keys, std::mem::take(&mut manifest.files), manifest.sealed.as_deref())?;
    if st.restoring.swap(true, Ordering::SeqCst) {
        bail!("Eine Wiederherstellung läuft bereits");
    }
    live(|l| l.restore_error.clear());
    let st = st.clone();
    tokio::spawn(async move {
        let tmp = st.config.data_dir.join(backup::RESTORE_TMP);
        match restore_inner(&st, &busy, &g, &sets, manifest, &keys, &name, &tmp).await {
            Ok(()) => {
                drop(busy);
                st.restart.cancel();
            }
            Err(e) => {
                tracing::warn!("Wiederherstellung aus OneDrive fehlgeschlagen: {e:#}");
                let _ = tokio::fs::remove_dir_all(&tmp).await;
                st.restoring.store(false, Ordering::SeqCst);
                live(|l| l.restore_error = format!("{e:#}"));
            }
        }
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn restore_inner(
    st: &AppState,
    busy: &Busy,
    g: &Graph,
    sets: &HashMap<String, Item>,
    manifest: Manifest,
    keys: &[Key],
    name: &str,
    tmp: &Path,
) -> Result<()> {
    let archive = sets.get(&format!("{name}.tar.gz")).context("Die Sicherung ist in OneDrive unvollständig")?;
    let encrypted = manifest.sealed.is_some();
    let _ = tokio::fs::remove_dir_all(tmp).await;
    tokio::fs::create_dir_all(tmp).await?;

    busy.phase("Datenbank holen");
    let packed = tmp.join("sicherung.tar.gz");
    g.download(&archive.id, &packed).await?;
    let dest = tmp.to_path_buf();
    let (src, k) = (packed.clone(), keys.to_vec());
    tokio::task::spawn_blocking(move || backup::unpack(flate2::read::GzDecoder::new(maybe_open(std::fs::File::open(src)?, encrypted, &k)?), &dest)).await??;
    tokio::fs::remove_file(&packed).await?;

    // Was unverändert noch auf dem Server liegt, muss nicht übertragen werden
    busy.phase("Vorhandene Dateien prüfen");
    let count = manifest.files.len();
    let mut wanted: HashSet<String> = futures_util::stream::iter(manifest.files.into_iter().map(|f| f.0).filter(|s| is_sha(s)).map(|sha| async move {
        let dir = tmp.join("files").join(&sha[..2]);
        tokio::fs::create_dir_all(&dir).await?;
        anyhow::Ok((!take_local(st, &sha, &dir.join(&sha)).await?).then_some(sha))
    }))
    .buffer_unordered(PARALLEL)
    .try_filter_map(|x| async move { Ok(x) })
    .try_collect()
    .await?;

    for pack in &manifest.packs {
        if wanted.is_empty() {
            break;
        }
        let (Some(index), Some(archive)) = (sets.get(&format!("{pack}.json")), sets.get(&format!("{pack}.tar"))) else {
            bail!("Das Archiv {pack}.tar fehlt in OneDrive");
        };
        let index: PackIndex = g.json(index).await?;
        if open_list(keys, index.files, index.sealed.as_deref())?.iter().any(|f| wanted.contains(f)) {
            busy.phase(format!("{} von {count} Dateien", count - wanted.len()));
            wanted = fetch_pack(g, busy, archive, encrypted.then_some(keys), wanted, count, tmp).await.with_context(|| format!("Archiv {pack}.tar"))?;
        }
    }
    if !wanted.is_empty() {
        bail!("{} Dateien fehlen in den Archiven in OneDrive", wanted.len());
    }

    busy.phase("Prüfen");
    backup::finish_prepare(st, tmp).await.map_err(|e| anyhow!(e.message))?;
    Ok(())
}

/// Originaldatei vom Server selbst übernehmen, wenn sie dort unverändert liegt
async fn take_local(st: &AppState, sha: &str, dest: &Path) -> Result<bool> {
    let local = st.storage.file_path(sha);
    if !hash_file(&local).await.is_ok_and(|h| h == sha) {
        return Ok(false);
    }
    // Fester Link spart Platz und Zeit; sonst kopieren
    if tokio::fs::hard_link(&local, dest).await.is_err() {
        tokio::fs::copy(&local, dest).await?;
    }
    Ok(true)
}

/// Gesuchte Dateien aus einem Archiv holen (ohne es zwischenzuspeichern); liefert,
/// was danach noch fehlt.
async fn fetch_pack(
    g: &Graph,
    busy: &Busy,
    archive: &Item,
    keys: Option<&[Key]>,
    wanted: HashSet<String>,
    count: usize,
    tmp: &Path,
) -> Result<HashSet<String>> {
    // Außerhalb des Lesers, damit ein neuer Versuch dort weitermacht
    let wanted = Arc::new(Mutex::new(wanted));
    let mut n = 0;
    loop {
        n += 1;
        let body = g.get(&archive.id).await?.bytes_stream().map_err(|e| std::io::Error::other(net_error(e)));
        let reader = SyncIoBridge::new(StreamReader::new(Box::pin(body)));
        let (open, dir) = (wanted.clone(), tmp.join("files"));
        let keys = keys.map(<[Key]>::to_vec);
        let job = tokio::task::spawn_blocking(move || {
            let reader = maybe_open(reader, keys.is_some(), keys.as_deref().unwrap_or_default())?;
            unpack_files(reader, &open, &dir)
        });
        let progress = async {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                busy.phase(format!("{} von {count} Dateien", count - wanted.lock().unwrap().len()));
            }
        };
        let res = tokio::select! {
            r = job => r?,
            _ = progress => unreachable!(),
        };
        match res {
            Ok(()) => return Ok(std::mem::take(&mut *wanted.lock().unwrap())),
            // Verbindung mitten in der Übertragung abgerissen
            Err(e) if n < 3 && !e.is::<Damaged>() => {
                tracing::warn!("OneDrive: Archiv wird neu geholt: {e:#}");
                tokio::time::sleep(backoff(n, None)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

fn maybe_open<R: std::io::Read + 'static>(r: R, encrypted: bool, keys: &[Key]) -> Result<Box<dyn std::io::Read>> {
    Ok(if encrypted { Box::new(crypt::Opener::new(r, keys)?) } else { Box::new(r) })
}

#[derive(Debug)]
struct Damaged(String);

impl std::fmt::Display for Damaged {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Eine Datei in OneDrive ist beschädigt ({})", self.0)
    }
}

impl std::error::Error for Damaged {}

fn unpack_files(reader: impl std::io::Read, wanted: &Mutex<HashSet<String>>, dir: &Path) -> Result<()> {
    let mut ar = tar::Archive::new(reader);
    for entry in ar.entries()? {
        let mut e = entry?;
        // Nur der Name zählt, das Ziel ergibt sich aus dem Hash
        let Some(sha) = e.path()?.file_name().and_then(|n| n.to_str()).map(str::to_string) else { continue };
        if !wanted.lock().unwrap().contains(&sha) {
            continue;
        }
        let dest = dir.join(&sha[..2]).join(&sha);
        std::io::copy(&mut e, &mut std::fs::File::create(&dest)?)?;
        let mut h = Sha256::new();
        std::io::copy(&mut std::fs::File::open(&dest)?, &mut h)?;
        if hex::encode(h.finalize()) != sha {
            return Err(Damaged(sha).into());
        }
        wanted.lock().unwrap().remove(&sha);
    }
    Ok(())
}

async fn hash_file(path: &Path) -> Result<String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut h = Sha256::new();
        std::io::copy(&mut std::fs::File::open(path)?, &mut h)?;
        Ok(hex::encode(h.finalize()))
    })
    .await?
}

// ---------------------------------------------------------------------------
// Zeitplan

/// Ist die automatische Sicherung fällig? Einmal am Tag bzw. alle sieben Tage ab
/// `hour` Uhr (deutsche Zeit); nach einem Fehler stündlich ein neuer Versuch.
fn due(s: &Settings, now: i64) -> bool {
    if !s.enabled || s.refresh_token.is_empty() {
        return false;
    }
    let Some(last) = s.last_attempt else { return true };
    if !s.last_error.is_empty() {
        return now - last >= 3600;
    }
    let local = |ts: i64| {
        let (date, time) = crate::blink::local_date_time(ts);
        (crate::util::date_to_ts(&date).unwrap_or(0) / 86400, time[..2].parse::<i64>().unwrap_or(0))
    };
    let (today, hour) = local(now);
    hour >= s.hour && today - local(last).0 >= if s.weekly { 7 } else { 1 }
}

/// Hintergrundaufgabe: jede Minute prüfen, ob eine Sicherung fällig ist
pub fn spawn(st: AppState) {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = st.restart.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(60)) => {}
            }
            match load(&st).await {
                Ok(s) if due(&s, now()) => {
                    if let Ok(busy) = Busy::start("backup", "Sicherung nach OneDrive") {
                        run_backup(&st, busy).await;
                    }
                }
                Ok(_) => {}
                Err(e) => tracing::warn!("OneDrive: {e:#}"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::extract::{Request, State};
    use axum::response::{IntoResponse, Response as Reply};

    /// Nachgebaute Microsoft-Dienste: Anmeldung und App-Ordner im Speicher
    #[derive(Default)]
    struct Fake {
        base: String,
        /// Pfad → (Inhalt, Änderungszeit)
        files: HashMap<String, (Vec<u8>, String)>,
        sessions: HashMap<String, Vec<u8>>,
        polls: u32,
        refresh: u32,
        uploads: u32,
        /// So viele Anfragen erst drosseln bzw. ablehnen
        throttle: u32,
        reject: u32,
        full: bool,
    }
    type Shared = Arc<Mutex<Fake>>;

    fn reply(code: u16, v: Value) -> Reply {
        (StatusCode::from_u16(code).unwrap(), axum::Json(v)).into_response()
    }

    async fn fake(State(f): State<Shared>, req: Request<Body>) -> Reply {
        let (parts, body) = req.into_parts();
        let body = to_bytes(body, usize::MAX).await.unwrap().to_vec();
        let path = percent_encoding::percent_decode_str(parts.uri.path()).decode_utf8_lossy().into_owned();
        let auth = parts.headers.get("authorization").and_then(|v| v.to_str().ok()).map(str::to_string);
        let mut f = f.lock().unwrap();
        if path.ends_with("/devicecode") {
            assert!(path.starts_with("/login/consumers/"));
            return reply(200, json!({"device_code": "dev", "user_code": "ABC-123", "verification_uri": "https://example.com/link", "expires_in": 900, "interval": 1}));
        }
        if path.ends_with("/token") {
            let form = String::from_utf8(body).unwrap();
            if form.contains("device_code=dev") {
                f.polls += 1;
                if f.polls == 1 {
                    return reply(400, json!({"error": "authorization_pending"}));
                }
            } else if !form.contains(&format!("refresh_token=r{}&", f.refresh)) {
                return reply(400, json!({"error": "invalid_grant"}));
            }
            f.refresh += 1;
            return reply(200, json!({"access_token": format!("a{}", f.refresh), "refresh_token": format!("r{}", f.refresh), "expires_in": 3600}));
        }
        // Upload-Adressen und fertige Downloads tragen ihren Zugang selbst
        if let Some(name) = path.strip_prefix("/session/") {
            assert!(auth.is_none());
            let range = parts.headers["content-range"].to_str().unwrap().trim_start_matches("bytes ").to_string();
            let (span, total) = range.split_once('/').unwrap();
            let (from, to) = span.split_once('-').unwrap();
            let (from, to, total): (usize, usize, usize) = (from.parse().unwrap(), to.parse().unwrap(), total.parse().unwrap());
            assert_eq!(to - from + 1, body.len());
            assert!(to + 1 == total || body.len() % (320 * 1024) == 0);
            let buf = f.sessions.get_mut(name).unwrap();
            assert_eq!(buf.len(), from);
            buf.extend(body);
            if buf.len() < total {
                return reply(202, json!({"nextExpectedRanges": [format!("{}-", buf.len())]}));
            }
            let data = f.sessions.remove(name).unwrap();
            f.files.insert(name.to_string(), (data, "2026-01-01T00:00:00Z".into()));
            return reply(201, json!({}));
        }
        assert_eq!(auth, Some(format!("Bearer a{}", f.refresh)));
        if f.reject > 0 {
            f.reject -= 1;
            return reply(401, json!({}));
        }
        if f.throttle > 0 {
            f.throttle -= 1;
            return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "0")], "").into_response();
        }
        if let Some(rest) = path.strip_prefix("/graph/me/drive/items/") {
            // Kennung = Pfad mit „!“ statt „/“
            let name = rest.trim_end_matches("/content").replace('!', "/");
            if parts.method == Method::DELETE {
                f.files.remove(&name).unwrap();
                return StatusCode::NO_CONTENT.into_response();
            }
            return f.files[&name].0.clone().into_response();
        }
        let rest = path.strip_prefix("/graph/me/drive/special/approot:/").unwrap();
        if rest == OLD_FILES {
            return if f.files.contains_key(OLD_FILES) { reply(200, json!({"id": OLD_FILES})) } else { reply(404, json!({})) };
        }
        let (name, action) = rest.split_once(":/").unwrap();
        match action {
            "children" => {
                let all: Vec<Value> = f
                    .files
                    .iter()
                    .filter_map(|(p, (d, t))| {
                        let n = p.strip_prefix(&format!("{name}/"))?;
                        Some(json!({"id": p.replace('/', "!"), "name": n, "size": d.len(), "file": {}, "lastModifiedDateTime": t}))
                    })
                    .collect();
                if all.is_empty() {
                    return reply(404, json!({}));
                }
                // Zwei Seiten
                let page2 = parts.uri.query().unwrap().contains("page=2");
                let (a, b) = all.split_at(1);
                if page2 {
                    return reply(200, json!({"value": b}));
                }
                reply(200, json!({"value": a, "@odata.nextLink": format!("{}{}?page=2", f.base, parts.uri.path())}))
            }
            _ if f.full => reply(507, json!({"error": {"code": "quotaLimitReached"}})),
            "content" => {
                f.uploads += 1;
                f.files.insert(name.to_string(), (body, "2026-01-01T00:00:00Z".into()));
                reply(201, json!({}))
            }
            "createUploadSession" => {
                f.uploads += 1;
                f.sessions.insert(name.to_string(), Vec::new());
                reply(200, json!({"uploadUrl": format!("{}/session/{name}", f.base)}))
            }
            other => panic!("{other}"),
        }
    }

    async fn add_document(st: &AppState, name: &str, data: Vec<u8>) -> i64 {
        let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(bytes_of(data))]);
        let staged = st.storage.stage(stream, usize::MAX).await.unwrap();
        let form = crate::api::documents::UploadForm {
            uploads: vec![crate::api::documents::Upload { staged, filename: name.into(), mime: "text/plain".into() }],
            ..Default::default()
        };
        crate::api::documents::store_uploads(st, form).await.unwrap()[0].document.id
    }

    async fn idle(st: &AppState) -> OneDriveStatus {
        for _ in 0..600 {
            let s = status(st).await.unwrap();
            if !s.running && !s.restoring && s.login.is_none() {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("hängt");
    }

    /// Sicherung bis zum Ende; Namen sind sekundengenau
    async fn backup_now(st: &AppState) -> OneDriveStatus {
        tokio::time::sleep(Duration::from_millis(1100)).await;
        start_backup(st).await.unwrap();
        idle(st).await
    }

    #[tokio::test]
    async fn backup_and_restore() {
        let f: Shared = Default::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        f.lock().unwrap().base = base.clone();
        let app = axum::Router::new().fallback(fake).with_state(f.clone()).layer(axum::extract::DefaultBodyLimit::disable());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (mut st, _rx) = crate::state::test_state().await;
        {
            let c = &mut Arc::get_mut(&mut st.inner).unwrap().config;
            c.onedrive_login_url = format!("{base}/login");
            c.onedrive_graph_url = format!("{base}/graph");
        }

        // Verbinden
        assert!(connect(&st).await.is_err());
        assert!(start_backup(&st).await.is_err());
        let set = |keep| OneDriveSettingsInput { keep: Some(keep), ..Default::default() };
        assert!(configure(&st, OneDriveSettingsInput { client_id: Some("quatsch".into()), ..Default::default() }).await.is_err());
        let id = "00000000-0000-0000-0000-000000000001".to_string();
        configure(&st, OneDriveSettingsInput { client_id: Some(id), ..set(2) }).await.unwrap();
        assert_eq!(connect(&st).await.unwrap().code, "ABC-123");
        let s = idle(&st).await;
        assert!(s.connected && s.login_error.is_empty(), "{s:?}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(st.config.data_dir.join(SETTINGS_FILE)).unwrap();
            assert_eq!(m.permissions().mode() & 0o777, 0o600);
        }

        // Rest des alten Aufbaus (Dateien einzeln); der Ordner steht hier als Eintrag
        f.lock().unwrap().files.insert(OLD_FILES.into(), (vec![], "2026-01-01T00:00:00Z".into()));

        // Erste Sicherung: Komplettarchiv in Stücken, trotz Drosselung und abgelaufenem Schlüssel
        let small = add_document(&st, "klein.txt", b"klein".to_vec()).await;
        let big: Vec<u8> = (0..FRAGMENT * 2 + 12345).map(|i| (i % 251) as u8).collect();
        add_document(&st, "gross.txt", big.clone()).await;
        {
            let mut f = f.lock().unwrap();
            f.throttle = 2;
            f.reject = 1;
        }
        let packs = || -> Vec<String> {
            let mut v: Vec<String> = f.lock().unwrap().files.keys().filter(|k| k.ends_with(".tar")).cloned().collect();
            v.sort();
            v
        };
        let s = backup_now(&st).await;
        assert_eq!(s.last_error, "");
        assert!(s.last_result.starts_with("2 Dokumente, Komplettarchiv mit 2 Dateien"), "{}", s.last_result);
        // Archiv mit Verzeichnis, Datenbank mit Verzeichnis – der alte Ordner ist weg
        assert_eq!(f.lock().unwrap().files.len(), 4);
        let full = packs();
        assert_eq!(full.len(), 1);
        let tar_bytes = f.lock().unwrap().files[&full[0]].0.clone();
        let mut ar = tar::Archive::new(tar_bytes.as_slice());
        let sizes: Vec<u64> = ar.entries().unwrap().map(|e| e.unwrap().size()).collect();
        assert_eq!(sizes.iter().sum::<u64>(), big.len() as u64 + 5);
        // Keine festen Links zurückgelassen
        assert_eq!(std::fs::read_dir(st.storage.tmp_dir()).unwrap().count(), 0);

        // Nichts Neues: kein weiteres Archiv. Neues Dokument: nur dieses.
        let first = backups(&st).await.unwrap();
        assert_eq!((first.len(), first[0].documents, first[0].own), (1, 2, true));
        backup_now(&st).await;
        assert_eq!(packs().len(), 1);
        add_document(&st, "neu.txt", b"neu".to_vec()).await;
        let s = backup_now(&st).await;
        assert!(s.last_result.starts_with("3 Dokumente, Ergänzung mit 1 Dateien"), "{}", s.last_result);
        assert_eq!(packs().len(), 2);
        let extra = packs()[1].clone();
        assert!(f.lock().unwrap().files[&extra].0.len() < 4096);
        let list = backups(&st).await.unwrap();
        assert_eq!(list.len(), 2);
        assert!(!list.iter().any(|b| b.name == first[0].name));
        let with_all = list[0].name.clone();

        // Voller Speicher: verständliche Meldung, der letzte Erfolg bleibt stehen
        f.lock().unwrap().full = true;
        let s = backup_now(&st).await;
        assert_eq!(s.last_error, "Der Speicherplatz in OneDrive ist voll");
        assert!(s.error_since.is_some() && s.last_success.is_some());
        f.lock().unwrap().full = false;

        // Dateien fehlen auf dem Server, das Archiv ist beschädigt: fällt auf und ändert nichts
        let sha: String = sqlx::query_scalar("SELECT sha256 FROM documents WHERE id = ?").bind(small).fetch_one(&st.pool).await.unwrap();
        sqlx::query("DELETE FROM documents WHERE id = ?").bind(small).execute(&st.pool).await.unwrap();
        st.storage.remove(&sha).await;
        let good = f.lock().unwrap().files[&full[0]].clone();
        {
            let mut f = f.lock().unwrap();
            let d = &mut f.files.get_mut(&full[0]).unwrap().0;
            let at = d.windows(5).position(|w| w == b"klein").unwrap();
            d[at] = b'K';
        }
        start_restore(&st, with_all.clone(), None).await.unwrap();
        let s = idle(&st).await;
        assert!(s.restore_error.contains("beschädigt"), "{}", s.restore_error);
        assert!(!st.restart.is_cancelled() && !st.restoring.load(Ordering::SeqCst));
        assert!(!st.config.data_dir.join("restore").exists());
        f.lock().unwrap().files.insert(full[0].clone(), good);

        // Neue Runde: wieder ein Komplettarchiv. Die alten Archive verschwinden mit
        // der letzten Sicherung, die sie nennt; fremde bleiben liegen.
        let before = {
            let mut f = f.lock().unwrap();
            let old = |d: Value| (serde_json::to_vec(&d).unwrap(), "2026-01-01T00:00:00Z".to_string());
            let m = json!({"format": FORMAT, "format_version": 2, "instance": "andere", "app_version": "", "created_at": 5, "documents": 1, "files": [], "packs": []});
            f.files.insert(format!("{SETS}/buero-alt.json"), old(m));
            f.files.insert(format!("{SETS}/buero-alt.tar.gz"), old(json!(1)));
            f.files.insert(format!("{SETS}/dateien-alt-001.json"), old(json!({"instance": "andere", "size": 1, "files": []})));
            f.files.insert(format!("{SETS}/dateien-alt-001.tar"), old(json!(1)));
            f.files.clone()
        };
        update(&st, |s| s.round_start -= ROUND_DAYS * 86400).await.unwrap();
        let s = backup_now(&st).await;
        assert!(s.last_result.starts_with("2 Dokumente, Komplettarchiv mit 2 Dateien"), "{}", s.last_result);
        assert_eq!(packs().len(), 4);
        backup_now(&st).await;
        let left = packs();
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(!left.contains(&full[0]) && left.iter().any(|p| p.contains("dateien-alt")));
        assert!(f.lock().unwrap().files.contains_key(&format!("{SETS}/buero-alt.tar.gz")));
        f.lock().unwrap().files = before;

        // Verschlüsselt: neues Komplettarchiv, nichts Lesbares darin
        let pw = |p: &str| OneDriveSettingsInput { password: Some(p.into()), ..Default::default() };
        assert!(configure(&st, pw("kurz")).await.is_err());
        configure(&st, pw("ein gutes Passwort")).await.unwrap();
        configure(&st, set(5)).await.unwrap();
        let s = backup_now(&st).await;
        assert!(s.encrypted && s.last_result.contains("Komplettarchiv mit 2 Dateien"), "{s:?}");
        assert!(backup_now(&st).await.last_result.contains("Ergänzung mit 0 Dateien"));
        let secret = backups(&st).await.unwrap()[0].clone();
        assert!(secret.encrypted && !secret.locked && secret.documents == 2);
        {
            let f = f.lock().unwrap();
            let neu: String = hex::encode(Sha256::digest(b"neu"));
            let round = load(&st).await.unwrap().round;
            let set: Vec<_> = f.files.iter().filter(|(k, _)| k.contains(&round) || k.contains(&secret.name)).collect();
            assert_eq!(set.len(), 6);
            for (k, (d, _)) in set {
                for word in [&b"neu.txt"[..], neu.as_bytes(), b"ustar", b"SQLite"] {
                    assert!(!d.windows(word.len()).any(|w| w == word), "{k}");
                }
            }
        }

        // Neuer Server ohne Schlüssel: Passwort nötig, ein falsches fällt gleich auf
        let mine = load(&st).await.unwrap();
        update(&st, |s| {
            s.key = None;
            s.round.clear();
        })
        .await
        .unwrap();
        assert!(backups(&st).await.unwrap()[0].locked);
        assert!(start_restore(&st, secret.name.clone(), None).await.unwrap_err().to_string().contains("verschlüsselt"));
        assert_eq!(start_restore(&st, secret.name.clone(), Some("falsch".into())).await.unwrap_err().to_string(), "Das Passwort stimmt nicht");
        assert!(!status(&st).await.unwrap().restoring && !st.restoring.load(Ordering::SeqCst));
        let tmp = st.config.data_dir.join("probe");
        {
            // Bis vor den Neustart: alles aus den verschlüsselten Archiven holen
            let g = Graph::open(&st).await.unwrap();
            let sets = g.list(SETS).await.unwrap();
            let m = read_manifest(&g, &sets[&format!("{}.json", secret.name)]).await.unwrap();
            let key = Key::for_data("ein gutes Passwort", &BASE64.decode(m.sealed.as_ref().unwrap()).unwrap()).unwrap();
            assert_eq!(Some(&key), mine.key.as_ref());
            let files: Vec<(String, u64)> = open_list(&[key.clone()], vec![], m.sealed.as_deref()).unwrap();
            let mut wanted: HashSet<String> = files.into_iter().map(|x| x.0).collect();
            for sha in &wanted {
                std::fs::create_dir_all(tmp.join("files").join(&sha[..2])).unwrap();
            }
            let busy = Busy::start("restore", "Test").unwrap();
            for p in &m.packs {
                wanted = fetch_pack(&g, &busy, &sets[&format!("{p}.tar")], Some(&[key.clone()]), wanted, 2, &tmp).await.unwrap();
            }
            assert!(wanted.is_empty());
            // Vollständige Wiederherstellung samt Datenbank
            let m = Manifest { files: open_list(&[key.clone()], vec![], m.sealed.as_deref()).unwrap(), ..m };
            restore_inner(&st, &busy, &g, &sets, m, &[key], &secret.name, &tmp).await.unwrap();
            assert!(st.config.data_dir.join("restore/buero.db").exists());
        }
        std::fs::remove_dir_all(st.config.data_dir.join("restore")).unwrap();

        // Wiederherstellen des Stands mit allen drei Dokumenten
        start_restore(&st, with_all, None).await.unwrap();
        tokio::time::timeout(Duration::from_secs(20), st.restart.cancelled()).await.unwrap();
        let data = st.config.data_dir.clone();
        st.pool.close().await;
        assert!(backup::apply_pending(&data).await.unwrap());
        let pool = crate::db::connect(&data).await.unwrap();
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM documents").fetch_one(&pool).await.unwrap();
        assert_eq!(n, 3);
        pool.close().await;
        assert_eq!(std::fs::read(st.storage.file_path(&sha)).unwrap(), b"klein");
        // Verbindung und Einstellungen überstehen die Wiederherstellung
        assert!(status(&st).await.unwrap().connected);
        crate::state::cleanup_test_state(&st);
    }

    #[test]
    fn schedule() {
        let day = 86400;
        // 2026-01-15 12:00 UTC = 13:00 Uhr
        let t = 1_768_478_400;
        let s = Settings { enabled: true, refresh_token: "r".into(), hour: 3, last_attempt: Some(t), ..Default::default() };
        assert!(due(&Settings { last_attempt: None, ..s.clone() }, t));
        assert!(!due(&Settings { enabled: false, last_attempt: None, ..s.clone() }, t));
        assert!(!due(&Settings { refresh_token: String::new(), last_attempt: None, ..s.clone() }, t));
        assert!(!due(&s, t + 3600));
        // Am nächsten Tag um 2:59 noch nicht, um 3:00 schon
        assert!(!due(&s, t + 14 * 3600 - 60));
        assert!(due(&s, t + 14 * 3600));
        let weekly = Settings { weekly: true, ..s.clone() };
        assert!(!due(&weekly, t + 6 * day));
        assert!(due(&weekly, t + 7 * day));
        let failed = Settings { last_error: "x".into(), ..s };
        assert!(!due(&failed, t + 3599));
        assert!(due(&failed, t + 3600));
    }

    #[test]
    fn failures_are_reported_daily() {
        let day = 86400;
        assert!(report_failure(None, None, 100));
        assert!(report_failure(None, Some(50), 100));
        assert!(!report_failure(Some(100), Some(100), 100 + 3600));
        assert!(!report_failure(Some(100), Some(100 + 22 * 3600), 100 + 23 * 3600));
        assert!(report_failure(Some(100), Some(100 + 23 * 3600), 100 + day));
        assert!(!report_failure(Some(100), Some(100 + day), 100 + day + 3600));
    }

    #[test]
    fn packs() {
        let file = |size| PackFile { sha: "ab".repeat(32), path: "/nirgends".into(), size };
        let sizes = |v: Vec<Vec<PackFile>>| v.iter().map(|p| p.iter().map(|f| f.size).collect::<Vec<_>>()).collect::<Vec<_>>();
        assert_eq!(sizes(split_packs(vec![file(4), file(6), file(1), file(20), file(2)], 10)), [vec![4, 6], vec![1], vec![20], vec![2]]);
        assert!(split_packs(vec![], 10).is_empty());
        // Lesen über Abschnittsgrenzen hinweg
        let mut s = Source::bytes(vec![1, 2, 3]);
        s.push(0, Part::Bytes(vec![]));
        s.push(2, Part::Bytes(vec![4, 5]));
        assert_eq!((s.size, s.read(0, 5).unwrap(), s.read(2, 2).unwrap()), (5, vec![1, 2, 3, 4, 5], vec![3, 4]));
        assert_eq!(s.read(3, 2).unwrap(), [4, 5]);
    }

    #[test]
    fn times() {
        assert_eq!(parse_time("2026-01-15T12:00:00Z"), Some(1_768_478_400));
        assert_eq!(parse_time("2026-01-15T12:00:01.123Z"), Some(1_768_478_401));
        assert_eq!(parse_time("gestern"), None);
    }
}
