// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

/*
 * Vollbild im Linux-Client: WebKitGTK stürzt bei requestFullscreen() ab (Abbruch in
 * WebFullScreenManagerProxy, reißt das ganze Programm mit). Deshalb ist das Vollbild
 * von WebKit abgeschaltet (main.rs) und diese Nachbildung schaltet stattdessen das
 * Fenster um. Die Ansichten (PDF, Diashow, Noten) füllen es als Ebene selbst aus.
 */
;(() => {
	let element = null
	let entered = false // Fenster hat die volle Bildschirmgröße erreicht
	let before = false // Fenster war schon vorher im Vollbild

	const win = () => window.__TAURI__.window.getCurrentWindow()
	const changed = () => document.dispatchEvent(new Event('fullscreenchange'))
	// Ansicht wurde entfernt, ohne das Vollbild zu beenden
	const observer = new MutationObserver(() => {
		if (element && !element.isConnected) exit().catch(() => {})
	})

	async function request() {
		if (element === this) return
		const nested = !!element
		element = this
		if (!nested) {
			entered = false
			observer.observe(document, { childList: true, subtree: true })
			try {
				before = await win().isFullscreen()
				// Inzwischen schon wieder beendet
				if (!element) return
				await win().setFullscreen(true)
				// Während des Umschaltens beendet: exit() kam womöglich zu früh
				if (!element) {
					if (!before) await win().setFullscreen(false)
					return
				}
			} catch (e) {
				element = null
				observer.disconnect()
				throw e
			}
		}
		changed()
	}

	async function exit() {
		if (!element) return
		element = null
		entered = false
		observer.disconnect()
		changed()
		if (!before) await win().setFullscreen(false)
	}

	const define = (target, name, descriptor) =>
		Object.defineProperty(target, name, { configurable: true, ...descriptor })
	for (const name of ['requestFullscreen', 'webkitRequestFullscreen']) {
		define(Element.prototype, name, { writable: true, value: request })
	}
	for (const name of ['exitFullscreen', 'webkitExitFullscreen']) {
		define(Document.prototype, name, { writable: true, value: exit })
	}
	for (const name of ['fullscreenElement', 'webkitFullscreenElement']) {
		define(Document.prototype, name, { get: () => element })
	}
	for (const name of ['fullscreenEnabled', 'webkitFullscreenEnabled']) {
		define(Document.prototype, name, { get: () => true })
	}

	// Wie im Browser: Esc beendet das Vollbild, die Seite sieht die Taste nicht
	window.addEventListener('keydown', (e) => {
		if (e.key !== 'Escape' || !element) return
		e.preventDefault()
		e.stopImmediatePropagation()
		exit().catch(() => {})
	}, true)

	// Vollbild über die Fensterverwaltung beendet (z. B. Tastenkürzel von KDE). Zu
	// erkennen nur an der Größe: isFullscreen() meldet dann weiterhin true
	window.addEventListener('resize', () => {
		if (!element) return
		const full = innerWidth >= screen.width - 2 && innerHeight >= screen.height - 2
		if (full) entered = true
		else if (entered) exit().catch(() => {})
	})
})()
