// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Automatische Sicherung nach OneDrive (Microsoft Graph) und
//! Wiederherstellung von dort.
//!
//! Büro bekommt nur Zugriff auf seinen App-Ordner. Darin liegen:
//!
//! - `files/<sha256>` – jede Originaldatei genau einmal
//! - `sicherungen/buero-<Zeit>.tar.gz` – Datenbank, `secret.key`, Vorschaubilder
//! - `sicherungen/buero-<Zeit>.json` – Verzeichnis dazu mit allen Dateien;
//!   kommt zuletzt, erst damit gilt eine Sicherung als vollständig
//!
//! Hochgeladen werden also nur neue Dateien und der Stand der Datenbank. Alte
//! Sicherungen werden nach der eingestellten Anzahl gelöscht, Dateien erst, wenn
//! keine Sicherung sie mehr nennt.
//!
//! Einstellungen und Zugang stehen in `onedrive.json` im Datenverzeichnis statt
//! in der Datenbank: So bleibt der Zugang aus den Backups heraus und eine
//! Wiederherstellung ändert ihn nicht.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use futures_util::{StreamExt, TryStreamExt};
use reqwest::{header, Method, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use shared::{OneDriveBackup, OneDriveLogin, OneDriveSettingsInput, OneDriveStatus};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::api::backup;
use crate::state::AppState;
use crate::util::now;

const SETTINGS_FILE: &str = "onedrive.json";
const FORMAT: &str = "buero-onedrive";
const FORMAT_VERSION: u64 = 1;
const FILES: &str = "files";
const SETS: &str = "sicherungen";
/// Größe der Stücke beim Hochladen (Graph verlangt Vielfache von 320 KiB)
const FRAGMENT: usize = 32 * 320 * 1024;
/// Bis zu dieser Größe geht eine Datei in einer einzigen Anfrage
const SIMPLE_MAX: u64 = 4 * 1024 * 1024;
const PARALLEL: usize = 4;
const ATTEMPTS: u32 = 6;
/// Verwaiste Dateien erst nach dieser Zeit löschen: Sie könnten zu einer noch
/// laufenden Sicherung einer anderen Installation gehören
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
    update(st, |s| {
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

fn token_url(st: &AppState, s: &Settings, what: &str) -> String {
    let tenant = if s.business { "organizations" } else { "consumers" };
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

async fn post_form(st: &AppState, url: &str, form: &[(&str, &str)]) -> Result<(bool, Value)> {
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
    let (ok, v) = post_form(st, &token_url(st, &s, "devicecode"), &[("client_id", &s.client_id), ("scope", scope(&s))]).await?;
    if !ok {
        bail!("Microsoft lehnt die Anmeldung ab: {}", login_message(&v));
    }
    let text = |k: &str| v[k].as_str().map(str::to_string).with_context(|| format!("Antwort der Anmeldung ohne {k}"));
    let device_code = text("device_code")?;
    let expires_at = now() + v["expires_in"].as_i64().unwrap_or(900);
    let login = OneDriveLogin { code: text("user_code")?, url: text("verification_uri")?, expires_at };
    let id = LOGIN_ID.fetch_add(1, Ordering::Relaxed);
    live(|l| {
        l.login = Some((id, login.clone()));
        l.login_error.clear();
    });
    let interval = v["interval"].as_u64().unwrap_or(5).max(1);
    let st = st.clone();
    tokio::spawn(async move {
        let res = tokio::select! {
            r = wait_for_login(&st, &s, id, &device_code, interval, expires_at) => r,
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

async fn wait_for_login(st: &AppState, s: &Settings, id: u64, device_code: &str, mut interval: u64, expires_at: i64) -> Result<()> {
    let current = || live(|l| l.login.as_ref().is_some_and(|(i, _)| *i == id));
    loop {
        tokio::time::sleep(Duration::from_secs(interval)).await;
        if !current() {
            return Ok(());
        }
        if now() > expires_at {
            bail!("Der Code ist abgelaufen – bitte erneut verbinden");
        }
        let form = [
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("client_id", s.client_id.as_str()),
            ("device_code", device_code),
        ];
        // Kurze Netzstörung: beim nächsten Mal weiter
        let Ok((ok, v)) = post_form(st, &token_url(st, s, "token"), &form).await else { continue };
        if ok {
            let refresh = v["refresh_token"].as_str().context("Microsoft hat keinen dauerhaften Zugang erteilt")?.to_string();
            if !current() {
                return Ok(());
            }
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
            return Ok(());
        }
        match v["error"].as_str().unwrap_or("") {
            "authorization_pending" => {}
            "slow_down" => interval += 5,
            "authorization_declined" | "access_denied" => bail!("Der Zugriff wurde abgelehnt"),
            "expired_token" => bail!("Der Code ist abgelaufen – bitte erneut verbinden"),
            _ => bail!("Anmeldung fehlgeschlagen: {}", login_message(&v)),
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
fn net_error(e: reqwest::Error) -> anyhow::Error {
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
        let url = token_url(&self.st, &s, "token");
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
        if data.len() as u64 > SIMPLE_MAX {
            let tmp = self.st.storage.tmp_dir().join(format!("onedrive-{:016x}", rand::random::<u64>()));
            tokio::fs::write(&tmp, &data).await?;
            let res = self.upload(rel, &tmp).await;
            let _ = tokio::fs::remove_file(&tmp).await;
            return res;
        }
        let data = bytes_of(data);
        self.send(Method::PUT, &self.path(rel, ":/content"), |b| {
            b.header(header::CONTENT_TYPE, "application/octet-stream").body(data.clone())
        })
        .await?
        .context("App-Ordner in OneDrive nicht gefunden")?;
        Ok(())
    }

    async fn upload(&self, rel: &str, path: &Path) -> Result<()> {
        let size = tokio::fs::metadata(path).await?.len();
        if size <= SIMPLE_MAX {
            return Box::pin(self.upload_bytes(rel, tokio::fs::read(path).await?)).await;
        }
        let body = json!({ "item": { "@microsoft.graph.conflictBehavior": "replace" } });
        let r = self
            .send(Method::POST, &self.path(rel, ":/createUploadSession"), |b| b.json(&body))
            .await?
            .context("App-Ordner in OneDrive nicht gefunden")?;
        let session: Value = r.json().await.map_err(net_error)?;
        // Diese Adresse trägt ihren Zugang selbst; ein Authorization-Header wäre falsch
        let url = session["uploadUrl"].as_str().context("OneDrive hat keine Upload-Adresse geliefert")?;
        let res = self.upload_fragments(url, path, size).await;
        if res.is_err() {
            let _ = self.st.http.delete(url).timeout(Duration::from_secs(30)).send().await;
        }
        res
    }

    async fn upload_fragments(&self, url: &str, path: &Path, size: u64) -> Result<()> {
        use tokio::io::AsyncSeekExt;
        let mut file = tokio::fs::File::open(path).await?;
        let mut pos = 0u64;
        let mut n = 0;
        while pos < size {
            let len = FRAGMENT.min((size - pos) as usize);
            let mut buf = vec![0; len];
            file.seek(std::io::SeekFrom::Start(pos)).await?;
            file.read_exact(&mut buf).await?;
            let range = format!("bytes {pos}-{}/{size}", pos + len as u64 - 1);
            let res = self.st.http.put(url).header(header::CONTENT_RANGE, range).body(buf).send().await;
            n += 1;
            match res {
                // 201/200: Datei fertig, 202: nächstes Stück
                Ok(r) if matches!(r.status(), StatusCode::OK | StatusCode::CREATED) => return Ok(()),
                Ok(r) if r.status().is_success() => {
                    pos += len as u64;
                    n = 0;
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

fn bytes_of(v: Vec<u8>) -> axum::body::Bytes {
    v.into()
}

fn retryable(s: StatusCode) -> bool {
    s == StatusCode::TOO_MANY_REQUESTS || s == StatusCode::REQUEST_TIMEOUT || (s.is_server_error() && s != StatusCode::INSUFFICIENT_STORAGE)
}

fn backoff(attempt: u32, r: Option<&Response>) -> Duration {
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
fn parse_time(s: &str) -> Option<i64> {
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
    /// SHA-256 und Größe aller Originaldateien
    files: Vec<(String, u64)>,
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
    let saved = update(st, |s| {
        s.last_attempt = Some(started);
        match &res {
            Ok(text) => {
                s.last_success = Some(started);
                s.last_result = text.clone();
                s.last_error.clear();
                s.error_since = None;
            }
            Err(e) => {
                s.last_error = format!("{e:#}");
                s.error_since.get_or_insert(started);
            }
        }
    })
    .await;
    match res {
        Ok(text) => tracing::info!("Sicherung nach OneDrive: {text}"),
        Err(e) => tracing::warn!("Sicherung nach OneDrive fehlgeschlagen: {e:#}"),
    }
    if let Err(e) = saved {
        tracing::warn!("OneDrive: Stand nicht gespeichert: {e:#}");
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
    let remote = g.list(FILES).await?;
    let mut files = Vec::new();
    let mut todo = Vec::new();
    let mut missing = 0;
    for sha in shas.into_iter().filter(|s| is_sha(s)) {
        let path = st.storage.file_path(&sha);
        // Seit dem Datenbankstand gelöscht
        let Ok(m) = tokio::fs::metadata(&path).await else {
            missing += 1;
            continue;
        };
        if remote.get(&sha).map(|r| r.size) != Some(m.len()) {
            todo.push((sha.clone(), path, m.len()));
        }
        files.push((sha, m.len()));
    }
    let bytes: u64 = todo.iter().map(|t| t.2).sum();
    let count = todo.len();
    let mut gone = HashSet::new();
    let (mut done, mut sent) = (0, 0);
    let mut uploads = futures_util::stream::iter(todo.into_iter().map(|(sha, path, size)| async move {
        let r = g.upload(&format!("{FILES}/{sha}"), &path).await;
        // Während der Sicherung gelöscht
        if r.is_err() && !tokio::fs::try_exists(&path).await.unwrap_or(true) {
            return Ok((sha, size, true));
        }
        r.map(|_| (sha, size, false))
    }))
    .buffer_unordered(PARALLEL);
    while let Some((sha, size, deleted)) = uploads.try_next().await? {
        done += 1;
        sent += size;
        if deleted {
            gone.insert(sha);
        }
        busy.phase(format!("{done} von {count} Dateien ({} von {})", mb(sent), mb(bytes)));
    }
    drop(uploads);
    missing += gone.len();
    files.retain(|(s, _)| !gone.contains(s));

    busy.phase("Datenbank hochladen");
    let (date, time) = crate::blink::local_date_time(created_at);
    let name = format!("buero-{date}-{}", time.replace(':', ""));
    g.upload(&format!("{SETS}/{name}.tar.gz"), archive).await?;
    let manifest = Manifest {
        format: FORMAT.into(),
        format_version: FORMAT_VERSION,
        instance: g.settings.instance.clone(),
        app_version: crate::api::server_version().to_string(),
        created_at,
        documents,
        files,
    };
    g.upload_bytes(&format!("{SETS}/{name}.json"), serde_json::to_vec(&manifest)?).await?;

    busy.phase("Alte Sicherungen aufräumen");
    // Die Sicherung selbst ist da; Aufräumen holt der nächste Lauf nach
    if let Err(e) = clean_up(st, g).await {
        tracing::warn!("OneDrive: Aufräumen fehlgeschlagen: {e:#}");
    }
    let mut text = format!("{documents} Dokumente, {count} neue Dateien ({})", mb(bytes));
    if missing > 0 {
        text.push_str(&format!(", {missing} Dateien fehlten auf dem Server"));
    }
    Ok(text)
}

fn mb(b: u64) -> String {
    format!("{:.1} MB", b as f64 / 1_048_576.0).replace('.', ",")
}

async fn read_manifest(g: &Graph, item: &Item) -> Result<Manifest> {
    let b = g.get(&item.id).await?.bytes().await.map_err(net_error)?;
    let m: Manifest = serde_json::from_slice(&b).context("Verzeichnis der Sicherung ist nicht lesbar")?;
    if m.format != FORMAT || m.format_version > FORMAT_VERSION {
        bail!("Die Sicherung stammt von einer neueren Büro-Version");
    }
    Ok(m)
}

/// Eigene Sicherungen über der gewünschten Anzahl löschen, danach Dateien, die
/// keine Sicherung mehr nennt. Lässt sich ein Verzeichnis nicht lesen, bleiben
/// alle Dateien liegen.
async fn clean_up(st: &AppState, g: &Graph) -> Result<()> {
    let keep = load(st).await?.keep.max(1) as usize;
    let sets = g.list(SETS).await?;
    let mut all = Vec::new();
    for (name, item) in sets.iter().filter(|(n, _)| n.ends_with(".json")) {
        all.push((name.trim_end_matches(".json").to_string(), item, read_manifest(g, item).await?));
    }
    all.sort_by_key(|(_, _, m)| std::cmp::Reverse(m.created_at));
    let mut used: HashSet<String> = HashSet::new();
    let mut own = 0;
    for (name, item, m) in &all {
        if m.instance == g.settings.instance {
            own += 1;
            if own > keep {
                // Verzeichnis zuerst: Ohne es gilt die Sicherung nicht mehr
                g.delete(&item.id).await?;
                if let Some(t) = sets.get(&format!("{name}.tar.gz")) {
                    g.delete(&t.id).await?;
                }
                continue;
            }
        }
        used.extend(m.files.iter().map(|(s, _)| s.clone()));
    }
    // Reste abgebrochener Sicherungen
    let old = now() - ORPHAN_AGE;
    for (name, item) in &sets {
        if name.strip_suffix(".tar.gz").is_some_and(|n| !sets.contains_key(&format!("{n}.json"))) && item.modified < old {
            g.delete(&item.id).await?;
        }
    }
    for (name, item) in g.list(FILES).await? {
        if is_sha(&name) && !used.contains(&name) && item.modified < old {
            g.delete(&item.id).await?;
        }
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
        futures_util::stream::iter(sets.into_iter().filter(|(n, _)| n.ends_with(".json")).map(|(n, item)| async move {
            let name = n.trim_end_matches(".json").to_string();
            let archive = *sizes.get(&format!("{name}.tar.gz"))?;
            // Nicht lesbare Verzeichnisse nicht anbieten
            let m = read_manifest(g, &item).await.map_err(|e| tracing::warn!("OneDrive: {n}: {e:#}")).ok()?;
            Some(OneDriveBackup {
                name,
                created_at: m.created_at,
                documents: m.documents,
                size: archive + m.files.iter().map(|f| f.1).sum::<u64>(),
                own: m.instance == g.settings.instance,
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
pub async fn start_restore(st: &AppState, name: String) -> Result<()> {
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        bail!("Ungültiger Name der Sicherung");
    }
    let busy = Busy::start("restore", "Wiederherstellung aus OneDrive")?;
    if st.restoring.swap(true, Ordering::SeqCst) {
        bail!("Eine Wiederherstellung läuft bereits");
    }
    live(|l| l.restore_error.clear());
    let st = st.clone();
    tokio::spawn(async move {
        let tmp = st.config.data_dir.join(backup::RESTORE_TMP);
        match restore_inner(&st, &busy, &name, &tmp).await {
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

async fn restore_inner(st: &AppState, busy: &Busy, name: &str, tmp: &Path) -> Result<()> {
    let g = Graph::open(st).await?;
    let sets = g.list(SETS).await?;
    let (Some(index), Some(archive)) = (sets.get(&format!("{name}.json")), sets.get(&format!("{name}.tar.gz"))) else {
        bail!("Die Sicherung gibt es in OneDrive nicht mehr");
    };
    let manifest = read_manifest(&g, index).await?;
    let _ = tokio::fs::remove_dir_all(tmp).await;
    tokio::fs::create_dir_all(tmp).await?;

    busy.phase("Datenbank holen");
    let packed = tmp.join("sicherung.tar.gz");
    g.download(&archive.id, &packed).await?;
    let dest = tmp.to_path_buf();
    let src = packed.clone();
    tokio::task::spawn_blocking(move || backup::unpack(flate2::read::GzDecoder::new(std::fs::File::open(src)?), &dest)).await??;
    tokio::fs::remove_file(&packed).await?;

    let remote = g.list(FILES).await?;
    let count = manifest.files.len();
    let (g, remote) = (&g, &remote);
    let mut jobs = futures_util::stream::iter(manifest.files.into_iter().map(|f| f.0).filter(|s| is_sha(s)).map(|sha| async move {
        let dir = tmp.join("files").join(&sha[..2]);
        tokio::fs::create_dir_all(&dir).await?;
        fetch_file(st, g, remote, &sha, dir.join(&sha)).await
    }))
    .buffer_unordered(PARALLEL);
    let mut done = 0;
    while jobs.try_next().await?.is_some() {
        done += 1;
        busy.phase(format!("{done} von {count} Dateien"));
    }
    drop(jobs);

    busy.phase("Prüfen");
    backup::finish_prepare(st, tmp).await.map_err(|e| anyhow!(e.message))?;
    Ok(())
}

/// Eine Originaldatei bereitlegen: vom Server selbst, wenn sie dort (unverändert)
/// noch liegt, sonst aus OneDrive. Fehlt sie auch dort, zählt die Prüfung sie.
async fn fetch_file(st: &AppState, g: &Graph, remote: &HashMap<String, Item>, sha: &str, dest: PathBuf) -> Result<()> {
    let local = st.storage.file_path(sha);
    if hash_file(&local).await.is_ok_and(|h| h == sha) {
        // Fester Link spart Platz und Zeit; sonst kopieren
        if tokio::fs::hard_link(&local, &dest).await.is_err() {
            tokio::fs::copy(&local, &dest).await?;
        }
        return Ok(());
    }
    let Some(item) = remote.get(sha) else {
        tracing::warn!("OneDrive: Datei {sha} fehlt in der Sicherung");
        return Ok(());
    };
    if g.download(&item.id, &dest).await? != sha {
        bail!("Eine Datei in OneDrive ist beschädigt ({sha})");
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
    use std::sync::Arc;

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

        // Erste Sicherung: kleine und große (stückweise) Datei, trotz Drosselung und abgelaufenem Schlüssel
        let small = add_document(&st, "klein.txt", b"klein".to_vec()).await;
        let big: Vec<u8> = (0..FRAGMENT * 2 + 12345).map(|i| (i % 251) as u8).collect();
        add_document(&st, "gross.txt", big.clone()).await;
        {
            let mut f = f.lock().unwrap();
            f.throttle = 2;
            f.reject = 1;
        }
        let s = backup_now(&st).await;
        assert_eq!(s.last_error, "");
        assert!(s.last_result.starts_with("2 Dokumente, 2 neue Dateien"), "{}", s.last_result);
        assert!(f.lock().unwrap().files.values().any(|(d, _)| *d == big));
        assert_eq!(f.lock().unwrap().uploads, 4);

        // Zweite: nur Datenbank und Verzeichnis
        let first = backups(&st).await.unwrap();
        assert_eq!((first.len(), first[0].documents, first[0].own), (1, 2, true));
        backup_now(&st).await;
        assert_eq!(f.lock().unwrap().uploads, 6);
        let with_small = backups(&st).await.unwrap()[0].name.clone();

        // Dokument gelöscht: Datei bleibt, solange eine Sicherung sie nennt
        let sha: String = sqlx::query_scalar("SELECT sha256 FROM documents WHERE id = ?").bind(small).fetch_one(&st.pool).await.unwrap();
        sqlx::query("DELETE FROM documents WHERE id = ?").bind(small).execute(&st.pool).await.unwrap();
        st.storage.remove(&sha).await;
        let remote = format!("{FILES}/{sha}");
        let s = backup_now(&st).await;
        assert!(s.last_result.starts_with("1 Dokumente, 0 neue"), "{}", s.last_result);
        let list = backups(&st).await.unwrap();
        assert_eq!(list.len(), 2);
        assert!(!list.iter().any(|b| b.name == first[0].name));
        assert!(f.lock().unwrap().files.contains_key(&remote));

        // Voller Speicher: verständliche Meldung, der letzte Erfolg bleibt stehen
        f.lock().unwrap().full = true;
        let s = backup_now(&st).await;
        assert_eq!(s.last_error, "Der Speicherplatz in OneDrive ist voll");
        assert!(s.error_since.is_some() && s.last_success.is_some());
        f.lock().unwrap().full = false;

        // Wiederherstellen: beschädigte Datei fällt auf und ändert nichts
        let good = f.lock().unwrap().files.insert(remote.clone(), (b"kaput".to_vec(), String::new())).unwrap();
        start_restore(&st, with_small.clone()).await.unwrap();
        let s = idle(&st).await;
        assert!(s.restore_error.contains("beschädigt"), "{}", s.restore_error);
        assert!(!st.restart.is_cancelled() && !st.restoring.load(Ordering::SeqCst));
        assert!(!st.config.data_dir.join("restore").exists());
        f.lock().unwrap().files.insert(remote.clone(), good);

        // Aufräumen: danach nennt keine eigene Sicherung die Datei mehr. Fremde
        // Sicherungen bleiben samt ihren Dateien liegen.
        let foreign = "f".repeat(64);
        let m = json!({"format": FORMAT, "format_version": 1, "instance": "andere", "app_version": "", "created_at": 5, "documents": 1, "files": [[foreign, 1]]});
        let keep = {
            let mut f = f.lock().unwrap();
            let old = |d: Vec<u8>| (d, "2026-01-01T00:00:00Z".to_string());
            f.files.insert(format!("{FILES}/{foreign}"), old(vec![1]));
            f.files.insert(format!("{SETS}/buero-alt.json"), old(serde_json::to_vec(&m).unwrap()));
            f.files.insert(format!("{SETS}/buero-alt.tar.gz"), old(vec![1]));
            f.files.clone()
        };
        configure(&st, set(1)).await.unwrap();
        backup_now(&st).await;
        {
            let mut f = f.lock().unwrap();
            assert!(!f.files.contains_key(&remote));
            assert!(f.files.contains_key(&format!("{FILES}/{foreign}")));
            assert!(f.files.contains_key(&format!("{SETS}/buero-alt.tar.gz")));
            assert_eq!(f.files.keys().filter(|k| k.starts_with(SETS)).count(), 4);
            f.files = keep;
        }

        // Wiederherstellen des Stands mit beiden Dokumenten
        start_restore(&st, with_small).await.unwrap();
        tokio::time::timeout(Duration::from_secs(20), st.restart.cancelled()).await.unwrap();
        let data = st.config.data_dir.clone();
        st.pool.close().await;
        assert!(backup::apply_pending(&data).await.unwrap());
        let pool = crate::db::connect(&data).await.unwrap();
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM documents").fetch_one(&pool).await.unwrap();
        assert_eq!(n, 2);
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
    fn times() {
        assert_eq!(parse_time("2026-01-15T12:00:00Z"), Some(1_768_478_400));
        assert_eq!(parse_time("2026-01-15T12:00:01.123Z"), Some(1_768_478_401));
        assert_eq!(parse_time("gestern"), None);
    }
}
