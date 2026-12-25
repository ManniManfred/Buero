// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Blink-Kameras: Aufnahmen auf Zuruf (z. B. vom Handy) als Video in einer
//! Sammlung ablegen.
//!
//! Blink sperrt Anmeldungen von Rechenzentrums-Adressen, deshalb spricht nicht
//! Büro mit Blink, sondern ein Helfer im Heimnetz (blinki auf einem Raspberry
//! Pi). Der Helfer fragt hier nach Aufträgen (lange Abfrage), nimmt die
//! Live-Ansicht auf und lädt den rohen MPEG-TS-Strom hoch. Büro wandelt ihn mit
//! ffmpeg in MP4 um und legt ihn ab. Die Warteschlange liegt nur im Speicher:
//! Ein Auftrag, den der Helfer nicht bald abholt, verfällt.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use tokio::io::AsyncReadExt;

use shared::BlinkCamera;

use crate::push::Message;
use crate::state::AppState;
use crate::util::now;

/// Grenzen für die Länge einer Aufnahme (Sekunden)
pub const MIN_SECS: i64 = 3;
pub const MAX_SECS: i64 = 120;

/// So lange (Sekunden) gilt der Helfer nach seiner letzten Meldung als verbunden
pub const HELPER_TIMEOUT: i64 = 90;

/// Fehlermeldung, wenn kein Helfer verbunden ist
pub const NO_HELPER: &str = "Kamera-Helfer ist nicht verbunden (Einstellungen → Kameras)";

/// So lange wartet ein Auftrag auf den Helfer
const QUEUE_TTL: Duration = Duration::from_secs(120);

/// Auftrag für den Helfer
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Job {
    pub id: u64,
    /// Kameraname, wie ihn der Helfer gemeldet hat
    pub camera: String,
    pub seconds: i64,
}

struct Entry {
    job: Job,
    collection: Option<i64>,
    /// Unix-Zeit, ab der aufgenommen wird (beim Abholen gesetzt)
    started: i64,
    at: Instant,
}

static NEXT: AtomicU64 = AtomicU64::new(1);
/// Wartet auf den Helfer
static QUEUE: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());
/// Vom Helfer abgeholt, Video steht noch aus
static RUNNING: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
static NOTIFY: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);

/// Abgelaufene Aufträge entfernen
fn prune() {
    QUEUE.lock().unwrap().retain(|e| e.at.elapsed() < QUEUE_TTL);
    RUNNING.lock().unwrap().retain(|e| e.at.elapsed() < Duration::from_secs(e.job.seconds as u64 + 300));
}

/// Kameras, die gerade aufnehmen oder auf den Helfer warten (Name)
pub fn recording() -> Vec<String> {
    prune();
    let mut names: Vec<String> = QUEUE.lock().unwrap().iter().map(|e| e.job.camera.clone()).collect();
    names.extend(RUNNING.lock().unwrap().iter().map(|e| e.job.camera.clone()));
    names.sort();
    names.dedup();
    names
}

fn push(camera: String, seconds: i64, collection: Option<i64>) -> u64 {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    QUEUE.lock().unwrap().push_back(Entry { job: Job { id, camera, seconds }, collection, started: 0, at: Instant::now() });
    NOTIFY.notify_waiters();
    id
}

/// Wartende Aufträge an den Helfer geben (merkt sie als laufend)
fn drain() -> Vec<Job> {
    prune();
    let taken: Vec<Entry> = QUEUE.lock().unwrap().drain(..).collect();
    let mut running = RUNNING.lock().unwrap();
    taken
        .into_iter()
        .map(|mut e| {
            e.started = now();
            e.at = Instant::now();
            let job = e.job.clone();
            running.push(e);
            job
        })
        .collect()
}

/// Auf Aufträge warten (höchstens `wait`)
pub async fn take_jobs(wait: Duration) -> Vec<Job> {
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let notified = NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let jobs = drain();
        if !jobs.is_empty() {
            return jobs;
        }
        if tokio::time::timeout_at(deadline, notified).await.is_err() {
            return Vec::new();
        }
    }
}

/// Laufenden Auftrag beenden und zurückgeben
fn finish(id: u64) -> Option<Entry> {
    let mut running = RUNNING.lock().unwrap();
    let pos = running.iter().position(|e| e.job.id == id)?;
    Some(running.remove(pos))
}

/// Fehler merken (wird in den Einstellungen angezeigt)
pub async fn set_error(st: &AppState, e: Option<String>) {
    let _ = sqlx::query("UPDATE blink_settings SET last_error = ? WHERE id = 1").bind(e).execute(&st.pool).await;
}

/// Hat sich der Helfer kürzlich gemeldet?
pub fn is_online(seen_at: Option<i64>) -> bool {
    seen_at.is_some_and(|t| now() - t < HELPER_TIMEOUT)
}

/// Aufnahme anfordern: Kamera(s) zum Namen (leer = Standard aus den
/// Einstellungen), Länge in Sekunden (None = Einstellung). Gibt die Namen der
/// angeforderten Kameras zurück. Fehler mit [`NO_HELPER`], wenn kein Helfer da ist.
pub async fn request(st: &AppState, camera: &str, seconds: Option<i64>) -> Result<Vec<String>> {
    let (default_cam, duration, collection, cams, seen): (String, i64, Option<i64>, String, Option<i64>) = sqlx::query_as(
        "SELECT camera, duration_secs, collection_id, helper_cameras, helper_seen_at FROM blink_settings WHERE id = 1",
    )
    .fetch_one(&st.pool)
    .await?;
    if !is_online(seen) {
        bail!(NO_HELPER);
    }
    let cams: Vec<BlinkCamera> = serde_json::from_str(&cams).unwrap_or_default();
    let secs = seconds.unwrap_or(duration).clamp(MIN_SECS, MAX_SECS);
    let name = if camera.trim().is_empty() { default_cam } else { camera.to_string() };
    let picked = pick(&cams, &name)?;
    if picked.is_empty() {
        bail!("Der Kamera-Helfer hat keine Kameras gemeldet");
    }
    let busy = recording();
    let mut names = Vec::new();
    for cam in picked {
        if busy.contains(&cam.name) {
            tracing::info!("Blink: {} nimmt schon auf – Auslöser ignoriert", cam.name);
            continue;
        }
        push(cam.name.clone(), secs, collection);
        names.push(cam.name);
    }
    Ok(names)
}

/// Meldung des Helfers speichern (Version, Kameraliste)
pub async fn helper_seen(st: &AppState, version: Option<String>, cameras: Option<Vec<BlinkCamera>>) -> Result<()> {
    let version: Option<String> = version.map(|v| v.chars().take(60).collect());
    match cameras {
        Some(c) => {
            sqlx::query("UPDATE blink_settings SET helper_seen_at = ?, helper_version = ?, helper_cameras = ? WHERE id = 1")
                .bind(now())
                .bind(version)
                .bind(serde_json::to_string(&c)?)
                .execute(&st.pool)
                .await?
        }
        None => {
            sqlx::query("UPDATE blink_settings SET helper_seen_at = ?, helper_version = COALESCE(?, helper_version) WHERE id = 1")
                .bind(now())
                .bind(version)
                .execute(&st.pool)
                .await?
        }
    };
    Ok(())
}

/// Der Helfer meldet einen Fehler zu einem Auftrag (oder allgemein)
pub async fn helper_error(st: &AppState, job: Option<u64>, message: &str) {
    let msg: String = message.trim().chars().take(500).collect();
    let text = match job.and_then(finish) {
        Some(e) => format!("{}: {msg}", e.job.camera),
        None => msg,
    };
    tracing::warn!("Blink-Helfer meldet: {text}");
    set_error(st, Some(text)).await;
}

/// Hochgeladenen MPEG-TS-Strom eines Auftrags umwandeln und ablegen.
/// Die Datei `ts` wird danach gelöscht.
pub async fn upload(st: &AppState, job: u64, ts: &std::path::Path) -> Result<i64> {
    let res = upload_inner(st, job, ts).await;
    let _ = tokio::fs::remove_file(ts).await;
    match &res {
        Ok(_) => set_error(st, None).await,
        Err(e) => {
            tracing::warn!("Blink-Aufnahme: {e:#}");
            set_error(st, Some(format!("{e:#}"))).await;
        }
    }
    res
}

async fn upload_inner(st: &AppState, job: u64, ts: &std::path::Path) -> Result<i64> {
    let e = finish(job).context("Auftrag unbekannt oder abgelaufen")?;
    let camera = e.job.camera.clone();
    let task = crate::tasks::start("blink", format!("Kamera {camera}"), "In MP4 umwandeln", None);
    if !ffmpeg_available() {
        bail!("ffmpeg fehlt auf dem Server – Video kann nicht umgewandelt werden");
    }
    let out = st.storage.tmp_dir().join(format!("blink-{:016x}.mp4", rand::random::<u64>()));
    let res = async {
        remux(ts, &out, e.job.seconds).await.with_context(|| camera.clone())?;
        task.phase("Ablegen");
        store(st, &camera, &out, e.started, e.collection).await
    }
    .await;
    let _ = tokio::fs::remove_file(&out).await;
    let id = res?;
    tracing::info!("Blink: Aufnahme von {camera} als Dokument {id} abgelegt");
    let (_, time) = local_date_time(e.started);
    let msg = Message::new(&format!("Kamera {camera}"), &format!("Neue Aufnahme von {} Uhr", &time[..5]), format!("/#/dokument/{id}"), "");
    crate::push::notify(st, crate::push::Kind::Blink(id), msg).await;
    Ok(id)
}

/// MPEG-TS in MP4 umpacken (Video unverändert, Ton als AAC), höchstens `secs` Sekunden
async fn remux(ts: &std::path::Path, out: &std::path::Path, secs: i64) -> Result<()> {
    let mut child = tokio::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-analyzeduration", "10M", "-probesize", "10M", "-f", "mpegts", "-i"])
        .arg(ts)
        .args(["-t", &secs.to_string(), "-map", "0:v", "-map", "0:a?", "-c:v", "copy", "-c:a", "aac", "-movflags", "+faststart", "-f", "mp4"])
        .arg(out)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("ffmpeg konnte nicht gestartet werden")?;
    let mut stderr = child.stderr.take().context("ffmpeg ohne Fehlerausgabe")?;
    let mut errors = String::new();
    let status = tokio::time::timeout(Duration::from_secs(120), async {
        let _ = stderr.read_to_string(&mut errors).await;
        child.wait().await
    })
    .await
    .map_err(|_| anyhow!("Zeitüberschreitung beim Umwandeln"))??;
    let size = tokio::fs::metadata(out).await.map(|m| m.len()).unwrap_or(0);
    if status.success() && size > 1000 {
        return Ok(());
    }
    let tail: Vec<&str> = errors.lines().rev().take(3).collect();
    bail!("Video konnte nicht umgewandelt werden{}", if tail.is_empty() { String::new() } else { format!(": {}", tail.join(" | ")) })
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

/// Video als Dokument ablegen
async fn store(st: &AppState, camera: &str, path: &std::path::Path, started: i64, collection: Option<i64>) -> Result<i64> {
    let file = tokio::fs::File::open(path).await?;
    let staged = st.storage.stage(Box::pin(tokio_util::io::ReaderStream::new(file)), st.config.max_upload_bytes).await?;
    let (date, time) = local_date_time(started);
    let safe: String = camera.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c }).collect();
    let (y, m, d) = (&date[0..4], &date[5..7], &date[8..10]);
    let form = crate::api::documents::UploadForm {
        uploads: vec![crate::api::documents::Upload {
            staged,
            filename: format!("{} {date} {}.mp4", safe.trim(), time.replace(':', "-")),
            mime: "video/mp4".into(),
        }],
        collections: collection.into_iter().collect(),
        title: Some(format!("{} – {d}.{m}.{y} {time}", camera)),
        date: Some(date.clone()),
        always_new: true,
        silent: true,
        ..Default::default()
    };
    let res = crate::history::act_as("Kamera", crate::api::documents::store_uploads(st, form)).await.map_err(|e| anyhow!(e.message))?;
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
    fn pick_cameras() {
        let cam = |name: &str| BlinkCamera { name: name.into(), ..Default::default() };
        let cams = vec![cam("Garten"), cam("Flur Mini")];
        assert_eq!(pick(&cams, "").unwrap().len(), 2);
        assert_eq!(pick(&cams, "alle").unwrap().len(), 2);
        assert_eq!(pick(&cams, "garten").unwrap()[0].name, "Garten");
        assert_eq!(pick(&cams, "mini").unwrap()[0].name, "Flur Mini");
        assert!(pick(&cams, "Keller").is_err());
    }

    #[tokio::test]
    async fn queue() {
        // Nichts da: Abfrage endet nach der Wartezeit leer
        assert!(take_jobs(Duration::from_millis(50)).await.is_empty());
        // Auftrag während des Wartens: wird sofort ausgeliefert
        let waiter = tokio::spawn(take_jobs(Duration::from_secs(10)));
        tokio::time::sleep(Duration::from_millis(50)).await;
        let id = push("Garten".into(), 10, Some(3));
        let jobs = tokio::time::timeout(Duration::from_secs(2), waiter).await.unwrap().unwrap();
        assert_eq!(jobs, vec![Job { id, camera: "Garten".into(), seconds: 10 }]);
        assert_eq!(recording(), vec!["Garten".to_string()]);
        let e = finish(id).unwrap();
        assert_eq!(e.collection, Some(3));
        assert!(e.started > 0);
        assert!(finish(id).is_none());
        assert!(recording().is_empty());
    }

    #[tokio::test]
    async fn remux_writes_mp4() {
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
        let out = dir.join("out.mp4");
        remux(&src, &out, 3).await.unwrap();
        let probe = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"])
            .arg(&out)
            .output()
            .unwrap();
        let dur: f64 = String::from_utf8_lossy(&probe.stdout).trim().parse().unwrap();
        assert!((2.5..3.6).contains(&dur), "{dur}");
        // Kaputte Eingabe: verständlicher Fehler
        std::fs::write(&src, b"kein video").unwrap();
        assert!(remux(&src, &out, 3).await.is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
