// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Blink-Kameras: Anmeldung beim Blink-Konto, Live-Ansicht einer Kamera
//! aufnehmen (ffmpeg) und als Video in einer Sammlung ablegen.
//!
//! Blink hat keine offizielle Schnittstelle. Anmeldung (OAuth wie die iOS-App)
//! und Live-Ansicht („immis“-Protokoll) sind nachgebaut nach blinkpy
//! (<https://github.com/fronzbot/blinkpy>, MIT-Lizenz). Ändert Blink etwas,
//! muss das hier nachgezogen werden.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use rand::RngCore;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::rustls;

use shared::BlinkCamera;

use crate::state::AppState;
use crate::util::now;

const OAUTH_BASE: &str = "https://api.oauth.blink.com";
const TIER_URL: &str = "https://rest-prod.immedia-semi.com/api/v1/users/tier_info";
const CLIENT_ID: &str = "ios";
const REDIRECT_URI: &str = "immedia-blink://applinks.blink.com/signin/callback";
const BROWSER_UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 \
                          (KHTML, like Gecko) Version/26.1 Mobile/15E148 Safari/604.1";
const TOKEN_UA: &str = "Blink/2511191620 CFNetwork/3860.200.71 Darwin/25.1.0";

/// Grenzen für die Länge einer Aufnahme (Sekunden)
pub const MIN_SECS: i64 = 3;
pub const MAX_SECS: i64 = 120;

/// Meldung, wenn kein Konto verbunden ist
pub const NOT_CONNECTED: &str = "Kein Blink-Konto verbunden (Einstellungen → Kameras)";

fn authorize_url() -> String {
    format!("{OAUTH_BASE}/oauth/v2/authorize")
}
fn signin_url() -> String {
    format!("{OAUTH_BASE}/oauth/v2/signin")
}

// ---------------------------------------------------------------------------
// Anmeldung
// ---------------------------------------------------------------------------

/// Angefangene Anmeldung, die auf den Bestätigungscode wartet
struct Pending {
    nofollow: reqwest::Client,
    csrf: String,
    verifier: String,
    hardware_id: String,
    email: String,
    started: Instant,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);
/// Nur eine Token-Erneuerung gleichzeitig
static REFRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Zwei HTTP-Clients mit gemeinsamen Cookies: einer folgt Weiterleitungen, einer nicht
fn oauth_clients() -> Result<(reqwest::Client, reqwest::Client)> {
    let jar = Arc::new(reqwest::cookie::Jar::default());
    let build = |follow: bool| {
        reqwest::Client::builder()
            .cookie_provider(jar.clone())
            .redirect(if follow { reqwest::redirect::Policy::limited(10) } else { reqwest::redirect::Policy::none() })
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(30))
            .build()
    };
    Ok((build(true)?, build(false)?))
}

/// PKCE: (code_verifier, code_challenge)
fn pkce() -> (String, String) {
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let verifier = b64.encode(bytes);
    let challenge = b64.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

/// Zufällige UUID (v4) in Großbuchstaben – Blink lehnt andere Geräte-Kennungen ab
fn new_hardware_id() -> String {
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode_upper(b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

fn is_uuid(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    parts.iter().map(|p| p.len()).eq([8, 4, 4, 4, 12]) && parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// CSRF-Token aus `<script id="oauth-args" type="application/json">{…}</script>`
fn csrf_from_html(html: &str) -> Option<String> {
    let start = html.find("id=\"oauth-args\"")?;
    let rest = &html[start..];
    let body = &rest[rest.find('>')? + 1..];
    let json_text = &body[..body.find("</script>")?];
    let v: Value = serde_json::from_str(json_text.trim()).ok()?;
    v.get("csrf-token")?.as_str().map(str::to_string)
}

/// Schritt 1: E-Mail und Passwort. `true`, wenn Blink einen Bestätigungscode verlangt.
pub async fn login(st: &AppState, email: &str, password: &str) -> Result<bool> {
    let stored: String = sqlx::query_scalar("SELECT hardware_id FROM blink_settings WHERE id = 1").fetch_one(&st.pool).await?;
    let hardware_id = if is_uuid(&stored) { stored } else { new_hardware_id() };
    let (browser, nofollow) = oauth_clients()?;
    let (verifier, challenge) = pkce();

    let html_accept = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
    let r = browser
        .get(authorize_url())
        .query(&[
            ("app_brand", "blink"),
            ("app_version", "50.1"),
            ("client_id", CLIENT_ID),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("device_brand", "Apple"),
            ("device_model", "iPhone16,1"),
            ("device_os_version", "26.1"),
            ("hardware_id", hardware_id.as_str()),
            ("redirect_uri", REDIRECT_URI),
            ("response_type", "code"),
            ("scope", "client"),
        ])
        .header("User-Agent", BROWSER_UA)
        .header("Accept", html_accept)
        .header("Accept-Language", "de-DE,de;q=0.9")
        .send()
        .await
        .map_err(|e| anyhow!("Blink-Anmeldung nicht erreichbar ({})", e.without_url()))?;
    if !r.status().is_success() {
        bail!("Blink-Anmeldung nicht erreichbar (HTTP {})", r.status().as_u16());
    }
    let page = browser
        .get(signin_url())
        .header("User-Agent", BROWSER_UA)
        .header("Accept", html_accept)
        .send()
        .await?
        .text()
        .await?;
    let csrf = csrf_from_html(&page).context("Anmeldeseite von Blink hat sich geändert (kein CSRF-Token gefunden)")?;

    let r = nofollow
        .post(signin_url())
        .header("User-Agent", BROWSER_UA)
        .header("Accept", "*/*")
        .header("Origin", OAUTH_BASE)
        .header("Referer", signin_url())
        .form(&[("username", email), ("password", password), ("csrf-token", csrf.as_str())])
        .send()
        .await?;
    let status = r.status().as_u16();
    let needs_code = match status {
        412 => true,
        202 => {
            let v: Value = r.json().await.unwrap_or(Value::Null);
            if ["tsv_state", "tsv_methods", "next_time_in_secs"].iter().any(|k| !v.get(*k).unwrap_or(&Value::Null).is_null()) {
                true
            } else {
                bail!("Unerwartete Antwort von Blink bei der Anmeldung")
            }
        }
        301..=308 => false,
        400 | 401 | 403 => bail!("E-Mail-Adresse oder Passwort falsch"),
        429 => bail!("Zu viele Anmeldeversuche – bitte später erneut versuchen"),
        s => bail!("Anmeldung von Blink abgelehnt (HTTP {s})"),
    };
    if needs_code {
        *PENDING.lock().unwrap() =
            Some(Pending { nofollow, csrf, verifier, hardware_id, email: email.to_string(), started: Instant::now() });
        return Ok(true);
    }
    finish_login(st, &nofollow, email, &hardware_id, &verifier).await?;
    Ok(false)
}

/// Schritt 2: Bestätigungscode aus SMS/E-Mail
pub async fn verify(st: &AppState, code: &str) -> Result<()> {
    let p = PENDING.lock().unwrap().take().filter(|p| p.started.elapsed() < Duration::from_secs(15 * 60));
    let Some(p) = p else { bail!("Anmeldung abgelaufen – bitte erneut mit E-Mail und Passwort anmelden") };
    let r = p
        .nofollow
        .post(format!("{OAUTH_BASE}/oauth/v2/2fa/verify"))
        .header("User-Agent", BROWSER_UA)
        .header("Accept", "*/*")
        .header("Origin", OAUTH_BASE)
        .header("Referer", signin_url())
        .form(&[("2fa_code", code.trim()), ("csrf-token", p.csrf.as_str()), ("remember_me", "false")])
        .send()
        .await?;
    let ok = r.status().as_u16() == 201
        && r.json::<Value>().await.ok().and_then(|v| v.get("status").and_then(|s| s.as_str()).map(|s| s == "auth-completed")) == Some(true);
    if !ok {
        // Nochmal versuchen lassen
        *PENDING.lock().unwrap() = Some(p);
        bail!("Code wurde nicht akzeptiert");
    }
    finish_login(st, &p.nofollow, &p.email, &p.hardware_id, &p.verifier).await
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
}

async fn token_request(client: &reqwest::Client, form: &[(&str, &str)]) -> Result<TokenResponse> {
    let r = client
        .post(format!("{OAUTH_BASE}/oauth/token"))
        .header("User-Agent", TOKEN_UA)
        .header("Accept", "*/*")
        .form(form)
        .send()
        .await?;
    let status = r.status();
    if !status.is_success() {
        bail!("Blink hat kein Token ausgestellt (HTTP {})", status.as_u16());
    }
    r.json().await.context("Ungültige Token-Antwort von Blink")
}

/// Autorisierungscode abholen, gegen Tokens tauschen, Region/Konto ermitteln und speichern
async fn finish_login(st: &AppState, nofollow: &reqwest::Client, email: &str, hardware_id: &str, verifier: &str) -> Result<()> {
    let r = nofollow
        .get(authorize_url())
        .header("User-Agent", BROWSER_UA)
        .header("Accept", "*/*")
        .header("Referer", signin_url())
        .send()
        .await?;
    let location = r
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .context("Blink hat keinen Autorisierungscode geliefert")?;
    let code = reqwest::Url::parse(location)
        .ok()
        .and_then(|u| u.query_pairs().find(|(k, _)| k == "code").map(|(_, v)| v.into_owned()))
        .context("Blink hat keinen Autorisierungscode geliefert")?;
    let tok = token_request(
        nofollow,
        &[
            ("app_brand", "blink"),
            ("client_id", CLIENT_ID),
            ("code", &code),
            ("code_verifier", verifier),
            ("grant_type", "authorization_code"),
            ("hardware_id", hardware_id),
            ("redirect_uri", REDIRECT_URI),
            ("scope", "client"),
        ],
    )
    .await?;
    let tier: Value = nofollow
        .get(TIER_URL)
        .bearer_auth(&tok.access_token)
        .send()
        .await?
        .error_for_status()
        .context("Konto-Angaben von Blink nicht abrufbar")?
        .json()
        .await?;
    let region = tier.get("tier").and_then(|v| v.as_str()).context("Blink-Region fehlt")?;
    let account_id = tier.get("account_id").and_then(|v| v.as_i64()).context("Blink-Konto fehlt")?;
    if !region.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        bail!("Ungültige Blink-Region");
    }
    sqlx::query(
        "UPDATE blink_settings SET email = ?, hardware_id = ?, access_token = ?, refresh_token = ?, expires_at = ?, \
         region = ?, account_id = ?, last_error = NULL WHERE id = 1",
    )
    .bind(email)
    .bind(hardware_id)
    .bind(&tok.access_token)
    .bind(&tok.refresh_token)
    .bind(now() + tok.expires_in.unwrap_or(3600))
    .bind(region)
    .bind(account_id)
    .execute(&st.pool)
    .await?;
    *CAMERAS.lock().unwrap() = None;
    tracing::info!("Blink-Konto verbunden (Region {region})");
    Ok(())
}

/// Konto trennen (Tokens löschen)
pub async fn logout(st: &AppState) -> Result<()> {
    sqlx::query(
        "UPDATE blink_settings SET access_token = NULL, refresh_token = NULL, expires_at = NULL, region = NULL, \
         account_id = NULL, last_error = NULL WHERE id = 1",
    )
    .execute(&st.pool)
    .await?;
    *CAMERAS.lock().unwrap() = None;
    Ok(())
}

// ---------------------------------------------------------------------------
// Schnittstelle (REST)
// ---------------------------------------------------------------------------

struct Account {
    token: String,
    base: String,
    account_id: i64,
}

/// Gültiges Token (bei Bedarf erneuert) samt Adresse der Region
async fn account(st: &AppState) -> Result<Account> {
    let _guard = REFRESH.lock().await;
    type Row = (Option<String>, Option<String>, Option<i64>, Option<String>, Option<i64>, String);
    let (token, refresh, expires, region, account_id, hardware_id): Row = sqlx::query_as(
        "SELECT access_token, refresh_token, expires_at, region, account_id, hardware_id FROM blink_settings WHERE id = 1",
    )
    .fetch_one(&st.pool)
    .await?;
    let (Some(mut token), Some(region), Some(account_id)) = (token, region, account_id) else { bail!(NOT_CONNECTED) };
    if expires.unwrap_or(0) - now() < 120 {
        let Some(refresh) = refresh else { bail!("Blink-Anmeldung abgelaufen – bitte neu anmelden") };
        let tok = token_request(
            &st.http,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh),
                ("client_id", CLIENT_ID),
                ("scope", "client"),
                ("hardware_id", &hardware_id),
            ],
        )
        .await
        .map_err(|e| anyhow!("Blink-Anmeldung abgelaufen – bitte neu anmelden ({e})"))?;
        sqlx::query("UPDATE blink_settings SET access_token = ?, refresh_token = IFNULL(?, refresh_token), expires_at = ? WHERE id = 1")
            .bind(&tok.access_token)
            .bind(&tok.refresh_token)
            .bind(now() + tok.expires_in.unwrap_or(3600))
            .execute(&st.pool)
            .await?;
        token = tok.access_token;
    }
    Ok(Account { token, base: format!("https://rest-{region}.immedia-semi.com"), account_id })
}

async fn api(st: &AppState, acc: &Account, post: bool, path: &str, body: Option<Value>) -> Result<Value> {
    let url = format!("{}{path}", acc.base);
    let req = if post { st.http.post(&url) } else { st.http.get(&url) };
    let mut req = req.bearer_auth(&acc.token).timeout(Duration::from_secs(20));
    if let Some(b) = body {
        req = req.json(&b);
    }
    let r = req.send().await.map_err(|e| anyhow!("Blink nicht erreichbar ({})", e.without_url()))?;
    let status = r.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        bail!("Blink hat die Anmeldung abgelehnt – bitte neu anmelden");
    }
    if !status.is_success() {
        let text = r.text().await.unwrap_or_default();
        bail!("Blink-Fehler HTTP {} bei {path}: {}", status.as_u16(), text.chars().take(200).collect::<String>());
    }
    let text = r.text().await?;
    Ok(if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::Null) })
}

/// Zwischengespeicherte Kameraliste (spart einen Aufruf beim Auslösen)
static CAMERAS: Mutex<Option<(Instant, Vec<BlinkCamera>)>> = Mutex::new(None);

/// Kameras des Kontos (aus der „Homescreen“-Übersicht)
pub async fn cameras(st: &AppState, fresh: bool) -> Result<Vec<BlinkCamera>> {
    if !fresh {
        if let Some((at, list)) = CAMERAS.lock().unwrap().as_ref() {
            if at.elapsed() < Duration::from_secs(600) {
                return Ok(list.clone());
            }
        }
    }
    let acc = account(st).await?;
    let home = api(st, &acc, false, &format!("/api/v3/accounts/{}/homescreen", acc.account_id), None).await?;
    let list = parse_cameras(&home);
    *CAMERAS.lock().unwrap() = Some((Instant::now(), list.clone()));
    Ok(list)
}

fn parse_cameras(home: &Value) -> Vec<BlinkCamera> {
    let mut list = Vec::new();
    for (key, kind) in [("cameras", "camera"), ("owls", "mini"), ("doorbells", "doorbell")] {
        for c in home.get(key).and_then(|v| v.as_array()).into_iter().flatten() {
            let (Some(id), Some(network_id)) = (c.get("id").and_then(Value::as_i64), c.get("network_id").and_then(Value::as_i64)) else {
                continue;
            };
            list.push(BlinkCamera {
                id,
                network_id,
                name: c.get("name").and_then(Value::as_str).unwrap_or("Kamera").to_string(),
                kind: kind.to_string(),
                serial: c.get("serial").and_then(Value::as_str).unwrap_or("").to_string(),
            });
        }
    }
    list
}

/// Kameras zu einem Namen: leer/„alle“ = alle, sonst genau (ohne Groß-/Kleinschreibung) oder eindeutiger Teil
pub fn pick(cams: &[BlinkCamera], name: &str) -> Result<Vec<BlinkCamera>> {
    let n = name.trim().to_lowercase();
    if n.is_empty() || n == "alle" || n == "all" {
        return Ok(cams.to_vec());
    }
    let exact: Vec<_> = cams.iter().filter(|c| c.name.to_lowercase() == n).cloned().collect();
    if !exact.is_empty() {
        return Ok(exact);
    }
    let part: Vec<_> = cams.iter().filter(|c| c.name.to_lowercase().contains(&n)).cloned().collect();
    if part.len() == 1 {
        return Ok(part);
    }
    let names: Vec<_> = cams.iter().map(|c| c.name.as_str()).collect();
    bail!("Kamera „{}“ nicht gefunden (vorhanden: {})", name.trim(), names.join(", "))
}

fn liveview_path(cam: &BlinkCamera, account_id: i64) -> String {
    let (a, n, c) = (account_id, cam.network_id, cam.id);
    match cam.kind.as_str() {
        "mini" => format!("/api/v2/accounts/{a}/networks/{n}/owls/{c}/liveview"),
        "doorbell" => format!("/api/v2/accounts/{a}/networks/{n}/doorbells/{c}/liveview"),
        _ => format!("/api/v6/accounts/{a}/networks/{n}/cameras/{c}/liveview"),
    }
}

// ---------------------------------------------------------------------------
// Aufnahme
// ---------------------------------------------------------------------------

/// Kameras, die gerade aufnehmen (Name)
static RECORDING: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn recording() -> Vec<String> {
    RECORDING.lock().unwrap().clone()
}

struct RecordingGuard(String);
impl Drop for RecordingGuard {
    fn drop(&mut self) {
        RECORDING.lock().unwrap().retain(|n| n != &self.0);
    }
}

/// Ist ffmpeg vorhanden? (einmal geprüft)
pub fn ffmpeg_available() -> bool {
    static FFMPEG: OnceLock<bool> = OnceLock::new();
    *FFMPEG.get_or_init(|| {
        std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// Fehler beim Auslösen merken (wird in den Einstellungen angezeigt)
async fn set_error(st: &AppState, e: Option<String>) {
    let _ = sqlx::query("UPDATE blink_settings SET last_error = ? WHERE id = 1").bind(e).execute(&st.pool).await;
}

/// Aufnahme im Hintergrund starten: Kamera(s) zum Namen (leer = Standard aus den
/// Einstellungen), Länge in Sekunden (None = Einstellung). Kehrt sofort zurück.
pub fn start(st: AppState, camera: String, seconds: Option<i64>) {
    tokio::spawn(async move {
        if let Err(e) = start_inner(&st, &camera, seconds).await {
            tracing::warn!("Blink-Aufnahme: {e:#}");
            set_error(&st, Some(format!("{e:#}"))).await;
        }
    });
}

async fn start_inner(st: &AppState, camera: &str, seconds: Option<i64>) -> Result<()> {
    let (default_cam, duration, collection): (String, i64, Option<i64>) =
        sqlx::query_as("SELECT camera, duration_secs, collection_id FROM blink_settings WHERE id = 1").fetch_one(&st.pool).await?;
    if !ffmpeg_available() {
        bail!("ffmpeg fehlt auf dem Server – Aufnahmen sind nicht möglich");
    }
    let secs = seconds.unwrap_or(duration).clamp(MIN_SECS, MAX_SECS);
    let name = if camera.trim().is_empty() { default_cam } else { camera.to_string() };
    let cams = pick(&cameras(st, false).await?, &name)?;
    if cams.is_empty() {
        bail!("Im Blink-Konto gibt es keine Kameras");
    }
    // Nacheinander: Blink erlaubt je Sync-Modul meist nur eine Live-Ansicht
    let mut errors = Vec::new();
    for cam in cams {
        let guard = {
            let mut rec = RECORDING.lock().unwrap();
            if rec.contains(&cam.name) {
                tracing::info!("Blink: {} nimmt schon auf – Auslöser ignoriert", cam.name);
                continue;
            }
            rec.push(cam.name.clone());
            RecordingGuard(cam.name.clone())
        };
        match record(st, &cam, secs, collection).await {
            Ok(id) => tracing::info!("Blink: Aufnahme von {} als Dokument {id} abgelegt", cam.name),
            Err(e) => errors.push(format!("{}: {e:#}", cam.name)),
        }
        drop(guard);
    }
    if errors.is_empty() {
        set_error(st, None).await;
        Ok(())
    } else {
        bail!(errors.join("; "))
    }
}

/// Live-Ansicht einer Kamera `secs` Sekunden aufnehmen und als Dokument ablegen
async fn record(st: &AppState, cam: &BlinkCamera, secs: i64, collection: Option<i64>) -> Result<i64> {
    let task = crate::tasks::start("blink", format!("Kamera {}", cam.name), "Live-Ansicht anfordern", None);
    let started = now();
    let acc = account(st).await?;
    let resp = api(st, &acc, true, &liveview_path(cam, acc.account_id), Some(json!({ "intent": "liveview", "motion_event_start_time": null })))
        .await?;
    let server = resp.get("server").and_then(Value::as_str).context("Blink hat keine Live-Ansicht geliefert")?.to_string();
    let command_id = resp
        .get("command_id")
        .or_else(|| resp.get("id"))
        .and_then(Value::as_i64)
        .context("Blink hat keine Befehlsnummer geliefert")?;
    let polling = resp.get("polling_interval").and_then(Value::as_u64).unwrap_or(15).clamp(1, 60);

    let tmp = st.storage.tmp_dir().join(format!("blink-{}-{}.mp4", cam.id, hex::encode(rand::random::<[u8; 6]>())));
    let result = async {
        if !server.starts_with("immis://") {
            bail!("Diese Art der Live-Ansicht wird nicht unterstützt ({})", server.split(':').next().unwrap_or(""));
        }
        wait_command(st, &acc, cam.network_id, command_id).await;
        task.phase(format!("Aufnehmen ({secs} s)"));
        stream_to_file(st, &acc, cam, &server, command_id, polling, secs, &tmp).await
    }
    .await;
    // Live-Ansicht bei Blink beenden (spart Akku), auch nach Fehlern
    let _ = api(st, &acc, true, &format!("/network/{}/command/{command_id}/done/", cam.network_id), None).await;
    if let Err(e) = result {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    task.phase("Ablegen");
    let id = store(st, cam, &tmp, started, collection).await;
    let _ = tokio::fs::remove_file(&tmp).await;
    id
}

/// Warten, bis Blink den Befehl ausgeführt hat (höchstens 30 s, danach trotzdem weiter)
async fn wait_command(st: &AppState, acc: &Account, network: i64, command: i64) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        match api(st, acc, false, &format!("/network/{network}/command/{command}"), None).await {
            Ok(v) if v.get("complete").and_then(Value::as_bool) == Some(true) => return,
            Ok(v) if v.get("status_code").and_then(Value::as_i64).is_some_and(|c| c != 908) => return,
            Err(_) => return,
            _ => {}
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Status des Befehls: läuft die Live-Ansicht noch?
async fn command_running(st: &AppState, acc: &Account, network: i64, command: i64) -> bool {
    let Ok(v) = api(st, acc, false, &format!("/network/{network}/command/{command}"), None).await else { return true };
    if v.get("status_code").and_then(Value::as_i64).is_some_and(|c| c != 908) {
        return false;
    }
    for c in v.get("commands").and_then(Value::as_array).into_iter().flatten() {
        if c.get("id").and_then(Value::as_i64) == Some(command) {
            return matches!(c.get("state_condition").and_then(Value::as_str), Some("new" | "running") | None);
        }
    }
    true
}

/// TLS ohne Zertifikatsprüfung – die Live-Server von Blink haben keine
/// prüfbaren Zertifikate (so macht es auch die Blink-App bzw. blinkpy).
#[derive(Debug)]
struct NoVerify(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Anmeldepaket für den Live-Server (122 Bytes, wie in der Blink-App)
fn immis_auth_header(serial: &str, client_id: u32, conn_id: &str) -> Vec<u8> {
    fn field(buf: &mut Vec<u8>, s: &str, max: usize) {
        let mut b: Vec<u8> = s.as_bytes().iter().copied().take(max).collect();
        b.resize(max, 0);
        buf.extend_from_slice(&(max as u32).to_be_bytes());
        buf.extend_from_slice(&b);
    }
    let mut h = vec![0x00, 0x00, 0x00, 0x28];
    field(&mut h, serial, 16);
    h.extend_from_slice(&client_id.to_be_bytes());
    h.extend_from_slice(&[0x01, 0x08]);
    h.extend_from_slice(&64u32.to_be_bytes());
    h.extend_from_slice(&[0u8; 64]);
    field(&mut h, conn_id, 16);
    h.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
    h
}

/// Zieladresse aus `immis://host:port/<verbindung>__…?client_id=…`
fn parse_immis(server: &str) -> Result<(String, u16, String, u32)> {
    let url = reqwest::Url::parse(server).context("Ungültige Adresse der Live-Ansicht")?;
    let host = url.host_str().context("Live-Ansicht ohne Server")?.to_string();
    let port = url.port().unwrap_or(443);
    let conn_id = url.path().rsplit('/').next().unwrap_or("").split("__").next().unwrap_or("").to_string();
    let client_id = url.query_pairs().find(|(k, _)| k == "client_id").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
    Ok((host, port, conn_id, client_id))
}

/// Video-Daten vom Live-Server an ffmpeg geben, bis die Aufnahme lang genug ist
#[allow(clippy::too_many_arguments)]
async fn stream_to_file(
    st: &AppState,
    acc: &Account,
    cam: &BlinkCamera,
    server: &str,
    command: i64,
    polling: u64,
    secs: i64,
    out: &std::path::Path,
) -> Result<()> {
    let (host, port, conn_id, client_id) = parse_immis(server)?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(NoVerify(provider)))
        .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let tcp = tokio::time::timeout(Duration::from_secs(20), tokio::net::TcpStream::connect((host.as_str(), port)))
        .await
        .context("Zeitüberschreitung beim Verbinden mit der Live-Ansicht")?
        .context("Live-Ansicht nicht erreichbar")?;
    let name = rustls::pki_types::ServerName::try_from(host.clone()).context("Ungültiger Servername")?;
    let mut tls = tokio::time::timeout(Duration::from_secs(20), connector.connect(name, tcp))
        .await
        .context("Zeitüberschreitung beim TLS-Aufbau")??;
    tls.write_all(&immis_auth_header(&cam.serial, client_id, &conn_id)).await?;
    tls.flush().await?;
    let (rd, wr) = tokio::io::split(tls);
    let still_running = || async { command_running(st, acc, cam.network_id, command).await };
    match pump(rd, wr, still_running, Duration::from_secs(polling), secs, out).await {
        Err(e) if e.to_string().starts_with(PARTIAL) => {
            tracing::info!("Blink {}: {e:#}", cam.name);
            Ok(())
        }
        r => r,
    }
}

/// Meldung, wenn die Aufnahme vorzeitig endete, aber ein Teil gespeichert wurde
const PARTIAL: &str = "Aufnahme vorzeitig beendet";

/// Daten der Live-Ansicht lesen und an ffmpeg geben, bis `secs` Sekunden Video
/// beisammen sind. `still_running` fragt alle `poll` nach, ob Blink die
/// Live-Ansicht noch liefert.
async fn pump<R, W, F, Fut>(mut rd: R, mut wr: W, still_running: F, poll: Duration, secs: i64, out: &std::path::Path) -> Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let mut child = tokio::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-analyzeduration", "10M", "-probesize", "10M"])
        .args(["-f", "mpegts", "-i", "pipe:0", "-t", &secs.to_string()])
        .args(["-map", "0:v", "-map", "0:a?", "-c:v", "copy", "-c:a", "aac", "-movflags", "+faststart", "-f", "mp4"])
        .arg(out)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("ffmpeg konnte nicht gestartet werden")?;
    let mut stdin = child.stdin.take().context("ffmpeg ohne Eingabe")?;
    let mut stderr = child.stderr.take().context("ffmpeg ohne Fehlerausgabe")?;
    let errors = tokio::spawn(async move {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s).await;
        s
    });

    // Daten lesen: 9 Bytes Kopf (Typ, Folgenummer, Länge), dann Nutzdaten.
    // Typ 0 mit MPEG-TS (beginnt mit 0x47) geht an ffmpeg, der Rest wird übersprungen.
    let reader = async move {
        let mut got_video = false;
        loop {
            let wait = Duration::from_secs(if got_video { 15 } else { 25 });
            let mut head = [0u8; 9];
            match tokio::time::timeout(wait, rd.read_exact(&mut head)).await {
                Err(_) if got_video => bail!("Live-Ansicht liefert keine Daten mehr"),
                Err(_) => bail!("Kamera hat nicht geantwortet (schläft, offline oder schwaches WLAN?)"),
                Ok(Err(_)) => break,
                Ok(Ok(_)) => {}
            }
            let len = u32::from_be_bytes([head[5], head[6], head[7], head[8]]) as usize;
            if len == 0 {
                continue;
            }
            if len > 4 * 1024 * 1024 {
                bail!("Ungültiges Datenpaket der Live-Ansicht");
            }
            let mut payload = vec![0u8; len];
            if rd.read_exact(&mut payload).await.is_err() {
                break;
            }
            if head[0] != 0x00 || payload[0] != 0x47 {
                continue;
            }
            got_video = true;
            if stdin.write_all(&payload).await.is_err() {
                // ffmpeg ist fertig (Länge erreicht)
                break;
            }
        }
        drop(stdin);
        if got_video { Ok(()) } else { bail!("Keine Videodaten von der Kamera erhalten") }
    };
    // Lebenszeichen (alle 10 s) und Latenz-Statistik (jede Sekunde), wie die App
    let sender = async move {
        let mut latency = [0u8; 33];
        latency[..9].copy_from_slice(&[0x12, 0x00, 0x00, 0x03, 0xe8, 0x00, 0x00, 0x00, 0x18]);
        let mut seq: u32 = 0;
        let mut tick: u32 = 0;
        loop {
            if tick.is_multiple_of(10) {
                seq += 1;
                let mut keepalive = vec![0x0a];
                keepalive.extend_from_slice(&seq.to_be_bytes());
                keepalive.extend_from_slice(&[0, 0, 0, 0]);
                if wr.write_all(&keepalive).await.is_err() {
                    break;
                }
            }
            if wr.write_all(&latency).await.is_err() || wr.flush().await.is_err() {
                break;
            }
            tick += 1;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        // Gegenseite liest nicht mehr – weiter warten, bis die anderen fertig sind
        std::future::pending::<()>().await
    };
    let poller = async {
        loop {
            tokio::time::sleep(poll).await;
            if !still_running().await {
                break;
            }
        }
    };

    let limit = Duration::from_secs(secs as u64 + 60);
    let outcome: Result<()> = tokio::select! {
        r = reader => r,
        _ = sender => Ok(()),
        _ = poller => Ok(()),
        _ = child.wait() => Ok(()),
        _ = tokio::time::sleep(limit) => Err(anyhow!("Zeitüberschreitung bei der Aufnahme")),
    };
    // ffmpeg die Datei abschließen lassen (Eingabe ist jetzt zu)
    let status = match tokio::time::timeout(Duration::from_secs(20), child.wait()).await {
        Ok(s) => s.ok(),
        Err(_) => {
            let _ = child.kill().await;
            None
        }
    };
    let ffmpeg_errors = errors.await.unwrap_or_default();
    let size = tokio::fs::metadata(out).await.map(|m| m.len()).unwrap_or(0);
    if size > 10_000 && status.is_some_and(|s| s.success()) {
        return match outcome {
            Ok(()) => Ok(()),
            Err(e) => Err(anyhow!("{PARTIAL} ({e:#}), Teil wird gespeichert")),
        };
    }
    outcome?;
    let tail: Vec<&str> = ffmpeg_errors.lines().rev().take(3).collect();
    bail!("Video konnte nicht erstellt werden{}", if tail.is_empty() { String::new() } else { format!(": {}", tail.join(" | ")) })
}

/// Video als Dokument ablegen
async fn store(st: &AppState, cam: &BlinkCamera, path: &std::path::Path, started: i64, collection: Option<i64>) -> Result<i64> {
    let file = tokio::fs::File::open(path).await?;
    let staged = st.storage.stage(Box::pin(tokio_util::io::ReaderStream::new(file)), st.config.max_upload_bytes).await?;
    let (date, time) = local_date_time(started);
    let safe: String = cam.name.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c }).collect();
    let (y, m, d) = (&date[0..4], &date[5..7], &date[8..10]);
    let form = crate::api::documents::UploadForm {
        uploads: vec![crate::api::documents::Upload {
            staged,
            filename: format!("{} {date} {}.mp4", safe.trim(), time.replace(':', "-")),
            mime: "video/mp4".into(),
        }],
        collections: collection.into_iter().collect(),
        title: Some(format!("{} – {d}.{m}.{y} {time}", cam.name)),
        date: Some(date.clone()),
        always_new: true,
        ..Default::default()
    };
    let res = crate::api::documents::store_uploads(st, form).await.map_err(|e| anyhow!(e.message))?;
    res.into_iter().next().map(|r| r.document.id).context("Video wurde nicht gespeichert")
}

// ---------------------------------------------------------------------------
// Deutsche Uhrzeit (MEZ/MESZ) ohne Zeitzonen-Datenbank
// ---------------------------------------------------------------------------

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Unix-Zeit des letzten Sonntags im Monat (31 Tage) um 01:00 UTC
fn last_sunday_1utc(y: i64, m: i64) -> i64 {
    let days = days_from_civil(y, m, 31);
    let weekday = (days + 4).rem_euclid(7); // 0 = Sonntag
    (days - weekday) * 86400 + 3600
}

/// (`JJJJ-MM-TT`, `HH:MM:SS`) in deutscher Zeit
pub fn local_date_time(ts: i64) -> (String, String) {
    let year: i64 = crate::util::fmt_date(ts)[0..4].parse().unwrap_or(1970);
    let summer = ts >= last_sunday_1utc(year, 3) && ts < last_sunday_1utc(year, 10);
    let local = ts + if summer { 7200 } else { 3600 };
    let secs = local.rem_euclid(86400);
    (crate::util::fmt_date(local), format!("{:02}:{:02}:{:02}", secs / 3600, secs % 3600 / 60, secs % 60))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn german_time() {
        // 2026-01-15 12:00 UTC -> 13:00 MEZ
        assert_eq!(local_date_time(1768478400), ("2026-01-15".into(), "13:00:00".into()));
        // 2026-07-01 22:30 UTC -> 2026-07-02 00:30 MESZ
        assert_eq!(local_date_time(1782945000), ("2026-07-02".into(), "00:30:00".into()));
        // Umstellung 2026: 29. März 01:00 UTC und 25. Oktober 01:00 UTC
        assert_eq!(last_sunday_1utc(2026, 3), 1774746000);
        assert_eq!(last_sunday_1utc(2026, 10), 1792890000);
    }

    #[test]
    fn csrf() {
        let html = r#"<html><script id="oauth-args" type="application/json">{"csrf-token":"abc123","x":1}</script></html>"#;
        assert_eq!(csrf_from_html(html).as_deref(), Some("abc123"));
        assert_eq!(csrf_from_html("<html></html>"), None);
    }

    #[test]
    fn hardware_id() {
        let id = new_hardware_id();
        assert!(is_uuid(&id), "{id}");
        assert_eq!(&id[14..15], "4");
        assert!(!is_uuid("Blinkpy"));
    }

    #[test]
    fn auth_header_layout() {
        let h = immis_auth_header("G8T1ABCDEF", 12345, "abcdefgh");
        assert_eq!(h.len(), 122);
        assert_eq!(&h[0..4], &[0, 0, 0, 0x28]);
        assert_eq!(&h[4..8], &16u32.to_be_bytes());
        assert_eq!(&h[8..18], b"G8T1ABCDEF");
        assert_eq!(&h[24..28], &12345u32.to_be_bytes());
        assert_eq!(&h[28..30], &[1, 8]);
        assert_eq!(&h[118..122], &[0, 0, 0, 1]);
    }

    #[test]
    fn immis_url() {
        let (host, port, conn, client) =
            parse_immis("immis://lv1.prod.immedia-semi.com:443/ABCDEFGH__IMDS_xyz?client_id=4711").unwrap();
        assert_eq!((host.as_str(), port, conn.as_str(), client), ("lv1.prod.immedia-semi.com", 443, "ABCDEFGH", 4711));
    }

    #[test]
    fn cameras_and_pick() {
        let home = json!({
            "cameras": [{"id": 1, "network_id": 10, "name": "Garten", "serial": "S1"}],
            "owls": [{"id": 2, "network_id": 20, "name": "Flur Mini", "serial": "S2"}],
            "doorbells": []
        });
        let cams = parse_cameras(&home);
        assert_eq!(cams.len(), 2);
        assert_eq!(cams[1].kind, "mini");
        assert_eq!(pick(&cams, "").unwrap().len(), 2);
        assert_eq!(pick(&cams, "alle").unwrap().len(), 2);
        assert_eq!(pick(&cams, "garten").unwrap()[0].id, 1);
        assert_eq!(pick(&cams, "mini").unwrap()[0].id, 2);
        assert!(pick(&cams, "Keller").is_err());
        assert_eq!(liveview_path(&cams[0], 99), "/api/v6/accounts/99/networks/10/cameras/1/liveview");
        assert_eq!(liveview_path(&cams[1], 99), "/api/v2/accounts/99/networks/20/owls/2/liveview");
    }

    /// Live-Ansicht simulieren: MPEG-TS in immis-Pakete verpackt, dazwischen
    /// andere Pakete, die übersprungen werden müssen. Braucht ffmpeg.
    #[tokio::test]
    async fn pump_writes_mp4() {
        if !ffmpeg_available() {
            eprintln!("ffmpeg fehlt – Test übersprungen");
            return;
        }
        let dir = std::env::temp_dir().join(format!("buero-blink-test-{}", hex::encode(rand::random::<[u8; 4]>())));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.ts");
        let ok = std::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=15"])
            .args(["-f", "lavfi", "-i", "sine=frequency=440", "-t", "8", "-c:v", "mpeg2video", "-g", "15", "-c:a", "mp2", "-f", "mpegts"])
            .arg(&src)
            .status()
            .unwrap();
        assert!(ok.success());
        let ts = std::fs::read(&src).unwrap();

        let (mut server, client) = tokio::io::duplex(1 << 16);
        let (rd, wr) = tokio::io::split(client);
        let feeder = tokio::spawn(async move {
            let mut seq = 0u32;
            for chunk in ts.chunks(188 * 7) {
                seq += 1;
                // Fremdes Paket (z. B. Audio-Steuerung) – muss übersprungen werden
                let mut other = vec![0x05];
                other.extend_from_slice(&seq.to_be_bytes());
                other.extend_from_slice(&3u32.to_be_bytes());
                other.extend_from_slice(&[1, 2, 3]);
                let mut video = vec![0x00];
                video.extend_from_slice(&seq.to_be_bytes());
                video.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
                video.extend_from_slice(chunk);
                if server.write_all(&other).await.is_err() || server.write_all(&video).await.is_err() {
                    return;
                }
                // Gesendete Lebenszeichen abholen, damit der Puffer nicht vollläuft
                let mut sink = [0u8; 4096];
                let _ = tokio::time::timeout(Duration::from_millis(1), server.read(&mut sink)).await;
            }
        });
        let out = dir.join("out.mp4");
        pump(rd, wr, || async { true }, Duration::from_secs(30), 3, &out).await.unwrap();
        feeder.abort();
        let probe = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-show_entries", "format=duration", "-of", "default=nw=1:nk=1"])
            .arg(&out)
            .output()
            .unwrap();
        let duration: f64 = String::from_utf8_lossy(&probe.stdout).trim().parse().unwrap();
        assert!((2.5..4.0).contains(&duration), "Dauer {duration}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

}
