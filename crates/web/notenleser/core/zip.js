// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

/**
 * Writes a ZIP archive anew from an existing one (e.g. an .mscz), replacing some entries.
 * Entries that stay keep their compressed bytes; replaced entries are deflated with the browser's
 * CompressionStream (stored when it is missing). Entries not in the archive are appended.
 * No ZIP64, no encryption – like the reader in unzip.js.
 *
 *   rezip(original: Uint8Array, replacements: { name: Uint8Array }) -> Promise<Uint8Array>
 */
export async function rezip(original, replacements) {
	const view = new DataView(original.buffer, original.byteOffset, original.byteLength)
	let end = -1
	for (let i = original.length - 22; i >= Math.max(0, original.length - 22 - 0xffff); i--) {
		if (view.getUint32(i, true) === 0x06054b50) { end = i; break }
	}
	if (end < 0) throw new Error('Kein gültiges ZIP-Archiv')
	const count = view.getUint16(end + 10, true)
	let offset = view.getUint32(end + 16, true)
	const decoder = new TextDecoder('utf-8')
	const entries = []
	const pending = new Map(Object.entries(replacements))
	for (let n = 0; n < count; n++) {
		if (view.getUint32(offset, true) !== 0x02014b50) throw new Error('ZIP-Verzeichnis beschädigt')
		const nameLength = view.getUint16(offset + 28, true)
		const extraLength = view.getUint16(offset + 30, true)
		const commentLength = view.getUint16(offset + 32, true)
		const nameBytes = original.slice(offset + 46, offset + 46 + nameLength)
		const name = decoder.decode(nameBytes)
		const entry = {
			nameBytes,
			madeBy: view.getUint16(offset + 4, true),
			needed: view.getUint16(offset + 6, true),
			flags: view.getUint16(offset + 8, true) & ~0x0008, // sizes are known: no data descriptor
			method: view.getUint16(offset + 10, true),
			time: view.getUint16(offset + 12, true),
			date: view.getUint16(offset + 14, true),
			crc: view.getUint32(offset + 16, true),
			compressedSize: view.getUint32(offset + 20, true),
			size: view.getUint32(offset + 24, true),
			internal: view.getUint16(offset + 36, true),
			external: view.getUint32(offset + 38, true),
			data: null,
		}
		const local = view.getUint32(offset + 42, true)
		offset += 46 + nameLength + extraLength + commentLength
		if (pending.has(name)) {
			Object.assign(entry, await packed(pending.get(name)))
			pending.delete(name)
		} else {
			if (view.getUint32(local, true) !== 0x04034b50) throw new Error('ZIP-Eintrag beschädigt')
			const start = local + 30 + view.getUint16(local + 26, true) + view.getUint16(local + 28, true)
			entry.data = original.subarray(start, start + entry.compressedSize)
		}
		entries.push(entry)
	}
	const now = dosTime(new Date())
	for (const [name, data] of pending) {
		entries.push({
			nameBytes: new TextEncoder().encode(name), madeBy: 20, needed: 20, flags: 0x0800, time: now.time, date: now.date,
			internal: 0, external: 0, ...(await packed(data)),
		})
	}
	return assemble(entries)
}

async function packed(data) {
	const crc = crc32(data)
	if (typeof CompressionStream !== 'undefined') {
		const stream = new Blob([data]).stream().pipeThrough(new CompressionStream('deflate-raw'))
		const compressed = new Uint8Array(await new Response(stream).arrayBuffer())
		return { method: 8, crc, size: data.length, compressedSize: compressed.length, data: compressed }
	}
	return { method: 0, crc, size: data.length, compressedSize: data.length, data }
}

function assemble(entries) {
	let total = 22
	for (const e of entries) total += 30 + e.nameBytes.length + e.data.length + 46 + e.nameBytes.length
	const out = new Uint8Array(total)
	const view = new DataView(out.buffer)
	let position = 0
	for (const e of entries) {
		e.offset = position
		view.setUint32(position, 0x04034b50, true)
		view.setUint16(position + 4, e.needed, true)
		view.setUint16(position + 6, e.flags, true)
		view.setUint16(position + 8, e.method, true)
		view.setUint16(position + 10, e.time, true)
		view.setUint16(position + 12, e.date, true)
		view.setUint32(position + 14, e.crc, true)
		view.setUint32(position + 18, e.compressedSize, true)
		view.setUint32(position + 22, e.size, true)
		view.setUint16(position + 26, e.nameBytes.length, true)
		view.setUint16(position + 28, 0, true)
		out.set(e.nameBytes, position + 30)
		position += 30 + e.nameBytes.length
		out.set(e.data, position)
		position += e.data.length
	}
	const directory = position
	for (const e of entries) {
		view.setUint32(position, 0x02014b50, true)
		view.setUint16(position + 4, e.madeBy, true)
		view.setUint16(position + 6, e.needed, true)
		view.setUint16(position + 8, e.flags, true)
		view.setUint16(position + 10, e.method, true)
		view.setUint16(position + 12, e.time, true)
		view.setUint16(position + 14, e.date, true)
		view.setUint32(position + 16, e.crc, true)
		view.setUint32(position + 20, e.compressedSize, true)
		view.setUint32(position + 24, e.size, true)
		view.setUint16(position + 28, e.nameBytes.length, true)
		// extra field, comment, disk: none
		view.setUint16(position + 36, e.internal, true)
		view.setUint32(position + 38, e.external, true)
		view.setUint32(position + 42, e.offset, true)
		out.set(e.nameBytes, position + 46)
		position += 46 + e.nameBytes.length
	}
	view.setUint32(position, 0x06054b50, true)
	view.setUint16(position + 8, entries.length, true)
	view.setUint16(position + 10, entries.length, true)
	view.setUint32(position + 12, position - directory, true)
	view.setUint32(position + 16, directory, true)
	return out
}

function dosTime(date) {
	return {
		time: (date.getHours() << 11) | (date.getMinutes() << 5) | (date.getSeconds() >> 1),
		date: ((Math.max(1980, date.getFullYear()) - 1980) << 9) | ((date.getMonth() + 1) << 5) | date.getDate(),
	}
}

let crcTable = null

export function crc32(data) {
	if (!crcTable) {
		crcTable = new Uint32Array(256)
		for (let n = 0; n < 256; n++) {
			let c = n
			for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
			crcTable[n] = c >>> 0
		}
	}
	let crc = 0xffffffff
	for (let i = 0; i < data.length; i++) crc = crcTable[(crc ^ data[i]) & 0xff] ^ (crc >>> 8)
	return (crc ^ 0xffffffff) >>> 0
}
