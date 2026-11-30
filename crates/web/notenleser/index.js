// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

/**
 * Noten-Ansicht für MuseScore-Dateien, übernommen aus dem NotenLeser (siehe HERKUNFT.md).
 * Büro lädt dieses Modul erst beim ersten Öffnen (dynamic import aus crates/web/src/js.rs).
 *
 *   open(root, { files: [{id, name, url}], index, soundBase, version, onFileChange(id), onClose() })
 *
 * soundBase: Adresse des Ordners mit den Klängen (…/notenleser/sounds/), leer = einfache synthetische Klänge.
 * Gibt eine Funktion zurück, die die Ansicht wieder abbaut.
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

export function open(root, { files, index = 0, soundBase = '', version = '', onFileChange, onClose }) {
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
	})
	return () => reader.destroy()
}
