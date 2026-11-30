// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

/**
 * Minimal ZIP reader for MuseScore archives (.mscz), replaces fflate's unzipSync.
 * Inflating uses the browser's DecompressionStream, so it is asynchronous.
 * Supports stored (0) and deflated (8) entries; no ZIP64, no encryption.
 *
 * Resolves with { name: Uint8Array } for all entries accepted by filter({ name }).
 */
export async function unzip(data, filter = () => true) {
	const view = new DataView(data.buffer, data.byteOffset, data.byteLength)
	// End of central directory: signature 0x06054b50, searched backwards (a comment may follow).
	let end = -1
	for (let i = data.length - 22; i >= Math.max(0, data.length - 22 - 0xffff); i--) {
		if (view.getUint32(i, true) === 0x06054b50) { end = i; break }
	}
	if (end < 0) throw new Error('Kein gültiges ZIP-Archiv')
	const count = view.getUint16(end + 10, true)
	let offset = view.getUint32(end + 16, true)
	const result = {}
	const decoder = new TextDecoder('utf-8')
	for (let n = 0; n < count; n++) {
		if (view.getUint32(offset, true) !== 0x02014b50) throw new Error('ZIP-Verzeichnis beschädigt')
		const method = view.getUint16(offset + 10, true)
		const compressedSize = view.getUint32(offset + 20, true)
		const nameLength = view.getUint16(offset + 28, true)
		const extraLength = view.getUint16(offset + 30, true)
		const commentLength = view.getUint16(offset + 32, true)
		const local = view.getUint32(offset + 42, true)
		const name = decoder.decode(data.subarray(offset + 46, offset + 46 + nameLength))
		offset += 46 + nameLength + extraLength + commentLength
		if (name.endsWith('/') || !filter({ name })) continue
		if (view.getUint32(local, true) !== 0x04034b50) throw new Error('ZIP-Eintrag beschädigt')
		const start = local + 30 + view.getUint16(local + 26, true) + view.getUint16(local + 28, true)
		const raw = data.subarray(start, start + compressedSize)
		if (method === 0) result[name] = raw.slice()
		else if (method === 8) result[name] = await inflate(raw)
		else throw new Error(`Packverfahren ${method} wird nicht unterstützt`)
	}
	return result
}

async function inflate(raw) {
	if (typeof DecompressionStream === 'undefined') throw new Error('Der Browser kann keine ZIP-Archive entpacken')
	const stream = new Blob([raw]).stream().pipeThrough(new DecompressionStream('deflate-raw'))
	return new Uint8Array(await new Response(stream).arrayBuffer())
}
