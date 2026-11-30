// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

/**
 * Where chords and rests lie on the engraved pages, for Büro's editor: picking one with the pointer and
 * marking the selected one. Uses the layout of ScoreEngraver (pages, systems, chordLayouts); all results
 * are ratios of the page width and height like ScoreEngraver.cursorAt.
 */

function systemOf(engraver, layout) {
	for (let p = 0; p < engraver.pages.length; p++) {
		const index = engraver.pages[p].systems.indexOf(layout.system)
		if (index >= 0) return { page: p, index, y: engraver.pages[p].y[index] }
	}
	return null
}

/** The chord or rest nearest to a point of a page as {chordRest, note} (note: model note or null), or null. */
export function chordAt(engraver, pageIndex, xRatio, yRatio) {
	const page = engraver.pages[pageIndex]
	if (!page) return null
	const x = xRatio * engraver.pageWidth, y = yRatio * engraver.pageHeight
	let best = null, bestDistance = Infinity
	page.systems.forEach((system, i) => {
		for (let s = 0; s < engraver.staffCount; s++) {
			const staffTop = page.y[i] + system.staffY[s]
			for (const chord of system.chords[s] || []) {
				if (!chord.cr.visible && chord.cr.rest) continue
				const left = chord.x - 0.3, right = chord.x + chord.noteWidth + 0.3
				const top = staffTop + Math.min(chord.top, 0), bottom = staffTop + Math.max(chord.bottom, 4)
				const dx = x < left ? left - x : x > right ? x - right : 0
				const dy = y < top ? top - y : y > bottom ? y - bottom : 0
				const distance = dx + dy * 1.5
				if (distance < bestDistance) { bestDistance = distance; best = { chord, staffTop } }
			}
		}
	})
	if (!best || bestDistance > 6) return null
	const { chord, staffTop } = best
	let note = null
	if (!chord.cr.rest && chord.notes.length > 0) {
		let nearest = Infinity
		for (const n of chord.notes) {
			const distance = Math.abs(staffTop + n.position * 0.5 - y)
			if (distance < nearest) { nearest = distance; note = n }
		}
		// Far beside the noteheads (e.g. on the stem) the whole chord is meant.
		if (chord.notes.length > 1 && nearest > 1.2) note = null
	}
	return { chordRest: chord.cr, note }
}

/**
 * Box around a chord or rest: {page, system, left, right, top, bottom, staffTop, staffBottom, notes: [{x, y, rx, ry}]}
 * (notes: the selected note, or all of the chord). Null if the chord is not laid out.
 */
export function chordBox(engraver, chordRest, selectedNote = null) {
	const layout = engraver.chordLayouts.get(chordRest)
	if (!layout) return null
	const place = systemOf(engraver, layout)
	if (!place) return null
	const W = engraver.pageWidth, H = engraver.pageHeight
	const staffTop = place.y + layout.system.staffY[layout.staff]
	let left = layout.x, right = layout.x + layout.noteWidth
	for (let i = 0; i < layout.noteX.length; i++) {
		left = Math.min(left, layout.noteX[i])
		right = Math.max(right, layout.noteX[i] + layout.noteWidth)
		if (layout.notes[i].shownAccidental) left = Math.min(left, layout.accX[i])
	}
	if (chordRest.dots > 0) right = Math.max(right, layout.dotX + chordRest.dots * 0.5)
	const top = staffTop + layout.top, bottom = staffTop + layout.bottom
	const notes = []
	layout.notes.forEach((note, i) => {
		if (selectedNote && note !== selectedNote) return
		notes.push({ x: (layout.noteX[i] + layout.noteWidth / 2) / W, y: (staffTop + note.position * 0.5) / H, rx: (layout.noteWidth * 0.75) / W, ry: 0.75 / H })
	})
	return {
		page: place.page, system: place.index,
		left: (left - 0.4) / W, right: (right + 0.4) / W,
		top: (Math.min(top, staffTop) - 0.4) / H, bottom: (Math.max(bottom, staffTop + 4) + 0.4) / H,
		staffTop: staffTop / H, staffBottom: (staffTop + 4) / H,
		notes,
	}
}
