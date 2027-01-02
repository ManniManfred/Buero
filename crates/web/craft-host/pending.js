// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp
//
// Vorgemerkte Speicherungen der Craft-Editoren: Was ohne Verbindung gespeichert wurde, liegt
// im Cache „buero-pending“ und wird hochgeladen, sobald der Server wieder erreichbar ist –
// von der Vermittlungsseite (host.js) beim nächsten Öffnen und von der Oberfläche beim
// Offline-Abgleich (offline.rs). Jeder Eintrag: Datei als Rumpf, Angaben in Kopfzeilen.

const PENDING = "buero-pending";
const DOCS = "buero-offline";

export function supported() {
  return "caches" in self;
}

// Speicherung vormerken. meta: {doc, name, kind: "version" | "new", collections: [ids], basis}
// basis: Version, auf der die Bearbeitung beruht – daran zeigt sich beim Hochladen ein Konflikt
export async function queue(meta, bytes) {
  const cache = await caches.open(PENDING);
  const key = `/__pending/${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
  await cache.put(key, new Response(bytes, {
    headers: {
      "Content-Type": "application/octet-stream",
      "X-Doc": String(meta.doc),
      "X-Name": encodeURIComponent(meta.name),
      "X-Kind": meta.kind,
      "X-Collections": (meta.collections || []).join(","),
      "X-Basis": meta.basis ? String(meta.basis) : "",
    },
  }));
  // Offline gespeichertes Dokument: neue Fassung gleich in den Cache, damit sie beim
  // erneuten Öffnen (noch ohne Verbindung) erscheint. Der nächste Abgleich holt den Stand vom Server.
  if (meta.kind === "version") {
    const docs = await caches.open(DOCS);
    const path = `/api/documents/${meta.doc}/file`;
    const old = await docs.match(path, { ignoreVary: true });
    if (old) {
      const h = new Headers(old.headers);
      h.delete("Content-Length");
      h.delete("ETag");
      await docs.put(path, new Response(bytes, { status: 200, headers: h }));
    }
  }
}

export async function count() {
  if (!supported()) return 0;
  return (await (await caches.open(PENDING)).keys()).length;
}

function withLock(f) {
  if (navigator.locks && navigator.locks.request) return navigator.locks.request("buero-pending", f);
  return f();
}

// Server nicht erreichbar: 503 vom Service Worker, 502–504 vom Proxy davor (z. B. beim Neustart)
export function unreachable(res) {
  return (res.status >= 502 && res.status <= 504) || !!res.headers.get("X-Buero-Offline");
}

// Vorgemerktes hochladen. base: Adresse des Servers ("" = eigene), token: Sitzung (oder "").
// Ergebnis: {uploaded, failed, error, offline, versions: {Dokument: Version}, notes}. notes: Hinweise für
// den Benutzer, wenn sich ein Dokument inzwischen auch anderswo geändert hat oder gelöscht wurde. Neue Versionen gehen
// auch an den Kanal „buero-pending“, damit ein offener Editor weiß, worauf er aufbaut.
export function flush(base, token) {
  if (!supported()) return Promise.resolve({ uploaded: 0, failed: 0, error: "", offline: false, versions: {}, notes: [] });
  return withLock(() => run(base || "", token || ""));
}

async function run(base, token) {
  const cache = await caches.open(PENDING);
  const keys = (await cache.keys()).sort((a, b) => (a.url < b.url ? -1 : 1));
  let uploaded = 0, failed = 0, error = "", offline = false;
  const versions = {};
  const notes = new Set();
  for (const key of keys) {
    const r = await cache.match(key);
    if (!r) continue;
    const doc = Number(r.headers.get("X-Doc"));
    const name = decodeURIComponent(r.headers.get("X-Name") || "Dokument");
    const kind = r.headers.get("X-Kind");
    const collections = r.headers.get("X-Collections") || "";
    const basis = Number(r.headers.get("X-Basis")) || null;
    const blob = await r.blob();
    let res, note = "";
    try {
      res = await upload(base, token, { doc, name, kind, collections, basis }, blob);
      if (res.status === 409 && kind === "version") {
        // Inzwischen neuere Version auf dem Server: trotzdem hochladen, die andere bleibt in den Versionen
        note = `„${name}“ wurde inzwischen auch anderswo geändert. Aktuell ist jetzt deine ohne Verbindung gespeicherte Fassung, die andere steht unter „Versionen“.`;
        res = await upload(base, token, { doc, name, kind, collections }, blob);
      } else if (res.status === 404 && kind === "version") {
        // Dokument inzwischen gelöscht: als neues Dokument ablegen
        note = `„${name}“ wurde inzwischen gelöscht. Deine ohne Verbindung gespeicherte Fassung ist als neues Dokument abgelegt.`;
        res = await upload(base, token, { doc, name, kind: "new", collections }, blob);
      }
    } catch (e) {
      error = "Server nicht erreichbar";
      offline = true;
      break;
    }
    if (res.ok) {
      await cache.delete(key);
      uploaded++;
      if (note) notes.add(note);
      const saved = kind === "version" ? await res.json().catch(() => null) : null;
      if (saved && saved.id === doc && saved.version) {
        versions[doc] = saved.version;
        await rebase(cache, keys.slice(keys.indexOf(key) + 1), doc, saved.version);
      }
    } else if (res.status === 401 || unreachable(res)) {
      offline = res.status !== 401;
      error = offline ? "Server nicht erreichbar" : "Nicht angemeldet";
      break;
    } else {
      failed++;
      error = `${name}: ${await message(res)}`;
    }
  }
  if (Object.keys(versions).length && "BroadcastChannel" in self) {
    const channel = new BroadcastChannel(PENDING);
    channel.postMessage(versions);
    channel.close();
  }
  return { uploaded, failed, error, offline, versions, notes: [...notes] };
}

// Spätere Speicherungen desselben Dokuments beruhen nun auf der eben hochgeladenen Version
async function rebase(cache, keys, doc, version) {
  for (const key of keys) {
    const r = await cache.match(key);
    if (!r || Number(r.headers.get("X-Doc")) !== doc || r.headers.get("X-Kind") !== "version") continue;
    const headers = new Headers(r.headers);
    headers.set("X-Basis", String(version));
    await cache.put(key, new Response(await r.blob(), { headers }));
  }
}

async function message(res) {
  try {
    const j = await res.json();
    if (j && j.error) return j.error;
  } catch (e) { /* kein JSON */ }
  return `Fehler ${res.status}`;
}

// Speichern über die API: neue Version eines Dokuments oder neues Dokument in dessen Sammlungen
// (gibt es dort schon eines mit diesem Namen, wird es dessen neue Version; sonst ein eigenes, auch wenn
// ein anderes denselben Inhalt hat – „Speichern unter“ ohne Änderungen).
// Mit `basis` antwortet der Server mit 409, wenn es inzwischen eine neuere Version gibt. Ohne: Eine inzwischen neuere Version auf dem Server bleibt in den Versionen erhalten.
export function upload(base, token, { doc, name, kind, collections, basis }, blob) {
  const form = new FormData();
  form.append("file", blob, name);
  const headers = { "X-Buero-Sync": "1" };
  if (token) headers.Authorization = "Bearer " + token;
  if (kind === "version") {
    const q = basis !== undefined && basis !== null ? `?basis=${basis}` : "";
    return fetch(`${base}/api/documents/${doc}/versions${q}`, { method: "POST", body: form, headers });
  }
  const ids = Array.isArray(collections) ? collections.join(",") : collections || "";
  if (ids) form.append("collection_ids", ids);
  form.append("same_name", "version");
  form.append("always_new", "1");
  return fetch(`${base}/api/documents`, { method: "POST", body: form, headers });
}
