/** Small DOM helpers and the dialogs of the reader (taken from the NotenLeser, without file browser and setlists). */

/** Where users of every version find the source code (AGPL-3.0, section 13) and the licenses. */
export const SOURCE_URL = 'https://github.com/ManniManfred/NotenLeser'

export function el(tag, attributes = {}, children = []) {
	const element = document.createElement(tag)
	for (const [key, value] of Object.entries(attributes)) {
		if (key.startsWith('on') && typeof value === 'function') element.addEventListener(key.substring(2), value)
		else if (key === 'class') element.className = value
		else if (value === true) element.setAttribute(key, '')
		else if (value !== false && value !== null && value !== undefined) element.setAttribute(key, value)
	}
	for (const item of [].concat(children)) {
		if (item === null || item === undefined || item === false) continue
		element.append(item instanceof Node ? item : document.createTextNode(String(item)))
	}
	return element
}

export function button(label, action, title) {
	const b = el('button', { class: 'nl-button', type: 'button', title: title || null, 'aria-label': title || null }, label)
	b.addEventListener('click', e => { e.stopPropagation(); action() })
	return b
}

/** A modal dialog inside the reader (so it also works in fullscreen). Resolves with the value passed to close. */
function dialog(root, title, content, actions) {
	return new Promise(resolve => {
		const close = value => {
			document.removeEventListener('keydown', onKey, true)
			backdrop.remove()
			resolve(value)
		}
		// Dialogs can be stacked (e.g. the file browser above the setlist editor); Escape closes the topmost one.
		const onKey = e => {
			if (e.key !== 'Escape' || [...root.querySelectorAll('.nl-backdrop')].pop() !== backdrop) return
			e.preventDefault(); e.stopPropagation(); close(null)
		}
		const box = el('div', { class: 'nl-dialog', role: 'dialog', 'aria-modal': 'true', 'aria-label': title }, [
			el('h3', {}, title),
			el('div', { class: 'nl-dialog-content' }, content),
			el('div', { class: 'nl-dialog-actions' }, actions(close)),
		])
		const backdrop = el('div', { class: 'nl-backdrop' }, box)
		backdrop.addEventListener('pointerdown', e => { if (e.target === backdrop) close(null) })
		document.addEventListener('keydown', onKey, true)
		root.append(backdrop)
		const focus = box.querySelector('.nl-dialog-actions .nl-primary') || box.querySelector('button')
		if (focus) focus.focus()
	})
}

/** Shows the settings; resolves with the changed settings or null when cancelled. */
export function showSettingsDialog(root, settings, { maxVoice, speeds, version }) {
	const radios = (name, options, current) => el('div', { class: 'nl-options' }, options.map(([value, label]) => el('label', { class: 'nl-option' }, [
		el('input', { type: 'radio', name, value: String(value), checked: value === current }), label,
	])))
	const checkbox = (name, label, checked) => el('label', { class: 'nl-option' }, [el('input', { type: 'checkbox', name, checked }), label])
	const hint = text => el('p', { class: 'nl-hint-text' }, text)
	const voices = [[0, 'Keine hervorheben']]
	for (let i = 1; i <= maxVoice; i++) voices.push([i, `${i}. Stimme`])
	const form = el('form', { class: 'nl-settings' }, [
		el('h4', {}, 'Meine Stimme'),
		hint('Die gewählte Notenzeile wird in jedem System mit mehreren Stimmen farbig hinterlegt.'),
		radios('voice', voices, settings.voice),
		el('h4', {}, 'Anzeige'),
		checkbox('twoSystemsMinimum', 'Immer mindestens 2 Systeme anzeigen', settings.twoSystemsMinimum),
		hint('Das folgende System ist schon zu sehen, damit du vorauslesen kannst. Passen beide nicht auf den Bildschirm, werden sie verkleinert.'),
		checkbox('autoFullscreen', 'Beim Öffnen von Noten in den Vollbildmodus wechseln', settings.autoFullscreen),
		hint('Ein- und Ausschalten jederzeit mit ⛶ oder der Taste F.'),
		el('h4', {}, 'Steuerung'),
		checkbox('cameraGestures', 'Mit Handbewegung vor der Frontkamera blättern', settings.cameraGestures),
		hint('Finger oder Hand vor der Kamera von rechts nach links bewegen: nächstes System; von links nach rechts: vorheriges System. '
			+ 'Die Kamerabilder werden nur im Browser ausgewertet und weder gespeichert noch übertragen.'),
		radios('cameraSensitivity', [[0, 'Fein – kleine Fingerbewegung'], [1, 'Mittel'], [2, 'Grob – ganze Hand']], settings.cameraSensitivity),
		checkbox('cameraDebug', 'Erkennung anzeigen (Debug)', settings.cameraDebug),
		hint('Zeigt unten rechts das Kamerabild als grobes Raster: rot sind bewegte Bereiche, der Punkt folgt der Bewegung. '
			+ 'Die gestrichelten Linien zeigen, wie weit sie für eine Geste reichen muss.'),
		hint('Bluetooth-Blätterpedale, die sich als Tastatur verbinden, funktionieren ohne Einstellung (Pfeiltasten, Bild↑/↓, Leertaste).'),
		el('h4', {}, 'Wiedergabe (MuseScore)'),
		radios('playbackSpeed', speeds.map(speed => [speed, speed === 100 ? 'Originaltempo' : `Tempo ${speed} %`]), settings.playbackSpeed),
		hint('Blättern: Wischen ← → oder Pfeiltasten · Wischen ↑ ↓ wechselt das Lied · Esc schließt.'),
		hint('Zoomen: zwei Finger, Doppeltippen, Strg + Mausrad oder Tasten + − 0; verschieben durch Ziehen, Mausrad oder Umschalt + Pfeiltasten.'),
		el('p', { class: 'nl-version' }, [version ? version + ' · ' : '', 'Noten-Ansicht aus dem ', el('a', { href: SOURCE_URL, target: '_blank', rel: 'noopener' }, 'NotenLeser'), ' (AGPL-3.0)']),
	])
	form.addEventListener('submit', e => e.preventDefault())
	return dialog(root, 'Einstellungen', form, close => [
		el('button', { class: 'nl-button', type: 'button', onclick: () => close(null) }, 'Abbrechen'),
		el('button', {
			class: 'nl-button nl-primary',
			type: 'button',
			onclick: () => {
				const data = new FormData(form)
				close({
					voice: Number(data.get('voice') ?? 0),
					twoSystemsMinimum: data.has('twoSystemsMinimum'),
					autoFullscreen: data.has('autoFullscreen'),
					cameraGestures: data.has('cameraGestures'),
					cameraSensitivity: Number(data.get('cameraSensitivity') ?? 0),
					cameraDebug: data.has('cameraDebug'),
					playbackSpeed: Number(data.get('playbackSpeed') ?? 100),
				})
			},
		}, 'Übernehmen'),
	])
}

/**
 * Chooses the parts to play. parts: [{part, name}]; current: {parts: Set, others} or null for all parts;
 * ownPart: the part of the highlighted own voice or -1; onLink(chosen: Set, quiet): copies a link to the
 * ticked parts (button only with it). Resolves with {mix} (mix null for all parts), or null when cancelled.
 */
export function showPartsDialog(root, parts, current, ownPart, onLink = null) {
	const selected = current ? current.parts : new Set(parts.map(p => p.part))
	const boxes = parts.map(p => el('input', { type: 'checkbox', value: String(p.part), checked: selected.has(p.part) }))
	const others = current && current.others > 0 ? 'quiet' : 'mute'
	const form = el('form', { class: 'nl-settings' }, [
		el('p', { class: 'nl-hint-text' }, 'Nur die angehakten Stimmen werden abgespielt.'),
		el('div', { class: 'nl-options' }, parts.map((p, i) => el('label', { class: 'nl-option' }, [boxes[i], p.name]))),
		el('div', { class: 'nl-dialog-actions nl-inline-actions' }, [
			el('button', { class: 'nl-button', type: 'button', onclick: () => boxes.forEach(b => { b.checked = true }) }, 'Alle'),
			ownPart >= 0 ? el('button', {
				class: 'nl-button', type: 'button', onclick: () => boxes.forEach(b => { b.checked = Number(b.value) === ownPart }),
			}, 'Nur meine Stimme') : null,
			onLink ? el('button', {
				class: 'nl-button', type: 'button', title: 'Link, der diese Noten mit den angehakten Stimmen öffnet',
				onclick: () => {
					const chosen = new Set(boxes.filter(b => b.checked).map(b => Number(b.value)))
					if (chosen.size > 0) onLink(chosen, new FormData(form).get('others') === 'quiet')
				},
			}, '🔗 Link kopieren') : null,
		]),
		el('h4', {}, 'Andere Stimmen'),
		el('div', { class: 'nl-options' }, [['mute', 'Stumm'], ['quiet', 'Leise mitspielen']].map(([value, label]) => el('label', { class: 'nl-option' }, [
			el('input', { type: 'radio', name: 'others', value, checked: value === others }), label,
		]))),
	])
	form.addEventListener('submit', e => e.preventDefault())
	return dialog(root, 'Stimmen abspielen', form, close => [
		el('button', { class: 'nl-button', type: 'button', onclick: () => close(null) }, 'Abbrechen'),
		el('button', {
			class: 'nl-button nl-primary',
			type: 'button',
			onclick: () => {
				const chosen = new Set(boxes.filter(b => b.checked).map(b => Number(b.value)))
				if (chosen.size === 0) return
				if (chosen.size === parts.length) { close({ mix: null }); return }
				close({ mix: { parts: chosen, others: new FormData(form).get('others') === 'quiet' ? 0.35 : 0 } })
			},
		}, 'Übernehmen'),
	])
}

/**
 * Asks a question with several answers: choices [[value, label, primary?]]; resolves with the value of the
 * chosen answer, or null when the dialog is dismissed (Escape, tap beside it).
 */
export function choiceDialog(root, title, text, choices) {
	return dialog(root, title, el('p', { class: 'nl-hint-text nl-question' }, text), close => choices.map(([value, label, primary]) =>
		el('button', { class: 'nl-button' + (primary ? ' nl-primary' : ''), type: 'button', onclick: () => close(value) }, label)))
}

/** Choice among many short answers: options [[value, label, chosen?]]; resolves with the value, or null when cancelled. */
export function pickDialog(root, title, options, extraClass = '') {
	const list = el('div', { class: 'nl-pick ' + extraClass })
	return dialog(root, title, list, close => {
		list.replaceChildren(...options.map(([value, label, chosen]) => el('button', {
			class: 'nl-button' + (chosen ? ' nl-primary' : ''), type: 'button', 'aria-pressed': String(!!chosen),
			title: chosen ? 'Entfernen' : null, onclick: () => close(value),
		}, label)))
		return [el('button', { class: 'nl-button', type: 'button', onclick: () => close(null) }, 'Abbrechen')]
	})
}

/** Asks for a line of text; resolves with it, or null when cancelled. */
export function promptDialog(root, title, label, value) {
	const input = el('input', { class: 'nl-input', type: 'text', value, 'aria-label': label })
	const form = el('form', { class: 'nl-settings' }, [el('label', { class: 'nl-hint-text' }, label), input])
	const result = dialog(root, title, form, close => {
		form.addEventListener('submit', e => { e.preventDefault(); close(input.value.trim()) })
		return [
			el('button', { class: 'nl-button', type: 'button', onclick: () => close(null) }, 'Abbrechen'),
			el('button', { class: 'nl-button nl-primary', type: 'button', onclick: () => close(input.value.trim()) }, 'Übernehmen'),
		]
	})
	input.focus(); input.select()
	return result
}

/**
 * Asks for several values. fields: [{name, label, value, type, options: [[value, label]], hint}] with type 'text'
 * (default), 'lines', 'number' or 'select'; extra: [[value, label]] further buttons that close the dialog.
 * Resolves with {name: text}, the value of an extra button, or null when cancelled.
 */
export function formDialog(root, title, fields, extra = []) {
	const inputs = fields.map(f => {
		const attributes = { class: 'nl-input', name: f.name, 'aria-label': f.label }
		if (f.type === 'select') return el('select', attributes, f.options.map(([value, label]) => el('option', { value, selected: value === f.value }, label)))
		if (f.type === 'lines') { const area = el('textarea', { ...attributes, rows: Math.max(1, f.value.split('\n').length) }); area.value = f.value; return area }
		return el('input', { ...attributes, type: 'text', inputmode: f.type === 'number' ? 'decimal' : null, value: f.value })
	})
	const values = () => Object.fromEntries(fields.map((f, i) => [f.name, inputs[i].value.trim()]))
	const form = el('form', { class: 'nl-settings nl-form' }, fields.map((f, i) => el('label', {}, [
		el('span', { class: 'nl-hint-text' }, f.label), inputs[i], f.hint ? el('span', { class: 'nl-hint-text' }, f.hint) : null,
	])))
	const result = dialog(root, title, form, close => {
		form.addEventListener('submit', e => { e.preventDefault(); close(values()) })
		form.addEventListener('keydown', e => { if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && /^(INPUT|TEXTAREA)$/.test(e.target.tagName)) { e.preventDefault(); close(values()) } })
		return [
			...extra.map(([value, label]) => el('button', { class: 'nl-button', type: 'button', onclick: () => close(value) }, label)),
			el('button', { class: 'nl-button', type: 'button', onclick: () => close(null) }, 'Abbrechen'),
			el('button', { class: 'nl-button nl-primary', type: 'button', onclick: () => close(values()) }, 'Übernehmen'),
		]
	})
	inputs[0].focus()
	return result
}

/** Keyboard shortcuts of the editor. */
export function showEditHelp(root) {
	const rows = [
		['Antippen / Klicken', 'Note oder Pause auswählen'],
		['← →', 'vorherige / nächste Note'],
		['Alt + ↑ ↓', 'nächste Note im Akkord'],
		['C D E F G A H (B)', 'Tonhöhe setzen, Pause wird zur Note; danach weiter zur nächsten'],
		['Umschalt + Buchstabe', 'Ton zum Akkord hinzufügen'],
		['↑ ↓', 'einen Halbton höher / tiefer'],
		['Strg + ↑ ↓', 'eine Oktave höher / tiefer'],
		['J', 'enharmonisch verwechseln (F♯ ↔ G♭)'],
		['1 – 7', 'Länge: 1/64, 1/32, 1/16, 1/8, 1/4, 1/2, 1/1'],
		['.', 'Punktierung an / aus'],
		['T', 'Haltebogen zur nächsten gleichen Note'],
		['L', 'Liedtext eingeben: Leertaste geht zur nächsten Note, - trennt Silben, _ lässt eine Note frei; '
			+ 'eingefügte Zeilen („Wa-chet auf“) verteilen sich auf die Noten'],
		['R', 'Triole: die Note wird die erste, Pausen folgen; bei punktierten Noten eine Duole. In einer Triole: auflösen'],
		['S', 'Bindebogen: erst die erste, dann die letzte Note antippen (oder mit ← → gehen und S)'],
		['< >', 'Crescendo / Diminuendo, ebenso bis zur letzten Note'],
		['0, Entf', 'Note zur Pause machen (im Akkord: nur den gewählten Ton löschen)'],
		['Strg + Z / Strg + Y', 'Rückgängig / Wiederholen'],
		['Strg + S', 'Speichern (als neue Version in Büro)'],
		['Esc', 'Auswahl aufheben, dann Bearbeiten beenden'],
	]
	const table = el('table', { class: 'nl-keys' }, rows.map(([key, text]) => el('tr', {}, [el('th', {}, key), el('td', {}, text)])))
	const notes = el('p', { class: 'nl-hint-text' }, 'Längere Noten verdrängen die folgenden Noten und Pausen im Takt, kürzere werden mit Pausen aufgefüllt. '
		+ 'Passt eine Länge nicht mehr in den Takt, geht die Note mit Haltebogen im nächsten weiter und ersetzt dort, was am Anfang steht. Alles, was die Ansicht nicht kennt, '
		+ 'bleibt in der Datei unverändert erhalten.')
	return dialog(root, 'Bearbeiten', [table, notes], close => [
		el('button', { class: 'nl-button nl-primary', type: 'button', onclick: () => close(null) }, 'OK'),
	])
}
