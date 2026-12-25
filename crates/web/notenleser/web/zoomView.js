// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

export const MAX_ZOOM = 6
const clamp = (value, min, max) => Math.max(min, Math.min(max, value))

/**
 * Zoom and offset of the score on screen: a point p of the fitted score (zoom 1) is shown at p * zoom + (x, y).
 * The score never leaves the screen: where it is larger it covers the screen, where it is smaller it is centred.
 */
export class ZoomView {
	constructor() {
		this.zoom = 1; this.x = 0; this.y = 0
		this.width = 0; this.height = 0
		this.rect = { x: 0, y: 0, width: 0, height: 0 }
	}

	get zoomed() { return this.zoom > 1.001 }

	reset() { this.zoom = 1; this.x = 0; this.y = 0 }

	/** Sets the place of the score at zoom 1 and the size of the screen. */
	setContent(rect, width, height) {
		this.rect = rect; this.width = width; this.height = height
		this.clamp()
	}

	/** Allowed offsets {minX, maxX, minY, maxY}. */
	bounds() {
		const axis = (start, size, screen) => {
			const shown = size * this.zoom
			if (shown <= screen) { const middle = (screen - shown) / 2 - start * this.zoom; return [middle, middle] }
			return [screen - (start + size) * this.zoom, -start * this.zoom]
		}
		const [minX, maxX] = axis(this.rect.x, this.rect.width, this.width)
		const [minY, maxY] = axis(this.rect.y, this.rect.height, this.height)
		return { minX, maxX, minY, maxY }
	}

	clamp() {
		if (!this.zoomed) { this.reset(); return }
		const b = this.bounds()
		this.x = clamp(this.x, b.minX, b.maxX)
		this.y = clamp(this.y, b.minY, b.maxY)
	}

	/** Which edges of the score are reached, so that nothing more can be moved in from there. */
	edges() {
		const b = this.bounds()
		return { left: this.x > b.maxX - 2, right: this.x < b.minX + 2, top: this.y > b.maxY - 2, bottom: this.y < b.minY + 2 }
	}

	/** Moves the score; true if it moved. */
	pan(dx, dy) {
		const { x, y } = this
		this.x += dx; this.y += dy
		this.clamp()
		return Math.abs(this.x - x) > 0.5 || Math.abs(this.y - y) > 0.5
	}

	/** Zooms so that what is shown at from is shown at to afterwards. */
	zoomAt(zoom, from, to = from) {
		const next = clamp(zoom, 1, MAX_ZOOM), k = next / this.zoom
		this.x = to.x - (from.x - this.x) * k
		this.y = to.y - (from.y - this.y) * k
		this.zoom = next
		this.clamp()
	}

	/** Moves just far enough that the box {left, top, right, bottom} on screen is visible; true if it moved. */
	reveal(box, margin) {
		const axis = (from, to, screen) => {
			const m = Math.min(margin, Math.max(0, (screen - (to - from)) / 2))
			return from < m ? m - from : to > screen - m ? screen - m - to : 0
		}
		return this.pan(axis(box.left, box.right, this.width), axis(box.top, box.bottom, this.height))
	}

	/** One reading step down (1) or up (-1) within the zoomed score; false when its end is reached. */
	step(direction) {
		if (!this.zoomed) return false
		const b = this.bounds()
		const rest = direction > 0 ? this.y - b.minY : b.maxY - this.y
		if (rest <= this.height * 0.02) return false
		return this.pan(0, -direction * Math.min(rest, this.height * 0.8))
	}

	toTop() { this.y = Infinity }
	toBottom() { this.y = -Infinity }
}
