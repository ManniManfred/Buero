import { CanvasPainter, MUSIC_FONT, MuseScoreDocument, TEXT_FONT_FAMILY, TEXT_FONT_FILES } from '../core/museScoreDocument.js'
import { ScoreNavigator } from '../core/navigator.js'
import { scoreParts } from '../core/performance.js'
import { AudioPlayer } from './audioPlayer.js'
import { SoundBank } from './soundBank.js'
import { CameraGestures, drawGestureDebug } from './cameraGestures.js'
import { ZoomView } from './zoomView.js'
import { button, choiceDialog, el, formDialog, pickDialog, promptDialog, showEditHelp, showPartsDialog, showSettingsDialog } from './ui.js'
import { ARTICULATIONS, DURATION_NAMES, DYNAMICS, EditError, KEY_NAMES, STEP_NAMES, TEMPO_UNITS, ScoreEditor, noteName } from '../core/scoreEditor.js'
import { chordAt, chordBox } from '../core/scoreHits.js'

// Taken from the NotenLeser (https://github.com/ManniManfred/NotenLeser) and reduced to MuseScore files from
// Büro: no PDFs, no manual system marks, no setlists, no file browser. The list of scores (e.g. the
// MuseScore documents of a collection) comes from Büro. Büro adds an editor for the notes (✎ Bearbeiten),
// which saves through onSave as a new version of the document.

const ACCENT = '#c49848'
const MAX_VOICE = 6
const PLAYBACK_SPEEDS = [50, 75, 100, 125]
const PAGE_CACHE = 8
const QUIET_OTHERS = 0.35

const isInput = target => !!target && (target.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(target.tagName))

/** Name for comparing part names: lower case, only letters and digits. */
function partKey(name) { return String(name).toLowerCase().normalize('NFC').replace(/[^\p{L}\p{N}]/gu, '') }

/**
 * Parts named in a link: a number counts the parts from 1, a name matches the part's name (letters and digits,
 * case ignored) exactly, else as its beginning, else anywhere in it. Returns the set of part ids.
 */
export function matchParts(parts, wanted) {
	const chosen = new Set()
	for (const w of wanted) {
		if (/^\d+$/.test(w)) {
			const part = parts[Number(w) - 1]
			if (part) chosen.add(part.part)
			continue
		}
		const key = partKey(w)
		if (!key) continue
		const tests = [n => n === key, n => n.startsWith(key), n => n.includes(key)]
		for (const test of tests) {
			const found = parts.filter(p => test(partKey(p.name)))
			if (found.length > 0) { found.forEach(p => chosen.add(p.part)); break }
		}
	}
	return chosen
}

/** How a link names the chosen parts: by name if that finds exactly this part, else by number. */
export function partTokens(parts, chosen) {
	return parts.filter(p => chosen.has(p.part)).map(p => {
		const byName = matchParts(parts, [p.name])
		return byName.size === 1 && byName.has(p.part) && !p.name.includes(',') && !/^\d+$/.test(p.name.trim()) ? p.name : String(parts.indexOf(p) + 1)
	})
}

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
 *   onSave(file, bytes, basis): saves an edited file (basis: the version it was edited from, null = save
 *                              anyway); resolves with {version, url}. Without it the editor is not offered.
 *   start:    for the first score (e.g. from a link): {parts: ['Tenor', '2'], quiet, play} plays only these
 *             parts (names or numbers from 1, see matchParts), the others quietly with quiet, and starts
 *             playing with play (if the browser allows it, otherwise ▶ is offered).
 *   linkFor(file, parts, quiet): address of a link that opens the file with these parts (null = all); with it
 *             the parts dialog offers to copy such a link.
 */
export class Reader {
	constructor(root, { files, index = 0, settings, fontUrl, soundUrl = null, version, onFileChange, onClose, onSave = null, start = null, linkFor = null }) {
		this.root = root
		this.settingsStore = settings
		this.settings = settings.load()
		this.fontUrl = fontUrl
		this.soundBank = soundUrl ? new SoundBank(soundUrl) : null
		this.version = version
		this.onFileChange = onFileChange || (() => {})
		this.onClose = onClose || (() => {})
		this.onSave = onSave
		this.start = start
		this.linkFor = linkFor
		this.playHint = false
		this.linkVoice = null // own voice setting while a link highlights its part instead
		this.editor = null // ScoreEditor of the open score while it is (or was) edited
		this.editing = false
		this.selection = null // locator of the selected chord or rest (see ScoreEditor)
		this.chordMode = false
		this.saving = false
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
		this.view = new ZoomView()
		this.viewMoving = false // a gesture is going on: draw quickly, sharpen afterwards
		this.sharp = null // the zoomed score engraved for the screen, see drawSharp
		this.revealSelection = false
		this.followPaused = false // the zoomed score was moved by hand during playback
		this.panning = false; this.pinching = false
		this.lastTap = null
		this.wheelTime = 0; this.wheelEdges = null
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
		this.stopButton = button('■', () => this.stopPlayback(), 'Wiedergabe beenden')
		this.rangeButton = button('Bereich', () => this.toggleRange(), 'Takte zum Abspielen markieren')
		this.partsButton = button('Stimmen', () => this.chooseParts(), 'Stimmen zum Abspielen wählen')
		this.detectionButton = button('System', () => this.toggleDetection())
		this.fullscreenButton = button('⛶', () => this.toggleFullscreen(), 'Vollbild')
		this.editButton = button('✎ Bearbeiten', () => this.toggleEditing(), 'Noten bearbeiten')
		this.editButton.hidden = true
		this.zoomLabel = button('100 %', () => this.zoomTo(1), 'Zoom zurücksetzen (0)')
		const tools = el('div', { class: 'nl-tools' }, [
			this.playButton, this.stopButton, this.rangeButton, this.partsButton,
			this.detectionButton,
			button('−', () => this.zoomTo(this.view.zoom / 1.25), 'Verkleinern (−)'), this.zoomLabel,
			button('+', () => this.zoomTo(this.view.zoom * 1.25), 'Vergrößern (+)'),
			this.editButton,
			button('⚙', () => this.showSettings(), 'Einstellungen'),
			this.fullscreenButton,
			button('✕', () => this.close(), 'Schließen'),
		])
		this.playButton.classList.add('nl-big')
		this.stopButton.classList.add('nl-big')
		this.overlay = el('div', { class: 'nl-panel nl-overlay' }, [this.titleView, this.info, tools])
		this.overlay.addEventListener('pointerdown', () => this.showControls())
		this.banner = el('div', { class: 'nl-panel nl-banner' })
		this.toastView = el('div', { class: 'nl-toast' })
		this.debugCanvas = el('canvas', { class: 'nl-panel nl-debug' })
		this.buildEditBar()
		r.replaceChildren(this.canvas, this.cursorMeasure, this.cursorLine, this.overlay, this.banner, this.debugCanvas, this.editBar, this.toastView)
		this.updateToolButtons()
	}

	buildEditBar() {
		const b = (label, action, title, extra = '') => {
			const x = button(label, () => action(), title)
			if (extra) x.className += ' ' + extra
			return x
		}
		const group = items => el('div', { class: 'nl-editbar-group' }, items)
		this.editStatus = el('div', { class: 'nl-editbar-status' })
		this.letterButtons = STEP_NAMES.map((name, step) => b(name, () => this.enterLetter(step, this.chordMode), `Ton ${name}`, 'nl-letter'))
		this.chordButton = b('Akkord', () => { this.chordMode = !this.chordMode; this.updateEditBar() }, 'Buchstaben fügen Töne zum Akkord hinzu')
		this.durationButtons = [[1, '1/1'], [2, '1/2'], [4, '1/4'], [8, '1/8'], [16, '1/16'], [32, '1/32']].map(([value, label]) => {
			const x = b(label, () => this.setDuration(value), DURATION_NAMES[value])
			x.dataset.value = value
			return x
		})
		this.dotButton = b('♩.', () => this.edit(() => this.editor.toggleDot(this.selection)), 'Punktierung an/aus (.)')
		this.undoButton = b('↶', () => this.undo(), 'Rückgängig (Strg+Z)')
		this.redoButton = b('↷', () => this.redo(), 'Wiederholen (Strg+Y)')
		this.saveButton = b('Speichern', () => this.save(), 'Als neue Version speichern (Strg+S)')
		this.tupletButton = b('Triole', () => this.edit(() => this.editor.toggleTuplet(this.selection)), 'Aus der Note eine Triole machen (punktiert: Duole) oder sie auflösen (R)')
		this.dynamicButton = b('Dynamik', () => this.editDynamic(), 'Lautstärke an der gewählten Note: pp, p, mf, f …')
		this.articulationButton = b('Zeichen', () => this.editArticulation(), 'Staccato, Tenuto, Akzent, Marcato, Fermate')
		this.slurButton = b('Bindebogen', () => this.spanTo('Slur'), 'Bindebogen: danach die letzte Note antippen (S)')
		this.crescendoButton = b('<', () => this.spanTo('HairPin', 0), 'Crescendo: danach die letzte Note antippen (<)')
		this.diminuendoButton = b('>', () => this.spanTo('HairPin', 1), 'Diminuendo: danach die letzte Note antippen (>)')
		this.lyricsButton = b('Liedtext', () => this.toggleLyrics(), 'Liedtext eingeben (L)')
		this.editBar = el('div', { class: 'nl-editbar', hidden: true }, [
			this.editStatus,
			this.buildLyricsBar(b),
			el('div', { class: 'nl-editbar-rows' }, [
				group([...this.letterButtons, this.chordButton]),
				group([...this.durationButtons, this.dotButton, this.tupletButton]),
				group([
					b('▲', () => this.transpose(1), 'Halbton höher (↑)'),
					b('▼', () => this.transpose(-1), 'Halbton tiefer (↓)'),
					b('8va▲', () => this.transpose(12), 'Oktave höher (Strg+↑)'),
					b('8va▼', () => this.transpose(-12), 'Oktave tiefer (Strg+↓)'),
					b('♯/♭', () => this.edit(() => this.editor.respell(this.selection)), 'Enharmonisch verwechseln (J)'),
				]),
				group([
					b('Haltebogen', () => this.edit(() => this.editor.toggleTie(this.selection)), 'Haltebogen an/aus (T)'),
					b('Pause', () => this.removeSelected(), 'Zur Pause machen (Entf, 0)'),
					b('+ Takt', () => this.insertMeasure(), 'Leeren Takt nach dem gewählten einfügen'),
					b('− Takt', () => this.deleteMeasure(), 'Gewählten Takt löschen'),
				]),
				group([
					b('Tonart', () => this.editKey(), 'Tonart ab dem gewählten Takt'),
					b('Taktart', () => this.editTime(), 'Taktart ab dem gewählten Takt'),
				]),
				group([
					this.dynamicButton,
					this.articulationButton,
					this.slurButton,
					this.crescendoButton,
					this.diminuendoButton,
				]),
				group([
					this.lyricsButton,
					b('Text', () => this.editTexts(), 'Text über oder unter der Note, Studierzeichen'),
					b('Tempo', () => this.editTempo(), 'Tempo ab der gewählten Note'),
					b('Titel', () => this.editInfo(), 'Titel, Komponist und andere Angaben ändern'),
				]),
				group([this.undoButton, this.redoButton]),
				group([
					b('?', () => showEditHelp(this.root), 'Tastatur und Hinweise'),
					b('⋯', () => this.showControls(), 'Menü anzeigen'),
					this.saveButton,
					b('Fertig', () => this.stopEditing(), 'Bearbeiten beenden'),
				]),
			]),
		])
		this.editBar.addEventListener('pointerdown', e => e.stopPropagation())
	}

	/** Input line for lyrics: space and hyphen go on to the next note. */
	buildLyricsBar(b) {
		this.verse = 0
		this.lyricsInput = el('input', {
			class: 'nl-input nl-lyrics-input', type: 'text', autocomplete: 'off', autocapitalize: 'off', spellcheck: 'false',
			'aria-label': 'Silbe', placeholder: 'Silbe – Leertaste: nächste Note, -: Wort geht weiter',
		})
		this.lyricsInput.addEventListener('keydown', e => this.onLyricsKey(e))
		// Phone keyboards send no usable keydown for characters; pasted lines are spread over the notes as well.
		this.lyricsInput.addEventListener('input', e => {
			const pasted = e.inputType === 'insertFromPaste' && /\S[ -]+\S/.test(this.lyricsInput.value)
			const separator = /[ -]$/.test(e.data || '')
			// Typed over the marked syllable: only go on, it stays.
			if (separator && /^[ -]$/.test(this.lyricsInput.value) && this.lyricsBefore) this.lyricsInput.value = this.lyricsBefore
			this.lyricsBefore = this.lyricsInput.value
			if (pasted || separator) this.commitLyrics(1)
		})
		this.lyricsInput.addEventListener('change', () => this.commitLyrics(0))
		this.verseButton = b('1. Strophe', () => this.nextVerse(), 'Strophe wechseln')
		this.lyricsBar = el('div', { class: 'nl-lyricsbar', hidden: true }, [
			this.verseButton,
			b('‹', () => this.commitLyrics(-1), 'Vorherige Note'),
			this.lyricsInput,
			b('›', () => this.commitLyrics(1), 'Nächste Note (Leertaste)'),
			b('✕', () => this.toggleLyrics(false), 'Liedtext-Eingabe schließen (Esc)'),
		])
		// The buttons keep the input focused (and the phone keyboard open).
		this.lyricsBar.addEventListener('mousedown', e => { if (e.target !== this.lyricsInput) e.preventDefault() })
		return this.lyricsBar
	}

	versionLabel() { return this.version ? 'Büro ' + this.version : '' }

	updateToolButtons() {
		const auto = this.nav ? this.nav.autoDetection : this.settings.systemwise
		this.detectionButton.textContent = auto ? 'System' : 'Seitenweise'
		this.detectionButton.classList.toggle('nl-accent', auto)
		this.detectionButton.title = auto ? 'Systemweise blättern (umschalten auf seitenweise)' : 'Seitenweise blättern (umschalten auf systemweise)'
		this.updatePlayButton()
	}

	updatePlayButton() {
		this.editButton.hidden = !this.onSave || !this.doc
		this.editButton.classList.toggle('nl-accent', this.editing)
		this.playButton.hidden = !this.player
		const playing = !!(this.player && this.player.playing)
		const paused = playing && this.player.paused
		// U+FE0E: as a plain character, not as a coloured emoji.
		this.playButton.textContent = playing && !paused ? '⏸\uFE0E' : '▶'
		this.playButton.title = paused ? 'Weiter abspielen' : playing ? 'Pause' : 'Abspielen'
		this.playButton.classList.toggle('nl-accent', playing)
		this.stopButton.hidden = !playing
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
		const changed = this.editor && this.editor.dirty() ? `${separator}ungespeicherte Änderungen` : ''
		this.info.textContent = `${pagePosition}${filePosition}${separator}System ${nav.system + 1}/${count}${visible}${range}${changed}`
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
		// While ▶ is offered after opening a link, it stays in reach.
		if (this.root.querySelector('.nl-dialog') || !this.doc || this.playHint) return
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
		c.addEventListener('pointercancel', e => { this.pointers.delete(e.pointerId); this.multiTouch = false; this.panning = false; this.pinching = false })
		c.addEventListener('wheel', e => this.onWheel(e), { passive: false })
		c.addEventListener('contextmenu', e => e.preventDefault())
		this.keyHandler = e => this.onKey(e)
		// Capture phase: the reader lies above Büro, whose own shortcuts must not see these keys.
		document.addEventListener('keydown', this.keyHandler, true)
		this.root.addEventListener('keydown', e => { if (isInput(e.target)) e.stopPropagation() })
		this.resizeObserver = new ResizeObserver(() => {
			this.root.style.setProperty('--nl-editbar', (this.editing ? this.editBar.offsetHeight : 0) + 'px')
			if (this.doc) this.render()
		})
		this.resizeObserver.observe(this.root)
		this.resizeObserver.observe(this.editBar)
		this.visibilityHandler = () => {
			if (document.hidden) {
				if (this.player && this.player.playing) this.pausePlayback()
				else this.stopPlayback() // may still be loading instruments
			}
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

	pointerDistance() {
		const [a, b] = [...this.pointers.values()]
		return a && b ? Math.hypot(a.x - b.x, a.y - b.y) : 0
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
			this.touchEdges = this.view.zoomed ? this.view.edges() : null
			this.multiTouch = false
			this.panning = false; this.pinching = false
		} else {
			this.multiTouch = true
			if (this.pointers.size === 2) { this.twoFingerStart = this.pointerAverage(); this.twoFingerDistance = this.pointerDistance(); this.twoFingerHandled = false } else this.twoFingerHandled = true
		}
	}

	onPointerMove(e) {
		if (!this.pointers.has(e.pointerId)) return
		const point = this.local(e)
		if (this.pointers.size > 1) this.multiTouch = true
		if (this.pointers.size === 1) {
			const last = this.pointers.get(e.pointerId)
			if (this.view.zoomed) {
				// The first few pixels may still be a tap; then the score follows without a jump.
				if (!this.panning && Math.hypot(point.x - this.touchStart.x, point.y - this.touchStart.y) < 10 && !this.pinching) return
				this.panning = true
				this.view.pan(point.x - last.x, point.y - last.y)
				this.moveView()
			}
			this.pointers.set(e.pointerId, point)
			return
		}
		const center = this.pointerAverage(), distance = this.pointerDistance()
		this.pointers.set(e.pointerId, point)
		if (this.pointers.size !== 2) return
		const newCenter = this.pointerAverage(), newDistance = this.pointerDistance()
		if (!this.pinching) {
			// Two fingers side by side still swipe a whole screen; spreading them zooms.
			const spread = Math.abs(newDistance - this.twoFingerDistance)
			const moved = Math.hypot(newCenter.x - this.twoFingerStart.x, newCenter.y - this.twoFingerStart.y)
			this.pinching = this.view.zoomed || (spread > 24 && spread > moved * 0.6)
		}
		if (this.pinching) {
			this.view.zoomAt(this.view.zoom * newDistance / Math.max(1, distance), center, newCenter)
			this.moveView()
		}
	}

	onPointerUp(e) {
		if (!this.pointers.has(e.pointerId)) return
		const point = this.local(e)
		this.pointers.set(e.pointerId, point)
		const width = this.canvas.clientWidth, height = this.canvas.clientHeight
		if (this.pointers.size === 2) {
			// A two-finger swipe pages by the whole screen.
			if (!this.twoFingerHandled && !this.pinching) {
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
		if (this.pointers.size > 0 || this.multiTouch) {
			if (this.pinching && this.view.zoom < 1.05) this.zoomTo(1)
			return
		}
		const dx = point.x - this.touchStart.x, dy = point.y - this.touchStart.y
		const tap = Math.abs(dx) < 16 && Math.abs(dy) < 16 && !this.panning
		if (this.panning) {
			// Zoomed in, a swipe turns the page only from the edge of the score.
			const atEdge = dx < 0 ? this.touchEdges.right : this.touchEdges.left
			if (atEdge && Math.abs(dx) > Math.max(48, width * 0.12) && Math.abs(dx) > Math.abs(dy) * 1.5) {
				this.run(() => (dx < 0 ? this.next(false, true) : this.previous(false, true)))
			}
			return
		}
		if (Math.abs(dx) > Math.max(48, width * 0.12) && Math.abs(dx) > Math.abs(dy)) {
			this.run(() => (dx < 0 ? this.next() : this.previous()))
		} else if (Math.abs(dy) > Math.max(64, height * 0.15) && Math.abs(dy) > Math.abs(dx) * 1.3) {
			this.switchFile(dy < 0 ? 1 : -1)
		} else if (tap) {
			if (this.editing) this.pickChord(point)
			else if (this.rangeFirst !== null) this.pickRangeMeasure(point)
			else {
				this.toggleControls()
				const last = this.lastTap
				this.lastTap = { ...point, time: e.timeStamp }
				if (last && e.timeStamp - last.time < 350 && Math.hypot(point.x - last.x, point.y - last.y) < 30) {
					this.lastTap = null
					this.zoomTo(this.view.zoomed ? 1 : 2.5, point)
				}
			}
		}
	}

	// ---- zoom ---------------------------------------------------------------------------------------------

	/** Zooms around a point of the canvas (default: its middle). */
	zoomTo(zoom, point = { x: this.canvas.clientWidth / 2, y: this.canvas.clientHeight / 2 }) {
		if (!this.doc || !this.frame) return
		this.view.zoomAt(zoom < 1.02 ? 1 : zoom, point)
		this.followPaused = true
		this.drawView()
	}

	/** Redraws after the view moved, if the pages of the position are ready (else render() is about to draw). */
	drawView() {
		if (!this.doc || !this.frame) return
		const pages = this.nav.autoDetection ? this.nav.visible.map(s => s.page) : [this.nav.page]
		if (pages.every(page => this.frame.canvases.has(page))) this.draw()
	}

	/** Draws the moving view once per frame, and sharply as soon as it rests. */
	moveView() {
		this.viewMoving = true
		this.followPaused = true
		if (!this.viewFrame) this.viewFrame = requestAnimationFrame(() => { this.viewFrame = 0; this.drawView() })
		clearTimeout(this.viewTimer)
		this.viewTimer = setTimeout(() => { this.viewMoving = false; this.drawView() }, 160)
	}

	onWheel(e) {
		if (!this.doc) return
		e.preventDefault()
		// A mouse wheel or touchpad scroll turns one system per notch.
		const now = performance.now()
		const unit = e.deltaMode === 1 ? 30 : 1
		if (e.ctrlKey || e.metaKey) {
			// Ctrl + wheel; browsers report pinching on a touchpad the same way.
			const delta = Math.max(-25, Math.min(25, e.deltaY * unit))
			this.view.zoomAt(this.view.zoom * Math.exp(-delta * 0.01), this.local(e))
			this.moveView()
			return
		}
		if (this.view.zoomed) {
			// Scrolls the zoomed score; only a new scroll that starts at its end turns the page.
			if (now - this.wheelTime > 200) this.wheelEdges = this.view.edges()
			this.wheelTime = now
			if (this.view.pan(-e.deltaX * unit, -e.deltaY * unit)) { this.wheelAccumulator = 0; this.moveView(); return }
			if (Math.abs(e.deltaX) > Math.abs(e.deltaY) || !(e.deltaY > 0 ? this.wheelEdges.bottom : this.wheelEdges.top)) return
		}
		if (now < this.wheelBlockedUntil) return
		this.wheelAccumulator += e.deltaY * unit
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
		// Input fields handle their keys themselves; the event then ends at the reader's root.
		if (isInput(e.target) && this.root.contains(e.target)) return
		e.stopPropagation()
		if (isInput(e.target)) return
		if (this.root.querySelector('.nl-dialog')) return
		if (this.editing && this.doc && this.onEditKey(e)) { e.preventDefault(); return }
		if (e.ctrlKey || e.metaKey || e.altKey) return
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
		if (e.key === '+' || e.key === '=') { e.preventDefault(); this.zoomTo(this.view.zoom * 1.25); return }
		if (e.key === '-') { e.preventDefault(); this.zoomTo(this.view.zoom / 1.25); return }
		if (e.key === '0') { e.preventDefault(); this.zoomTo(1); return }
		if (e.shiftKey && this.view.zoomed && e.key.startsWith('Arrow')) {
			e.preventDefault()
			const dx = { ArrowLeft: 80, ArrowRight: -80 }[e.key] || 0, dy = { ArrowUp: 80, ArrowDown: -80 }[e.key] || 0
			if (this.view.pan(dx, dy)) this.moveView()
			return
		}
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
		if (this.editor && this.editor.dirty()) {
			const target = this.fileIndex + direction
			if (target >= 0 && target < this.files.length) {
				this.keepOrDiscard().then(go => { if (go) { this.editor = null; this.switchFile(direction, startAtEnd) } })
				return true
			}
		}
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
			this.view.reset()
			this.fileIndex = index
			if (this.editing) {
				this.editor = new ScoreEditor(doc)
				if (this.editor.blocker()) { this.toast(this.editor.blocker(), true); this.stopEditing(false) }
			}
			this.displayName = file.name
			// Every page of an engraved score knows its systems; nothing has to be detected.
			this.nav = new ScoreNavigator(doc, async () => ({ systems: [], staves: [] }))
			this.nav.autoDetection = this.settings.systemwise
			this.nav.twoSystemsMinimum = this.settings.twoSystemsMinimum
			this.updateViewport()
			if (startAtEnd) await this.nav.goToEnd()
			this.player = new AudioPlayer(doc.score, this.soundBank)
			this.player.onLoading = () => this.showBanner('Instrumente werden geladen …', true)
			const start = this.start
			this.start = null
			if (start) this.applyStartParts(start)
			this.updateToolButtons()
			this.showControls()
			await this.render()
			this.revealScore()
			this.onFileChange(file, index)
			this.updateWakeLock()
			this.refreshInfo()
			this.showBanner(this.files.length > 1 ? `${file.name}\n${this.positionLabel(' / ')}` : file.name)
			if (start && start.edit) this.startEditing()
			else if (start && start.play) await this.autoPlay()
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
		this.playHint = false
		if (this.linkVoice !== null) { this.settings.voice = this.linkVoice; this.linkVoice = null }
		this.editor = null
		this.selection = null
		this.pageCache.clear()
		this.frame = null
		this.sharp = null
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
		this.layoutParts()
		if (this.revealSelection) {
			this.revealSelection = false
			if (this.scrollToSelection()) this.layoutParts()
		}
		this.zoomLabel.textContent = Math.round(this.view.zoom * 100) + ' %'
		this.canvas.classList.toggle('nl-zoomed', this.view.zoomed)
		const { c } = this.prepareCanvas()
		this.drawPages(c)
		if (this.view.zoomed) this.drawSharp(c)
		else this.sharp = null
		if (this.nav.autoDetection) this.drawSystemMarks(c)
		else this.drawPageMarks(c)
		this.drawRange()
		this.drawSelection()
		this.updatePlaybackCursor(false)
	}

	/** Places the shown page or systems on the screen (shownParts), with zoom and offset of the view. */
	layoutParts() {
		const width = this.canvas.clientWidth, height = this.canvas.clientHeight
		const nav = this.nav, view = this.view
		const parts = []
		let rect
		if (nav.autoDetection) {
			const systems = nav.visible.filter(s => this.frame.canvases.has(s.page))
			const total = systems.reduce((sum, s) => sum + s.height, 0) + nav.gap * Math.max(0, systems.length - 1)
			const scale = total > 0 ? Math.min(1, height / total) : 1
			rect = { x: (width - width * scale) / 2, y: (height - total * scale) / 2, width: width * scale, height: total * scale }
			let y = rect.y
			for (const system of systems) {
				parts.push({ system, page: system.page, top: system.top, bottom: system.bottom, x: rect.x, y, width: rect.width, height: system.height * scale })
				y += (system.height + nav.gap) * scale
			}
		} else {
			rect = this.pageGeometry()
			if (this.frame.canvases.has(nav.page)) parts.push({ page: nav.page, top: 0, bottom: 1, x: rect.x, y: rect.y, width: rect.width, height: rect.height })
		}
		view.setContent(rect, width, height)
		for (const part of parts) {
			part.x = part.x * view.zoom + view.x; part.y = part.y * view.zoom + view.y
			part.width *= view.zoom; part.height *= view.zoom
		}
		this.shownParts = parts
	}

	/** Draws the prepared pages; quick, but blurred when zoomed in far. */
	drawPages(c) {
		if (this.nav.autoDetection) {
			const { rect, zoom, x, y } = this.view
			c.fillStyle = '#fff'
			c.fillRect(rect.x * zoom + x, rect.y * zoom + y, rect.width * zoom, rect.height * zoom)
		}
		for (const part of this.shownParts) {
			const page = this.frame.canvases.get(part.page)
			c.drawImage(page, 0, part.top * page.height, page.width, Math.max(1, (part.bottom - part.top) * page.height), part.x, part.y, part.width, part.height)
		}
	}

	/**
	 * Draws the zoomed score sharply: engraves the visible section at the resolution of the screen. While the view
	 * moves, the last section is moved along instead. Only one canvas of the screen's size is kept.
	 */
	drawSharp(c) {
		const { zoom, x, y, width, height } = this.view
		const canvas = this.canvas
		const pages = this.shownParts.map(p => this.frame.canvases.get(p.page))
		let sharp = this.sharp
		// The same pages (engraved anew after an edit) and sections on a screen of the same size?
		const same = sharp && sharp.canvas.width === canvas.width && sharp.canvas.height === canvas.height
			&& sharp.parts.length === pages.length
			&& sharp.parts.every((p, i) => p.canvas === pages[i] && p.top === this.shownParts[i].top)
		if (!same) sharp = null
		const current = sharp && sharp.zoom === zoom && sharp.x === x && sharp.y === y
		if (!current && !this.viewMoving) {
			const target = this.sharp ? this.sharp.canvas : createCanvas(canvas.width, canvas.height)
			target.width = canvas.width; target.height = canvas.height // also clears it
			const context = target.getContext('2d')
			const ratio = canvas.width / width
			for (const part of this.shownParts) {
				if (part.y > height || part.y + part.height < 0) continue
				const pageHeight = part.height / (part.bottom - part.top)
				context.save()
				context.beginPath()
				context.rect(part.x * ratio, part.y * ratio, part.width * ratio, part.height * ratio)
				context.clip()
				context.fillStyle = '#fff'
				context.fillRect(0, 0, target.width, target.height)
				context.translate(part.x * ratio, (part.y - part.top * pageHeight) * ratio)
				const engraver = this.doc.engraver
				engraver.drawPage(new CanvasPainter(context, part.width * ratio / engraver.pageWidth, true), part.page)
				context.restore()
			}
			sharp = { canvas: target, zoom, x, y, parts: this.shownParts.map((p, i) => ({ canvas: pages[i], top: p.top })) }
		}
		this.sharp = sharp || this.sharp
		if (!sharp) return
		const k = zoom / sharp.zoom
		c.drawImage(sharp.canvas, x - sharp.x * k, y - sharp.y * k, width * k, height * k)
	}

	/** Own voice, numbers and separators of the shown systems. */
	drawSystemMarks(c) {
		const nav = this.nav
		this.shownParts.forEach((part, i) => {
			const { system, x, y, width, height } = part
			const staff = this.frame.highlights.get(system)
			if (staff) this.drawVoiceHighlight(c, staff, system, x, y, width, height)
			const label = `${system.page + 1}·${system.index + 1}`
			c.font = '500 10px system-ui, sans-serif'
			const badgeHeight = 17, badgeWidth = Math.max(27, c.measureText(label).width + 8)
			const bx = x + 5, by = y + 3
			const current = system.page === nav.page && system.index === nav.system
			c.fillStyle = current ? 'rgba(20,112,196,.92)' : 'rgba(35,43,52,.8)'
			roundRect(c, bx, by, badgeWidth, badgeHeight, badgeHeight / 2)
			c.fill()
			c.fillStyle = '#fff'
			c.textAlign = 'center'
			c.textBaseline = 'middle'
			c.fillText(label, bx + badgeWidth / 2, by + badgeHeight / 2 + 0.5)
			const following = this.shownParts[i + 1]
			if (following) {
				c.strokeStyle = 'rgba(75,83,91,.57)'
				c.lineWidth = 1
				const lineY = (y + height + following.y) / 2
				c.beginPath(); c.moveTo(x, lineY); c.lineTo(x + width, lineY); c.stroke()
			}
		})
	}

	/** Page geometry in screen pixels for the page mode (at zoom 1). */
	pageGeometry() {
		const width = this.canvas.clientWidth, height = this.canvas.clientHeight
		const naturalHeight = width * this.doc.pageAspect(this.nav.page)
		const scale = Math.min(1, height / naturalHeight)
		const w = width * scale, h = naturalHeight * scale
		return { x: (width - w) / 2, y: (height - h) / 2, width: w, height: h }
	}

	drawPageMarks(c) {
		const part = this.shownParts[0]
		if (!part) return
		for (const [system, staff] of this.frame.highlights) {
			if (!staff || system.page !== part.page) continue
			this.drawVoiceHighlight(c, staff, system, part.x, part.y + system.top * part.height, part.width, (system.bottom - system.top) * part.height)
		}
	}

	/** Moves the zoomed score so that the selected note is visible; true if it moved. */
	scrollToSelection() {
		const chordRest = this.view.zoomed && this.editing ? this.selectedChord() : null
		const box = chordRest && chordBox(this.doc.engraver, chordRest)
		if (!box) return false
		const middle = (box.staffTop + box.staffBottom) / 2
		const part = this.shownParts.find(p => p.page === box.page && middle >= p.top && middle <= p.bottom)
		if (!part) return false
		const y = r => part.y + (r - part.top) * part.height / (part.bottom - part.top)
		return this.view.reveal({ left: part.x + box.left * part.width, right: part.x + box.right * part.width, top: y(box.top), bottom: y(box.bottom) }, 40)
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

	/** Turns on; a zoomed score is first read down to its end, unless direct is set. */
	async next(wholeScreen = false, direct = false) {
		if (!this.doc) return
		if (!direct && this.view.step(1)) { this.draw(); return }
		const result = await this.nav.next(wholeScreen || this.view.zoomed)
		if (result === 'end') {
			if (this.fileIndex + 1 < this.files.length) { this.switchFile(1); return }
			this.showBanner('Ende der Noten')
		} else this.view.toTop()
		await this.render()
	}

	async previous(wholeScreen = false, direct = false) {
		if (!this.doc) return
		if (!direct && this.view.step(-1)) { this.draw(); return }
		const result = await this.nav.previous(wholeScreen || this.view.zoomed)
		if (result === 'start') {
			if (this.fileIndex > 0) { this.switchFile(-1, true); return }
			this.showBanner('Anfang der Noten')
		} else if (direct) this.view.toTop()
		else this.view.toBottom()
		await this.render()
	}

	toggleDetection() {
		if (!this.doc) return
		this.nav.autoDetection = !this.nav.autoDetection
		this.saveSettings({ systemwise: this.nav.autoDetection })
		this.nav.system = 0
		this.view.reset()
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

	/** ▶ / ⏸: starts at the shown system, pauses, or continues where it was paused. */
	async togglePlayback() {
		if (!this.player) return
		if (this.playHint) { this.playHint = false; this.hideBanner() }
		if (this.player.playing && !this.player.paused) { this.pausePlayback(); return }
		const speed = this.settings.playbackSpeed / 100
		let pausedTick = -1
		if (this.player.paused) {
			if (this.playedSpeed === speed && this.playedMix === this.mix) { this.resumePlayback(); return }
			// Tempo or parts were changed during the pause: start anew from the same position.
			pausedTick = this.player.currentTick()
		}
		if (this.rangeFirst !== null) this.cancelRangeSelection()
		const selected = this.editing ? this.selectedChord() : null
		const startTick = pausedTick >= 0 ? pausedTick : selected ? selected.tick : this.doc.systemStartTick(this.nav.page, this.nav.autoDetection ? this.nav.system : 0)
		this.playedSpeed = speed
		this.playedMix = this.mix
		try {
			await this.player.start(Math.max(0, startTick), speed, () => this.stopPlayback(), this.range, this.mix)
		} catch (e) {
			this.stopPlayback()
			this.hideBanner()
			this.toast('Wiedergabe nicht möglich: ' + e.message, true)
			return
		}
		// Loading the instruments may have taken a moment; the player could have been stopped meanwhile.
		if (this.banner.textContent.startsWith('Instrumente')) this.hideBanner()
		if (!this.player || !this.player.playing) return
		this.followPlayback()
	}

	/** Keeps the cursor at the sounding position; the first step also turns back to it. */
	followPlayback() {
		cancelAnimationFrame(this.cursorFrame)
		this.cursorPage = -1; this.cursorSystem = -1
		this.updatePlayButton()
		this.hideControls()
		const tick = () => {
			if (!this.player || !this.player.playing || this.player.paused) return
			this.updatePlaybackCursor(true)
			this.cursorFrame = requestAnimationFrame(tick)
		}
		this.cursorFrame = requestAnimationFrame(tick)
	}

	/** Halts playback; the cursor stays where the music was paused. */
	pausePlayback() {
		this.player.pause().catch(e => console.warn(e))
		cancelAnimationFrame(this.cursorFrame)
		this.updatePlayButton()
	}

	resumePlayback() {
		this.player.resume().catch(e => console.warn(e))
		this.followPlayback()
	}

	/**
	 * Starts playing right after opening (from a link). Browsers only allow sound after the page was tapped or
	 * clicked; before that ▶ is offered instead (AudioContext.resume would wait for the first tap).
	 */
	async autoPlay() {
		const activation = navigator.userActivation
		if (!activation || !activation.hasBeenActive) {
			this.playHint = true
			this.showControls()
			this.showBanner(this.mix ? '▶ antippen zum Abspielen\n' + this.mixLabel() : '▶ antippen zum Abspielen', true)
			return
		}
		await this.togglePlayback()
	}

	// ---- parts to play -----------------------------------------------------------------------------------

	/** Applies the parts asked for when opening (see start in the constructor). */
	applyStartParts(start) {
		const wanted = (start.parts || []).map(p => String(p).trim()).filter(Boolean)
		if (wanted.length === 0) return
		const score = this.doc.score
		const parts = scoreParts(score)
		const chosen = matchParts(parts, wanted)
		if (chosen.size === 0) { this.toast(`Stimme „${wanted.join(', ')}“ gibt es hier nicht – es spielen alle Stimmen`, true); return }
		if (chosen.size === parts.length) return
		this.mix = { parts: chosen, others: start.quiet ? QUIET_OTHERS : 0 }
		// One part: highlight its (first) staff as well – only for now, the setting stays as it is.
		if (chosen.size === 1) {
			const staff = score.staves.findIndex(s => chosen.has(s.part))
			if (staff >= 0) { this.linkVoice = this.settings.voice; this.settings.voice = staff + 1 }
		}
	}

	/** Copies a link that opens the current score with these parts (null = all). */
	async copyPartsLink(chosen, quiet) {
		const parts = scoreParts(this.doc.score)
		const names = chosen && chosen.size < parts.length ? partTokens(parts, chosen) : null
		const url = this.linkFor(this.files[this.fileIndex], names, quiet)
		try {
			await navigator.clipboard.writeText(url)
			this.toast('Link kopiert')
		} catch (e) {
			await promptDialog(this.root, 'Link', 'Link zum Kopieren:', url)
		}
	}

	mixLabel() {
		const names = scoreParts(this.doc.score).filter(p => this.mix.parts.has(p.part)).map(p => p.name)
		return (names.length === 1 ? 'Stimme: ' : 'Stimmen: ') + names.join(', ') + (this.mix.others > 0 ? ' (andere leise)' : '')
	}

	/** Lets the player pick the parts to hear; a running playback continues with the new choice. */
	async chooseParts() {
		if (!this.player || !this.doc.score) return
		const score = this.doc.score
		const own = this.settings.voice > 0 && this.settings.voice <= score.staves.length ? score.staves[this.settings.voice - 1].part : -1
		const link = this.linkFor ? (chosen, quiet) => this.copyPartsLink(chosen, quiet) : null
		const result = await showPartsDialog(this.root, scoreParts(score), this.mix, own, link)
		if (!result) return
		this.mix = result.mix
		this.updatePlayButton()
		this.refreshInfo()
		this.showBanner(this.mix ? this.mixLabel() : 'Alle Stimmen werden abgespielt')
		if (this.player.playing && !this.player.paused) { this.stopPlayback(); this.togglePlayback() }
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
			this.followPaused = false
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
		if (follow && this.view.zoomed && !this.followPaused && this.pointers.size === 0) {
			// Keep the sounding measure on screen; moving the score by hand suspends this until the next system.
			const { width, height } = this.view
			const lineX = x(cursor.x)
			const dx = lineX < width * 0.04 || lineX > width * 0.92 ? width * 0.12 - x(cursor.left) : 0
			const fits = bottom - top <= height
			const dy = (fits ? top < 0 || bottom > height : bottom < height * 0.2 || top > height * 0.8)
				? (fits ? (height - bottom - top) / 2 : -top) : 0
			// draw() places the cursor as well.
			if ((dx || dy) && this.view.pan(dx, dy)) { this.draw(); return }
		}
		Object.assign(this.cursorMeasure.style, { left: x(cursor.left) + 'px', top: top + 'px', width: (x(cursor.right) - x(cursor.left)) + 'px', height: (bottom - top) + 'px' })
		Object.assign(this.cursorLine.style, { left: (x(cursor.x) - 1.5) + 'px', top: top + 'px', height: (bottom - top) + 'px' })
		this.cursorMeasure.hidden = false
		this.cursorLine.hidden = false
	}

	// ---- editing (Büro) -----------------------------------------------------------------------------------

	toggleEditing() {
		if (this.editing) this.stopEditing()
		else this.startEditing()
	}

	startEditing() {
		if (!this.doc || !this.onSave) return
		if (!this.editor) this.editor = new ScoreEditor(this.doc)
		const blocker = this.editor.blocker()
		if (blocker) { this.toast(blocker, true); return }
		this.stopPlayback()
		if (this.rangeFirst !== null) this.cancelRangeSelection()
		this.editing = true
		this.root.classList.add('nl-editing')
		this.editBar.hidden = false
		this.root.style.setProperty('--nl-editbar', this.editBar.offsetHeight + 'px')
		if (!this.selection) this.selection = this.firstVisibleLocator()
		this.hideControls()
		this.updateToolButtons()
		this.updateEditBar()
		if (this.editor.hasParts()) this.toast('Die Datei enthält Einzelstimmen: Änderungen gelten nur für die Partitur. Die Stimmen bitte in MuseScore neu erzeugen.', true)
		else this.showBanner('Note antippen, dann ändern\n? zeigt die Tastatur')
		this.run(() => this.render())
	}

	/** Leaves the edit mode; unsaved changes stay until the score is closed. */
	stopEditing(render = true) {
		if (!this.lyricsBar.hidden) this.toggleLyrics(false)
		if (this.pendingSpan) this.setPendingSpan(null)
		this.editing = false
		this.selection = null
		this.root.classList.remove('nl-editing')
		this.editBar.hidden = true
		this.root.style.setProperty('--nl-editbar', '0px')
		this.updateToolButtons()
		this.refreshInfo()
		if (render) this.run(() => this.render())
	}

	selectedChord() { return this.editor && this.selection ? this.editor.resolve(this.selection) : null }

	firstVisibleLocator() {
		const engraver = this.doc.engraver
		const shown = this.nav.autoDetection && this.nav.visible.length ? this.nav.visible[0] : { page: this.nav.page, index: 0 }
		const page = engraver.pages[shown.page]
		const system = page && page.systems[shown.index]
		const chord = system && system.chords[0] && system.chords[0][0]
		return chord ? this.editor.locator(chord.cr) : null
	}

	select(locator) {
		this.selection = locator
		this.revealSelection = true
		this.updateEditBar()
		this.run(async () => {
			if (await this.ensureSelectionVisible()) await this.render()
			else this.draw()
		})
	}

	/** Turns to the system of the selection if it is not on screen; true when the view moved. */
	async ensureSelectionVisible() {
		const chordRest = this.selectedChord()
		const box = chordRest && chordBox(this.doc.engraver, chordRest)
		if (!box) return false
		const nav = this.nav
		if (nav.autoDetection) {
			await nav.computeVisible()
			if (nav.visible.some(v => v.page === box.page && v.index === box.system)) return false
			nav.page = box.page; nav.system = box.system
			return true
		}
		if (nav.page === box.page) return false
		nav.page = box.page
		return true
	}

	pickChord(point) {
		const part = this.shownParts.find(p => point.x >= p.x && point.x <= p.x + p.width && point.y >= p.y && point.y <= p.y + p.height)
		if (!part) return
		const yRatio = part.top + (point.y - part.y) / part.height * (part.bottom - part.top)
		const hit = chordAt(this.doc.engraver, part.page, (point.x - part.x) / part.width, yRatio)
		if (hit && this.pendingSpan) {
			const pending = this.pendingSpan
			this.setPendingSpan(null)
			this.finishSpan(pending, this.editor.locator(hit.chordRest))
			return
		}
		if (!hit) { this.selection = null; this.updateEditBar(); this.draw(); return }
		this.select(this.editor.locator(hit.chordRest, hit.note && hit.chordRest.notes.length > 1 ? hit.note.element : null))
	}

	moveSelection(direction) {
		const chordRest = this.selectedChord()
		if (!chordRest) { this.select(this.firstVisibleLocator()); return }
		const next = this.editor.neighbour(chordRest, direction)
		if (next) this.select(this.editor.locator(next))
	}

	/** Selects the next higher (1) or lower (-1) note of the selected chord. */
	moveInChord(direction) {
		const chordRest = this.selectedChord()
		if (!chordRest || chordRest.rest || chordRest.notes.length < 2) return
		// notes are ordered from top to bottom (staff position)
		const notes = chordRest.notes
		const current = this.editor.noteOf(chordRest, this.selection)
		let i = current ? notes.indexOf(current) - direction : direction > 0 ? 0 : notes.length - 1
		i = Math.max(0, Math.min(notes.length - 1, i))
		this.select(this.editor.locator(chordRest, notes[i].element))
	}

	/** Runs an edit; fn returns the new selection. True unless it failed. */
	edit(fn) {
		if (!this.editor || !this.editing) return false
		if (!fn.withoutSelection && !this.selectedChord()) { this.toast('Bitte zuerst eine Note oder Pause antippen'); return false }
		let locator
		try {
			locator = fn() ?? this.selection
		} catch (e) {
			// The editor has restored the score already.
			if (!(e instanceof EditError)) console.error(e)
			this.toast(e.message, true)
			return false
		}
		this.afterEdit(locator)
		return true
	}

	/** The score was read again after an edit: new engraving, player and navigation; the position stays. */
	afterEdit(locator) {
		if (this.pendingSpan) this.setPendingSpan(null)
		this.selection = locator
		this.revealSelection = true
		this.stopPlayback()
		if (this.player) this.player.close()
		this.player = new AudioPlayer(this.doc.score, this.soundBank)
		this.player.onLoading = () => this.showBanner('Instrumente werden geladen …', true)
		const old = this.nav
		this.nav = new ScoreNavigator(this.doc, async () => ({ systems: [], staves: [] }))
		this.nav.autoDetection = old.autoDetection
		this.nav.twoSystemsMinimum = old.twoSystemsMinimum
		this.nav.page = Math.min(old.page, this.doc.pageCount - 1)
		this.nav.system = old.system
		this.pageCache.clear()
		const measures = this.doc.score.measures.length
		if (this.range && this.range.last >= measures) this.range = null
		this.updateToolButtons()
		this.updateEditBar()
		this.run(async () => {
			await this.ensureSelectionVisible()
			await this.render()
		})
	}

	enterLetter(step, addToChord) {
		this.edit(() => {
			const locator = this.editor.enterLetter(this.selection, step, addToChord)
			if (addToChord) return locator
			const chordRest = this.editor.resolve(locator)
			const next = chordRest && this.editor.neighbour(chordRest, 1)
			return next ? this.editor.locator(next) : { ...locator, note: -1 }
		})
	}

	setDuration(value) { this.edit(() => this.editor.setDuration(this.selection, value, 0)) }
	transpose(semitones) { this.edit(() => this.editor.transpose(this.selection, semitones)) }
	removeSelected() { this.edit(() => this.editor.remove(this.selection)) }

	// Lyrics are entered syllable by syllable below the selected note.

	toggleLyrics(on = this.lyricsBar.hidden) {
		if (on && !this.selectedChord()) { this.toast('Bitte zuerst eine Note antippen'); return }
		if (!on) this.commitLyrics(0)
		this.lyricsBar.hidden = !on
		this.lyricsButton.classList.toggle('nl-accent', on)
		this.root.style.setProperty('--nl-editbar', this.editBar.offsetHeight + 'px')
		if (on) {
			const chordRest = this.selectedChord()
			if (chordRest.rest) this.moveToNote(1)
			this.lyricsInput.disabled = false
			this.lyricsInput.focus()
			this.showSyllable()
		} else this.lyricsInput.blur()
		this.run(() => this.render())
	}

	/** Puts the selected note's syllable into the input line. */
	showSyllable() {
		if (!this.lyricsBar || this.lyricsBar.hidden) return
		this.verseButton.textContent = `${this.verse + 1}. Strophe`
		const chordRest = this.selectedChord()
		this.lyricsInput.disabled = !chordRest || chordRest.rest
		this.lyricsInput.value = chordRest ? this.editor.lyricInput(this.selection, this.verse) : ''
		this.lyricsBefore = this.lyricsInput.value
		if (this.root.ownerDocument.activeElement === this.lyricsInput) this.lyricsInput.select()
	}

	nextVerse() {
		this.commitLyrics(0)
		// One verse more than there are, so a new one can be started.
		this.verse = (this.verse + 1) % (this.editor.verseCount() + 1)
		this.lyricsInput.focus()
		this.showSyllable()
	}

	moveToNote(direction) {
		let next = this.selectedChord()
		do next = next && this.editor.neighbour(next, direction)
		while (next && next.rest)
		if (next) this.select(this.editor.locator(next))
		return !!next
	}

	/** Writes the input under the selected note, then goes on by one note (1, -1) or stays (0). */
	commitLyrics(direction) {
		const chordRest = this.selectedChord()
		if (this.lyricsBar.hidden || !chordRest || chordRest.rest) return
		const value = this.lyricsInput.value.replace(/^ +/, '')
		if (value.replace(/ +$/, '') !== this.editor.lyricInput(this.selection, this.verse)) {
			if (!this.edit(() => this.editor.enterLyrics(this.selection, this.verse, value))) return
		}
		if (direction !== 0) this.moveToNote(direction)
		this.showSyllable()
	}

	onLyricsKey(e) {
		const input = this.lyricsInput
		const ctrl = e.ctrlKey || e.metaKey
		const atStart = input.selectionStart === 0 && input.selectionEnd === 0
		const all = input.selectionStart === 0 && input.selectionEnd === input.value.length
		const atEnd = input.selectionStart === input.value.length
		let used = true
		if (ctrl && e.key.toLowerCase() === 's') { this.commitLyrics(0); this.save() }
		else if (ctrl || e.isComposing) used = false
		else if (e.key === ' ' && (atEnd || all)) this.commitLyrics(1)
		else if (e.key === '-' && (atEnd || all)) { if (input.value && !input.value.endsWith('-')) input.value += '-'; this.commitLyrics(1) }
		else if (e.key === 'Enter' || e.key === 'Tab') this.commitLyrics(e.shiftKey ? -1 : 1)
		else if (e.key === 'ArrowRight' && atEnd) this.commitLyrics(1)
		else if (e.key === 'ArrowLeft' && (atStart || all)) this.commitLyrics(-1)
		else if (e.key === 'Escape') { this.showSyllable(); this.toggleLyrics(false) }
		else used = false
		if (used) e.preventDefault()
	}

	/** Choice of buttons; a chosen one that is already set is removed. */
	async editDynamic() {
		const chordRest = this.selectedChord()
		if (!chordRest) { this.toast('Bitte zuerst eine Note oder Pause antippen'); return }
		const current = this.editor.dynamicAt(chordRest)
		const answer = await pickDialog(this.root, 'Dynamik ab dieser Note', Object.keys(DYNAMICS).map(d => [d, d, d === current]), 'nl-dynamics')
		if (answer !== null) this.edit(() => this.editor.setDynamic(this.selection, answer))
	}

	async editArticulation() {
		const chordRest = this.selectedChord()
		if (!chordRest) { this.toast('Bitte zuerst eine Note antippen'); return }
		const answer = await pickDialog(this.root, 'Zeichen an dieser Note',
			Object.entries(ARTICULATIONS).map(([key, label]) => [key, label, !!this.editor.articulationElement(chordRest, key)]))
		if (answer !== null) this.edit(() => this.editor.toggleArticulation(this.selection, answer))
	}

	/** Starts a slur or hairpin at the selected note (the next note picked is its end) or removes the one starting there. */
	spanTo(type, subtype = 0) {
		const chordRest = this.selectedChord()
		if (!chordRest) { this.toast('Bitte zuerst die erste Note antippen'); return }
		const pending = this.pendingSpan
		if (pending) {
			this.setPendingSpan(null)
			// Pressed again: the selected note is the end (keyboard), the same note means never mind.
			if (pending.type === type && pending.subtype === subtype) { this.finishSpan(pending, this.selection); return }
		}
		if (this.editor.spannerStart(chordRest, type, subtype)) { this.edit(() => this.editor.removeSpanner(this.selection, type, subtype)); return }
		if (type === 'Slur' && chordRest.rest) { this.toast('Ein Bogen beginnt an einer Note'); return }
		this.setPendingSpan({ type, subtype, from: { ...this.selection, note: -1 } })
	}

	setPendingSpan(pending) {
		this.pendingSpan = pending
		this.slurButton.classList.toggle('nl-accent', !!pending && pending.type === 'Slur')
		this.crescendoButton.classList.toggle('nl-accent', !!pending && pending.type === 'HairPin' && pending.subtype === 0)
		this.diminuendoButton.classList.toggle('nl-accent', !!pending && pending.type === 'HairPin' && pending.subtype === 1)
		if (pending) this.showBanner('Jetzt die letzte Note antippen', true)
		else this.hideBanner()
	}

	finishSpan(pending, to) {
		const a = this.editor.resolve(pending.from), b = this.editor.resolve(to)
		if (pending.type === 'Slur' && a === b) return
		this.edit(() => this.editor.addSpanner(pending.from, to, pending.type, pending.subtype))
	}

	async editKey() {
		const chordRest = this.selectedChord()
		if (!chordRest) { this.toast('Bitte zuerst eine Note im gewünschten Takt antippen'); return }
		const current = this.editor.keyAt(chordRest.staff, chordRest.measureIndex)
		const signs = k => (k === 0 ? 'ohne Vorzeichen' : `${Math.abs(k)} ${k > 0 ? '♯' : '♭'}`)
		const options = []
		for (let k = -7; k <= 7; k++) options.push([String(k), `${KEY_NAMES[k]} (${signs(k)})`])
		const several = this.editor.score.staves.some((_, i) => this.editor.transposition(i).fifths !== this.editor.transposition(chordRest.staff).fifths)
		const values = await formDialog(this.root, `Tonart ab Takt ${this.doc.score.measures[chordRest.measureIndex].number}`, [{
			name: 'key', label: several ? 'Tonart, wie sie in dieser Notenzeile steht (transponierende Instrumente passend dazu)' : 'Tonart',
			type: 'select', value: String(current), options, hint: 'Gilt bis zum nächsten Tonartwechsel. Die Noten behalten ihre Tonhöhe.',
		}])
		if (values) this.edit(() => this.editor.setKey(this.selection, Number(values.key)))
	}

	async editTime() {
		const chordRest = this.selectedChord()
		if (!chordRest) { this.toast('Bitte zuerst eine Note im gewünschten Takt antippen'); return }
		const { n, d, symbol } = this.editor.timeAt(chordRest.measureIndex)
		const current = symbol === 1 && n === 4 && d === 4 ? 'C' : symbol === 2 && n === 2 && d === 2 ? '¢' : `${n}/${d}`
		const values = await formDialog(this.root, `Taktart ab Takt ${this.doc.score.measures[chordRest.measureIndex].number}`, [{
			name: 'time', label: 'Taktart, z. B. 3/4, 6/8, C oder ¢', value: current,
			hint: 'Gilt bis zum nächsten Taktartwechsel. Die Takte werden neu aufgeteilt; Noten über einem Taktstrich bekommen einen Haltebogen.',
		}])
		if (!values) return
		const text = values.time.replace(/\s/g, '')
		const match = text.match(/^(\d{1,2})\/(\d{1,2})$/)
		const time = /^c$/i.test(text) ? { n: 4, d: 4, symbol: 1 } : text === '¢' ? { n: 2, d: 2, symbol: 2 } : match ? { n: Number(match[1]), d: Number(match[2]) } : null
		if (!time) { this.toast('Bitte eine Taktart wie 3/4 eingeben', true); return }
		this.edit(() => this.editor.setTime(this.selection, time))
	}

	insertMeasure() {
		const chordRest = this.selectedChord()
		const after = chordRest ? chordRest.measureIndex : this.doc.score.measures.length - 1
		const run = () => {
			this.editor.insertMeasure(after)
			const first = this.editor.voiceChords(0, after + 1, 0)[0]
			return first ? this.editor.locator(first) : this.selection
		}
		run.withoutSelection = true
		this.edit(run)
	}

	async deleteMeasure() {
		const chordRest = this.selectedChord()
		if (!chordRest) { this.toast('Bitte zuerst eine Note im Takt antippen'); return }
		const number = this.doc.score.measures[chordRest.measureIndex].number
		const answer = await choiceDialog(this.root, 'Takt löschen', `Takt ${number} in allen Stimmen löschen?`, [[false, 'Abbrechen'], [true, 'Löschen', true]])
		if (!answer) return
		this.edit(() => {
			this.editor.deleteMeasure(chordRest.measureIndex)
			return { staff: chordRest.staff, measure: chordRest.measureIndex, voice: 0, index: 0, note: -1 }
		})
	}

	async editInfo() {
		const info = this.editor.info()
		const field = (name, label, type) => ({ name, label, value: info[name], type })
		const values = await formDialog(this.root, 'Titel und Angaben', [
			field('title', 'Titel (neue Zeile mit Umschalt + Enter)', 'lines'), field('subtitle', 'Untertitel', 'lines'), field('composer', 'Komponist', 'lines'),
			field('lyricist', 'Textdichter', 'lines'), field('arranger', 'Bearbeiter (nur in den Dateiangaben)'),
			field('copyright', 'Copyright (nur in den Dateiangaben)'),
		])
		if (!values) return
		const run = () => { this.editor.setInfo(values) }
		run.withoutSelection = true
		this.edit(run)
	}

	async editTexts() {
		if (!this.selectedChord()) { this.toast('Bitte zuerst eine Note oder Pause antippen'); return }
		const texts = this.editor.textsAt(this.selection)
		const values = await formDialog(this.root, 'Texte an dieser Stelle', [
			{ name: 'above', label: 'Text über der Notenzeile, z. B. „lebhaft“', value: texts.above },
			{ name: 'below', label: 'Text unter der Notenzeile', value: texts.below },
			{ name: 'mark', label: 'Studierzeichen für alle Stimmen, z. B. „A“', value: texts.mark },
		])
		if (values) this.edit(() => this.editor.setTexts(this.selection, values))
	}

	async editTempo() {
		if (!this.selectedChord()) { this.toast('Bitte zuerst eine Note oder Pause antippen'); return }
		const old = this.editor.tempoAt(this.selection)
		const tempo = old || { text: '', unit: '1/4', bpm: 0 }
		const answer = await formDialog(this.root, 'Tempo ab dieser Stelle', [
			{ name: 'text', label: 'Bezeichnung, z. B. „Allegro“ (darf leer sein)', value: tempo.text },
			{ name: 'unit', label: 'Notenwert', type: 'select', value: tempo.unit, options: [...Object.entries(TEMPO_UNITS).map(([key, u]) => [key, u.label]), ['', 'ohne Zahl']] },
			{ name: 'bpm', label: 'Schläge pro Minute', type: 'number', value: tempo.bpm ? String(tempo.bpm) : '' },
		], old ? [['remove', 'Entfernen']] : [])
		if (!answer) return
		if (answer === 'remove') { this.edit(() => this.editor.setTempo(this.selection, null)); return }
		const bpm = parseFloat(answer.bpm.replace(',', '.')) || 0
		const unit = bpm || !answer.text ? answer.unit : ''
		this.edit(() => this.editor.setTempo(this.selection, { text: answer.text, unit, bpm: unit ? bpm : 0 }))
	}

	undo() {
		if (!this.editor || !this.editor.undo()) return
		this.afterEdit(this.selection)
	}

	redo() {
		if (!this.editor || !this.editor.redo()) return
		this.afterEdit(this.selection)
	}

	/** Keys of the edit mode; true when the key was used. */
	onEditKey(e) {
		const key = e.key
		const ctrl = e.ctrlKey || e.metaKey
		if (ctrl && !e.altKey) {
			const lower = key.toLowerCase()
			if (lower === 's') { if (!e.repeat) this.save(); return true }
			if (lower === 'z') { if (e.shiftKey) this.redo(); else this.undo(); return true }
			if (lower === 'y') { this.redo(); return true }
			if (key === 'ArrowUp') { this.transpose(12); return true }
			if (key === 'ArrowDown') { this.transpose(-12); return true }
			return false
		}
		if (e.altKey) {
			if (key === 'ArrowUp') { this.moveInChord(1); return true }
			if (key === 'ArrowDown') { this.moveInChord(-1); return true }
			return false
		}
		switch (key) {
		case 'Escape':
			if (this.pendingSpan) { this.setPendingSpan(null); return true }
			if (this.isFullscreen()) return false
			if (this.selection) { this.selection = null; this.updateEditBar(); this.draw() } else this.stopEditing()
			return true
		case 'ArrowLeft': this.moveSelection(-1); return true
		case 'ArrowRight': this.moveSelection(1); return true
		case 'ArrowUp': this.transpose(1); return true
		case 'ArrowDown': this.transpose(-1); return true
		case 'Delete': case 'Backspace': case '0': this.removeSelected(); return true
		case '.': this.edit(() => this.editor.toggleDot(this.selection)); return true
		default:
		}
		if (e.repeat) return false
		const lower = key.toLowerCase()
		if (lower === 'r') { this.edit(() => this.editor.toggleTuplet(this.selection)); return true }
		if (lower === 't') { this.edit(() => this.editor.toggleTie(this.selection)); return true }
		if (lower === 's') { this.spanTo('Slur'); return true }
		if (key === '<') { this.spanTo('HairPin', 0); return true }
		if (key === '>') { this.spanTo('HairPin', 1); return true }
		if (lower === 'l') { this.toggleLyrics(true); return true }
		if (lower === 'j') { this.edit(() => this.editor.respell(this.selection)); return true }
		if (key >= '1' && key <= '7' && key.length === 1) { this.setDuration([64, 32, 16, 8, 4, 2, 1][Number(key) - 1]); return true }
		const step = 'cdefgahb'.indexOf(lower)
		if (step >= 0 && key.length === 1) { this.enterLetter(Math.min(6, step), e.shiftKey || this.chordMode); return true }
		return false
	}

	updateEditBar() {
		if (!this.editBar || this.editBar.hidden) return
		const chordRest = this.selectedChord()
		const dirty = !!(this.editor && this.editor.dirty())
		this.undoButton.disabled = !(this.editor && this.editor.canUndo())
		this.redoButton.disabled = !(this.editor && this.editor.canRedo())
		this.saveButton.disabled = this.saving || !dirty
		this.saveButton.classList.toggle('nl-accent', dirty && !this.saving)
		this.chordButton.classList.toggle('nl-accent', this.chordMode)
		for (const x of this.durationButtons) x.classList.toggle('nl-accent', !!chordRest && !chordRest.measureRest && Number(x.dataset.value) === chordRest.value)
		this.dotButton.classList.toggle('nl-accent', !!chordRest && chordRest.dots > 0)
		this.tupletButton.classList.toggle('nl-accent', !!chordRest && !!chordRest.tuplet)
		const parts = []
		if (chordRest) {
			const score = this.doc.score
			if (score.staves.length > 1) {
				const staff = score.staves[chordRest.staff]
				let name = staff.name
				for (let s = chordRest.staff; !name && s >= 0; s--) if (score.staves[s].part === staff.part) name = score.staves[s].name
				parts.push(name || `Zeile ${chordRest.staff + 1}`)
			}
			parts.push(`Takt ${score.measures[chordRest.measureIndex].number}`)
			if (chordRest.voice > 0) parts.push(`Stimme ${chordRest.voice + 1}`)
			const length = chordRest.measureRest ? 'Taktpause' : (DURATION_NAMES[chordRest.value] || '') + (chordRest.dots ? ' punktiert' : '') + (chordRest.tuplet ? ` (${{ 2: 'Duole', 3: 'Triole' }[chordRest.tuplet.actual] || 'in Gruppe zu ' + chordRest.tuplet.actual})` : '')
			const selected = this.editor.noteOf(chordRest, this.selection)
			const notes = chordRest.rest ? (chordRest.measureRest ? '' : 'Pause') : (selected ? [selected] : [...chordRest.notes].reverse()).map(n => noteName(n.pitch, n.tpc)).join(' ')
			parts.push(`<b>${escapeHtml([notes, length].filter(Boolean).join(' · '))}</b>`)
		} else parts.push('Note oder Pause antippen')
		if (this.saving) parts.push('wird gespeichert …')
		else if (dirty) parts.push('ungespeichert')
		this.editStatus.innerHTML = parts.join('  ·  ')
		this.showSyllable()
		this.refreshInfo()
	}

	/** Marks the selected chord or rest (and the selected note). */
	drawSelection() {
		if (!this.editing) return
		const chordRest = this.selectedChord()
		if (!chordRest) return
		const box = chordBox(this.doc.engraver, chordRest, this.editor.noteOf(chordRest, this.selection))
		if (!box) return
		const c = this.canvas.getContext('2d')
		for (const part of this.shownParts) {
			const middle = (box.staffTop + box.staffBottom) / 2
			if (part.page !== box.page || middle < part.top || middle > part.bottom) continue
			const scaleY = part.height / (part.bottom - part.top)
			const y = r => part.y + (r - part.top) * scaleY
			const x = r => part.x + r * part.width
			c.save()
			c.fillStyle = 'rgba(20,112,196,.12)'
			c.strokeStyle = 'rgba(20,112,196,.9)'
			c.lineWidth = 2
			roundRect(c, x(box.left), y(box.top), x(box.right) - x(box.left), y(box.bottom) - y(box.top), 6)
			c.fill(); c.stroke()
			// A single note of a chord is marked on its own.
			if (chordRest.notes.length > 1 && box.notes.length === 1) {
				const note = box.notes[0]
				c.fillStyle = 'rgba(20,112,196,.45)'
				c.beginPath()
				c.ellipse(x(note.x), y(note.y), Math.max(5, note.rx * part.width), Math.max(4, note.ry * scaleY), 0, 0, Math.PI * 2)
				c.fill()
			}
			c.restore()
		}
	}

	/** Asks what to do with unsaved changes; true when the caller may go on (saved or dropped). */
	async keepOrDiscard() {
		const answer = await choiceDialog(this.root, 'Ungespeicherte Änderungen', 'Die Änderungen an den Noten sind noch nicht gespeichert.', [
			[null, 'Abbrechen'], ['discard', 'Verwerfen'], ['save', 'Speichern', true],
		])
		if (answer === 'discard') return true
		if (answer === 'save') return this.save()
		return false
	}

	/** Saves the edited score as a new version; true on success. */
	async save(force = false) {
		if (!this.editor || !this.onSave || this.saving) return false
		if (!this.editor.dirty()) return true
		const file = this.files[this.fileIndex]
		const doc = this.doc, editor = this.editor
		this.saving = true
		this.updateEditBar()
		this.showBanner('Wird gespeichert …', true)
		try {
			const text = editor.text()
			const extra = {}
			if (doc.archive) {
				const thumbnail = await this.thumbnail(doc)
				if (thumbnail) extra['Thumbnails/thumbnail.png'] = thumbnail
			}
			const bytes = await doc.fileWithScore(text, extra)
			let result
			try {
				result = await this.onSave(file, bytes, force ? null : (file.version ?? null))
			} catch (e) {
				const message = e && e.message ? e.message : String(e)
				if (force || !message.includes('neuere Version')) throw new Error(message)
				this.saving = false
				this.hideBanner()
				const answer = await choiceDialog(this.root, 'Inzwischen geändert', 'Jemand anderes hat die Datei inzwischen gespeichert. '
					+ 'Trotzdem deinen Stand als neueste Version speichern? Die andere Version bleibt erhalten.', [[false, 'Abbrechen'], [true, 'Trotzdem speichern', true]])
				return answer ? this.save(true) : false
			}
			if (result) {
				if (result.version !== undefined) file.version = result.version
				if (result.url) file.url = result.url
			}
			doc.data = bytes
			if (this.editor === editor) editor.saved = text
			this.hideBanner()
			this.toast(result && result.version ? `Gespeichert (Version ${result.version})` : 'Gespeichert')
			return true
		} catch (e) {
			console.error(e)
			this.hideBanner()
			this.toast('Speichern fehlgeschlagen: ' + (e && e.message ? e.message : e), true)
			return false
		} finally {
			this.saving = false
			this.updateEditBar()
		}
	}

	/** First page as PNG for the archive's thumbnail. */
	async thumbnail(doc) {
		try {
			const canvas = await doc.renderPage(0, 600)
			const blob = await new Promise(resolve => canvas.toBlob(resolve, 'image/png'))
			return blob ? new Uint8Array(await blob.arrayBuffer()) : null
		} catch (e) {
			return null
		}
	}

	// ---- settings and camera ------------------------------------------------------------------------------

	async showSettings() {
		const result = await showSettingsDialog(this.root, this.settings, {
			maxVoice: MAX_VOICE, speeds: PLAYBACK_SPEEDS, version: this.versionLabel(),
		})
		if (!result) return
		this.linkVoice = null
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

	/** Closes the reader; unsaved changes are saved or dropped first, as the user decides. */
	async close() {
		if (this.editor && this.editor.dirty() && !(await this.keepOrDiscard())) return
		this.editor = null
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
		cancelAnimationFrame(this.viewFrame); clearTimeout(this.viewTimer)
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

function escapeHtml(text) {
	return text.replace(/[&<>"]/g, ch => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[ch])
}

function roundRect(c, x, y, width, height, radius) {
	c.beginPath()
	if (c.roundRect) c.roundRect(x, y, width, height, radius)
	else c.rect(x, y, width, height)
}

export function createCanvas(width, height) {
	const canvas = document.createElement('canvas')
	canvas.width = width; canvas.height = height
	return canvas
}

let fontPromise = null

/**
 * Loads the Leland music font once, and MuseScore's text font Edwin from the same folder (texts take as much
 * room as in MuseScore); engraving measures and draws with them. Without Edwin a similar font is used.
 */
export function loadMusicFont(url) {
	if (!fontPromise) {
		const face = new FontFace(MUSIC_FONT, `url(${url})`)
		const texts = TEXT_FONT_FILES.map(([file, style, weight]) =>
			new FontFace(TEXT_FONT_FAMILY, `url(${new URL(file, url).href})`, { style, weight }).load()
				.then(loaded => { document.fonts.add(loaded) }).catch(() => {}))
		fontPromise = Promise.all([face.load().then(loaded => { document.fonts.add(loaded) }), ...texts]).catch(() => {
			fontPromise = null
			throw new Error('Notenschrift konnte nicht geladen werden')
		})
	}
	return fontPromise
}
