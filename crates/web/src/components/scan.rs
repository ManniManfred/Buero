// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Dokumente mit der Kamera scannen (Handy oder Webcam): Seiten aufnehmen,
//! Ränder automatisch erkennen und von Hand nachziehen, perspektivisch
//! entzerren, aufhellen und alles als eine PDF hochladen. Die Texterkennung
//! übernimmt danach wie bei jedem anderen Scan der Server.
//!
//! Im Desktop-Client liest der Server die Seiten schon während des Scannens und
//! schlägt vor, wo ein neues Schreiben beginnt; gespeichert wird dann je Schreiben
//! eine PDF. Von Hand Geändertes überschreibt ein späterer Vorschlag nie.

use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

use serde::{Deserialize, Serialize};
use shared::{ScanPage, SplitPage};

use crate::components::scan_store;
use crate::components::upload::{ask_same_name, finish, pick_files, push_item, upload_dated};
use crate::icons::Icon;
use crate::state::{ctx, Ctx};

const VIDEO_ID: &str = "scan-video";
/// Merkt sich „Beidseitig“ (Desktop-Client, Scanner mit Einzug)
const KEY_DUPLEX: &str = "buero.scan.duplex";
/// Merkt sich die Auflösung (Desktop-Client, Scanner mit Einzug)
const KEY_DPI: &str = "buero.scan.dpi";
const DPI: u32 = 300;
/// Auflösungen zur Auswahl
const DPIS: [(u32, &str); 5] = [
    (150, "150 dpi (klein)"),
    (200, "200 dpi"),
    (300, "300 dpi (Standard)"),
    (400, "400 dpi"),
    (600, "600 dpi (langsam)"),
];

/// Gemerkte Auflösung, sonst der Standard
fn dpi_from(stored: Option<&str>) -> u32 {
    stored.and_then(|s| s.parse().ok()).filter(|d| DPIS.iter().any(|(v, _)| v == d)).unwrap_or(DPI)
}

/// So lang (Pixel) wird eine fertige Seite höchstens. Vom Scanner bleibt die gewählte
/// Auflösung erhalten, auch bei 14 Zoll langem Papier; Fotos gewinnen über A4 mit 210 dpi nichts.
fn max_len(dpi: u32) -> u32 {
    (dpi * 14).max(2480)
}

/// Antwort des Desktop-Clients auf `scan_acquire`; die Seiten liefert `scan_next`
#[derive(Deserialize)]
struct Scanned {
    blank: u32,
    warning: Option<String>,
}

/// Gescannte Seite vom Desktop-Client holen. Der Scanner liefert rund 26 MB je
/// Seite, als JPEG bleibt davon wenig: Bei vielen Seiten reicht sonst der Speicher nicht.
async fn fetch_page(name: &str) -> Result<web_sys::Blob, String> {
    use crate::components::settings::sleep_ms;
    let get = || crate::api::invoke_js("scan_page", serde_json::json!({ "name": name }));
    // Das Blatt ist schon durch den Scanner: nicht beim ersten Fehler aufgeben
    let data = match get().await {
        Ok(d) => d,
        Err(_) => {
            sleep_ms(500).await;
            get().await?
        }
    };
    let raw = web_sys::Blob::new_with_buffer_source_sequence(&js_sys::Array::of1(&data))
        .map_err(|_| "Unerwartete Antwort vom Scanner.".to_string())?;
    drop(data);
    for wait in [500, 0] {
        if let Some(jpeg) = call(scan_shrink(&raw, 8192, 0.95)).await.ok().and_then(|j| j.dyn_into().ok()) {
            return Ok(jpeg);
        }
        sleep_ms(wait).await;
    }
    // Lieber groß als gar nicht
    Ok(raw)
}

/// Abgeholte Seite beim Desktop-Client löschen
async fn drop_page(name: &str) {
    let _ = crate::api::invoke_js("scan_drop", serde_json::json!({ "names": [name] })).await;
}

#[wasm_bindgen(inline_js = r#"
let stream = null;
let generation = 0;

export function scan_camera_stop() {
  generation++;
  if (stream) {
    stream.getTracks().forEach((t) => t.stop());
    stream = null;
  }
  const v = document.getElementById("scan-video");
  if (v) v.srcObject = null;
}

// Startet die Rückkamera im <video>; false, wenn inzwischen wieder gestoppt wurde
export async function scan_camera_start(videoId) {
  scan_camera_stop();
  const mine = generation;
  if (!(navigator.mediaDevices && navigator.mediaDevices.getUserMedia)) {
    throw new Error(window.isSecureContext
      ? "Dieser Browser erlaubt keinen Zugriff auf die Kamera."
      : "Die Kamera lässt sich nur über eine sichere Verbindung (HTTPS) nutzen.");
  }
  let s;
  try {
    s = await navigator.mediaDevices.getUserMedia({
      audio: false,
      video: { facingMode: { ideal: "environment" }, width: { ideal: 3840 }, height: { ideal: 2160 } },
    });
  } catch (e) {
    const n = e && e.name;
    if (n === "NotAllowedError" || n === "SecurityError") throw new Error("Der Zugriff auf die Kamera wurde nicht erlaubt.");
    if (n === "NotFoundError" || n === "OverconstrainedError") throw new Error("Keine Kamera gefunden.");
    if (n === "NotReadableError") throw new Error("Die Kamera wird gerade von einer anderen App benutzt.");
    throw new Error("Kamera nicht verfügbar: " + ((e && e.message) || e));
  }
  if (mine !== generation) { s.getTracks().forEach((t) => t.stop()); return false; }
  stream = s;
  const v = document.getElementById(videoId);
  if (!v) { scan_camera_stop(); return false; }
  v.muted = true;
  v.srcObject = s;
  try { await v.play(); } catch (e) {}
  if (!v.videoWidth) await new Promise((r) => { v.onloadedmetadata = r; setTimeout(r, 3000); });
  return mine === generation;
}

// Aktuelles Kamerabild als JPEG
export function scan_grab(videoId) {
  const v = document.getElementById(videoId);
  if (!v || !v.videoWidth) return Promise.reject(new Error("Die Kamera ist noch nicht bereit."));
  const c = document.createElement("canvas");
  c.width = v.videoWidth; c.height = v.videoHeight;
  c.getContext("2d").drawImage(v, 0, 0);
  return toBlob(c, 0.92);
}

function toBlob(canvas, quality) {
  return new Promise((res, rej) => canvas.toBlob(
    (b) => b ? res(b) : rej(new Error("Bild konnte nicht erzeugt werden.")), "image/jpeg", quality));
}

function loadImage(src) {
  return new Promise((res, rej) => {
    const i = new Image();
    i.onload = () => res(i);
    i.onerror = () => rej(new Error("Das Bild lässt sich nicht lesen."));
    i.src = src;
  });
}

// Foto aufrecht und höchstens max Pixel lang als JPEG-Datei
export async function scan_shrink(blob, max, quality) {
  const url = URL.createObjectURL(blob);
  try {
    const i = await loadImage(url);
    const k = Math.min(1, max / Math.max(i.naturalWidth, i.naturalHeight));
    const c = document.createElement("canvas");
    c.width = Math.max(1, Math.round(i.naturalWidth * k));
    c.height = Math.max(1, Math.round(i.naturalHeight * k));
    const x = c.getContext("2d");
    x.fillStyle = "white";
    x.fillRect(0, 0, c.width, c.height);
    x.drawImage(i, 0, 0, c.width, c.height);
    return new File([await toBlob(c, quality)], "foto.jpg", { type: "image/jpeg" });
  } finally {
    URL.revokeObjectURL(url);
  }
}

// Bild übernehmen: [url, breite, höhe, 8 Eckkoordinaten (oben links, oben rechts, unten rechts, unten links)]
export async function scan_prepare(blob) {
  const url = URL.createObjectURL(blob);
  let img;
  try { img = await loadImage(url); } catch (e) { URL.revokeObjectURL(url); throw e; }
  const w = img.naturalWidth, h = img.naturalHeight;
  return [url, w, h, ...detect(img, w, h)];
}

// Sucht das Blatt: größte helle, wenig farbige Fläche (Otsu-Schwelle) und deren äußerste Punkte
function detect(img, w, h) {
  const full = [0, 0, w, 0, w, h, 0, h];
  try {
    const k = 220 / Math.max(w, h);
    const dw = Math.max(2, Math.round(w * k)), dh = Math.max(2, Math.round(h * k));
    const c = document.createElement("canvas");
    c.width = dw; c.height = dh;
    const x = c.getContext("2d", { willReadFrequently: true });
    x.drawImage(img, 0, 0, dw, dh);
    const d = x.getImageData(0, 0, dw, dh).data;
    const n = dw * dh;
    const val = new Uint8Array(n);
    const hist = new Float64Array(256);
    for (let i = 0, j = 0; i < n; i++, j += 4) {
      const r = d[j], g = d[j + 1], b = d[j + 2];
      const v = Math.max(0, Math.min(255, (r + g + b) / 3 - (Math.max(r, g, b) - Math.min(r, g, b)) * 0.8)) | 0;
      val[i] = v; hist[v]++;
    }
    let sum = 0;
    for (let i = 0; i < 256; i++) sum += i * hist[i];
    let sumB = 0, wB = 0, best = -1, t = 0, diff = 0;
    for (let i = 0; i < 256; i++) {
      wB += hist[i];
      if (!wB) continue;
      const wF = n - wB;
      if (!wF) break;
      sumB += i * hist[i];
      const mB = sumB / wB, mF = (sum - sumB) / wF;
      const between = wB * wF * (mB - mF) * (mB - mF);
      if (between > best) { best = between; t = i; diff = mF - mB; }
    }
    if (diff < 25) return full;
    const seen = new Uint8Array(n);
    const stack = new Int32Array(n);
    let bestSize = 0, q = null;
    for (let s = 0; s < n; s++) {
      if (seen[s] || val[s] <= t) continue;
      let top = 0, size = 0;
      let tl = Infinity, br = -Infinity, tr = -Infinity, bl = Infinity, ptl = 0, pbr = 0, ptr = 0, pbl = 0;
      stack[top++] = s; seen[s] = 1;
      while (top) {
        const p = stack[--top];
        size++;
        const px = p % dw, py = (p / dw) | 0;
        const a = px + py, b = px - py;
        if (a < tl) { tl = a; ptl = p; }
        if (a > br) { br = a; pbr = p; }
        if (b > tr) { tr = b; ptr = p; }
        if (b < bl) { bl = b; pbl = p; }
        const nb = [px > 0 ? p - 1 : -1, px < dw - 1 ? p + 1 : -1, py > 0 ? p - dw : -1, py < dh - 1 ? p + dw : -1];
        for (const o of nb) {
          if (o >= 0 && !seen[o] && val[o] > t) { seen[o] = 1; stack[top++] = o; }
        }
      }
      if (size > bestSize) { bestSize = size; q = [ptl, ptr, pbr, pbl]; }
    }
    if (!q || bestSize < 0.1 * n) return full;
    // Ecken leicht nach innen setzen, damit kein Streifen vom Hintergrund bleibt
    const off = [[-1, -1], [1, -1], [1, 1], [-1, 1]];
    const out = [];
    q.forEach((p, i) => {
      const px = (p % dw) + 0.5 + off[i][0] * -0.6, py = ((p / dw) | 0) + 0.5 + off[i][1] * -0.6;
      out.push(Math.max(0, Math.min(w, px / k)), Math.max(0, Math.min(h, py / k)));
    });
    let area = 0;
    for (let i = 0; i < 4; i++) {
      const j = (i + 1) % 4;
      area += out[2 * i] * out[2 * j + 1] - out[2 * j] * out[2 * i + 1];
    }
    if (Math.abs(area) / 2 < 0.1 * w * h) return full;
    return out;
  } catch (e) {
    return full;
  }
}

// Homographie Einheitsquadrat -> Viereck (Heckbert)
function homography(q) {
  const [x0, y0, x1, y1, x2, y2, x3, y3] = q;
  const dx1 = x1 - x2, dx2 = x3 - x2, dx3 = x0 - x1 + x2 - x3;
  const dy1 = y1 - y2, dy2 = y3 - y2, dy3 = y0 - y1 + y2 - y3;
  let g = 0, h = 0;
  const den = dx1 * dy2 - dx2 * dy1;
  if (Math.abs(den) > 1e-9) {
    g = (dx3 * dy2 - dx2 * dy3) / den;
    h = (dx1 * dy3 - dx3 * dy1) / den;
  }
  return [x1 - x0 + g * x1, x3 - x0 + h * x3, x0, y1 - y0 + g * y1, y3 - y0 + h * y3, y0, g, h];
}

const dist = (ax, ay, bx, by) => Math.hypot(ax - bx, ay - by);

// Hintergrund (Papierhelligkeit) blockweise schätzen: 90-%-Wert der Helligkeit
function background(lum, w, h) {
  const B = Math.max(8, Math.round(Math.max(w, h) / 48));
  const bw = Math.ceil(w / B), bh = Math.ceil(h / B);
  const hist = new Uint32Array(bw * bh * 32);
  for (let y = 0; y < h; y++) {
    const row = ((y / B) | 0) * bw;
    for (let x = 0; x < w; x++) {
      hist[(row + ((x / B) | 0)) * 32 + (lum[y * w + x] >> 3)]++;
    }
  }
  let bg = new Float32Array(bw * bh);
  for (let i = 0; i < bw * bh; i++) {
    let total = 0;
    for (let k = 0; k < 32; k++) total += hist[i * 32 + k];
    let acc = 0, v = 255;
    for (let k = 0; k < 32; k++) {
      acc += hist[i * 32 + k];
      if (acc >= total * 0.9) { v = k * 8 + 4; break; }
    }
    bg[i] = v;
  }
  // glätten
  const sm = new Float32Array(bw * bh);
  for (let y = 0; y < bh; y++) for (let x = 0; x < bw; x++) {
    let s = 0, c = 0;
    for (let yy = Math.max(0, y - 1); yy <= Math.min(bh - 1, y + 1); yy++)
      for (let xx = Math.max(0, x - 1); xx <= Math.min(bw - 1, x + 1); xx++) { s += bg[yy * bw + xx]; c++; }
    sm[y * bw + x] = s / c;
  }
  bg = sm;
  return (x, y) => {
    let fx = (x + 0.5) / B - 0.5, fy = (y + 0.5) / B - 0.5;
    fx = Math.max(0, Math.min(bw - 1, fx)); fy = Math.max(0, Math.min(bh - 1, fy));
    const x0 = fx | 0, y0 = fy | 0, x1 = Math.min(x0 + 1, bw - 1), y1 = Math.min(y0 + 1, bh - 1);
    const ax = fx - x0, ay = fy - y0;
    const top = bg[y0 * bw + x0] * (1 - ax) + bg[y0 * bw + x1] * ax;
    const bot = bg[y1 * bw + x0] * (1 - ax) + bg[y1 * bw + x1] * ax;
    return Math.max(48, top * (1 - ay) + bot * ay);
  };
}

function enhance(img, w, h, mode) {
  if (mode === "original") return;
  const d = img.data, n = w * h;
  const lum = new Uint8Array(n);
  for (let i = 0, j = 0; i < n; i++, j += 4) lum[i] = (d[j] * 299 + d[j + 1] * 587 + d[j + 2] * 114) / 1000;
  if (mode === "grau") {
    for (let i = 0, j = 0; i < n; i++, j += 4) d[j] = d[j + 1] = d[j + 2] = lum[i];
    return;
  }
  const bg = background(lum, w, h);
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) {
    const i = y * w + x, j = i * 4, f = 255 / bg(x, y);
    if (mode === "farbe") {
      for (let k = 0; k < 3; k++) d[j + k] = (d[j + k] * f - 25) * 255 / 215;
    } else {
      // Dokument: Papier weiß, Schrift kräftig
      const v = (lum[i] * f - 80) * 255 / 150;
      d[j] = d[j + 1] = d[j + 2] = v;
    }
  }
}

// Seite entzerren, aufbereiten, drehen: [url, breite, höhe]
export async function scan_render(url, corners, rot, mode, max) {
  const img = await loadImage(url);
  let W = img.naturalWidth, H = img.naturalHeight;
  let q = Array.from(corners);
  const lim = Math.max(4096, max) / Math.max(W, H);
  if (lim < 1) { W = Math.round(W * lim); H = Math.round(H * lim); q = q.map((v) => v * lim); }
  const sc = document.createElement("canvas");
  sc.width = W; sc.height = H;
  const sx = sc.getContext("2d", { willReadFrequently: true });
  sx.drawImage(img, 0, 0, W, H);
  const sd = sx.getImageData(0, 0, W, H).data;
  sc.width = sc.height = 0;

  let ow = Math.max(dist(q[0], q[1], q[2], q[3]), dist(q[6], q[7], q[4], q[5]));
  let oh = Math.max(dist(q[0], q[1], q[6], q[7]), dist(q[2], q[3], q[4], q[5]));
  const s = Math.min(1, max / Math.max(ow, oh, 1));
  ow = Math.max(1, Math.round(ow * s)); oh = Math.max(1, Math.round(oh * s));
  const [a, b, c, d, e, f, g, h] = homography(q);
  const out = new ImageData(ow, oh);
  const od = out.data;
  for (let y = 0, o = 0; y < oh; y++) {
    const v = (y + 0.5) / oh;
    for (let x = 0; x < ow; x++, o += 4) {
      const u = (x + 0.5) / ow;
      const z = g * u + h * v + 1;
      let px = (a * u + b * v + c) / z - 0.5, py = (d * u + e * v + f) / z - 0.5;
      px = px < 0 ? 0 : px > W - 1 ? W - 1 : px;
      py = py < 0 ? 0 : py > H - 1 ? H - 1 : py;
      const x0 = px | 0, y0 = py | 0, x1 = Math.min(x0 + 1, W - 1), y1 = Math.min(y0 + 1, H - 1);
      const fx = px - x0, fy = py - y0;
      const i00 = (y0 * W + x0) * 4, i10 = (y0 * W + x1) * 4, i01 = (y1 * W + x0) * 4, i11 = (y1 * W + x1) * 4;
      for (let k = 0; k < 3; k++) {
        od[o + k] = (sd[i00 + k] * (1 - fx) + sd[i10 + k] * fx) * (1 - fy) + (sd[i01 + k] * (1 - fx) + sd[i11 + k] * fx) * fy;
      }
      od[o + 3] = 255;
    }
  }
  enhance(out, ow, oh, mode);

  const pc = document.createElement("canvas");
  pc.width = ow; pc.height = oh;
  pc.getContext("2d").putImageData(out, 0, 0);
  const r = ((rot % 4) + 4) % 4;
  let res = pc;
  if (r) {
    res = document.createElement("canvas");
    res.width = r % 2 ? oh : ow; res.height = r % 2 ? ow : oh;
    const rx = res.getContext("2d");
    if (r === 1) rx.translate(oh, 0);
    if (r === 2) rx.translate(ow, oh);
    if (r === 3) rx.translate(0, ow);
    rx.rotate(r * Math.PI / 2);
    rx.drawImage(pc, 0, 0);
  }
  const blob = await toBlob(res, 0.85);
  return [URL.createObjectURL(blob), res.width, res.height];
}

// Mehrseitige PDF aus JPEG-Seiten ([url, breite, höhe]); jede Seite passt in A4
export async function scan_pdf(pages, name) {
  const enc = new TextEncoder();
  const parts = [];
  const offsets = [];
  let len = 0;
  const push = (x) => { const b = typeof x === "string" ? enc.encode(x) : x; parts.push(b); len += b.length; };
  const obj = (num, ...body) => { offsets[num] = len; push(num + " 0 obj\n"); body.forEach(push); push("\nendobj\n"); };
  push("%PDF-1.4\n");
  push(new Uint8Array([37, 226, 227, 207, 211, 10]));
  const n = pages.length;
  const kids = pages.map((_, i) => (3 + 3 * i) + " 0 R").join(" ");
  obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
  obj(2, "<< /Type /Pages /Kids [" + kids + "] /Count " + n + " >>");
  for (let i = 0; i < n; i++) {
    const [url, w, h] = pages[i];
    const data = new Uint8Array(await (await fetch(url)).arrayBuffer());
    const land = w > h;
    const bw = land ? 841.89 : 595.28, bh = land ? 595.28 : 841.89;
    const s = Math.min(bw / w, bh / h);
    const pw = (w * s).toFixed(2), ph = (h * s).toFixed(2);
    const p = 3 + 3 * i;
    obj(p, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 " + pw + " " + ph + "] /Resources << /XObject << /Im0 "
      + (p + 2) + " 0 R >> >> /Contents " + (p + 1) + " 0 R >>");
    const content = "q " + pw + " 0 0 " + ph + " 0 0 cm /Im0 Do Q";
    obj(p + 1, "<< /Length " + content.length + " >>\nstream\n" + content + "\nendstream");
    obj(p + 2, "<< /Type /XObject /Subtype /Image /Width " + w + " /Height " + h
      + " /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length " + data.length + " >>\nstream\n",
      data, "\nendstream");
  }
  const size = 3 + 3 * n;
  const xref = len;
  let x = "xref\n0 " + size + "\n0000000000 65535 f \n";
  for (let i = 1; i < size; i++) x += String(offsets[i]).padStart(10, "0") + " 00000 n \n";
  push(x + "trailer\n<< /Size " + size + " /Root 1 0 R >>\nstartxref\n" + xref + "\n%%EOF\n");
  return new File(parts, name, { type: "application/pdf" });
}

// Vom Scanner holen (Desktop-Client): Seiten kommen einzeln, während er weiterläuft
export function scan_start(duplex, dpi) {
  const { invoke, Channel } = window.__TAURI__.core;
  const run = { names: [], seen: new Set(), end: false, wake: () => {} };
  const add = (n) => {
    if (run.seen.has(n)) return;
    run.seen.add(n);
    run.names.push(n);
    run.wake();
  };
  const onPage = new Channel();
  onPage.onmessage = add;
  run.result = invoke("scan_acquire", { duplex, dpi, onPage });
  const end = () => { run.end = true; run.wake(); };
  // Das Ergebnis kann eine Meldung überholen, nennt aber alle Seiten
  run.result.then((r) => { r.pages.forEach(add); end(); }, end);
  return run;
}

// Name der nächsten Seite; undefined: keine mehr
export async function scan_next(run) {
  while (!run.names.length && !run.end) await new Promise((r) => { run.wake = r; });
  return run.names.shift();
}

export async function scan_result(run) {
  return JSON.stringify(await run.result);
}

// Fertige Seite als Datei für den Server
export async function scan_file(url) {
  return new File([await (await fetch(url)).blob()], "seite.jpg", { type: "image/jpeg" });
}

export function scan_free(url) {
  try { URL.revokeObjectURL(url); } catch (e) {}
}
"#)]
extern "C" {
    fn scan_camera_start(video_id: &str) -> js_sys::Promise;
    fn scan_camera_stop();
    fn scan_grab(video_id: &str) -> js_sys::Promise;
    fn scan_prepare(blob: &web_sys::Blob) -> js_sys::Promise;
    fn scan_render(url: &str, corners: &[f64], rot: u32, mode: &str, max: u32) -> js_sys::Promise;
    fn scan_pdf(pages: &js_sys::Array, name: &str) -> js_sys::Promise;
    fn scan_free(url: &str);
    #[wasm_bindgen(catch)]
    fn scan_start(duplex: bool, dpi: u32) -> Result<JsValue, JsValue>;
    fn scan_next(run: &JsValue) -> js_sys::Promise;
    fn scan_result(run: &JsValue) -> js_sys::Promise;
    fn scan_file(url: &str) -> js_sys::Promise;
    fn scan_shrink(blob: &web_sys::Blob, max: u32, quality: f64) -> js_sys::Promise;
}

/// Foto als JPEG mit höchstens `max` Pixeln Kantenlänge
pub async fn shrink(file: &web_sys::File, max: u32) -> Result<web_sys::File, String> {
    call(scan_shrink(file, max, 0.85)).await?.dyn_into().map_err(|_| "Bild konnte nicht erzeugt werden.".to_string())
}

async fn call(p: js_sys::Promise) -> Result<JsValue, String> {
    JsFuture::from(p).await.map_err(|e| {
        e.dyn_ref::<js_sys::Error>()
            .map(|e| String::from(e.message()))
            .or_else(|| e.as_string())
            .unwrap_or_else(|| "Unbekannter Fehler".into())
    })
}

const FILTERS: [(&str, &str); 4] = [
    ("dokument", "Dokument"),
    ("farbe", "Farbe"),
    ("grau", "Graustufen"),
    ("original", "Original"),
];

/// Zuschnitt und Drehung, mit denen eine Seite berechnet ist; der Filter ändert am Text nichts
type Shape = ([f64; 8], u32);

/// Texterkennung einer Seite beim Server
#[derive(Clone, Debug, Default, PartialEq)]
enum Read {
    #[default]
    Not,
    Busy(Shape),
    Done(Shape, ScanPage),
    Failed(Shape),
}

impl Read {
    fn shape(&self) -> Option<Shape> {
        match self {
            Read::Not => None,
            Read::Busy(s) | Read::Done(s, _) | Read::Failed(s) => Some(*s),
        }
    }
}

/// Seite im Entwurf und im Scanner; gespeichert wird alles, was sich nicht neu berechnen lässt
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Page {
    #[serde(skip)]
    id: u32,
    /// Nummer der gesicherten Aufnahme; `None`: (noch) nicht auf dem Gerät
    key: Option<f64>,
    /// Aufnahme (Object-URL) und ihre Größe
    #[serde(skip)]
    src: String,
    w: f64,
    h: f64,
    /// Ecken des Blatts: oben links, oben rechts, unten rechts, unten links
    q: [f64; 8],
    /// automatisch erkannte Ecken
    auto: [f64; 8],
    /// Drehung in Vierteldrehungen im Uhrzeigersinn
    rot: u32,
    filter: String,
    /// Auflösung vom Scanner; 0: Foto
    #[serde(default)]
    dpi: u32,
    /// fertige Seite (Object-URL, Breite, Höhe)
    #[serde(skip)]
    out: Option<(String, f64, f64)>,
    /// womit `out` berechnet ist
    #[serde(skip)]
    shape: Shape,
    #[serde(skip)]
    read: Read,
    /// Vorschlag des Servers
    #[serde(skip)]
    hint: SplitPage,
    /// Von Hand: Hier beginnt ein Schreiben (oder nicht), sein Titel und Datum
    #[serde(default)]
    cut: Option<bool>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    date: Option<String>,
}

impl Page {
    fn title(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.hint.title)
    }

    fn date(&self) -> &str {
        self.date.as_deref().unwrap_or(&self.hint.date)
    }

    fn blank(&self) -> bool {
        matches!(&self.read, Read::Done(_, r) if r.blank)
    }

    /// Text dieser Seite steht noch aus
    fn unread(&self) -> bool {
        self.out.is_none() || !matches!(&self.read, Read::Done(s, _) | Read::Failed(s) if *s == self.shape)
    }

    /// Das Schreiben beginnt statt hier jetzt bei `to`
    fn hand_over(&mut self, to: &mut Page) {
        for (from, to) in [(self.title().to_string(), &mut to.title), (self.date().to_string(), &mut to.date)] {
            if !from.is_empty() {
                *to = Some(from);
            }
        }
        (self.cut, self.title, self.date) = (Some(false), None, None);
        to.cut = Some(true);
    }
}

/// Beginnt mit dieser Seite ein Schreiben?
fn starts(pages: &[Page], i: usize) -> bool {
    i == 0 || pages.get(i).is_some_and(|p| p.cut.unwrap_or(p.hint.start))
}

/// Erste Seite jedes Schreibens
fn heads(pages: &[Page]) -> Vec<usize> {
    (0..pages.len()).filter(|i| starts(pages, *i)).collect()
}

/// Seite nach vorn. Über eine Trennstelle hinweg wechselt sie nur das Schreiben.
fn move_up(pages: &mut [Page], i: usize) {
    if i == 0 || i >= pages.len() {
        return;
    }
    let (left, right) = pages.split_at_mut(i);
    if starts_here(&right[0]) {
        match right.split_first_mut() {
            Some((p, [next, ..])) if !starts_here(next) => p.hand_over(next),
            Some((p, _)) => (p.cut, p.title, p.date) = (Some(false), None, None),
            None => {}
        }
        return;
    }
    if i == 1 || starts_here(&left[i - 1]) {
        left[i - 1].hand_over(&mut right[0]);
    }
    pages.swap(i, i - 1);
}

fn starts_here(p: &Page) -> bool {
    p.cut.unwrap_or(p.hint.start)
}

/// Seite entfernen; was mit ihr begann, beginnt danach bei der nächsten
fn take_page(pages: &mut Vec<Page>, id: u32) -> Option<Page> {
    let i = pages.iter().position(|p| p.id == id)?;
    let first = starts(pages, i);
    let mut p = pages.remove(i);
    if first && pages.get(i).is_some_and(|n| !starts_here(n)) {
        let gone = p.clone();
        p.hand_over(&mut pages[i]);
        p = gone;
    }
    Some(p)
}

/// Schreiben zum Speichern: Seiten (Index), Dateiname, Datum. Gleiche Namen bekommen eine Nummer,
/// sonst würde das zweite womöglich zur neuen Version des ersten.
fn parts(pages: &[Page], title: &str) -> Vec<(std::ops::Range<usize>, String, Option<String>)> {
    let heads = heads(pages);
    if heads.len() < 2 {
        return vec![(0..pages.len(), file_name(title), None)];
    }
    let mut used = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(heads.len());
    for (n, from) in heads.iter().enumerate() {
        let to = heads.get(n + 1).copied().unwrap_or(pages.len());
        let p = &pages[*from];
        let base = match p.title().trim() {
            "" => format!("{} ({})", title.trim(), n + 1),
            t => t.to_string(),
        };
        let mut name = file_name(&base);
        let mut k = 2;
        while !used.insert(name.to_lowercase()) {
            name = file_name(&format!("{} ({k})", base.trim_end_matches(".pdf")));
            k += 1;
        }
        out.push((*from..to, name, Some(p.date().to_string()).filter(|d| !d.is_empty())));
    }
    out
}

/// Texte vom Anfang bis zur ersten noch nicht gelesenen Seite; nicht lesbare und leere zählen als leer
fn read_texts(pages: &[Page]) -> Vec<(u32, String)> {
    pages
        .iter()
        .take_while(|p| !p.unread())
        .map(|p| match &p.read {
            Read::Done(_, r) if !r.blank => (p.id, r.text.clone()),
            _ => (p.id, String::new()),
        })
        .collect()
}


/// Angefangener Scan, wie er auf dem Gerät liegt
#[derive(Default, Serialize, Deserialize)]
struct Draft {
    title: String,
    filter: String,
    pages: Vec<Page>,
}

/// Was den Entwurf ausmacht. Seiten, deren Aufnahme noch nicht gesichert ist, folgen später.
fn draft_info(title: &str, filter: &str, pages: &[Page]) -> String {
    let pages = pages.iter().filter(|p| p.key.is_some()).cloned().collect();
    serde_json::to_string(&Draft { title: title.into(), filter: filter.into(), pages }).unwrap_or_default()
}

/// Seiten des Entwurfs in ihrer Reihenfolge und Aufnahmen, die darin noch fehlen
/// (Absturz direkt nach dem Auslösen)
fn draft_parts(info: &str, keys: &[f64]) -> (Draft, Vec<f64>) {
    let mut d: Draft = serde_json::from_str(info).unwrap_or_default();
    d.pages.retain(|p| p.key.is_some_and(|k| keys.contains(&k)));
    let rest = keys.iter().filter(|k| !d.pages.iter().any(|p| p.key == Some(**k))).copied().collect();
    (d, rest)
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Camera,
    Pages,
    Crop(u32),
}

#[derive(Clone, Copy)]
struct Scan {
    c: Ctx,
    pages: RwSignal<Vec<Page>>,
    filter: RwSignal<String>,
    next_id: RwSignal<u32>,
    busy: RwSignal<u32>,
    /// Auf dem Gerät ließ sich etwas nicht sichern
    unsafe_pages: RwSignal<bool>,
    /// Seiten schon jetzt vom Server lesen lassen, für den Trennvorschlag (Desktop-Client)
    split: bool,
    /// Seiten, die er gerade liest
    reading: RwSignal<u32>,
    read_error: RwSignal<Option<String>>,
}

impl Scan {
    /// Neues Bild als Seite übernehmen; `dpi`: siehe [`Page::dpi`]
    async fn add(self, blob: web_sys::Blob, dpi: u32) {
        self.add_stored(blob, None, dpi).await;
    }

    /// `key`: Aufnahme liegt schon auf dem Gerät
    async fn add_stored(self, blob: web_sys::Blob, key: Option<f64>, dpi: u32) {
        match call(scan_prepare(&blob)).await {
            Ok(v) => {
                let a: js_sys::Array = v.unchecked_into();
                let num = |i: u32| a.get(i).as_f64().unwrap_or(0.0);
                let src = a.get(0).as_string().unwrap_or_default();
                let mut q = [0.0; 8];
                for (i, x) in q.iter_mut().enumerate() {
                    *x = num(3 + i as u32);
                }
                let Some(id) = self.next_id.try_update(|n| {
                    *n += 1;
                    *n
                }) else {
                    scan_free(&src);
                    return;
                };
                let page = Page {
                    id,
                    key,
                    src: src.clone(),
                    w: num(1),
                    h: num(2),
                    q,
                    auto: q,
                    rot: 0,
                    filter: self.filter.get_untracked(),
                    dpi,
                    ..Default::default()
                };
                if self.pages.try_update(|p| p.push(page)).is_none() {
                    scan_free(&src);
                    return;
                }
                if key.is_none() {
                    self.store(id, &blob).await;
                }
                self.render(id).await;
            }
            Err(e) => self.c.notify(e, true),
        }
    }

    /// Aufnahme auf dem Gerät sichern
    async fn store(self, id: u32, blob: &web_sys::Blob) {
        let Some(key) = scan_store::add_page(self.c, blob).await else {
            if self.unsafe_pages.try_get_untracked() == Some(false) {
                self.unsafe_pages.set(true);
                self.c.notify("Die Seiten lassen sich auf diesem Gerät nicht zwischenspeichern. Bitte den Scanner bis zum Speichern offen lassen.", true);
            }
            return;
        };
        let known = self.pages.try_update(|ps| ps.iter_mut().find(|p| p.id == id).map(|p| p.key = Some(key)).is_some());
        // Inzwischen gelöscht
        if known == Some(false) {
            scan_store::remove_page(self.c, key);
        }
    }

    /// Angefangenen Scan vom Gerät holen; Ergebnis: Anzahl der Seiten
    async fn restore(self, title: RwSignal<String>) -> usize {
        let stored = scan_store::load_draft(self.c).await;
        let (d, rest) = draft_parts(&stored.info, &stored.keys);
        if stored.keys.is_empty() {
            return 0;
        }
        if !d.pages.is_empty() {
            title.try_set(d.title);
            self.filter.try_set(d.filter);
        }
        let mut n = 0;
        for mut p in d.pages {
            let Some(blob) = scan_store::load_page(self.c, p.key.unwrap_or_default()).await else { continue };
            let Ok(src) = web_sys::Url::create_object_url_with_blob(&blob) else { continue };
            let Some(id) = self.next_id.try_update(|n| {
                *n += 1;
                *n
            }) else {
                scan_free(&src);
                return n;
            };
            (p.id, p.src) = (id, src);
            // Vor Seiten, die inzwischen schon neu aufgenommen wurden
            self.pages.try_update(|ps| ps.insert(n.min(ps.len()), p));
            n += 1;
            self.render(id).await;
        }
        for key in rest {
            if let Some(blob) = scan_store::load_page(self.c, key).await {
                self.add_stored(blob, Some(key), 0).await;
                n += 1;
            }
        }
        n
    }

    /// Seite (neu) berechnen
    async fn render(self, id: u32) {
        let Some(Some(p)) = self
            .pages
            .try_with_untracked(|ps| ps.iter().find(|p| p.id == id).cloned())
        else {
            return;
        };
        let mut done = call(scan_render(&p.src, &p.q, p.rot, &p.filter, max_len(p.dpi))).await;
        if done.is_err() {
            // Klappt vereinzelt nicht; ohne zweiten Versuch ließe sich der ganze Scan nicht speichern
            crate::components::settings::sleep_ms(500).await;
            done = call(scan_render(&p.src, &p.q, p.rot, &p.filter, max_len(p.dpi))).await;
        }
        match done {
            Ok(v) => {
                let a: js_sys::Array = v.unchecked_into();
                let url = a.get(0).as_string().unwrap_or_default();
                let (w, h) = (
                    a.get(1).as_f64().unwrap_or(1.0),
                    a.get(2).as_f64().unwrap_or(1.0),
                );
                let mut taken = false;
                self.pages.try_update(|ps| {
                    // nur übernehmen, wenn sich die Einstellungen inzwischen nicht geändert haben
                    if let Some(x) = ps.iter_mut().find(|x| x.id == id) {
                        if x.q == p.q && x.rot == p.rot && x.filter == p.filter {
                            if let Some((old, ..)) = x.out.take() {
                                scan_free(&old);
                            }
                            x.out = Some((url.clone(), w, h));
                            x.shape = (p.q, p.rot);
                            taken = true;
                        }
                    }
                });
                if taken {
                    self.read_more();
                } else {
                    scan_free(&url);
                }
            }
            Err(e) => self.c.notify(e, true),
        }
    }

    /// Noch nicht gelesene Seiten an den Server geben, höchstens zwei zugleich
    fn read_more(self) {
        while self.split && self.reading.try_get_untracked().is_some_and(|n| n < 2) {
            let next = self.pages.try_update(|ps| {
                let p = ps.iter_mut().find(|p| p.out.is_some() && p.read.shape() != Some(p.shape))?;
                p.read = Read::Busy(p.shape);
                p.out.as_ref().map(|(url, ..)| (p.id, p.shape, url.clone()))
            });
            let Some(Some((id, shape, url))) = next else { return };
            self.reading.update(|n| *n += 1);
            spawn_local(self.read(id, shape, url));
        }
    }

    async fn read(self, id: u32, shape: Shape, url: String) {
        let answer = match call(scan_file(&url)).await {
            Ok(f) => self.c.api.post_file::<ScanPage>("/api/scan/page", f.unchecked_ref()).await,
            Err(e) => Err(e),
        };
        let mut error = None;
        let open = self.pages.try_update(|ps| {
            // Inzwischen anders zugeschnitten oder gedreht: Das Ergebnis gilt nicht mehr
            let Some(p) = ps.iter_mut().find(|p| p.id == id && p.read == Read::Busy(shape)) else { return };
            p.read = match answer {
                Ok(r) => Read::Done(shape, r),
                // Das Bild gab es schon nicht mehr (anderer Filter): mit dem neuen noch einmal
                Err(_) if p.out.as_ref().is_none_or(|(u, ..)| *u != url) => Read::Not,
                Err(e) => {
                    error = Some(e);
                    Read::Failed(shape)
                }
            };
        });
        if open.is_none() {
            return;
        }
        if error.is_some() {
            self.read_error.try_set(error);
        }
        self.reading.try_update(|n| *n = n.saturating_sub(1));
        self.read_more();
    }

    /// Nicht gelesene Seiten noch einmal versuchen
    fn read_again(self) {
        self.read_error.set(None);
        self.pages.update(|ps| ps.iter_mut().filter(|p| matches!(p.read, Read::Failed(_))).for_each(|p| p.read = Read::Not));
        self.read_more();
    }

    fn change(self, id: u32, f: impl FnOnce(&mut Page)) {
        self.pages.update(|ps| {
            if let Some(p) = ps.iter_mut().find(|p| p.id == id) {
                f(p);
            }
        });
        spawn_local(self.render(id));
    }

    fn remove(self, id: u32) {
        self.pages.update(|ps| {
            if let Some(p) = take_page(ps, id) {
                if let Some(k) = p.key {
                    scan_store::remove_page(self.c, k);
                }
                free_page(&p);
            }
        });
    }

    /// Trennstelle, Titel oder Datum ändern; am Bild ändert sich nichts
    fn edit(self, id: u32, f: impl FnOnce(&mut Page)) {
        self.pages.update(|ps| {
            if let Some(p) = ps.iter_mut().find(|p| p.id == id) {
                f(p);
            }
        });
    }

    /// Bilder nacheinander übernehmen (Reihenfolge bleibt erhalten)
    fn add_files(self, files: Vec<web_sys::File>) {
        if files.is_empty() {
            return;
        }
        self.busy.update(|b| *b += 1);
        spawn_local(async move {
            for f in files {
                self.add(f.into(), 0).await;
            }
            self.busy.try_update(|b| *b = b.saturating_sub(1));
        });
    }
}

fn free_page(p: &Page) {
    scan_free(&p.src);
    if let Some((u, ..)) = &p.out {
        scan_free(u);
    }
}

fn default_title() -> String {
    let d = js_sys::Date::new_0();
    format!(
        "Scan {:04}-{:02}-{:02} {:02}-{:02}",
        d.get_full_year(),
        d.get_month() + 1,
        d.get_date(),
        d.get_hours(),
        d.get_minutes()
    )
}

fn file_name(title: &str) -> String {
    let t: String = title
        .trim()
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .collect();
    let t = if t.is_empty() { default_title() } else { t };
    if t.to_lowercase().ends_with(".pdf") {
        t
    } else {
        format!("{t}.pdf")
    }
}

#[component]
pub fn Scanner() -> impl IntoView {
    let c = ctx();
    // Desktop-Client: Scanner (Windows-Scan-Dialog) statt Kamera als Standard
    let desktop = crate::api::is_desktop();
    let s = Scan {
        c,
        pages: RwSignal::new(Vec::new()),
        filter: RwSignal::new("dokument".to_string()),
        next_id: RwSignal::new(0),
        busy: RwSignal::new(0),
        unsafe_pages: RwSignal::new(false),
        split: desktop,
        reading: RwSignal::new(0),
        read_error: RwSignal::new(None),
    };
    let pages = s.pages;
    let mode = RwSignal::new(if desktop { Mode::Pages } else { Mode::Camera });
    let scanning = RwSignal::new(false);
    let cam_err = RwSignal::new(None::<String>);
    let cam_ready = RwSignal::new(false);
    let flash = RwSignal::new(false);
    let saving = RwSignal::new(false);
    let title = RwSignal::new(default_title());
    let gallery = NodeRef::<leptos::html::Input>::new();
    let camera_app = NodeRef::<leptos::html::Input>::new();

    // Angefangenen Scan fortsetzen; erst danach darf sein Entwurf überschrieben werden
    let live = RwSignal::new(false);
    s.busy.update(|b| *b += 1);
    spawn_local(async move {
        let n = s.restore(title).await;
        s.busy.try_update(|b| *b = b.saturating_sub(1));
        if live.try_set(true).is_some() {
            return;
        }
        if n > 0 {
            mode.set(Mode::Pages);
            c.notify(format!("Angefangener Scan mit {} fortgesetzt", if n == 1 { "1 Seite".to_string() } else { format!("{n} Seiten") }), false);
        }
    });
    let info = Memo::new(move |_| title.with(|t| s.filter.with(|f| pages.with(|ps| draft_info(t, f, ps)))));
    Effect::new(move |_| {
        let info = info.get();
        if live.get() && pages.with_untracked(|ps| ps.iter().any(|p| p.key.is_some())) {
            scan_store::save_draft(c, &info);
        }
    });

    // Trennvorschlag, sobald eine weitere Seite gelesen ist oder sich die Reihenfolge ändert
    let texts = Memo::new(move |_| if s.split { pages.with(|ps| read_texts(ps)) } else { Vec::new() });
    let asked = StoredValue::new(0u32);
    Effect::new(move |_| {
        let (ids, texts): (Vec<u32>, Vec<String>) = texts.get().into_iter().unzip();
        asked.update_value(|n| *n += 1);
        let mine = asked.get_value();
        if texts.is_empty() {
            return;
        }
        spawn_local(async move {
            let found = c.api.send::<_, Vec<SplitPage>>("POST", "/api/scan/split", &texts).await;
            // Inzwischen läuft eine neuere Anfrage
            if asked.try_get_value() != Some(mine) {
                return;
            }
            match found {
                Ok(hints) => pages.update(|ps| {
                    for (id, hint) in ids.iter().zip(hints) {
                        if let Some(p) = ps.iter_mut().find(|p| p.id == *id) {
                            p.hint = hint;
                        }
                    }
                }),
                Err(e) => s.read_error.set(Some(e)),
            }
        });
    });
    let documents = Memo::new(move |_| pages.with(|ps| heads(ps).len()));
    // Gelesene Seiten, solange noch welche fehlen
    let progress = Memo::new(move |_| {
        let (open, all) = pages.with(|ps| (ps.iter().filter(|p| p.unread()).count(), ps.len()));
        (s.split && open > 0).then_some((all - open, all))
    });

    // Kamera nur in der Aufnahme-Ansicht laufen lassen
    Effect::new(move |_| {
        if mode.get() == Mode::Camera {
            cam_err.set(None);
            cam_ready.set(false);
            spawn_local(async move {
                match call(scan_camera_start(VIDEO_ID)).await {
                    Ok(v) => {
                        if v.as_bool() == Some(true) {
                            cam_ready.try_set(true);
                        }
                    }
                    Err(e) => {
                        cam_err.try_set(Some(e));
                    }
                }
            });
        } else {
            scan_camera_stop();
            cam_ready.set(false);
        }
    });

    on_cleanup(move || {
        scan_camera_stop();
        pages.try_with_untracked(|ps| ps.iter().for_each(free_page));
        scan_store::count_draft(c);
    });

    let close = move || {
        let n = pages.with_untracked(|p| p.len());
        if n == 0 {
            c.scan.set(false);
            return;
        }
        let discard = move || {
            live.set(false);
            scan_store::clear_draft(c);
            c.scan.set(false);
        };
        if s.unsafe_pages.get_untracked() && pages.with_untracked(|ps| ps.iter().any(|p| p.key.is_none())) {
            let what = if n == 1 { "Die gescannte Seite geht".to_string() } else { format!("Die {n} gescannten Seiten gehen") };
            crate::dialog::confirm_then(crate::dialog::confirm("Scan verwerfen?", format!("{what} verloren.")).ok("Verwerfen").danger(), discard);
            return;
        }
        spawn_local(async move {
            let mut drop = crate::dialog::choice("drop", "Verwerfen", "trash");
            drop.danger = true;
            let choices = vec![crate::dialog::choice("later", "Später weitermachen", "clock"), drop];
            let text = if n == 1 { "Die Seite ist auf diesem Gerät gesichert.".to_string() } else { format!("Die {n} Seiten sind auf diesem Gerät gesichert.") };
            match crate::dialog::menu("Scan schließen?", choices).text(text).ask().await.as_ref().map(|a| a.value.as_str()) {
                Some("later") => {
                    c.kept_hidden.set(false);
                    c.scan.set(false);
                }
                Some("drop") => discard(),
                _ => {}
            }
        });
    };
    crate::nav::guard_back(close);

    let capture = move || {
        if !cam_ready.get_untracked() {
            return;
        }
        flash.set(true);
        set_timeout(
            move || {
                flash.try_set(false);
            },
            std::time::Duration::from_millis(180),
        );
        s.busy.update(|b| *b += 1);
        spawn_local(async move {
            match call(scan_grab(VIDEO_ID)).await {
                Ok(b) => s.add(b.unchecked_into(), 0).await,
                Err(e) => c.notify(e, true),
            }
            s.busy.try_update(|b| *b = b.saturating_sub(1));
        });
    };

    // Vom Scanner (Desktop-Client): Einzug Blatt für Blatt, Flachbett über
    // den Scan-Dialog von Windows
    let duplex = RwSignal::new(crate::api::load(KEY_DUPLEX).as_deref() == Some("1"));
    let dpi = RwSignal::new(dpi_from(crate::api::load(KEY_DPI).as_deref()));
    let from_scanner = move || {
        if scanning.get_untracked() {
            return;
        }
        scanning.set(true);
        s.busy.update(|b| *b += 1);
        let (duplex, dpi) = (duplex.get_untracked(), dpi.get_untracked());
        spawn_local(async move {
            let run = match scan_start(duplex, dpi) {
                Ok(run) => run,
                Err(_) => {
                    c.notify("Nur im Desktop-Client verfügbar", true);
                    scanning.try_set(false);
                    s.busy.try_update(|b| *b = b.saturating_sub(1));
                    return;
                }
            };
            let mut failed = None;
            let mut nr = 0;
            // Die Seiten kommen, während der Scanner noch läuft
            while let Some(name) = call(scan_next(&run)).await.ok().and_then(|n| n.as_string()) {
                nr += 1;
                // Scanner-Ansicht inzwischen geschlossen: Der Rest wird nicht mehr gebraucht
                if mode.try_set(Mode::Pages).is_some() {
                    drop_page(&name).await;
                    continue;
                }
                match fetch_page(&name).await {
                    Ok(b) => {
                        s.add(b, dpi).await;
                        drop_page(&name).await;
                    }
                    Err(e) => failed = Some(format!("Seite {nr} fehlt: {e}")),
                }
            }
            match call(scan_result(&run)).await {
                Ok(r) => {
                    let r: Scanned = r.as_string().and_then(|r| serde_json::from_str(&r).ok()).unwrap_or(Scanned { blank: 0, warning: None });
                    if let Some(w) = failed.or(r.warning) {
                        c.notify(w, true);
                    } else if r.blank > 0 {
                        let what = if r.blank == 1 { "1 leere Seite".to_string() } else { format!("{} leere Seiten", r.blank) };
                        c.notify(format!("{what} weggelassen."), false);
                    }
                }
                Err(e) => c.notify(e, true),
            }
            scanning.try_set(false);
            s.busy.try_update(|b| *b = b.saturating_sub(1));
        });
    };

    let set_filter = move |f: String| {
        s.filter.set(f.clone());
        let ids: Vec<u32> =
            pages.with_untracked(|ps| ps.iter().filter(|p| p.filter != f).map(|p| p.id).collect());
        pages.update(|ps| ps.iter_mut().for_each(|p| p.filter = f.clone()));
        // Nacheinander: Alle Seiten zugleich brauchen bei großen Scans zu viel Speicher
        spawn_local(async move {
            for id in ids {
                s.render(id).await;
            }
        });
    };

    let store = move || {
        if s.busy.get_untracked() > 0 {
            c.notify("Die Aufnahmen werden noch verarbeitet …", false);
            return;
        }
        let name = title.get_untracked();
        let name = if name.trim().is_empty() { default_title() } else { name };
        // Je Schreiben: Seiten, Dateiname, Datum
        let list = pages.with_untracked(|ps| {
            let ready = |r: std::ops::Range<usize>| ps[r].iter().map(|p| p.out.clone()).collect::<Option<Vec<_>>>();
            parts(ps, &name).into_iter().map(|(r, name, date)| Some((ready(r)?, name, date))).collect::<Option<Vec<_>>>()
        });
        let Some(list) = list else {
            c.notify("Die Seiten werden noch berechnet …", false);
            return;
        };
        if pages.with_untracked(Vec::is_empty) {
            return;
        }
        saving.set(true);
        spawn_local(async move {
            let mut files = Vec::with_capacity(list.len());
            for (list, name, date) in list {
                let arr = js_sys::Array::new();
                for (u, w, h) in list {
                    arr.push(&js_sys::Array::of3(&u.into(), &w.into(), &h.into()));
                }
                match call(scan_pdf(&arr, &name)).await {
                    Ok(f) => files.push((f.unchecked_into::<web_sys::File>(), date)),
                    Err(e) => {
                        c.notify(e, true);
                        saving.try_set(false);
                        return;
                    }
                }
            }
            live.try_set(false);
            match scan_store::keep(c, &files).await {
                Ok(ids) => {
                    c.scan.set(false);
                    scan_store::send_all(c, ids).await;
                }
                // Kein Gerätespeicher: Die Seiten bleiben offen, bis der Server alles hat.
                // Ein zweiter Versuch legt nichts doppelt an, er erkennt den gleichen Inhalt.
                Err(_) => {
                    let target = c.collection.get_untracked();
                    let named: Vec<_> = files.iter().map(|(f, _)| (f.name(), f.clone(), target)).collect();
                    if let Some(as_version) = ask_same_name(c, &named).await {
                        let mut error = None;
                        for (file, date) in files {
                            match upload_dated(c, &file, target, false, as_version, date.as_deref()).await {
                                Ok(r) => finish(c, push_item(c, &file.name()), r, file, target),
                                Err(e) => {
                                    error = Some(e);
                                    break;
                                }
                            }
                        }
                        c.load_meta();
                        c.reload();
                        match error {
                            None => {
                                scan_store::clear_draft(c);
                                c.scan.set(false);
                            }
                            Some(e) => c.notify(format!("Nicht gespeichert, bitte noch einmal versuchen: {e}"), true),
                        }
                    }
                    live.try_set(true);
                    saving.try_set(false);
                }
            }
        });
    };
    let save = move || {
        if s.busy.get_untracked() == 0 && progress.get_untracked().is_some() {
            let d = crate::dialog::confirm("Schon speichern?", "Der Text ist noch nicht auf allen Seiten erkannt, der Trennvorschlag also nicht vollständig.");
            crate::dialog::confirm_then(d.ok("Speichern"), store);
        } else {
            store();
        }
    };

    let on_files = move |input: NodeRef<leptos::html::Input>| {
        if let Some(i) = input.get() {
            let files = pick_files(i.files());
            i.set_value("");
            if !files.is_empty() {
                s.add_files(files);
                if mode.get_untracked() == Mode::Camera && cam_err.get_untracked().is_some() {
                    mode.set(Mode::Pages);
                }
            }
        }
    };

    let page_count = move || pages.with(|p| p.len());
    let target = move || match c.collection.get() {
        Some(id) => format!("Wird in „{}“ gespeichert", c.collection_name(id)),
        None => "Wird im Eingang gespeichert".to_string(),
    };

    view! {
        <div class="scan">
            <input type="file" accept="image/*" multiple style="display:none" node_ref=gallery
                on:change=move |_| on_files(gallery) />
            <input type="file" accept="image/*" capture="environment" style="display:none" node_ref=camera_app
                on:change=move |_| on_files(camera_app) />

            // Aufnahme
            <div class="scan-view" style:display=move || if mode.get() == Mode::Camera { "flex" } else { "none" }>
                <div class="scan-bar">
                    <button class="icon" title="Schließen" aria-label="Schließen" on:click=move |_| close()><Icon name="x" /></button>
                    <span class="grow"><b>"Dokument scannen"</b></span>
                    <Show when=move || { s.busy.get() > 0 }><span class="scan-spin"></span></Show>
                </div>
                <div class="scan-stage">
                    <video id=VIDEO_ID autoplay playsinline muted prop:muted=true
                        style:display=move || if cam_err.get().is_some() { "none" } else { "block" }></video>
                    <Show when=move || !cam_ready.get() && cam_err.get().is_none()>
                        <div class="scan-msg">"Kamera wird gestartet …"</div>
                    </Show>
                    {move || cam_err.get().map(|e| view! {
                        <div class="scan-msg">
                            <Icon name="camera" class="scan-msg-icon" />
                            <p>{e}</p>
                            <p class="small">"Fotos lassen sich trotzdem mit der Kamera-App aufnehmen oder aus der Galerie wählen."</p>
                            <div class="button-row">
                                <button class="primary" on:click=move |_| { if let Some(i) = camera_app.get() { i.click(); } }>
                                    <Icon name="camera" />"Foto aufnehmen"
                                </button>
                                <button on:click=move |_| { if let Some(i) = gallery.get() { i.click(); } }>
                                    <Icon name="image-plus" />"Bilder wählen"
                                </button>
                            </div>
                        </div>
                    })}
                    <Show when=move || flash.get()><div class="scan-flash"></div></Show>
                </div>
                <div class="scan-controls">
                    <button class="scan-side" title="Bilder aus der Galerie" on:click=move |_| { if let Some(i) = gallery.get() { i.click(); } }>
                        <Icon name="image-plus" />
                    </button>
                    <button class="shutter" title="Aufnehmen" aria-label="Aufnehmen"
                        disabled=move || !cam_ready.get() on:click=move |_| capture()></button>
                    <button class="scan-side scan-next" title="Seiten ansehen und speichern"
                        disabled=move || !desktop && page_count() == 0 on:click=move |_| mode.set(Mode::Pages)>
                        {move || pages.with(|ps| ps.last().and_then(|p| p.out.clone())).map(|(u, ..)| view! { <img src=u alt="" /> })}
                        <span class="scan-count">{page_count}</span>
                    </button>
                </div>
            </div>

            // Seitenübersicht; bleibt beim Zuschneiden unsichtbar stehen, damit die Scrollposition erhalten bleibt
            <Show when=move || mode.get() != Mode::Camera>
                <div class="scan-view" style:visibility=move || if mode.get() == Mode::Pages { "visible" } else { "hidden" }>
                    <div class="scan-bar">
                        <button class="icon" title="Schließen" aria-label="Schließen" on:click=move |_| close()><Icon name="x" /></button>
                        <span class="grow"><b>{move || match page_count() { 1 => "1 Seite".to_string(), n => format!("{n} Seiten") }}</b></span>
                        <Show when=move || { s.busy.get() > 0 }><span class="scan-spin"></span></Show>
                    </div>
                    <div class="scan-pages">
                        <For each=move || pages.get() key=|p| (p.id, p.out.as_ref().map(|o| o.0.clone())) let:p>
                            {
                                let id = p.id;
                                let nr = move || pages.with(|ps| ps.iter().position(|x| x.id == id).map(|i| i + 1).unwrap_or(0));
                                let start = Memo::new(move |_| pages.with(|ps| ps.iter().position(|x| x.id == id).is_some_and(|i| starts(ps, i))));
                                let head = Memo::new(move |_| documents.get() > 1 && start.get());
                                let blank = Memo::new(move |_| pages.with(|ps| ps.iter().any(|x| x.id == id && x.blank())));
                                view! {
                                    {move || head.get().then(|| view! { <PartHead s id /> })}
                                    <div class="scan-page">
                                        <div class="scan-thumb" on:click=move |_| mode.set(Mode::Crop(id))>
                                            {match p.out.clone() {
                                                Some((u, ..)) => view! { <img src=u alt="" /> }.into_any(),
                                                None => view! { <span class="scan-spin"></span> }.into_any(),
                                            }}
                                            <span class="scan-nr">{nr}{move || blank.get().then_some(" leer")}</span>
                                        </div>
                                        <div class="scan-acts">
                                            <button class="icon" title="Zuschneiden" on:click=move |_| mode.set(Mode::Crop(id))><Icon name="crop" /></button>
                                            <button class="icon" title="Drehen" on:click=move |_| s.change(id, |p| p.rot = (p.rot + 1) % 4)><Icon name="rotate" /></button>
                                            {desktop.then(|| view! {
                                                <button class="icon" title="Vor dieser Seite trennen" disabled=move || start.get()
                                                    on:click=move |_| s.edit(id, |p| p.cut = Some(true))><Icon name="scissors" /></button>
                                            })}
                                            <button class="icon" title="Nach vorne"
                                                disabled=move || nr() <= 1
                                                on:click=move |_| pages.update(|ps| {
                                                    if let Some(i) = ps.iter().position(|x| x.id == id) {
                                                        move_up(ps, i);
                                                    }
                                                })>
                                                <span class="flip"><Icon name="chevron-right" /></span>
                                            </button>
                                            <button class="icon danger" title="Seite löschen" on:click=move |_| s.remove(id)><Icon name="trash" /></button>
                                        </div>
                                    </div>
                                }
                            }
                        </For>
                        {if desktop {
                            view! {
                                <button class="scan-add" disabled=move || scanning.get() on:click=move |_| from_scanner()>
                                    <Icon name="scanner" />
                                    {move || if scanning.get() { "Scanner läuft …" } else if page_count() == 0 { "Vom Scanner scannen" } else { "Weiter scannen" }}
                                </button>
                                <div class="scan-add-more">
                                    <label class="scan-check" title="Bei Scannern mit Einzug auch die Rückseiten scannen; leere Rückseiten fallen weg">
                                        <input type="checkbox" prop:checked=move || duplex.get()
                                            on:change=move |ev| {
                                                let on = event_target_checked(&ev);
                                                duplex.set(on);
                                                crate::api::save(KEY_DUPLEX, on.then_some("1"));
                                            } />
                                        "Beidseitig"
                                    </label>
                                    <select aria-label="Auflösung" disabled=move || scanning.get()
                                        title="Auflösung bei Scannern mit Einzug; beim Flachbett stellt man sie im Scan-Dialog von Windows ein"
                                        on:change=move |ev| {
                                            let v = dpi_from(Some(&event_target_value(&ev)));
                                            dpi.set(v);
                                            crate::api::save(KEY_DPI, Some(&v.to_string()));
                                        }>
                                        {DPIS.iter().map(|(v, l)| view! {
                                            <option value=v.to_string() selected=move || dpi.get() == *v>{*l}</option>
                                        }).collect_view()}
                                    </select>
                                    <button on:click=move |_| mode.set(Mode::Camera)><Icon name="camera" />"Kamera"</button>
                                    <button on:click=move |_| { if let Some(i) = gallery.get() { i.click(); } }><Icon name="image-plus" />"Bilder wählen"</button>
                                </div>
                            }.into_any()
                        } else {
                            view! {
                                <button class="scan-add" on:click=move |_| mode.set(Mode::Camera)>
                                    <Icon name="plus" />"Seite hinzufügen"
                                </button>
                            }.into_any()
                        }}
                    </div>
                    <div class="scan-foot">
                        {move || progress.get().map(|(n, all)| view! {
                            <span class="small scan-target">{format!("Text wird erkannt, danach steht der Trennvorschlag fest: {n} von {all} Seiten")}</span>
                        })}
                        {move || s.read_error.get().map(|e| view! {
                            <span class="small scan-target">
                                {format!("Trennvorschlag unvollständig: {e} ")}
                                <button class="link small" on:click=move |_| s.read_again()>"Erneut versuchen"</button>
                            </span>
                        })}
                        {move || (documents.get() > 1).then(|| view! {
                            <span class="small scan-target">
                                {move || format!("{} Schreiben erkannt, bitte Trennstellen prüfen. ", documents.get())}
                                <button class="link small" on:click=move |_| pages.update(|ps| ps.iter_mut().for_each(|p| p.cut = Some(false)))>"Nicht trennen"</button>
                            </span>
                        })}
                        <input class="grow" type="text" placeholder="Titel" aria-label="Titel"
                            title=move || { if documents.get() > 1 { "Gilt mit laufender Nummer für Schreiben ohne eigenen Titel" } else { "" } }
                            prop:value=move || title.get() on:input=move |ev| title.set(event_target_value(&ev)) />
                        <select aria-label="Bildfilter" prop:value=move || s.filter.get()
                            on:change=move |ev| set_filter(event_target_value(&ev))>
                            {FILTERS.iter().map(|(v, l)| view! { <option value=*v>{*l}</option> }).collect_view()}
                        </select>
                        <button class="primary" disabled=move || saving.get() || page_count() == 0 on:click=move |_| save()>
                            <Icon name="upload" />{move || match documents.get() {
                                _ if saving.get() => "Speichert …".to_string(),
                                n if n > 1 => format!("{n} PDFs speichern"),
                                _ => "Als PDF speichern".to_string(),
                            }}
                        </button>
                        <span class="small scan-target">{target}</span>
                    </div>
                </div>
            </Show>

            // Zuschneiden
            {move || match mode.get() {
                Mode::Crop(id) => pages.with_untracked(|ps| ps.iter().find(|p| p.id == id).cloned()).map(|p| view! {
                    <CropEditor page=p on_done=Callback::new(move |q: Option<[f64; 8]>| {
                        if let Some(q) = q {
                            s.change(id, |p| p.q = q);
                        }
                        mode.set(Mode::Pages);
                    }) />
                }),
                _ => None,
            }}
        </div>
    }
}

/// Kopf eines Schreibens über seiner ersten Seite
#[component]
fn PartHead(s: Scan, id: u32) -> impl IntoView {
    let read = move |f: fn(&Page) -> String| s.pages.with(|ps| ps.iter().find(|p| p.id == id).map(f).unwrap_or_default());
    // Nummer des Schreibens
    let nr = Memo::new(move |_| s.pages.with(|ps| heads(ps).iter().position(|i| ps[*i].id == id).map_or(0, |n| n + 1)));
    view! {
        <div class="scan-part">
            <strong>{move || format!("Schreiben {nr}", nr = nr.get())}</strong>
            <input class="grow" type="text" aria-label="Titel des Schreibens" placeholder="Titel (leer: Titel unten mit Nummer)"
                prop:value=move || read(|p| p.title().to_string())
                on:input=move |ev| { let v = event_target_value(&ev); s.edit(id, |p| p.title = Some(v)); } />
            <input type="date" aria-label="Dokumentdatum" title="Dokumentdatum"
                prop:value=move || read(|p| p.date().to_string())
                on:change=move |ev| { let v = event_target_value(&ev); s.edit(id, |p| p.date = Some(v)); } />
            // Begründung nur, wo der Server die Trennung vorgeschlagen hat
            <span class="small">{move || read(|p| p.hint.reason.clone())}</span>
            <Show when=move || { nr.get() > 1 }>
                <button class="link small" on:click=move |_| s.edit(id, |p| p.cut = Some(false))>"Mit vorigem verbinden"</button>
            </Show>
        </div>
    }
}

/// Ecken des Blatts von Hand verschieben (mit Lupe)
#[component]
fn CropEditor(page: Page, on_done: Callback<Option<[f64; 8]>>) -> impl IntoView {
    let (w, h) = (page.w.max(1.0), page.h.max(1.0));
    let q = RwSignal::new(page.q);
    let drag = RwSignal::new(None::<usize>);
    // Anzeigegröße in Bildschirmpixeln (für die Lupe)
    let shown = RwSignal::new((0.0f64, 0.0f64));
    let svg = NodeRef::<leptos::svg::Svg>::new();
    let full = [0.0, 0.0, w, 0.0, w, h, 0.0, h];
    let auto = page.auto;
    let src = page.src.clone();

    let to_img = move |ev: &web_sys::PointerEvent| -> Option<(f64, f64, f64)> {
        let el = svg.get_untracked()?;
        let r = el.get_bounding_client_rect();
        if r.width() <= 0.0 || r.height() <= 0.0 {
            return None;
        }
        shown.set((r.width(), r.height()));
        let k = w / r.width();
        Some((
            (ev.client_x() as f64 - r.left()) * k,
            (ev.client_y() as f64 - r.top()) * (h / r.height()),
            k,
        ))
    };

    let down = move |ev: web_sys::PointerEvent| {
        let Some((x, y, k)) = to_img(&ev) else { return };
        let cur = q.get_untracked();
        let (i, d) = (0..4)
            .map(|i| {
                (
                    i,
                    ((cur[2 * i] - x).powi(2) + (cur[2 * i + 1] - y).powi(2)).sqrt(),
                )
            })
            .fold((0, f64::MAX), |a, b| if b.1 < a.1 { b } else { a });
        if d / k < 60.0 {
            ev.prevent_default();
            if let Some(el) = svg.get_untracked() {
                let _ = el.set_pointer_capture(ev.pointer_id());
            }
            drag.set(Some(i));
        }
    };
    let moved = move |ev: web_sys::PointerEvent| {
        let Some(i) = drag.get_untracked() else {
            return;
        };
        let Some((x, y, _)) = to_img(&ev) else { return };
        ev.prevent_default();
        q.update(|q| {
            q[2 * i] = x.clamp(0.0, w);
            q[2 * i + 1] = y.clamp(0.0, h);
        });
    };
    let up = move |_ev: web_sys::PointerEvent| drag.set(None);

    let r = w.max(h) * 0.022;
    let points = move || {
        let q = q.get();
        format!(
            "{},{} {},{} {},{} {},{}",
            q[0], q[1], q[2], q[3], q[4], q[5], q[6], q[7]
        )
    };
    let shade = move || {
        let q = q.get();
        format!(
            "M0 0H{w}V{h}H0Z M{} {}L{} {}L{} {}L{} {}Z",
            q[0], q[1], q[2], q[3], q[4], q[5], q[6], q[7]
        )
    };
    let loupe_src = src.clone();
    let loupe = move || {
        let i = drag.get()?;
        let (dw, dh) = shown.get();
        let q = q.get();
        const Z: f64 = 2.5;
        const S: f64 = 110.0;
        let (px, py) = (q[2 * i] / w * dw * Z, q[2 * i + 1] / h * dh * Z);
        // Lupe auf der gegenüberliegenden Seite, damit der Finger sie nicht verdeckt
        let side = if q[2 * i] < w / 2.0 { "right" } else { "left" };
        Some(view! {
            <div class="scan-loupe" style=format!(
                "{side}: 8px; width: {S}px; height: {S}px; background-image: url('{}'); background-size: {}px {}px; background-position: {}px {}px;",
                loupe_src, dw * Z, dh * Z, S / 2.0 - px, S / 2.0 - py
            )></div>
        })
    };

    view! {
        <div class="scan-view scan-over">
            <div class="scan-bar">
                <button class="icon" title="Abbrechen" aria-label="Abbrechen" on:click=move |_| on_done.run(None)><Icon name="x" /></button>
                <span class="grow"><b>"Zuschneiden"</b></span>
                <button class="primary" on:click=move |_| on_done.run(Some(q.get_untracked()))><Icon name="check" />"Übernehmen"</button>
            </div>
            <div class="scan-stage">
                <div class="scan-crop" style=format!("aspect-ratio: {w} / {h}; width: min(100%, calc((100dvh - 170px) * {}));", w / h)>
                    <img src=src alt="" draggable="false" />
                    <svg node_ref=svg viewBox=format!("0 0 {w} {h}") preserveAspectRatio="none"
                        on:pointerdown=down on:pointermove=moved on:pointerup=up on:pointercancel=up>
                        <path class="quad-shade" fill-rule="evenodd" d=shade />
                        <polygon class="quad-line" points=points vector-effect="non-scaling-stroke" />
                        {(0..4).map(|i| view! {
                            <circle class="quad-handle" class:active=move || drag.get() == Some(i)
                                cx=move || q.get()[2 * i] cy=move || q.get()[2 * i + 1] r=r
                                vector-effect="non-scaling-stroke" />
                        }).collect_view()}
                    </svg>
                    {loupe}
                </div>
            </div>
            <div class="scan-foot center-row">
                <button on:click=move |_| q.set(auto)>"Automatisch"</button>
                <button on:click=move |_| q.set(full)>"Ganzes Bild"</button>
                <span class="small muted">"Ecken auf die Blattecken ziehen"</span>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution() {
        assert_eq!([None, Some("600"), Some("1200"), Some("x")].map(dpi_from), [300, 600, 300, 300]);
        // A4 bleibt in der gewählten Auflösung, Fotos wie bisher
        assert!(DPIS.iter().all(|(d, _)| max_len(*d) >= d * 1170 / 100));
        assert_eq!(max_len(0), 2480);
    }

    #[test]
    fn draft_order_and_missing() {
        let page = |key, rot| Page { id: 9, key, rot, src: "blob:x".into(), q: [1.5; 8], ..Default::default() };
        // Neue Reihenfolge, die ungesicherte Seite fehlt noch
        let info = draft_info("Brief", "grau", &[page(Some(20.0), 1), page(None, 0), page(Some(10.0), 0)]);
        assert!(!info.contains("blob:"));
        let (d, rest) = draft_parts(&info, &[10.0, 20.0, 30.0]);
        assert_eq!((d.title.as_str(), d.filter.as_str()), ("Brief", "grau"));
        assert_eq!(d.pages.iter().map(|p| (p.key, p.rot)).collect::<Vec<_>>(), [(Some(20.0), 1), (Some(10.0), 0)]);
        assert_eq!(rest, [30.0]);
        // Gelöschte Aufnahme und fehlender Entwurf
        assert_eq!(draft_parts(&info, &[20.0]).0.pages.len(), 1);
        assert_eq!(draft_parts("", &[10.0]).1, [10.0]);
        // Entwurf aus der Zeit vor den Trennstellen; von Hand Getrenntes bleibt
        let old = r#"{"title":"","filter":"grau","pages":[{"key":1.0,"w":1.0,"h":1.0,"q":[0,0,0,0,0,0,0,0],"auto":[0,0,0,0,0,0,0,0],"rot":0,"filter":"grau"}]}"#;
        assert_eq!(draft_parts(old, &[1.0]).0.pages.len(), 1);
        let cut = Page { key: Some(1.0), cut: Some(true), title: Some("A".into()), ..Default::default() };
        assert_eq!(draft_parts(&draft_info("", "", &[cut.clone()]), &[1.0]).0.pages, [cut]);
    }

    /// Seite `id`; `title`: Der Server schlägt hier ein neues Schreiben vor
    fn page(id: u32, title: Option<&str>) -> Page {
        let hint = SplitPage { start: title.is_some(), title: title.unwrap_or_default().into(), ..Default::default() };
        Page { id, hint, ..Default::default() }
    }

    fn ids(pages: &[Page]) -> Vec<u32> {
        pages.iter().map(|p| p.id).collect()
    }

    #[test]
    fn names_and_parts() {
        let mut ps = vec![page(1, Some("Strom")), page(2, None), page(3, Some("strom")), page(4, Some("")), page(5, Some("x"))];
        ps[2].date = Some("2026-01-02".into());
        ps[4].cut = Some(false);
        let got = parts(&ps, "Stapel");
        assert_eq!(got.iter().map(|p| (p.0.clone(), p.1.as_str())).collect::<Vec<_>>(), [(0..2, "Strom.pdf"), (2..3, "strom (2).pdf"), (3..5, "Stapel (3).pdf")]);
        assert_eq!(got[1].2.as_deref(), Some("2026-01-02"));
        // Nur ein Schreiben: der Titel unten gilt
        assert_eq!(parts(&ps[..2], "Stapel"), [(0..2, "Stapel.pdf".to_string(), None)]);
    }

    #[test]
    fn moving_and_removing_keep_the_letters() {
        let all = || vec![page(1, Some("A")), page(2, None), page(3, Some("B")), page(4, None)];
        // Zweite Seite nach vorn: Das Schreiben behält Titel und Beginn
        let mut ps = all();
        move_up(&mut ps, 3);
        assert_eq!((ids(&ps), heads(&ps), ps[2].title()), (vec![1, 2, 4, 3], vec![0, 2], "B"));
        let mut ps = all();
        move_up(&mut ps, 1);
        assert_eq!((ids(&ps), heads(&ps), ps[0].title()), (vec![2, 1, 3, 4], vec![0, 2], "A"));
        // Erste Seite eines Schreibens wechselt ins vorige
        let mut ps = all();
        move_up(&mut ps, 2);
        assert_eq!((ids(&ps), heads(&ps), ps[3].title()), (vec![1, 2, 3, 4], vec![0, 3], "B"));
        // Einzelnes Blatt: Das Schreiben geht im vorigen auf
        let mut ps = vec![page(1, Some("A")), page(2, Some("B")), page(3, Some("C"))];
        move_up(&mut ps, 1);
        assert_eq!((heads(&ps), ps[2].title()), (vec![0, 2], "C"));

        let mut ps = all();
        assert_eq!(take_page(&mut ps, 3).map(|p| p.id), Some(3));
        assert_eq!((ids(&ps), heads(&ps), ps[2].title()), (vec![1, 2, 4], vec![0, 2], "B"));
        assert!(take_page(&mut ps, 9).is_none());
    }

    #[test]
    fn texts_up_to_the_first_unread() {
        let read = |id, read| Page { id, out: Some(Default::default()), read, ..Default::default() };
        let text = |t: &str, blank| Read::Done(Default::default(), ScanPage { text: t.into(), blank });
        let ps = [read(1, text("a", false)), read(2, text(".", true)), read(3, Read::Failed(Default::default())), read(4, Read::Busy(Default::default())), read(5, text("b", false))];
        assert_eq!(read_texts(&ps), [(1, "a".into()), (2, String::new()), (3, String::new())]);
        // Gedreht: Der alte Text gilt nicht mehr
        assert!(Page { shape: ([0.0; 8], 1), ..ps[0].clone() }.unread());
    }
}
