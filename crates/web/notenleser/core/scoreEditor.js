// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

import { readMuseScoreSource } from './museScoreReader.js'

/**
 * Edits a MuseScore score (format 3 and 4) in place: every change goes into the .mscx document itself, so
 * everything the reader does not understand stays as it was. After each change the score is read again
 * from the document and engraved anew (doc.setScore).
 *
 * Chords and rests are addressed by locators {staff, measure, voice, index, note}: index counts the chords
 * and rests of that voice in the measure, note the <Note> elements of a chord in file order. Locators stay
 * valid when the score is read again, also after undo.
 *
 * Ties, slurs and hairpins in MuseScore files point to their other end by a relative location (measures and
 * fractions). Every change pairs these ends beforehand and writes their distance anew afterwards; an end
 * whose partner is gone is removed.
 */
export class EditError extends Error {}

const DURATION_TYPES = [['breve', 0], ['whole', 1], ['half', 2], ['quarter', 4], ['eighth', 8], ['16th', 16], ['32nd', 32], ['64th', 64], ['128th', 128]]
export const DURATION_NAMES = { 0: 'Brevis', 1: 'Ganze', 2: 'Halbe', 4: 'Viertel', 8: 'Achtel', 16: 'Sechzehntel', 32: 'Zweiunddreißigstel', 64: 'Vierundsechzigstel', 128: '128stel' }

/** Beat units of tempo markings. */
export const TEMPO_UNITS = {
	'1/2.': { symbol: 'metNoteHalfUp', dotted: true, quarters: 3, label: 'punktierte Halbe' },
	'1/2': { symbol: 'metNoteHalfUp', dotted: false, quarters: 2, label: 'Halbe' },
	'1/4.': { symbol: 'metNoteQuarterUp', dotted: true, quarters: 1.5, label: 'punktierte Viertel' },
	'1/4': { symbol: 'metNoteQuarterUp', dotted: false, quarters: 1, label: 'Viertel' },
	'1/8.': { symbol: 'metNote8thUp', dotted: true, quarters: 0.75, label: 'punktierte Achtel' },
	'1/8': { symbol: 'metNote8thUp', dotted: false, quarters: 0.5, label: 'Achtel' },
}

/** Dynamics with their playback velocity. */
export const DYNAMICS = { ppp: 16, pp: 33, p: 49, mp: 64, mf: 80, f: 96, ff: 112, fff: 126, fp: 96, sfz: 112 }

/** Signs on a note: SMuFL name (as in the file, without Above/Below) and label. */
export const ARTICULATIONS = {
	articStaccato: 'Staccato', articTenuto: 'Tenuto', articAccent: 'Akzent', articMarcato: 'Marcato', articStaccatissimo: 'Staccatissimo',
	fermata: 'Fermate',
}

/** Major and minor key by number of accidentals (flats negative), German names. */
export const KEY_NAMES = {
	'-7': 'Ces-Dur / as-Moll', '-6': 'Ges-Dur / es-Moll', '-5': 'Des-Dur / b-Moll', '-4': 'As-Dur / f-Moll', '-3': 'Es-Dur / c-Moll',
	'-2': 'B-Dur / g-Moll', '-1': 'F-Dur / d-Moll', 0: 'C-Dur / a-Moll', 1: 'G-Dur / e-Moll', 2: 'D-Dur / h-Moll', 3: 'A-Dur / fis-Moll',
	4: 'E-Dur / cis-Moll', 5: 'H-Dur / gis-Moll', 6: 'Fis-Dur / dis-Moll', 7: 'Cis-Dur / ais-Moll',
}

const STEP_PC = [0, 2, 4, 5, 7, 9, 11] // C D E F G A B
const STEP_TPC = [14, 16, 18, 13, 15, 17, 19]
const TPC_STEPS = [3, 0, 4, 1, 5, 2, 6] // tpc 13 (F) upwards in fifths
const SHARP_STEPS = [3, 0, 4, 1, 5, 2, 6], FLAT_STEPS = [6, 2, 5, 1, 4, 0, 3]
export const STEP_NAMES = ['C', 'D', 'E', 'F', 'G', 'A', 'H']
const CLEF_MIDDLE = { G: 71, G8va: 83, G15ma: 95, G8vb: 59, F: 50, F8vb: 38, F15mb: 26, F3: 53, C1: 67, C2: 64, C3: 60, C4: 57, PERC: 71 }

const floorMod = (a, b) => ((a % b) + b) % b

// ---- fractions of a whole note ------------------------------------------------------------------------------

const gcd = (a, b) => { a = Math.abs(a); b = Math.abs(b); while (b) [a, b] = [b, a % b]; return a || 1 }

export class Frac {
	constructor(n, d = 1) {
		if (d < 0) { n = -n; d = -d }
		const g = gcd(n, d)
		this.n = n / g; this.d = d / g
	}
	static parse(text) {
		if (!text) return new Frac(0)
		const [n, d] = text.trim().split('/')
		const num = parseInt(n, 10), den = d === undefined ? 1 : parseInt(d, 10)
		return isNaN(num) || isNaN(den) || den === 0 ? new Frac(0) : new Frac(num, den)
	}
	static ticks(ticks, division) { return new Frac(Math.round(ticks), division * 4) }
	static duration(value, dots) {
		let base = value === 0 ? new Frac(2) : new Frac(1, value), sum = base
		for (let i = 0; i < dots; i++) { base = base.mul(new Frac(1, 2)); sum = sum.add(base) }
		return sum
	}
	add(o) { return new Frac(this.n * o.d + o.n * this.d, this.d * o.d) }
	sub(o) { return new Frac(this.n * o.d - o.n * this.d, this.d * o.d) }
	mul(o) { return new Frac(this.n * o.n, this.d * o.d) }
	cmp(o) { return this.n * o.d - o.n * this.d }
	isZero() { return this.n === 0 }
	/** Whether this is a whole multiple of o. */
	multipleOf(o) { return (this.n * o.d) % (this.d * o.n) === 0 }
	toString() { return this.d === 1 ? String(this.n) : `${this.n}/${this.d}` }
}

/** Note value and dots for a length, or null when no single note (up to two dots) has it. */
export function durationFor(length) {
	for (const [, value] of DURATION_TYPES) {
		for (let dots = 0; dots <= 2; dots++) if (Frac.duration(value, dots).cmp(length) === 0) return { value, dots }
	}
	return null
}

/** Rests filling a gap that starts at a position of the measure: as long as possible, each starting on its own beat. */
export function restsFor(start, length) {
	const result = []
	let position = start, left = length
	while (left.cmp(new Frac(1, 128)) >= 0) {
		let chosen = null
		for (const [, value] of DURATION_TYPES.slice(1)) {
			const d = Frac.duration(value, 0)
			if (d.cmp(left) <= 0 && position.multipleOf(d)) { chosen = value; break }
		}
		if (chosen === null) for (const [, value] of DURATION_TYPES.slice(1)) if (Frac.duration(value, 0).cmp(left) <= 0) { chosen = value; break }
		if (chosen === null) break
		result.push({ value: chosen, dots: 0 })
		const d = Frac.duration(chosen, 0)
		position = position.add(d); left = left.sub(d)
	}
	return result
}

/** Note values for a sounding length that no single note may have, longest first; at most one dot each. */
export function notesFor(length) {
	const whole = durationFor(length)
	if (whole && whole.dots < 2) return [whole]
	const result = []
	let left = length
	while (left.cmp(new Frac(1, 128)) >= 0) {
		let best = null
		for (const [, value] of DURATION_TYPES) {
			for (const dots of [1, 0]) {
				const d = Frac.duration(value, dots)
				if (d.cmp(left) <= 0 && d.d <= 128 && (!best || d.cmp(best.length) > 0)) best = { value, dots, length: d }
			}
		}
		result.push({ value: best.value, dots: best.dots })
		left = left.sub(best.length)
	}
	if (!left.isZero()) throw new EditError('Eine Note lässt sich hier nicht passend teilen')
	return result
}

// ---- XML helpers --------------------------------------------------------------------------------------------

const ELEMENT_NODE = 1

function kids(parent, tag) {
	const result = []
	if (!parent) return result
	for (let node = parent.firstChild; node; node = node.nextSibling) {
		if (node.nodeType === ELEMENT_NODE && (tag === undefined || node.tagName === tag)) result.push(node)
	}
	return result
}

function kid(parent, tag) {
	if (!parent) return null
	for (let node = parent.firstChild; node; node = node.nextSibling) if (node.nodeType === ELEMENT_NODE && node.tagName === tag) return node
	return null
}

function textOf(parent, tag) { const e = kid(parent, tag); return e ? (e.textContent || '').trim() : '' }

function setChildText(parent, tag, value, before = null) {
	let e = kid(parent, tag)
	if (!e) {
		e = parent.ownerDocument.createElement(tag)
		const reference = before ? before.map(t => kid(parent, t)).find(Boolean) : null
		parent.insertBefore(e, reference || null)
	}
	e.textContent = String(value)
	return e
}

// Plain DOM level 2 calls only, so the editor also runs with @xmldom/xmldom in tests.
function detach(e) {
	if (!e || !e.parentNode) return
	// Also the indentation in front of it, so the file stays tidy.
	const before = e.previousSibling
	if (before && before.nodeType === 3 && !before.nodeValue.trim()) e.parentNode.removeChild(before)
	e.parentNode.removeChild(e)
}
function insertAfter(reference, node) { reference.parentNode.insertBefore(node, reference.nextSibling) }
function replace(old, node) { old.parentNode.replaceChild(node, old) }
function appendAll(parent, ...nodes) { for (const node of nodes) parent.appendChild(node) }

function removeChild(parent, tag) { for (const e of kids(parent, tag)) detach(e) }

function create(doc, tag, children = []) {
	const e = doc.createElement(tag)
	for (const [childTag, value] of children) {
		const c = doc.createElement(childTag)
		if (value !== null && value !== undefined) c.textContent = String(value)
		appendAll(e, c)
	}
	return e
}

const isConnected = e => {
	for (let node = e; node; node = node.parentNode) if (node.nodeType === 9) return true
	return false
}

const GRACE_TAGS = ['acciaccatura', 'appoggiatura', 'grace4', 'grace8after', 'grace16', 'grace16after', 'grace32', 'grace32after']
const isGrace = e => e.tagName === 'Chord' && GRACE_TAGS.some(tag => kid(e, tag))

function valueOf(element) {
	const type = textOf(element, 'durationType')
	const entry = DURATION_TYPES.find(([name]) => name === type)
	return type === 'long' ? 0 : entry ? entry[1] : 4
}

function setDurationElements(element, value, dots) {
	const name = DURATION_TYPES.find(([, v]) => v === value)[0]
	setChildText(element, 'durationType', name, ['Note', 'Spanner', 'Lyrics'])
	removeChild(element, 'duration')
	if (dots > 0) {
		const typeElement = kid(element, 'durationType')
		let dotsElement = kid(element, 'dots')
		if (!dotsElement) { dotsElement = element.ownerDocument.createElement('dots'); element.insertBefore(dotsElement, typeElement) }
		dotsElement.textContent = String(dots)
	} else removeChild(element, 'dots')
}

// ---- the editor ---------------------------------------------------------------------------------------------

export class ScoreEditor {
	/**
	 * doc: a MuseScoreDocument (source, score, parseXml, setScore).
	 * serialize(xmlDocument) -> string; by default the browser's XMLSerializer.
	 */
	constructor(doc, serialize = xml => new XMLSerializer().serializeToString(xml)) {
		this.doc = doc
		this.serializeXml = serialize
		this.undoStack = []
		this.redoStack = []
		this.saved = this.text()
		this.newPairs = []
	}

	get score() { return this.doc.score }
	get xml() { return this.doc.source.xml }

	/** Why the score cannot be edited, or '' if it can. */
	blocker() {
		if (this.score.formatVersion < 3) return 'Ältere MuseScore-Dateien (vor Version 3) lassen sich hier nicht bearbeiten. In MuseScore öffnen und neu speichern hilft.'
		return ''
	}

	/** Whether the file has parts (excerpts) that do not follow the edits. */
	hasParts() {
		const scoreElement = kid(this.xml.documentElement, 'Score')
		return kids(scoreElement, 'Score').length > 0 || (this.doc.entryNames || []).some(name => name.startsWith('Excerpts/'))
	}

	text() {
		const text = this.serializeXml(this.xml)
		return text.startsWith('<?xml') ? text : '<?xml version="1.0" encoding="UTF-8"?>\n' + text
	}

	dirty() { return this.undoStack.length > 0 && this.text() !== this.saved }
	markSaved() { this.saved = this.text() }
	canUndo() { return this.undoStack.length > 0 }
	canRedo() { return this.redoStack.length > 0 }

	/** Runs a change of the document; false when nothing changed. Throws EditError with a message for the user. */
	change(action) {
		const before = this.text()
		this.newPairs = []
		try {
			const pairs = this.pairSpanners()
			if (action() === false) return false
			this.fixSpanners([...pairs, ...this.newPairs])
			this.doc.setScore(readMuseScoreSource(this.doc.source, this.doc.parseXml))
		} catch (e) {
			this.lengths = null
			this.load(before)
			throw e
		}
		this.lengths = null
		this.undoStack.push(before)
		if (this.undoStack.length > 200) this.undoStack.shift()
		this.redoStack = []
		return true
	}

	load(text) {
		this.doc.source.xml = this.doc.parseXml(text)
		this.doc.setScore(readMuseScoreSource(this.doc.source, this.doc.parseXml))
	}

	undo() {
		if (!this.undoStack.length) return false
		this.redoStack.push(this.text())
		this.load(this.undoStack.pop())
		return true
	}

	redo() {
		if (!this.redoStack.length) return false
		this.undoStack.push(this.text())
		this.load(this.redoStack.pop())
		return true
	}

	// ---- locators -----------------------------------------------------------------------------------------

	voiceChords(staff, measure, voice) {
		const staffMeasure = this.score.measures[measure] && this.score.measures[measure].staves[staff]
		if (!staffMeasure) return []
		return staffMeasure.chordRests.filter(cr => cr.voice === voice).sort((a, b) => a.tick - b.tick)
	}

	locator(chordRest, noteElement = null) {
		const list = this.voiceChords(chordRest.staff, chordRest.measureIndex, chordRest.voice)
		const notes = kids(chordRest.element, 'Note')
		const note = noteElement ? notes.indexOf(noteElement) : -1
		return { staff: chordRest.staff, measure: chordRest.measureIndex, voice: chordRest.voice, index: list.indexOf(chordRest), note }
	}

	resolve(locator) {
		if (!locator) return null
		const measures = this.score.measures.length
		const measure = Math.max(0, Math.min(measures - 1, locator.measure))
		let list = this.voiceChords(locator.staff, measure, locator.voice)
		if (list.length === 0) list = this.voiceChords(locator.staff, measure, 0)
		if (list.length === 0) return null
		return list[Math.max(0, Math.min(list.length - 1, locator.index))]
	}

	/** The selected note of a chord (model note), or null for the whole chord. */
	noteOf(chordRest, locator) {
		if (chordRest.rest || !locator || locator.note < 0) return null
		const element = kids(chordRest.element, 'Note')[locator.note]
		return chordRest.notes.find(n => n.element === element) || null
	}

	/** All chords and rests of a staff and voice in time order. */
	timeline(staff, voice) {
		const result = []
		for (let m = 0; m < this.score.measures.length; m++) result.push(...this.voiceChords(staff, m, voice))
		return result
	}

	neighbour(chordRest, direction) {
		const line = this.timeline(chordRest.staff, chordRest.voice)
		const i = line.indexOf(chordRest)
		return i < 0 ? null : line[i + direction] || null
	}

	// ---- musical context ----------------------------------------------------------------------------------

	keyAt(staff, measure) {
		let key = 0
		for (let m = 0; m <= measure; m++) {
			const k = this.score.measures[m].staves[staff].key
			if (k !== null) key = k
		}
		return key
	}

	clefAt(staff, measure, tick) {
		let clef = this.score.staves[staff].clef
		for (let m = 0; m <= measure; m++) {
			const measureModel = this.score.measures[m]
			for (const change of measureModel.staves[staff].clefs) if (m < measure || change.tick <= tick) clef = change.clef
		}
		return clef
	}

	transposition(staff) {
		return this.score.staves[staff].transposition || { transposed: false, pitch: 0, fifths: 0 }
	}

	// ---- notes --------------------------------------------------------------------------------------------

	/** Writes a written pitch and spelling into a <Note>; removes ties and stored accidentals that no longer fit. */
	writeNote(noteElement, staff, pitch, tpc) {
		const t = this.transposition(staff)
		const stored = pitch + t.pitch, storedTpc = tpc - t.fifths
		if (stored < 0 || stored > 127) throw new EditError('Diese Tonhöhe liegt außerhalb des Tonumfangs')
		if (storedTpc < -1 || storedTpc > 33 || tpc < -1 || tpc > 33) throw new EditError('Diese Schreibweise ist nicht möglich')
		setChildText(noteElement, 'pitch', stored)
		setChildText(noteElement, 'tpc', storedTpc)
		if (t.transposed) setChildText(noteElement, 'tpc2', tpc)
		else removeChild(noteElement, 'tpc2')
		removeChild(noteElement, 'Accidental')
		for (const spanner of kids(noteElement, 'Spanner')) if (spanner.getAttribute('type') === 'Tie') detach(spanner)
		removeChild(noteElement, 'Tie')
		for (const partial of kids(noteElement, 'PartialTie')) detach(partial)
	}

	newNote(staff, pitch, tpc) {
		const note = this.xml.createElement('Note')
		this.writeNote(note, staff, pitch, tpc)
		return note
	}

	/**
	 * Written pitch and spelling of a letter (0 = C … 6 = B) in the key, at most a fourth (in note steps) away
	 * from the reference note {pitch, tpc}; above: the next such note above it (for adding to a chord).
	 */
	letterPitch(step, key, reference, above = false) {
		let alter = 0
		for (let i = 0; i < Math.min(7, Math.abs(key)); i++) if ((key > 0 ? SHARP_STEPS[i] : FLAT_STEPS[i]) === step) alter = key > 0 ? 1 : -1
		const tpc = STEP_TPC[step] + 7 * alter
		const from = diatonic(reference.pitch, reference.tpc)
		let target = Math.floor(from / 7) * 7 + step
		if (above) { while (target <= from) target += 7 } else {
			if (target - from > 3) target -= 7
			else if (from - target > 3) target += 7
		}
		return { pitch: Math.floor(target / 7) * 12 + STEP_PC[step] + alter, tpc }
	}

	/** The note new letters are placed near: the top note of the chord or of the chord before, else the staff's middle. */
	referenceNote(chordRest) {
		const top = c => c.notes.reduce((a, b) => (b.pitch > a.pitch ? b : a))
		if (!chordRest.rest && chordRest.notes.length) return top(chordRest)
		for (let c = this.neighbour(chordRest, -1); c; c = this.neighbour(c, -1)) if (!c.rest && c.notes.length) return top(c)
		const pitch = CLEF_MIDDLE[this.clefAt(chordRest.staff, chordRest.measureIndex, chordRest.tick)] ?? 71
		return { pitch, tpc: spell(pitch, 0, true) }
	}

	/**
	 * Enters a letter on a chord or rest: a rest becomes a note of the same length, a chord gets this pitch
	 * (addToChord: the note is added above the chord). Returns the locator of the changed chord.
	 */
	enterLetter(locator, step, addToChord = false) {
		let result = null
		this.change(() => {
			let chordRest = this.resolve(locator)
			if (!chordRest) throw new EditError('Nichts ausgewählt')
			const key = this.keyAt(chordRest.staff, chordRest.measureIndex)
			const reference = this.referenceNote(chordRest)
			const { pitch, tpc } = this.letterPitch(step, key, reference, addToChord && !chordRest.rest)
			let element = chordRest.element
			if (chordRest.measureRest) element = this.splitMeasureRest(chordRest)
			if (element.tagName === 'Rest') {
				const chord = this.xml.createElement('Chord')
				for (const tag of ['visible', 'dots', 'durationType', 'staffMove']) {
					const e = kid(element, tag)
					if (e) appendAll(chord, e.cloneNode(true))
				}
				appendAll(chord, this.newNote(chordRest.staff, pitch, tpc))
				replace(element, chord)
				element = chord
			} else if (addToChord) {
				const notes = kids(element, 'Note')
				if (notes.some(n => parseInt(textOf(n, 'pitch'), 10) === pitch + this.transposition(chordRest.staff).pitch)) return false
				insertAfter(notes[notes.length - 1], this.newNote(chordRest.staff, pitch, tpc))
			} else {
				const notes = kids(element, 'Note')
				notes.slice(1).forEach(n => detach(n))
				this.writeNote(notes[0], chordRest.staff, pitch, tpc)
			}
			result = { element, note: addToChord ? kids(element, 'Note').length - 1 : 0 }
		})
		return result ? this.locatorOfElement(locator, result.element, result.note) : locator
	}

	locatorOfElement(fallback, element, note = -1) {
		for (const measure of this.score.measures) {
			for (const staffMeasure of measure.staves) {
				const found = staffMeasure.chordRests.find(cr => cr.element === element)
				if (found) return { ...this.locator(found), note }
			}
		}
		return fallback
	}

	/** Moves the selected note (or all notes of the chord) by semitones; octaves keep the spelling. */
	transpose(locator, semitones) {
		this.change(() => {
			const chordRest = this.resolve(locator)
			if (!chordRest || chordRest.rest) throw new EditError('Bitte eine Note auswählen')
			const selected = this.noteOf(chordRest, locator)
			const key = this.keyAt(chordRest.staff, chordRest.measureIndex)
			for (const note of selected ? [selected] : chordRest.notes) {
				const pitch = note.pitch + semitones
				const tpc = Math.abs(semitones) % 12 === 0 ? note.tpc : spell(pitch, key, semitones > 0)
				this.writeNote(note.element, chordRest.staff, pitch, tpc)
			}
		})
		return locator
	}

	/** Spells the selected note (or chord) enharmonically differently, e.g. F♯ ↔ G♭. */
	respell(locator) {
		this.change(() => {
			const chordRest = this.resolve(locator)
			if (!chordRest || chordRest.rest) throw new EditError('Bitte eine Note auswählen')
			const selected = this.noteOf(chordRest, locator)
			let changed = false
			for (const note of selected ? [selected] : chordRest.notes) {
				const options = spellings(note.pitch).sort((a, b) => a - b)
				if (options.length < 2) continue
				const next = options[(options.indexOf(note.tpc) + 1) % options.length]
				if (next === note.tpc) continue
				this.writeNote(note.element, chordRest.staff, note.pitch, next)
				changed = true
			}
			return changed
		})
		return locator
	}

	/** Turns a chord into a rest of the same length; with a single note of a chord selected, removes just that. */
	remove(locator) {
		this.change(() => {
			const chordRest = this.resolve(locator)
			if (!chordRest || chordRest.rest) return false
			const notes = kids(chordRest.element, 'Note')
			if (locator.note >= 0 && notes.length > 1) { detach(notes[locator.note]); return true }
			this.toRest(chordRest.element)
		})
		return { ...locator, note: -1 }
	}

	toRest(element) {
		const rest = this.xml.createElement('Rest')
		for (const tag of ['visible', 'dots', 'durationType', 'staffMove', 'BeamMode']) {
			const e = kid(element, tag)
			if (e) appendAll(rest, e.cloneNode(true))
		}
		replace(element, rest)
		return rest
	}

	// ---- durations ----------------------------------------------------------------------------------------

	/** The chords, rests, gaps and tuplets of a voice with their start and length in the measure. */
	voiceItems(voiceElement, measureLength, elements = kids(voiceElement)) {
		const items = []
		let position = new Frac(0)
		const ratios = []
		for (const element of elements) {
			const item = { element, start: position, length: new Frac(0), tuplet: ratios.length > 0 }
			switch (element.tagName) {
			case 'location': item.length = Frac.parse(textOf(element, 'fractions')); break
			case 'Tuplet':
				ratios.push(new Frac(parseInt(textOf(element, 'normalNotes'), 10) || 2, parseInt(textOf(element, 'actualNotes'), 10) || 3))
				break
			case 'endTuplet': ratios.pop(); break
			case 'Chord': case 'Rest': {
				if (isGrace(element)) break
				if (textOf(element, 'durationType') === 'measure') {
					const duration = textOf(element, 'duration')
					item.length = duration ? Frac.parse(duration) : measureLength
				} else {
					item.length = Frac.duration(valueOf(element), parseInt(textOf(element, 'dots'), 10) || 0)
					for (const ratio of ratios) item.length = item.length.mul(ratio)
				}
				break
			}
			default:
			}
			position = position.add(item.length)
			items.push(item)
		}
		return items
	}

	measureLength(measure) {
		// While a change moves barlines, the model still has the old measures.
		if (this.lengths) return this.lengths[measure] || new Frac(1)
		return Frac.ticks(this.score.measures[measure].ticks, this.score.division)
	}

	restElement(value, dots) {
		const rest = this.xml.createElement('Rest')
		setDurationElements(rest, value, dots)
		return rest
	}

	/** Inserts rests for a gap after an element (in order). */
	insertRests(after, start, length, measureLength, inTuplet = false) {
		let reference = after
		if (!inTuplet && start.isZero() && length.cmp(measureLength) === 0) {
			const rest = create(this.xml, 'Rest', [['durationType', 'measure'], ['duration', measureLength.toString()]])
			insertAfter(reference, rest)
			return [rest]
		}
		const rests = restsFor(start, length).map(({ value, dots }) => this.restElement(value, dots))
		for (const rest of rests) { insertAfter(reference, rest); reference = rest }
		return rests
	}

	/** Replaces a measure rest by the longest single rest it allows and rests for what is left; returns the first. */
	splitMeasureRest(chordRest) {
		const element = chordRest.element
		const length = this.measureLength(chordRest.measureIndex)
		const whole = durationFor(length)
		const first = whole || restsFor(new Frac(0), length)[0]
		const rest = this.restElement(first.value, first.dots)
		replace(element, rest)
		if (!whole) this.insertRests(rest, Frac.duration(first.value, first.dots), length.sub(Frac.duration(first.value, first.dots)), length)
		return rest
	}

	/**
	 * Gives a chord or rest another length. Shorter: rests fill the gap. Longer: the following chords and rests
	 * of the voice make room; what is left of the last one becomes rests. Over a barline a note goes on tied in
	 * the next measures. Inside a tuplet the length changes within the tuplet.
	 */
	setDuration(locator, value, dots) {
		this.change(() => {
			const chordRest = this.resolve(locator)
			if (!chordRest) throw new EditError('Nichts ausgewählt')
			const element = chordRest.element
			const voiceElement = element.parentNode
			const measureLength = this.measureLength(chordRest.measureIndex)
			const newLength = Frac.duration(value, dots)
			const tuplet = this.tupletOf(element)
			const items = tuplet ? tuplet.items : this.voiceItems(voiceElement, measureLength)
			const space = tuplet ? tuplet.length : measureLength
			const { start, length: oldLength } = items.find(item => item.element === element)
			if (newLength.cmp(oldLength) === 0 && textOf(element, 'durationType') !== 'measure') return false
			const end = start.add(newLength)
			// The note now ends elsewhere, so it is no longer tied to the next one.
			for (const note of kids(element, 'Note')) for (const s of kids(note, 'Spanner')) if (s.getAttribute('type') === 'Tie' && kid(s, 'next')) detach(s)
			if (end.cmp(space) <= 0) {
				setDurationElements(element, value, dots)
				if (newLength.cmp(oldLength) < 0) this.insertRests(element, end, oldLength.sub(newLength), measureLength, !!tuplet)
				else this.makeRoom(items, start.add(oldLength), end, element, measureLength, !!tuplet)
				return true
			}
			if (tuplet) throw new EditError('Diese Länge passt nicht mehr in die Triole')
			// Over the barline: this measure to its end, then the start of the following ones.
			const cuts = [{ measure: chordRest.measureIndex, length: measureLength.sub(start) }]
			for (let left = end.sub(measureLength), m = chordRest.measureIndex + 1; !left.isZero(); m++) {
				if (m >= this.score.measures.length) throw new EditError('Danach kommt kein Takt mehr. Mit „+ Takt“ lässt sich einer anfügen.')
				const next = this.measureLength(m)
				const length = left.cmp(next) < 0 ? left : next
				cuts.push({ measure: m, length })
				left = left.sub(length)
			}
			this.makeRoom(items, start.add(oldLength), measureLength, element, measureLength, false)
			const values = cuts.map(cut => (chordRest.rest ? [] : notesFor(cut.length)))
			const parts = chordRest.rest ? [] : this.tieParts(element, values.flat())
			let used = 0
			cuts.forEach((cut, i) => {
				let own = parts.slice(used, used += values[i].length)
				if (i === 0) {
					if (chordRest.rest) {
						const rests = restsFor(start, cut.length)
						setDurationElements(element, rests[0].value, rests[0].dots)
						own = [element, ...rests.slice(1).map(r => this.restElement(r.value, r.dots))]
					}
					for (let k = 1; k < own.length; k++) insertAfter(own[k - 1], own[k])
					return
				}
				if (chordRest.rest) own = restsFor(new Frac(0), cut.length).map(r => this.restElement(r.value, r.dots))
				const voice = this.voiceElement(chordRest.staff, cut.measure, chordRest.voice, true)
				const length = this.measureLength(cut.measure)
				const nextItems = this.voiceItems(voice, length)
				const first = nextItems.find(item => ['Chord', 'Rest', 'location', 'Tuplet', 'BarLine'].includes(item.element.tagName))
				for (const e of own) voice.insertBefore(e, first ? first.element : null)
				const lastOwn = own[own.length - 1]
				const filled = nextItems.some(item => !item.length.isZero())
				if (filled) this.makeRoom(nextItems, new Frac(0), cut.length, lastOwn, length, false)
				else if (cut.length.cmp(length) < 0) this.insertRests(lastOwn, cut.length, length.sub(cut.length), length)
			})
			return true
		})
		return locator
	}

	/**
	 * Removes what starts from a position (covered) up to an end in a voice or tuplet, for the element that now
	 * lasts until there; what the last one lasted longer becomes rests behind that element.
	 */
	makeRoom(items, covered, end, element, measureLength, inTuplet) {
		const remove = []
		const from = covered
		for (let i = items.findIndex(item => item.element === element) + 1; i < items.length && covered.cmp(end) < 0; i++) {
			const item = items[i]
			const tag = item.element.tagName
			if (item.start.cmp(from) < 0) continue
			if (tag === 'Tuplet' || item.tuplet) {
				// A tuplet goes as a whole.
				const last = items.findIndex((other, k) => k > i && other.element.tagName === 'endTuplet' && !(items[k + 1] && items[k + 1].tuplet))
				const group = items.slice(i, last + 1)
				const length = group.reduce((sum, g) => sum.add(g.length), new Frac(0))
				if (last < 0 || covered.add(length).cmp(end) > 0) throw new EditError('Eine Triole steht im Weg')
				remove.push(...group.map(g => g.element))
				covered = covered.add(length)
				i = last
				continue
			}
			if (tag === 'Chord' && isGrace(item.element)) { remove.push(item.element); continue }
			if (tag === 'Chord' || tag === 'Rest' || tag === 'location') {
				remove.push(item.element)
				covered = covered.add(item.length)
			}
		}
		// Grace notes before the next remaining chord belong to the removed one only if nothing follows.
		for (const e of remove) {
			if (e.tagName === 'Chord' && isGrace(e)) {
				let next = e.nextSibling
				while (next && (next.nodeType !== ELEMENT_NODE || isGrace(next))) next = next.nextSibling
				if (next && !remove.includes(next)) continue
			}
			detach(e)
		}
		if (covered.cmp(end) > 0) this.insertRests(element, end, covered.sub(end), measureLength, inTuplet)
	}

	// ---- tuplets ------------------------------------------------------------------------------------------

	/**
	 * The innermost tuplet around a chord or rest: {start, end: its <Tuplet> and <endTuplet>, items: what is
	 * inside with written positions, length: the written length inside, sounding: how long it lasts}, or null.
	 */
	tupletOf(element) {
		let depth = 0, start = element.previousSibling
		for (; start; start = start.previousSibling) {
			if (start.nodeType !== ELEMENT_NODE) continue
			if (start.tagName === 'endTuplet') depth++
			else if (start.tagName === 'Tuplet' && depth-- === 0) break
		}
		if (!start) return null
		const inner = []
		depth = 0
		let end = start.nextSibling
		for (; end; end = end.nextSibling) {
			if (end.nodeType !== ELEMENT_NODE) continue
			if (end.tagName === 'Tuplet') depth++
			else if (end.tagName === 'endTuplet' && depth-- === 0) break
			inner.push(end)
		}
		const items = this.voiceItems(null, new Frac(1), inner)
		const length = items.reduce((sum, item) => sum.add(item.length), new Frac(0))
		const ratio = new Frac(parseInt(textOf(start, 'normalNotes'), 10) || 2, parseInt(textOf(start, 'actualNotes'), 10) || 3)
		return { start, end, items, length, sounding: length.mul(ratio) }
	}

	/**
	 * Makes a note or rest into a tuplet of the same total length: three in the time of two, for dotted lengths
	 * two in the time of three. The note becomes the first one, rests follow. In a tuplet: dissolves it, its
	 * first note or rest gets the whole length.
	 */
	toggleTuplet(locator) {
		let first = null
		this.change(() => {
			const chordRest = this.resolve(locator)
			if (!chordRest) throw new EditError('Nichts ausgewählt')
			let element = chordRest.element
			const tuplet = this.tupletOf(element)
			if (tuplet) {
				first = tuplet.items.map(i => i.element).find(e => (e.tagName === 'Chord' || e.tagName === 'Rest') && !isGrace(e))
				const values = durationFor(tuplet.sounding)
				if (!first || !values) throw new EditError('Diese Triole lässt sich nicht auflösen')
				for (const { element: e } of tuplet.items) {
					if (e === first) continue
					if (['Tuplet', 'endTuplet', 'location', 'Rest'].includes(e.tagName) || (e.tagName === 'Chord' && !(isGrace(e) && precedes(e, first)))) detach(e)
				}
				for (const note of kids(first, 'Note')) for (const s of kids(note, 'Spanner')) if (s.getAttribute('type') === 'Tie' && kid(s, 'next')) detach(s)
				setDurationElements(first, values.value, values.dots)
				detach(tuplet.start)
				detach(tuplet.end)
				return true
			}
			if (chordRest.measureRest) element = this.splitMeasureRest(chordRest)
			const value = valueOf(element), dots = parseInt(textOf(element, 'dots'), 10) || 0
			if (dots > 1) throw new EditError('Aus einer doppelt punktierten Note lässt sich keine Triole machen')
			const [actual, normal] = dots === 1 ? [2, 3] : [3, 2]
			const base = value === 0 ? 1 : value * 2
			const type = DURATION_TYPES.find(([, v]) => v === base)
			if (!type || base > 64) throw new EditError('Diese Note ist für eine Triole zu kurz')
			for (const note of kids(element, 'Note')) for (const s of kids(note, 'Spanner')) if (s.getAttribute('type') === 'Tie' && kid(s, 'next')) detach(s)
			const start = create(this.xml, 'Tuplet', [['normalNotes', normal], ['actualNotes', actual], ['baseNote', type[0]]])
			appendAll(start, create(this.xml, 'Number', [['style', 'tuplet'], ['text', actual]]))
			// Grace notes of the first note stand inside, directly before it.
			let before = element
			for (let e = element.previousSibling; e && (e.nodeType !== ELEMENT_NODE || (e.tagName === 'Chord' && isGrace(e))); e = e.previousSibling) if (e.nodeType === ELEMENT_NODE) before = e
			element.parentNode.insertBefore(start, before)
			setDurationElements(element, base, 0)
			let last = element
			for (let i = 1; i < actual; i++) { const rest = this.restElement(base, 0); insertAfter(last, rest); last = rest }
			insertAfter(last, this.xml.createElement('endTuplet'))
			first = element
			return true
		})
		return first ? this.locatorOfElement(locator, first) : locator
	}

	toggleDot(locator) {
		const chordRest = this.resolve(locator)
		if (!chordRest) return locator
		const value = chordRest.measureRest ? 1 : chordRest.value
		return this.setDuration(locator, value, chordRest.dots > 0 || value >= 128 ? 0 : 1)
	}

	// ---- ties ---------------------------------------------------------------------------------------------

	/** Ties the selected note (or all notes of the chord) to the same pitch in the next chord, or removes the ties. */
	toggleTie(locator) {
		this.change(() => {
			const chordRest = this.resolve(locator)
			if (!chordRest || chordRest.rest) throw new EditError('Bitte eine Note auswählen')
			const selected = this.noteOf(chordRest, locator)
			const notes = selected ? [selected] : chordRest.notes
			const tied = notes.filter(n => n.tieTo || kids(n.element, 'Spanner').some(s => s.getAttribute('type') === 'Tie' && kid(s, 'next')))
			if (tied.length > 0) {
				for (const note of tied) {
					for (const s of kids(note.element, 'Spanner')) if (s.getAttribute('type') === 'Tie' && kid(s, 'next')) detach(s)
				}
				return true
			}
			const next = this.neighbour(chordRest, 1)
			if (!next || next.rest || next.tick !== chordRest.tick + chordRest.duration) throw new EditError('Danach folgt keine Note, an die sich binden lässt')
			let any = false
			for (const note of notes) {
				const target = next.notes.find(n => n.pitch === note.pitch)
				if (!target) continue
				const start = this.xml.createElement('Spanner')
				start.setAttribute('type', 'Tie')
				appendAll(start, this.xml.createElement('Tie'), create(this.xml, 'next', [['location', null]]))
				const end = this.xml.createElement('Spanner')
				end.setAttribute('type', 'Tie')
				appendAll(end, create(this.xml, 'prev', [['location', null]]))
				note.element.insertBefore(start, note.element.firstChild)
				target.element.insertBefore(end, target.element.firstChild)
				this.newPairs.push({ start, end })
				any = true
			}
			if (!any) throw new EditError('Die folgende Note hat nicht dieselbe Tonhöhe')
		})
		return locator
	}

	// ---- lyrics -------------------------------------------------------------------------------------------

	/** The syllable of a verse (0 = first) under a chord as {element, text, open}, or null; open: the word goes on. */
	lyricOf(chordRest, verse) {
		const element = kids(chordRest.element, 'Lyrics').find(l => verseOf(l) === verse)
		if (!element) return null
		return { element, text: textOf(element, 'text'), open: ['begin', 'middle'].includes(textOf(element, 'syllabic')) }
	}

	/** Number of verses in use. */
	verseCount() {
		let count = 0
		for (const measure of this.score.measures) for (const staff of measure.staves) for (const cr of staff.chordRests) for (const l of cr.lyrics) count = Math.max(count, l.verse + 1)
		return count
	}

	/** What the input field shows for a syllable: "Wa-" when the word goes on, else "chet". */
	lyricInput(locator, verse) {
		const chordRest = this.resolve(locator)
		const lyric = chordRest && !chordRest.rest ? this.lyricOf(chordRest, verse) : null
		return lyric ? protectSyllable(lyric.text) + (lyric.open ? '-' : '') : ''
	}

	/**
	 * Writes text under the notes from the given chord on: a space goes on to the next note, a hyphen too but
	 * within the word ("Wa-chet auf"), "_" leaves a note without text. Empty input removes the syllable.
	 * Returns the locator of the last chord used.
	 */
	enterLyrics(locator, verse, input) {
		let last = null
		this.change(() => {
			let chordRest = this.resolve(locator)
			if (!chordRest || chordRest.rest) throw new EditError('Bitte eine Note auswählen')
			last = chordRest.element
			if (input === this.lyricInput(locator, verse)) return false
			const syllables = parseSyllables(input)
			if (syllables.length === 0) syllables.push({ text: '', open: false })
			const line = this.timeline(chordRest.staff, chordRest.voice).filter(c => !c.rest)
			const first = line.indexOf(chordRest)
			if (first + syllables.length > line.length) throw new EditError('Für so viele Silben sind nicht genug Noten da')
			syllables.forEach((syllable, i) => {
				chordRest = line[first + i]
				last = chordRest.element
				this.writeLyric(chordRest.element, verse, syllable)
			})
			// A syllable is the begin, middle or end of its word, depending on the one before it.
			const before = line.slice(0, first).reverse().map(c => this.lyricOf(c, verse)).find(Boolean)
			let open = !!before && before.open
			for (let i = first; i < line.length; i++) {
				const lyric = this.lyricOf(line[i], verse)
				if (!lyric) continue
				const syllabic = open ? (lyric.open ? 'middle' : 'end') : lyric.open ? 'begin' : ''
				if (syllabic !== textOf(lyric.element, 'syllabic') && !(syllabic === '' && textOf(lyric.element, 'syllabic') === 'single')) {
					if (syllabic) setChildText(lyric.element, 'syllabic', syllabic, ['ticks', 'ticks_f', 'text'])
					else removeChild(lyric.element, 'syllabic')
				}
				open = lyric.open
				if (i >= first + syllables.length) break
			}
		})
		return last ? this.locatorOfElement(locator, last) : locator
	}

	writeLyric(chord, verse, { text, open }) {
		let element = kids(chord, 'Lyrics').find(l => verseOf(l) === verse)
		if (!text) { if (element) detach(element); return }
		if (!element) {
			element = create(this.xml, 'Lyrics', verse > 0 ? [['no', verse], ['text', '']] : [['text', '']])
			const reference = kids(chord, 'Lyrics').find(l => verseOf(l) > verse)
				|| kids(chord).find(e => ['Spanner', 'Articulation', 'Ornament', 'StemDirection', 'Note'].includes(e.tagName))
			chord.insertBefore(element, reference || null)
		}
		if (textOf(element, 'text') !== text) setChildText(element, 'text', text)
		if (open) setChildText(element, 'syllabic', 'begin', ['ticks', 'ticks_f', 'text'])
		else removeChild(element, 'syllabic')
	}

	// ---- dynamics, articulation, slurs and hairpins -------------------------------------------------------

	dynamicElement(chordRest) {
		return this.elementsAt(chordRest.staff, chordRest.measureIndex, chordRest.voice, this.startOf(chordRest), e => e.tagName === 'Dynamic')[0] || null
	}

	dynamicAt(chordRest) {
		const element = this.dynamicElement(chordRest)
		return element ? textOf(element, 'subtype') : ''
	}

	/** Sets the dynamic (key of DYNAMICS) at a chord; the same one again or '' removes it. */
	setDynamic(locator, name) {
		this.change(() => {
			const chordRest = this.resolve(locator)
			if (!chordRest) throw new EditError('Nichts ausgewählt')
			const old = this.dynamicElement(chordRest)
			if (!old && !name) return false
			if (old && (!name || textOf(old, 'subtype') === name)) { this.removeAt(old); return true }
			if (old) {
				setChildText(old, 'subtype', name)
				setChildText(old, 'velocity', DYNAMICS[name])
				for (const tag of ['text', 'veloChange', 'veloChangeSpeed']) removeChild(old, tag)
			} else {
				const element = create(this.xml, 'Dynamic', [['subtype', name], ['velocity', DYNAMICS[name]]])
				this.insertAt(chordRest.staff, chordRest.measureIndex, chordRest.voice, this.startOf(chordRest), element)
			}
			return true
		})
		return locator
	}

	/** The element of a sign (key of ARTICULATIONS) at a chord or rest, or null. */
	articulationElement(chordRest, name) {
		const matches = e => textOf(e, 'subtype').replace(/(Above|Below)$/, '') === name
		if (name === 'fermata') {
			return this.elementsAt(chordRest.staff, chordRest.measureIndex, chordRest.voice, this.startOf(chordRest), e => e.tagName === 'Fermata')[0]
				|| kids(chordRest.element, 'Articulation').find(matches) || null
		}
		return kids(chordRest.element, 'Articulation').find(matches) || null
	}

	toggleArticulation(locator, name) {
		this.change(() => {
			const chordRest = this.resolve(locator)
			if (!chordRest) throw new EditError('Nichts ausgewählt')
			const old = this.articulationElement(chordRest, name)
			if (old) { if (old.tagName === 'Fermata') this.removeAt(old); else detach(old); return }
			if (name === 'fermata') {
				const element = create(this.xml, 'Fermata', [['subtype', 'fermataAbove']])
				this.insertAt(chordRest.staff, chordRest.measureIndex, chordRest.voice, this.startOf(chordRest), element)
				return
			}
			if (chordRest.rest) throw new EditError('Bitte eine Note auswählen')
			const element = create(this.xml, 'Articulation', [['subtype', name + 'Above']])
			chordRest.element.insertBefore(element, kids(chordRest.element).find(e => e.tagName === 'StemDirection' || e.tagName === 'Note') || null)
		})
		return locator
	}

	/** The slur (type 'Slur') or hairpin (type 'HairPin', subtype 0 = crescendo, 1 = diminuendo) that starts at a chord. */
	spannerStart(chordRest, type, subtype = 0) {
		const starts = e => e.tagName === 'Spanner' && e.getAttribute('type') === type && kid(e, 'next')
			&& (type !== 'HairPin' || (parseInt(textOf(kid(e, 'HairPin'), 'subtype'), 10) || 0) % 2 === subtype)
		if (type === 'Slur') return kids(chordRest.element, 'Spanner').find(starts) || null
		return this.elementsAt(chordRest.staff, chordRest.measureIndex, chordRest.voice, this.startOf(chordRest), starts)[0] || null
	}

	/** Removes a slur or hairpin that starts at the chord; its other end goes with it (see fixSpanners). */
	removeSpanner(locator, type, subtype = 0) {
		this.change(() => {
			const element = this.spannerStart(this.resolve(locator), type, subtype)
			if (!element) return false
			detach(element)
			return true
		})
		return locator
	}

	/** Draws a slur or hairpin from one chord to another of the same staff and voice (in either order). */
	addSpanner(from, to, type, subtype = 0) {
		this.change(() => {
			let first = this.resolve(from), last = this.resolve(to)
			if (!first || !last) throw new EditError('Nichts ausgewählt')
			if (first.staff !== last.staff || first.voice !== last.voice) throw new EditError('Anfang und Ende müssen in derselben Stimme liegen')
			if (last.tick < first.tick) [first, last] = [last, first]
			const body = this.xml.createElement(type)
			const start = this.xml.createElement('Spanner'), end = this.xml.createElement('Spanner')
			for (const e of [start, end]) e.setAttribute('type', type)
			appendAll(start, body, create(this.xml, 'next', [['location', null]]))
			appendAll(end, create(this.xml, 'prev', [['location', null]]))
			if (this.spannerStart(first, type, subtype)) throw new EditError('Dort beginnt schon ein Bogen dieser Art')
			if (type === 'Slur') {
				if (first === last) throw new EditError('Der Bogen braucht zwei verschiedene Noten')
				if (first.rest || last.rest) throw new EditError('Ein Bogen beginnt und endet an einer Note')
				for (const [chordRest, e] of [[first, start], [last, end]]) {
					chordRest.element.insertBefore(e, kids(chordRest.element).find(k => k.tagName === 'StemDirection' || k.tagName === 'Note') || null)
				}
			} else {
				appendAll(body, ...kids(create(this.xml, 'x', [['subtype', subtype]])))
				this.insertAt(first.staff, first.measureIndex, first.voice, this.startOf(first), start)
				// It ends with the last note: at the next position, in the next measure if there is one.
				const position = this.startOf(last).add(Frac.ticks(last.duration, this.score.division))
				const next = position.cmp(this.measureLength(last.measureIndex)) >= 0 && last.measureIndex + 1 < this.score.measures.length
				const voice = next && this.voiceChords(last.staff, last.measureIndex + 1, last.voice).length === 0 ? -1 : last.voice
				if (next && voice >= 0) this.insertAt(last.staff, last.measureIndex + 1, voice, new Frac(0), end)
				else this.insertAt(last.staff, last.measureIndex, last.voice, position, end)
			}
			this.newPairs.push({ start, end })
		})
		return from
	}

	// ---- measures -----------------------------------------------------------------------------------------

	staffElements() { return kids(kid(this.xml.documentElement, 'Score'), 'Staff') }

	/** Inserts an empty measure after a measure (with the same time signature). */
	insertMeasure(after) {
		this.change(() => {
			const model = this.score.measures[after]
			const last = after === this.score.measures.length - 1
			for (const staffElement of this.staffElements()) {
				const measureElement = kids(staffElement, 'Measure')[after]
				if (!measureElement) continue
				const measure = this.xml.createElement('Measure')
				const voice = this.xml.createElement('voice')
				appendAll(voice, create(this.xml, 'Rest', [['durationType', 'measure'], ['duration', `${model.timeN}/${model.timeD}`]]))
				appendAll(measure, voice)
				insertAfter(measureElement, measure)
				// A final barline moves to the new end.
				if (last) {
					const firstVoice = kid(measureElement, 'voice')
					const items = kids(firstVoice)
					const barline = items.length > 0 && items[items.length - 1].tagName === 'BarLine' ? items[items.length - 1] : null
					if (barline && textOf(barline, 'subtype') === 'end') appendAll(voice, barline)
				}
			}
		})
	}

	/** Deletes a measure in all staves; signatures and clefs at its start move to the next measure. */
	deleteMeasure(index) {
		if (this.score.measures.length < 2) throw new EditError('Der letzte Takt lässt sich nicht löschen')
		this.change(() => {
			const last = index === this.score.measures.length - 1
			for (const staffElement of this.staffElements()) {
				const measures = kids(staffElement, 'Measure')
				const measureElement = measures[index]
				if (!measureElement) continue
				const firstVoice = kid(measureElement, 'voice')
				if (!last && firstVoice) {
					const nextVoice = kid(measures[index + 1], 'voice')
					const moving = []
					for (const e of kids(firstVoice)) {
						if (e.tagName === 'Chord' || e.tagName === 'Rest' || e.tagName === 'location') break
						if ((e.tagName === 'TimeSig' || e.tagName === 'KeySig' || e.tagName === 'Clef') && !kid(nextVoice, e.tagName)) moving.push(e)
					}
					if (nextVoice) for (const e of moving.reverse()) nextVoice.insertBefore(e, nextVoice.firstChild)
				}
				if (last && index > 0 && firstVoice) {
					const items = kids(firstVoice)
					const barline = items.length > 0 && items[items.length - 1].tagName === 'BarLine' ? items[items.length - 1] : null
					const previousVoice = kid(measures[index - 1], 'voice')
					if (barline && previousVoice) appendAll(previousVoice, barline)
				}
				detach(measureElement)
			}
		})
	}

	/** The time signature in effect at a measure: {n, d, symbol} (symbol 1 = C, 2 = alla breve). */
	timeAt(measure) {
		let symbol = 0
		for (let m = 0; m <= measure; m++) if (this.score.measures[m].timeChange) symbol = this.score.measures[m].timeSymbol
		return { n: this.score.measures[measure].timeN, d: this.score.measures[measure].timeD, symbol }
	}

	/** The signature of a kind ('KeySig', 'TimeSig') at the start of a measure. */
	leadingSign(measureElement, tag) {
		for (const e of kids(kid(measureElement, 'voice'))) {
			if (e.tagName === 'Chord' || e.tagName === 'Rest' || e.tagName === 'location') return null
			if (e.tagName === tag) return e
		}
		return null
	}

	/** Puts a signature at the start of a measure in the order clef, key, time. */
	insertSign(measureElement, element) {
		let voice = kid(measureElement, 'voice')
		if (!voice) { voice = this.xml.createElement('voice'); measureElement.appendChild(voice) }
		let reference = voice.firstChild
		for (const tag of element.tagName === 'TimeSig' ? ['Clef', 'KeySig'] : ['Clef']) {
			const e = this.leadingSign(measureElement, tag)
			if (e) reference = e.nextSibling
		}
		voice.insertBefore(element, reference)
	}

	/**
	 * Sets the key (written, as shown in the given staff; -7 … 7) from a measure up to the next key change in all
	 * staves; transposing instruments get theirs. The notes keep their pitch.
	 */
	setKey(locator, written) {
		this.change(() => {
			const from = locator.measure
			const fold = key => (key > 7 ? key - 12 : key < -7 ? key + 12 : key)
			const concert = fold(written - this.transposition(locator.staff).fifths)
			let changed = false
			this.staffElements().forEach((staffElement, staff) => {
				const key = staff === locator.staff ? written : fold(concert + this.transposition(staff).fifths)
				if (this.keyAt(staff, from) === key) return
				changed = true
				const measures = kids(staffElement, 'Measure')
				const old = this.leadingSign(measures[from], 'KeySig')
				if (old) detach(old)
				if (key !== (from > 0 ? this.keyAt(staff, from - 1) : 0)) {
					// MuseScore 3 only stores the key as displayed there, MuseScore 4 also the one in concert pitch.
					const { transposed, concertPitch } = this.transposition(staff)
					const version3 = parseFloat(this.xml.documentElement.getAttribute('version')) < 4
					const children = version3 ? [['accidental', concertPitch ? concert : key]] : [['concertKey', concert]]
					if (!version3 && transposed && !concertPitch) children.push(['actualKey', key])
					this.insertSign(measures[from], create(this.xml, 'KeySig', children))
				}
				// Accidentals follow from pitch and key; only those set by hand (role 1) stay.
				for (let m = from; m < measures.length; m++) {
					if (m > from && this.score.measures[m].staves[staff].key !== null) break
					for (const accidental of Array.from(measures[m].getElementsByTagName('Accidental'))) if (textOf(accidental, 'role') !== '1') detach(accidental)
				}
			})
			return changed
		})
		return locator
	}

	/** Sets the time signature from a measure up to the next one and moves the barlines (see rebar). */
	setTime(locator, { n, d, symbol = 0 }) {
		let selected = null
		this.change(() => {
			if (!(n >= 1 && n <= 32 && [1, 2, 4, 8, 16, 32].includes(d))) throw new EditError('Diese Taktart ist nicht möglich')
			const from = locator.measure, old = this.timeAt(from), count = this.score.measures.length
			if (old.n === n && old.d === d && old.symbol === symbol) return false
			const chordRest = this.resolve(locator)
			selected = chordRest && chordRest.element
			let to = from + 1
			while (to < count && !this.score.measures[to].timeChange) to++
			const before = from > 0 ? this.timeAt(from - 1) : null
			const lengths = this.score.measures.map((_, m) => this.measureLength(m))
			const nominal = new Frac(n, d), oldNominal = new Frac(old.n, old.d)
			const staves = this.staffElements()
			for (const staffElement of staves) {
				const sign = this.leadingSign(kids(staffElement, 'Measure')[from], 'TimeSig')
				if (sign) detach(sign)
			}
			let region = lengths.slice(from, to)
			if (nominal.cmp(oldNominal) !== 0) {
				const starts = this.sectionStarts(from, to)
				// From the back, so the measures before keep their index.
				region = []
				for (let i = starts.length - 1; i >= 0; i--) {
					const end = i + 1 < starts.length ? starts[i + 1] : to
					const plan = this.planSection(lengths.slice(starts[i], end), nominal, oldNominal)
					for (const staffElement of staves) this.rebar(staffElement, starts[i], plan)
					region.unshift(...plan.lengths)
				}
				this.lengths = [...lengths.slice(0, from), ...region, ...lengths.slice(to)]
			}
			if (!before || before.n !== n || before.d !== d || before.symbol !== symbol) {
				for (const staffElement of staves) {
					const children = [['sigN', n], ['sigD', d]]
					if (symbol) children.unshift(['subtype', symbol])
					this.insertSign(kids(staffElement, 'Measure')[from], create(this.xml, 'TimeSig', children))
				}
			}
			return true
		})
		return selected ? this.locatorOfElement(locator, selected) : locator
	}

	/** The measures of from … to-1 whose start must stay a barline: repeats, voltas, jumps, key changes, frames, double bars. */
	sectionStarts(from, to) {
		const starts = new Set([from])
		const add = m => { if (m > from && m < to) starts.add(m) }
		const atStart = ['segno', 'varsegno', 'coda', 'varcoda', 'codetta']
		for (const staffElement of this.staffElements()) {
			let m = -1
			for (const element of kids(staffElement)) {
				if (element.tagName !== 'Measure') { if (/Box$/.test(element.tagName)) add(m + 1); continue }
				m++
				if (m < from || m >= to) continue
				for (const e of kids(element)) {
					if (e.tagName === 'startRepeat') add(m)
					if (e.tagName === 'endRepeat' || e.tagName === 'Jump') add(m + 1)
					if (e.tagName === 'Marker') add(atStart.includes(textOf(e, 'label')) ? m : m + 1)
					if (e.tagName === 'LayoutBreak' && textOf(e, 'subtype') === 'section') add(m + 1)
				}
				for (const voice of kids(element, 'voice')) {
					let started = false
					for (const e of kids(voice)) {
						if (e.tagName === 'Chord' || e.tagName === 'Rest' || e.tagName === 'location') started = true
						if (e.tagName === 'MeasureRepeat') throw new EditError(`In Takt ${this.score.measures[m].number} steht ein Wiederholungstakt; damit lässt sich die Taktart nicht ändern`)
						if (e.tagName === 'KeySig' || (e.tagName === 'Spanner' && e.getAttribute('type') === 'Volta')) add(started ? m + 1 : m)
						if (e.tagName === 'BarLine' && started && !['', 'normal'].includes(textOf(e, 'subtype'))) add(m + 1)
					}
				}
			}
		}
		return [...starts].sort((a, b) => a - b)
	}

	/** New measure lengths for a section: a pickup stays one, an incomplete last measure is filled with rests unless it was one. */
	planSection(old, nominal, oldNominal) {
		const total = old.reduce((a, b) => a.add(b), new Frac(0))
		const lengths = []
		let left = total
		if (old[0].cmp(oldNominal) < 0) {
			let pickup = old[0]
			while (pickup.cmp(nominal) >= 0) pickup = pickup.sub(nominal)
			if (!pickup.isZero()) { lengths.push(pickup); left = left.sub(pickup) }
		}
		while (left.cmp(nominal) >= 0) { lengths.push(nominal); left = left.sub(nominal) }
		let filled = new Frac(0)
		if (!left.isZero()) {
			const complete = old[old.length - 1].cmp(oldNominal) >= 0
			lengths.push(complete ? nominal : left)
			if (complete) filled = nominal.sub(left)
		}
		return { old, lengths, nominal, total, filled }
	}

	/** Cuts the measures of a section in one staff anew. */
	rebar(staffElement, first, { old, lengths, nominal, total, filled }) {
		const oldMeasures = kids(staffElement, 'Measure').slice(first, first + old.length)
		const starts = []
		let position = new Frac(0)
		for (const length of lengths) { starts.push(position); position = position.add(length) }
		const measureAt = p => { let i = starts.length - 1; while (i > 0 && starts[i].cmp(p) > 0) i--; return i }
		const measures = lengths.map(length => {
			const e = this.xml.createElement('Measure')
			if (length.cmp(nominal) !== 0) e.setAttribute('len', length.toString())
			return e
		})
		const voices = [], trailing = []
		let offset = new Frac(0)
		oldMeasures.forEach((measure, m) => {
			const end = offset.add(old[m])
			const startIn = measureAt(offset)
			for (const e of kids(measure)) {
				const tag = e.tagName
				if (tag === 'voice') continue
				let target = startIn
				if (tag === 'endRepeat' || tag === 'Jump' || (tag === 'Marker' && !['segno', 'varsegno', 'coda', 'varcoda', 'codetta'].includes(textOf(e, 'label')))) target = lengths.length - 1
				else if (tag === 'LayoutBreak') target = m === oldMeasures.length - 1 ? lengths.length - 1 : measureAt(end.sub(new Frac(1, 1024)))
				else if (tag === 'irregular') {
					target = m === 0 ? 0 : lengths.length - 1
					if ((m > 0 && m < oldMeasures.length - 1) || lengths[target].cmp(nominal) === 0) continue
				} else if (tag === 'noOffset' && m > 0) continue
				const same = kids(measures[target], tag)
				if (tag === 'Marker' || !same.length || (tag === 'LayoutBreak' && !same.some(s => textOf(s, 'subtype') === textOf(e, 'subtype')))) appendAll(measures[target], e)
			}
			kids(measure, 'voice').forEach((voiceElement, v) => {
				const voice = voices[v] || (voices[v] = { pieces: [], signs: [] })
				this.collectVoice(voiceElement, old[m], offset, m === oldMeasures.length - 1, voice, v === 0 ? trailing : null)
			})
			offset = end
		})
		if (!voices[0]) voices[0] = { pieces: [], signs: [] }
		if (!filled.isZero()) voices[0].pieces.push({ rest: true, start: total, length: filled })
		const reference = oldMeasures[0]
		for (const measure of measures) staffElement.insertBefore(measure, reference)
		for (let v = 0; v < voices.length; v++) this.writeVoice(measures, starts, lengths, v, voices[v] || { pieces: [], signs: [] })
		if (trailing.length) appendAll(kid(measures[measures.length - 1], 'voice'), ...trailing)
		oldMeasures.forEach(detach)
	}

	/** Takes a voice apart into notes, rests and tuplets (pieces) and what stands between them (signs), with section positions. */
	collectVoice(voiceElement, measureLength, offset, last, voice, trailing) {
		const items = this.voiceItems(voiceElement, measureLength)
		const lastTimed = items.reduce((a, item, i) => (item.length.isZero() || (item.element.tagName === 'location' && item.length.n < 0) ? a : i), -1)
		let graces = [], depth = 0, block = null
		items.forEach(({ element, start, length }, i) => {
			const tag = element.tagName, at = offset.add(start)
			// Beams set by hand belong to the old beats; only "no beam" still means something.
			if (textOf(element, 'BeamMode') && textOf(element, 'BeamMode') !== 'no') removeChild(element, 'BeamMode')
			if (tag === 'Tuplet' && depth++ === 0) {
				block = { tuplet: true, start: at, length: new Frac(0), elements: [...graces] }
				graces = []
				voice.pieces.push(block)
			}
			if (block) {
				block.elements.push(element)
				block.length = block.length.add(length)
				if (tag === 'endTuplet' && --depth === 0) block = null
				return
			}
			if (tag === 'location' || tag === 'Beam') return
			if (tag === 'Chord' && isGrace(element)) { graces.push(element); return }
			if (tag === 'Rest') { voice.pieces.push({ rest: true, element, start: at, length }); return }
			if (tag === 'Chord') { voice.pieces.push({ start: at, length, element, graces }); graces = []; return }
			if (tag === 'BarLine') { if (last && trailing) trailing.push(element); return }
			voice.signs.push({ element, at, after: i > lastTimed })
		})
	}

	/** Writes the pieces of a voice into the new measures, splitting notes at the barlines with ties. */
	writeVoice(measures, starts, lengths, v, { pieces, signs }) {
		const content = lengths.map(() => [])
		for (const piece of pieces) {
			let index = starts.length - 1
			while (index > 0 && starts[index].cmp(piece.start) > 0) index--
			const end = piece.start.add(piece.length)
			const cuts = []
			for (let from = piece.start; from.cmp(end) < 0; index++) {
				const barline = starts[index].add(lengths[index])
				const to = barline.cmp(end) < 0 ? barline : end
				cuts.push({ index, start: from.sub(starts[index]), length: to.sub(from) })
				from = to
			}
			if (piece.tuplet) {
				if (cuts.length > 1) throw new EditError('Eine Triole läge über einem neuen Taktstrich; so lässt sich die Taktart nicht ändern')
				content[cuts[0].index].push({ ...cuts[0], elements: piece.elements })
			} else if (piece.rest) {
				const whole = cuts.length === 1 && piece.element && textOf(piece.element, 'durationType') !== 'measure'
				for (const cut of cuts) content[cut.index].push({ ...cut, rest: true, elements: whole ? [piece.element] : null })
			} else {
				const parts = []
				if (cuts.length === 1) parts.push(piece.element)
				else {
					for (const cut of cuts) cut.values = notesFor(cut.length)
					parts.push(...this.tieParts(piece.element, cuts.flatMap(cut => cut.values)))
				}
				let used = 0
				cuts.forEach((cut, i) => {
					const elements = cut.values ? parts.slice(used, used += cut.values.length) : parts
					content[cut.index].push({ ...cut, elements: i === 0 ? [...piece.graces, ...elements] : elements })
				})
			}
		}
		measures.forEach((measure, m) => {
			const list = content[m].sort((a, b) => a.start.cmp(b.start))
			if (v > 0 && list.length === 0) return
			const voice = this.xml.createElement('voice')
			while (kids(measure, 'voice').length < v) measure.appendChild(this.xml.createElement('voice'))
			measure.appendChild(voice)
			const covered = list.reduce((sum, p) => sum.add(p.length), new Frac(0))
			if (list.every(p => p.rest) && (covered.cmp(lengths[m]) === 0 || (v === 0 && list.length === 0))) {
				voice.appendChild(create(this.xml, 'Rest', [['durationType', 'measure'], ['duration', lengths[m].toString()]]))
				return
			}
			let position = new Frac(0)
			for (const piece of list) {
				if (piece.start.cmp(position) !== 0) voice.appendChild(create(this.xml, 'location', [['fractions', piece.start.sub(position).toString()]]))
				appendAll(voice, ...(piece.elements || restsFor(piece.start, piece.length).map(r => this.restElement(r.value, r.dots))))
				position = piece.start.add(piece.length)
			}
		})
		for (const { element, at, after } of signs) {
			let index = starts.length - 1
			while (index > 0 && starts[index].cmp(at) > 0) index--
			// What stood at the end of a measure (e.g. a new clef) stays there if the barline does.
			if (after && index > 0 && starts[index].cmp(at) === 0) index--
			const voices = kids(measures[index], 'voice')
			while (voices.length <= v) voices.push(measures[index].appendChild(this.xml.createElement('voice')))
			this.insertIntoVoice(voices[v], at.sub(starts[index]), element, lengths[index])
		}
	}

	/** Makes a chord into several tied ones with the given note values; returns them (the first is the given one). */
	tieParts(chord, values) {
		const parts = [chord]
		setDurationElements(chord, values[0].value, values[0].dots)
		for (const { value, dots } of values.slice(1)) {
			const part = this.xml.createElement('Chord')
			setDurationElements(part, value, dots)
			const stem = kid(chord, 'StemDirection')
			if (stem) appendAll(part, stem.cloneNode(true))
			for (const note of kids(chord, 'Note')) {
				const copy = this.xml.createElement('Note')
				for (const e of kids(note)) if (['pitch', 'tpc', 'tpc2', 'head', 'headType', 'headGroup', 'small', 'tuning', 'visible'].includes(e.tagName)) appendAll(copy, e.cloneNode(true))
				appendAll(part, copy)
			}
			parts.push(part)
		}
		const last = parts[parts.length - 1]
		const front = (note, e) => note.insertBefore(e, note.firstChild)
		if (parts.length > 1) {
			// A tie onwards and the end of a slur belong to the last part.
			kids(chord, 'Note').forEach((note, n) => {
				for (const s of kids(note, 'Spanner')) if (s.getAttribute('type') === 'Tie' && kid(s, 'next')) front(kids(last, 'Note')[n], s)
			})
			for (const s of kids(chord, 'Spanner')) if (s.getAttribute('type') === 'Slur' && kid(s, 'prev')) last.insertBefore(s, kid(last, 'StemDirection') || kid(last, 'Note'))
		}
		for (let i = 0; i + 1 < parts.length; i++) {
			const to = kids(parts[i + 1], 'Note')
			kids(parts[i], 'Note').forEach((note, n) => {
				const start = this.xml.createElement('Spanner'), end = this.xml.createElement('Spanner')
				for (const e of [start, end]) e.setAttribute('type', 'Tie')
				appendAll(start, this.xml.createElement('Tie'), create(this.xml, 'next', [['location', null]]))
				appendAll(end, create(this.xml, 'prev', [['location', null]]))
				front(note, start)
				front(to[n], end)
				this.newPairs.push({ start, end })
			})
		}
		return parts
	}

	// ---- title and other information ----------------------------------------------------------------------

	/** Title, subtitle, composer and lyricist as shown above the score, arranger and copyright as stored in the file. */
	info() {
		const { title, subtitle, composer, lyricist } = this.score
		return { title, subtitle, composer, lyricist, arranger: this.metaTag('arranger'), copyright: this.metaTag('copyright') }
	}

	metaTag(name) {
		const tag = kids(kid(this.xml.documentElement, 'Score'), 'metaTag').find(t => t.getAttribute('name') === name)
		return tag ? (tag.textContent || '').trim() : ''
	}

	setMetaTag(name, value) {
		const scoreElement = kid(this.xml.documentElement, 'Score')
		const tags = kids(scoreElement, 'metaTag')
		let tag = tags.find(t => t.getAttribute('name') === name)
		if (!tag) {
			if (!value) return
			tag = this.xml.createElement('metaTag')
			tag.setAttribute('name', name)
			if (tags.length) insertAfter(tags[tags.length - 1], tag)
			else scoreElement.insertBefore(tag, ['Order', 'Part', 'Staff'].map(t => kid(scoreElement, t)).find(Boolean) || null)
		}
		tag.textContent = value
	}

	/** Changes the given fields of info(): in the title frame (creating it if needed) and in the metadata. */
	setInfo(values) {
		const old = this.info()
		const changed = Object.keys(values).filter(key => values[key] !== old[key])
		if (changed.length === 0) return
		this.change(() => {
			for (const key of changed) {
				this.setMetaTag({ title: 'workTitle' }[key] || key, values[key].replace(/\s*\n\s*/g, ' '))
				if (key !== 'arranger' && key !== 'copyright') this.setFrameText(key, values[key])
			}
		})
	}

	setFrameText(style, value) {
		const firstStaff = this.staffElements()[0]
		const frames = []
		for (const e of kids(firstStaff)) {
			if (e.tagName === 'Measure') break
			if (e.tagName === 'VBox') frames.push(e)
		}
		const styleOf = t => { const s = textOf(t, 'style').toLowerCase(); return s === 'poet' ? 'lyricist' : s }
		const texts = frames.flatMap(f => kids(f, 'Text'))
		let text = texts.find(t => styleOf(t) === style)
		if (!value) { texts.filter(t => styleOf(t) === style).forEach(detach); return }
		if (!text) {
			let frame = frames[0]
			if (!frame) {
				frame = create(this.xml, 'VBox', [['height', 10]])
				firstStaff.insertBefore(frame, kid(firstStaff, 'Measure'))
			}
			text = create(this.xml, 'Text', [['style', style], ['text', '']])
			if (style === 'title') frame.insertBefore(text, kid(frame, 'Text'))
			else frame.appendChild(text)
		}
		this.writeText(text, value)
	}

	/** Sets the <text> of an element; a font size or style that applies to all of the old text stays. */
	writeText(element, value) {
		let target = kid(element, 'text')
		if (!target) { target = this.xml.createElement('text'); element.appendChild(target) }
		const keep = []
		for (;;) {
			const nodes = []
			for (let n = target.firstChild; n; n = n.nextSibling) if (n.nodeType === ELEMENT_NODE || (n.nodeValue || '') !== '') nodes.push(n)
			keep.length = 0
			while (nodes.length && nodes[0].nodeType === ELEMENT_NODE && nodes[0].tagName === 'font' && !nodes[0].textContent) keep.push(nodes.shift())
			if (nodes.length === 1 && nodes[0].nodeType === ELEMENT_NODE && ['b', 'i', 'u'].includes(nodes[0].tagName) && nodes[0].textContent) target = nodes[0]
			else break
		}
		while (target.firstChild) target.removeChild(target.firstChild)
		appendAll(target, ...keep, this.xml.createTextNode(value))
	}

	// ---- texts and signs at a position --------------------------------------------------------------------

	voiceElement(staff, measure, voice, make = false) {
		const measureElement = kids(this.staffElements()[staff], 'Measure')[measure]
		if (!measureElement) return null
		const voices = kids(measureElement, 'voice')
		while (make && voices.length <= voice) {
			const e = this.xml.createElement('voice')
			measureElement.appendChild(e)
			voices.push(e)
		}
		return voices[voice] || null
	}

	/** Where a chord or rest starts in its measure. */
	startOf(chordRest) {
		return Frac.ticks(chordRest.tick - this.score.measures[chordRest.measureIndex].tick, this.score.division)
	}

	/** Elements of a voice other than chords and rests that stand at a position (for which test is true). */
	elementsAt(staff, measure, voice, start, test) {
		const voiceElement = this.voiceElement(staff, measure, voice)
		if (!voiceElement) return []
		return this.voiceItems(voiceElement, this.measureLength(measure))
			.filter(i => !['Chord', 'Rest', 'location'].includes(i.element.tagName) && i.start.cmp(start) === 0 && test(i.element)).map(i => i.element)
	}

	/** Puts an element at a position of a voice, between the notes if needed (then with <location> around it). */
	insertAt(staff, measure, voice, start, element) {
		this.insertIntoVoice(this.voiceElement(staff, measure, voice, true), start, element, this.measureLength(measure))
	}

	insertIntoVoice(voiceElement, start, element, measureLength) {
		const items = this.voiceItems(voiceElement, measureLength)
		const timed = i => ['Chord', 'Rest', 'location'].includes(i.element.tagName)
		// Before the chord starting there (and its grace notes and tuplet), else after the last one ending there.
		let next = items.findIndex(i => i.start.cmp(start) === 0 && timed(i))
		if (next >= 0) {
			while (next > 0 && items[next - 1].element.tagName === 'Tuplet' && items[next - 1].start.cmp(start) === 0) next--
			voiceElement.insertBefore(element, items[next].element)
			return
		}
		const location = length => create(this.xml, 'location', [['fractions', length.toString()]])
		const inside = items.find(i => timed(i) && i.start.cmp(start) < 0 && i.start.add(i.length).cmp(start) > 0)
		if (inside) {
			const back = inside.start.add(inside.length).sub(start)
			insertAfter(inside.element, location(back))
			insertAfter(inside.element, element)
			insertAfter(inside.element, location(new Frac(0).sub(back)))
			return
		}
		const ended = items.filter(timed).pop()
		const end = ended ? ended.start.add(ended.length) : new Frac(0)
		const barline = items.find(i => i.element.tagName === 'BarLine')
		if (end.cmp(start) < 0) voiceElement.insertBefore(location(start.sub(end)), barline ? barline.element : null)
		voiceElement.insertBefore(element, barline ? barline.element : null)
	}

	/** Removes an element from its voice; <location> steps left around it cancel each other out. */
	removeAt(element) {
		const step = node => {
			while (node && node.nodeType !== ELEMENT_NODE) node = node.nextSibling
			return node && node.tagName === 'location' ? node : null
		}
		let before = element.previousSibling
		while (before && before.nodeType !== ELEMENT_NODE) before = before.previousSibling
		const after = step(element.nextSibling)
		detach(element)
		if (before && before.tagName === 'location' && after
			&& Frac.parse(textOf(before, 'fractions')).add(Frac.parse(textOf(after, 'fractions'))).isZero()) { detach(before); detach(after) }
	}

	/** Staff text above and below the notes and the rehearsal mark at a chord: {above, below, mark}. */
	textsAt(locator) {
		const chordRest = this.resolve(locator)
		if (!chordRest) return { above: '', below: '', mark: '' }
		const found = this.textElements(chordRest)
		const value = e => e ? plainText(kid(e, 'text')) : ''
		return { above: value(found.above), below: value(found.below), mark: value(found.mark) }
	}

	textElements(chordRest) {
		const start = this.startOf(chordRest)
		const own = this.elementsAt(chordRest.staff, chordRest.measureIndex, chordRest.voice, start, e => e.tagName === 'StaffText')
		const below = e => textOf(e, 'placement') === 'below'
		return {
			start,
			above: own.find(e => !below(e)) || null,
			below: own.find(below) || null,
			mark: this.elementsAt(0, chordRest.measureIndex, 0, start, e => e.tagName === 'RehearsalMark')[0] || null,
		}
	}

	setTexts(locator, values) {
		const old = this.textsAt(locator)
		const changed = ['above', 'below', 'mark'].filter(key => values[key] !== undefined && values[key] !== old[key])
		if (changed.length) this.change(() => {
			const chordRest = this.resolve(locator)
			const found = this.textElements(chordRest)
			for (const key of changed) {
				let e = found[key]
				if (!values[key]) { this.removeAt(e); continue }
				if (!e) {
					e = create(this.xml, key === 'mark' ? 'RehearsalMark' : 'StaffText', key === 'below' ? [['placement', 'below'], ['text', '']] : [['text', '']])
					// Rehearsal marks belong to the whole system: they stand in the first staff.
					if (key === 'mark') this.insertAt(0, chordRest.measureIndex, 0, found.start, e)
					else this.insertAt(chordRest.staff, chordRest.measureIndex, chordRest.voice, found.start, e)
				}
				this.writeText(e, values[key])
			}
		})
		return locator
	}

	/** The tempo marking at a chord as {text, unit, bpm} (unit: key of TEMPO_UNITS or '' for text only), or null. */
	tempoAt(locator) {
		const chordRest = this.resolve(locator)
		const element = chordRest && this.tempoElement(chordRest)
		if (!element) return null
		const value = kid(element, 'text')
		let words = '', unit = '', dots = '', rest = ''
		const walk = node => {
			for (let c = node.firstChild; c; c = c.nextSibling) {
				if (c.nodeType === ELEMENT_NODE && c.tagName === 'sym') {
					const name = c.textContent.trim()
					if (name.startsWith('metNote')) unit = unit || name
					else if (name === 'metAugmentationDot' && !rest) dots = '.'
				} else if (c.nodeType === ELEMENT_NODE) walk(c)
				else if (unit) rest += c.nodeValue
				else words += c.nodeValue
			}
		}
		if (value) walk(value)
		const key = Object.keys(TEMPO_UNITS).find(k => TEMPO_UNITS[k].symbol === unit && TEMPO_UNITS[k].dotted === !!dots) || ''
		const number = rest.match(/=\s*(\d+(?:[.,]\d+)?)/)
		const known = key && number
		return { text: (known ? words.replace(/\s*\($/, '') : plainText(value)).trim(), unit: known ? key : '', bpm: known ? parseFloat(number[1].replace(',', '.')) : 0 }
	}

	tempoElement(chordRest) {
		return this.elementsAt(0, chordRest.measureIndex, 0, this.startOf(chordRest), e => e.tagName === 'Tempo')[0] || null
	}

	/** Sets the tempo from a chord on for all staves; null removes the marking. */
	setTempo(locator, tempo) {
		const same = JSON.stringify(this.tempoAt(locator)) === JSON.stringify(tempo)
		if (!same) this.change(() => {
			const chordRest = this.resolve(locator)
			let element = this.tempoElement(chordRest)
			if (!tempo) { this.removeAt(element); return }
			if (tempo.unit && !(tempo.bpm >= 5 && tempo.bpm <= 999)) throw new EditError('Das Tempo muss zwischen 5 und 999 liegen')
			if (!element) {
				element = create(this.xml, 'Tempo', [['tempo', ''], ['followText', 1], ['text', '']])
				this.insertAt(0, chordRest.measureIndex, 0, this.startOf(chordRest), element)
				// Words alone keep the tempo played so far (stored as quarter notes per second).
				let current = 120
				for (const [tick, bpm] of [...this.score.tempos].sort((a, b) => a[0] - b[0])) if (tick <= chordRest.tick) current = bpm
				setChildText(element, 'tempo', Number((current / 60).toFixed(6)))
			}
			const value = setChildText(element, 'text', '')
			if (!tempo.unit) { value.textContent = tempo.text; removeChild(element, 'followText'); return }
			const unit = TEMPO_UNITS[tempo.unit]
			const sym = name => { const e = this.xml.createElement('sym'); e.textContent = name; return e }
			if (tempo.text) appendAll(value, this.xml.createTextNode(tempo.text + ' '))
			appendAll(value, sym(unit.symbol))
			if (unit.dotted) appendAll(value, sym('metAugmentationDot'))
			appendAll(value, this.xml.createTextNode(' = ' + String(tempo.bpm)))
			setChildText(element, 'followText', 1, ['text'])
			setChildText(element, 'tempo', Number((tempo.bpm * unit.quarters / 60).toFixed(6)), ['followText', 'text'])
		})
		return locator
	}

	// ---- spanner ends -------------------------------------------------------------------------------------

	/** Positions of all elements in the staves: element -> {staff, measure, voice, start}. */
	positions() {
		const result = new Map()
		this.staffElements().forEach((staffElement, staffIndex) => {
			const staff = parseInt(staffElement.getAttribute('id'), 10) - 1
			kids(staffElement, 'Measure').forEach((measureElement, measure) => {
				const length = this.lengths || measure < this.score.measures.length ? this.measureLength(measure) : new Frac(1)
				kids(measureElement, 'voice').forEach((voiceElement, voice) => {
					for (const item of this.voiceItems(voiceElement, length)) {
						const position = { staff: isNaN(staff) ? staffIndex : staff, measure, voice, start: item.start }
						result.set(item.element, position)
						if (item.element.tagName !== 'Chord' && item.element.tagName !== 'Rest') continue
						for (const inner of kids(item.element)) {
							result.set(inner, position)
							if (inner.tagName === 'Note') for (const s of kids(inner, 'Spanner')) result.set(s, position)
						}
					}
				})
			})
		})
		return result
	}

	/** Pairs the two ends of every tie, slur, hairpin … by their relative locations. */
	pairSpanners() {
		const positions = this.positions()
		const starts = [], ends = new Map()
		for (const [element, position] of positions) {
			if (element.tagName !== 'Spanner') continue
			const type = element.getAttribute('type') || ''
			const next = kid(element, 'next'), previous = kid(element, 'prev')
			if (next) {
				const location = readLocation(kid(next, 'location'))
				starts.push({
					element, type, note: noteOwner(element),
					key: [type, position.staff + location.staves, position.measure + location.measures,
						position.voice + location.voices, position.start.add(location.fractions).toString()].join('|'),
				})
			} else if (previous) {
				const key = [type, position.staff, position.measure, position.voice, position.start.toString()].join('|')
				if (!ends.has(key)) ends.set(key, [])
				ends.get(key).push({ element, note: noteOwner(element), used: false })
			}
		}
		const pairs = []
		for (const start of starts) {
			const candidates = (ends.get(start.key) || []).filter(e => !e.used)
			if (candidates.length === 0) continue
			let end = candidates[0]
			if (start.note) {
				const pitch = textOf(start.note, 'pitch')
				end = candidates.find(e => e.note && textOf(e.note, 'pitch') === pitch) || end
			}
			end.used = true
			pairs.push({ start: start.element, end: end.element })
		}
		return pairs
	}

	/** Writes the distances of paired ends anew; removes an end whose partner is gone. */
	fixSpanners(pairs) {
		const positions = this.positions()
		for (const { start, end } of pairs) {
			const startAlive = isConnected(start) && positions.has(start), endAlive = isConnected(end) && positions.has(end)
			if (!startAlive || !endAlive) {
				if (startAlive) detach(start)
				if (endAlive) detach(end)
				continue
			}
			const a = positions.get(start), b = positions.get(end)
			const measures = b.measure - a.measure, fractions = b.start.sub(a.start)
			if (measures < 0 || (measures === 0 && fractions.cmp(new Frac(0)) < 0)) { detach(start); detach(end); continue }
			writeLocation(kid(kid(start, 'next'), 'location'), measures, fractions)
			writeLocation(kid(kid(end, 'prev'), 'location'), -measures, new Frac(0).sub(fractions))
		}
	}
}

const plainText = element => (element ? element.textContent || '' : '').replace(/\u00a0/g, ' ').trim()

const verseOf = lyrics => parseInt(textOf(lyrics, 'no'), 10) || 0

// Spaces and hyphens inside a syllable ("1. Auf", "o-") appear as their non-breaking forms, so they do not separate.
const protectSyllable = text => text.replace(/ /g, '\u00a0').replace(/-/g, '\u2011')
const plainSyllable = text => text.replace(/\u00a0/g, ' ').replace(/\u2011/g, '-').trim()

/** Splits "Wa-chet auf" into syllables {text, open}. */
export function parseSyllables(input) {
	const result = []
	for (const word of input.split(/[ \t\r\n]+/).filter(Boolean)) {
		const parts = word.split('-')
		parts.forEach((part, i) => {
			const last = i === parts.length - 1
			if (!part) return // "Wa-" or "--"
			result.push({ text: part === '_' ? '' : plainSyllable(part), open: !last })
		})
	}
	return result
}

/** Whether a sibling stands before another one. */
function precedes(element, other) {
	for (let e = element.nextSibling; e; e = e.nextSibling) if (e === other) return true
	return false
}

function noteOwner(spanner) {
	const parent = spanner.parentNode
	return parent && parent.tagName === 'Note' ? parent : null
}

function readLocation(location) {
	const number = tag => parseInt(textOf(location, tag), 10) || 0
	return { staves: number('staves'), voices: number('voices'), measures: number('measures'), fractions: Frac.parse(textOf(location, 'fractions')) }
}

function writeLocation(location, measures, fractions) {
	if (!location) return
	const set = (tag, value, before) => {
		if (value) setChildText(location, tag, value, before)
		else removeChild(location, tag)
	}
	set('measures', measures === 0 ? '' : String(measures), ['fractions', 'grace', 'notes'])
	set('fractions', fractions.isZero() ? '' : fractions.toString(), ['grace', 'notes'])
}

// ---- spelling -----------------------------------------------------------------------------------------------

const tpcAlter = tpc => Math.floor((tpc - 13) / 7)
const tpcStep = tpc => TPC_STEPS[floorMod(tpc - 13, 7)]
/** Note steps from C-1 (C4 = 35). */
const diatonic = (pitch, tpc) => Math.floor((pitch - tpcAlter(tpc)) / 12) * 7 + tpcStep(tpc)

/** The spellings (tpc, without double accidentals) of a pitch. */
export function spellings(pitch) {
	const pc = floorMod(pitch, 12)
	const result = []
	for (let tpc = 6; tpc <= 26; tpc++) if (floorMod(STEP_PC[tpcStep(tpc)] + tpcAlter(tpc), 12) === pc) result.push(tpc)
	return result
}

/** Spelling of a pitch reached by moving up or down: the key's own note if there is one, else ♯ upwards and ♭ downwards. */
export function spell(pitch, key, upwards) {
	const options = spellings(pitch)
	const keyAlter = step => {
		for (let i = 0; i < Math.min(7, Math.abs(key)); i++) if ((key > 0 ? SHARP_STEPS[i] : FLAT_STEPS[i]) === step) return key > 0 ? 1 : -1
		return 0
	}
	const own = options.find(tpc => tpcAlter(tpc) === keyAlter(tpcStep(tpc)))
	if (own !== undefined) return own
	return options.sort((a, b) => upwards ? b - a : a - b)[0]
}

/** Name of a written note, e.g. "F♯4". */
export function noteName(pitch, tpc) {
	const step = tpcStep(tpc), alter = tpcAlter(tpc)
	const octave = Math.floor((pitch - alter) / 12) - 1
	// German names: B♭ is called B, B is called H.
	if (step === 6 && alter === -1) return 'B' + octave
	return STEP_NAMES[step] + (alter > 0 ? '♯'.repeat(alter) : '♭'.repeat(-alter)) + octave
}
