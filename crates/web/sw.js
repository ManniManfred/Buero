// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp
//
// Service Worker der Weboberfläche: macht die App offline nutzbar und zeigt Push-Benachrichtigungen.
//
// Caches:
// - APP: Dateien der Oberfläche (index.html, WebAssembly, Ansichten). Online immer
//   frisch vom Server, offline aus dem Cache. Sind Dokumente offline gespeichert,
//   lädt `precache` die Dateien der Oberfläche vor (Liste vom Server; `lazy` erst beim Öffnen).
// - API: zuletzt geladene Stammdaten (Sammlungen, Tags, Anmeldestatus, …).
// - DOCS: offline gespeicherte Dokumente samt Verzeichnis INDEX. Befüllt wird er von
//   der Oberfläche (src/offline.rs), hier wird nur gelesen.
// - WEBAPPS: Craft-Editoren (/webapps/<app>/<version>/…). Eine Adresse gehört zu genau einer
//   Version, also Cache zuerst. Gefüllt beim ersten Öffnen eines Editors; alte Versionen
//   räumt das Vorladen der Oberfläche weg.
// - buero-pending: ohne Verbindung gespeicherte Dokumente (craft-host/pending.js), hier unbeteiligt.
//
// Fremde Pfade (/tupfer, /mcp, /desktop, Freigaben, alles außer GET) gehen unverändert
// an den Server.

const APP = "buero-app";
const API = "buero-api";
const DOCS = "buero-offline";
const WEBAPPS = "buero-webapps";
const INDEX = "/__offline/index.json";
const MANIFEST = "/__app/manifest.json";
const TIMEOUT_MS = 8000;

// Stammdaten, die offline aus dem Cache kommen dürfen
const META = new Set([
  "/api/auth/status",
  "/api/auth/file-key",
  "/api/collections",
  "/api/tags",
  "/api/persons",
  "/api/stats",
  "/api/features",
  "/api/dashboard",
  "/api/public/branding",
  "/api/public/branding/logo",
]);
const DOC_RE = /^\/api\/documents\/(\d+)(?:\/(file|thumbnail|preview|text|links|email))?$/;
const PASS = [/^\/api\//, /^\/mcp/, /^\/tupfer/, /^\/desktop/, /^\/notenleser\/sounds\//, /^\/sw\.js$/];

self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (e) => e.waitUntil(self.clients.claim()));

self.addEventListener("message", (e) => {
  const d = e.data || {};
  if (d.type === "precache") {
    e.waitUntil(precache().then(
      (r) => reply(e, { ok: true, ...r }),
      (err) => reply(e, { ok: false, error: String(err && err.message || err) }),
    ));
  } else if (d.type === "clear-app") {
    e.waitUntil(caches.delete(APP).then(() => reply(e, { ok: true })));
  }
});

// ---------------------------------------------------------------------------
// Push-Benachrichtigungen (Inhalt: crates/server/src/push.rs, An- und Abmelden: src/push.rs)

// Immer etwas anzeigen: Bleibt eine Nachricht unsichtbar, entzieht der Browser die Erlaubnis
self.addEventListener("push", (e) => {
  let m = {};
  try { m = e.data ? e.data.json() : {}; } catch (err) { /* unlesbar */ }
  const options = {
    body: m.body || "",
    icon: "/icons/icon-192.png",
    badge: "/icons/badge-96.png",
    lang: "de",
    data: { url: m.url || "/" },
  };
  if (m.tag) Object.assign(options, { tag: m.tag, renotify: true });
  // Erinnerung an eine Aufgabe; Browser ohne Knöpfe (z. B. iPhone) lassen sie weg
  if (m.todo) {
    options.data.todo = m.todo;
    options.actions = [{ action: "done", title: "Erledigt" }, { action: "later", title: "In 1 Stunde" }];
  }
  e.waitUntil(self.registration.showNotification(m.title || "Büro", options));
});

// Knopf in der Erinnerung. Der Schlüssel aus der Nachricht gilt nur für diese Aufgabe.
async function todoAction(n, action) {
  let error = "Keine Verbindung zum Server";
  try {
    const r = await fetch("/api/public/todo-action", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ key: n.data.todo, action }),
    });
    if (r.ok) {
      const all = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
      return all.forEach((c) => c.postMessage({ type: "todos" }));
    }
    error = ((await r.json().catch(() => ({}))).error) || `Fehler ${r.status}`;
  } catch (e) { /* offline */ }
  // Nicht still scheitern: Antippen öffnet die Aufgabe
  const what = action === "done" ? "Nicht als erledigt gespeichert" : "Nicht verschoben";
  await self.registration.showNotification(what, {
    body: `${n.body}\n${error}`, icon: n.icon, badge: n.badge, lang: "de", tag: n.tag, data: { url: n.data.url },
  });
}

// Angetippt: ein offenes Büro nach vorn holen, sonst öffnen. Firefox auf Android öffnet dabei je
// nach Version keine Seite, sondern kommt nur selbst nach vorn. Deshalb liegt das Ziel zusätzlich
// im Cache; die Oberfläche holt es ab, sobald sie sichtbar wird (src/push.rs).
self.addEventListener("notificationclick", (e) => {
  e.notification.close();
  if (e.action && (e.notification.data || {}).todo) {
    e.waitUntil(todoAction(e.notification, e.action));
    return;
  }
  const url = new URL((e.notification.data || {}).url || "/", self.location.origin);
  if (url.origin !== self.location.origin) return;
  const saved = caches.open("buero-open")
    .then((c) => c.put("/__open", new Response(JSON.stringify({ hash: url.hash, at: Date.now() }))))
    .catch(() => {});
  const shown = (async () => {
    const all = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
    // Nur die Oberfläche selbst: keine Freigabeseiten, keine eingebetteten Editoren
    const open = all.find((c) => c.frameType === "top-level" && new URL(c.url).pathname === "/");
    if (!open) return self.clients.openWindow(url.href);
    open.postMessage({ type: "open", hash: url.hash });
    return open.focus().catch(() => self.clients.openWindow(url.href));
  })().catch((err) => console.warn("Benachrichtigung öffnen:", err));
  e.waitUntil(Promise.all([saved, shown]));
});

function reply(e, msg) {
  if (e.ports && e.ports[0]) e.ports[0].postMessage(msg);
}

self.addEventListener("fetch", (e) => {
  const req = e.request;
  // Nicht abfangen: alles außer GET und die Abfragen beim Offline-Speichern selbst
  if (req.method !== "GET" || req.headers.has("X-Buero-Sync")) return;
  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return;
  const p = url.pathname;

  const doc = p.match(DOC_RE);
  if (doc) return e.respondWith(documentPart(req, url, Number(doc[1]), doc[2] || "detail"));
  if (p === "/api/documents") return e.respondWith(documentList(req, url));
  if (META.has(p)) return e.respondWith(networkFirst(req, API, p, true));
  if (PASS.some((r) => r.test(p))) return;
  if (p.startsWith("/webapps/")) return e.respondWith(cacheFirst(req, WEBAPPS, p));
  // Vermittlungsseite der Craft-Editoren (eigene index.html, nicht die der Oberfläche)
  if (p.startsWith("/craft-host/")) return e.respondWith(networkFirst(req, APP, p.endsWith("/") ? p + "index.html" : p, false));
  // Eigene Seite, darf die gespeicherte Startseite nicht ersetzen
  if (p === "/licenses.html") return e.respondWith(networkFirst(req, APP, p, false));
  // Oberfläche (auch Freigabeseiten /s/…: dieselbe index.html)
  if (req.mode === "navigate") return e.respondWith(networkFirst(req, APP, "/", false));
  e.respondWith(networkFirst(req, APP, p, false));
});

// ---------------------------------------------------------------------------
// Netz zuerst, bei Fehler oder Zeitüberschreitung aus dem Cache

const serverDown = (r) => r.status === 502 || r.status === 503 || r.status === 504;

async function networkFirst(req, cacheName, key, isApi) {
  const cache = await caches.open(cacheName);
  const cached = await cache.match(key, { ignoreVary: true, ignoreSearch: true });
  const net = fetch(req).then(async (r) => {
    // Nur vollständige, erfolgreiche Antworten merken (keine Teilinhalte)
    if (r.ok && r.status === 200 && r.type === "basic") {
      await cache.put(key, r.clone()).catch(() => {});
    }
    return r;
  });
  try {
    const r = await (cached ? raceTimeout(net, TIMEOUT_MS) : net);
    if (cached && serverDown(r)) return cached;
    return r;
  } catch (err) {
    if (cached) return cached;
    return isApi ? offlineError() : Response.error();
  }
}

// Unveränderliche Dateien (Craft-Editoren): Cache zuerst, sonst laden und merken
async function cacheFirst(req, cacheName, key) {
  const cache = await caches.open(cacheName);
  const cached = await cache.match(key, { ignoreVary: true, ignoreSearch: true });
  if (cached) return cached;
  try {
    const r = await fetch(req);
    if (r.ok && r.status === 200 && r.type === "basic") await cache.put(key, r.clone()).catch(() => {});
    return r;
  } catch (err) {
    return Response.error();
  }
}

function raceTimeout(promise, ms) {
  return new Promise((resolve, reject) => {
    const t = setTimeout(() => reject(new Error("timeout")), ms);
    promise.then((r) => { clearTimeout(t); resolve(r); }, (err) => { clearTimeout(t); reject(err); });
  });
}

function offlineError(msg) {
  return new Response(JSON.stringify({ error: msg || "Keine Verbindung zum Server (offline)" }), {
    status: 503,
    headers: { "Content-Type": "application/json", "X-Buero-Offline": "1" },
  });
}

// ---------------------------------------------------------------------------
// Offline gespeicherte Dokumente

async function readIndex() {
  const cache = await caches.open(DOCS);
  const r = await cache.match(INDEX);
  if (!r) return null;
  try { return await r.json(); } catch (e) { return null; }
}

async function documentPart(req, url, id, part) {
  const cache = await caches.open(DOCS);
  const key = part === "detail" ? `/api/documents/${id}` : `/api/documents/${id}/${part}`;
  const cached = await cache.match(key, { ignoreVary: true });
  if (!cached) return fetch(req).catch(() => offlineError("Dieses Dokument ist nicht offline gespeichert"));

  if (part === "file" || part === "preview") {
    // Große Dateien: Cache zuerst, sofern es dieselbe Version ist
    const index = await readIndex();
    const entry = index && index.docs[id];
    const have = entry ? entry.summary.version : null;
    const want = url.searchParams.get("version") || url.searchParams.get("v");
    if (want !== null && Number(want) !== have) {
      // ältere Version (Versionsliste) oder neuere als die gespeicherte
      return fetch(req).catch(() => offlineError("Diese Version ist nicht offline gespeichert"));
    }
    let r = cached;
    if (url.searchParams.get("download") === "1") {
      const h = new Headers(r.headers);
      const cd = h.get("Content-Disposition");
      if (cd) h.set("Content-Disposition", cd.replace(/^inline/i, "attachment"));
      r = new Response(r.body, { status: 200, headers: h });
    }
    const range = req.headers.get("Range");
    return range ? rangeResponse(r, range) : r;
  }

  // Kleine Teile (Details, Vorschaubild, Text, Links): online frisch, sonst gespeichert
  try {
    const r = await raceTimeout(fetch(req), TIMEOUT_MS);
    if (serverDown(r)) return cached;
    if (r.ok && r.status === 200) await cache.put(key, r.clone()).catch(() => {});
    return r;
  } catch (err) {
    return cached;
  }
}

// Teilinhalte (Video, Audio springen per Range-Anfrage)
async function rangeResponse(resp, range) {
  const blob = await resp.blob();
  const m = /^bytes=(\d*)-(\d*)$/.exec(range.trim());
  const size = blob.size;
  let start = 0;
  let end = size - 1;
  if (m) {
    if (m[1] === "" && m[2] !== "") {
      start = Math.max(0, size - Number(m[2]));
    } else {
      start = Number(m[1] || 0);
      if (m[2] !== "") end = Math.min(end, Number(m[2]));
    }
  }
  if (start >= size || start > end) {
    return new Response(null, { status: 416, headers: { "Content-Range": `bytes */${size}` } });
  }
  const h = new Headers(resp.headers);
  h.set("Content-Range", `bytes ${start}-${end}/${size}`);
  h.set("Content-Length", String(end - start + 1));
  h.set("Accept-Ranges", "bytes");
  return new Response(blob.slice(start, end + 1), { status: 206, headers: h });
}

// Dokumentliste: online vom Server, offline aus den gespeicherten Dokumenten
async function documentList(req, url) {
  try {
    const r = await raceTimeout(fetch(req), TIMEOUT_MS);
    if (!serverDown(r)) return r;
  } catch (err) { /* offline */ }
  const index = await readIndex();
  if (!index || !Object.keys(index.docs).length) {
    return offlineError("Keine Verbindung zum Server – es sind keine Dokumente offline gespeichert");
  }
  const t0 = Date.now();
  const res = await filterOffline(index, url.searchParams);
  res.took_ms = Date.now() - t0;
  return new Response(JSON.stringify(res), {
    headers: { "Content-Type": "application/json", "X-Buero-Offline": "1" },
  });
}

// Umlaute & Co. wie die Server-Suche gleich behandeln: „Kündigung“ = „kundigung“ = „kuendigung“
function fold(s) {
  return String(s || "")
    .toLowerCase()
    .replace(/ß/g, "ss")
    .normalize("NFD")
    .replace(/[̀-ͯ]/g, "")
    .replace(/ae/g, "a").replace(/oe/g, "o").replace(/ue/g, "u");
}

const texts = new Map(); // id -> gefalteter Text (Version im Schlüssel)

async function docText(cache, s) {
  const k = `${s.id}:${s.version}:${s.updated_at}`;
  if (texts.has(k)) return texts.get(k);
  let t = "";
  const r = await cache.match(`/api/documents/${s.id}/text`, { ignoreVary: true });
  if (r) {
    try { t = fold(await r.text()); } catch (e) { t = ""; }
  }
  texts.set(k, t);
  return t;
}

async function filterOffline(index, q) {
  const num = (k) => (q.get(k) ? Number(q.get(k)) : null);
  const ids = (k) => (q.get(k) || "").split(",").filter((x) => x).map(Number);
  const limit = Math.min(Math.max(num("limit") || 50, 1), 500);
  const offset = num("offset") || 0;
  const coll = num("collections");
  const direct = q.get("direct") === "true";
  const tags = ids("tags");
  const persons = ids("persons");
  const kind = q.get("kind") || "";
  const unfiled = q.get("unfiled") === "true";
  const hideChildren = q.get("hide_children") === "true";
  const text = (q.get("q") || "").trim();

  let wanted = null;
  if (coll !== null) {
    wanted = new Set([coll]);
    if (!direct) {
      const api = await caches.open(API);
      const r = await api.match("/api/collections", { ignoreVary: true });
      const cs = r ? await r.json().catch(() => []) : [];
      let grew = true;
      while (grew) {
        grew = false;
        for (const c of cs) {
          if (c.parent_id !== null && wanted.has(c.parent_id) && !wanted.has(c.id)) {
            wanted.add(c.id);
            grew = true;
          }
        }
      }
    }
  }

  let docs = Object.values(index.docs).map((d) => d.summary).filter((s) => {
    if (wanted && !s.collection_ids.some((c) => wanted.has(c))) return false;
    if (tags.length && !tags.every((t) => s.tag_ids.includes(t))) return false;
    if (persons.length && !persons.every((p) => (s.person_ids || []).includes(p))) return false;
    if (kind && s.kind !== kind) return false;
    if (unfiled && s.collection_ids.length) return false;
    return true;
  });

  // Suche: alle Wörter müssen vorkommen (Titel, Dateiname, Absender, Text); „-wort“ schließt aus
  const score = new Map();
  if (text) {
    const words = text
      .replace(/"/g, " ")
      .split(/\s+/)
      .filter((w) => w && w !== "OR" && w !== "AND")
      .map((w) => w.replace(/^(title|tags|filename|content):/i, ""));
    const must = words.filter((w) => !w.startsWith("-")).map(fold).filter((w) => w);
    const not = words.filter((w) => w.startsWith("-") && w.length > 1).map((w) => fold(w.slice(1)));
    const cache = await caches.open(DOCS);
    const out = [];
    for (const s of docs) {
      const head = fold(`${s.title} ${s.original_filename} ${s.email_from || ""}`);
      const body = await docText(cache, s);
      const all = head + " " + body;
      if (must.every((w) => all.includes(w)) && !not.some((w) => all.includes(w))) {
        score.set(s.id, must.filter((w) => head.includes(w)).length);
        out.push(s);
      }
    }
    docs = out;
  }

  if (hideChildren) {
    const shown = new Set(docs.map((s) => s.id));
    docs = docs.filter((s) => !(s.parent_id && shown.has(s.parent_id)));
  }

  const sort = q.get("sort") || (text ? "relevance" : "newest");
  const date = (s) => s.document_date || "";
  // Titel ohne Groß-/Kleinschreibung, Zahlen natürlich („2“ vor „10“) – wie auf dem Server
  const byTitle = (a, b) => (a.title || "").localeCompare(b.title || "", "de", { numeric: true, sensitivity: "base" });
  const cmp = {
    oldest: (a, b) => a.created_at - b.created_at,
    date_desc: (a, b) => date(b).localeCompare(date(a)) || b.created_at - a.created_at,
    date_asc: (a, b) => date(a).localeCompare(date(b)) || a.created_at - b.created_at,
    title_asc: (a, b) => byTitle(a, b) || a.created_at - b.created_at,
    title_desc: (a, b) => byTitle(b, a) || b.created_at - a.created_at,
    relevance: (a, b) => (score.get(b.id) || 0) - (score.get(a.id) || 0) || b.created_at - a.created_at,
  }[sort] || ((a, b) => b.created_at - a.created_at);
  docs.sort(cmp);

  return {
    total: docs.length,
    items: docs.slice(offset, offset + limit).map((s) => ({ ...s, snippet: null, score: null })),
    took_ms: 0,
    fuzzy: false,
  };
}

// ---------------------------------------------------------------------------
// Alle Dateien der Oberfläche vorladen (Liste vom Server: Pfad, Größe, Änderungszeit)

async function precache() {
  const r = await fetch("/api/public/web-files", { cache: "no-store" });
  if (!r.ok) throw new Error(`Dateiliste der Oberfläche: Fehler ${r.status}`);
  const files = await r.json();
  const cache = await caches.open(APP);
  const oldR = await cache.match(MANIFEST);
  const old = oldR ? await oldR.json().catch(() => ({})) : {};
  const stamp = (f) => `${f.size}:${f.mtime}`;
  const keyOf = (path) => (path === "index.html" ? "/" : "/" + path);
  const next = {};
  const todo = [];
  for (const f of files) {
    next[f.path] = stamp(f);
    const key = keyOf(f.path);
    // Selten Gebrauchtes (Lizenzliste, …) kommt erst beim Öffnen in den Cache; Veraltetes weg
    if (f.lazy) {
      if (old[f.path] !== stamp(f)) await cache.delete(key);
      continue;
    }
    if (old[f.path] !== stamp(f) || !(await cache.match(key))) todo.push(key);
  }
  let failed = 0;
  const worker = async () => {
    while (todo.length) {
      const key = todo.shift();
      try {
        const res = await fetch(key === "/" ? "/index.html" : key, { cache: "no-cache" });
        if (res.ok) await cache.put(key, res);
        else failed++;
      } catch (e) { failed++; }
    }
  };
  const loaded = todo.length;
  await Promise.all([worker(), worker(), worker(), worker()]);
  // Nicht mehr vorhandene Dateien (alte Builds) entfernen
  const keep = new Set(files.map((f) => keyOf(f.path)));
  for (const req of await cache.keys()) {
    const p = new URL(req.url).pathname;
    if (p !== MANIFEST && !keep.has(p)) await cache.delete(req);
  }
  await cache.put(MANIFEST, new Response(JSON.stringify(next), { headers: { "Content-Type": "application/json" } }));
  await cleanupWebapps().catch((e) => console.warn("Editoren aufräumen:", e));
  return { loaded: loaded - failed, failed };
}

// Alte Versionen der Craft-Editoren entfernen (vorgeladen werden sie nicht: das wären bis zu
// 31 MB Download und über 100 MB Speicher je Editor – gespeichert wird er beim ersten Öffnen)
async function cleanupWebapps() {
  const r = await fetch("/api/public/webapp-versions", { cache: "no-store" });
  if (!r.ok) throw new Error(`Versionen der Editoren: Fehler ${r.status}`);
  const current = new Set((await r.json()).map((a) => `/webapps/${a.app}/${a.version}/`));
  const cache = await caches.open(WEBAPPS);
  for (const req of await cache.keys()) {
    const p = new URL(req.url).pathname;
    if (!current.has(p.split("/").slice(0, 4).join("/") + "/")) await cache.delete(req);
  }
}
