// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

/**
 * PDF-Ansicht für Büro (pdf.js, siehe HERKUNFT.md). Büro lädt dieses Modul erst beim
 * ersten Öffnen eines PDFs (dynamic import aus crates/web/src/js.rs).
 *
 *   open(root, { url, title, key, fullscreen, downloadUrl, onClose })
 *
 * Zeigt das PDF Seite für Seite: Wischen nach links/rechts (oder Tippen an den Rand,
 * Pfeiltasten, Bild auf/ab, Mausrad im Vollbild) blättert, Aufziehen mit zwei Fingern,
 * Strg+Mausrad, Doppeltippen oder +/− vergrößert, vergrößert verschiebt ein Finger die
 * Seite. „Vollbild“ legt die Ansicht über alles (und nutzt das Vollbild des Browsers,
 * wo es geht); die Seitenübersicht zeigt alle Seiten als Vorschaubilder.
 *
 * key: Schlüssel, unter dem die zuletzt gelesene Seite gemerkt wird (leer = nicht merken).
 * fullscreen: gleich im Vollbild öffnen; onClose wird dann beim Verlassen des Vollbilds
 * gerufen (für Ansichten, die nur als Vollbild existieren).
 * Gibt { destroy() } zurück.
 */
import * as pdfjs from './pdfjs/pdf.min.js'

const here = new URL('.', import.meta.url)
pdfjs.GlobalWorkerOptions.workerSrc = new URL('pdfjs/pdf.worker.min.js', here).href

const STORE = 'buero.pdfansicht'
const GAP = 24 // Abstand zwischen den Seiten beim Wischen (px)
const MAX_ZOOM = 8
const MAX_PIXELS = 16_000_000 // größte Leinwand (iOS erlaubt knapp 16,7 Mio. Pixel)
const TAP_MS = 280
const DOUBLE_TAP_MS = 300

let styles = null
function loadStyles() {
	if (styles) return
	styles = document.createElement('link')
	styles.rel = 'stylesheet'
	styles.href = new URL('pdfansicht.css', here).href
	document.head.append(styles)
}

// Symbole (wie die übrigen Symbole von Büro im Stil von Lucide)
const ICONS = {
	prev: '<path d="m15 18-6-6 6-6"/>',
	next: '<path d="m9 18 6-6-6-6"/>',
	minus: '<circle cx="11" cy="11" r="8"/><path d="m21 21-4.3-4.3"/><path d="M8 11h6"/>',
	plus: '<circle cx="11" cy="11" r="8"/><path d="m21 21-4.3-4.3"/><path d="M8 11h6"/><path d="M11 8v6"/>',
	rotate: '<path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/>',
	grid: '<rect width="7" height="7" x="3" y="3" rx="1"/><rect width="7" height="7" x="14" y="3" rx="1"/><rect width="7" height="7" x="14" y="14" rx="1"/><rect width="7" height="7" x="3" y="14" rx="1"/>',
	full: '<path d="M8 3H5a2 2 0 0 0-2 2v3"/><path d="M21 8V5a2 2 0 0 0-2-2h-3"/><path d="M3 16v3a2 2 0 0 0 2 2h3"/><path d="M16 21h3a2 2 0 0 0 2-2v-3"/>',
	unfull: '<path d="M8 3v3a2 2 0 0 1-2 2H3"/><path d="M21 8h-3a2 2 0 0 1-2-2V3"/><path d="M3 16h3a2 2 0 0 1 2 2v3"/><path d="M16 21v-3a2 2 0 0 1 2-2h3"/>',
	close: '<path d="M18 6 6 18"/><path d="m6 6 12 12"/>',
	download: '<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><path d="m7 10 5 5 5-5"/><path d="M12 15V3"/>',
}
const icon = (name) =>
	`<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${ICONS[name]}</svg>`

function el(tag, cls, html) {
	const e = document.createElement(tag)
	if (cls) e.className = cls
	if (html !== undefined) e.innerHTML = html
	return e
}

function button(name, title, onClick) {
	const b = el('button', 'pv-btn pv-b-' + name, icon(name))
	b.type = 'button'
	b.title = title
	b.setAttribute('aria-label', title)
	b.addEventListener('click', (ev) => {
		ev.stopPropagation()
		onClick()
	})
	return b
}

// Zuletzt gelesene Seite je Dokument (höchstens 100 Einträge)
function rememberedPage(key) {
	if (!key) return 0
	try {
		const m = JSON.parse(localStorage.getItem(STORE) || '{}')
		return m.pages?.[key]?.p || 0
	} catch {
		return 0
	}
}
function rememberPage(key, page) {
	if (!key) return
	try {
		const m = JSON.parse(localStorage.getItem(STORE) || '{}')
		const pages = m.pages || {}
		if (page === 0) delete pages[key]
		else pages[key] = { p: page, t: Date.now() }
		const keys = Object.keys(pages)
		if (keys.length > 100) {
			keys.sort((a, b) => pages[a].t - pages[b].t)
			for (const k of keys.slice(0, keys.length - 100)) delete pages[k]
		}
		m.pages = pages
		localStorage.setItem(STORE, JSON.stringify(m))
	} catch {
		// Speicher voll oder gesperrt: dann eben nicht merken
	}
}

const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v))

export function open(root, opts) {
	loadStyles()
	return new PdfView(root, opts)
}

class PdfView {
	constructor(root, { url, title = '', key = '', fullscreen = false, downloadUrl = '', onClose = null }) {
		this.root = root
		this.title = title
		this.key = key
		this.downloadUrl = downloadUrl
		this.onClose = onClose
		this.onlyFull = fullscreen && !!onClose
		this.destroyed = false
		this.doc = null
		this.count = 0
		this.index = 0 // aktuelle Seite (ab 0)
		this.rotation = 0
		this.pages = new Map() // Seite → { el, canvas, scale, task, proxy, w, h }
		this.zoom = 1
		this.px = 0 // linke obere Ecke der vergrößerten Seite in der Bühne
		this.py = 0
		this.dx = 0 // Verschiebung beim Wischen
		this.pointers = new Map()
		this.gesture = null
		this.lastTap = null
		this.tapTimer = 0
		this.renderTimer = 0
		this.hideTimer = 0
		this.full = false
		this.listeners = []

		root.classList.add('pv-root')
		root.tabIndex = 0
		root.innerHTML = ''
		this.stage = el('div', 'pv-stage')
		this.track = el('div', 'pv-track')
		this.stage.append(this.track)
		this.message = el('div', 'pv-message', 'PDF wird geladen …')
		this.stage.append(this.message)
		this.bar = this.buildBar()
		this.top = this.buildTop()
		root.append(this.top, this.stage, this.bar)

		this.listen(this.stage, 'pointerdown', (e) => this.pointerDown(e))
		this.listen(this.stage, 'pointermove', (e) => this.pointerMove(e))
		this.listen(this.stage, 'pointerup', (e) => this.pointerUp(e))
		this.listen(this.stage, 'pointercancel', (e) => this.pointerUp(e, true))
		this.listen(this.stage, 'wheel', (e) => this.wheel(e), { passive: false })
		this.listen(this.stage, 'dblclick', (e) => e.preventDefault())
		this.listen(root, 'keydown', (e) => this.key_(e))
		this.listen(this.bar, 'pointerdown', () => this.showControls(true))
		this.listen(this.top, 'pointerdown', () => this.showControls(true))
		this.listen(window, 'keydown', (e) => this.full && this.key_(e), { capture: true })
		// Vollbild-Knopf außerhalb der Ansicht (js.rs, pdf_full)
		this.listen(root, 'pv-vollbild', () => this.setFull(true))
		this.listen(document, 'fullscreenchange', () => this.fullscreenChanged())
		this.listen(document, 'webkitfullscreenchange', () => this.fullscreenChanged())
		this.resizer = new ResizeObserver(() => this.resized())
		this.resizer.observe(this.stage)

		if (fullscreen) this.setFull(true)
		this.load(url)
	}

	listen(target, type, fn, opts) {
		target.addEventListener(type, fn, opts)
		this.listeners.push(() => target.removeEventListener(type, fn, opts))
	}

	// ---------- Oberfläche ----------

	buildTop() {
		const top = el('div', 'pv-top')
		const name = el('span', 'pv-title')
		name.textContent = this.title
		top.append(name)
		if (this.downloadUrl) {
			const a = el('a', 'pv-btn', icon('download'))
			a.href = this.downloadUrl
			a.title = 'Herunterladen'
			a.setAttribute('aria-label', 'Herunterladen')
			a.addEventListener('click', (e) => e.stopPropagation())
			top.append(a)
		}
		top.append(button('close', 'Vollbild verlassen (Esc)', () => this.setFull(false)))
		return top
	}

	buildBar() {
		const bar = el('div', 'pv-bar')
		this.prevBtn = button('prev', 'Vorige Seite (←)', () => this.go(this.index - 1))
		this.nextBtn = button('next', 'Nächste Seite (→)', () => this.go(this.index + 1))
		// Seitenzahl zum Springen eintippen
		this.pageLabel = el('label', 'pv-page-label')
		this.pageInput = el('input')
		this.pageInput.type = 'text'
		this.pageInput.inputMode = 'numeric'
		this.pageInput.title = 'Zu Seite springen'
		this.pageInput.setAttribute('aria-label', 'Seite')
		this.pageCount = el('span')
		this.pageLabel.append(this.pageInput, this.pageCount)
		this.pageInput.addEventListener('focus', () => this.pageInput.select())
		this.pageInput.addEventListener('keydown', (e) => {
			e.stopPropagation()
			if (e.key === 'Enter' || e.key === 'Escape') {
				if (e.key === 'Escape') this.pageInput.value = String(this.index + 1)
				this.pageInput.blur()
				this.root.focus({ preventScroll: true })
			}
		})
		this.pageInput.addEventListener('change', () => {
			const n = parseInt(this.pageInput.value, 10)
			if (n >= 1 && n <= this.count) this.go(n - 1, false)
			this.pageInput.value = String(this.index + 1)
		})
		this.zoomLabel = el('button', 'pv-zoom-label')
		this.zoomLabel.type = 'button'
		this.zoomLabel.title = 'Ganze Seite'
		this.zoomLabel.addEventListener('click', (e) => {
			e.stopPropagation()
			this.zoomTo(1)
		})
		this.fullBtn = button('full', 'Vollbild (F)', () => this.setFull(!this.full))
		bar.append(
			this.prevBtn,
			this.pageLabel,
			this.nextBtn,
			el('span', 'pv-sep'),
			button('minus', 'Verkleinern (−)', () => this.zoomBy(1 / 1.5)),
			this.zoomLabel,
			button('plus', 'Vergrößern (+)', () => this.zoomBy(1.5)),
			el('span', 'pv-sep'),
			button('rotate', 'Drehen (R)', () => this.rotate()),
			button('grid', 'Seitenübersicht (Ü)', () => this.toggleOverview()),
			this.fullBtn,
		)
		return bar
	}

	updateBar() {
		if (document.activeElement !== this.pageInput) this.pageInput.value = this.count ? String(this.index + 1) : ''
		this.pageInput.style.width = Math.max(2, String(this.count).length) + 0.6 + 'ch'
		this.pageCount.textContent = this.count ? ' / ' + this.count : ''
		this.prevBtn.disabled = this.index <= 0
		this.nextBtn.disabled = this.index >= this.count - 1
		this.zoomLabel.textContent = Math.round(this.zoom * 100) + ' %'
		this.fullBtn.innerHTML = icon(this.full ? 'unfull' : 'full')
		this.fullBtn.title = this.full ? 'Vollbild verlassen (Esc)' : 'Vollbild (F)'
		this.root.classList.toggle('pv-zoomed', this.zoom > 1.001)
	}

	showControls(show = true) {
		clearTimeout(this.hideTimer)
		this.root.classList.toggle('pv-hide', !show)
		// Im Vollbild blenden sich die Leisten nach einer Weile aus (Tippen in die Mitte holt sie zurück)
		if (show && this.full && !this.overview) this.hideTimer = setTimeout(() => this.showControls(false), 3500)
	}

	// ---------- Vollbild ----------

	setFull(on) {
		if (on === this.full) return
		this.full = on
		this.root.classList.toggle('pv-full', on)
		const fsEl = document.fullscreenElement || document.webkitFullscreenElement
		if (on) {
			const req = this.root.requestFullscreen || this.root.webkitRequestFullscreen
			// Ohne Vollbild des Browsers (z. B. iPhone) deckt die Ansicht trotzdem das Fenster ab
			if (req && !fsEl) {
				try {
					const p = req.call(this.root, { navigationUI: 'hide' })
					if (p && p.catch) p.catch(() => {})
				} catch {
					// nicht erlaubt: dann nur als Ebene
				}
			}
			this.root.focus({ preventScroll: true })
		} else {
			if (fsEl === this.root) {
				const exit = document.exitFullscreen || document.webkitExitFullscreen
				try {
					const p = exit.call(document)
					if (p && p.catch) p.catch(() => {})
				} catch {
					// schon beendet
				}
			}
			if (this.onlyFull) {
				this.onClose()
				return
			}
		}
		this.zoom = 1
		this.updateBar()
		this.showControls(true)
		this.layout(true)
	}

	fullscreenChanged() {
		const fsEl = document.fullscreenElement || document.webkitFullscreenElement
		// Browser-Vollbild beendet (Esc, Zurück-Taste): Ansicht ebenfalls verlassen
		if (!fsEl && this.full && this.wasFs) this.setFull(false)
		this.wasFs = fsEl === this.root
	}

	// ---------- Laden ----------

	async load(url) {
		try {
			const task = pdfjs.getDocument({
				url,
				cMapUrl: new URL('pdfjs/cmaps/', here).href,
				cMapPacked: true,
				standardFontDataUrl: new URL('pdfjs/standard_fonts/', here).href,
				wasmUrl: new URL('pdfjs/wasm/', here).href,
				iccUrl: new URL('pdfjs/iccs/', here).href,
				isEvalSupported: false,
			})
			task.onPassword = (update, reason) => {
				const again = reason === pdfjs.PasswordResponses.INCORRECT_PASSWORD
				const pw = prompt(again ? 'Falsches Passwort. Passwort des PDFs:' : 'Das PDF ist geschützt. Passwort:')
				if (pw === null) task.destroy()
				else update(pw)
			}
			this.loadingTask = task
			const doc = await task.promise
			if (this.destroyed) {
				doc.destroy()
				return
			}
			this.doc = doc
			this.count = doc.numPages
			this.index = clamp(rememberedPage(this.key), 0, this.count - 1)
			this.message.remove()
			this.updateBar()
			this.showControls(true)
			await this.layout(true)
		} catch (e) {
			if (this.destroyed) return
			this.message.textContent = ''
			const p = el('p')
			p.textContent =
				e && e.name === 'PasswordException'
					? 'Das PDF ist mit einem Passwort geschützt.'
					: 'Das PDF lässt sich nicht anzeigen' + (e && e.message ? ': ' + e.message : '.')
			this.message.append(p)
			const a = el('a', 'pv-open')
			a.href = url
			a.target = '_blank'
			a.rel = 'noopener'
			a.textContent = 'Im Browser öffnen'
			this.message.append(a)
			console.warn(e)
		}
	}

	async pageInfo(i) {
		let p = this.pages.get(i)
		if (!p) {
			p = { el: el('div', 'pv-page'), canvas: null, scale: 0, task: null, proxy: null, w: 0, h: 0, rot: -1 }
			this.pages.set(i, p)
		}
		if (!p.proxy) p.proxy = await this.doc.getPage(i + 1)
		if (p.rot !== this.rotation) {
			const vp = p.proxy.getViewport({ scale: 1, rotation: (p.proxy.rotate + this.rotation) % 360 })
			p.w = vp.width
			p.h = vp.height
			p.rot = this.rotation
			p.scale = 0
		}
		return p
	}

	// Seitengröße in der Bühne bei Zoom 1 (ganze Seite sichtbar)
	fit(p) {
		const W = this.stage.clientWidth
		const H = this.stage.clientHeight
		const s = Math.min(W / p.w, H / p.h)
		return { s, w: p.w * s, h: p.h * s, W, H }
	}

	// ---------- Darstellung ----------

	// Seiten um die aktuelle herum anordnen und (falls nötig) zeichnen
	async layout(resetZoom = false) {
		if (!this.doc || this.destroyed) return
		if (resetZoom) this.zoom = 1
		const token = (this.layoutToken = (this.layoutToken || 0) + 1)
		// aktuelle Seite zuerst; die Nachbarn liegen beim Blättern meist schon bereit
		const want = [this.index, this.index - 1, this.index + 1].filter((i) => i >= 0 && i < this.count)
		for (const [i, p] of this.pages) {
			if (Math.abs(i - this.index) > 2) {
				// Seiten fern der aktuellen freigeben
				if (p.task) p.task.cancel()
				p.el.remove()
				if (p.proxy) p.proxy.cleanup()
				this.pages.delete(i)
			} else if (!want.includes(i)) {
				p.el.remove()
			}
		}
		for (const i of want) {
			const p = await this.pageInfo(i)
			if (this.destroyed || token !== this.layoutToken) return
			if (i === this.index) {
				if (resetZoom) {
					const f = this.fit(p)
					this.px = (f.W - f.w) / 2
					this.py = (f.H - f.h) / 2
				} else {
					this.clampPan()
				}
			}
			if (!p.el.parentNode) this.track.append(p.el)
			this.place(i, p)
			this.draw(i, p, i === this.index ? this.zoom : 1)
		}
		this.updateBar()
	}

	resized() {
		if (this.zoom > 1.001) {
			this.layout(false)
			this.scheduleRender()
		} else {
			this.layout(true)
		}
	}

	place(i, p) {
		const f = this.fit(p)
		p.el.style.width = f.w + 'px'
		p.el.style.height = f.h + 'px'
		if (i === this.index) {
			p.el.style.transform = `translate(${this.px}px, ${this.py}px) scale(${this.zoom})`
		} else {
			const off = (i - this.index) * (f.W + GAP)
			p.el.style.transform = `translate(${off + (f.W - f.w) / 2}px, ${(f.H - f.h) / 2}px)`
		}
	}

	applyTransforms(animate = false) {
		this.track.classList.toggle('pv-anim', animate)
		this.track.style.transform = `translateX(${this.dx}px)`
		const cur = this.pages.get(this.index)
		if (cur) {
			cur.el.classList.toggle('pv-anim', animate)
			cur.el.style.transform = `translate(${this.px}px, ${this.py}px) scale(${this.zoom})`
		}
		this.updateBar()
	}

	// Zeichnet die Seite in der Auflösung für den Zoom; die alte Leinwand bleibt sichtbar, bis die neue fertig ist
	draw(i, p, zoom) {
		const f = this.fit(p)
		const dpr = window.devicePixelRatio || 1
		let scale = f.s * zoom * dpr
		const pixels = p.w * p.h * scale * scale
		if (pixels > MAX_PIXELS) scale *= Math.sqrt(MAX_PIXELS / pixels)
		if (p.canvas && Math.abs(p.scale - scale) / scale < 0.02) return
		if (p.task) p.task.cancel()
		const viewport = p.proxy.getViewport({ scale, rotation: (p.proxy.rotate + this.rotation) % 360 })
		const canvas = document.createElement('canvas')
		canvas.width = Math.floor(viewport.width)
		canvas.height = Math.floor(viewport.height)
		const task = p.proxy.render({ canvas, viewport })
		p.task = task
		p.scale = scale
		p.el.classList.toggle('pv-loading', !p.canvas)
		task.promise.then(
			() => {
				if (p.task !== task) return
				p.task = null
				if (p.canvas) p.canvas.remove()
				p.canvas = canvas
				p.el.append(canvas)
				p.el.classList.remove('pv-loading')
			},
			(e) => {
				if (p.task === task) {
					p.task = null
					p.scale = 0
				}
				if (!(e && e.name === 'RenderingCancelledException')) console.warn(e)
			},
		)
	}

	// Nach dem Zoomen schärfer zeichnen (erst wenn die Geste zur Ruhe kommt)
	scheduleRender() {
		clearTimeout(this.renderTimer)
		this.renderTimer = setTimeout(() => {
			const p = this.pages.get(this.index)
			if (p && p.proxy) this.draw(this.index, p, this.zoom)
		}, 180)
	}

	// ---------- Blättern ----------

	go(i, animate = true) {
		if (!this.doc) return
		i = clamp(i, 0, this.count - 1)
		if (i === this.index) {
			this.snapBack()
			return
		}
		const dir = Math.sign(i - this.index)
		const W = this.stage.clientWidth
		const neighbour = Math.abs(i - this.index) === 1 && this.pages.get(i)?.el.parentNode
		const finish = () => {
			this.index = i
			this.dx = 0
			this.zoom = 1
			this.track.classList.remove('pv-anim')
			this.track.style.transform = 'translateX(0px)'
			// sonst gleitet die alte Seite beim Umordnen sichtbar ein zweites Mal hinaus
			for (const p of this.pages.values()) p.el.classList.remove('pv-anim')
			rememberPage(this.key, i)
			if (this.overview) this.markOverview()
			this.layout(true)
		}
		if (animate && neighbour && this.zoom <= 1.001) {
			// Seite gleitet zur Seite, die nächste herein
			this.dx = -dir * (W + GAP)
			this.applyTransforms(true)
			clearTimeout(this.goTimer)
			this.goTimer = setTimeout(finish, 230)
		} else {
			finish()
		}
	}

	snapBack() {
		if (this.dx === 0) return
		this.dx = 0
		this.applyTransforms(true)
	}

	rotate() {
		this.rotation = (this.rotation + 90) % 360
		this.layout(true)
		if (this.overview) this.buildOverview()
	}

	// ---------- Zoom ----------

	zoomTo(z, fx, fy, animate = true) {
		const cur = this.pages.get(this.index)
		if (!cur) return
		const f = this.fit(cur)
		z = clamp(z, 1, MAX_ZOOM)
		if (fx === undefined) {
			fx = f.W / 2
			fy = f.H / 2
		}
		const k = z / this.zoom
		this.px = fx - (fx - this.px) * k
		this.py = fy - (fy - this.py) * k
		this.zoom = z
		this.clampPan()
		this.applyTransforms(animate)
		this.scheduleRender()
	}

	zoomBy(k, fx, fy) {
		this.zoomTo(this.zoom * k, fx, fy)
	}

	clampPan() {
		const cur = this.pages.get(this.index)
		if (!cur) return
		const f = this.fit(cur)
		const w = f.w * this.zoom
		const h = f.h * this.zoom
		this.px = w <= f.W ? (f.W - w) / 2 : clamp(this.px, f.W - w, 0)
		this.py = h <= f.H ? (f.H - h) / 2 : clamp(this.py, f.H - h, 0)
	}

	// ---------- Gesten ----------

	local(e) {
		const r = this.stage.getBoundingClientRect()
		return { x: e.clientX - r.left, y: e.clientY - r.top }
	}

	pointerDown(e) {
		if (!this.doc || (e.pointerType === 'mouse' && e.button !== 0)) return
		this.stage.setPointerCapture?.(e.pointerId)
		const pt = this.local(e)
		this.pointers.set(e.pointerId, pt)
		this.track.classList.remove('pv-anim')
		this.pages.get(this.index)?.el.classList.remove('pv-anim')
		if (this.pointers.size === 1) {
			this.gesture = { kind: 'pending', x0: pt.x, y0: pt.y, t0: performance.now(), px0: this.px, py0: this.py, dx0: this.dx, last: [pt.x, performance.now()], vx: 0 }
		} else if (this.pointers.size === 2) {
			const [a, b] = [...this.pointers.values()]
			this.dx = 0
			this.applyTransforms()
			this.gesture = {
				kind: 'pinch',
				dist: Math.hypot(a.x - b.x, a.y - b.y) || 1,
				mx: (a.x + b.x) / 2,
				my: (a.y + b.y) / 2,
				z0: this.zoom,
				px0: this.px,
				py0: this.py,
			}
		}
	}

	pointerMove(e) {
		if (!this.pointers.has(e.pointerId)) return
		const pt = this.local(e)
		this.pointers.set(e.pointerId, pt)
		const g = this.gesture
		if (!g) return
		if (g.kind === 'pinch' && this.pointers.size >= 2) {
			const [a, b] = [...this.pointers.values()]
			const dist = Math.hypot(a.x - b.x, a.y - b.y) || 1
			const mx = (a.x + b.x) / 2
			const my = (a.y + b.y) / 2
			const z = clamp(g.z0 * (dist / g.dist), 0.6, MAX_ZOOM)
			const k = z / g.z0
			this.zoom = z
			this.px = mx - (g.mx - g.px0) * k
			this.py = my - (g.my - g.py0) * k
			this.applyTransforms()
			return
		}
		if (this.pointers.size !== 1) return
		const ddx = pt.x - g.x0
		const ddy = pt.y - g.y0
		if (g.kind === 'pending' && Math.hypot(ddx, ddy) > 8) {
			if (this.zoom > 1.001) g.kind = 'pan'
			else if (Math.abs(ddx) > Math.abs(ddy) || this.full) g.kind = 'swipe'
			else g.kind = 'none' // senkrecht: der Seite (bzw. dem Browser) überlassen
		}
		const now = performance.now()
		const dt = now - g.last[1]
		if (dt > 0) {
			g.vx = 0.7 * ((pt.x - g.last[0]) / dt) + 0.3 * g.vx
			g.last = [pt.x, now]
		}
		if (g.kind === 'pan') {
			this.px = g.px0 + ddx
			this.py = g.py0 + ddy
			this.clampPan()
			this.applyTransforms()
		} else if (g.kind === 'swipe') {
			let dx = g.dx0 + ddx
			// am Anfang bzw. Ende nur gebremst
			if ((dx > 0 && this.index === 0) || (dx < 0 && this.index === this.count - 1)) dx /= 3
			this.dx = dx
			this.applyTransforms()
			if (e.cancelable) e.preventDefault()
		}
	}

	pointerUp(e, cancelled = false) {
		if (!this.pointers.has(e.pointerId)) return
		const pt = this.local(e)
		this.pointers.delete(e.pointerId)
		const g = this.gesture
		if (!g) return
		if (g.kind === 'pinch') {
			if (this.pointers.size === 1) {
				// weiter mit einem Finger: verschieben
				const [p] = [...this.pointers.values()]
				this.gesture = { kind: 'pan', x0: p.x, y0: p.y, px0: this.px, py0: this.py, last: [p.x, performance.now()], vx: 0 }
			} else if (this.pointers.size === 0) {
				this.gesture = null
				if (this.zoom < 1) this.zoomTo(1)
				else {
					this.clampPan()
					this.applyTransforms(true)
					this.scheduleRender()
				}
			}
			return
		}
		if (this.pointers.size > 0) return
		this.gesture = null
		if (g.kind === 'swipe') {
			const W = this.stage.clientWidth
			const v = g.vx // px/ms
			if (!cancelled && (this.dx < -W * 0.18 || v < -0.45) && this.index < this.count - 1) this.go(this.index + 1)
			else if (!cancelled && (this.dx > W * 0.18 || v > 0.45) && this.index > 0) this.go(this.index - 1)
			else this.snapBack()
		} else if (g.kind === 'pan') {
			this.scheduleRender()
		} else if (g.kind === 'pending' && !cancelled && performance.now() - g.t0 < TAP_MS) {
			this.tap(pt, e.pointerType)
		}
	}

	tap(pt, type) {
		const now = performance.now()
		const prev = this.lastTap
		if (prev && now - prev.t < DOUBLE_TAP_MS && Math.hypot(pt.x - prev.x, pt.y - prev.y) < 40) {
			// Doppeltippen: an dieser Stelle vergrößern bzw. zurück zur ganzen Seite
			clearTimeout(this.tapTimer)
			this.lastTap = null
			if (this.zoom > 1.001) this.zoomTo(1)
			else this.zoomTo(2.5, pt.x, pt.y)
			return
		}
		this.lastTap = { t: now, x: pt.x, y: pt.y }
		clearTimeout(this.tapTimer)
		this.tapTimer = setTimeout(
			() => {
				this.lastTap = null
				const W = this.stage.clientWidth
				// Rand antippen blättert (nicht vergrößert, nicht mit der Maus außerhalb des Vollbilds)
				const edges = this.zoom <= 1.001 && (this.full || type !== 'mouse')
				if (edges && pt.x < W * 0.25) this.go(this.index - 1)
				else if (edges && pt.x > W * 0.75) this.go(this.index + 1)
				else if (this.full) this.showControls(this.root.classList.contains('pv-hide'))
			},
			DOUBLE_TAP_MS,
		)
	}

	wheel(e) {
		if (!this.doc) return
		const pt = this.local(e)
		if (e.ctrlKey || e.metaKey) {
			// Strg+Mausrad bzw. Aufziehen auf dem Touchpad
			e.preventDefault()
			this.zoomTo(this.zoom * Math.exp(-e.deltaY * 0.01), pt.x, pt.y, false)
		} else if (this.zoom > 1.001) {
			e.preventDefault()
			this.px -= e.deltaX
			this.py -= e.deltaY
			this.clampPan()
			this.applyTransforms()
		} else if (this.full) {
			// Im Vollbild blättert das Mausrad
			e.preventDefault()
			const now = performance.now()
			if (Math.abs(e.deltaY) < 4 && Math.abs(e.deltaX) < 4) return
			if (this.wheelAt && now - this.wheelAt < 350) {
				this.wheelAt = now
				return
			}
			this.wheelAt = now
			const d = Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY
			this.go(this.index + Math.sign(d))
		}
	}

	key_(e) {
		if (!this.doc || e.altKey || e.ctrlKey || e.metaKey) return
		if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return
		const map = {
			ArrowLeft: () => this.go(this.index - 1),
			ArrowRight: () => this.go(this.index + 1),
			PageUp: () => this.go(this.index - 1),
			PageDown: () => this.go(this.index + 1),
			' ': () => this.go(this.index + (e.shiftKey ? -1 : 1)),
			Home: () => this.go(0, false),
			End: () => this.go(this.count - 1, false),
			'+': () => this.zoomBy(1.5),
			'=': () => this.zoomBy(1.5),
			'-': () => this.zoomBy(1 / 1.5),
			0: () => this.zoomTo(1),
			r: () => this.rotate(),
			f: () => this.setFull(!this.full),
			ü: () => this.toggleOverview(),
			Escape: () => (this.overview ? this.toggleOverview() : this.full ? this.setFull(false) : null),
		}
		if (!this.full && (e.key === 'ArrowUp' || e.key === 'ArrowDown')) return
		if (this.full) {
			map.ArrowUp = () => (this.zoom > 1.001 ? this.panBy(0, 80) : this.go(this.index - 1))
			map.ArrowDown = () => (this.zoom > 1.001 ? this.panBy(0, -80) : this.go(this.index + 1))
		}
		const fn = map[e.key.length === 1 ? e.key.toLowerCase() : e.key] || map[e.key]
		if (!fn) return
		if (e.key === 'Escape' && !this.full && !this.overview) return
		e.preventDefault()
		e.stopPropagation()
		e.stopImmediatePropagation()
		fn()
	}

	panBy(x, y) {
		this.px += x
		this.py += y
		this.clampPan()
		this.applyTransforms(true)
		this.scheduleRender()
	}

	// ---------- Seitenübersicht ----------

	toggleOverview() {
		if (!this.doc) return
		if (this.overview) {
			this.overviewObserver?.disconnect()
			this.overview.remove()
			this.overview = null
			this.root.classList.remove('pv-ov')
			this.thumbs = null
			this.showControls(true)
			this.root.focus({ preventScroll: true })
			return
		}
		this.buildOverview()
	}

	buildOverview() {
		this.overviewObserver?.disconnect()
		this.overview?.remove()
		clearTimeout(this.hideTimer)
		const ov = el('div', 'pv-overview')
		const grid = el('div', 'pv-grid')
		ov.append(grid)
		this.thumbs = []
		const token = (this.overviewToken = (this.overviewToken || 0) + 1)
		this.overviewObserver = new IntersectionObserver(
			(entries) => {
				for (const en of entries) {
					if (!en.isIntersecting) continue
					this.overviewObserver.unobserve(en.target)
					this.renderThumb(Number(en.target.dataset.page), en.target, token)
				}
			},
			{ root: ov, rootMargin: '300px' },
		)
		for (let i = 0; i < this.count; i++) {
			const b = el('button', 'pv-thumb')
			b.type = 'button'
			b.dataset.page = i
			b.title = `Seite ${i + 1}`
			const n = el('span', 'pv-thumb-no')
			n.textContent = i + 1
			b.append(n)
			b.addEventListener('click', (e) => {
				e.stopPropagation()
				this.toggleOverview()
				this.go(i, false)
			})
			grid.append(b)
			this.thumbs.push(b)
			this.overviewObserver.observe(b)
		}
		this.overview = ov
		this.root.insertBefore(ov, this.bar)
		this.root.classList.add('pv-ov')
		this.markOverview()
		this.thumbs[this.index]?.scrollIntoView({ block: 'center' })
		this.showControls(true)
	}

	markOverview() {
		this.thumbs?.forEach((t, i) => t.classList.toggle('pv-current', i === this.index))
	}

	async renderThumb(i, box, token) {
		try {
			const page = await this.doc.getPage(i + 1)
			if (token !== this.overviewToken) return
			const rot = (page.rotate + this.rotation) % 360
			const vp1 = page.getViewport({ scale: 1, rotation: rot })
			const scale = (160 * (window.devicePixelRatio || 1)) / Math.max(vp1.width, vp1.height)
			const viewport = page.getViewport({ scale, rotation: rot })
			const canvas = document.createElement('canvas')
			canvas.width = Math.floor(viewport.width)
			canvas.height = Math.floor(viewport.height)
			await page.render({ canvas, viewport }).promise
			if (token !== this.overviewToken) return
			box.prepend(canvas)
		} catch (e) {
			if (!(e && e.name === 'RenderingCancelledException')) console.warn(e)
		}
	}

	// ---------- Abbau ----------

	destroy() {
		if (this.destroyed) return
		this.destroyed = true
		clearTimeout(this.tapTimer)
		clearTimeout(this.renderTimer)
		clearTimeout(this.hideTimer)
		clearTimeout(this.goTimer)
		this.overviewObserver?.disconnect()
		this.resizer.disconnect()
		for (const off of this.listeners) off()
		const fsEl = document.fullscreenElement || document.webkitFullscreenElement
		if (fsEl === this.root) (document.exitFullscreen || document.webkitExitFullscreen)?.call(document)?.catch?.(() => {})
		for (const p of this.pages.values()) if (p.task) p.task.cancel()
		this.pages.clear()
		if (this.doc) this.doc.destroy()
		else if (this.loadingTask) this.loadingTask.destroy()
		this.root.innerHTML = ''
		this.root.classList.remove('pv-root', 'pv-full', 'pv-hide', 'pv-zoomed')
	}
}
