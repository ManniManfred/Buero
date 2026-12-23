// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

/**
 * Vorschau einer MuseScore-Datei: alle Seiten untereinander zum Rollen, ohne Bedienung.
 * Gezeichnet werden nur die Seiten in der Nähe des sichtbaren Ausschnitts.
 *
 *   open(root, { url, onError(message) }) → { destroy() }
 */
import { MuseScoreDocument } from './core/museScoreDocument.js'
import { createCanvas, loadMusicFont } from './web/reader.js'

/** Breiter wird keine Seite gezeichnet (Pixel) */
const MAX_WIDTH = 2400

export function open(root, { url, onError }) {
	const preview = new Preview(root)
	preview.load(url).catch(e => {
		if (preview.destroyed) return
		console.error(e)
		preview.destroy()
		onError(e && e.message ? e.message : String(e))
	})
	return { destroy: () => preview.destroy() }
}

class Preview {
	constructor(root) {
		this.root = root
		this.destroyed = false
		this.pages = []
	}

	async load(url) {
		const response = await fetch(url)
		if (!response.ok) throw new Error(response.status === 404 ? 'Datei nicht gefunden' : `HTTP ${response.status}`)
		const data = new Uint8Array(await response.arrayBuffer())
		await loadMusicFont(new URL('fonts/Leland.otf', import.meta.url).href)
		const doc = await MuseScoreDocument.open(data, {
			parseXml: text => new DOMParser().parseFromString(text, 'application/xml'),
			createCanvas,
		})
		if (this.destroyed) { doc.close(); return }
		this.doc = doc
		for (let i = 0; i < doc.pageCount; i++) {
			const el = document.createElement('div')
			el.className = 'noten-seite'
			el.style.aspectRatio = `1 / ${doc.pageAspect(i)}`
			this.pages.push({ el, index: i, near: false, width: 0 })
		}
		this.root.replaceChildren(...this.pages.map(p => p.el))
		this.observer = new IntersectionObserver(entries => {
			for (const entry of entries) {
				const page = this.pages.find(p => p.el === entry.target)
				page.near = entry.isIntersecting
				this.draw(page)
			}
		}, { root: this.root, rootMargin: '100% 0px' })
		for (const page of this.pages) this.observer.observe(page.el)
		// Neue Breite (Fenster, Leiste): erst neu zeichnen, wenn sie steht
		this.resize = new ResizeObserver(() => {
			clearTimeout(this.timer)
			this.timer = setTimeout(() => this.pages.forEach(p => this.draw(p)), 150)
		})
		this.resize.observe(this.root)
	}

	async draw(page) {
		if (this.destroyed) return
		if (!page.near) {
			page.el.replaceChildren()
			page.width = 0
			return
		}
		const width = Math.min(MAX_WIDTH, Math.round(page.el.clientWidth * (window.devicePixelRatio || 1)))
		if (width === 0 || width === page.width) return
		page.width = width
		try {
			const canvas = await this.doc.renderPage(page.index, width)
			// Inzwischen weggerollt oder in anderer Breite angefordert?
			if (!this.destroyed && page.width === width) page.el.replaceChildren(canvas)
		} catch (e) {
			console.error(e)
		}
	}

	destroy() {
		if (this.destroyed) return
		this.destroyed = true
		clearTimeout(this.timer)
		if (this.observer) this.observer.disconnect()
		if (this.resize) this.resize.disconnect()
		if (this.doc) this.doc.close()
		this.root.replaceChildren()
	}
}
