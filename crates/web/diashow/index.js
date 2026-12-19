// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

/**
 * Diashow für Bilder und Videos (Vollbild). Büro lädt dieses Modul erst beim ersten
 * Öffnen (dynamic import aus crates/web/src/js.rs).
 *
 *   open(root, { items: [{id, title, kind: 'image'|'video', url, thumb}], index, play, onChange(id), onClose() })
 *
 * Wischen nach links/rechts, Tippen an den Rand oder die Pfeiltasten wechseln das Bild,
 * Leertaste bzw. ▶ startet/hält den automatischen Wechsel (Dauer je Bild wählbar; Videos
 * laufen bis zum Ende). Aufziehen mit zwei Fingern, Doppeltippen oder Strg+Mausrad
 * vergrößert ein Bild. „Zufällig“ mischt die Reihenfolge. Nach dem letzten Bild geht
 * es von vorn los. Bilder, die der Browser nicht anzeigen kann (z. B. HEIC, TIFF),
 * erscheinen als Vorschaubild.
 *
 * thumb: Vorschaubild (wird gezeigt, bis das Bild geladen ist; bei Videos als Standbild), leer = keins.
 * Gibt { destroy() } zurück.
 */

const here = new URL('.', import.meta.url)
const STORE = 'buero.diashow'
const GAP = 24
const MAX_ZOOM = 6
const TAP_MS = 280
const DOUBLE_TAP_MS = 300
const DURATIONS = [3, 5, 8, 10, 15, 20, 30, 60]

let styles = null
function loadStyles() {
	if (styles) return
	styles = document.createElement('link')
	styles.rel = 'stylesheet'
	styles.href = new URL('diashow.css', here).href
	document.head.append(styles)
}

const ICONS = {
	prev: '<path d="m15 18-6-6 6-6"/>',
	next: '<path d="m9 18 6-6-6-6"/>',
	play: '<polygon points="6 3 20 12 6 21 6 3"/>',
	pause: '<rect x="14" y="4" width="4" height="16" rx="1"/><rect x="6" y="4" width="4" height="16" rx="1"/>',
	shuffle:
		'<path d="m18 14 4 4-4 4"/><path d="m18 2 4 4-4 4"/><path d="M2 18h1.973a4 4 0 0 0 3.3-1.7l5.454-8.6a4 4 0 0 1 3.3-1.7H22"/><path d="M2 6h1.972a4 4 0 0 1 3.6 2.2"/><path d="M22 18h-6.041a4 4 0 0 1-3.3-1.8l-.359-.45"/>',
	close: '<path d="M18 6 6 18"/><path d="m6 6 12 12"/>',
	timer: '<circle cx="12" cy="13" r="8"/><path d="M12 9v4l2 2"/><path d="M10 2h4"/>',
}
const icon = (name) =>
	`<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${ICONS[name]}</svg>`

function el(tag, cls) {
	const e = document.createElement(tag)
	if (cls) e.className = cls
	return e
}

function button(name, title, onClick) {
	const b = el('button', 'ds-btn ds-b-' + name)
	b.type = 'button'
	b.innerHTML = icon(name)
	b.title = title
	b.setAttribute('aria-label', title)
	b.addEventListener('click', (ev) => {
		ev.stopPropagation()
		onClick()
	})
	return b
}

function loadSettings() {
	try {
		const s = JSON.parse(localStorage.getItem(STORE) || '{}')
		return { seconds: DURATIONS.includes(s.seconds) ? s.seconds : 5, shuffle: !!s.shuffle }
	} catch {
		return { seconds: 5, shuffle: false }
	}
}
function saveSettings(s) {
	try {
		localStorage.setItem(STORE, JSON.stringify(s))
	} catch {
		// nicht speicherbar: gilt dann nur jetzt
	}
}

const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v))

export function open(root, opts) {
	loadStyles()
	return new Diashow(root, opts)
}

class Diashow {
	constructor(root, { items, index = 0, play = false, onChange = null, onClose = null }) {
		this.root = root
		this.original = items
		this.onChange = onChange
		this.onClose = onClose
		this.settings = loadSettings()
		this.order = items.map((_, i) => i)
		this.pos = clamp(index, 0, items.length - 1) // Stelle in this.order
		if (this.settings.shuffle) this.shuffle(true)
		this.slides = new Map() // Stelle → { el, item, media, ready }
		this.running = false
		this.timer = 0
		this.zoom = 1
		this.px = 0
		this.py = 0
		this.dx = 0
		this.pointers = new Map()
		this.gesture = null
		this.lastTap = null
		this.listeners = []
		this.destroyed = false

		root.classList.add('ds-root')
		root.tabIndex = 0
		root.innerHTML = ''
		this.stage = el('div', 'ds-stage')
		this.track = el('div', 'ds-track')
		this.stage.append(this.track)
		this.progress = el('div', 'ds-progress')
		this.top = this.buildTop()
		this.bar = this.buildBar()
		root.append(this.stage, this.progress, this.top, this.bar)

		this.listen(this.stage, 'pointerdown', (e) => this.pointerDown(e))
		this.listen(this.stage, 'pointermove', (e) => this.pointerMove(e))
		this.listen(this.stage, 'pointerup', (e) => this.pointerUp(e))
		this.listen(this.stage, 'pointercancel', (e) => this.pointerUp(e, true))
		this.listen(this.stage, 'wheel', (e) => this.wheel(e), { passive: false })
		this.listen(this.stage, 'dblclick', (e) => e.preventDefault())
		this.listen(window, 'keydown', (e) => this.key(e), { capture: true })
		this.listen(this.bar, 'pointerdown', () => this.showControls(true))
		this.listen(this.top, 'pointerdown', () => this.showControls(true))
		this.listen(document, 'fullscreenchange', () => this.fullscreenChanged())
		this.listen(document, 'webkitfullscreenchange', () => this.fullscreenChanged())
		this.listen(document, 'visibilitychange', () => this.visibilityChanged())
		this.resizer = new ResizeObserver(() => this.layout())
		this.resizer.observe(this.stage)

		// Vollbild des Browsers, wo es geht; sonst deckt die Ebene das Fenster ab
		const req = root.requestFullscreen || root.webkitRequestFullscreen
		if (req) {
			try {
				const p = req.call(root, { navigationUI: 'hide' })
				if (p && p.catch) p.catch(() => {})
			} catch {
				// nicht erlaubt
			}
		}
		root.focus({ preventScroll: true })
		this.layout()
		this.showControls(true)
		if (play) this.setRunning(true)
	}

	listen(target, type, fn, opts) {
		target.addEventListener(type, fn, opts)
		this.listeners.push(() => target.removeEventListener(type, fn, opts))
	}

	get count() {
		return this.order.length
	}
	itemAt(pos) {
		return this.original[this.order[pos]]
	}
	wrap(pos) {
		return ((pos % this.count) + this.count) % this.count
	}

	// ---------- Oberfläche ----------

	buildTop() {
		const top = el('div', 'ds-top')
		this.titleEl = el('span', 'ds-title')
		this.counterEl = el('span', 'ds-counter')
		top.append(this.titleEl, this.counterEl, button('close', 'Schließen (Esc)', () => this.close()))
		return top
	}

	buildBar() {
		const bar = el('div', 'ds-bar')
		this.playBtn = button('play', 'Diashow starten (Leertaste)', () => this.setRunning(!this.running))
		this.shuffleBtn = button('shuffle', 'Zufällige Reihenfolge', () => this.shuffle(!this.settings.shuffle))
		const dur = el('label', 'ds-duration')
		dur.title = 'Anzeigedauer je Bild'
		dur.innerHTML = icon('timer')
		this.durationSel = el('select')
		this.durationSel.setAttribute('aria-label', 'Anzeigedauer je Bild')
		for (const s of DURATIONS) {
			const o = el('option')
			o.value = String(s)
			o.textContent = s < 60 ? `${s} s` : `${s / 60} min`
			this.durationSel.append(o)
		}
		this.durationSel.value = String(this.settings.seconds)
		this.durationSel.addEventListener('change', () => {
			this.settings.seconds = Number(this.durationSel.value)
			saveSettings(this.settings)
			if (this.running) this.schedule()
		})
		this.durationSel.addEventListener('keydown', (e) => e.stopPropagation())
		dur.append(this.durationSel)
		dur.addEventListener('click', (e) => e.stopPropagation())
		bar.append(
			button('prev', 'Voriges (←)', () => this.go(this.pos - 1)),
			this.playBtn,
			button('next', 'Nächstes (→)', () => this.go(this.pos + 1)),
			el('span', 'ds-sep'),
			dur,
			this.shuffleBtn,
		)
		return bar
	}

	updateBar() {
		const item = this.itemAt(this.pos)
		this.titleEl.textContent = item ? item.title : ''
		this.counterEl.textContent = `${this.pos + 1} / ${this.count}`
		this.playBtn.innerHTML = icon(this.running ? 'pause' : 'play')
		const t = this.running ? 'Diashow anhalten (Leertaste)' : 'Diashow starten (Leertaste)'
		this.playBtn.title = t
		this.playBtn.setAttribute('aria-label', t)
		this.shuffleBtn.classList.toggle('ds-on', this.settings.shuffle)
		this.shuffleBtn.setAttribute('aria-pressed', String(this.settings.shuffle))
		this.root.classList.toggle('ds-running', this.running)
		this.root.classList.toggle('ds-zoomed', this.zoom > 1.001)
	}

	showControls(show = true) {
		clearTimeout(this.hideTimer)
		this.root.classList.toggle('ds-hide', !show)
		if (show) this.hideTimer = setTimeout(() => this.showControls(false), 3000)
	}

	// ---------- Folien ----------

	slide(pos) {
		let s = this.slides.get(pos)
		if (s) return s
		const item = this.itemAt(pos)
		const box = el('div', 'ds-slide')
		const frame = el('div', 'ds-frame')
		box.append(frame)
		s = { el: box, frame, item, media: null, w: 0, h: 0 }
		if (item.kind === 'video') {
			const v = el('video')
			v.src = item.url
			v.preload = 'metadata'
			v.playsInline = true
			v.controls = true
			if (item.thumb) v.poster = item.thumb
			v.addEventListener('loadedmetadata', () => {
				s.w = v.videoWidth
				s.h = v.videoHeight
				if (this.slides.get(pos) === s) this.placeAll()
			})
			v.addEventListener('ended', () => {
				if (this.running && this.slides.get(this.pos) === s) this.go(this.pos + 1)
			})
			v.addEventListener('error', () => box.classList.add('ds-failed'))
			frame.append(v)
			s.media = v
		} else {
			// Vorschaubild sofort, das Bild selbst, sobald es geladen ist
			if (item.thumb) {
				const t = el('img', 'ds-thumb')
				t.src = item.thumb
				t.alt = ''
				t.decoding = 'async'
				t.addEventListener('load', () => {
					if (!s.w) {
						s.w = t.naturalWidth
						s.h = t.naturalHeight
						if (this.slides.get(pos) === s) this.placeAll()
					}
				})
				frame.append(t)
			}
			const img = el('img', 'ds-full')
			img.alt = item.title || ''
			img.decoding = 'async'
			img.draggable = false
			img.addEventListener('load', () => {
				s.w = img.naturalWidth
				s.h = img.naturalHeight
				box.classList.add('ds-loaded')
				if (this.slides.get(pos) === s) this.placeAll()
			})
			// Kann der Browser das Format nicht (HEIC, TIFF …), bleibt das Vorschaubild
			img.addEventListener('error', () => {
				img.remove()
				if (!item.thumb) box.classList.add('ds-failed')
			})
			img.src = item.url
			frame.append(img)
			s.media = img
		}
		const fail = el('div', 'ds-fail')
		fail.textContent = 'Kann nicht angezeigt werden'
		box.append(fail)
		this.slides.set(pos, s)
		return s
	}

	// Aktuelle Folie und Nachbarn anordnen, ferne abbauen
	layout() {
		if (this.destroyed || !this.count) return
		const want = new Set([this.pos, this.wrap(this.pos + 1), this.wrap(this.pos - 1)])
		for (const [pos, s] of this.slides) {
			if (!want.has(pos)) {
				if (s.media && s.media.tagName === 'VIDEO') {
					s.media.pause()
					s.media.removeAttribute('src')
					s.media.load()
				}
				s.el.remove()
				this.slides.delete(pos)
			}
		}
		for (const pos of want) {
			const s = this.slide(pos)
			if (!s.el.parentNode) this.track.append(s.el)
		}
		this.zoom = 1
		this.placeAll()
		this.updateBar()
	}

	// Größe des Inhalts bei Zoom 1 (ganz sichtbar, höchstens doppelte Originalgröße bei kleinen Bildern)
	fit(s) {
		const W = this.stage.clientWidth
		const H = this.stage.clientHeight
		if (!s.w || !s.h) return { w: W, h: H, W, H }
		const k = Math.min(W / s.w, H / s.h, s.item.kind === 'video' ? Infinity : 2)
		return { w: s.w * k, h: s.h * k, W, H }
	}

	placeAll() {
		const W = this.stage.clientWidth
		for (const [pos, s] of this.slides) {
			let off = pos - this.pos
			if (off !== 0) off = pos === this.wrap(this.pos + 1) ? 1 : -1
			s.el.style.transform = `translateX(${off * (W + GAP)}px)`
			const f = this.fit(s)
			s.frame.style.width = f.w + 'px'
			s.frame.style.height = f.h + 'px'
			if (off === 0) {
				if (this.zoom <= 1.001) {
					this.px = (f.W - f.w) / 2
					this.py = (f.H - f.h) / 2
				}
				s.frame.style.transform = `translate(${this.px}px, ${this.py}px) scale(${this.zoom})`
			} else {
				s.frame.style.transform = `translate(${(f.W - f.w) / 2}px, ${(f.H - f.h) / 2}px)`
			}
		}
		this.track.style.transform = `translateX(${this.dx}px)`
	}

	applyTransforms(animate = false) {
		this.track.classList.toggle('ds-anim', animate)
		this.track.style.transform = `translateX(${this.dx}px)`
		const s = this.slides.get(this.pos)
		if (s) {
			s.frame.classList.toggle('ds-anim', animate)
			s.frame.style.transform = `translate(${this.px}px, ${this.py}px) scale(${this.zoom})`
		}
		this.updateBar()
	}

	// ---------- Wechsel und Ablauf ----------

	go(pos, animate = true) {
		if (this.count < 2) {
			this.snapBack()
			return
		}
		const target = this.wrap(pos)
		if (target === this.pos) {
			this.snapBack()
			return
		}
		const dir = pos > this.pos ? 1 : -1
		const cur = this.slides.get(this.pos)
		if (cur && cur.media && cur.media.tagName === 'VIDEO') cur.media.pause()
		const W = this.stage.clientWidth
		const finish = () => {
			this.pos = target
			this.dx = 0
			this.track.classList.remove('ds-anim')
			this.layout()
			const item = this.itemAt(this.pos)
			if (this.onChange && item) this.onChange(item.id)
			this.started()
		}
		// bei zwei Bildern liegt das andere immer rechts
		const neighbour = Math.abs(pos - this.pos) === 1 && (this.count > 2 || dir > 0)
		if (animate && neighbour && this.zoom <= 1.001) {
			this.dx = -dir * (W + GAP)
			this.applyTransforms(true)
			clearTimeout(this.goTimer)
			this.goTimer = setTimeout(finish, 260)
		} else {
			finish()
		}
	}

	snapBack() {
		if (this.dx === 0) return
		this.dx = 0
		this.applyTransforms(true)
	}

	// Neue Folie ist sichtbar: Video ggf. abspielen, Zeitgeber für Bilder
	started() {
		clearTimeout(this.timer)
		this.progress.classList.remove('ds-progress-run')
		const s = this.slides.get(this.pos)
		if (!s || !this.running) return
		if (s.item.kind === 'video') {
			const v = s.media
			const p = v.play()
			if (p && p.catch) {
				p.catch(() => {
					// Ohne Ton darf der Browser abspielen
					v.muted = true
					v.play().catch(() => this.schedule())
				})
			}
		} else {
			this.schedule()
		}
	}

	schedule() {
		clearTimeout(this.timer)
		const ms = this.settings.seconds * 1000
		// Fortschrittsbalken neu starten
		this.progress.classList.remove('ds-progress-run')
		void this.progress.offsetWidth
		this.progress.style.transitionDuration = ms + 'ms'
		this.progress.classList.add('ds-progress-run')
		this.timer = setTimeout(() => {
			if (!this.running) return
			// Vergrößert oder gerade angefasst: noch etwas warten
			if (this.zoom > 1.001 || this.pointers.size) this.schedule()
			else this.go(this.pos + 1)
		}, ms)
	}

	setRunning(on) {
		this.running = on
		clearTimeout(this.timer)
		this.progress.classList.remove('ds-progress-run')
		const s = this.slides.get(this.pos)
		if (on) {
			this.zoom = 1
			this.placeAll()
			this.lockScreen()
			this.started()
			this.showControls(false)
		} else {
			if (s && s.media && s.media.tagName === 'VIDEO') s.media.pause()
			this.releaseScreen()
			this.showControls(true)
		}
		this.updateBar()
	}

	shuffle(on) {
		this.settings.shuffle = on
		saveSettings(this.settings)
		const curIndex = this.order[this.pos]
		if (on) {
			// aktuelles Bild zuerst, der Rest gemischt
			const rest = this.original.map((_, i) => i).filter((i) => i !== curIndex)
			for (let i = rest.length - 1; i > 0; i--) {
				const j = Math.floor(Math.random() * (i + 1))
				;[rest[i], rest[j]] = [rest[j], rest[i]]
			}
			this.order = [curIndex, ...rest]
			this.pos = 0
		} else {
			this.order = this.original.map((_, i) => i)
			this.pos = curIndex
		}
		if (!this.stage) return // aus dem Konstruktor
		for (const s of this.slides.values()) {
			if (s.media && s.media.tagName === 'VIDEO') s.media.pause()
			s.el.remove()
		}
		this.slides.clear()
		this.layout()
		if (this.running) this.started()
	}

	// Bildschirm während der Diashow nicht abschalten
	async lockScreen() {
		if (this.wakeLock || !navigator.wakeLock) return
		try {
			this.wakeLock = await navigator.wakeLock.request('screen')
			this.wakeLock.addEventListener?.('release', () => (this.wakeLock = null))
		} catch {
			// nicht erlaubt
		}
	}
	releaseScreen() {
		this.wakeLock?.release?.().catch?.(() => {})
		this.wakeLock = null
	}
	visibilityChanged() {
		if (document.visibilityState === 'visible' && this.running) this.lockScreen()
	}

	close() {
		if (this.onClose) this.onClose()
		else this.destroy()
	}

	fullscreenChanged() {
		const fsEl = document.fullscreenElement || document.webkitFullscreenElement
		// Vollbild beendet (Esc, Zurück-Taste): Diashow schließen
		if (!fsEl && this.wasFs) this.close()
		this.wasFs = fsEl === this.root
	}

	// ---------- Zoom ----------

	zoomTo(z, fx, fy, animate = true) {
		const s = this.slides.get(this.pos)
		if (!s || s.item.kind === 'video') return
		const f = this.fit(s)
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
	}

	clampPan() {
		const s = this.slides.get(this.pos)
		if (!s) return
		const f = this.fit(s)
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
		if (e.pointerType === 'mouse' && e.button !== 0) return
		// Bedienleiste des Videos (unten) dem Video überlassen
		if (e.target.tagName === 'VIDEO') {
			const r = e.target.getBoundingClientRect()
			if (e.clientY > r.bottom - 64) return
		}
		const pt = this.local(e)
		this.pointers.set(e.pointerId, pt)
		this.track.classList.remove('ds-anim')
		this.slides.get(this.pos)?.frame.classList.remove('ds-anim')
		if (this.pointers.size === 1) {
			this.gesture = { kind: 'pending', x0: pt.x, y0: pt.y, t0: performance.now(), px0: this.px, py0: this.py, last: [pt.x, performance.now()], vx: 0, target: e.target }
		} else if (this.pointers.size === 2) {
			const [a, b] = [...this.pointers.values()]
			this.dx = 0
			this.applyTransforms()
			this.gesture = { kind: 'pinch', dist: Math.hypot(a.x - b.x, a.y - b.y) || 1, mx: (a.x + b.x) / 2, my: (a.y + b.y) / 2, z0: this.zoom, px0: this.px, py0: this.py }
		}
	}

	pointerMove(e) {
		if (!this.pointers.has(e.pointerId)) return
		const pt = this.local(e)
		this.pointers.set(e.pointerId, pt)
		const g = this.gesture
		if (!g) return
		if (g.kind === 'pinch' && this.pointers.size >= 2) {
			const s = this.slides.get(this.pos)
			if (!s || s.item.kind === 'video') return
			const [a, b] = [...this.pointers.values()]
			const dist = Math.hypot(a.x - b.x, a.y - b.y) || 1
			const z = clamp(g.z0 * (dist / g.dist), 0.6, MAX_ZOOM)
			const k = z / g.z0
			this.zoom = z
			this.px = (a.x + b.x) / 2 - (g.mx - g.px0) * k
			this.py = (a.y + b.y) / 2 - (g.my - g.py0) * k
			this.applyTransforms()
			return
		}
		if (this.pointers.size !== 1) return
		const ddx = pt.x - g.x0
		const ddy = pt.y - g.y0
		if (g.kind === 'pending' && Math.hypot(ddx, ddy) > 8) {
			this.stage.setPointerCapture?.(e.pointerId)
			g.kind = this.zoom > 1.001 ? 'pan' : Math.abs(ddx) >= Math.abs(ddy) ? 'swipe' : 'vertical'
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
			this.dx = this.count > 1 ? ddx : ddx / 3
			this.applyTransforms()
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
				const [p] = [...this.pointers.values()]
				this.gesture = { kind: 'pan', x0: p.x, y0: p.y, px0: this.px, py0: this.py, last: [p.x, performance.now()], vx: 0 }
			} else if (this.pointers.size === 0) {
				this.gesture = null
				if (this.zoom < 1) this.zoomTo(1)
				else {
					this.clampPan()
					this.applyTransforms(true)
				}
			}
			return
		}
		if (this.pointers.size > 0) return
		this.gesture = null
		if (g.kind === 'swipe') {
			const W = this.stage.clientWidth
			if (!cancelled && (this.dx < -W * 0.18 || g.vx < -0.45)) this.go(this.pos + 1)
			else if (!cancelled && (this.dx > W * 0.18 || g.vx > 0.45)) this.go(this.pos - 1)
			else this.snapBack()
		} else if (g.kind === 'vertical') {
			// Nach unten wischen schließt (wie in Foto-Apps)
			if (!cancelled && pt.y - g.y0 > 120) this.close()
		} else if (g.kind === 'pending' && !cancelled && performance.now() - g.t0 < TAP_MS) {
			this.tap(pt, g.target)
		}
	}

	tap(pt, target) {
		const now = performance.now()
		const prev = this.lastTap
		const s = this.slides.get(this.pos)
		const video = s && s.item.kind === 'video'
		if (!video && prev && now - prev.t < DOUBLE_TAP_MS && Math.hypot(pt.x - prev.x, pt.y - prev.y) < 40) {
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
				const edges = this.zoom <= 1.001
				if (edges && pt.x < W * 0.2) this.go(this.pos - 1)
				else if (edges && pt.x > W * 0.8) this.go(this.pos + 1)
				else if (video && target && target.tagName === 'VIDEO') {
					// Video: Leisten des Videos zeigen sich selbst; unsere mit einblenden
					this.showControls(true)
				} else this.showControls(this.root.classList.contains('ds-hide'))
			},
			video ? 0 : DOUBLE_TAP_MS,
		)
	}

	wheel(e) {
		const pt = this.local(e)
		e.preventDefault()
		if (e.ctrlKey || e.metaKey) {
			this.zoomTo(this.zoom * Math.exp(-e.deltaY * 0.01), pt.x, pt.y, false)
		} else if (this.zoom > 1.001) {
			this.px -= e.deltaX
			this.py -= e.deltaY
			this.clampPan()
			this.applyTransforms()
		} else {
			const now = performance.now()
			if (Math.abs(e.deltaY) < 4 && Math.abs(e.deltaX) < 4) return
			if (this.wheelAt && now - this.wheelAt < 350) {
				this.wheelAt = now
				return
			}
			this.wheelAt = now
			const d = Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY
			this.go(this.pos + Math.sign(d))
		}
	}

	key(e) {
		if (e.altKey || e.ctrlKey || e.metaKey) return
		if (e.target instanceof HTMLInputElement || e.target instanceof HTMLSelectElement) return
		const map = {
			ArrowLeft: () => this.go(this.pos - 1),
			ArrowRight: () => this.go(this.pos + 1),
			ArrowUp: () => this.go(this.pos - 1),
			ArrowDown: () => this.go(this.pos + 1),
			PageUp: () => this.go(this.pos - 1),
			PageDown: () => this.go(this.pos + 1),
			Home: () => this.go(0, false),
			End: () => this.go(this.count - 1, false),
			' ': () => this.setRunning(!this.running),
			Enter: () => this.setRunning(!this.running),
			'+': () => this.zoomTo(this.zoom * 1.5),
			'-': () => this.zoomTo(this.zoom / 1.5),
			0: () => this.zoomTo(1),
			z: () => this.shuffle(!this.settings.shuffle),
			Escape: () => this.close(),
		}
		const fn = map[e.key.length === 1 ? e.key.toLowerCase() : e.key]
		if (!fn) return
		e.preventDefault()
		e.stopPropagation()
		e.stopImmediatePropagation()
		fn()
	}

	// ---------- Abbau ----------

	destroy() {
		if (this.destroyed) return
		this.destroyed = true
		clearTimeout(this.timer)
		clearTimeout(this.tapTimer)
		clearTimeout(this.hideTimer)
		clearTimeout(this.goTimer)
		this.releaseScreen()
		this.resizer.disconnect()
		for (const off of this.listeners) off()
		for (const s of this.slides.values()) {
			if (s.media && s.media.tagName === 'VIDEO') {
				s.media.pause()
				s.media.removeAttribute('src')
				s.media.load()
			}
		}
		this.slides.clear()
		const fsEl = document.fullscreenElement || document.webkitFullscreenElement
		if (fsEl === this.root) (document.exitFullscreen || document.webkitExitFullscreen)?.call(document)?.catch?.(() => {})
		this.root.innerHTML = ''
		this.root.classList.remove('ds-root', 'ds-hide', 'ds-running', 'ds-zoomed')
	}
}
