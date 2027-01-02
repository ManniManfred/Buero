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
// denselben Sammlungen (Speichern unter, Export als PDF …). Nach dem Namen für „Speichern unter“
// fragt diese Seite: Im Browser schicken die Editoren dabei nur den bisherigen Namen. Ohne
// Verbindung wird die Speicherung vorgemerkt (pending.js) und später hochgeladen.
//
// Meldungen an die Oberfläche: {quelle: "craft", art, text, geaendert}
//   art: "bereit" | "titel" | "gespeichert" | "vorgemerkt" | "konflikt" | "fehler" | "status"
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
let editorName = ""; // Dateiname, unter dem der Editor „Speichern“ meldet – von „Speichern unter“ hier erfährt er nichts
let currentName = ""; // Dateiname, unter dem das Dokument in Büro liegt
let currentTitle = ""; // Titel dazu, wie ihn die Oberfläche zeigt
let currentDoc = docId; // null: ohne Verbindung unter neuem Namen gespeichert, Nummer noch unbekannt
let cancelledName = ""; // abgebrochenes oder gescheitertes „Speichern unter“, das der Editor für erledigt hält
let basis = null; // Version, auf der die Bearbeitung beruht
let dirty = false;
let unsaved = false; // Speichern ist fehlgeschlagen – der Editor hält das Dokument trotzdem für gespeichert
let saving = Promise.resolve(); // Speicherungen nacheinander: jede braucht die Version der vorigen

const APPS = {
  wordcraft: ["docx", "docm", "dotx", "dotm", "doc", "odt", "rtf"],
  gridcraft: ["xlsx", "xlsm", "xltx"],
  deckcraft: ["pptx", "potx", "ppsx", "ppt", "pot", "pps", "deckcraft"],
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
    currentName = editorName = doc.original_filename;
    currentTitle = doc.title || stem(currentName);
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
    frame.contentWindow.postMessage({ type: `${app}:open`, name: editorName, bytes }, location.origin, [bytes]);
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

// GridCraft (0.20.0) meldet „Speichern unter“ wie „Speichern“, ohne `saveAs`. Gemeint ist es bei F12 und
// Strg+Umschalt+S sowie bei einem Klick auf der Seite „File › Save As“ – die nennt uiInspect().
let saveAsMeant = Promise.resolve(false);

function watchSaveAs() {
  const w = frame.contentWindow;
  const onPage = () => {
    const api = w.gridcraft;
    if (!api || !api.uiInspect) return Promise.resolve(false);
    const late = new Promise((resolve) => setTimeout(resolve, 3000, false));
    return Promise.race([api.uiInspect().then((ui) => ui.backstage === "saveAs", () => false), late]);
  };
  w.addEventListener("pointerdown", () => { saveAsMeant = onPage(); }, true);
  w.addEventListener("keydown", (e) => {
    const cmd = e.ctrlKey || e.metaKey;
    if (e.key === "F12" && !cmd && !e.shiftKey && !e.altKey) saveAsMeant = Promise.resolve(true);
    else if (cmd && !e.altKey && e.key.toLowerCase() === "s") saveAsMeant = Promise.resolve(e.shiftKey);
    else if (e.key === "Enter" || e.key === " ") saveAsMeant = onPage();
  }, true);
}

function sameName(a, b) {
  return a.localeCompare(b, undefined, { sensitivity: "accent" }) === 0;
}

// Auf welcher Version die Bearbeitung beruht, nachdem Vorgemerktes hochgeladen wurde (hier oder von der Oberfläche)
function uploaded(versions) {
  const v = versions[currentDoc];
  if (currentDoc && v && basis !== null) basis = Math.max(basis, v);
}

if ("BroadcastChannel" in window) {
  new BroadcastChannel("buero-pending").addEventListener("message", (e) => uploaded(e.data || {}));
}

function stem(name) {
  const ext = extension(name);
  return ext ? name.slice(0, -ext.length - 1) : name;
}

// Gleichnamiges Dokument in den Sammlungen, in denen das neue landet (sonst im Eingang)
async function findSameName(filename) {
  const collections = (doc.collection_ids || []).length ? doc.collection_ids : [null];
  const r = await fetch("/api/documents/same-name", {
    method: "POST",
    headers: { ...headers(), "Content-Type": "application/json" },
    body: JSON.stringify(collections.map((collection_id) => ({ filename, collection_id }))),
  });
  if (!r.ok) throw new Error(`Fehler ${r.status}`);
  const found = (await r.json()).filter(Boolean);
  return found.find((d) => d.id === currentDoc) || found[0] || null;
}

// Tastatur zurück an den Editor: an das Element, das sie vorher hatte, sonst an die Zeichenfläche
// (den Rahmen allein zu fokussieren genügt nicht, GridCraft bekäme dann keine Tasten)
function focusEditor(element) {
  const d = frame.contentDocument;
  frame.focus();
  const target = element && element !== d.body && element.isConnected ? element : d.querySelector("canvas");
  if (target) target.focus({ preventScroll: true });
}

// Fragt nach dem Namen für „Speichern unter“. Ergebnis: {name, existing} oder null (abgebrochen);
// existing: gleichnamiges Dokument, das nach Rückfrage eine neue Version bekommt.
function askName(suggested, ext) {
  const dialog = document.getElementById("save-as");
  const input = document.getElementById("save-as-name");
  const note = document.getElementById("save-as-note");
  const ok = document.getElementById("save-as-ok");
  const suffix = ext ? "." + ext : "";
  let found = null; // {name, existing}: Rückfrage steht im Dialog
  const own = ext.toLowerCase() === "deckcraft" ? " Für PowerPoint im Menü „File › Save As“ den Typ .pptx wählen." : "";
  const reset = () => {
    found = null;
    ok.disabled = false;
    ok.textContent = "Speichern";
    note.className = "";
    note.textContent = ((doc.collection_ids || []).length
      ? "Das neue Dokument kommt in dieselben Sammlungen."
      : "Das neue Dokument kommt in den Eingang.") + own;
  };
  document.getElementById("save-as-ext").textContent = suffix;
  input.value = suggested;
  reset();
  const focused = frame.contentDocument.activeElement;
  return new Promise((resolve) => {
    const done = (result) => {
      dialog.onclose = null;
      dialog.close();
      focusEditor(focused);
      resolve(result);
    };
    dialog.onclose = () => done(null); // Esc
    document.getElementById("save-as-cancel").onclick = () => done(null);
    input.oninput = reset;
    dialog.querySelector("form").onsubmit = async (e) => {
      e.preventDefault();
      if (ok.disabled) return;
      if (found) return done(found);
      let base = input.value.replace(/[\\/:*?"<>|\u0000-\u001f]/g, "-").trim();
      if (suffix && base.toLowerCase().endsWith(suffix.toLowerCase())) base = base.slice(0, -suffix.length).trim();
      if (!base) {
        note.className = "warn";
        note.textContent = "Bitte einen Namen eingeben.";
        return;
      }
      const name = base + suffix;
      const typed = input.value;
      ok.disabled = true;
      // Ohne Verbindung nicht prüfbar: dann wird vorgemerkt
      const existing = await findSameName(name).catch(() => null);
      if (!dialog.open || input.value !== typed) return;
      if (!existing) return done({ name, existing: null });
      found = { name, existing };
      ok.disabled = false;
      ok.textContent = "Als neue Version speichern";
      note.className = "warn";
      note.textContent = `„${name}“ gibt es hier schon. Als neue Version davon speichern oder einen anderen Namen eingeben?`;
    };
    dialog.showModal();
    input.focus();
    input.select();
  });
}

async function save({ name, saveAs, bytes, export: isExport, id, wasDirty }) {
  name = String(name || "Dokument");
  const sentName = name;
  let existing = null;
  if (!isExport && cancelledName && sameName(name, cancelledName)) saveAs = true;
  if (saveAs) {
    // Der Editor hält das Dokument schon für gespeichert, auch wenn hier noch abgebrochen wird
    unsaved = unsaved || wasDirty;
    const suggested = sameName(name, editorName) ? `${currentTitle} (Kopie)` : stem(name);
    const answer = await askName(suggested, extension(name));
    if (!answer) {
      if (!sameName(name, editorName)) cancelledName = name;
      return;
    }
    name = answer.name;
    existing = answer.existing;
  }
  const blob = new Blob([bytes]);
  // Früher Vorgemerktes zuerst, sonst würde die ältere Fassung später zur neuesten Version
  const earlier = (await pending.count().catch(() => 0)) ? await pending.flush("", token).catch(() => null) : null;
  if (earlier) {
    uploaded(earlier.versions);
    earlier.notes.forEach((n) => tell("konflikt", n));
  }
  // Speichern des geöffneten Dokuments: neue Version; alles andere: neues Dokument
  const isCurrent = !saveAs && !isExport && sameName(name, editorName);
  if (isCurrent) name = currentName;
  const asVersion = !!currentDoc && (saveAs ? !!existing && existing.id === currentDoc : isCurrent);
  const meta = asVersion
    ? { doc: currentDoc, name, kind: "version", basis }
    : { doc: currentDoc || docId, name, kind: "new", collections: doc.collection_ids || [] };
  // Der Editor führt das Dokument jetzt unter `sentName`, in Büro heißt es `name`
  const switchTo = (newId, version) => {
    currentDoc = newId;
    basis = version;
    currentName = name;
    if (saveAs) {
      currentTitle = stem(name);
      editorName = sentName;
      cancelledName = "";
      tell("titel", currentTitle);
    }
  };
  const stored = () => {
    if (!isExport) unsaved = false;
    if (id !== undefined && id !== null) frame.contentWindow.postMessage({ type: `${app}:saved`, id }, location.origin);
    show("");
  };
  const failed = (text) => {
    if (!isExport) unsaved = true;
    if (saveAs && !sameName(sentName, editorName)) cancelledName = sentName;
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
    stored();
    if (asVersion) {
      switchTo(currentDoc, res.version);
      tell("gespeichert", conflict
        ? "Als neue Version gespeichert – eine inzwischen neuere bleibt unter „Versionen“ erhalten"
        : "Als neue Version gespeichert");
    } else {
      const d = Array.isArray(res) ? res[0] && res[0].document : res;
      if ((saveAs || isCurrent) && d) switchTo(d.id, d.version);
      tell("gespeichert", Array.isArray(res) && res[0] && res[0].new_version
        ? `„${name}“ als neue Version gespeichert`
        : `„${name}“ als neues Dokument gespeichert`);
    }
  } catch (e) {
    if (!(e instanceof TypeError) || !pending.supported()) return failed(e.message || e);
    // Keine Verbindung: vormerken
    try {
      await pending.queue(meta, bytes);
      stored();
      if (saveAs && !asVersion) switchTo(null, null);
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
      if (app === "gridcraft") {
        saveOpenCell();
        watchSaveAs();
      }
      openInEditor();
    } else if (what === "save" && d.bytes) {
      const meant = saveAsMeant;
      saveAsMeant = Promise.resolve(false);
      const wasDirty = dirty; // „nicht mehr geändert“ meldet der Editor erst nach der Datei
      saving = saving.then(async () => {
        const saveAs = d.saveAs === true || (!d.export && sameName(String(d.name || ""), editorName) && await meant);
        await save({ ...d, saveAs, wasDirty });
      }).catch((err) => {
        unsaved = true;
        fail(`Speichern fehlgeschlagen: ${err.message || err}`);
      });
    } else if (what === "dirty") {
      dirty = d.dirty === true;
      tell("geaendert", "", { geaendert: dirty });
    } else if (what === "failed" && d.id === undefined) fail(`Der Editor startet nicht: ${d.error || "unbekannter Fehler"}`);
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
