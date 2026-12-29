// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Kleine JavaScript-Helfer: Zwischenablage, Euro-Office-Editor, Craft-Editoren, Tupfer Designer, Noten- und PDF-Ansicht, Diashow.

use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = r#"
export function focus_quiet(el) { el.focus({ preventScroll: true }); }
export function scroll_nearest(el) { el.scrollIntoView({ block: "nearest" }); }

// Liste mit dem Finger herunterziehen, um sie neu zu laden. Zählt nur, wenn die Liste beim Aufsetzen
// ganz oben steht, ebenso was darin für sich rollt (Spalten im Board). `mark` (das Zeichen darüber) bekommt den Weg in --pull, die Drehung in --turn und ab der Schwelle die Klasse `ready`.
export function pull_refresh(list, mark, onPull) {
  const READY = 64, MAX = 96;
  let start = null, pulling = false, way = 0;
  const show = (px) => {
    way = px;
    mark.style.setProperty("--pull", px + "px");
    mark.style.setProperty("--turn", px * 3 + "deg");
    mark.classList.toggle("ready", px >= READY);
    mark.classList.toggle("pulling", pulling);
  };
  const stop = () => { start = null; pulling = false; show(0); };
  const atTop = (el) => {
    for (; el && el !== list; el = el.parentElement) if (el.scrollTop > 0) return false;
    return list.scrollTop <= 0;
  };
  list.addEventListener("touchstart", (e) => {
    stop();
    if (e.touches.length === 1 && atTop(e.target)) start = { x: e.touches[0].clientX, y: e.touches[0].clientY };
  }, { passive: true });
  list.addEventListener("touchmove", (e) => {
    if (!start) return;
    if (e.touches.length !== 1) return stop();
    const dx = e.touches[0].clientX - start.x, dy = e.touches[0].clientY - start.y;
    if (!pulling) {
      if (!dx && !dy) return;
      // Die erste Bewegung entscheidet: nach oben oder zur Seite bleibt es beim normalen Rollen
      if (dy <= Math.abs(dx) || !e.cancelable) return stop();
      pulling = true;
    }
    if (e.cancelable) e.preventDefault();
    // Halber Fingerweg, damit es sich nach Widerstand anfühlt
    show(Math.min(MAX, Math.max(0, dy / 2)));
  }, { passive: false });
  list.addEventListener("touchend", () => {
    const go = pulling && way >= READY;
    stop();
    if (go) onPull();
  });
  list.addEventListener("touchcancel", stop);
}
"#)]
extern "C" {
    /// Fokus setzen, ohne zu rollen
    pub fn focus_quiet(el: &web_sys::Element);
    /// Nur so weit rollen, dass das Element sichtbar ist
    pub fn scroll_nearest(el: &web_sys::Element);
    /// Herunterziehen der Liste mit dem Finger meldet sich über `on_pull`
    pub fn pull_refresh(list: &web_sys::Element, mark: &web_sys::Element, on_pull: &js_sys::Function);
}

#[wasm_bindgen(inline_js = r#"
// Abgelegte Dateien samt Ordnern einlesen. Die Einträge müssen noch während des
// drop-Ereignisses geholt werden; das Durchlaufen der Ordner geht danach.
// Ergebnis: null ohne Ordner, sonst Liste von { path: ["Ordner", "Unter", "datei.pdf"], file } –
// Ordner ohne Datei als { path: [...], file: null }.
export function drop_entries(dt) {
  const items = dt && dt.items ? Array.from(dt.items) : [];
  const entries = items
    .filter((i) => i.kind === "file")
    .map((i) => (i.webkitGetAsEntry ? i.webkitGetAsEntry() : null))
    .filter((e) => e);
  if (!entries.some((e) => e.isDirectory)) return Promise.resolve(null);
  const skip = (n) => n.startsWith(".") || /^(thumbs\.db|desktop\.ini)$/i.test(n);
  const out = [];
  const readAll = (reader) => new Promise((resolve, reject) => {
    const all = [];
    const next = () => reader.readEntries((batch) => {
      if (!batch.length) return resolve(all);
      all.push(...batch);
      next();
    }, reject);
    next();
  });
  const walk = async (entry, parent) => {
    if (skip(entry.name)) return;
    const path = parent.concat([entry.name]);
    if (entry.isDirectory) {
      out.push({ path, file: null });
      const children = await readAll(entry.createReader());
      for (const c of children) await walk(c, path);
    } else {
      const file = await new Promise((resolve, reject) => entry.file(resolve, reject));
      out.push({ path, file });
    }
  };
  return (async () => {
    for (const e of entries) await walk(e, []);
    return out;
  })();
}

// Textfeld so scrollen, dass der Cursor zu sehen ist (nur falls nötig). Wo er steht, verrät der
// Browser nicht; gemessen wird an einer unsichtbaren Kopie mit gleichem Umbruch.
export function reveal_cursor(ta) {
  const cs = getComputedStyle(ta), m = document.createElement("div"), mark = document.createElement("span");
  for (const k of ["fontFamily", "fontSize", "fontWeight", "letterSpacing", "lineHeight", "tabSize",
    "paddingTop", "paddingRight", "paddingBottom", "paddingLeft"]) m.style[k] = cs[k];
  Object.assign(m.style, {
    position: "absolute", visibility: "hidden", top: "0", left: "0", boxSizing: "border-box",
    width: ta.clientWidth + "px", whiteSpace: "pre-wrap", overflowWrap: "break-word",
  });
  mark.textContent = "\u200b";
  m.append(ta.value.slice(0, ta.selectionEnd), mark);
  document.body.appendChild(m);
  const top = mark.offsetTop, height = mark.offsetHeight;
  m.remove();
  // Eine Zeile Abstand zum Rand
  if (top < ta.scrollTop || top + 2 * height > ta.scrollTop + ta.clientHeight) {
    ta.scrollTop = Math.max(0, top - ta.clientHeight / 2);
  }
}

// Vollbild-Ebene über der Bildschirmtastatur enden lassen. Die Browser verkleinern sonst nur den
// sichtbaren Ausschnitt: Die Ebene reicht unter die Tastatur, und beim Schreiben verschiebt sich alles.
// Klasse `keyboard`, solange die Tastatur offen ist.
let unfit = null;
export function keyboard_fit(el) {
  keyboard_unfit();
  // Chrome und Firefox (Android) können das selbst, Safari nicht (dort über visualViewport)
  const meta = document.querySelector("meta[name=viewport]"), old = meta && meta.content;
  if (meta && !old.includes("interactive-widget")) meta.content = old + ", interactive-widget=resizes-content";
  const vv = window.visualViewport;
  const height = () => (vv ? vv.height : window.innerHeight);
  let width = window.innerWidth, tallest = height(), last = tallest, timer = 0;
  const update = () => {
    if (vv && Math.abs(vv.scale - 1) > 0.01) return; // mit zwei Fingern vergrößert
    const h = height();
    if (window.innerWidth !== width) { width = window.innerWidth; tallest = h; } // gedreht
    tallest = Math.max(tallest, h);
    // Kleinere Unterschiede macht die Adressleiste
    el.classList.toggle("keyboard", tallest - h > 120);
    const covered = vv && document.documentElement.clientHeight - h > 120;
    el.style.top = covered ? vv.offsetTop + "px" : "";
    el.style.bottom = covered ? "auto" : "";
    el.style.height = covered ? h + "px" : "";
    if (h < last - 1) {
      // Erst wenn die Tastatur ganz offen ist
      clearTimeout(timer);
      timer = setTimeout(() => {
        const a = document.activeElement;
        if (a instanceof HTMLTextAreaElement && el.contains(a)) reveal_cursor(a);
      }, 150);
    }
    last = h;
  };
  const targets = vv ? [[vv, "resize"], [vv, "scroll"], [window, "resize"]] : [[window, "resize"]];
  for (const [t, e] of targets) t.addEventListener(e, update);
  unfit = () => {
    clearTimeout(timer);
    for (const [t, e] of targets) t.removeEventListener(e, update);
    if (meta) meta.content = old;
  };
}

export function keyboard_unfit() {
  if (unfit) unfit();
  unfit = null;
}

// HTML einsetzen, dabei nur die geänderten Blöcke ersetzen: schnell auch bei langen Texten, und
// Scrollposition und Bilder bleiben
export function patch_html(el, html) {
  const t = document.createElement("template");
  t.innerHTML = html;
  const old = Array.from(el.childNodes), neu = Array.from(t.content.childNodes);
  const max = Math.min(old.length, neu.length);
  let a = 0, z = 0;
  while (a < max && old[a].isEqualNode(neu[a])) a++;
  while (z < max - a && old[old.length - 1 - z].isEqualNode(neu[neu.length - 1 - z])) z++;
  const after = z ? old[old.length - z] : null;
  for (const n of old.slice(a, old.length - z)) n.remove();
  const f = document.createDocumentFragment();
  f.append(...neu.slice(a, neu.length - z));
  el.insertBefore(f, after);
}

export function copy_text(t) {
  if (navigator.clipboard && navigator.clipboard.writeText) {
    return navigator.clipboard.writeText(t).then(() => true, () => false);
  }
  try {
    const ta = document.createElement("textarea");
    ta.value = t; ta.style.position = "fixed"; ta.style.opacity = "0";
    document.body.appendChild(ta); ta.select();
    const ok = document.execCommand("copy");
    ta.remove();
    return Promise.resolve(ok);
  } catch (e) { return Promise.resolve(false); }
}

let editor = null;

export function office_open(scriptUrl, elementId, configJson, onEvent) {
  const start = () => {
    try {
      const cfg = JSON.parse(configJson);
      cfg.events = {
        onAppReady: () => onEvent("ready", ""),
        onDocumentStateChange: (e) => onEvent("state", e && e.data ? "dirty" : "clean"),
        onRequestClose: () => onEvent("close", ""),
        onError: (e) => onEvent("error", String((e && e.data && (e.data.errorDescription || e.data.errorCode)) || "unbekannter Fehler").replace(/<br\s*\/?>/gi, " ")),
      };
      office_close();
      editor = new window.DocsAPI.DocEditor(elementId, cfg);
    } catch (err) { onEvent("error", String(err)); }
  };
  if (window.DocsAPI && window.__bueroOfficeScript === scriptUrl) { start(); return; }
  const s = document.createElement("script");
  s.src = scriptUrl;
  s.onload = () => { window.__bueroOfficeScript = scriptUrl; start(); };
  s.onerror = () => onEvent("error", "Euro-Office ist nicht erreichbar (" + scriptUrl + ")");
  document.head.appendChild(s);
}

let tupferListener = null;

// Meldungen des Tupfer Designers im iframe (gespeichert, Status der Änderungen)
export function tupfer_listen(frameId, onEvent) {
  tupfer_unlisten();
  tupferListener = (e) => {
    const f = document.getElementById(frameId);
    const d = e.data || {};
    if (!f || e.source !== f.contentWindow || d.quelle !== "tupfer") return;
    onEvent(String(d.art || ""), String(d.text || ""), d.geaendert === true);
  };
  window.addEventListener("message", tupferListener);
}

export function tupfer_unlisten() {
  if (tupferListener) {
    window.removeEventListener("message", tupferListener);
    tupferListener = null;
  }
}

// Fragt den Designer, ob es ungespeicherte Änderungen gibt (Antwort über tupfer_listen, art "status")
export function tupfer_ask(frameId) {
  const f = document.getElementById(frameId);
  if (!f || !f.contentWindow) return false;
  f.contentWindow.postMessage({ quelle: "buero", art: "geaendert?" }, "*");
  return true;
}

let craftListener = null;

// Meldungen der Vermittlungsseite der Craft-Editoren (/craft-host/, siehe dort host.js)
export function craft_listen(frameId, onEvent) {
  craft_unlisten();
  craftListener = (e) => {
    const f = document.getElementById(frameId);
    const d = e.data || {};
    if (!f || e.source !== f.contentWindow || d.quelle !== "craft") return;
    onEvent(String(d.art || ""), String(d.text || ""), d.geaendert === true);
  };
  window.addEventListener("message", craftListener);
}

export function craft_unlisten() {
  if (craftListener) {
    window.removeEventListener("message", craftListener);
    craftListener = null;
  }
}

// Fragt nach ungespeicherten Änderungen (Antwort über craft_listen, art "status")
export function craft_ask(frameId) {
  const f = document.getElementById(frameId);
  if (!f || !f.contentWindow) return false;
  f.contentWindow.postMessage({ quelle: "buero", art: "geaendert?" }, "*");
  return true;
}

// Noten-Ansicht (crates/web/notenleser/, liegt als eigener Ordner in dist/): wird erst
// beim ersten Öffnen geladen. Nur eine Ansicht zugleich; notenleser_close baut sie ab.
// onSave(id, bytes, basis) liefert ein Promise mit {version, url} (siehe notenleser.rs); null = nur lesen.
// startJson: {parts, quiet, play, edit} für das erste Lied oder ""; linkFor(id, partsJson, quiet) liefert die
// Adresse eines Links auf das Lied mit diesen Stimmen (partsJson "null" = alle), null = kein Link.
let notenleserView = null;
let notenleserRequest = 0;

export function notenleser_open(root, filesJson, index, soundBase, version, onFileChange, onClose, onError, onSave, startJson, linkFor) {
  notenleser_close();
  const request = ++notenleserRequest;
  // Freigabeseiten (/s/<token>) liegen eine Ebene tiefer; die Ansicht liegt neben index.html
  const base = location.pathname.startsWith("/s/") ? new URL("/", location.href) : document.baseURI;
  import(new URL("notenleser/index.js", base).href)
    .then((m) => {
      if (request !== notenleserRequest) return;
      notenleserView = m.open(root, {
        files: JSON.parse(filesJson),
        index,
        soundBase,
        version,
        onFileChange: (id) => onFileChange(id),
        onClose: () => onClose(),
        onSave: typeof onSave === "function"
          ? (id, bytes, basis) =>
              onSave(id, bytes, basis === null || basis === undefined ? -1 : basis).then((json) => JSON.parse(json))
          : null,
        start: startJson ? JSON.parse(startJson) : null,
        linkFor: typeof linkFor === "function" ? (id, parts, quiet) => linkFor(id, JSON.stringify(parts), quiet) : null,
      });
    })
    .catch((e) => {
      if (request === notenleserRequest) onError("Noten-Ansicht konnte nicht geladen werden: " + (e && e.message ? e.message : e));
    });
}

export function notenleser_close() {
  notenleserRequest++;
  if (notenleserView) {
    const view = notenleserView;
    notenleserView = null;
    try { view.destroy(); } catch (e) { console.warn(e); }
  }
}

// Wie ✕ in der Ansicht: fragt bei ungespeicherten Änderungen nach. false, wenn keine Ansicht offen ist.
export function notenleser_request_close() {
  if (!notenleserView) return false;
  notenleserView.requestClose();
  return true;
}

// Vorschau einer MuseScore-Datei (crates/web/notenleser/vorschau.js), auch mehrere zugleich.
// Liefert eine Nummer für noten_preview_close.
const notenPreviews = new Map();
let notenPreviewNext = 0;

export function noten_preview_open(root, url, onError) {
  const id = ++notenPreviewNext;
  notenPreviews.set(id, null);
  const fail = (m) => { if (notenPreviews.has(id)) onError("Noten können nicht angezeigt werden: " + m); };
  const base = location.pathname.startsWith("/s/") ? new URL("/", location.href) : document.baseURI;
  import(new URL("notenleser/vorschau.js", base).href)
    .then((m) => {
      if (notenPreviews.has(id)) notenPreviews.set(id, m.open(root, { url, onError: fail }));
    })
    .catch((e) => fail(e && e.message ? e.message : e));
  return id;
}

export function noten_preview_close(id) {
  const view = notenPreviews.get(id);
  notenPreviews.delete(id);
  if (view) {
    try { view.destroy(); } catch (e) { console.warn(e); }
  }
}

// PDF-Ansicht (crates/web/pdfansicht/, eigener Ordner in dist/, mit pdf.js): wird erst beim
// ersten Öffnen geladen. pdf_open liefert eine Nummer für pdf_close; mehrere Ansichten zugleich gehen.
// onClose: nur bei fullscreen (Ansicht existiert nur als Vollbild), sonst null.
const pdfViews = new Map();
let pdfNext = 0;

export function pdf_open(root, url, title, key, fullscreen, downloadUrl, onClose, onError) {
  const id = ++pdfNext;
  pdfViews.set(id, null);
  const base = location.pathname.startsWith("/s/") ? new URL("/", location.href) : document.baseURI;
  import(new URL("pdfansicht/index.js", base).href)
    .then((m) => {
      if (!pdfViews.has(id)) return;
      pdfViews.set(id, m.open(root, {
        url, title, key, fullscreen, downloadUrl,
        onClose: typeof onClose === "function" ? () => onClose() : null,
      }));
    })
    .catch((e) => {
      if (pdfViews.has(id)) onError("PDF-Ansicht konnte nicht geladen werden: " + (e && e.message ? e.message : e));
    });
  return id;
}

export function pdf_close(id) {
  const view = pdfViews.get(id);
  pdfViews.delete(id);
  if (view) {
    try { view.destroy(); } catch (e) { console.warn(e); }
  }
}

// Vollbild der PDF-Ansicht innerhalb von el einschalten; false, wenn dort (noch) keine ist
export function pdf_full(el) {
  const root = el.querySelector(".pv-root");
  if (!root) return false;
  root.dispatchEvent(new Event("pv-vollbild"));
  return true;
}

// Vorschaurahmen im Vollbild (components/vollbild.rs). Die Ebene selbst macht die Klasse
// „full“; dazu kommt das Vollbild des Browsers, wo es geht. onExit: von außen beendet (Esc).
let frameOff = null;

export function frame_full(el, onExit) {
  frame_unfull();
  const current = () => document.fullscreenElement || document.webkitFullscreenElement;
  const leave = () => {
    if (current() !== el) return;
    try {
      const p = (document.exitFullscreen || document.webkitExitFullscreen).call(document);
      if (p && p.catch) p.catch(() => {});
    } catch (e) {}
  };
  let active = true;
  let was = false;
  const change = () => {
    const on = current() === el;
    if (was && !on) { frame_unfull(); onExit(); }
    was = on;
  };
  const key = (e) => {
    if (e.key !== "Escape") return;
    e.preventDefault();
    e.stopImmediatePropagation();
    frame_unfull();
    onExit();
  };
  document.addEventListener("fullscreenchange", change);
  document.addEventListener("webkitfullscreenchange", change);
  window.addEventListener("keydown", key, true);
  frameOff = () => {
    active = false;
    document.removeEventListener("fullscreenchange", change);
    document.removeEventListener("webkitfullscreenchange", change);
    window.removeEventListener("keydown", key, true);
    leave();
  };
  const req = el.requestFullscreen || el.webkitRequestFullscreen;
  if (!req) return;
  try {
    const p = req.call(el, { navigationUI: "hide" });
    // Schon wieder beendet, bevor der Browser umgeschaltet hat
    if (p && p.then) p.then(() => { if (!active) leave(); }, () => {});
  } catch (e) {}
}

export function frame_unfull() {
  const off = frameOff;
  frameOff = null;
  if (off) off();
}

// Diashow (crates/web/diashow/): wird erst beim ersten Öffnen geladen. Nur eine zugleich.
// itemsJson: [{id, title, kind, url, thumb}]; onChange(id) bei jedem Wechsel.
let diashowView = null;
let diashowRequest = 0;

export function diashow_open(root, itemsJson, index, play, onChange, onClose, onError) {
  diashow_close();
  const request = ++diashowRequest;
  const base = location.pathname.startsWith("/s/") ? new URL("/", location.href) : document.baseURI;
  import(new URL("diashow/index.js", base).href)
    .then((m) => {
      if (request !== diashowRequest) return;
      diashowView = m.open(root, {
        items: JSON.parse(itemsJson), index, play,
        onChange: (id) => onChange(id),
        onClose: () => onClose(),
      });
    })
    .catch((e) => {
      if (request === diashowRequest) onError("Diashow konnte nicht geladen werden: " + (e && e.message ? e.message : e));
    });
}

export function diashow_close() {
  diashowRequest++;
  if (diashowView) {
    const view = diashowView;
    diashowView = null;
    try { view.destroy(); } catch (e) { console.warn(e); }
  }
}

export function office_close() {
  if (editor) {
    try { editor.destroyEditor(); } catch (e) {}
    editor = null;
  }
}
"#)]
extern "C" {
    pub fn keyboard_fit(overlay: &web_sys::Element);
    pub fn keyboard_unfit();
    pub fn patch_html(el: &web_sys::Element, html: &str);
    pub fn reveal_cursor(textarea: &web_sys::HtmlTextAreaElement);
    fn copy_text(t: &str) -> js_sys::Promise;
    pub fn drop_entries(dt: &web_sys::DataTransfer) -> js_sys::Promise;
    pub fn office_open(script_url: &str, element_id: &str, config_json: &str, on_event: &js_sys::Function);
    pub fn office_close();
    pub fn craft_listen(frame_id: &str, on_event: &js_sys::Function);
    pub fn craft_unlisten();
    pub fn craft_ask(frame_id: &str) -> bool;
    pub fn tupfer_listen(frame_id: &str, on_event: &js_sys::Function);
    pub fn tupfer_unlisten();
    pub fn tupfer_ask(frame_id: &str) -> bool;
    #[allow(clippy::too_many_arguments)]
    pub fn notenleser_open(
        root: &web_sys::Element,
        files_json: &str,
        index: usize,
        sound_base: &str,
        version: &str,
        on_file_change: &js_sys::Function,
        on_close: &js_sys::Function,
        on_error: &js_sys::Function,
        on_save: &JsValue,
        start_json: &str,
        link_for: &JsValue,
    );
    pub fn notenleser_close();
    pub fn notenleser_request_close() -> bool;
    pub fn noten_preview_open(root: &web_sys::Element, url: &str, on_error: &js_sys::Function) -> u32;
    pub fn noten_preview_close(id: u32);
    #[allow(clippy::too_many_arguments)]
    pub fn pdf_open(
        root: &web_sys::Element,
        url: &str,
        title: &str,
        key: &str,
        fullscreen: bool,
        download_url: &str,
        on_close: &JsValue,
        on_error: &js_sys::Function,
    ) -> u32;
    pub fn pdf_close(id: u32);
    pub fn pdf_full(el: &web_sys::Element) -> bool;
    pub fn frame_full(el: &web_sys::Element, on_exit: &js_sys::Function);
    pub fn frame_unfull();
    pub fn diashow_open(
        root: &web_sys::Element,
        items_json: &str,
        index: usize,
        play: bool,
        on_change: &js_sys::Function,
        on_close: &js_sys::Function,
        on_error: &js_sys::Function,
    );
    pub fn diashow_close();
}

/// Text in die Zwischenablage kopieren; `true` bei Erfolg.
pub async fn copy(text: &str) -> bool {
    wasm_bindgen_futures::JsFuture::from(copy_text(text))
        .await
        .map(|v| v.as_bool().unwrap_or(false))
        .unwrap_or(false)
}
