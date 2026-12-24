// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp
//
// Vermittlungsseite für die Craft-Editoren (WordCraft, GridCraft, DeckCraft).
//
// Die Oberfläche bettet diese Seite ein (`/craft-host/?doc=<id>#token=…`), sie selbst den
// Editor unter `/webapps/<app>/<version>/?host=parent`. Weil beide vom Server kommen, haben
// sie denselben Ursprung – das verlangt die Host-Anbindung der Craft-Apps. So klappt es auch
// im Desktop-Client, dessen Oberfläche einen eigenen Ursprung hat.
//
// Ablauf: Dokument und Datei über die API laden, dem Editor geben (`<app>:open`). Speichert der
// Editor (`<app>:save`), wird daraus eine neue Version des Dokuments – oder ein neues Dokument in
// denselben Sammlungen (Speichern unter, Export als PDF …). Ohne Verbindung wird die Speicherung
// vorgemerkt (pending.js) und später hochgeladen.
//
// Meldungen an die Oberfläche: {quelle: "craft", art, text, geaendert}
//   art: "bereit" | "gespeichert" | "vorgemerkt" | "konflikt" | "fehler" | "status"
// Von der Oberfläche: {quelle: "buero", art: "geaendert?"}

import * as pending from "./pending.js";

const params = new URLSearchParams(location.search);
const docId = Number(params.get("doc"));
const token = new URLSearchParams(location.hash.slice(1)).get("token") || "";
// Token nicht in der Adresse stehen lassen (Verlauf, Weitergabe)
if (location.hash) history.replaceState(null, "", location.pathname + location.search);

const statusEl = document.getElementById("status");
let frame = null;
let app = "";
let doc = null; // Details des Dokuments
let currentName = ""; // Dateiname, unter dem der Editor „Speichern“ meldet
let currentDoc = docId;
let basis = null; // Version, auf der die Bearbeitung beruht
let dirty = false;
let unsaved = false; // Speichern ist fehlgeschlagen – der Editor hält das Dokument trotzdem für gespeichert
let saving = Promise.resolve(); // Speicherungen nacheinander: jede braucht die Version der vorigen

const APPS = {
  wordcraft: ["docx", "docm", "dotx", "dotm", "doc", "odt", "rtf"],
  gridcraft: ["xlsx", "xlsm", "xltx"],
  deckcraft: ["pptx", "potx", "ppsx", "ppt", "pot", "pps"],
};

function tell(art, text, extra) {
  if (window.parent !== window) {
    window.parent.postMessage({ quelle: "craft", art, text: text || "", ...(extra || {}) }, "*");
  }
}

function show(text, error) {
  statusEl.textContent = text;
  statusEl.className = error ? "error" : "";
  statusEl.hidden = !text;
}

function fail(text) {
  show(text, true);
  tell("fehler", text);
}

function headers() {
  return token ? { Authorization: "Bearer " + token } : {};
}

async function getJson(path) {
  const r = await fetch(path, { headers: headers() });
  if (!r.ok) {
    let msg = `Fehler ${r.status}`;
    try { msg = (await r.json()).error || msg; } catch (e) { /* kein JSON */ }
    throw new Error(msg);
  }
  return r.json();
}

function extension(name) {
  const i = name.lastIndexOf(".");
  return i > 0 ? name.slice(i + 1).toLowerCase() : "";
}

function appFor(name) {
  const ext = extension(name);
  return Object.keys(APPS).find((a) => APPS[a].includes(ext)) || "";
}

async function start() {
  if (!docId) return fail("Kein Dokument angegeben");
  try {
    // Erst Vorgemerktes hochladen, damit die Datei unten schon der neueste Stand ist
    if (navigator.onLine !== false) {
      const r = await pending.flush("", token).catch(() => null);
      if (r && r.uploaded) tell("gespeichert", `${r.uploaded} vorgemerkte Speicherung(en) hochgeladen`);
      if (r) r.notes.forEach((n) => tell("konflikt", n));
    }
    const [features, detail] = await Promise.all([getJson("/api/features"), getJson(`/api/documents/${docId}`)]);
    doc = detail;
    app = params.get("app") || appFor(doc.original_filename);
    const version = (features.webapps || {})[app];
    if (!app || !version) return fail("Für diesen Dateityp ist kein Editor eingerichtet");
    currentName = doc.original_filename;
    basis = doc.version;
    frame = document.createElement("iframe");
    frame.title = doc.title;
    frame.allow = "clipboard-read; clipboard-write; fullscreen; local-fonts";
    frame.src = `/webapps/${app}/${encodeURIComponent(version)}/index.html?host=parent`;
    document.body.appendChild(frame);
    show(`${({ wordcraft: "WordCraft", gridcraft: "GridCraft", deckcraft: "DeckCraft" })[app]} wird geladen …`);
  } catch (e) {
    fail(navigator.onLine === false
      ? "Keine Verbindung – dieses Dokument ist nicht offline gespeichert"
      : String(e.message || e));
  }
}

async function openInEditor() {
  try {
    const r = await fetch(`/api/documents/${docId}/file?v=${doc.version}`, { headers: headers() });
    if (!r.ok) throw new Error(r.status === 503 ? "Datei ist nicht offline gespeichert" : `Datei nicht ladbar (Fehler ${r.status})`);
    const bytes = await r.arrayBuffer();
    frame.contentWindow.postMessage({ type: `${app}:open`, name: currentName, bytes }, location.origin, [bytes]);
    show("");
    tell("bereit", app);
  } catch (e) {
    fail(String(e.message || e));
  }
}

// GridCraft meldet „geändert“ erst, wenn eine Zelle übernommen ist. Eine noch offene Eingabe steht
// nur in seiner Schnittstelle (`window.gridcraft`, siehe dessen HOSTING.md).
async function openCell() {
  const api = app === "gridcraft" && frame && frame.contentWindow.gridcraft;
  if (!api || !api.uiInspect) return false;
  return api.uiInspect().then((ui) => !!ui.editor, () => false);
}

// Strg+S wirkt in GridCraft nicht, solange eine Zelle bearbeitet wird: hier übernehmen und speichern.
// Wenn openCell() antwortet, hat GridCraft die Taste schon verarbeitet – so wird nicht doppelt gespeichert.
function saveOpenCell() {
  frame.contentWindow.addEventListener("keydown", async (e) => {
    if (!(e.ctrlKey || e.metaKey) || e.shiftKey || e.altKey || e.repeat || e.key.toLowerCase() !== "s") return;
    if (!(await openCell())) return;
    try {
      await frame.contentWindow.gridcraft.execute("file.save", {});
    } catch (err) {
      // z. B. unvollständige Formel: den Grund zeigt GridCraft selbst, die Eingabe bleibt offen
      tell("fehler", "Nicht gespeichert – die Zelle lässt sich so nicht übernehmen");
    }
  }, true);
}

function sameName(a, b) {
  return a.localeCompare(b, undefined, { sensitivity: "accent" }) === 0;
}

// Auf welcher Version die Bearbeitung beruht, nachdem Vorgemerktes hochgeladen wurde (hier oder von der Oberfläche)
function uploaded(versions) {
  const v = versions[currentDoc];
  if (v && basis !== null) basis = Math.max(basis, v);
}

if ("BroadcastChannel" in window) {
  new BroadcastChannel("buero-pending").addEventListener("message", (e) => uploaded(e.data || {}));
}

async function save({ name, saveAs, bytes, export: isExport }) {
  name = String(name || "Dokument");
  const blob = new Blob([bytes]);
  // Früher Vorgemerktes zuerst, sonst würde die ältere Fassung später zur neuesten Version
  const earlier = (await pending.count().catch(() => 0)) ? await pending.flush("", token).catch(() => null) : null;
  if (earlier) {
    uploaded(earlier.versions);
    earlier.notes.forEach((n) => tell("konflikt", n));
  }
  // Speichern des geöffneten Dokuments: neue Version; alles andere: neues Dokument
  const asVersion = !saveAs && !isExport && sameName(name, currentName);
  const meta = asVersion
    ? { doc: currentDoc, name, kind: "version", basis }
    : { doc: currentDoc, name, kind: "new", collections: doc.collection_ids || [] };
  const failed = (text) => {
    if (!isExport) unsaved = true;
    fail(`Speichern fehlgeschlagen: ${text}`);
  };
  try {
    if (earlier && earlier.offline) throw new TypeError("offline");
    let r = await pending.upload("", token, meta, blob);
    let conflict = false;
    if (r.status === 409 && asVersion) {
      // Inzwischen neuere Version auf dem Server: trotzdem speichern, die andere bleibt in den Versionen
      conflict = true;
      r = await pending.upload("", token, { ...meta, basis: null }, blob);
    }
    if (pending.unreachable(r)) throw new TypeError("offline");
    if (!r.ok) {
      let msg = `Fehler ${r.status}`;
      try { msg = (await r.json()).error || msg; } catch (e) { /* kein JSON */ }
      return failed(msg);
    }
    const res = await r.json();
    if (!isExport) unsaved = false;
    show("");
    if (asVersion) {
      basis = res.version;
      tell("gespeichert", conflict
        ? "Als neue Version gespeichert – eine inzwischen neuere bleibt unter „Versionen“ erhalten"
        : "Als neue Version gespeichert");
    } else {
      const d = Array.isArray(res) ? res[0] && res[0].document : res;
      if (saveAs && d) {
        currentDoc = d.id;
        currentName = name;
        basis = d.version;
      }
      tell("gespeichert", Array.isArray(res) && res[0] && res[0].new_version
        ? `„${name}“ als neue Version gespeichert`
        : `„${name}“ als neues Dokument gespeichert`);
    }
  } catch (e) {
    if (!(e instanceof TypeError) || !pending.supported()) return failed(e.message || e);
    // Keine Verbindung: vormerken
    try {
      await pending.queue(meta, bytes);
      if (!isExport) unsaved = false;
      show("");
      tell("vorgemerkt", `Keine Verbindung – „${name}“ wird hochgeladen, sobald der Server wieder erreichbar ist`);
    } catch (err) {
      failed(`keine Verbindung, und vormerken ging nicht: ${err.message || err}`);
    }
  }
}

window.addEventListener("message", (e) => {
  const d = e.data || {};
  if (frame && e.source === frame.contentWindow && e.origin === location.origin && typeof d.type === "string") {
    const [from, what] = d.type.split(":");
    if (from !== app) return;
    if (what === "ready") {
      if (app === "gridcraft") saveOpenCell();
      openInEditor();
    } else if (what === "save" && d.bytes) saving = saving.then(() => save(d));
    else if (what === "dirty") {
      dirty = d.dirty === true;
      tell("geaendert", "", { geaendert: dirty });
    } else if (what === "failed") fail(`Der Editor startet nicht: ${d.error || "unbekannter Fehler"}`);
    return;
  }
  if (e.source === window.parent && d.quelle === "buero" && d.art === "geaendert?") {
    const status = (open) => tell("status", "", { geaendert: dirty || unsaved || open });
    if (dirty || unsaved) status(false);
    else {
      // Die Oberfläche wartet 800 ms; antwortet der Editor nicht rechtzeitig, lieber nachfragen
      const late = new Promise((resolve) => setTimeout(resolve, 500, true));
      Promise.race([openCell(), late]).then(status);
    }
  }
});

window.addEventListener("beforeunload", (e) => {
  if ((dirty || unsaved) && window.parent === window) e.preventDefault();
});

start();
