/** Format-independent description of an imported score; ticks use score.division per quarter. */

export function newScore() {
	return {
		title: '', subtitle: '', composer: '', lyricist: '',
		titleFrame: null, // the first frame (VBox) with its texts and box values, see measure.frame
		division: 480,
		// Page geometry in millimetres; the staff space ("spatium") defines all music sizes.
		spatiumMm: 1.75, pageWidthMm: 210, pageHeightMm: 297,
		marginLeftMm: 15, marginRightMm: 15, marginTopMm: 15, marginBottomMm: 15,
		// Vertical distances in staff spaces (MuseScore style: staffDistance, akkoladeDistance, min/maxSystemDistance).
		staffDistance: 6.5, akkoladeDistance: 6.5, minSystemDistance: 8.5, maxSystemDistance: 15,
		systemFrameDistance: 7, frameSystemDistance: 7, paddingToNotationAbove: 2, paddingToNotationBelow: 2,
		// Horizontal spacing (MuseScore style): measureSpacing, spacingDensity, minMeasureWidth, lastSystemFillLimit.
		measureSpacing: 1.5, spacingDensity: 1, minMeasureWidth: 8, lastSystemFillLimit: 0.3, minNoteDistance: 0.35, noteBarDistance: 1.5, barNoteDistance: 1.25,
		showPageNumbers: true,
		// Vertical spread (MuseScore 4): staves and systems spread over the page, distances in staff spaces.
		enableVerticalSpread: false, spreadSystem: 2.5, spreadSquareBracket: 1.2, spreadCurlyBracket: 1.1,
		minSystemSpread: 8.5, maxSystemSpread: 32, minStaffSpread: 3.5, maxStaffSpread: 20, maxAkkoladeDistance: 6.5,
		maxPageFillSpread: 6, staffUpperBorder: 7, staffLowerBorder: 7,
		// Text sizes in points and lyrics distances in staff spaces (MuseScore style).
		titleFontSize: 22, subTitleFontSize: 14, composerFontSize: 10, lyricistFontSize: 10, lyricsOddFontSize: 10,
		lyricsMinDistance: 0.25, lyricsDashMinLength: 0.4, lyricsDashMaxLength: 0.8, lyricsDashPad: 0.05,
		staves: [], measures: [], spanners: [],
		/** Tempo changes as tick -> quarter notes per minute, including hidden tempo markings. */
		tempos: new Map(),
	}
}

export function newStaff() {
	// bracket: 0 = none, 1 = bracket, 2 = brace; program: General MIDI program (0 = piano)
	return { name: '', shortName: '', part: 0, bracket: 0, bracketSpan: 0, barLineToNext: false, clef: 'G', program: 0 }
}

export function newMeasure() {
	return {
		tick: 0, ticks: 0, timeN: 4, timeD: 4, timeChange: false,
		timeSymbol: 0, // 0 = numeric, 1 = common time, 2 = cut time
		startRepeat: false, irregular: false, endRepeat: 0,
		endBarline: null, // null or "double", "end", "dashed", "dotted", "heavy", "reverse-end", "end-repeat"
		lineBreak: false, pageBreak: false, number: 0,
		sectionBreak: false, startWithMeasureOne: true, indentNext: true, longNamesNext: true, numberOffset: 0, counted: true,
		frame: null, // frame (VBox) above the measure: {title, subtitle, composer, lyricist, lines, height, …}
		staves: [],
	}
}

export function newStaffMeasure() {
	return { key: null, clefs: [], chordRests: [], annotations: [] }
}

export function newChordRest() {
	return {
		tick: 0, duration: 0, voice: 0,
		value: 4, // 0 = breve, 1 = whole, 2 = half, 4 = quarter, 8 = eighth, ...
		dots: 0, rest: false, measureRest: false, grace: false, small: false, visible: true,
		notes: [],
		stemDirection: 0, // 1 = up, -1 = down, 0 = automatic
		beamMode: null, beamId: -1,
		articulations: [], fermata: null, breath: false, lyrics: [], tuplet: null, graces: [],
	}
}

export function newNote() {
	return {
		pitch: 0, tpc: 14, soundPitch: 0, tieStart: false, tieEnd: false, tieTo: null, head: null,
		// Partial ties of MuseScore 4 across a jump: into this note (e.g. second ending) or out of it.
		partialTieIn: false, partialTieOut: false,
		accidental: null,
		// Layout: staff position in half spaces below the top line and the accidental glyph to show ('' for none).
		position: 0, shownAccidental: '',
	}
}

export const Annotation = { TEXT_ABOVE: 0, TEXT_BELOW: 1, DYNAMIC: 2, REHEARSAL: 3, TEMPO: 4, SEGNO: 5, CODA: 6, CHORD_SYMBOL: 7 }

export const SpannerKind = { SLUR: 0, CRESCENDO: 1, DIMINUENDO: 2, VOLTA: 3 }

export function newSpanner() {
	return { kind: 0, staff: 0, voice: 0, startTick: 0, endTick: 0, start: null, end: null, text: '', endHook: false }
}
