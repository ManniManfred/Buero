// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

/**
 * Noten-Ansicht für MuseScore-Dateien, übernommen aus dem NotenLeser (siehe HERKUNFT.md).
 * Büro lädt dieses Modul erst beim ersten Öffnen (dynamic import aus crates/web/src/js.rs).
 *
 *   open(root, { files: [{id, name, url, version}], index, soundBase, version, onFileChange(id), onClose(), onSave,
 *                start, linkFor })
 *
 * soundBase: Adresse des Ordners mit den Klängen (…/notenleser/sounds/), leer = einfache synthetische Klänge.
 * onSave(id, bytes: Uint8Array, basis): speichert eine bearbeitete Datei als neue Version (basis: Version, auf
 * der die Bearbeitung beruht, null = trotzdem speichern); liefert ein Promise mit {version, url}. Ohne onSave
 * gibt es keinen Bearbeitungsmodus.
 * start: {parts: ['Tenor', '2'], quiet, play, edit} für das erste Lied, z. B. aus einem Link (siehe Reader);
 * edit öffnet es gleich im Bearbeitungsmodus.
 * linkFor(id, parts, quiet): Adresse eines Links auf das Lied mit diesen Stimmen (parts null = alle); damit
 * bietet der Stimmen-Dialog „Link kopieren“ an.
 * Gibt { destroy(), requestClose() } zurück: destroy baut die Ansicht ab, requestClose schließt sie wie ✕
 * (fragt bei ungespeicherten Änderungen nach).
 */
import { Reader } from './web/reader.js'
import { LocalSettingsStore } from './web/settings.js'

const here = new URL('.', import.meta.url)
let styles = null

function loadStyles() {
	if (styles) return
	styles = document.createElement('link')
	styles.rel = 'stylesheet'
	styles.href = new URL('notenleser.css', here).href
	document.head.append(styles)
}

export function open(root, { files, index = 0, soundBase = '', version = '', onFileChange, onClose, onSave, start = null, linkFor = null }) {
	loadStyles()
	const reader = new Reader(root, {
		files,
		index,
		settings: new LocalSettingsStore(),
		fontUrl: new URL('fonts/Leland.otf', here).href,
		soundUrl: soundBase ? name => soundBase + name + '.wav' : null,
		version,
		onFileChange: file => onFileChange && onFileChange(file.id),
		onClose: () => onClose && onClose(),
		onSave: onSave ? (file, bytes, basis) => onSave(file.id, bytes, basis) : null,
		start,
		linkFor: linkFor ? (file, parts, quiet) => linkFor(file.id, parts, quiet) : null,
	})
	return { destroy: () => reader.destroy(), requestClose: () => reader.close() }
}
