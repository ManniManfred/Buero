// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Push-Benachrichtigungen an angemeldete Browser (Web Push).
//!
//! Der Browser nennt beim Einschalten eine Adresse bei seinem Push-Dienst
//! (Google, Apple, Mozilla, Microsoft) und einen Schlüssel. Büro schickt
//! Nachrichten dorthin: verschlüsselt für genau diesen Browser (RFC 8291) und
//! mit dem eigenen Schlüssel ausgewiesen (VAPID, RFC 8292). Angezeigt werden sie
//! vom Service Worker (`crates/web/sw.js`), auch wenn Büro nicht geöffnet ist.
//!
//! Neue Dokumente werden gesammelt: Gemeldet wird erst, wenn nichts mehr
//! dazukommt und die Texterkennung fertig ist (dann stimmt auch der Titel von
//! Scans), und mehrere in einer Nachricht.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use reqwest::StatusCode;
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use ring::{aead, agreement, hkdf};
use serde::Serialize;

use crate::rights::Rights;
use crate::state::AppState;
use crate::util::now;

/// So lange hebt der Push-Dienst eine Nachricht für ein ausgeschaltetes Gerät auf
const TTL_SECS: u32 = 86400;
/// Neue Versuche, wenn der Push-Dienst nicht erreichbar ist (z. B. kein Internet)
const RETRIES: [Duration; 3] = [Duration::from_secs(30), Duration::from_secs(300), Duration::from_secs(1800)];
/// Neue Dokumente melden, wenn so lange keins mehr dazukam …
const QUIET: Duration = Duration::from_secs(10);
/// … und spätestens so lange nach dem ersten
const MAX_WAIT: Duration = Duration::from_secs(300);

/// Anlässe, die sich je Gerät einzeln abschalten lassen
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// Aufnahme, abgelegt als dieses Dokument: nur an Benutzer, die es sehen dürfen
    Blink(i64),
    /// Nur an Verwalter
    Backup,
    /// Aufgaben dieses Benutzers (0 = Hauptanmeldung)
    Todos(i64),
    /// Laufende Arbeitszeit dieses Benutzers
    Work(i64),
}

/// Inhalt einer Benachrichtigung (so liest ihn der Service Worker)
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Message {
    pub title: String,
    pub body: String,
    /// Was beim Antippen geöffnet wird
    pub url: String,
    /// Neue Nachrichten mit gleicher Kennung ersetzen ältere; leer = nie
    pub tag: String,
    /// Aufgabe, die sich gleich in der Nachricht erledigen oder verschieben lässt
    #[serde(skip)]
    pub todo: Option<i64>,
}

impl Message {
    pub fn new(title: &str, body: &str, url: String, tag: &str) -> Message {
        Message { title: shorten(title, 100), body: shorten(body, 400), url, tag: tag.into(), todo: None }
    }
}

// ---------------------------------------------------------------------------
// Knöpfe in der Benachrichtigung

/// So lange gelten die Knöpfe einer Nachricht
const ACTION_SECS: i64 = 7 * 86400;

fn action_text(st: &AppState, device: i64, user: i64, todo: i64, exp: i64) -> String {
    format!("todo:{}:{device}:{user}:{todo}:{exp}", crate::security::epoch(st))
}

/// Schlüssel für die Knöpfe: Der Service Worker kennt die Anmeldung nicht. Er gilt nur für
/// diese Aufgabe und nur, solange das Gerät bei diesem Benutzer angemeldet ist.
fn action_key(st: &AppState, d: &Device, todo: i64) -> String {
    let exp = now() + ACTION_SECS;
    format!("{}.{todo}.{exp}.{}", d.id, crate::sign::sign(&st.secret, &action_text(st, d.id, d.user_id, todo, exp)))
}

/// Benutzer und Aufgabe, für die der Schlüssel gilt
pub async fn check_action(st: &AppState, key: &str) -> sqlx::Result<Option<(crate::auth::CurrentUser, i64)>> {
    let parts: Vec<&str> = key.split('.').collect();
    let [device, todo, exp, sig] = parts[..] else { return Ok(None) };
    let (Ok(device), Ok(todo), Ok(exp)) = (device.parse::<i64>(), todo.parse::<i64>(), exp.parse::<i64>()) else { return Ok(None) };
    let user: Option<i64> =
        sqlx::query_scalar("SELECT IFNULL(user_id, 0) FROM push_devices WHERE id = ?").bind(device).fetch_optional(&st.pool).await?;
    let Some(user) = user.filter(|u| exp > now() && crate::sign::verify(&st.secret, &action_text(st, device, *u, todo, exp), sig)) else {
        return Ok(None);
    };
    Ok(crate::auth::active_user(st, user).await.map(|u| (u, todo)))
}

/// Push-Dienste nehmen höchstens 4 KB an
pub(crate) fn shorten(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    format!("{}…", s.chars().take(max - 1).collect::<String>())
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct Device {
    id: i64,
    endpoint: String,
    p256dh: String,
    auth: String,
    session_hash: String,
    blink: bool,
    backup: bool,
    documents: bool,
    /// Neue Dokumente nur aus diesen Sammlungen (JSON-Liste, 0 = Eingang); `None` = überall
    documents_in: Option<String>,
    todos: bool,
    work: bool,
    /// 0 = Hauptanmeldung
    user_id: i64,
}

const DEVICE_COLUMNS: &str = "id, endpoint, p256dh, auth, session_hash, blink, backup, documents, documents_in, todos, work, IFNULL(user_id, 0) AS user_id";

async fn devices(st: &AppState) -> sqlx::Result<Vec<Device>> {
    sqlx::query_as(&format!("SELECT {DEVICE_COLUMNS} FROM push_devices")).fetch_all(&st.pool).await
}

/// Welche dieser Dokumente der Benutzer sehen darf; gesperrte sehen nichts
async fn visible(st: &AppState, user_id: i64, ids: &[i64]) -> Result<Vec<i64>> {
    let Some(user) = crate::auth::active_user(st, user_id).await else { return Ok(Vec::new()) };
    let rights = Rights::load(&st.pool, &user).await.map_err(|e| anyhow!("{e:?}"))?;
    rights.visible(&st.pool, ids).await.map_err(|e| anyhow!("{e:?}"))
}

// ---------------------------------------------------------------------------
// Neue Dokumente sammeln

struct NewDocument {
    id: i64,
    /// Anmeldung, über die es hochgeladen wurde: Das Gerät weiß schon davon
    by: Option<String>,
}

#[derive(Default)]
pub struct Queue(Mutex<Option<Batch>>);

struct Batch {
    docs: Vec<NewDocument>,
    first: Instant,
    last: Instant,
}

impl Queue {
    /// Neues Dokument vormerken. `by`: Prüfsumme des Sitzungs-Tokens, über das
    /// es hochgeladen wurde (dieses Gerät bekommt keine Nachricht)
    pub fn add(&self, id: i64, by: Option<String>) {
        let now = Instant::now();
        let mut q = self.0.lock().unwrap();
        let b = q.get_or_insert_with(|| Batch { docs: Vec::new(), first: now, last: now });
        b.docs.push(NewDocument { id, by });
        b.last = now;
    }
}

/// Hintergrundaufgabe: neue Dokumente melden
pub fn spawn(st: AppState) {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = st.restart.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
            if let Err(e) = flush(&st, QUIET).await {
                tracing::warn!("Push: neue Dokumente nicht gemeldet: {e:#}");
            }
        }
    });
}

async fn flush(st: &AppState, quiet: Duration) -> Result<()> {
    let (ids, waited) = {
        let q = st.push.0.lock().unwrap();
        let Some(b) = q.as_ref() else { return Ok(()) };
        let waited = b.first.elapsed() >= MAX_WAIT;
        if !waited && b.last.elapsed() < quiet {
            return Ok(());
        }
        (serde_json::to_string(&b.docs.iter().map(|d| d.id).collect::<Vec<_>>())?, waited)
    };
    if !waited {
        let busy: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM active_documents WHERE id IN (SELECT value FROM json_each(?)) \
             AND extract_status IN ('pending', 'processing'))",
        )
        .bind(&ids)
        .fetch_one(&st.pool)
        .await?;
        if busy {
            return Ok(());
        }
    }
    let Some(batch) = st.push.0.lock().unwrap().take() else { return Ok(()) };
    let devices = devices(st).await?;
    if !devices.iter().any(|d| d.documents) {
        return Ok(());
    }
    let ids = serde_json::to_string(&batch.docs.iter().map(|d| d.id).collect::<Vec<_>>())?;
    // Anhänge gehören zu ihrer Mail und werden nicht einzeln gemeldet
    let titles: HashMap<i64, String> = sqlx::query_as::<_, (i64, String)>(
        "SELECT id, title FROM active_documents WHERE parent_id IS NULL AND id IN (SELECT value FROM json_each(?))",
    )
    .bind(&ids)
    .fetch_all(&st.pool)
    .await?
    .into_iter()
    .collect();
    let all: Vec<i64> = titles.keys().copied().collect();
    let places = places(st, &ids).await?;
    for d in devices.into_iter().filter(|d| d.documents) {
        let seen = visible(st, d.user_id, &all).await?;
        let only: Option<Vec<i64>> = d.documents_in.as_deref().map(serde_json::from_str).transpose()?;
        let docs: Vec<(i64, &str)> = batch
            .docs
            .iter()
            .filter(|n| n.by.is_none() || n.by.as_deref() != Some(d.session_hash.as_str()))
            .filter(|n| seen.contains(&n.id))
            .filter(|n| only.as_ref().is_none_or(|only| in_places(&places, n.id, only)))
            .filter_map(|n| titles.get(&n.id).map(|t| (n.id, t.as_str())))
            .collect();
        if let Some(m) = documents_message(&docs) {
            deliver(st, d, m);
        }
    }
    Ok(())
}

/// Sammlungen der Dokumente (JSON-Liste von IDs) samt Vorfahren
async fn places(st: &AppState, ids: &str) -> Result<HashMap<i64, HashSet<i64>>> {
    let tree = crate::db::collection_tree(&st.pool).await?;
    let rows: Vec<(i64, i64)> =
        sqlx::query_as("SELECT document_id, collection_id FROM document_collections WHERE document_id IN (SELECT value FROM json_each(?))")
            .bind(ids)
            .fetch_all(&st.pool)
            .await?;
    let mut out: HashMap<i64, HashSet<i64>> = HashMap::new();
    for (doc, coll) in rows {
        out.entry(doc).or_default().extend(crate::db::with_ancestors(&tree, &[coll]));
    }
    Ok(out)
}

/// Liegt das Dokument in einer der Sammlungen `only` (0 = ohne Sammlung)?
fn in_places(places: &HashMap<i64, HashSet<i64>>, doc: i64, only: &[i64]) -> bool {
    match places.get(&doc) {
        Some(p) => only.iter().any(|c| p.contains(c)),
        None => only.contains(&0),
    }
}

fn documents_message(docs: &[(i64, &str)]) -> Option<Message> {
    match docs {
        [] => None,
        [(id, title)] => Some(Message::new("Neues Dokument", title, format!("/#/dokument/{id}"), "")),
        _ => {
            let mut body: Vec<String> = docs.iter().take(3).map(|(_, t)| shorten(t, 80)).collect();
            if docs.len() > 3 {
                body.push(format!("und {} weitere", docs.len() - 3));
            }
            Some(Message::new(&format!("{} neue Dokumente", docs.len()), &body.join("\n"), "/#/".into(), ""))
        }
    }
}

// ---------------------------------------------------------------------------
// Versand

/// Alle Geräte benachrichtigen, die diesen Anlass eingeschaltet haben (im Hintergrund)
pub async fn notify(st: &AppState, kind: Kind, msg: Message) {
    match devices(st).await {
        Ok(list) => {
            for d in list {
                let wanted = match kind {
                    Kind::Blink(doc) => d.blink && visible(st, d.user_id, &[doc]).await.is_ok_and(|v| !v.is_empty()),
                    Kind::Backup => d.backup && crate::auth::active_user(st, d.user_id).await.is_some_and(|u| u.admin),
                    Kind::Todos(user) => d.todos && d.user_id == user && crate::auth::active_user(st, user).await.is_some(),
                    Kind::Work(user) => d.work && d.user_id == user && crate::auth::active_user(st, user).await.is_some(),
                };
                if wanted {
                    deliver(st, d, msg.clone());
                }
            }
        }
        Err(e) => tracing::warn!("Push: {e:#}"),
    }
}

/// Im Hintergrund zustellen, bei Störungen mit neuen Versuchen
fn deliver(st: &AppState, d: Device, msg: Message) {
    let st = st.clone();
    tokio::spawn(async move {
        let mut retries = RETRIES.iter();
        loop {
            match send(&st, &d, &msg).await {
                Err(Failure::Temporary(_)) => {}
                _ => return,
            }
            let Some(wait) = retries.next() else { return };
            tokio::select! {
                _ = st.restart.cancelled() => return,
                _ = tokio::time::sleep(*wait) => {}
            }
            // Inzwischen abgemeldet oder von jemand anderem benutzt?
            let known: Result<Option<i64>, _> =
                sqlx::query_scalar("SELECT id FROM push_devices WHERE id = ? AND IFNULL(user_id, 0) = ?").bind(d.id).bind(d.user_id).fetch_optional(&st.pool).await;
            if matches!(known, Ok(None)) {
                return;
            }
        }
    });
}

#[derive(Debug)]
enum Failure {
    /// Später noch einmal versuchen
    Temporary(String),
    Permanent(String),
}

/// Nachricht einmal zustellen und das Ergebnis beim Gerät vermerken. Kennt der
/// Push-Dienst das Gerät nicht mehr, wird es entfernt.
async fn send(st: &AppState, d: &Device, msg: &Message) -> Result<(), Failure> {
    let res = post(st, d, msg).await;
    let saved = match &res {
        Ok(true) => {
            sqlx::query("UPDATE push_devices SET last_sent_at = ?, last_error = NULL WHERE id = ?").bind(now()).bind(d.id).execute(&st.pool).await
        }
        Ok(false) => {
            tracing::info!("Push: Gerät {} hat die Benachrichtigungen beendet", d.id);
            sqlx::query("DELETE FROM push_devices WHERE id = ?").bind(d.id).execute(&st.pool).await
        }
        Err(Failure::Temporary(e) | Failure::Permanent(e)) => {
            tracing::warn!("Push an Gerät {}: {e}", d.id);
            sqlx::query("UPDATE push_devices SET last_error = ? WHERE id = ?").bind(e).bind(d.id).execute(&st.pool).await
        }
    };
    if let Err(e) = saved {
        tracing::warn!("Push: Stand nicht gespeichert: {e:#}");
    }
    match res {
        Ok(true) => Ok(()),
        Ok(false) => Err(Failure::Permanent("Der Browser hat die Benachrichtigungen beendet – bitte neu einschalten".into())),
        Err(e) => Err(e),
    }
}

/// `false`: Der Push-Dienst kennt das Gerät nicht mehr
async fn post(st: &AppState, d: &Device, msg: &Message) -> Result<bool, Failure> {
    let prepare = async {
        let key = signing_key(st).await?;
        let mut content = serde_json::to_value(msg)?;
        if let Some(todo) = msg.todo {
            content["todo"] = action_key(st, d, todo).into();
        }
        let body = encrypt(&B64.decode(&d.p256dh)?, &B64.decode(&d.auth)?, &serde_json::to_vec(&content)?)?;
        anyhow::Ok((authorization(&key, &d.endpoint, now())?, body))
    };
    let (auth, body) = prepare.await.map_err(|e| Failure::Permanent(format!("{e:#}")))?;
    let r = st
        .http
        .post(&d.endpoint)
        .timeout(Duration::from_secs(30))
        .header("Authorization", auth)
        .header("Content-Encoding", "aes128gcm")
        .header("Content-Type", "application/octet-stream")
        .header("TTL", TTL_SECS)
        .header("Urgency", "high")
        .body(body)
        .send()
        .await
        // Ohne Adresse: sie ist geheim (wer sie kennt, erreicht das Gerät)
        .map_err(|e| Failure::Temporary(format!("Push-Dienst nicht erreichbar: {}", e.without_url())))?;
    let status = r.status();
    if status.is_success() {
        return Ok(true);
    }
    if matches!(status, StatusCode::NOT_FOUND | StatusCode::GONE) {
        return Ok(false);
    }
    let text = shorten(&r.text().await.unwrap_or_default(), 200);
    let e = format!("Push-Dienst antwortet mit {}: {text}", status.as_u16());
    Err(if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS { Failure::Temporary(e) } else { Failure::Permanent(e) })
}

/// Probe-Nachricht an ein Gerät; wartet auf die Antwort des Push-Dienstes
pub async fn test(st: &AppState, endpoint: &str) -> Result<()> {
    let d: Device = sqlx::query_as(&format!("SELECT {DEVICE_COLUMNS} FROM push_devices WHERE endpoint = ?"))
        .bind(endpoint)
        .fetch_optional(&st.pool)
        .await?
        .context("Dieses Gerät ist nicht angemeldet – bitte neu einschalten")?;
    let msg = Message::new("Es funktioniert", "Benachrichtigungen kommen auf diesem Gerät an.", "/#/".into(), "test");
    send(st, &d, &msg).await.map_err(|(Failure::Temporary(e) | Failure::Permanent(e))| anyhow!(e))
}

// ---------------------------------------------------------------------------
// Ausweis gegenüber dem Push-Dienst (VAPID)

async fn signing_key(st: &AppState) -> Result<EcdsaKeyPair> {
    let select = "SELECT private_key FROM push_settings WHERE id = 1";
    let mut stored: Option<Vec<u8>> = sqlx::query_scalar(select).fetch_one(&st.pool).await?;
    if stored.is_none() {
        let new = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
            .map_err(|_| anyhow!("Schlüssel nicht erzeugt"))?;
        // Bei gleichzeitigen Anfragen gewinnt der erste
        sqlx::query("UPDATE push_settings SET private_key = ? WHERE id = 1 AND private_key IS NULL")
            .bind(new.as_ref())
            .execute(&st.pool)
            .await?;
        stored = sqlx::query_scalar(select).fetch_one(&st.pool).await?;
    }
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &stored.context("Schlüssel fehlt")?, &SystemRandom::new())
        .map_err(|e| anyhow!("Schlüssel nicht lesbar: {e}"))
}

/// Öffentlicher Schlüssel, mit dem sich der Browser anmeldet (base64url)
pub async fn public_key(st: &AppState) -> Result<String> {
    Ok(B64.encode(signing_key(st).await?.public_key()))
}

fn authorization(key: &EcdsaKeyPair, endpoint: &str, now: i64) -> Result<String> {
    let origin = reqwest::Url::parse(endpoint).context("Adresse des Push-Dienstes")?.origin().ascii_serialization();
    // `sub`: Ansprechpartner für den Push-Dienst. Bewusst das Projekt, nicht dieser Server.
    let claims = serde_json::json!({ "aud": origin, "exp": now + 12 * 3600, "sub": env!("CARGO_PKG_REPOSITORY") });
    let unsigned = format!("{}.{}", B64.encode(r#"{"typ":"JWT","alg":"ES256"}"#), B64.encode(claims.to_string()));
    let sig = key.sign(&SystemRandom::new(), unsigned.as_bytes()).map_err(|_| anyhow!("Signieren fehlgeschlagen"))?;
    Ok(format!("vapid t={unsigned}.{}, k={}", B64.encode(sig), B64.encode(key.public_key())))
}

// ---------------------------------------------------------------------------
// Verschlüsselung (RFC 8291 mit aes128gcm nach RFC 8188)

/// Sind das brauchbare Schlüssel eines Browsers?
pub fn check_keys(p256dh: &str, auth: &str) -> Result<()> {
    encrypt(&B64.decode(p256dh)?, &B64.decode(auth)?, b"").map(|_| ())
}

fn encrypt(browser_key: &[u8], auth: &[u8], text: &[u8]) -> Result<Vec<u8>> {
    if auth.len() != 16 {
        bail!("Schlüssel des Browsers ungültig");
    }
    let rng = SystemRandom::new();
    let mine = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng).map_err(|_| anyhow!("Schlüssel nicht erzeugt"))?;
    let my_key = mine.compute_public_key().map_err(|_| anyhow!("Schlüssel nicht erzeugt"))?;
    let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, browser_key);
    agreement::agree_ephemeral(mine, &peer, |secret| seal(secret, browser_key, my_key.as_ref(), auth, &rand::random(), text))
        .map_err(|_| anyhow!("Schlüssel des Browsers ungültig"))?
}

struct NonceLen;

impl hkdf::KeyType for NonceLen {
    fn len(&self) -> usize {
        aead::NONCE_LEN
    }
}

/// Schlüssel und Nonce für eine Nachricht
fn message_key(secret: &[u8], browser_key: &[u8], my_key: &[u8], auth: &[u8], salt: &[u8; 16]) -> Result<(aead::LessSafeKey, aead::Nonce), ring::error::Unspecified> {
    let mut ikm = [0u8; 32];
    hkdf::Salt::new(hkdf::HKDF_SHA256, auth)
        .extract(secret)
        .expand(&[b"WebPush: info\0", browser_key, my_key], hkdf::HKDF_SHA256)?
        .fill(&mut ikm)?;
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(&ikm);
    let key = aead::UnboundKey::from(prk.expand(&[b"Content-Encoding: aes128gcm\0"], &aead::AES_128_GCM)?);
    let mut nonce = [0u8; aead::NONCE_LEN];
    prk.expand(&[b"Content-Encoding: nonce\0"], NonceLen)?.fill(&mut nonce)?;
    Ok((aead::LessSafeKey::new(key), aead::Nonce::assume_unique_for_key(nonce)))
}

fn seal(secret: &[u8], browser_key: &[u8], my_key: &[u8], auth: &[u8], salt: &[u8; 16], text: &[u8]) -> Result<Vec<u8>> {
    let failed = |_| anyhow!("Verschlüsselung fehlgeschlagen");
    let (key, nonce) = message_key(secret, browser_key, my_key, auth, salt).map_err(failed)?;
    // Kopf: Salz, Blockgröße, eigener öffentlicher Schlüssel; dahinter genau ein Block
    let mut out = salt.to_vec();
    out.extend(4096u32.to_be_bytes());
    out.push(my_key.len() as u8);
    out.extend(my_key);
    let mut block = text.to_vec();
    block.push(2); // Ende des letzten Blocks
    key.seal_in_place_append_tag(nonce, aead::Aad::empty(), &mut block).map_err(failed)?;
    out.extend(block);
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::state::{cleanup_test_state, test_state};
    use axum::extract::State;
    use axum::http::HeaderMap;
    use std::sync::Arc;

    /// Beispiel aus RFC 8291, Anhang A
    #[test]
    fn rfc_example() {
        let b = |s: &str| B64.decode(s).unwrap();
        let out = seal(
            &b("kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs"),
            &b("BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4"),
            &b("BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8"),
            &b("BTBZMqHH6r4Tts7J_aSIgg"),
            &b("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap(),
            b"When I grow up, I want to be a watermelon",
        )
        .unwrap();
        assert_eq!(
            B64.encode(out),
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_\
             yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        );
    }

    #[test]
    fn messages() {
        assert_eq!(documents_message(&[]), None);
        let one = documents_message(&[(7, "Rechnung")]).unwrap();
        assert_eq!((one.title.as_str(), one.body.as_str(), one.url.as_str()), ("Neues Dokument", "Rechnung", "/#/dokument/7"));
        let many = documents_message(&[(1, "A"), (2, "B"), (3, "C"), (4, "D"), (5, "E")]).unwrap();
        assert_eq!((many.title.as_str(), many.body.as_str()), ("5 neue Dokumente", "A\nB\nC\nund 2 weitere"));
        // Auch die längste Nachricht passt in die 4 KB der Push-Dienste
        let long = "ß\u{1}".repeat(500);
        let m = Message::new(&long, &long, "/#/".into(), "x");
        assert!(serde_json::to_vec(&m).unwrap().len() < 3900);
    }

    /// Nachgebauter Push-Dienst: merkt sich (Pfad, Header, Inhalt)
    pub(crate) type Seen = Arc<Mutex<Vec<(String, HeaderMap, Vec<u8>)>>>;

    pub(crate) async fn fake() -> (String, Seen) {
        async fn take(State(s): State<Seen>, uri: axum::http::Uri, h: HeaderMap, b: axum::body::Bytes) -> axum::http::StatusCode {
            s.lock().unwrap().push((uri.path().into(), h, b.to_vec()));
            axum::http::StatusCode::from_u16(if uri.path() == "/weg" { 410 } else if uri.path() == "/nein" { 403 } else { 201 }).unwrap()
        }
        let seen: Seen = Default::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().fallback(take).with_state(seen.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (base, seen)
    }

    pub(crate) struct Browser {
        private: agreement::EphemeralPrivateKey,
        public: Vec<u8>,
        auth: [u8; 16],
    }

    pub(crate) async fn browser(st: &AppState, endpoint: String, session: &str, documents: bool) -> Browser {
        let private = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &SystemRandom::new()).unwrap();
        let public = private.compute_public_key().unwrap().as_ref().to_vec();
        let auth: [u8; 16] = rand::random();
        sqlx::query("INSERT INTO push_devices (endpoint, p256dh, auth, name, session_hash, documents, created_at) VALUES (?, ?, ?, 'x', ?, ?, 0)")
            .bind(endpoint)
            .bind(B64.encode(&public))
            .bind(B64.encode(auth))
            .bind(session)
            .bind(documents)
            .execute(&st.pool)
            .await
            .unwrap();
        Browser { private, public, auth }
    }

    impl Browser {
        pub(crate) fn open(self, body: &[u8]) -> serde_json::Value {
            let (salt, rest) = body.split_at(16);
            let (server_key, block) = rest[5..].split_at(65);
            let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, server_key);
            let (key, nonce) =
                agreement::agree_ephemeral(self.private, &peer, |s| message_key(s, &self.public, server_key, &self.auth, salt.try_into().unwrap()))
                    .unwrap()
                    .unwrap();
            let mut block = block.to_vec();
            let plain = key.open_in_place(nonce, aead::Aad::empty(), &mut block).unwrap();
            assert_eq!(plain.last(), Some(&2));
            serde_json::from_slice(&plain[..plain.len() - 1]).unwrap()
        }
    }

    pub(crate) async fn wait_for(seen: &Seen, n: usize) {
        for _ in 0..200 {
            if seen.lock().unwrap().len() >= n {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Es soll auch nicht mehr kommen
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(seen.lock().unwrap().len(), n);
    }

    #[tokio::test]
    async fn delivery() {
        let (st, _rx) = test_state().await;
        let (base, seen) = fake().await;
        let phone = browser(&st, format!("{base}/handy"), "", true).await;
        browser(&st, format!("{base}/weg"), "", true).await;
        browser(&st, format!("{base}/nein"), "", true).await;
        sqlx::query("UPDATE push_devices SET backup = 0 WHERE endpoint LIKE '%handy'").execute(&st.pool).await.unwrap();

        sqlx::query(
            "INSERT INTO documents (id, title, original_filename, mime, size, sha256, created_at, updated_at) VALUES (5, 'V', 'v', 'x', 1, 'v', 0, 0)",
        )
        .execute(&st.pool)
        .await
        .unwrap();
        notify(&st, Kind::Blink(5), Message::new("Kamera Garten", "Neue Aufnahme", "/#/dokument/5".into(), "")).await;
        wait_for(&seen, 3).await;
        let (_, h, body) = seen.lock().unwrap().iter().find(|s| s.0 == "/handy").cloned().unwrap();
        assert_eq!((&h["content-encoding"], &h["ttl"]), (&"aes128gcm".parse().unwrap(), &"86400".parse().unwrap()));
        let m = phone.open(&body);
        assert_eq!((m["title"].as_str(), m["url"].as_str()), (Some("Kamera Garten"), Some("/#/dokument/5")));

        // Ausweis: Signatur passt zum öffentlichen Schlüssel, gilt für diesen Dienst
        let auth = h["authorization"].to_str().unwrap().strip_prefix("vapid t=").unwrap();
        let (jwt, key) = auth.split_once(", k=").unwrap();
        assert_eq!(key, public_key(&st).await.unwrap());
        let (unsigned, sig) = jwt.rsplit_once('.').unwrap();
        ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, B64.decode(key).unwrap())
            .verify(unsigned.as_bytes(), &B64.decode(sig).unwrap())
            .unwrap();
        let claims: serde_json::Value = serde_json::from_slice(&B64.decode(unsigned.split_once('.').unwrap().1).unwrap()).unwrap();
        assert_eq!(claims["aud"], base);

        // Beendete Geräte verschwinden, Fehler werden vermerkt
        let rows: Vec<(String, Option<String>)> =
            sqlx::query_as("SELECT endpoint, last_error FROM push_devices ORDER BY id").fetch_all(&st.pool).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].1, None);
        assert!(rows[1].1.as_deref().unwrap().contains("403"));

        // Sicherungen hat das Handy abgeschaltet
        seen.lock().unwrap().clear();
        notify(&st, Kind::Backup, Message::new("Sicherung", "x", "/#/".into(), "")).await;
        wait_for(&seen, 1).await;
        assert_eq!(seen.lock().unwrap()[0].0, "/nein");
        cleanup_test_state(&st);
    }

    #[tokio::test]
    async fn new_documents() {
        let (st, _rx) = test_state().await;
        let (base, seen) = fake().await;
        browser(&st, format!("{base}/pc"), "pc", true).await;
        let phone = browser(&st, format!("{base}/handy"), "handy", true).await;
        browser(&st, format!("{base}/aus"), "aus", false).await;
        let add = |id: i64, status: &'static str, parent: Option<i64>| {
            let pool = st.pool.clone();
            async move {
                sqlx::query(
                    "INSERT INTO documents (id, title, original_filename, mime, size, sha256, created_at, updated_at, extract_status, parent_id) \
                     VALUES (?1, 'Dok ' || ?1, 'f', 'x', 1, 'x' || ?1, 0, 0, ?2, ?3)",
                )
                .bind(id)
                .bind(status)
                .bind(parent)
                .execute(&pool)
                .await
                .unwrap();
            }
        };
        add(1, "processing", None).await;
        add(2, "done", Some(1)).await;
        st.push.add(1, Some("pc".into()));
        st.push.add(2, Some("pc".into()));

        // Noch zu frisch bzw. noch in Arbeit
        flush(&st, QUIET).await.unwrap();
        flush(&st, Duration::ZERO).await.unwrap();
        wait_for(&seen, 0).await;

        // Fertig: nur das Handy, nicht der PC, der es hochgeladen hat; ohne Anhang
        sqlx::query("UPDATE documents SET extract_status = 'done', title = 'Rechnung' WHERE id = 1").execute(&st.pool).await.unwrap();
        flush(&st, Duration::ZERO).await.unwrap();
        flush(&st, Duration::ZERO).await.unwrap();
        wait_for(&seen, 1).await;
        let (path, _, body) = seen.lock().unwrap()[0].clone();
        assert_eq!(path, "/handy");
        assert_eq!(phone.open(&body)["body"], "Rechnung");
        cleanup_test_state(&st);
    }

    /// Nur die auf dem Gerät gewählten Sammlungen samt Untersammlungen
    #[tokio::test]
    async fn chosen_collections() {
        let (st, _rx) = test_state().await;
        let (base, seen) = fake().await;
        for sql in [
            "INSERT INTO collections (id, name, parent_id, created_at) VALUES (1, 'Finanzen', NULL, 0), (2, 'Rechnungen', 1, 0), (3, 'Fotos', NULL, 0)",
            "INSERT INTO documents (id, title, original_filename, mime, size, sha256, created_at, updated_at, extract_status) VALUES \
             (1, 'Strom', 's', 'x', 1, 'a', 0, 0, 'done'), (2, 'Urlaub', 'u', 'x', 1, 'b', 0, 0, 'done'), (3, 'Scan', 'c', 'x', 1, 'c', 0, 0, 'done')",
            "INSERT INTO document_collections (document_id, collection_id) VALUES (1, 2), (2, 3)",
        ] {
            sqlx::query(sql).execute(&st.pool).await.unwrap();
        }
        let mut browsers = HashMap::new();
        for (name, only) in [("alle", None), ("finanzen", Some("[1]")), ("eingang", Some("[0]")), ("fotos", Some("[3,0]")), ("nichts", Some("[]")), ("weg", Some("[99]"))] {
            let b = browser(&st, format!("{base}/g-{name}"), name, true).await;
            sqlx::query("UPDATE push_devices SET documents_in = ? WHERE session_hash = ?").bind(only).bind(name).execute(&st.pool).await.unwrap();
            browsers.insert(format!("/g-{name}"), b);
        }
        for id in 1..=3 {
            st.push.add(id, None);
        }
        flush(&st, Duration::ZERO).await.unwrap();
        wait_for(&seen, 4).await;
        let mut got: Vec<(String, String)> = seen
            .lock()
            .unwrap()
            .drain(..)
            .map(|(path, _, body)| {
                let m = browsers.remove(&path).unwrap().open(&body);
                (path, m["body"].as_str().unwrap().to_string())
            })
            .collect();
        got.sort();
        let want = [("/g-alle", "Strom\nUrlaub\nScan"), ("/g-eingang", "Scan"), ("/g-finanzen", "Strom"), ("/g-fotos", "Urlaub\nScan")];
        assert_eq!(got, want.map(|(p, b)| (p.to_string(), b.to_string())));
        cleanup_test_state(&st);
    }

    /// Jeder bekommt nur gemeldet, was er sehen darf
    #[tokio::test]
    async fn respects_rights() {
        let (st, _rx) = test_state().await;
        let (base, seen) = fake().await;
        for sql in [
            "INSERT INTO collections (id, name, created_at) VALUES (1, 'Hof', 0), (2, 'Privat', 0)",
            "INSERT INTO users (id, name, password_hash, admin, active, scoped, created_at) VALUES \
             (1, 'Ben', '', 0, 1, 1, 0), (2, 'Eva', '', 0, 1, 0, 0), (3, 'Gast', '', 0, 0, 0, 0), (4, 'Chef', '', 1, 1, 1, 0)",
            "INSERT INTO user_collections (user_id, collection_id, can_write) VALUES (1, 1, 0)",
            "INSERT INTO documents (id, title, original_filename, mime, size, sha256, created_at, updated_at, extract_status) VALUES \
             (1, 'Futter', 'f', 'x', 1, 'a', 0, 0, 'done'), (2, 'Testament', 't', 'x', 1, 'b', 0, 0, 'done')",
            "INSERT INTO document_collections (document_id, collection_id) VALUES (1, 1), (2, 2)",
        ] {
            sqlx::query(sql).execute(&st.pool).await.unwrap();
        }
        let mut ben = None;
        for (id, name) in [(1, "ben"), (2, "eva"), (3, "gast"), (4, "chef")] {
            let b = browser(&st, format!("{base}/{name}"), name, true).await;
            sqlx::query("UPDATE push_devices SET user_id = ? WHERE session_hash = ?").bind(id).bind(name).execute(&st.pool).await.unwrap();
            if id == 1 {
                ben = Some(b);
            }
        }
        let paths = || {
            let mut v: Vec<String> = seen.lock().unwrap().drain(..).map(|s| s.0).collect();
            v.sort();
            v
        };
        st.push.add(1, None);
        st.push.add(2, None);
        flush(&st, Duration::ZERO).await.unwrap();
        wait_for(&seen, 3).await;
        let body = seen.lock().unwrap().iter().find(|s| s.0 == "/ben").unwrap().2.clone();
        let m = ben.unwrap().open(&body);
        assert_eq!((m["title"].as_str(), m["body"].as_str()), (Some("Neues Dokument"), Some("Futter")));
        assert_eq!(paths(), ["/ben", "/chef", "/eva"]);

        notify(&st, Kind::Blink(2), Message::new("Kamera", "x", "/#/".into(), "")).await;
        wait_for(&seen, 2).await;
        assert_eq!(paths(), ["/chef", "/eva"]);
        notify(&st, Kind::Backup, Message::new("Sicherung", "x", "/#/".into(), "")).await;
        wait_for(&seen, 1).await;
        assert_eq!(paths(), ["/chef"]);
        // Mit dem Benutzer verschwinden seine Geräte
        sqlx::query("DELETE FROM users WHERE id = 2").execute(&st.pool).await.unwrap();
        assert_eq!(devices(&st).await.unwrap().len(), 3);
        cleanup_test_state(&st);
    }
}
