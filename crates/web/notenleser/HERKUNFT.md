# Noten-Ansicht (aus dem NotenLeser)

Dieser Ordner enthält die Noten-Ansicht für MuseScore-Dateien (`.mscz`, `.mscx`).
Sie stammt aus dem [NotenLeser](https://github.com/ManniManfred/NotenLeser)
(`nextcloud/src/`, Stand Commit `866a377` vom 14.11.2026), AGPL-3.0-or-later.

Trunk kopiert den Ordner unverändert nach `dist/notenleser/` (siehe `index.html`);
es gibt keinen eigenen Build-Schritt. Die Oberfläche lädt `index.js` erst beim
ersten Öffnen per `import()`.

## Unverändert übernommen

`core/glyphs.js`, `core/navigator.js`, `core/gestureTracker.js`,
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
- `web/settings.js`: Einstellungen im `localStorage` (`buero.notenleser`); voreingestellt ohne Vollbild
  und seitenweise (`systemwise`, merkt sich der Knopf „System“/„Seitenweise“).
- `notenleser.css`: ohne Startseite, Dateiauswahl und Zusammenstellungen.
- `index.js` (neu): Einstieg für Büro.

## Mehrere Stücke in einer Datei (nur in Büro)

- `core/museScoreReader.js`, `core/musicModel.js`: Titelrahmen (VBox) zwischen Takten gehören zum
  folgenden Takt (`measure.frame`) und beenden das System; Abschnittswechsel (`sectionBreak`,
  `startWithMeasureOne`) und `noOffset` zählen die Taktnummern wie MuseScore.
- `core/scoreEngraver.js`: zeichnet diese Titel über dem System (auch im Systemmodus sichtbar), Taktnummern
  wie MuseScore (nicht am Abschnittsanfang, nicht über Auftakten) und Schlüsselwechsel nur, wenn sich der
  Schlüssel ändert und nicht am Ende eines Abschnitts.

## Satz wie MuseScore 4 (nur in Büro)

Abgeglichen mit PDFs und Takt-/Notenpositionen (`.mpos`, `.spos`), die MuseScore 4.7 aus denselben Dateien
erzeugt; die Regeln folgen den MuseScore-Quellen (`horizontalspacing.cpp`, `systemlayout.cpp`,
`pagelayout.cpp`, `verticalgapdata.cpp`, `boxlayout.cpp`).

- `core/museScoreReader.js`, `core/musicModel.js`: liest die dafür nötigen Stilwerte (Abstände, Verteilung,
  Schriftgrößen, Liedtext) und die Werte der Rahmen (Höhe, Abstände, automatische Größe, Ausrichtung,
  Schriftgröße je Zeile).
- `core/scoreEngraver.js`:
  - Notenabstand nach MuseScores Formel (3,5 Linienabstände je Viertel, `measureSpacing`, `spacingDensity`),
    Mindesttaktbreite, Punkte nur wo nötig; Liedtext mit `lyricsMinDistance` und Platz für Bindestriche.
  - Letzte Zeile eines Stücks oder Abschnitts bleibt unter `lastSystemFillLimit` ungestreckt.
  - Rahmen (VBox) mit automatischer Höhe (mindestens 10 Linienabstände), Abständen zu den Systemen wie
    MuseScore; der erste Rahmen unabhängig von der Notengröße; Texte in Punkt, nicht mit der Notengröße.
  - Notenzeilen und Systeme halten nur dort Abstand, wo sich ihre Inhalte nahekommen (Skyline).
    Dynamik und Gabeln stehen einzeln knapp unter den Noten an ihrer Stelle.
  - Vertikale Verteilung (`enableVerticalSpread`, MuseScore 4) wie `PageLayout::distributeStaves`, ohne sie
    wie `PageLayout::layoutPage` (kleinste Systemabstände zuerst, bis `maxSystemDistance`, auf jeder Seite).
  - Ob eine Schlusszeile gestreckt wird, zählt wie MuseScore vom linken Rand an; ein Titel oben auf einer
    Seite rückt unter die Seitenzahl.
  - Seitenzahlen ab Seite 2, Studierzeichen am Zeilenanfang am Anfang der Notenzeile.
  - Balken wie MuseScores Standardgruppen: eine Note beginnt eine neue Gruppe nur an einer Grenze für ihren
    eigenen Notenwert (punktierte Achtel + Sechzehntel bekommen einen Balken).
  - Mindestabstände: Hilfslinien benachbarter Noten, Hals nach oben vor Hals nach unten, Fähnchen und Pausenzeichen nach rechts, `noteBarDistance` vor dem Taktstrich,
    `barNoteDistance` nach dem Taktstrich. Liedtext: Satzzeichen am Wortrand hängen aus, Silben mit
    Bindestrich halten nur Strichlänge plus Ränder Abstand, Silben nur zu Silben.
  - Jeder Abschnitt beginnt eingerückt mit den langen Instrumentnamen; Namen und Klammer so breit wie in
    MuseScore. Einige Werte (Taktstrich, Zeilenanfang, Toleranz beim Umbruch) sind an MuseScore-Ausgaben
    abgemessen und im Code als Konstanten benannt.
- `fonts/Edwin-*.otf` (MuseScores Textschrift, SIL OFL, siehe `fonts/Edwin-LICENSE.txt`): Liedtext und Titel
  brauchen damit so viel Platz wie in MuseScore; `web/reader.js` lädt sie zusammen mit Leland.

## Teil-Haltebögen (nur in Büro)

- `core/museScoreReader.js`, `core/musicModel.js`: liest `PartialTie` (MuseScore 4, z. B. in die 2. Klammer hinein).
- `core/scoreEngraver.js`: zeichnet sie als kurzen Bogen; `core/performance.js`: die Note klingt über den Sprung
  weiter, statt neu angeschlagen zu werden; `core/scoreEditor.js`: entfernt sie, wenn sich die Tonhöhe ändert.

## Bearbeiten (nur in Büro)

- `core/scoreEditor.js` (neu): ändert das `.mscx`-Dokument direkt (Tonhöhen, Längen,
  Pausen, Akkordtöne, Haltebögen, Takte, Titel und Angaben, Liedtext, Texte, Tempo, Dynamik, Artikulation,
  Bindebögen, Gabeln, Tonart, Taktart,
  Triolen; Rückgängig). Die relativen Bezüge von
  Halte-/Bindebögen und Gabeln werden nach jeder Änderung neu berechnet. Nur
  MuseScore 3/4; Taktart nicht, wenn eine Triole über einem neuen Taktstrich läge.
- `core/scoreHits.js` (neu): welche Note an einer Stelle der Seite liegt, Markierung der Auswahl.
- `core/zip.js` (neu): schreibt das `.mscz`-Archiv mit geänderter Partitur und neuem
  Vorschaubild; die übrigen Einträge werden unverändert übernommen.
- `core/museScoreReader.js`: Partitur kann aus einem bereits geparsten Dokument gelesen
  werden (`museScoreSource`, `readMuseScoreSource`); Noten und Akkorde merken sich ihr
  XML-Element, Notenzeilen ihre Transposition.
- `core/museScoreDocument.js`: behält das Dokument, `setScore` setzt neu, `fileWithScore`
  erzeugt die Datei zum Speichern.
- `web/reader.js`, `web/ui.js`, `notenleser.css`: Bearbeitungsleiste, Tastatur, Auswahl,
  Speichern (über `onSave`, Büro legt eine neue Version an) und Nachfrage bei
  ungespeicherten Änderungen.

## Abspielen über Freigabelinks (nur in Büro)

- `web/reader.js`: Option `start` ({parts, quiet, play}) wählt beim ersten Lied die Stimmen
  (`matchParts`: Nummer oder Name) und startet die Wiedergabe, wenn der Browser es erlaubt
  (sonst Hinweis „▶ antippen“); Option `linkFor` für „Link kopieren“ im Stimmen-Dialog (`web/ui.js`).
- Die Freigabeseite (`crates/web/src/components/public.rs`) öffnet die Ansicht ohne `onSave`.

## Pause (nur in Büro)

- `web/audioPlayer.js`: `pause()`/`resume()` halten die Uhr des AudioContext an; die Position bleibt erhalten.
- `web/reader.js`: ▶ wird beim Abspielen zu ⏸, daneben ■ zum Beenden. Wird die Seite verdeckt, pausiert die
  Wiedergabe, statt zu enden.

## Zoomen und Verschieben (nur in Büro)

- `web/zoomView.js` (neu): Zoom und Versatz mit Grenzen. `web/reader.js` rechnet sie in `layoutParts()` in die
  Lage der Seiten bzw. Systeme (`shownParts`) ein; Antippen, Markierungen und Wiedergabe-Cursor folgen daraus.
- `drawSharp()` setzt den sichtbaren Ausschnitt in Bildschirmauflösung neu, sobald die Bewegung ruht.
- Blättern liest eine vergrößerte Seite erst nach unten durch; bei der Wiedergabe folgt der Ausschnitt dem Takt.

## Vorschau (nur in Büro)

- `vorschau.js` (neu): zeigt alle Seiten untereinander in der Detailansicht und auf der Freigabeseite
  (`crates/web/src/components/notenleser.rs`, `ScorePreview`).
- `web/reader.js`: `createCanvas` und `loadMusicFont` sind dafür exportiert.

## Klänge

Die Klänge der Wiedergabe (`sounds/*.wav`, ca. 23 MB, FluidR3Mono GM, MIT) liegen
nicht hier, sondern werden vom Server unter `/notenleser/sounds/` ausgeliefert
(`BUERO_NOTENLESER_SOUNDS_DIR`, das Docker-Image holt sie aus dem NotenLeser-Release).
Fehlen sie, spielt die Ansicht mit einfachen synthetischen Klängen.
