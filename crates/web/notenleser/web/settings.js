/** Reader settings with their defaults. */
export const DEFAULT_SETTINGS = {
	voice: 0,
	twoSystemsMinimum: false,
	autoFullscreen: false,
	systemwise: false, // false = seitenweise blättern
	cameraGestures: false,
	cameraSensitivity: 0,
	cameraDebug: false,
	playbackSpeed: 100,
}

const KEY = 'buero.notenleser'
/** Stand der Voreinstellungen; bis 1 war Vollbild voreingestellt und wurde mitgespeichert. */
const FORMAT = 2

/** Settings kept in the browser (per device, like the Büro sign-in). */
export class LocalSettingsStore {
	constructor(defaults = DEFAULT_SETTINGS) { this.defaults = defaults }

	load() {
		try {
			const stored = JSON.parse(localStorage.getItem(KEY) || '{}')
			// Früher gespeichertes Vollbild war meist nur die alte Voreinstellung: einmalig die neue nehmen
			if ((stored.format ?? 1) < FORMAT) delete stored.autoFullscreen
			delete stored.format
			return { ...this.defaults, ...stored }
		} catch (e) { return { ...this.defaults } }
	}

	save(values) {
		try { localStorage.setItem(KEY, JSON.stringify({ ...this.load(), ...values, format: FORMAT })) } catch (e) { /* storage blocked */ }
	}
}
