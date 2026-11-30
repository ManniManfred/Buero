/** Reader settings with their defaults. */
export const DEFAULT_SETTINGS = {
	voice: 0,
	twoSystemsMinimum: false,
	autoFullscreen: true,
	cameraGestures: false,
	cameraSensitivity: 0,
	cameraDebug: false,
	playbackSpeed: 100,
}

const KEY = 'buero.notenleser'

/** Settings kept in the browser (per device, like the Büro sign-in). */
export class LocalSettingsStore {
	constructor(defaults = DEFAULT_SETTINGS) { this.defaults = defaults }

	load() {
		try { return { ...this.defaults, ...JSON.parse(localStorage.getItem(KEY) || '{}') } } catch (e) { return { ...this.defaults } }
	}

	save(values) {
		try { localStorage.setItem(KEY, JSON.stringify({ ...this.load(), ...values })) } catch (e) { /* storage blocked */ }
	}
}
