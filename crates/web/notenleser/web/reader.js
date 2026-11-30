import { MUSIC_FONT, MuseScoreDocument } from '../core/museScoreDocument.js'
import { ScoreNavigator } from '../core/navigator.js'
import { scoreParts } from '../core/performance.js'
import { AudioPlayer } from './audioPlayer.js'
import { SoundBank } from './soundBank.js'
import { CameraGestures, drawGestureDebug } from './cameraGestures.js'
import { button, el, showPartsDialog, showSettingsDialog } from './ui.js'

// Taken from the NotenLeser (https://github.com/ManniManfred/NotenLeser) and reduced to MuseScore files from
// Büro: no PDFs, no manual system marks, no setlists, no file browser. The list of scores (e.g. the
// MuseScore documents of a collection) comes from Büro.

const ACCENT = '#c49848'
const MAX_VOICE = 6
const PLAYBACK_SPEEDS = [50, 75, 100, 125]
const PAGE_CACHE = 8

/**
 * Full-screen score reader. Platform services are injected:
 *   files:    the scores to page through, [{id, name, url}]; url is fetched to read the file
 *   index:    the score to open first
 *   settings: settings store (load, save)
 *   fontUrl:  URL of the Leland music font
 *   soundUrl: address of a sampled instrument by name (optional; without it playback is synthesized)
 *   version:  version shown in the settings
 *   onFileChange(file, index): called after a score was opened
 *   onClose():                 the close button was pressed
 */
export class Reader {
	constructor(root, { files, index = 0, settings, fontUrl, soundUrl = null, version, onFileChange, onClose }) {
		this.root = root
		this.settingsStore = settings
		this.settings = settings.load()
		this.fontUrl = fontUrl
		this.soundBank = soundUrl ? new SoundBank(soundUrl) : null
		this.version = version
		this.onFileChange = onFileChange || (() => {})
		this.onClose = onClose || (() => {})
		this.files = files
		this.fileIndex = -1
		this.doc = null
		this.nav = null
		this.displayName = ''
		this.openToken = 0
		this.renderToken = 0
		this.pageCache = new Map()
		this.cacheWidth = 0
		this.shownParts = []
		this.player = null
		this.range = null // {first, last} measure indices to play
		this.rangeFirst = null // first measure picked while marking a range, -1 before it is picked
		this.mix = null // {parts, others} when only some parts are played
		this.cursorPage = -1; this.cursorSystem = -1
		this.queue = Promise.resolve()
		this.pointers = new Map()
		this.wakeLock = null
		this.camera = null
		this.lastGesture = null
		this.wheelAccumulator = 0; this.wheelBlockedUntil = 0
		this.build()
		this.bindEvents()
		this.refreshInfo()
		this.updateCamera()
		this.openFile(Math.max(0, Math.min(files.length - 1, index)))
	}

	// ---- UI construction ----------------------------------------------------------------------------------

	build() {
		const r = this.root
		r.classList.add('nl-root')
		this.canvas = el('canvas', { class: 'nl-score' })
		this.cursorMeasure = el('div', { class: 'nl-cursor-measure' })
		this.cursorLine = el('div', { class: 'nl-cursor-line' })
		this.titleView = el('div', { class: 'nl-title' })
		this.info = el('div', { class: 'nl-info' })
		this.playButton = button('▶', () => this.togglePlayback(), 'Abspielen')
		this.rangeButton = button('Bereich', () => this.toggleRange(), 'Takte zum Abspielen markieren')
		this.partsButton = button('Stimmen', () => this.chooseParts(), 'Stimmen zum Abspielen wählen')
		this.detectionButton = button('System', () => this.toggleDetection())
		this.fullscreenButton = button('⛶', () => this.toggleFullscreen(), 'Vollbild')
		const tools = el('div', { class: 'nl-tools' }, [
			this.playButton, this.rangeButton, this.partsButton,
			this.detectionButton,
			button('⚙', () => this.showSettings(), 'Einstellungen'),
			this.fullscreenButton,
			button('✕', () => this.close(), 'Schließen'),
		])
		this.playButton.classList.add('nl-big')
		this.overlay = el('div', { class: 'nl-panel nl-overlay' }, [this.titleView, this.info, tools])
		this.overlay.addEventListener('pointerdown', () => this.showControls())
		this.banner = el('div', { class: 'nl-panel nl-banner' })
		this.toastView = el('div', { class: 'nl-toast' })
		this.debugCanvas = el('canvas', { class: 'nl-panel nl-debug' })
		r.replaceChildren(this.canvas, this.cursorMeasure, this.cursorLine, this.overlay, this.banner, this.debugCanvas, this.toastView)
		this.updateToolButtons()
	}

	versionLabel() { return this.version ? 'Büro ' + this.version : '' }

	updateToolButtons() {
		const auto = this.nav ? this.nav.autoDetection : true
		this.detectionButton.textContent = auto ? 'System' : 'Seitenweise'
		this.detectionButton.classList.toggle('nl-accent', auto)
		this.detectionButton.title = auto ? 'Systemweise blättern (umschalten auf seitenweise)' : 'Seitenweise blättern (umschalten auf systemweise)'
		this.updatePlayButton()
	}

	updatePlayButton() {
		this.playButton.hidden = !this.player
		const playing = !!(this.player && this.player.playing)
		this.playButton.textContent = playing ? '■' : '▶'
		this.playButton.title = playing ? 'Wiedergabe beenden' : 'Abspielen'
		this.playButton.classList.toggle('nl-accent', playing)
		this.rangeButton.hidden = this.playButton.hidden
		this.partsButton.hidden = this.playButton.hidden || !this.doc || scoreParts(this.doc.score).length < 2
		this.partsButton.classList.toggle('nl-accent', !!this.mix)
		this.rangeButton.classList.toggle('nl-accent', !!this.range || this.rangeFirst !== null)
		this.rangeButton.textContent = this.rangeFirst !== null ? 'Abbrechen' : this.range ? 'Takt ' + rangeLabel(this.range) : 'Bereich'
		this.rangeButton.title = this.rangeFirst !== null ? 'Markieren abbrechen' : this.range ? 'Bereich aufheben' : 'Takte zum Abspielen markieren'
	}

	refreshInfo() {
		this.titleView.textContent = this.displayName
		if (!this.doc) { this.info.textContent = ''; return }
		const nav = this.nav
		const separator = '  ·  '
		const filePosition = this.files.length > 1 ? separator + this.positionLabel() : ''
		const pagePosition = `Seite ${nav.page + 1}/${this.doc.pageCount}`
		if (!nav.autoDetection) {
			this.info.textContent = pagePosition + filePosition + separator + 'Seitenmodus'
			return
		}
		const known = nav.knownSystemCount(nav.page)
		const count = known ? known : 4
		const visible = nav.visible.length > 1 ? `${separator}${nav.visible.length} im Bild` : ''
		const range = (this.range ? `${separator}Bereich: Takt ${rangeLabel(this.range)}` : '')
			+ (this.mix ? `${separator}${this.mixLabel()}` : '')
		this.info.textContent = `${pagePosition}${filePosition}${separator}System ${nav.system + 1}/${count}${visible}${range}`
	}

	showControls() {
		clearTimeout(this.hideControlsTimer)
		this.overlay.hidden = false
		this.overlay.classList.remove('nl-faded')
		// Without a score (still loading or unreadable) the close button stays in reach.
		if (this.doc) this.hideControlsTimer = setTimeout(() => this.hideControls(), 3500)
	}

	hideControls() {
		clearTimeout(this.hideControlsTimer)
		if (this.root.querySelector('.nl-dialog') || !this.doc) return
		this.overlay.classList.add('nl-faded')
	}

	toggleControls() {
		if (!this.overlay.hidden && !this.overlay.classList.contains('nl-faded')) this.hideControls()
		else this.showControls()
	}

	showBanner(text, persistent = false) {
		clearTimeout(this.bannerTimer)
		this.banner.textContent = text
		this.banner.classList.add('nl-visible')
		if (!persistent) this.bannerTimer = setTimeout(() => this.hideBanner(), 1400)
	}

	hideBanner() { this.banner.classList.remove('nl-visible') }

	toast(text, long = false) {
		clearTimeout(this.toastTimer)
		this.toastView.textContent = text
		this.toastView.classList.add('nl-visible')
		this.toastTimer = setTimeout(() => this.toastView.classList.remove('nl-visible'), long ? 4000 : 2000)
	}

	// ---- events -------------------------------------------------------------------------------------------

	bindEvents() {
		const c = this.canvas
		c.addEventListener('pointerdown', e => this.onPointerDown(e))
		c.addEventListener('pointermove', e => this.onPointerMove(e))
		c.addEventListener('pointerup', e => this.onPointerUp(e))
		c.addEventListener('pointercancel', e => { this.pointers.delete(e.pointerId); this.multiTouch = false })
		c.addEventListener('wheel', e => this.onWheel(e), { passive: false })
		c.addEventListener('contextmenu', e => e.preventDefault())
		this.keyHandler = e => this.onKey(e)
		// Capture phase: the reader lies above Büro, whose own shortcuts must not see these keys.
		document.addEventListener('keydown', this.keyHandler, true)
		this.resizeObserver = new ResizeObserver(() => { if (this.doc) this.render() })
		this.resizeObserver.observe(this.root)
		this.visibilityHandler = () => {
			if (document.hidden) this.stopPlayback()
			this.updateWakeLock()
			this.updateCamera()
		}
		document.addEventListener('visibilitychange', this.visibilityHandler)
		this.fullscreenHandler = () => this.fullscreenButton.classList.toggle('nl-accent', this.isFullscreen())
		document.addEventListener('fullscreenchange', this.fullscreenHandler)
		document.addEventListener('webkitfullscreenchange', this.fullscreenHandler)
	}

	/** Serialises navigation so that fast pedal presses or swipes never overtake each other. */
	run(action) {
		this.queue = this.queue.then(action).catch(e => { console.error(e); this.toast('Fehler: ' + e.message, true) })
		return this.queue
	}

	pointerAverage() {
		let x = 0, y = 0
		for (const p of this.pointers.values()) { x += p.x; y += p.y }
		return { x: x / this.pointers.size, y: y / this.pointers.size }
	}

	local(e) {
		const rect = this.canvas.getBoundingClientRect()
		return { x: e.clientX - rect.left, y: e.clientY - rect.top }
	}

	onPointerDown(e) {
		if (!this.doc) { this.showControls(); return }
		this.canvas.setPointerCapture(e.pointerId)
		const point = this.local(e)
		this.pointers.set(e.pointerId, point)
		if (this.pointers.size === 1) {
			this.touchStart = point
			this.multiTouch = false
		} else {
			this.multiTouch = true
			if (this.pointers.size === 2) { this.twoFingerStart = this.pointerAverage(); this.twoFingerHandled = false } else this.twoFingerHandled = true
		}
	}

	onPointerMove(e) {
		if (!this.pointers.has(e.pointerId)) return
		this.pointers.set(e.pointerId, this.local(e))
		if (this.pointers.size > 1) this.multiTouch = true
	}

	onPointerUp(e) {
		if (!this.pointers.has(e.pointerId)) return
		const point = this.local(e)
		this.pointers.set(e.pointerId, point)
		const width = this.canvas.clientWidth, height = this.canvas.clientHeight
		if (this.pointers.size === 2) {
			// A two-finger swipe pages by the whole screen.
			if (!this.twoFingerHandled) {
				this.twoFingerHandled = true
				const average = this.pointerAverage()
				const dx = average.x - this.twoFingerStart.x, dy = average.y - this.twoFingerStart.y
				if (Math.abs(dx) > Math.max(48, width * 0.12) && Math.abs(dx) > Math.abs(dy)) {
					this.run(() => (dx < 0 ? this.next(true) : this.previous(true)))
				}
			}
			this.pointers.delete(e.pointerId)
			return
		}
		this.pointers.delete(e.pointerId)
		if (this.pointers.size > 0 || this.multiTouch) return
		const dx = point.x - this.touchStart.x, dy = point.y - this.touchStart.y
		const tap = Math.abs(dx) < 16 && Math.abs(dy) < 16
		if (Math.abs(dx) > Math.max(48, width * 0.12) && Math.abs(dx) > Math.abs(dy)) {
			this.run(() => (dx < 0 ? this.next() : this.previous()))
		} else if (Math.abs(dy) > Math.max(64, height * 0.15) && Math.abs(dy) > Math.abs(dx) * 1.3) {
			this.switchFile(dy < 0 ? 1 : -1)
		} else if (tap) {
			if (this.rangeFirst !== null) this.pickRangeMeasure(point)
			else this.toggleControls()
		}
	}

	onWheel(e) {
		if (!this.doc) return
		e.preventDefault()
		// A mouse wheel or touchpad scroll turns one system per notch.
		const now = performance.now()
		if (now < this.wheelBlockedUntil) return
		this.wheelAccumulator += e.deltaMode === 1 ? e.deltaY * 30 : e.deltaY
		if (Math.abs(this.wheelAccumulator) < 60) return
		const direction = Math.sign(this.wheelAccumulator)
		this.wheelAccumulator = 0
		this.wheelBlockedUntil = now + 250
		this.run(() => (direction > 0 ? this.next() : this.previous()))
	}

	/**
	 * Bluetooth page turners pose as keyboards and send arrow, page or media keys.
	 * A held pedal repeats its key; it should still turn only once.
	 */
	onKey(e) {
		if (!this.root.isConnected) return
		// The reader covers Büro: its shortcuts (search, close, …) must not react underneath.
		// The reader's own dialogs listen on the document as well and still get the key.
		e.stopPropagation()
		if (e.ctrlKey || e.metaKey || e.altKey) return
		const target = e.target
		if (target && (target.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(target.tagName))) return
		if (this.root.querySelector('.nl-dialog')) return
		if (e.key === 'Escape') {
			// In fullscreen the browser leaves fullscreen itself; otherwise Escape closes the reader.
			if (this.isFullscreen()) return
			e.preventDefault()
			if (this.rangeFirst !== null) this.cancelRangeSelection()
			else this.close()
			return
		}
		if ((e.key === 'f' || e.key === 'F') && !e.repeat) { e.preventDefault(); this.toggleFullscreen(); return }
		if (!this.doc) return
		const direction = pedalDirection(e.key)
		if (direction === 0) return
		e.preventDefault()
		if (e.repeat) return
		this.run(() => (direction > 0 ? this.next() : this.previous()))
	}

	// ---- files --------------------------------------------------------------------------------------------

	positionLabel(separator = '/') { return `Lied ${this.fileIndex + 1}${separator}${this.files.length}` }

	/** Opens the next (1) or previous (-1) score of the list. */
	switchFile(direction, startAtEnd = false) {
		const target = this.fileIndex + direction
		if (target < 0 || target >= this.files.length) {
			if (this.files.length > 1) this.showBanner(direction > 0 ? 'Letztes Lied der Sammlung' : 'Erstes Lied der Sammlung')
			else this.showBanner(direction > 0 ? 'Ende der Noten' : 'Anfang der Noten')
			return false
		}
		this.canvas.style.transition = 'transform 180ms, opacity 180ms'
		this.canvas.style.transform = `translateY(${-direction * 8}%)`
		this.canvas.style.opacity = '0'
		this.switchDirection = direction
		this.openFile(target, startAtEnd)
		return true
	}

	async openFile(index, startAtEnd = false) {
		const file = this.files[index]
		if (!file) return
		const token = ++this.openToken
		// Must happen right away: browsers only allow fullscreen shortly after a click or key press.
		if (this.settings.autoFullscreen) this.enterFullscreen(true)
		if (!this.doc) { this.displayName = file.name; this.refreshInfo(); this.showControls() }
		this.showBanner(this.files.length > 1 ? `Lied ${index + 1} / ${this.files.length} wird geladen …` : `${file.name} wird geladen …`, true)
		try {
			const response = await fetch(file.url)
			if (!response.ok) throw new Error(response.status === 404 ? 'Datei nicht gefunden' : `HTTP ${response.status}`)
			const data = new Uint8Array(await response.arrayBuffer())
			await loadMusicFont(this.fontUrl)
			const doc = await MuseScoreDocument.open(data, {
				parseXml: text => new DOMParser().parseFromString(text, 'application/xml'),
				createCanvas,
			})
			if (token !== this.openToken) { doc.close(); return }
			this.closeDocument()
			this.doc = doc
			this.fileIndex = index
			this.displayName = file.name
			// Every page of an engraved score knows its systems; nothing has to be detected.
			this.nav = new ScoreNavigator(doc, async () => ({ systems: [], staves: [] }))
			this.nav.twoSystemsMinimum = this.settings.twoSystemsMinimum
			this.updateViewport()
			if (startAtEnd) await this.nav.goToEnd()
			this.player = new AudioPlayer(doc.score, this.soundBank)
			this.player.onLoading = () => this.showBanner('Instrumente werden geladen …', true)
			this.updateToolButtons()
			this.showControls()
			await this.render()
			this.revealScore()
			this.onFileChange(file, index)
			this.updateWakeLock()
			this.refreshInfo()
			this.showBanner(this.files.length > 1 ? `${file.name}\n${this.positionLabel(' / ')}` : file.name)
		} catch (e) {
			if (token !== this.openToken) return
			console.error(e)
			this.hideBanner()
			this.revealScore()
			this.showControls()
			this.toast('Lesefehler: ' + e.message, true)
		}
	}

	revealScore() {
		const c = this.canvas
		if (this.switchDirection) {
			c.style.transition = 'none'
			c.style.transform = `translateY(${this.switchDirection * 8}%)`
			void c.offsetWidth
		}
		this.switchDirection = 0
		c.style.transition = 'transform 220ms, opacity 220ms'
		c.style.transform = ''
		c.style.opacity = '1'
	}

	closeDocument() {
		this.stopPlayback()
		if (this.player) this.player.close()
		this.player = null
		try { if (this.doc) this.doc.close() } catch (e) { console.warn(e) }
		this.doc = null
		this.nav = null
		this.range = null
		this.rangeFirst = null
		this.mix = null
		this.pageCache.clear()
	}

	// ---- rendering ----------------------------------------------------------------------------------------

	renderWidth() {
		const ratio = window.devicePixelRatio || 1
		return Math.max(1000, Math.min(2600, Math.round(this.canvas.clientWidth * ratio)))
	}

	async pageCanvas(page) {
		const width = this.renderWidth()
		if (width !== this.cacheWidth) { this.pageCache.clear(); this.cacheWidth = width }
		let entry = this.pageCache.get(page)
		if (!entry) {
			entry = this.doc.renderPage(page, width)
			this.pageCache.set(page, entry)
			entry.catch(() => this.pageCache.delete(page))
			while (this.pageCache.size > PAGE_CACHE) this.pageCache.delete(this.pageCache.keys().next().value)
		} else {
			// Keep recently used pages at the end of the cache.
			this.pageCache.delete(page); this.pageCache.set(page, entry)
		}
		return entry
	}

	updateViewport() {
		if (this.nav) this.nav.setViewport(this.canvas.clientWidth, this.canvas.clientHeight, 7)
	}

	/** Lays out the current position and draws it. */
	async render() {
		if (!this.doc) return
		const token = ++this.renderToken
		this.updateViewport()
		const nav = this.nav
		if (nav.autoDetection) await nav.computeVisible()
		const pages = nav.autoDetection ? [...new Set(nav.visible.map(s => s.page))] : [nav.page]
		const canvases = new Map()
		for (const page of pages) canvases.set(page, await this.pageCanvas(page))
		const highlights = new Map()
		if (this.settings.voice > 0) {
			const systems = nav.autoDetection ? nav.visible : await this.pageSystemRefs(nav.page)
			for (const system of systems) {
				highlights.set(system, await nav.voiceStaff(system.page, system.top, system.bottom, this.settings.voice))
			}
		}
		if (token !== this.renderToken) return
		this.frame = { canvases, highlights }
		this.draw()
		this.refreshInfo()
		this.prefetch()
	}

	async pageSystemRefs(page) {
		const systems = await this.nav.systemsOf(page)
		const refs = []
		for (let i = 0; i + 1 < systems.length; i += 2) refs.push({ page, index: i / 2, top: systems[i], bottom: systems[i + 1] })
		return refs
	}

	/** Renders the following pages in the background so turning stays quick. */
	prefetch() {
		const nav = this.nav
		const last = nav.visible.length ? nav.visible[nav.visible.length - 1].page : nav.page
		const doc = this.doc
		setTimeout(() => {
			if (this.doc !== doc) return
			for (let page = last + 1; page <= last + 2 && page < doc.pageCount; page++) this.pageCanvas(page).catch(() => {})
		}, 300)
	}

	prepareCanvas() {
		const ratio = window.devicePixelRatio || 1
		const width = this.canvas.clientWidth, height = this.canvas.clientHeight
		const pixelWidth = Math.round(width * ratio), pixelHeight = Math.round(height * ratio)
		if (this.canvas.width !== pixelWidth || this.canvas.height !== pixelHeight) {
			this.canvas.width = pixelWidth; this.canvas.height = pixelHeight
		}
		const c = this.canvas.getContext('2d')
		c.setTransform(ratio, 0, 0, ratio, 0, 0)
		c.fillStyle = '#000'
		c.fillRect(0, 0, width, height)
		c.imageSmoothingQuality = 'high'
		return { c, width, height }
	}

	draw() {
		if (!this.doc || !this.frame) return
		if (this.nav.autoDetection) this.drawSystems()
		else this.drawPage()
		this.drawRange()
		this.updatePlaybackCursor(false)
	}

	drawSystems() {
		const { c, width, height } = this.prepareCanvas()
		const nav = this.nav
		const systems = nav.visible.filter(s => this.frame.canvases.has(s.page))
		if (systems.length === 0) return
		const gap = nav.gap
		const total = systems.reduce((sum, s) => sum + s.height, 0) + gap * (systems.length - 1)
		const scale = Math.min(1, height / total)
		const offsetX = (width - width * scale) / 2, offsetY = (height - total * scale) / 2
		c.fillStyle = '#fff'
		c.fillRect(offsetX, offsetY, width * scale, total * scale)
		this.shownParts = []
		let y = 0
		systems.forEach((system, i) => {
			const page = this.frame.canvases.get(system.page)
			const sy = system.top * page.height, sh = Math.max(1, (system.bottom - system.top) * page.height)
			const dy = offsetY + y * scale, dh = system.height * scale
			c.drawImage(page, 0, sy, page.width, sh, offsetX, dy, width * scale, dh)
			this.shownParts.push({ page: system.page, top: system.top, bottom: system.bottom, x: offsetX, y: dy, width: width * scale, height: dh })
			const staff = this.frame.highlights.get(system)
			if (staff) this.drawVoiceHighlight(c, staff, system, offsetX, dy, width * scale, dh)
			const label = `${system.page + 1}·${system.index + 1}`
			c.font = '500 10px system-ui, sans-serif'
			const badgeHeight = 17, badgeWidth = Math.max(27, c.measureText(label).width + 8)
			const bx = offsetX + 5, by = dy + 3
			const current = system.page === nav.page && system.index === nav.system
			c.fillStyle = current ? 'rgba(20,112,196,.92)' : 'rgba(35,43,52,.8)'
			roundRect(c, bx, by, badgeWidth, badgeHeight, badgeHeight / 2)
			c.fill()
			c.fillStyle = '#fff'
			c.textAlign = 'center'
			c.textBaseline = 'middle'
			c.fillText(label, bx + badgeWidth / 2, by + badgeHeight / 2 + 0.5)
			y += system.height
			if (i + 1 < systems.length) {
				c.strokeStyle = 'rgba(75,83,91,.57)'
				c.lineWidth = 1
				const lineY = offsetY + (y + gap / 2) * scale
				c.beginPath(); c.moveTo(offsetX, lineY); c.lineTo(offsetX + width * scale, lineY); c.stroke()
				y += gap
			}
		})
	}

	/** Page geometry in screen pixels for the page mode. */
	pageGeometry() {
		const width = this.canvas.clientWidth, height = this.canvas.clientHeight
		const naturalHeight = width * this.doc.pageAspect(this.nav.page)
		const scale = Math.min(1, height / naturalHeight)
		const w = width * scale, h = naturalHeight * scale
		return { x: (width - w) / 2, y: (height - h) / 2, width: w, height: h, scale }
	}

	drawPage() {
		const { c } = this.prepareCanvas()
		const page = this.frame.canvases.get(this.nav.page)
		if (!page) return
		const g = this.pageGeometry()
		c.drawImage(page, g.x, g.y, g.width, g.height)
		this.shownParts = [{ page: this.nav.page, top: 0, bottom: 1, x: g.x, y: g.y, width: g.width, height: g.height }]
		for (const [system, staff] of this.frame.highlights) {
			if (!staff) continue
			this.drawVoiceHighlight(c, staff, system, g.x, g.y + system.top * g.height, g.width, (system.bottom - system.top) * g.height)
		}
	}

	/** Tints the player's staff; multiplying keeps the notes black while the paper turns amber. */
	drawVoiceHighlight(c, staff, system, x, y, width, height) {
		const ratioHeight = system.bottom - system.top
		const toY = ratio => y + (ratio - system.top) / ratioHeight * height
		const pad = (staff.bottom - staff.top) * 0.55
		const top = Math.max(y, toY(staff.top - pad)), bottom = Math.min(y + height, toY(staff.bottom + pad))
		if (bottom <= top) return
		c.save()
		c.globalCompositeOperation = 'multiply'
		c.fillStyle = '#ffe8aa'
		c.fillRect(x, top, width, bottom - top)
		c.restore()
		c.fillStyle = ACCENT
		c.fillRect(x, top, Math.max(4, width / 160), bottom - top)
	}

	// ---- navigation ---------------------------------------------------------------------------------------

	async next(wholeScreen = false) {
		if (!this.doc) return
		const result = await this.nav.next(wholeScreen)
		if (result === 'end') {
			if (this.fileIndex + 1 < this.files.length) { this.switchFile(1); return }
			this.showBanner('Ende der Noten')
		}
		await this.render()
	}

	async previous(wholeScreen = false) {
		if (!this.doc) return
		const result = await this.nav.previous(wholeScreen)
		if (result === 'start') {
			if (this.fileIndex > 0) { this.switchFile(-1, true); return }
			this.showBanner('Anfang der Noten')
		}
		await this.render()
	}

	toggleDetection() {
		if (!this.doc) return
		this.nav.autoDetection = !this.nav.autoDetection
		this.nav.system = 0
		this.updateToolButtons()
		this.toast(this.nav.autoDetection ? 'Systemweise blättern' : 'Seitenweise blättern')
		this.run(() => this.render())
	}

	static fullscreenSupported() {
		return !!(document.fullscreenEnabled || document.webkitFullscreenEnabled)
	}

	isFullscreen() {
		return (document.fullscreenElement || document.webkitFullscreenElement) === this.root
	}

	/** Enters the browser's fullscreen mode; quiet attempts fail silently when the browser refuses. */
	enterFullscreen(quiet = false) {
		if (this.isFullscreen() || !Reader.fullscreenSupported()) return false
		const request = this.root.requestFullscreen || this.root.webkitRequestFullscreen
		try {
			const result = request.call(this.root, { navigationUI: 'hide' })
			if (result && result.catch) result.catch(() => { if (!quiet) this.toast('Der Browser hat den Vollbildmodus abgelehnt') })
			return true
		} catch (e) {
			if (!quiet) this.toast('Der Browser hat den Vollbildmodus abgelehnt')
			return false
		}
	}

	exitFullscreen() {
		if (!this.isFullscreen()) return
		const exit = document.exitFullscreen || document.webkitExitFullscreen
		if (exit) { const result = exit.call(document); if (result && result.catch) result.catch(() => {}) }
	}

	toggleFullscreen() {
		if (this.isFullscreen()) { this.exitFullscreen(); return }
		if (Reader.fullscreenSupported()) { this.enterFullscreen(false); return }
		this.toast('Dieser Browser bietet keinen Vollbildmodus für Webseiten an', true)
	}

	async updateWakeLock() {
		const wanted = !!this.doc && !document.hidden && this.root.isConnected
		if (!('wakeLock' in navigator)) return
		try {
			if (wanted && !this.wakeLock) {
				this.wakeLock = await navigator.wakeLock.request('screen')
				this.wakeLock.addEventListener('release', () => { this.wakeLock = null })
			} else if (!wanted && this.wakeLock) {
				await this.wakeLock.release()
				this.wakeLock = null
			}
		} catch (e) { /* not allowed, e.g. without user interaction */ }
	}

	// ---- playback -----------------------------------------------------------------------------------------

	async togglePlayback() {
		if (!this.player) return
		if (this.player.playing) { this.stopPlayback(); return }
		if (this.rangeFirst !== null) this.cancelRangeSelection()
		const startTick = this.doc.systemStartTick(this.nav.page, this.nav.autoDetection ? this.nav.system : 0)
		try {
			await this.player.start(Math.max(0, startTick), this.settings.playbackSpeed / 100, () => this.stopPlayback(), this.range, this.mix)
		} catch (e) {
			this.hideBanner()
			this.toast('Wiedergabe nicht möglich: ' + e.message, true)
			return
		}
		// Loading the instruments may have taken a moment; the player could have been stopped meanwhile.
		if (this.banner.textContent.startsWith('Instrumente')) this.hideBanner()
		if (!this.player || !this.player.playing) return
		this.cursorPage = -1; this.cursorSystem = -1
		this.updatePlayButton()
		this.hideControls()
		const tick = () => {
			if (!this.player || !this.player.playing) return
			this.updatePlaybackCursor(true)
			this.cursorFrame = requestAnimationFrame(tick)
		}
		this.cursorFrame = requestAnimationFrame(tick)
	}

	// ---- parts to play -----------------------------------------------------------------------------------

	mixLabel() {
		const names = scoreParts(this.doc.score).filter(p => this.mix.parts.has(p.part)).map(p => p.name)
		return (names.length === 1 ? 'Stimme: ' : 'Stimmen: ') + names.join(', ') + (this.mix.others > 0 ? ' (andere leise)' : '')
	}

	/** Lets the player pick the parts to hear; a running playback continues with the new choice. */
	async chooseParts() {
		if (!this.player || !this.doc.score) return
		const score = this.doc.score
		const own = this.settings.voice > 0 && this.settings.voice <= score.staves.length ? score.staves[this.settings.voice - 1].part : -1
		const result = await showPartsDialog(this.root, scoreParts(score), this.mix, own)
		if (!result) return
		this.mix = result.mix
		this.updatePlayButton()
		this.refreshInfo()
		this.showBanner(this.mix ? this.mixLabel() : 'Alle Stimmen werden abgespielt')
		if (this.player.playing) { this.stopPlayback(); this.togglePlayback() }
	}

	// ---- playback range -----------------------------------------------------------------------------------

	/** Starts marking a range, cancels marking, or removes the marked range. */
	toggleRange() {
		if (!this.player) return
		if (this.rangeFirst !== null) { this.cancelRangeSelection(); return }
		if (this.range) {
			if (this.player.playing) this.stopPlayback()
			this.range = null
			this.toast('Bereich aufgehoben – ▶ spielt wieder ab dem obersten System')
			this.afterRangeChange()
			return
		}
		this.stopPlayback()
		this.rangeFirst = -1
		this.showBanner('Ersten Takt des Bereichs antippen', true)
		this.afterRangeChange()
	}

	cancelRangeSelection() {
		this.rangeFirst = null
		this.hideBanner()
		this.afterRangeChange()
	}

	afterRangeChange() {
		this.updatePlayButton()
		this.refreshInfo()
		this.draw()
	}

	/** Measure under a point of the canvas, or -1. */
	measureAtPoint(point) {
		const part = this.shownParts.find(p => point.x >= p.x && point.x <= p.x + p.width && point.y >= p.y && point.y <= p.y + p.height)
		if (!part) return -1
		const yRatio = part.top + (point.y - part.y) / part.height * (part.bottom - part.top)
		return this.doc.measureAt(part.page, (point.x - part.x) / part.width, yRatio)
	}

	/** Takes a tapped measure as the first or last measure of the range; swiping in between turns pages. */
	pickRangeMeasure(point) {
		const measure = this.measureAtPoint(point)
		if (measure < 0) return
		if (this.rangeFirst < 0) {
			this.rangeFirst = measure
			this.showBanner(`Takt ${measure + 1} – jetzt letzten Takt antippen`, true)
			this.draw()
			return
		}
		this.range = { first: Math.min(this.rangeFirst, measure), last: Math.max(this.rangeFirst, measure) }
		this.rangeFirst = null
		this.showBanner(`Takt ${rangeLabel(this.range)}\n▶ spielt den Bereich in Schleife`)
		this.afterRangeChange()
		this.showControls()
	}

	/** Tints the marked measures, or the first measure while a range is being marked. */
	drawRange() {
		const range = this.rangeFirst !== null && this.rangeFirst >= 0 ? { first: this.rangeFirst, last: this.rangeFirst } : this.range
		if (!range) return
		const c = this.canvas.getContext('2d')
		for (const part of this.shownParts) {
			for (const box of this.doc.measureBoxes(part.page, range.first, range.last)) {
				const middle = (box.top + box.bottom) / 2
				if (middle < part.top || middle > part.bottom) continue
				const scaleY = part.height / (part.bottom - part.top)
				const top = part.y + (Math.max(part.top, box.top) - part.top) * scaleY
				const bottom = part.y + (Math.min(part.bottom, box.bottom) - part.top) * scaleY
				const left = part.x + box.left * part.width, right = part.x + box.right * part.width
				c.save()
				c.globalCompositeOperation = 'multiply'
				c.fillStyle = '#c9f0cf'
				c.fillRect(left, top, right - left, bottom - top)
				c.restore()
				c.strokeStyle = 'rgba(38,150,72,.85)'
				c.lineWidth = 2
				c.strokeRect(left, top, right - left, bottom - top)
			}
		}
	}

	stopPlayback() {
		if (this.player) this.player.stop()
		cancelAnimationFrame(this.cursorFrame)
		this.cursorMeasure.hidden = true
		this.cursorLine.hidden = true
		this.updatePlayButton()
	}

	/** Moves the cursor to the sounding position and turns to its system once playback reaches it. */
	updatePlaybackCursor(follow) {
		const hide = () => { this.cursorMeasure.hidden = true; this.cursorLine.hidden = true }
		if (!this.player || !this.player.playing) { hide(); return }
		const tick = this.player.currentTick()
		const cursor = tick < 0 ? null : this.doc.cursorAt(tick)
		if (!cursor) { hide(); return }
		const nav = this.nav
		if (follow && (cursor.page !== this.cursorPage || cursor.system !== this.cursorSystem)) {
			this.cursorPage = cursor.page; this.cursorSystem = cursor.system
			// The sounding system goes to the top of the screen so the following ones can be read ahead.
			if (nav.autoDetection ? cursor.page !== nav.page || cursor.system !== nav.system : cursor.page !== nav.page) {
				nav.page = cursor.page; nav.system = nav.autoDetection ? cursor.system : 0
				this.run(() => this.render())
				hide()
				return
			}
		}
		const middle = (cursor.top + cursor.bottom) / 2
		const part = this.shownParts.find(p => p.page === cursor.page && middle >= p.top && middle <= p.bottom)
		if (!part) { hide(); return }
		const scaleY = part.height / (part.bottom - part.top)
		const top = part.y + (Math.max(part.top, cursor.top) - part.top) * scaleY
		const bottom = part.y + (Math.min(part.bottom, cursor.bottom) - part.top) * scaleY
		const x = v => part.x + v * part.width
		Object.assign(this.cursorMeasure.style, { left: x(cursor.left) + 'px', top: top + 'px', width: (x(cursor.right) - x(cursor.left)) + 'px', height: (bottom - top) + 'px' })
		Object.assign(this.cursorLine.style, { left: (x(cursor.x) - 1.5) + 'px', top: top + 'px', height: (bottom - top) + 'px' })
		this.cursorMeasure.hidden = false
		this.cursorLine.hidden = false
	}

	// ---- settings and camera ------------------------------------------------------------------------------

	async showSettings() {
		const result = await showSettingsDialog(this.root, this.settings, {
			maxVoice: MAX_VOICE, speeds: PLAYBACK_SPEEDS, version: this.versionLabel(),
		})
		if (!result) return
		const voiceChanged = result.voice !== this.settings.voice
		const cameraTurnedOn = result.cameraGestures && !this.settings.cameraGestures
		this.saveSettings(result)
		if (this.nav) this.nav.twoSystemsMinimum = this.settings.twoSystemsMinimum
		this.updateCamera()
		if (cameraTurnedOn) this.showBanner('Handbewegung vor der Frontkamera blättert')
		if (this.doc) {
			if (voiceChanged) this.showBanner(this.settings.voice === 0 ? 'Keine Stimme hervorgehoben' : `${this.settings.voice}. Stimme wird hervorgehoben`)
			this.run(() => this.render())
		}
	}

	saveSettings(values) {
		Object.assign(this.settings, values)
		this.updateToolButtons()
		this.settingsStore.save(values)
	}

	/** Runs the camera only while the option is on and the page is visible. */
	updateCamera() {
		const run = this.settings.cameraGestures && !document.hidden && !this.destroyed
		this.debugCanvas.hidden = !(run && this.settings.cameraDebug)
		if (!run) { if (this.camera) this.camera.stop(); return }
		if (!this.camera) {
			this.camera = new CameraGestures({
				onSwipe: direction => {
					if (!this.doc) return
					this.lastGesture = { text: direction > 0 ? '← nächstes System' : '→ vorheriges System', time: performance.now() }
					this.run(() => (direction > 0 ? this.next() : this.previous()))
				},
				onError: message => this.toast(message, true),
				onDebugFrame: frame => {
					const recent = this.lastGesture && performance.now() - this.lastGesture.time < 1500 ? this.lastGesture.text : null
					drawGestureDebug(this.debugCanvas, frame, recent)
				},
			})
		}
		this.camera.setSensitivity(this.settings.cameraSensitivity)
		this.camera.debug = this.settings.cameraDebug
		if (this.settings.cameraDebug) drawGestureDebug(this.debugCanvas, null, null)
		this.camera.start()
	}

	close() {
		this.exitFullscreen()
		this.onClose()
	}

	destroy() {
		this.destroyed = true
		this.openToken++
		this.exitFullscreen()
		this.closeDocument()
		if (this.camera) this.camera.stop()
		if (this.wakeLock) { this.wakeLock.release().catch(() => {}); this.wakeLock = null }
		clearTimeout(this.hideControlsTimer); clearTimeout(this.bannerTimer); clearTimeout(this.toastTimer)
		document.removeEventListener('keydown', this.keyHandler, true)
		document.removeEventListener('visibilitychange', this.visibilityHandler)
		document.removeEventListener('fullscreenchange', this.fullscreenHandler)
		document.removeEventListener('webkitfullscreenchange', this.fullscreenHandler)
		this.resizeObserver.disconnect()
	}
}

function pedalDirection(key) {
	switch (key) {
	case 'ArrowRight': case 'ArrowDown': case 'PageDown': case ' ': case 'Enter': case 'MediaTrackNext':
		return 1
	case 'ArrowLeft': case 'ArrowUp': case 'PageUp': case 'MediaTrackPrevious':
		return -1
	default:
		return 0
	}
}

function rangeLabel(range) {
	return range.first === range.last ? `${range.first + 1}` : `${range.first + 1}–${range.last + 1}`
}

function roundRect(c, x, y, width, height, radius) {
	c.beginPath()
	if (c.roundRect) c.roundRect(x, y, width, height, radius)
	else c.rect(x, y, width, height)
}

function createCanvas(width, height) {
	const canvas = document.createElement('canvas')
	canvas.width = width; canvas.height = height
	return canvas
}

let fontPromise = null

/** Loads the Leland music font once; engraving measures and draws with it. */
function loadMusicFont(url) {
	if (!fontPromise) {
		const face = new FontFace(MUSIC_FONT, `url(${url})`)
		fontPromise = face.load().then(loaded => { document.fonts.add(loaded) }).catch(() => {
			fontPromise = null
			throw new Error('Notenschrift konnte nicht geladen werden')
		})
	}
	return fontPromise
}
