# Noten-Ansicht (aus dem NotenLeser)

Dieser Ordner enthält die Noten-Ansicht für MuseScore-Dateien (`.mscz`, `.mscx`).
Sie stammt aus dem [NotenLeser](https://github.com/ManniManfred/NotenLeser)
(`nextcloud/src/`, Stand Commit `866a377` vom 14.11.2026), AGPL-3.0-or-later.

Trunk kopiert den Ordner unverändert nach `dist/notenleser/` (siehe `index.html`);
es gibt keinen eigenen Build-Schritt. Die Oberfläche lädt `index.js` erst beim
ersten Öffnen per `import()`.

## Unverändert übernommen

`core/glyphs.js`, `core/musicModel.js`, `core/scoreEngraver.js`, `core/navigator.js`,
`core/performance.js`, `core/gestureTracker.js`, `web/audioPlayer.js`,
`web/soundBank.js`, `web/cameraGestures.js`, `fonts/Leland.otf` (mit
`fonts/Leland-LICENSE.txt`).

Bei Fehlerkorrekturen im NotenLeser lassen sich diese Dateien einfach neu kopieren.

## Angepasst

- `core/museScoreReader.js`: Statt `fflate` (`unzipSync`) bekommt der Leser die
  bereits entpackten Dateien des Archivs übergeben.
- `core/museScoreDocument.js`: `MuseScoreDocument.open()` entpackt `.mscz` vorher
  asynchron mit `core/unzip.js` (neu, nutzt `DecompressionStream` des Browsers).
- `web/reader.js`: stark gekürzt. Ohne PDF und Systemerkennung, ohne
  Bearbeitungsmodus und `.systems.json`, ohne Zusammenstellungen, ohne
  Dateiauswahl und Startseite. Die Liste der Lieder (z. B. die MuseScore-Dokumente
  einer Sammlung) kommt von Büro; „✕“ bzw. Esc schließt die Ansicht.
- `web/ui.js`: nur noch die Dialoge für Einstellungen und Stimmen.
- `web/settings.js`: Einstellungen im `localStorage` (`buero.notenleser`).
- `notenleser.css`: ohne Startseite, Dateiauswahl und Zusammenstellungen.
- `index.js` (neu): Einstieg für Büro.

## Klänge

Die Klänge der Wiedergabe (`sounds/*.wav`, ca. 23 MB, FluidR3Mono GM, MIT) liegen
nicht hier, sondern werden vom Server unter `/notenleser/sounds/` ausgeliefert
(`BUERO_NOTENLESER_SOUNDS_DIR`, das Docker-Image holt sie aus dem NotenLeser-Release).
Fehlen sie, spielt die Ansicht mit einfachen synthetischen Klängen.
