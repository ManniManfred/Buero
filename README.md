# 📁 Büro – Dokumentenverwaltung

Schnelle, selbst gehostete Verwaltung für alle Dokumente – gescannte Briefe
genauso wie Word-, Excel- oder Markdown-Dateien. Komplett in **Rust**:

| Teil | Technik | Ordner |
|---|---|---|
| Server (HTTP-API) | [axum](https://github.com/tokio-rs/axum), SQLite ([sqlx](https://github.com/launchbadge/sqlx)), Volltextsuche mit [Tantivy](https://github.com/quickwit-oss/tantivy) | `crates/server` |
| Weboberfläche | [Leptos](https://leptos.dev) → WebAssembly | `crates/web` |
| Desktop-Client | [Tauri 2](https://tauri.app) mit **derselben** Oberfläche | `crates/desktop` |
| Gemeinsame Datentypen | serde | `crates/shared` |

Webseite und Desktop-Client sind derselbe Code: Der Desktop-Client lädt die
gleiche WebAssembly-Oberfläche und spricht dieselbe API an. Unterschiede gibt es
nur dort, wo es nötig ist (frei wählbare Server-Adresse, Dateien öffnen mit dem
Standardprogramm des Systems, Sammlungen als Sync-Ordner bzw. Laufwerk – `crates/vfs`).

## Funktionen

- **Upload** per Drag & Drop (ins ganze Fenster) oder Dateiauswahl, mehrere
  Dateien parallel. Ist links eine Sammlung gewählt, landen Uploads direkt darin.
  **Ordner** (auch im Desktop-Client) werden zu Sammlungen, Unterordner zu
  Untersammlungen – in der gewählten Sammlung bzw. ganz oben; gibt es dort schon
  eine Sammlung gleichen Namens, wird sie weiterverwendet. Versteckte Dateien
  (`.DS_Store`, `Thumbs.db`, …) bleiben außen vor.
  Doppelte Dateien werden am SHA-256-Hash erkannt und nicht doppelt gespeichert.
  Die Upload-Liste nennt dann das vorhandene Dokument; „Eigenes Dokument“ legt
  die Datei trotzdem als eigenes Dokument mit eigenem Namen an (der Inhalt liegt
  weiterhin nur einmal auf dem Server). Im Laufwerk und im Sync-Ordner wird jede
  neue Datei immer ein eigenes Dokument. Text und OCR werden bei gleichem Inhalt
  vom vorhandenen Dokument übernommen statt neu berechnet.
  Gibt es in der Zielsammlung (bzw. im Eingang) schon ein Dokument mit demselben
  Namen – so wie Laufwerk und Sync-Ordner es zeigen, also Titel + Endung, ohne
  Rücksicht auf Groß-/Kleinschreibung –, fragt die Weboberfläche vor dem
  Hochladen: „Als neue Version speichern“ (Vorgabe) oder „Als eigenes Dokument
  hochladen“. Bei mehreren gleichnamigen bekommt das zuletzt geänderte die
  Version. So entstehen keine Doppelgänger wie „Brief (59).pdf“ im Laufwerk.
- **Neue Dokumente** (Knopf „Neu“): leeres Word-Dokument, Excel-Tabelle,
  PowerPoint-Präsentation (16:9), Textdatei oder Markdown-Datei anlegen – in der
  links gewählten Sammlung, sonst im Eingang. Office-Dateien öffnen sich danach
  in Euro-Office (falls eingerichtet, sonst in WordCraft, GridCraft bzw.
  DeckCraft), Text und Markdown im eingebauten Editor.
  Mit Tupfer Designer auch ein neues Tupfer-Projekt (wird beim ersten Speichern
  im Eingang angelegt).
- **Text- und Markdown-Editor**: Textdateien (`.txt`, `.csv`, `.json`, …) und
  Markdown direkt in der Oberfläche bearbeiten („Bearbeiten“ in der
  Detailansicht). Markdown öffnet mit dem Text allein; „Beides“ bzw. „Vorschau“
  zeigt es formatiert (Tabellen, Aufgabenlisten, Fußnoten). Die Ansicht steht in
  der Adresse: `#/text/345?ansicht=vorschau` (bzw. `ansicht=beides`) lässt sich
  kopieren und öffnet direkt die Vorschau. „Speichern“ bzw. Strg+S legt eine neue
  Version an; hat inzwischen jemand anderes gespeichert, wird nachgefragt.
  Noch nicht gespeicherte Änderungen merkt sich der Browser: Wird er geschlossen,
  sind sie beim nächsten Bearbeiten wieder da (mit Hinweis und „Verwerfen“),
  ebenso die Cursorposition. „Schließen ohne Speichern“ verwirft sie, Abmelden
  löscht sie nach Rückfrage.
  Auf dem Smartphone endet der Editor über der Bildschirmtastatur; solange sie
  offen ist, zeigt „Beides“ nur den Text.
  Markdown-Dateien erscheinen in der Detailansicht formatiert und haben einen
  eigenen Dateiart-Filter.
- **Scannen mit der Handy-Kamera** direkt im Browser (Knopf „Scannen“, Kamera-Symbol):
  mehrere Seiten nacheinander aufnehmen, Blattränder werden automatisch erkannt
  und lassen sich mit Lupe von Hand nachziehen; die Seiten werden perspektivisch
  entzerrt, aufgehellt (Filter *Dokument*, *Farbe*, *Graustufen*, *Original*),
  lassen sich drehen, umsortieren und löschen und werden als **eine PDF** hochgeladen
  (danach OCR wie bei jedem Scan). Läuft komplett im Browser, braucht HTTPS; ohne
  Kamerazugriff geht es über die Kamera-App oder Bilder aus der Galerie. Schlägt das Hochladen fehl, geht nichts verloren:
  Die PDF liegt auf dem Gerät, bis der Server sie hat, und wird von selbst nachgeholt, auch nach einem Neustart. Bis dahin
  lässt sie sich auch als Datei speichern. Auch ein angefangener Scan ist ab der ersten Aufnahme gesichert und lässt sich
  später fortsetzen, samt Zuschnitt, Reihenfolge und Titel. Beides bleibt beim Abmelden liegen und erscheint nur bei dem Benutzer, der gescannt hat.
- **Stapel trennen**: Viele Schreiben am Stück gescannt? In der Detailansicht jeder mehrseitigen PDF
  zeigt „Trennen“ alle Seiten mit einem Vorschlag, wo ein neues Dokument beginnt, samt Titel und Datum.
  Alles lässt sich ändern: mit der Schere trennen, mit dem vorigen verbinden, Titel und Datum
  anpassen, Seiten weglassen. Leere Seiten sind schon weggelassen und lassen sich zurückholen; geprüft wird dafür
  auch das Bild, damit Fotos und Handschrift bleiben. Erkennt Büro mehrere Schreiben, weist es im Eingang und in der
  Detailansicht darauf hin. Grundlage ist der erkannte Text: „Seite 1 von 3“, Absender, Anschrift,
  Anrede, Betreff und Datum; leere Rückseiten bleiben beim Schreiben davor. Kassenzettel
  oder Notizen ohne Briefkopf trennt man von Hand. Die neuen Dokumente übernehmen Sammlungen, Tags, Personen, Schläge
  und Tiere; das bisherige kommt auf Wunsch (Vorgabe) in den Papierkorb. Verträge, Aufgaben und
  Freigaben bleiben am bisherigen Dokument. Einstellungen → Wartung → „Stapel suchen“ (nur Verwalter)
  findet Stapel im ganzen Bestand. Ältere PDFs werden dafür im Hintergrund einmal neu gelesen; ihr bisheriger Text
  bleibt, falls der neue schlechter ist.
  **Schon beim Scannen** im Desktop-Client: Während der Scanner läuft, liest der Server die Seiten (gespeichert wird dabei
  nichts), und die Übersicht zeigt, wo ein neues Schreiben beginnt, samt Titel und Datum. Trennstellen lassen sich mit der
  Schere setzen und wieder aufheben; gespeichert wird je Schreiben eine PDF. „Nicht trennen“ macht daraus eine einzige.
  Ohne Verbindung zum Server fehlt nur der Vorschlag. Bei Scannern mit Einzug lassen sich „Beidseitig“ und die Auflösung
  (150 bis 600 dpi, Vorgabe 300) einstellen; das Gerät merkt sich beides.
- **Texterkennung** im Hintergrund:
  - PDF mit Textebene (`pdftotext`), gescannte PDFs und Bilder per **OCR**
    (Tesseract, Deutsch + Englisch). PDFs ohne Textebene, deren Text so erkannt wurde, bekommen
    den Tag **„Scan“** (anderer Name oder aus: `BUERO_SCAN_TAG`).
    Schon vorhandene PDFs prüft Büro nach dem Update einmalig im Hintergrund
  - Word (`.docx`), PowerPoint (`.pptx`), OpenDocument (`.odt`, `.odp`)
  - Excel / Tabellen (`.xlsx`, `.xls`, `.ods`)
  - MuseScore (`.mscz`, `.mscx`): Titel, Komponist und weitere Angaben, Texte in
    den Noten, Instrumente und Liedtext (Silben zu Wörtern zusammengesetzt)
  - Markdown, Text, CSV, HTML, RTF, JSON, …
- **Durchsuchbar machen**: Bei gescannten PDFs legt der gleichnamige Knopf in der Detailansicht den erkannten Text
  unsichtbar über den Scan. Danach lässt er sich auch außerhalb von Büro suchen, markieren und kopieren. Das Ergebnis ist
  eine neue Version, der ursprüngliche Scan bleibt als vorige erhalten. Digital signierte PDFs lässt Büro unverändert,
  ebenso solche, deren Seiten danach anders aussähen (z. B. nachträglich beschnittene).
- **Suche** (Tantivy, typischerweise wenige Millisekunden):
  - Suche während der Eingabe (letztes Wort als Wortanfang)
  - Deutsche Wortstämme (`Rechnungen` findet `Rechnung`), Umlaute egal (`kundigung` = `Kündigung`, `kuendigung` = `Kündigung`)
  - Zusammengeschriebene Namen werden zerlegt: `versiegelte flächen` findet `VersiegelteFlaechen`, `rechnung 2024` findet `Rechnung2024`
  - Automatisch tippfehlertolerant, wenn es keine exakten Treffer gibt
  - Phrasen `"kaution 1500"`, Ausschluss `-kfz`, `OR`, Feldsuche `title:`, `tags:`, `filename:`, `content:` (und `farm:` für Schläge und Tiere, `person:` für Personen)
  - Treffer-Ausschnitte mit Hervorhebung
  - Durchsucht Titel, Dateiname, Notiz, Tags, Personen, Schläge und Tiere, Sammlungsnamen und Inhalt (unterschiedlich gewichtet)
  - Kombinierbar mit Filtern (Sammlung, Tags, Personen, Dateiart, „Eingang“) und Sortierung
- **Offline im Browser**: Einzelne Dokumente („Offline speichern“ in der
  Detailansicht) oder ganze Sammlungen samt Untersammlungen (✎ → „Offline
  verfügbar machen“) werden im Browser gespeichert. Ohne Verbindung startet die
  Oberfläche trotzdem (Service Worker `crates/web/sw.js`), zeigt Sammlungen,
  Liste, Vorschau (auch PDF-, Bild- und Notenansicht) und Download der
  gespeicherten Dokumente; die Suche läuft dann über Titel, Dateiname und
  erkannten Text. Mit Verbindung werden neue und geänderte Dokumente beim Start
  nachgeladen; Übersicht, Speicherbedarf und „Alle löschen“ unter
  Einstellungen → Offline. Word-, Excel- und PowerPoint-Dateien lassen sich
  offline in WordCraft, GridCraft und DeckCraft bearbeiten (wenn der Editor
  vorher einmal mit Verbindung geöffnet war); Gespeichertes wird
  hochgeladen, sobald der Server wieder erreichbar ist – mit einem Hinweis,
  falls sich das Dokument inzwischen auch anderswo geändert hat (siehe
  [Craft-Editoren](#craft-editoren-wordcraft-gridcraft-deckcraft)). Abmelden
  löscht die Offline-Daten (auch noch nicht hochgeladene Speicherungen). Braucht
  HTTPS (oder `localhost`); im Desktop-Client gibt es dafür den Sync-Ordner.
- **Benachrichtigungen (Push)**: Büro meldet sich auf Handy und PC, auch wenn es
  nicht geöffnet ist – bei neuen Blink-Aufnahmen, neuen Dokumenten,
  Aufgaben (Erinnerungen, wenn dir jemand eine zuweist, und morgens um 7 Uhr deutscher Zeit, was neu fällig ist),
  einer Arbeitszeit, die seit über zehn Stunden läuft (Gehen vergessen?),
  und fehlgeschlagener Sicherung nach OneDrive (beim ersten Fehler, dann einmal am
  Tag). Antippen öffnet das Dokument. Einschalten je Gerät unter Einstellungen →
  Benachrichtigungen, dort auch Auswahl der Anlässe und „Test senden“. Neue
  Dokumente werden nach der Texterkennung gemeldet, mehrere in einer Nachricht;
  das Gerät, das sie hochgeladen hat, bekommt keine. Je Gerät lässt sich wählen, aus
  welchen Sammlungen (samt Untersammlungen, dazu der Eingang) neue Dokumente gemeldet
  werden; es zählt, wo sie beim Eintreffen liegen. Benutzer bekommen nur gemeldet, was
  sie sehen dürfen, Sicherungsfehler nur Verwalter. Braucht HTTPS; auf **iPhone
  und iPad** (ab iOS 16.4) muss Büro vorher über „Teilen → Zum Home-Bildschirm“
  installiert sein. Im Desktop-Client gibt es keine Benachrichtigungen.
- **Suche in den Einstellungen**: findet Abschnitte auch über Stichwörter
  (z. B. „imap“, „backup“, „logo“) und springt zur passenden Stelle; Eingabe
  öffnet den ersten Treffer.
- **Als App installierbar** (PWA): im Browser-Menü „App installieren“ bzw. „Zum
  Home-Bildschirm“; der Name kommt aus Einstellungen → Erscheinungsbild.
- **Zurück-Taste und Lesezeichen**: Die Ansicht steht in der Adresse
  (z. B. `#/sammlung/12/dokument/345?q=rechnung`). Die Zurück- und Vor-Taste
  des Browsers (auf dem Handy die Zurück-Geste) wechseln zwischen Sammlungen,
  Übersicht, Suche, Detailansicht, Editoren und Einstellungen; beim Weitertippen
  in der Suche entsteht kein Eintrag pro Buchstabe. Hat ein Editor ungespeicherte
  Änderungen oder der Scanner schon Seiten, fragt „Zurück“ erst nach. Lesezeichen
  und Neuladen landen wieder an derselben Stelle.
- **Neu laden durch Herunterziehen**: Auf Handy und Tablet Dokumentliste, Aufgaben,
  Übersicht oder Papierkorb ganz oben nach unten ziehen und loslassen; Häkchen und
  Filter bleiben erhalten.
- **Mehrfache Gruppierung**:
  - **Sammlungen** sind hierarchisch (beliebig tief) – und ein Dokument kann in
    **beliebig vielen** Sammlungen gleichzeitig liegen (z. B. *Finanzen / Rechnungen*
    **und** *Steuererklärung 2026* **und** *Wohnung*). Filtern nach einer Sammlung
    zeigt deren eigene Dokumente; mit „inkl. Untersammlungen“ auch alles aus
    ihren Untersammlungen.
    In der Seitenleiste ist anfangs nur die oberste Ebene zu sehen; ab mehr
    als fünf Sammlungen hilft ein Suchfeld, eine Sammlung samt Pfad zu finden.
    Sammlungen lassen sich im Baum per Drag & Drop verschieben: auf eine andere
    Sammlung ziehen macht sie zur Untersammlung, auf die Überschrift
    „Sammlungen“ ziehen holt sie nach ganz oben.
  - **Tags** (farbig) zusätzlich, ebenfalls beliebig viele pro Dokument.
  - **Eingang**: alle Dokumente, die noch keiner Sammlung zugeordnet sind.
  - **Vorschläge zum Einsortieren**: Zu Dokumenten im Eingang nennt Büro die Sammlung (und
    Tags), in der ähnliche Dokumente schon liegen, samt Begründung; ✓ sortiert ein, ✕ lehnt ab
    (für dieses Dokument dauerhaft). Büro lernt aus jeder Zuordnung, alles auf dem eigenen
    Server. Ähnlich heißt: gleiche kennzeichnende Wörter, gleicher Absender zählt mehr; die
    Nummer eines [Vertrags](#verträge) im Text genügt, wenn dessen Dokumente beisammen liegen.
    Sammlungen je Jahr („Rechnungen / 2025“) überträgt es auf das Jahr des Dokuments, wenn es
    die Sammlung gibt. Ist das Ergebnis nicht eindeutig oder fehlt der Text, bleibt der Vorschlag aus.
    Von selbst verschiebt Büro nichts. Wie oft die vorgeschlagenen Sammlungen richtig lägen, zeigt
    Einstellungen → Wartung → „Trefferquote prüfen“.
  - **Vorschläge für Vertrag und Personen**, einzeln anzunehmen oder abzulehnen: im Eingang in der
    Liste, für alle Dokumente in der Detailansicht. Den Vertrag erkennt Büro an seiner Nummer
    im Text (ab 5 Zeichen, nur bei genau einem Treffer, nur für Verwalter), Personen am vollen
    Namen („Erika Mustermann“ oder „Mustermann, Erika“; ein Vorname allein genügt nicht). Steht
    kein Name im Text, zählt, wem ähnliche Dokumente zugeordnet sind.
  - **Viele auf einmal**: Im Eingang Dokumente anhaken → „Vorschläge übernehmen“ zeigt die
    vorgeschlagenen Sammlungen mit ihren Dokumenten; Falsches abwählen, den Rest gemeinsam
    übernehmen. Einstellungen → Wartung → „Bestand durchsuchen“ (nur Verwalter) macht dasselbe für
    Verträge und Personen in allen Dokumenten, auch schon einsortierten, aber nur nach
    Vertragsnummer und vollem Namen im Text.
  - Zuordnen per Drag & Drop (Dokument auf Sammlung ziehen), im Detailbereich
    oder für viele Dokumente gleichzeitig (Mehrfachauswahl).
    Markieren wie im Dateimanager: Klick, Strg+Klick (einzeln dazu/weg),
    Umschalt+Klick (Bereich), Pfeiltasten, Pos1/Ende (mit Umschalt erweitern),
    Strg+A. **Leertaste** oder ein Klick auf ein Kästchen hakt alle markierten
    Dokumente an bzw. ab, Eingabe öffnet, Esc hebt die Markierung auf.
    Beide zeigen die Sammlungen als auf- und zuklappbaren Baum mit Suchfeld
    (`finanzen / rech` sucht im ganzen Pfad); in der Detailansicht ist der Weg
    zu den zugeordneten Sammlungen schon aufgeklappt.
- **E-Mails**: `.eml`-Dateien werden ausgelesen (Absender, Empfänger, Betreff,
  Datum, Text); Anhänge werden eigene, mit der Mail verknüpfte Dokumente, und
  zusammengehörige Mails erscheinen als **Konversation**. Mails lassen sich
  per **IMAP** abrufen (Einstellungen → „E-Mails abrufen“, TLS/Port 993,
  mehrere Postfächer): je Ordner „Alle Mails“ (z. B. ein eigener Ordner
  „Büro“) oder „Nur Antworten“ (z. B. „Gesendet“ und Posteingang – nur Mails
  zu Konversationen, die schon in Büro liegen; ältere Antworten werden
  nachgesucht, wenn eine Konversation später dazukommt). Jeder Ordner bekommt
  in der Sammlung des Postfachs automatisch eine eigene **Unter-Sammlung**
  (z. B. „Mails › Posteingang“, „Mails › Gesendet“); wahlweise landen seine
  Mails direkt in der Sammlung des Postfachs oder in einer beliebigen anderen.
  Büro liest nur: nichts wird verschoben oder als gelesen markiert.
- **Bankkonten** (FinTS): Kontostände und Umsätze von Volksbank, Sparkasse und
  anderen deutschen Banken im Bereich „Konten“, mit Suche nach Name, Zweck, IBAN
  oder Betrag. Nur lesend, nur für Verwalter, siehe [Bankkonten](#bankkonten-fints).
- **Verträge** mit Partner, Nummer, Betrag, Laufzeit, Kündigungstag und Dokumenten;
  Buchungen der Bankkonten ordnet Büro ihnen selbst zu, siehe [Verträge](#verträge).
- **Stromverbrauch** von Shelly-Geräten je Stunde, Tag, Monat und Jahr mit Kosten und
  Anteil der einzelnen Verbraucher, siehe [Stromverbrauch](#stromverbrauch-shelly).
- **Personen**: Dokumente, Verträge und Bankkonten einer oder mehreren Personen zuordnen und
  Dokumente danach filtern; auf Wunsch gekoppelt mit einem Benutzer, siehe [Personen](#personen).
- **Arbeitszeit** erfassen: kommen und gehen per Knopf oder nachtragen, auf Wunsch je Projekt,
  Summen je Tag, Woche und Monat, Export für Excel, siehe [Arbeitszeit](#arbeitszeit).
- **Verknüpfungen**: Dokumente lassen sich als **Unterdokument** einem anderen
  unterordnen (Mail-Anhänge automatisch) oder gegenseitig **verweisen** – in der
  Detailansicht unter „Verknüpfungen“ oder per Drag & Drop eines Dokuments auf
  ein anderes. Beim Stöbern erscheinen Unterdokumente aufklappbar unter ihrem
  Dokument, bei Suche oder Filter nach Dateiart/Tag einzeln mit Hinweis.
  Liegt ein Unterdokument in einer Sammlung, in der sein Dokument nicht
  erscheint, steht es dort direkt in der Liste (mit Hinweis auf das Dokument).
  Verschieben in Sammlungen und Löschen fragt, ob Unterdokumente mitgehen.
- **Papierkorb**: Gelöschte Dokumente landen zuerst im Papierkorb (links in der
  Seitenleiste) und lassen sich dort samt Versionen, Sammlungen, Tags und
  Freigaben **wiederherstellen** oder **endgültig löschen**, einzeln, mehrere
  auf einmal oder alle („Papierkorb leeren“). Solange sie dort liegen, fehlen sie
  in Suche, Listen, Laufwerk und Sync-Ordner, und ihre Freigabelinks ruhen. Von
  selbst wird der Papierkorb nicht geleert; sein Inhalt belegt weiter
  Speicherplatz. Sammlungen und Tags löscht Büro ohne Papierkorb (die Dokumente
  bleiben).
- **Versionen**: bearbeitete Dateien als neue Version hochladen; alte Versionen
  bleiben abrufbar.
- **Freigaben**: Links zu einem Dokument oder einer ganzen Sammlung (inkl.
  Untersammlungen) für Leute ohne Zugang – wahlweise mit Passwort, Ablaufdatum
  und (bei Sammlungen) Upload-Möglichkeit, z. B. für den Steuerberater. Links
  lassen sich jederzeit widerrufen; Büro zählt die Aufrufe.
  MuseScore-Dateien lassen sich auf der Freigabeseite direkt **abspielen**
  („Abspielen“ öffnet die Noten-Ansicht, nur lesend). Der Link kann Lied und
  Stimme vorgeben: `/s/<token>?lied=Fasan+tot&stimme=Tenor`. Das Lied per Titel
  oder Dateiname (Groß-/Kleinschreibung, Leerzeichen und `.mscz` egal; sonst
  genügt der Anfang oder ein Teil) oder per `noten=<id>`; ohne beides das erste
  Lied. Stimmen per Name oder Nummer ab 1, mehrere mit Komma; `&andere=leise`
  spielt die übrigen leise mit, `&abspielen=0` startet nicht von selbst. Die
  Wiedergabe beginnt gleich, sobald der Browser es erlaubt – beim ersten Aufruf
  eines Links meist erst nach Antippen von ▶. Solche Links kopiert „🔗 Link
  kopieren“ im Stimmen-Dialog der Ansicht.
- **KI-Zugang (MCP)**: KI-Assistenten wie Claude können unter `/mcp` (Model
  Context Protocol, Streamable HTTP) suchen und erkannten Text lesen –
  standardmäßig nur lesend und nur mit einem Zugangsschlüssel aus den Einstellungen (gilt
  nirgends sonst, jederzeit widerrufbar). Sammlungen lassen sich für den
  KI-Zugang **sperren**: Ihre Dokumente samt Untersammlungen werden nie
  ausgeliefert, auch nicht als Treffer oder in Zählungen – selbst wenn sie
  zusätzlich in anderen Sammlungen liegen. Außerdem lässt sich jeder Schlüssel
  auf **ausgewählte Sammlungen beschränken** (samt Untersammlungen, Knopf neben
  dem Schlüssel): Er sieht dann nur deren Dokumente und Sammlungen – nicht den
  Eingang –, lädt nur dorthin hoch und legt neue Sammlungen nur darunter an;
  die Sperre geht weiterhin vor. Einrichten in Claude Code:
  `claude mcp add --transport http buero https://…/mcp --header "Authorization: Bearer bmcp_…"`
  Die **Originaldatei** eines sichtbaren Dokuments liefert `download_document`
  (Base64, bis 10 MB), größere Dateien `GET /mcp/documents/{id}/file`:
  `curl -OJ -H "Authorization: Bearer bmcp_…" https://…/mcp/documents/123/file`
  – ältere Versionen (aufgelistet in `get_document`) jeweils mit `version`.
  `get_document_links` zeigt über- und untergeordnete sowie verwandte Dokumente.
  Was ein Schlüssel darüber hinaus darf, wird beim Anlegen **einzeln** angehakt
  und lässt sich später in den Einstellungen ändern. Ergänzen, ohne Vorhandenes
  zu ändern: **„Hochladen“** (`upload_document`, Datei als Base64), **„Tags“**
  (`add_tags`, Tags beim Hochladen), **„Einordnen“** (`add_to_collection`, fehlende
  Sammlungen im Pfad werden angelegt) und **„Datum“** (`set_document_dates`, nur wo
  noch keins steht). „Hochladen“ allein ordnet nur neue Dokumente ein, nicht
  bereits vorhandene. Größere Dateien per multipart an `POST /mcp/upload`
  (Felder wie beim normalen Upload, Tags als Namen, fehlende werden angelegt):
  `curl -H "Authorization: Bearer bmcp_…" -F file=@brief.pdf -F tags=jagdhorn https://…/mcp/upload`
  Mit den Häkchen **„Bearbeiten“** und **„Löschen“** darf ein Schlüssel außerdem
  sichtbare Dokumente ändern (`update_document`: Titel, Notiz, Datum, Tags und
  Sammlungen hinzufügen/entfernen) bzw. in den Papierkorb verschieben
  (`delete_documents`, optional samt Unterdokumenten; endgültig löschen und
  wiederherstellen geht nur in Büro selbst). Ein eingeschränkter Schlüssel
  kann ein Dokument dabei nicht aus all seinen freigegebenen Sammlungen nehmen.
  „Bearbeiten“ erlaubt außerdem **neue Versionen** (`upload_version`; große
  Dateien per multipart, Feld `file`, an
  `POST /mcp/documents/{id}/versions?basis=<aktuelle Version>`), **Verknüpfungen**
  (`link_documents`, `unlink_documents`) und das Umbenennen, Verschieben und
  Einfärben von **Sammlungen und Tags** (`update_collection`, `update_tag`);
  „Löschen“ auch `delete_collection` und `delete_tag` (die Dokumente bleiben).
  Ist der Bereich „Betrieb“ eingeschaltet, kommen **Schläge und Tiere** dazu:
  `list_farm_objects`, `farm_overview`, `save_farm_object`,
  `assign_farm_objects`, `delete_farm_object` und der Filter `farm_id` der Suche.
  Tags pflegen und den Betrieb sehen können nur Schlüssel ohne Einschränkung auf
  Sammlungen. Nicht gelöscht wird, woran für den Schlüssel unsichtbare Dokumente
  hängen; die Sperre einer Sammlung lässt sich per MCP nicht ändern.
  Mit **„Aufgaben“** darf ein Schlüssel die Aufgaben der gemeinsamen Listen lesen
  (`list_todos`: samt Notizen und Zuständigen), anlegen (`create_todo`) und abhaken oder
  wieder öffnen (`complete_todos`); ändern, zuweisen und löschen geht nur in Büro. Private
  Listen sieht kein Schlüssel. Das Recht gilt unabhängig von der Einschränkung auf
  Sammlungen; verknüpfte Dokumente, Schläge und Tiere erscheinen nur, wenn der Schlüssel sie sehen darf.
  Die Sammlungsauswahl eines Schlüssels ist ein aufklappbarer Baum mit Suchfeld.
- **Aufgaben** (Bereich „Aufgaben“ in der Navigation): Listen mit Fälligkeit, Stern,
  Teilschritten und Notiz. Feste Ansichten: **Mein Tag** (dafür Vorgemerktes – Sonne an
  der Aufgabe – sowie alles Fällige und Überfällige), Wichtig, Geplant (mit Fälligkeit oder Erinnerung) und Alle
  (`#/aufgaben/mein-tag`, `…/wichtig`, `…/geplant`, `…/alle`, `…/liste/3`).
  Jede Liste lässt sich auch als **Board** zeigen (`#/aufgaben/board/3`): Karten per
  Drag & Drop umsortieren und zwischen Spalten verschieben (auf dem Smartphone über „Spalte“ in der
  geöffneten Aufgabe), eigene Spalten anlegen, umbenennen, umordnen und löschen;
  „Erledigt“ ist immer die letzte Spalte. **Wiederkehrende Aufgaben** (täglich, werktags,
  wöchentlich … jährlich): Abhaken legt die nächste an, samt Teilschritten und
  Verknüpfungen; Versäumtes wird übersprungen. Wer versehentlich abhakt und die Aufgabe
  wieder öffnet, nimmt die neue damit zurück. Eine **Erinnerung** mit Datum und Uhrzeit (deutsche Zeit) kommt als
  Push-Nachricht an den Zuständigen, ohne Zuständigen an alle, die die Aufgabe sehen; nötig sind eingeschaltete
  Benachrichtigungen auf dem Gerät. In der Nachricht hakt **„Erledigt“** die Aufgabe ab und **„In 1 Stunde“** erinnert dich
  (nur dich) noch einmal, beides ohne Büro zu öffnen; wo der Browser keine Knöpfe zeigt (z. B. auf dem iPhone), öffnet Antippen die
  Aufgabe. Bei wiederkehrenden Aufgaben wandert die Erinnerung mit. Aufgaben lassen sich – freiwillig – mit
  beliebig vielen **Dokumenten, Schlägen und Tieren verknüpfen**; umgekehrt zeigen die
  Detailansicht eines Dokuments und das Formular eines Schlags bzw. Tiers ihre Aufgaben
  und legen dort neue an. Dokumente im Papierkorb sind solange ausgeblendet, bei
  endgültig Gelöschtem bleibt die Aufgabe ohne Verknüpfung stehen. Die Übersicht zeigt, was
  heute ansteht. Gibt es Benutzer, hat jede Aufgabe auf Wunsch einen **Zuständigen**, auch die Hauptanmeldung („Mir
  zugewiesen“, `#/aufgaben/mir`); „Mein Tag“ gilt je Person, Fälliges erscheint dort nur
  beim Zuständigen bzw. ohne Zuständigen bei allen. Listen, Aufgaben und Stern sind gemeinsam,
  außer in **privaten Listen** (Häkchen beim Anlegen oder „Privat machen“ im Menü der Liste): Die
  sieht nur, wem sie gehören, auch Verwalter nicht; sie stehen aber in jeder Datensicherung und werden mit dem Benutzer gelöscht.
  Listen lassen sich im Menü der Liste zu **Gruppen** zusammenfassen, die in der Seitenleiste auf- und zuklappen; eine Gruppe
  verschwindet mit ihrer letzten Liste.
  Mindestens eine Liste bleibt gemeinsam; gemeinsame Listen löschen oder privat machen dürfen nur Verwalter.
  Die **Suche** über den Aufgaben (Taste `/`) findet Wörter in Titel, Notiz, Teilschritten, Liste, Zuständigem und
  Verknüpftem; passen Aufgaben zu einer Dokumentsuche, steht das über deren Treffern. Geladen werden alle offenen und die letzten 500 erledigten Aufgaben.
  **Import aus Microsoft To Do** (Einstellungen → Aufgaben): Listen auswählen und mit Notizen, Teilschritten,
  Fälligkeit, Erinnerung, Wiederholung und Stern übernehmen, auf Wunsch auch Erledigtes. Es braucht dieselbe App-Registrierung wie die
  [Sicherung nach OneDrive](#sicherung-nach-onedrive); Büro darf die Aufgaben nur lesen und speichert den Zugang nicht. Schon
  Importiertes wird übersprungen. Wiederholungen, die Büro so nicht kennt (z. B. montags und freitags),
  stehen in der Notiz; Anhänge und „Mein Tag“ bleiben zurück.
  **Aufgaben aus einem Foto** (Kamera-Symbol über den Aufgaben, `#/aufgaben/alle/foto`): Zettel aufnehmen oder Bild wählen,
  Vorschläge prüfen und anlegen; jede Zeile wird eine Aufgabe. Das Foto verlässt den Server nicht und wird nicht gespeichert:
  Gedrucktes liest Tesseract, **Handschrift** ein eingebautes Modell für heutige deutsche Handschrift (nicht für Sütterlin
  oder Kurrent; Herkunft: `crates/server/models/README.md`). `BUERO_OCR=false` schaltet beides ab.
- **Benutzer** (Einstellungen → Benutzer): Zugänge mit Namen und eigenem Passwort, dazu
  bleibt die **Hauptanmeldung** ohne Namen mit `BUERO_PASSWORD` bestehen. **Verwalter** –
  immer auch die Hauptanmeldung – sehen alles und dürfen außerdem Benutzer, Erscheinungsbild,
  Postfächer, Kameras, HI-Tier, KI-Zugang, Datensicherung und Wartung. Benutzer lassen sich
  umbenennen, sperren und löschen und bekommen bei Bedarf ein neues Passwort; ihr Passwort
  ändern sie selbst unter Einstellungen → Allgemein.
- **Rechte je Sammlung**: Ein Benutzer sieht alles oder nur ausgewählte Sammlungen, jeweils
  samt Untersammlungen, zum **Lesen** oder zum **Bearbeiten**. Mit Auswahl gilt:
  - Sichtbar ist ein Dokument, sobald es in einer freigegebenen Sammlung liegt – auch wenn es
    zusätzlich in anderen liegt. Der Eingang und alles Übrige bleiben unsichtbar, auch in Suche,
    Übersicht, Verknüpfungen, Laufwerk und Sync-Ordner.
  - Neue Dokumente kommen immer in eine bearbeitbare Sammlung. Aus der letzten Sammlung
    lässt sich ein Dokument nicht nehmen, nur löschen; im Laufwerk und Sync-Ordner kommt es
    dabei in den Papierkorb (Desktop-Programm aktualisieren).
  - Löschen und wiederherstellen geht nur, wenn alle Sammlungen des Dokuments bearbeitbar
    sind; endgültig löschen nie.
  - Untersammlungen lassen sich anlegen und ändern, die freigegebene Sammlung selbst nicht.
  - **Gemeinsam bleiben** Aufgaben (Titel, Notizen; außer in privaten Listen), Schläge, Tiere und die Namen der Personen; verknüpfte Dokumente
    erscheinen nur, wenn man sie sehen darf.
- **Verlauf**: Büro zeichnet auf, **wer wann was geändert hat** – Dokumente (Titel, Datum, Sammlungen, Tags,
  Verknüpfungen, Versionen, Freigabelinks, Papierkorb), Sammlungen, Tags, Schläge und Tiere, Personen, Aufgaben, Benutzer,
  Verträge (auch Dokumente und Erkennungsmerkmale) und Bankzugänge.
  Dokumente, Aufgaben und Verträge zeigen ihren Verlauf ganz unten zum Aufklappen, für alle, die sie sehen; Namen von
  Sammlungen und Dokumenten, die man nicht sehen darf, fehlen darin. **Alles zusammen** mit Suche und Filter
  sehen Verwalter unter Einstellungen → Verlauf, auch endgültig Gelöschtes. Als Person erscheint der Benutzer, „Hauptanmeldung“,
  „KI-Zugang“ mit Namen des Schlüssels, „Postfach“, „Kamera“, „Freigabelink“ oder „Büro (automatisch)“ (Titel aus dem Inhalt, Mail-Anhänge).
  Von Notizen, Teilschritten, Passwörtern, PINs, Kontaktdaten und weiteren Angaben der Personen steht nur da, dass sie geändert wurden; private Aufgabenlisten,
  „Mein Tag“, die Zuordnung einzelner Buchungen und Einstellungen wie Postfächer oder KI-Schlüssel werden nicht aufgezeichnet. Einträge gibt es ab der Version, die den Verlauf
  einführt; sie bleiben dauerhaft und sind Teil der Datensicherung.
- **Datensicherung**: Backup als tar-Archiv herunterladen und wieder einspielen,
  direkt in der Oberfläche; auf Wunsch automatisch täglich oder wöchentlich nach
  **OneDrive** (siehe [Sicherung nach OneDrive](#sicherung-nach-onedrive)).
- **Landwirtschaft: Schläge und Tiere** (Bereich „Betrieb“; einschalten unter
  Einstellungen → Betrieb, standardmäßig aus): Dokumente lassen sich **Schlägen** (Feldstücke mit Feldblock/FLIK,
  Fläche und Kultur) und **Tieren** (Ohrmarke, Tierart/Rasse, Geschlecht,
  Geburtsdatum) zuordnen – z. B. Bodenproben und Lieferscheine einem Schlag,
  Tierarztrechnungen und Pässe einem Tier. Ein Dokument kann zu beliebig vielen
  gehören. Zuordnen in der Detailansicht (Name oder Ohrmarke eintippen, Neues
  wird auf Nachfrage angelegt), per Mehrfachauswahl oder per Drag & Drop auf
  den Eintrag in der Seitenleiste. Dort erscheinen „Schläge“ und „Tiere“ zum
  Filtern (mehrere = UND, kombinierbar mit Suche, Sammlung und Tags; ab mehr als
  acht Einträgen mit Suchfeld, Adresse z. B. `#/?bezug=3,7`). Die Suche findet
  Dokumente auch über Name und Nummer, Ohrmarken auch ohne Leerzeichen
  (`DE0123456789`), Feldsuche `farm:`. Abgegebene Schläge und abgegangene Tiere
  bleiben mit ihren Dokumenten erhalten, verschwinden aber aus der Seitenleiste.
  Eingeschaltet wird unter Einstellungen → Betrieb; verwaltet wird im eigenen
  **Bereich „Betrieb“** in der Navigation mit den Reitern Übersicht, Schläge,
  Tiere und Import/Export (`#/betrieb`, `#/betrieb/schlaege`, `#/betrieb/tiere`,
  `#/betrieb/austausch`). Schläge und Tiere stehen dort als Tabelle (suchen,
  nach jeder Spalte sortieren, anlegen, bearbeiten, löschen, Gesamtfläche);
  die API liegt unter `/api/farm`.
  **Import/Export**: Schläge und Tiere aus CSV (Semikolon, Komma oder Tab;
  UTF-8 oder Windows-1252) oder Excel/OpenDocument übernehmen – die Spalten
  werden an den Überschriften erkannt, passend z. B. für den
  Bestandsregister-Auszug aus **HI-Tier** (LOM, Geburtsdatum, Geschlecht 1/2,
  Rasse, Abgangsdatum), das Flächen- bzw. Schlagverzeichnis aus dem
  **Agrarantrag** (Schlag-Nr., Name, FLIK, Fläche in ha/a/m², Kultur oder
  Nutzcode) und den Export von Herden- und Ackerschlagprogrammen. Erst zeigt
  eine Vorschau, was neu angelegt, geändert oder wegen Fehlern übersprungen
  wird, dann wird übernommen. Tiere werden an der Ohrmarke wiedererkannt,
  Schläge am Namen; leere Zellen ändern nichts. Herunterladen als CSV für Excel
  (lässt sich bearbeitet wieder einlesen). API: `POST /api/farm/import?kind=field|animal&apply=0|1`
  (Datei als Anfragekörper), `GET /api/farm/export/{field|animal}`.
  **HI-Tier direkt**: Unter Import/Export lässt sich der Rinderbestand ohne
  Umweg über eine Datei aus HI-Tier abrufen (REST-Schnittstelle v2,
  Bestandsregister `#BESTREG`): Betriebsnummer, Mitbenutzerkennung und PIN
  eintragen (die PIN wahlweise auf dem Server speichern oder bei jedem Abruf
  eingeben, wahlweise Testsystem). Ohne Datum kommt der heutige Bestand, mit
  Datum auch die seitdem abgegangenen Tiere (werden als abgegangen markiert;
  vorbelegt mit dem Tag der letzten Übernahme). Danach dieselbe Vorschau wie
  beim Datei-Import. Eigene Namen, Notizen und Tierarten bleiben erhalten.
  **Täglich automatisch** (nur mit gespeicherter PIN): ab einer wählbaren
  Uhrzeit (deutsche Zeit, Sommer-/Winterzeit berücksichtigt) einmal am Tag
  abrufen und ohne Vorschau übernehmen – Abgänge seit dem letzten übernommenen
  Abruf eingeschlossen. Ergebnis bzw. Fehler des letzten Laufs stehen unter
  Import/Export. Ist HI-Tier nicht erreichbar, wird stündlich erneut versucht;
  lehnt HI-Tier die Anmeldung ab, erst am nächsten Tag (damit die PIN nicht
  gesperrt wird). Scheitert ein täglicher Lauf, erscheint über jeder Ansicht
  ein Hinweis (wegklickbar, verschwindet auch nach dem nächsten erfolgreichen
  Lauf) und „Betrieb“ in der Seitenleiste bekommt einen roten Punkt; die
  Betriebs-Übersicht zeigt Zeitpunkt und Ergebnis des letzten Laufs.
  HI-Tier setzt für die Nutzung der Schnittstelle eine Registrierung voraus
  (Nutzungsvereinbarung an technik@hi-tier.de). Der Server braucht Zugang zu
  `www.hi-tier.de` (und den gleichwertigen `www1`–`www4`). API:
  `GET`/`PUT /api/farm/hit`, `POST /api/farm/hit/fetch`.
  Die **Betriebs-Übersicht** (Reiter „Übersicht“, `#/betrieb`)
  zeigt Schläge, Gesamtfläche und Fläche je Kultur, den Tierbestand je Art
  (weiblich, männlich, kastriert, unter einem Jahr), Schläge und Tiere ohne
  Dokumente (Klick filtert die Liste), die zuletzt zugeordneten Dokumente und
  neue Dokumente der letzten 30 Tage ohne Schlag oder Tier – diese lassen sich
  direkt auf einen Eintrag in der Seitenleiste ziehen. Daten:
  `GET /api/farm/dashboard`.
  Dazu kommen **Wetter** und **Nachrichten**: Vorhersage für sieben Tage
  (Temperatur, Frost, Niederschlag, Böen) und amtliche Warnungen des Deutschen
  Wetterdienstes für den gewählten Ort („Ort wählen“, nur Verwalter), darunter die neuesten
  Meldungen aus frei wählbaren RSS-/Atom-Feeds („Quellen ändern“, nur Verwalter; vorgegeben sind
  agrarheute und topagrar). Abgerufen wird vom Server, höchstens alle 30 Minuten
  und nur, wenn die Übersicht offen ist; er braucht dafür Zugang zu
  `api.brightsky.dev` ([Bright Sky](https://brightsky.dev), bekommt nur auf rund
  1 km gerundete Koordinaten), `nominatim.openstreetmap.org` (nur bei der
  Ortssuche) und den Feeds. API: `GET /api/farm/weather`, `GET /api/farm/places`,
  `PUT /api/farm/weather/place`, `GET /api/farm/news`, `PUT /api/farm/news/feeds`.
- **Kamera-Aufnahmen auf Zuruf** (Blink): Ein Aufruf vom Handy (oder einem
  anderen Gerät) lässt einen Helfer im Heimnetz die Live-Ansicht einer Blink-Kamera kurz aufnehmen – Länge
  einstellbar, Standard 10 Sekunden – und legt das Video in einer wählbaren
  Sammlung ab. Funktioniert ohne Blink-Abo, siehe [Blink-Kameras](#blink-kameras).
- **Bearbeiten mit Euro-Office** (OnlyOffice-kompatibel): Word-, Excel- und
  PowerPoint-Dateien sowie OpenDocument direkt im Browser bearbeiten. Beim
  Schließen (oder mit „Speichern“) legt Büro eine neue Version an.
- **Bearbeiten mit WordCraft, GridCraft und DeckCraft**: Word-, Excel- und
  PowerPoint-Dateien ohne eigenen Document Server direkt im Browser bearbeiten –
  ergänzend zu Euro-Office und auch offline. „Speichern“ legt eine neue Version
  an. Der Server lädt die Editoren selbst und hält sie aktuell
  (siehe [Craft-Editoren](#craft-editoren-wordcraft-gridcraft-deckcraft)).
- **Bearbeiten mit dem Tupfer Designer**: tiptoi-Projekte (`.tupfer`) direkt im
  Browser bearbeiten ([Tupfer](https://github.com/ManniManfred/Tupfer), lädt
  der Server selbst). „Speichern“ im Designer legt eine neue Version an; hat
  inzwischen jemand anderes gespeichert, fragt der Designer nach.
- **Noten lesen** (MuseScore, `.mscz`/`.mscx`): „Noten lesen“ in der
  Detailansicht oder bei einer Sammlung öffnet die Noten im Vollbild, gesetzt
  mit der Notenschrift Leland, anfangs ohne Vollbild. Geblättert wird
  **seitenweise** oder – umschaltbar, die Wahl bleibt gespeichert – **System für
  System** (auch über Seitengrenzen) per Wischen, Pfeiltasten, Mausrad, Bluetooth-Blätterpedal oder
  Handbewegung vor der Frontkamera; Wischen nach oben/unten wechselt zum
  nächsten Lied der Sammlung (nach Titel sortiert). **Zoom** mit zwei Fingern,
  Doppeltippen, Strg+Mausrad, den Knöpfen −/+ oder den Tasten `+` `-` `0`; der
  Ausschnitt lässt sich ziehen, Blättern geht erst bis zum Seitenende nach
  unten, und beim Abspielen folgt er dem Takt. Abspielen mit markiertem
  Takt und automatischem Weiterblättern, Taktbereiche in Schleife, einzelne
  Stimmen, eigene Stimme farbig hervorheben. Die Ansicht stammt aus dem
  [NotenLeser](https://github.com/ManniManfred/NotenLeser) (`crates/web/notenleser/`).
  **Bearbeiten** (in der Detailansicht oder ✎ in den Noten, MuseScore 3/4): Note oder Pause antippen, dann Tonhöhe
  (C–H, ↑/↓ Halbton, Strg+↑/↓ Oktave, enharmonisch verwechseln), Länge (1–7,
  Punktierung; Pausen füllen auf, längere Noten verdrängen die folgenden),
  Akkordtöne, Haltebögen, Pause statt Note, Takte einfügen/löschen und Titel
  ändern, mit Rückgängig/Wiederholen. **Liedtext** (L) wird Silbe für Silbe
  unter die gewählte Note getippt, je Strophe: Leertaste geht zur nächsten
  Note, `-` trennt Silben, eingefügte Zeilen („Wa-chet auf“) verteilen sich.
  **Texte** über und unter den Noten, Studierzeichen, **Tempo** sowie Komponist,
  Textdichter und weitere Angaben. **Dynamik**, Staccato, Tenuto, Akzente und
  Fermaten; Bindebögen (S) und Gabeln (`<` `>`) von der gewählten bis zur
  danach angetippten Note. **Tonart** und **Taktart** ab dem gewählten Takt;
  bei der Taktart werden die Takte neu aufgeteilt, Noten über einem Taktstrich
  bekommen Haltebögen. **Triolen** (R) und Duolen; eine Länge, die nicht mehr
  in den Takt passt, geht mit Haltebogen im nächsten weiter. Geändert wird die MuseScore-Datei selbst,
  alles Übrige (Layout, Texte, Einstellungen, Einzelstimmen) bleibt erhalten;
  „Speichern“ bzw. Strg+S legt eine neue Version an (mit neuem Vorschaubild).
  Die Detailansicht und Freigaben einer einzelnen Datei zeigen die Noten außerdem
  direkt als **Vorschau** (alle Seiten zum Rollen); das Vorschaubild in Listen
  stammt aus der `.mscz`-Datei, sofern MuseScore dort eins abgelegt hat.
- **Eigener Titel und eigenes Logo** (Einstellungen → Erscheinungsbild): statt
  „Büro“ und dem Ordner-Symbol – in der Seitenleiste, bei der Anmeldung, auf
  Freigabeseiten, im Fenstertitel und als Favicon. Logo als PNG, JPEG, WebP, GIF
  oder SVG (höchstens 512 KB); beides liegt in der Datenbank und ist damit im
  Backup enthalten.
- **PDF-Ansicht** (pdf.js) für PDFs, Office-Vorschauen und Freigabelinks: Seite
  für Seite, **Wischen** (oder Tippen an den Rand, Pfeiltasten, Bild ↑/↓) blättert,
  **Vollbild** mit ausblendenden Leisten (dort blättert auch das Mausrad),
  Aufziehen mit zwei Fingern, Doppeltippen oder Strg+Mausrad vergrößert,
  Drehen, Seitenübersicht mit Vorschaubildern, Sprung zu einer Seitenzahl; die
  zuletzt gelesene Seite merkt sich der Browser je Dokument.
- **Vollbild** für jedes Dokument (Knopf über der Vorschau): PDFs in der
  PDF-Ansicht, Bilder und Videos in der Diashow, MuseScore-Dateien in der
  Noten-Ansicht, alles Übrige als Vorschau; ohne Vorschau der erkannte Text.
- **Diashow** für Bilder und Videos (Knopf „Diashow“ über der Liste, in der
  Detailansicht und auf Freigabeseiten): alle Bilder und Videos der angezeigten
  Liste (Sammlung, Suche, Filter, Sortierung) im Vollbild. Wischen, Tippen an den
  Rand oder Pfeiltasten wechseln, Leertaste startet/hält den automatischen
  Wechsel (3 s bis 1 min je Bild), Videos laufen bis zum Ende; zufällige
  Reihenfolge, Zoom mit zwei Fingern/Doppeltippen, nach unten wischen schließt.
  Der Bildschirm bleibt während der Diashow an.
- **Breite der Bereiche** einstellbar: die Trennlinien zwischen Seitenleiste,
  Dokumentliste und Detailansicht lassen sich ziehen (oder per Tabulator
  ansteuern und mit ←/→ verschieben), Doppelklick bzw. Eingabe setzt sie zurück.
  Der Browser merkt sich die Einstellung.
- Vorschau (PDF, Bilder, Text), Vorschaubilder in der Liste, Dokumentdatum,
  Notizen, Hell/Dunkel-Modus, Tastenkürzel (`/` = Suche, `Esc` = schließen).

## Installation auf CapRover

1. In CapRover eine neue App anlegen, z. B. `buero`, **„Has Persistent Data“ aktivieren**.
2. Unter *App Configs*:
   - **Persistent Directories**: Pfad in der App `/data` → Label z. B. `buero-data`
   - **Environment Variables**: `BUERO_PASSWORD=<dein-langes-passwort>`
   - Container HTTP Port: `80` (Standard)
3. Unter *HTTP Settings* HTTPS aktivieren und erzwingen. Für große Uploads ggf.
   in der NGINX-Konfiguration `client_max_body_size 1024m;` setzen. Der
   Desktop-Client (Sync-Ordner, Laufwerk) lädt Dateien über 64 MB in Stücken
   hoch und kommt deshalb auch mit kleinerer Grenze aus; für ihn zählt nur
   `BUERO_MAX_UPLOAD_MB`.
4. Deployen – siehe nächster Abschnitt.

### Kontinuierliches Deployment (empfohlen)

Gebaut und ausgerollt wird **nur bei einem Versions-Tag** (`v*`): GitHub
Actions baut dann das Image (`ghcr.io/mannimanfred/buero:v1.2.3`, zusätzlich
`:1.2` und `:latest`) und rollt es automatisch auf CapRover aus – ohne auf den
Desktop-Client zu warten, der parallel entsteht und als GitHub-Release
veröffentlicht wird (`.github/workflows/release.yml`). Normale Pushes auf `master` lösen nichts aus (außer einer neuen Version in `Cargo.toml`, siehe unten).
Der CapRover-Server muss nichts kompilieren.

Neue Version veröffentlichen:

```bash
git tag v0.2.0
git push origin v0.2.0
```

(oder auf GitHub unter *Releases → Draft a new release* einen neuen Tag
anlegen). Derselbe Tag baut auch die Desktop-Installer und veröffentlicht sie
als GitHub-Release.

Einfacher: die Version in `Cargo.toml` (`[workspace.package]`) hochzählen und auf
`master` pushen. `.github/workflows/version-tag.yml` legt dann das Tag `v<Version>`
an und startet den Release selbst (ohne zusätzliches Token; gibt es das Tag schon,
passiert nichts). Hat ein CapRover-Environment eine Beschränkung auf Branches oder
Tags, muss es dafür auch `master` erlauben.

Einmalige Einrichtung:

1. **Image öffentlich machen**: GitHub → Profil → *Packages* → `buero` →
   *Package settings* → *Change visibility* → *Public*. (Das Paket erscheint
   nach dem ersten Workflow-Lauf.) Alternativ privat lassen und in CapRover
   unter *Cluster* → *Docker Registries* `ghcr.io` mit GitHub-Benutzername und
   einem Personal Access Token (Recht `read:packages`) eintragen.
2. **App-Token in CapRover**: App `buero` → *Deployment* → *Method 1: Official
   CLI* → *Enable App Token* → Token kopieren.
3. **Secrets in GitHub**: Repository → *Settings* → *Secrets and variables* →
   *Actions* → *New repository secret*:

   | Secret | Beispiel |
   |---|---|
   | `CAPROVER_SERVER` | `https://captain.deine-domain.de` |
   | `CAPROVER_APP` | `buero` |
   | `CAPROVER_APP_TOKEN` | Token aus Schritt 2 |

4. Einen Tag pushen (siehe oben). Einen bestehenden Tag erneut ausrollen:
   *Actions* → *Docker-Image & CapRover-Deploy* → *Run workflow* und dort
   unter *Use workflow from* den Tag auswählen.

Jedes Deployment verwendet das Image mit der Versionsnummer, in CapRover ist
so unter *Deployment* jede Version nachvollziehbar und per *Revert*
zurückrollbar. Fehlen die Secrets, wird nur das Image gebaut.

**Weitere CapRover-Instanzen** werden bei jedem Release mit demselben Image
parallel aktualisiert:

1. Auf der weiteren Instanz die App wie oben einrichten (eigenes
   `BUERO_PASSWORD`, Persistent Directory `/data`) und ihr App-Token
   aktivieren. Bei privatem Image dort ebenfalls `ghcr.io` als Registry eintragen.
2. GitHub → *Settings* → *Environments* → *New environment*, z. B.
   `zweite-instanz`, und dort die drei Secrets `CAPROVER_SERVER`,
   `CAPROVER_APP` und `CAPROVER_APP_TOKEN` der weiteren Instanz anlegen.
3. *Settings* → *Secrets and variables* → *Actions* → Reiter *Variables* →
   Variable `CAPROVER_TARGETS` mit dem Wert `["production","zweite-instanz"]`.

Ohne diese Variable wird nur `production` ausgerollt. Jede Instanz hat einen
eigenen Job (`deploy (…)`); schlägt einer fehl, laufen die anderen weiter.

Alternativ ohne GitHub Actions: `caprover deploy` im Projektordner baut über
`captain-definition` + `Dockerfile` direkt auf dem Server (braucht einige
Minuten und ca. 2–4 GB RAM).

### Konfiguration (Umgebungsvariablen)

| Variable | Standard | Bedeutung |
|---|---|---|
| `BUERO_PASSWORD` | – | Passwort für die Anmeldung. **Ohne** ist die App offen erreichbar! |
| `BUERO_DATA_DIR` | `/data` (Docker) | Datenbank, Dateien, Suchindex, Vorschaubilder |
| `PORT` / `BUERO_BIND` | `80` / `0.0.0.0:$PORT` | Adresse des HTTP-Servers |
| `BUERO_OCR` | `true` | Texterkennung für Scans/Bilder an/aus |
| `BUERO_OCR_LANG` | `deu+eng` | Tesseract-Sprachen |
| `BUERO_SCAN_TAG` | `Scan` | Tag für PDFs, deren Text per OCR erkannt wurde; `off` = keinen vergeben |
| `BUERO_MAX_UPLOAD_MB` | `1024` | Maximale Dateigröße |
| `BUERO_SHARE_MAX_UPLOAD_MB` | `100` | Maximale Dateigröße beim Hochladen über einen Freigabelink |
| `BUERO_SHARE_UPLOADS_PER_HOUR` | `50` | Höchstens so viele Dateien pro Stunde und Freigabelink |
| `BUERO_OCR_MAX_PAGES` | `100` | Bei gescannten PDFs höchstens so viele Seiten per OCR erkennen |
| `BUERO_WORKERS` | CPU-Kerne (max. 8) | Parallele Verarbeitung (Text/OCR) |
| `BUERO_SESSION_DAYS` | `90` | Gültigkeit einer Anmeldung |
| `BUERO_PUBLIC_URL` | aus Anfrage | Öffentliche Adresse, z. B. `https://buero.example.com` – für Euro-Office empfohlen |
| `BUERO_OFFICE_URL` | – | Adresse des Euro-Office/OnlyOffice Document Servers, z. B. `https://eurooffice.example.com` |
| `BUERO_OFFICE_JWT_SECRET` | – | JWT-Schlüssel des Document Servers (dort `JWT_SECRET`) |
| `BUERO_DESKTOP_DIR` | `/app/desktop` (Docker) | Eigene Installationsdateien des Desktop-Clients (statt GitHub), werden unter `/desktop/` angeboten |
| `BUERO_DESKTOP_REPO` | `ManniManfred/Buero` | GitHub-Repository, dessen Release zur Server-Version die Desktop-Installer liefert; `off` = aus |
| `BUERO_NOTENLESER_SOUNDS_DIR` | `/app/notenleser-sounds` (Docker) | Klänge für die Wiedergabe in der Noten-Ansicht, werden unter `/notenleser/sounds/` ausgeliefert. Fehlen sie, klingt die Wiedergabe synthetisch |
| `BUERO_TUPFER_DIR` | `/app/tupfer` (Docker, leer) | Eigene Web-Version des Tupfer Designers (mit `VERSION`), wird unter `/tupfer/` ausgeliefert, sofern keine neuere nachgeladen ist |
| `BUERO_CRAFT_DIR` | `/app/craft` (Docker, leer) | Eigene Web-Versionen von WordCraft, GridCraft und DeckCraft (`<app>/` mit `VERSION`) |
| `BUERO_WEBAPP_UPDATES` | `6` | Alle so viele Stunden nach neuen Releases der Editoren (Craft, Tupfer) suchen und sie nachladen; `off` = aus (dann fehlen die Editoren, sofern sie nicht selbst abgelegt sind) |
| `BUERO_WEBAPP_PIN` | – | Feste Versionen bzw. abgeschaltete Editoren, z. B. `wordcraft=0.21.0,deckcraft=off` |
| `BUERO_WEATHER_URL` | `https://api.brightsky.dev` | Wettervorhersage der Betriebs-Übersicht (z. B. eigene Bright-Sky-Instanz) |
| `BUERO_GEOCODER_URL` | `https://nominatim.openstreetmap.org` | Ortssuche für die Wettervorhersage (Nominatim) |

### Sicherheit

- **Passwort**: `BUERO_PASSWORD` schützt alles – ein langes Zufallspasswort
  (20+ Zeichen) verwenden. Nach 5 Fehlversuchen wird die IP-Adresse gesperrt
  (30 s, dann immer länger bis 1 h); parallele Versuche einer Adresse werden
  abgelehnt. Hinter CapRover/nginx zählt die echte Adresse aus `X-Forwarded-For`.
  Dasselbe gilt für Passwörter von Freigabelinks (gespeichert als Argon2-Hash).
- **Benutzer**: eigene Passwörter (mindestens 8 Zeichen, gespeichert als Argon2-Hash) mit
  derselben Sperre nach Fehlversuchen. Sperren, Löschen oder ein neues Passwort vom
  Verwalter beenden alle Anmeldungen des Benutzers sofort; Gesperrte und Gelöschte
  können auch mit noch offenen Datei-Links nichts mehr abrufen. Rechte je Sammlung
  prüft der Server bei jeder Anfrage, Änderungen gelten sofort. Bereits heruntergeladene,
  offline gespeicherte oder in Euro-Office geöffnete Dokumente holt das nicht zurück.
  Über die Suche lässt sich erraten, ob ein sichtbares Dokument auch in einer unsichtbaren
  Sammlung mit einem bestimmten Namen liegt. Ohne `BUERO_PASSWORD` ist Büro offen, dann
  lassen sich keine Benutzer anlegen. Freigabelinks und KI-Schlüssel gehören keinem
  Benutzer und gelten nach dessen Löschen weiter.
- **Abmelden**: Wird `BUERO_PASSWORD` geändert, sind beim nächsten Start alle
  Anmeldungen beendet. In den Einstellungen meldet „Überall abmelden“ als Verwalter alle
  Geräte aller Benutzer ab, sonst nur die eigenen.
- **Keine Zugangsdaten in URLs**: Vorschau, Vorschaubilder und Downloads nutzen
  einen Datei-Schlüssel, der nur Dateien lesen kann und nach 6–12 Stunden
  abläuft; der Backup-Download einen 5 Minuten gültigen Link.
- **Freigabelinks mit Upload**: Dateigröße und Anzahl pro Stunde sind begrenzt
  (siehe oben). Ob eine Datei schon vorhanden war, erfährt der Hochladende nicht.
- **Dateiverarbeitung**: Zeitlimits für pdftotext/pdftoppm/tesseract, OCR nur
  für die ersten `BUERO_OCR_MAX_PAGES` Seiten, Schutz vor „Zip-Bomben“ in
  Office-Dateien.
- **Browser**: Content-Security-Policy, Einbetten nur durch die eigene Seite,
  API-Aufrufe aus fremden Webseiten (CORS) nur für den Desktop-Client.
- **Benachrichtigungen** laufen über den Push-Dienst des jeweiligen Browsers
  (Google, Apple, Mozilla, Microsoft), den der Server per HTTPS erreichen muss.
  Der Inhalt ist für das Gerät verschlüsselt (RFC 8291). Die Knöpfe in einer Erinnerung brauchen keine Anmeldung:
  Ihr Schlüssel steckt in der Nachricht, gilt nur für diese eine Aufgabe, höchstens sieben Tage und nur, solange das
  Gerät angemeldet ist. Abmelden, „Überall
  abmelden“, Sperren und ein geändertes Passwort beenden sie auf den betroffenen Geräten.
- **Docker**: Der Server läuft als Benutzer `buero`, nicht als root. Beim
  ersten Start nach dem Update übernimmt er den Datenordner (`chown`).
- **Backups** enthalten alle Dokumente und `secret.key` unverschlüsselt – so
  sicher aufbewahren wie den Server selbst. Das gilt auch für die Sicherung nach
  OneDrive, solange dort keine Verschlüsselung eingeschaltet ist. Der Zugang dazu liegt nur in `/data/onedrive.json` und gehört nicht
  zum Backup.

### Euro-Office anbinden

1. In der CapRover-App von Euro-Office den Wert der Umgebungsvariable
   `JWT_SECRET` nachsehen (ist er nicht gesetzt, dort einen langen Zufallswert
   eintragen und neu starten).
2. In der Büro-App setzen:
   `BUERO_OFFICE_URL=https://eurooffice.example.com`,
   `BUERO_OFFICE_JWT_SECRET=<derselbe Wert>`,
   `BUERO_PUBLIC_URL=https://buero.example.com`.
3. Der Document Server muss Büro unter `BUERO_PUBLIC_URL` erreichen können
   (er lädt darüber die Datei und meldet Änderungen zurück).

Im Detailbereich erscheint dann „Bearbeiten“. Gespeichert wird beim Schließen
des Editors (nach wenigen Sekunden) oder sofort mit dem Speichern-Knopf in
Euro-Office – jeweils als neue Version.

### Bankkonten (FinTS)

1. **Produkt-ID besorgen**: Banken antworten nur registrierten Programmen. Die
   [Registrierung bei der Deutschen Kreditwirtschaft](https://www.fints.org/de/hersteller/produktregistrierung)
   ist kostenlos und kann einige Tage dauern. Die ID unter Einstellungen → Bankkonten eintragen.
2. **Bank hinzufügen**: nach Name, BLZ oder IBAN suchen und den Anmeldenamen des
   Online-Bankings eintragen (Volksbank: VR-NetKey oder Alias).
3. **Abrufen**: PIN eingeben und die Anmeldung in der Banking-App freigeben bzw. die TAN
   eintippen. Der erste Abruf holt 90 Tage, auf Wunsch mehr, soweit die Bank zurückreicht.
   Andere TAN-Verfahren lassen sich danach unter „Bearbeiten“ wählen.

**Täglich** ruft Büro nur ab, wenn die PIN gespeichert ist. Verlangt die Bank dabei eine
Freigabe, ruht der tägliche Abruf bis zum nächsten eigenen Abruf. Lehnt sie die PIN ab,
vergisst Büro sie, damit Wiederholungen den Zugang nicht sperren.

Überweisungen kann Büro nicht auslösen. PDF-Kontoauszüge und das Postfach der Bank kann es
nicht abrufen, Flickercodes nicht anzeigen (App-Freigabe, eingetippte TAN und Foto-TAN gehen).
Anmeldename, PIN und Sitzung liegen unverschlüsselt in `/data/bank.json` (nur für den Server
lesbar) und gehören nicht zum Backup, die Umsätze in der Datenbank schon. Nach einer
Wiederherstellung auf einem anderen Server sind die Zugangsdaten neu einzugeben.

### Verträge

Der Bereich „Verträge“ (nur für Verwalter) zeigt je Vertrag Betrag, Kündigungstag, Dokumente,
zugeordnete Buchungen und deren Summe der letzten 12 Monate, dazu alle laufenden Kosten im Monat.
Anlegen geht dort, in der Detailansicht eines Dokuments und bei einer Buchung.

Zu **„Kündigen bis“** legt Büro eine Aufgabe an, fällig zwei Wochen vorher (samt Erinnerung wie bei
anderen Aufgaben). Sie steht in der privaten Liste „Verträge“ dessen, der den Vertrag speichert, damit
andere Benutzer ihn nicht sehen, und lässt sich in eine andere Liste verschieben. Ein geänderter Tag
passt sie an; ist sie erledigt, entsteht eine neue. Gelöschte legt Büro für denselben Tag nicht wieder an.

Buchungen kommen auf zwei Wegen zu ihrem Vertrag:

- Die **Vertragsnummer** (ab 5 Zeichen) steht im Verwendungszweck.
- **Von Hand**: unter Konten die Buchung aufklappen → „Vertrag zuordnen“. Auf Wunsch folgen alle
  gleichartigen, auch künftige: Büro merkt sich Mandat und Gläubiger-ID, sonst die IBAN, sonst den
  Namen, wahlweise nur bei gleichem Betrag (z. B. für PayPal oder mehrere Verträge beim selben Anbieter).

Passt eine Buchung zu mehreren Verträgen gleich gut, entscheiden Laufzeit und Betrag; ist es dann
noch unklar, bleibt sie ohne Vertrag (Filter „Ohne Vertrag“). Von Hand Zugeordnetes ändert Büro nicht.
Eine Sammelabbuchung für mehrere Verträge lässt sich nicht aufteilen.

### Personen

Der Bereich „Personen“ (`#/personen`) führt Personen mit Geburtsdatum, E-Mail, Telefon, Anschrift und Notiz.
Dazu kommen beliebige **weitere Angaben** mit frei gewählter Bezeichnung, z. B. „Steuer-ID“ oder „Krankenkasse“
(beim Bearbeiten „Angabe hinzufügen“). Schon verwendete Bezeichnungen schlägt Büro vor; die Suche im Bereich „Personen“ findet sie ebenfalls.
Angaben, die es **bei allen Personen** geben soll, legen Verwalter unter „Felder“ (oben im Bereich) fest: Sie stehen dann bei
jeder Person zum Ausfüllen bereit. Jedes Feld hat einen **Typ**: Text, mehrzeiliger Text, Zahl, Datum, Ja/Nein oder Auswahl aus
festen Werten. Ändern lässt sich der Typ nur, wenn alle schon ausgefüllten Werte dazu passen; sonst nennt Büro die, die stören.
Umbenennen gilt für alle; wird ein Feld entfernt, bleiben ausgefüllte Werte als einzelne Angaben stehen.
Zuordnen lassen sich, jeweils auch mehreren Personen:

- **Dokumente** in der Detailansicht oder mehrere auf einmal über die Auswahl in der Liste. Ein Klick auf
  den Namen in der Seitenleiste oder in der Liste filtert danach (mehrere: nur Dokumente, die allen zugeordnet sind), und die Suche findet Dokumente auch über den Namen (`person:schmidt`).
- **Verträge** beim Vertrag oder bei der Person.
- **Bankkonten** unter Konten (Konto wählen) oder bei der Person.

Eine Person lässt sich mit einem **Benutzer koppeln** (beim Bearbeiten der Person oder unter Einstellungen →
Benutzer), auch mit der Hauptanmeldung. Jeder Benutzer gehört zu höchstens einer Person. Bei ihr erscheinen
dann auch seine offenen Aufgaben, und er sieht dort seine eigenen Angaben. Seine Rechte ändern sich nicht.

Anlegen, ändern und löschen dürfen nur Verwalter. Andere Benutzer sehen alle Namen, aber keine Angaben anderer,
keine Notizen, Verträge oder Konten, und ordnen Personen den Dokumenten zu, die sie bearbeiten dürfen.

### Arbeitszeit

Im Bereich „Arbeitszeit“ (`#/arbeitszeit`) erfasst jeder Benutzer seine eigenen Zeiten:

- **Kommen** und **Gehen** per Knopf. Die Zeit läuft auf dem Server weiter, auch wenn Büro geschlossen
  ist oder man auf einem anderen Gerät geht. Links in der Leiste steht, seit wann sie läuft.
- **Nachtragen** und Bearbeiten (Klick auf den Eintrag) mit Datum, Beginn, Ende, Pause und Tätigkeit.
  Liegt das Ende vor dem Beginn, ist der nächste Tag gemeint. Zeiten desselben Benutzers dürfen sich
  nicht überschneiden.
- **Pause**: entweder gehen und wieder kommen (zwei Einträge) oder die Minuten eintragen.
- **Summen** für heute, die laufende Woche und den gewählten Monat. Eine Nachtschicht zählt ganz zu dem
  Tag, an dem sie beginnt. In der Nacht der Zeitumstellung zählt Büro nach der Uhr, also eine Stunde daneben.
- **Projekte** legen Verwalter unter „Projekte“ an; wählen kann sie jeder beim Kommen, während die Zeit
  läuft oder beim Bearbeiten. Unter den Einträgen steht die Summe des Monats je Projekt, unter „Projekte“
  die gesamte. Für ein anderes Projekt gehen, es auswählen und wieder kommen. Abgeschlossene Projekte
  stehen nicht mehr zur Auswahl; löschen lassen sich nur Projekte ohne Arbeitszeiten.
- **Automatisch stempeln**, z. B. beim Betreten eines WLANs, siehe unten.
- **Gehen vergessen?** Läuft eine Zeit seit zehn Stunden, meldet sich Büro einmal auf deinen Geräten mit eingeschalteten
  Benachrichtigungen. Nach 24 Stunden lässt sie sich nur noch durch Eintragen des Endes beenden.
- **Exportieren** lädt den gewählten Monat als CSV-Datei für Excel.

Verwalter sehen, ändern und exportieren die Zeiten aller Benutzer; die übrigen nur ihre eigenen. Jede
Änderung steht unter Einstellungen → Verlauf. Wird ein Benutzer gelöscht, bleiben seine Zeiten unter seinem
Namen erhalten. Sollstunden, Überstunden und Urlaub rechnet Büro nicht.

**Automatisch stempeln:** Büro selbst kann den Namen des WLANs nicht auslesen, das Handy meldet ihn.
„Automatik“ erzeugt dafür einen Schlüssel (`bwork_…`), der nur für diesen Benutzer stempeln kann, auf Wunsch
mit einem Projekt und einem WLAN wie `firma*` (`*` = beliebige Zeichen). Eine Automation auf dem Handy,
etwa mit MacroDroid (Android) oder Kurzbefehle (iPhone), ruft dann auf:

```bash
curl -X POST -H "Authorization: Bearer bwork_…" "https://buero.example.com/api/work-trigger/kommen?wlan=firma-gast"
curl -X POST -H "Authorization: Bearer bwork_…" "https://buero.example.com/api/work-trigger/gehen"
```

- Das Handy darf jedes WLAN melden: Passt der Name nicht, geschieht nichts. Läuft die Zeit schon, läuft sie weiter.
- Gehen ist freiwillig. Es beendet nur Zeiten, zu denen derselbe Schlüssel vorher das Kommen gemeldet hat.
- Kommt das Handy innerhalb von 10 Minuten wieder, läuft die Zeit weiter, als wäre es nie weg gewesen.
- Sonderzeichen und Leerzeichen im WLAN-Namen müssen in der Adresse kodiert sein (`%20`).

### Stromverbrauch (Shelly)

Büro liest die Stromzähler von Shelly-Geräten aus der **Shelly-Cloud** und wertet sie im Bereich
„Strom“ aus (nur für Verwalter). Das klappt auch, wenn Büro nicht im Heimnetz läuft; in der
Shelly-App muss dafür bei den Geräten die Cloud eingeschaltet sein. Geschaltet wird nichts.

**Einrichten** (Einstellungen → Strom):

1. Server-Adresse und Schlüssel eintragen. Beides steht in der Shelly-App in den
   Benutzereinstellungen unter „Authorization cloud key“. Mit einem neuen Shelly-Passwort
   ändert sich der Schlüssel.
2. Strompreis eintragen, wenn Büro Kosten anzeigen soll. Er gilt auch für frühere Zeiträume.
3. Rolle der Geräte prüfen: **Verbraucher** (Vorgabe), **Zähler fürs ganze Haus** (z. B. Shelly
   3EM; er allein bestimmt dann den Gesamtverbrauch), **Erzeugung** (z. B. Balkonkraftwerk) oder
   **Nicht mitzählen**.

Büro liest alle fünf Minuten. Weil die Geräte selbst fortlaufend zählen, geht bei einem Ausfall
von Büro oder WLAN kein Verbrauch verloren; er wird gleichmäßig auf die Stunden der Lücke verteilt.
Verbrauch aus der Zeit vor dem Verbinden übernimmt Büro nicht. Setzt ein Gerät seinen Zähler
zurück (ältere Geräte bei Stromausfall), fehlt nur, was seit dem letzten Abruf davor noch anfiel.

Erkannt werden alle Geräte mit eigener Messung: Steckdosen, Relais und Dimmer mit PM, EM, 3EM, Pro und
Mini PM, von der ersten Generation bis heute. Der 3EM der ersten Generation erscheint mit drei
Messkanälen, die alle dieselbe Rolle brauchen.

Der Schlüssel erlaubt bei Shelly auch das Schalten. Er liegt unverschlüsselt in
`/data/shelly.json` (nur für den Server lesbar) und gehört nicht zum Backup, die Messwerte schon.

### Blink-Kameras

Büro kann die Live-Ansicht einer Blink-Kamera auf Zuruf aufnehmen und das Video
(MP4) in einer Sammlung ablegen – z. B. ausgelöst vom Handy, sobald die
Blink-App eine Bewegung meldet. Ein Blink-Abo ist dafür nicht nötig.

> Blink hat keine offizielle Schnittstelle (es wird
> [blinkpy](https://github.com/fronzbot/blinkpy) genutzt); ändert Blink etwas,
> kann es zeitweise nicht funktionieren. Bis die Live-Ansicht steht, vergehen
> einige Sekunden – der Anfang einer Bewegung fehlt also meist. Jede Aufnahme
> weckt die Kamera auf und kostet Akku.

**Kamera-Helfer:** Blink lässt keine Anmeldung von Servern im Rechenzentrum zu
(Antwort `406`). Deshalb spricht nicht Büro selbst mit Blink, sondern ein kleiner
Helfer im Heimnetz: [blinki](https://github.com/ManniManfred/blinki), z. B. auf
einem Raspberry Pi. Er holt sich bei Büro die Aufträge ab (lange Abfrage, es muss
also kein Port nach Hause geöffnet werden), nimmt die Live-Ansicht auf und lädt
den rohen Videostrom hoch. Büro wandelt ihn mit ffmpeg in MP4 um und legt ihn ab.

**Einrichten** (Einstellungen → Kameras):

1. „Helfer einrichten“ – Büro zeigt Adresse und Schlüssel (`bhelp_…`) einmalig
   an. Beides in die Konfiguration von blinki unter `[buero]` eintragen und den
   Helfer starten (Anleitung im README von blinki). Sobald er läuft, steht dort
   „verbunden“ und die Kameras erscheinen.
2. Länge der Aufnahme, Ziel-Sammlung und die Kamera wählen, die genommen wird,
   wenn ein Aufruf keine nennt („Alle Kameras“ nimmt nacheinander auf).
3. „Schlüssel erzeugen“ für den Auslöser – der Schlüssel (`bcam_…`) wird nur
   einmal angezeigt und gilt nur für den Auslöser.

Mit „Aufnehmen“ neben einer Kamera lässt sich das sofort ausprobieren.

**Auslöser:**

```bash
curl -X POST -H "Authorization: Bearer bcam_…" "https://buero.example.com/api/blink/trigger?kamera=Garten&sekunden=20"
```

`kamera` (Name wie in der Blink-App, Groß-/Kleinschreibung egal, ein
eindeutiger Teil genügt; `alle` = alle) und `sekunden` (3–120) sind optional.
Büro antwortet sofort mit `202` (bzw. `503`, wenn der Helfer nicht verbunden ist),
der Helfer nimmt im Hintergrund auf. Löst eine Kamera aus, die gerade schon
aufnimmt, wird der Aufruf ignoriert. Fehler (z. B. Kamera offline) stehen in den
Einstellungen. Holt der Helfer einen Auftrag nicht innerhalb von 2 Minuten ab,
verfällt er.

**Vom Android-Handy bei Bewegung** (z. B. mit [MacroDroid](https://www.macrodroid.com/)):

1. Auslöser *Benachrichtigung empfangen* → Anwendung *Blink*, Text enthält z. B. `Bewegung`.
2. Aktion *HTTP-Anfrage*: Methode `POST`, URL
   `https://buero.example.com/api/blink/trigger?kamera=Garten`, unter *Header*
   `Authorization` = `Bearer bcam_…`.
3. MacroDroid in den Android-Akku-Einstellungen von der Optimierung ausnehmen.

Für mehrere Kameras je Kamera ein Makro mit dem Kameranamen im
Benachrichtigungstext. Auf dem iPhone können Kurzbefehle nicht auf
Benachrichtigungen anderer Apps reagieren.

Das Docker-Image bringt ffmpeg mit (nötig zum Umwandeln in MP4). Ohne Docker
muss `ffmpeg` im Pfad liegen.

Schnittstelle für den Helfer (Schlüssel `bhelp_…` im `Authorization`-Header):
`POST /api/blink/helper/poll` (JSON `{version, cameras, wait}`, antwortet mit
`{jobs: [{id, camera, seconds}]}`), `POST /api/blink/helper/upload?job=<id>`
(MPEG-TS im Rumpf) und `POST /api/blink/helper/error` (`{job, message}`).

### Tupfer Designer

Der Server holt sich die Web-Version des
[Tupfer Designers](https://github.com/ManniManfred/Tupfer) aus dessen neuestem
Release und liefert sie unter `/tupfer/` aus. Bei `.tupfer`-Dokumenten erscheint
dann im Detailbereich „Bearbeiten“. Der Designer lädt und speichert selbst über
die API von Büro (auch im Desktop-Client). Eine feste Version
legt `BUERO_WEBAPP_PIN=tupfer=1.37.0` fest.

Ohne Nachladen: die Web-Version (`dotnet publish Tupfer.Designer.Browser`, Ordner
`wwwroot`) nach `./tupfer` legen oder `BUERO_TUPFER_DIR` setzen. Neuere Releases
lädt der Server selbst nach, siehe [Editoren aktuell halten](#editoren-aktuell-halten).

### Craft-Editoren (WordCraft, GridCraft, DeckCraft)

[WordCraft](https://github.com/storytold/wordcraft) (Word: `.docx`, `.doc`,
`.odt`, `.rtf`), [GridCraft](https://github.com/storytold/gridcraft) (Excel:
`.xlsx`, `.xlsm`) und [DeckCraft](https://github.com/storytold/deckcraft)
(PowerPoint: `.pptx`, `.ppt`, eigenes Format `.deckcraft`) laufen als WebAssembly ganz im Browser – ohne
Document Server. Ihre Web-Versionen lädt der Server selbst nach
(siehe [Editoren aktuell halten](#editoren-aktuell-halten)). Im Detailbereich heißt der Knopf
„Bearbeiten“, ist auch Euro-Office eingerichtet, „WordCraft“ usw. neben dessen
„Bearbeiten“.

- **Speichern**: „Speichern“ im Editor legt eine neue Version an. Hat inzwischen
  jemand anderes gespeichert, wird es trotzdem die neueste Version, die andere
  bleibt unter „Versionen“ erhalten. „Speichern unter“ fragt nach
  einem Namen und legt ein neues Dokument in denselben Sammlungen an, das danach
  weiterbearbeitet wird; gibt es den Namen dort schon, wird auf Rückfrage dessen
  neue Version daraus. Exporte (PDF, …) werden ebenso neue Dokumente (bzw. neue
  Versionen eines gleichnamigen Dokuments dort).
- **Offline**: Der Service Worker speichert einen Editor beim ersten Öffnen
  (mit Verbindung) und startet ihn danach auch offline; vorgeladen wird nichts
  (WordCraft allein sind rund 31 MB Download). Ohne Verbindung wird
  „Speichern“ vorgemerkt und hochgeladen, sobald der Server wieder erreichbar ist.
- **Desktop-Client**: Der Editor läuft über die Vermittlungsseite
  `/craft-host/` des Servers (die Host-Anbindung der Craft-Apps verlangt
  denselben Ursprung).
- **Größe**: Die WordCraft-wasm hat über 100 MB (komprimiert rund 31 MB); das
  erste Öffnen dauert entsprechend. Danach kommt sie aus dem Browser-Cache.
- Die Editoren sind noch vor Version 1.0 – bei wichtigen Dateien hilft die
  Versionsliste, falls etwas nicht stimmt.

### Editoren aktuell halten

Die Craft-Editoren und der Tupfer Designer erscheinen oft neu. Damit nicht
jedes Mal ein neues Docker-Image nötig ist, sucht der Server alle
`BUERO_WEBAPP_UPDATES` Stunden (Standard 6, erstmals gleich nach dem Start) nach
dem neuesten Release auf GitHub (keine Vorabversionen), prüft die
SHA-256-Prüfsumme der Datei, packt sie nach `<Datenverzeichnis>/webapps/<app>/<version>/`
aus und schaltet erst dann um. Verwendet wird immer die höchste vorhandene
Version, nachgeladen oder selbst abgelegt. Die vorige nachgeladene Version
bleibt liegen, ältere werden gelöscht.

- Das Docker-Image enthält die Editoren nicht: Nach der Installation stehen sie bereit, sobald
  sie geladen sind (zusammen einige hundert MB unter `/data/webapps`). Klappt das nicht, versucht
  es der Server alle 10 Minuten erneut. `/data` muss dafür dauerhaft gespeichert sein, und der
  Server braucht Zugriff auf `github.com`.
- Craft-Editoren werden unter `/webapps/<app>/<version>/` ausgeliefert: Nach
  einem Update laden Browser und Service Worker die neue Version, eine alte im
  Cache stört nicht.
- Nach dem Laden komprimiert der Server die Dateien im Hintergrund gründlich mit Brotli
  (einmal je Version, etwa ein bis zwei Minuten Rechenzeit); bis dahin liefert er Gzip aus.
- Klappt etwas mit einer neuen Version nicht: `BUERO_WEBAPP_PIN=wordcraft=0.21.0`
  hält eine Version fest (wird bei Bedarf geladen), `wordcraft=off` schaltet
  einen Editor ab. `BUERO_WEBAPP_UPDATES=off` schaltet das Nachladen ganz ab.
- Einstellungen → Wartung zeigt die Versionen; „Jetzt nach neuen Versionen
  suchen“ prüft sofort.

### PDF-Ansicht

Die PDF-Ansicht ist Teil der Weboberfläche (`crates/web/pdfansicht/`, eigenes
JavaScript plus [pdf.js](https://github.com/mozilla/pdf.js) aus `pdfjs-dist`,
ohne eigenen Build-Schritt). Sie wird erst geladen, wenn ein PDF angezeigt wird.
Version und Aktualisierung von pdf.js: [`crates/web/pdfansicht/HERKUNFT.md`](crates/web/pdfansicht/HERKUNFT.md).

### Diashow

Die Diashow ist reines JavaScript in `crates/web/diashow/` (ohne Abhängigkeiten,
ohne Build-Schritt) und wird erst beim Öffnen geladen.

### Noten-Ansicht (MuseScore)

Die Noten-Ansicht ist Teil der Weboberfläche (`crates/web/notenleser/`, reines
JavaScript ohne eigenen Build-Schritt; Trunk kopiert den Ordner nach `dist/`).
Sie wird erst geladen, wenn man „Noten lesen“ wählt. Woher die Dateien stammen
und was gegenüber dem NotenLeser geändert ist, steht in
[`crates/web/notenleser/HERKUNFT.md`](crates/web/notenleser/HERKUNFT.md).

Die Klänge für die Wiedergabe (ca. 23 MB) holt das Docker-Image beim Bauen aus
dem Nextcloud-Paket des NotenLesers; eine andere Version lässt sich wählen:

```bash
docker build --build-arg NOTENLESER_URL=https://github.com/ManniManfred/NotenLeser/releases/download/v0.3.2/notenleser-0.3.2.tar.gz .
```

Ohne Docker: den Ordner `sounds/` aus diesem Paket nach `./notenleser-sounds`
legen oder `BUERO_NOTENLESER_SOUNDS_DIR` setzen. Der Desktop-Client lädt die
Klänge vom Server.

### Datensicherung

Alles liegt in `/data`:
`buero.db` (SQLite: Metadaten, erkannter Text), `files/` (Originaldateien, nach
SHA-256 abgelegt), `secret.key` (Schlüssel für signierte Links), `thumbs/` und
`index/` (beide jederzeit neu erzeugbar).

**In der Oberfläche** (Einstellungen → Datensicherung):

- **Backup herunterladen** liefert ein tar-Archiv (`buero-backup-JJJJ-MM-TT.tar`)
  mit einer konsistenten Kopie der Datenbank, allen Dateien, Vorschaubildern und
  `secret.key`. Das Archiv wird direkt gestreamt und braucht auf dem Server keinen
  zusätzlichen Platz. Das Backup kann während des Betriebs erstellt werden.
- **Aus Backup wiederherstellen** lädt ein solches Archiv hoch und prüft es:
  Format, Datenbank-Integrität und ob die Büro-Version zur Datenbank passt.
  Danach startet der Server im selben Prozess neu, übernimmt den Stand und baut
  den Suchindex neu auf. Wer angemeldet ist, bleibt angemeldet. Der bisherige
  Stand bleibt in `/data/vor-wiederherstellung/` liegen. Dort kann man ihn
  löschen, sobald alles passt. Er wird bei der nächsten Wiederherstellung ersetzt.

Per Kommandozeile geht das Gleiche:

```bash
curl -fH "Authorization: Bearer $TOKEN" -o backup.tar https://buero.example.com/api/admin/backup
curl -fH "Authorization: Bearer $TOKEN" --data-binary @backup.tar https://buero.example.com/api/admin/restore
```

Alternativ genügt es, `buero.db*`, `files/` und `secret.key` bei gestopptem
Server zu kopieren. Fehlt der Suchindex, wird er beim Start automatisch neu
aufgebaut.

#### Sicherung nach OneDrive

Einstellungen → Datensicherung → „Automatisch nach OneDrive“: täglich oder
wöchentlich ab der gewählten Uhrzeit (deutsche Zeit), „Jetzt sichern“ geht
jederzeit. Schlägt eine Sicherung fehl, versucht Büro es stündlich neu und zeigt
über der Dokumentliste einen Hinweis.

Einmalig braucht es eine eigene App-Registrierung bei Microsoft:

1. Unter <https://entra.microsoft.com> → App-Registrierungen → „Neue
   Registrierung“ eine App anlegen (Name z. B. „Büro“). Microsoft verlangt dafür
   unter Umständen ein (kostenloses) Verzeichnis bzw. Azure-Konto.
2. Als Kontotyp die Auswahl nehmen, die **persönliche Microsoft-Konten**
   einschließt; für Firmenkonten „Konten in einem beliebigen
   Organisationsverzeichnis“. Eine Umleitungs-Adresse ist nicht nötig.
3. Unter „Authentifizierung“ **„Öffentliche Clientflows zulassen“** einschalten.
4. Die **Anwendungs-ID (Client)** in Büro eintragen, „Mit OneDrive verbinden“
   wählen und den angezeigten Code auf der Microsoft-Seite eingeben.

Bei privaten Konten bekommt Büro nur Zugriff auf seinen eigenen App-Ordner, bei
Firmenkonten auf die Dateien des Kontos (benutzt wird auch dort nur der
App-Ordner). Im Ordner `sicherungen/` liegen:

- `dateien-….tar`: Archive mit den Originaldateien. Die erste Sicherung lädt ein
  **Komplettarchiv** hoch (ab 4 GB in mehreren Teilen), jede weitere nur ein
  Archiv mit den **neuen Dateien**. Alle 30 Tage beginnt das von vorn mit einem
  neuen Komplettarchiv.
- `buero-….tar.gz`: je Sicherung die Datenbank, `secret.key` und Vorschaubilder.
- `….json`: Verzeichnisse dazu.

Die Archive entstehen beim Hochladen und brauchen auf dem Server keinen Platz.
Büro behält die eingestellte Anzahl Sicherungen und löscht ein Archiv erst, wenn
keine Sicherung es mehr braucht. Deshalb liegen zeitweise zwei Komplettarchive in
OneDrive: Plane gut das Doppelte der Dokumentgröße ein. Sicherungen anderer
Installationen im selben Konto bleiben unangetastet.

**Verschlüsselung** (optional, „Verschlüsseln …“): Büro verschlüsselt Archive und
Dateilisten vor dem Hochladen mit AES-256-GCM; der Schlüssel entsteht per Argon2id
aus dem Passwort. Lesbar bleiben nur Zeitpunkt, Größe und Anzahl der Dokumente.
Auf dem Server liegt der abgeleitete Schlüssel in `/data/onedrive.json`, damit die
Sicherung von selbst läuft. **Auf einem neuen Server braucht es das Passwort –
ohne es ist die Sicherung verloren**, also getrennt aufbewahren. Beim Einschalten,
Ändern oder Ausschalten lädt die nächste Sicherung wieder ein Komplettarchiv hoch;
ältere (auch unverschlüsselte) Sicherungen bleiben, bis sie der eingestellten
Anzahl nach gelöscht werden.

„Wiederherstellen …“ listet die Sicherungen auf und spielt eine davon ein, mit
derselben Prüfung wie beim Archiv oben. Auf einem neuen Server genügt es, Büro
wieder mit OneDrive zu verbinden. Die einzelnen Archive aus OneDrive
lassen sich nicht über „Aus Backup wiederherstellen“ einspielen; ein eigenständiges
Archiv liefert „Backup herunterladen“.

## Desktop-Client

Installationsdateien für Windows (`.msi`/`.exe`) und Linux (`.deb`, `.rpm`,
`.AppImage`) baut GitHub Actions beim Pushen eines Tags `v*`
(`.github/workflows/release.yml`) und veröffentlicht sie als GitHub-Release.

**Download über die Weboberfläche:** Der Server fragt bei GitHub das Release
zu seiner eigenen Version ab (`v1.2.3`, zwischengespeichert) und bietet dessen
Dateien unter *Einstellungen → Desktop-App* (passend zum eigenen System
hervorgehoben) und auf der Anmeldeseite als Link an – heruntergeladen wird
direkt von GitHub. Läuft der Desktop-Build nach dem Ausrollen noch, erscheinen
die Dateien nach wenigen Minuten. Ein anderes Repository (z. B. ein Fork) lässt
sich mit `BUERO_DESKTOP_REPO=besitzer/name` einstellen, `off` schaltet die
Abfrage ab. Ohne Internet die Dateien in den Ordner `BUERO_DESKTOP_DIR` legen;
liegen dort welche, werden nur diese (unter `/desktop/`) angeboten.

Beim ersten Start fragt der Client nach der Server-Adresse
(z. B. `https://buero.deine-domain.de`), danach nach dem Passwort.

### Mehrere Server

Weitere Server kommen unter *Einstellungen → Allgemein* dazu; Namen lassen sich
dort ändern. Angezeigt wird immer ein Server, gewechselt wird in der Titelleiste
(der Umschalter erscheint ab zwei Servern). Jeder Server hat seine eigene
Anmeldung und eigene Sync-Ordner (vorgeschlagen `Büro (<Name>)`), und die
Sync-Ordner **aller** Server gleichen gleichzeitig ab. Ist ein Server beim Start
nicht erreichbar, versucht es der Client jede Minute erneut.

Der zuerst eingerichtete Server behält Ordner und Zwischenspeicher aus älteren
Versionen. „Entfernen“ trennt die Sync-Ordner eines Servers und meldet sie bei
Windows ab; geladene Dateien bleiben. „Adresse ändern“ ist für einen umgezogenen
Server gedacht (z. B. von `http://` auf `https://`): Gilt die bestehende
Anmeldung auch unter der neuen Adresse, laufen die Sync-Ordner unverändert
weiter. Sonst fragt der Client nach, und sie müssen leer neu verbunden werden.

Entwicklungs-Builds zum Ausprobieren neben dem installierten Büro brauchen eine
eigene Kennung (`TAURI_CONFIG={"identifier":"…"}`) und mit
`BUERO_SYNC_PROVIDER=…` eine eigene Windows-Anmeldung, sonst übernehmen sie
dessen Sync-Ordner.

### Automatische Updates

Der Desktop-Client holt Updates von **seinem eigenen Büro-Server**
(`/api/desktop/update`) und passt damit immer zu dessen Version: Nach jeder
Anmeldung fragt er nach, ob der Server eine neuere Version mitbringt, und
bietet sie unten rechts an (*Jetzt aktualisieren* – herunterladen,
installieren, neu starten). Von Hand: *Einstellungen → Updates*.

Installiert wird nur, was mit dem Update-Schlüssel signiert ist. Einmalig
einrichten:

1. Schlüsselpaar erzeugen (Passwort merken):
   `cargo tauri signer generate -w ~/.tauri/buero-updater.key`
2. Inhalt von `~/.tauri/buero-updater.key` als GitHub-Secret
   `TAURI_SIGNING_PRIVATE_KEY` hinterlegen, das Passwort als
   `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.
3. Den öffentlichen Schlüssel (`~/.tauri/buero-updater.key.pub`) in
   `crates/desktop/tauri.conf.json` unter `plugins.updater.pubkey` eintragen.

Der Release-Workflow signiert dann alle Installationsdateien (`*.sig`) und
lädt die Signaturen mit ins GitHub-Release; der Server reicht sie an den
Client weiter, der sie vor dem Installieren prüft. Ohne Secret wird weiter gebaut, nur ohne
Updates; ohne `pubkey` sucht der Client nicht nach Updates. Der private
Schlüssel darf nicht verloren gehen – mit einem neuen Schlüssel lassen sich
bestehende Installationen nicht mehr automatisch aktualisieren.

Aktualisiert wird im selben Format, in dem die App installiert wurde
(Windows-Installer bzw. MSI, AppImage, `.deb`, `.rpm`; bei `.deb`/`.rpm` fragt
Linux nach dem Administrator-Passwort). Die App-Version kommt beim Release
aus dem Git-Tag.

### Sammlungen im Dateimanager

In den Einstellungen bindet der Desktop-Client die Sammlungen in den
Dateimanager ein. Danach geschieht das bei jedem Start automatisch, bis man es
wieder trennt bzw. aushängt.

- **Windows – Sync-Ordner (Standard):** wie OneDrive oder Nextcloud ein echter
  Ordner (vorgeschlagen `C:\Users\<Name>\Büro`, muss neu oder leer sein) mit
  eigenem Eintrag links im Explorer. Dokumente liegen dort als Platzhalter und
  werden erst beim Öffnen geladen; Symbole zeigen, was nur online, was lokal
  vorhanden ist. Per Rechtsklick „Immer auf diesem Gerät behalten“ (auch ohne
  Verbindung nutzbar) bzw. „Speicherplatz freigeben“. Braucht kein
  Zusatzprogramm (Windows 10 ab 1709). Änderungen werden im Hintergrund
  abgeglichen – nach lokalen Änderungen sofort, sonst alle 20 Sekunden.
  Probleme (z. B. Konflikte) zeigen die Einstellungen an.
- **Windows – Sync-Ordner je Sammlung:** zusätzlich lässt sich jede Sammlung
  mit einem eigenen Ordner abgleichen (beliebig viele, z. B. „Steuer“ mit
  `D:\Ablage\Steuer`; vorgeschlagen `C:\Users\<Name>\Büro - <Sammlung>`).
  Der Ordner entspricht der Sammlung, Unterordner ihren Unter-Sammlungen,
  Dateien direkt im Ordner liegen in der Sammlung selbst; einen `Eingang` gibt
  es dort nicht. Jeder Ordner erscheint im Explorer als „Büro – <Sammlung>“.
  „Entfernen“ beendet den Abgleich und meldet den Ordner bei Windows ab
  (geladene Dateien bleiben). Wird die Sammlung am Server gelöscht, bleibt der
  Ordner unangetastet und die Einstellungen melden das.
- **Linux:** als Laufwerk in einem Ordner, standardmäßig `~/Büro` (FUSE).
  Dateien werden beim Öffnen geladen und beim Schließen hochgeladen; den
  Stand am Server holt das Laufwerk im Hintergrund (während es benutzt wird
  alle 5 Sekunden, sonst alle 30), Zugriffe warten nicht darauf.

Abgeglichen wird, solange Büro läuft. Ist ein Sync-Ordner oder Laufwerk
verbunden, schließt „Schließen“ nur das Fenster; Büro bleibt im Infobereich
(Tray) und wird erst über dessen Menü „Beenden“ beendet. Mit „Beim Anmelden
am Computer starten“ in den Einstellungen startet Büro automatisch und
unsichtbar im Infobereich; das Fenster erscheint nur, wenn eine Anmeldung
nötig ist oder nichts abzugleichen ist.

Was gerade passiert, zeigt das Fenster „Synchronisierung“ (im Menü des
Infobereichs oder in den Einstellungen unter „Aktivität und
Fehlerprotokoll“): je Sync-Ordner bzw. für das Laufwerk der Zustand,
aktuelle Probleme und die letzten Aktivitäten (hochgeladen, vom Server
übernommen, umbenannt, entfernt, Fehler); „Jetzt abgleichen“ startet sofort
einen Durchlauf (Laufwerk: lädt den Stand vom Server neu). Alles
wird außerdem in eine Protokolldatei geschrieben (`sync.log` im
Zwischenspeicher, Knopf „Protokoll“); Fehler, die bei jedem Durchlauf
wiederkehren, stehen dort nur einmal.

Für beide Arten gilt:

- Jede Sammlung ist ein Ordner, Untersammlungen sind Unterordner. Dokumente ohne
  Sammlung liegen im Ordner `Eingang`. Liegt ein Dokument in mehreren
  Sammlungen, erscheint es in jedem dieser Ordner.
- Dateinamen sind der Titel plus die Endung der Originaldatei. Dateien werden
  erst beim Öffnen geladen und zwischengespeichert.
- **Ändern** einer Datei legt beim Schließen eine neue Version an. Hat jemand
  anderes inzwischen gespeichert, landet die eigene Fassung als
  „… (Konflikt)“ daneben.
- **Hineinkopieren** lädt in die Sammlung des Ordners hoch (Wurzel und
  `Eingang`: ohne Sammlung).
- **Umbenennen** ändert den Titel, **Verschieben** wechselt die Sammlung.
  Ordner anlegen, umbenennen, verschieben und (leer) löschen wirkt auf die
  Sammlungen.
- **Löschen** nimmt ein Dokument nur aus der Sammlung. Nur im Ordner `Eingang`
  kommt es in den Papierkorb.
- Temporäre Dateien (Sperrdateien wie `~$…` oder `.~lock…`, `*.tmp`, versteckte
  Dateien) bleiben lokal und werden nicht hochgeladen. Damit klappt das
  Speichern aus Word, Excel, LibreOffice & Co. direkt im Laufwerk.
- Änderungen am Server (z. B. über die Weboberfläche) erscheinen nach wenigen
  Sekunden.
- Sync-Ordner: Wurde ein Dokument gleichzeitig hier und anderswo geändert,
  bleiben beide Fassungen erhalten – die eigene als „… (Konflikt)“ daneben.
  Gelöschtes wird erst übertragen, wenn es auch beim nächsten Abgleich noch
  fehlt; fehlt fast alles auf einmal, wird zur Sicherheit nichts am Server
  gelöscht. Nach dem Trennen bleiben geladene Dateien nutzbar.

Voraussetzungen:

- **Linux:** FUSE 3 (Paket `fuse3`, bei den gängigen Distributionen
  vorinstalliert).
- **Windows:** Windows 10 (1709) oder neuer, NTFS-Laufwerk. Kein
  Zusatzprogramm nötig.

Lokal bauen:

```bash
cargo install tauri-cli trunk --locked
rustup target add wasm32-unknown-unknown
cd crates/desktop
cargo tauri build          # Installer unter target/release/bundle/
```

Unter Linux werden dafür `libwebkit2gtk-4.1-dev`, `librsvg2-dev` und
`libayatana-appindicator3-dev` benötigt.

## Entwicklung

```bash
rustup target add wasm32-unknown-unknown
cargo install trunk --locked

# Server (http://localhost:8080) – Text-/OCR-Werkzeuge optional:
#   apt install poppler-utils qpdf tesseract-ocr tesseract-ocr-deu
cargo run -p buero-server

# Oberfläche mit Live-Reload (http://localhost:8081, API wird an :8080 weitergeleitet)
cd crates/web && trunk serve

# Desktop-Client im Entwicklungsmodus (startet trunk serve selbst)
cd crates/desktop && cargo tauri dev

# Laufwerk ohne Desktop-Client testen (Linux; „-“ = ohne Passwort)
cargo run -p buero-vfs --example mount -- http://localhost:8080 - /tmp/buero-mnt

# Tests
cargo test
```

## HTTP-API

Alle Endpunkte (außer Anmeldung/Status und Desktop-Download) erwarten `Authorization: Bearer <token>`
(oder `?token=` für Datei-Links).

| Methode | Pfad | Zweck |
|---|---|---|
| `POST` | `/api/auth/login` | `{"password": "…"}` → `{"token": "…"}`; als Benutzer zusätzlich `"username"` |
| `POST` | `/api/auth/password` | Eigenes Passwort ändern: `{ "current", "new" }` |
| `GET/POST` | `/api/users` · `PATCH/DELETE /api/users/{id}` | Benutzer (nur Verwalter); Rechte: `"scope": {"collections": [{"id", "write"}]}`, `null` = alle |
| `GET` | `/api/auth/status` | Anmeldung nötig / gültig? Wer ist angemeldet, mit Verwalterrechten? |
| `GET` | `/api/dashboard` | Übersicht: Speicherplatz (Datenträger, Belegung nach Bereichen) und Kennzahlen |
| `GET` | `/api/desktop` · `/desktop/{datei}` | Angebotene Installationsdateien des Desktop-Clients · Download (ohne Anmeldung) |
| `GET` | `/api/desktop/update?target=&arch=&bundle=&version=` | Update für den Desktop-Client (Tauri-Updater-Format, `204` = keins) |
| `GET` | `/api/documents?q=&collections=&tags=&persons=&kind=&unfiled=&sort=&offset=&limit=` | Suche & Liste |
| `POST` | `/api/documents` | Upload (multipart: `file` beliebig oft, optional `collection_ids`, `tag_ids`, `title`, `document_date`, `always_new=1` (gleichen Inhalt nicht als Duplikat erkennen), `same_name=version` (gleichnamiges Dokument der Zielsammlung bekommt eine neue Version, Antwort `new_version: true`)) |
| `POST` | `/api/documents/same-name` | Vor dem Upload prüfen: `[{ "filename", "collection_id" }]` → je Eintrag das gleichnamige Dokument am Ziel oder `null` |
| `GET/PATCH/DELETE` | `/api/documents/{id}` | Details / ändern (Titel, Notiz, Datum, Sammlungen, Tags, Personen) / in den Papierkorb verschieben |
| `GET` | `/api/documents/{id}/file[?download=true&version=N]` | Datei (unterstützt Range-Requests) |
| `GET` | `/api/documents/{id}/thumbnail` · `/text` | Vorschaubild · erkannter Text |
| `POST` | `/api/documents/{id}/versions` | Neue Version hochladen |
| `POST` | `/api/uploads` | Upload in Teilstücken beginnen → `{ "id" }` |
| `PUT/DELETE` | `/api/uploads/{id}?offset=N` | Teilstück anhängen (rohe Bytes, `offset` = bisher übertragen) / verwerfen. Abschließen mit `POST /api/documents` oder `…/versions`: Feld `upload_id` (Wert: Kennung, `filename`: Dateiname) statt `file` |
| `POST` | `/api/documents/{id}/reprocess` | Texterkennung wiederholen |
| `GET/POST` | `/api/documents/{id}/split` | Mehrseitige PDF trennen: Vorschlag je Seite → `{ "version", "pending", "needs_text", "pages": [{ "start", "reason", "title", "date", "blank" }] }` · trennen: `{ "version": 1, "parts": [{ "pages": [1, 2], "title", "date" }], "trash_original": true }` → neue Dokumente |
| `POST` | `/api/scan/page` · `/api/scan/split` | Während des Scannens, ohne etwas zu speichern: Text einer Seite erkennen (JPEG als Anfragekörper, höchstens 16 MB) → `{ "text", "blank" }` · Trennvorschlag aus den Texten aller Seiten (`["…", "…"]`) → je Seite `{ "start", "reason", "title", "date" }` |
| `GET` | `/api/documents/{id}/pages/{seite}/thumbnail[?large=1]` | Bild einer PDF-Seite |
| `POST` | `/api/documents/bulk` | Mehrere Dokumente: Sammlungen/Tags/Personen hinzufügen/entfernen, in den Papierkorb verschieben |
| `POST` | `/api/suggestions` · `/api/documents/{id}/suggestion/reject` | Vorschläge zu Dokumenten (`{ "ids": [1, 2] }`): Sammlung (nur im Eingang), Vertrag (nur Verwalter), Personen, Trennen (`split_into`: vermutete Zahl der Dokumente) · ablehnen (`{ "collection_ids": [3], "contract_id": 4, "person_ids": [5], "split": true }`); annehmen über `/api/documents/bulk` bzw. `/api/contracts/{id}/documents/{doc}` |
| `POST` | `/api/admin/check-suggestions` | Trefferquote der Vorschläge an einsortierten Dokumenten prüfen (nur Verwalter) |
| `POST` | `/api/admin/scan-suggestions` | Alle Dokumente nach Verträgen und Personen durchsuchen → `{ "checked", "groups" }`; ändert nichts (nur Verwalter) |
| `GET/POST/DELETE` | `/api/admin/split-scan` | Stapel im Bestand suchen (nur Verwalter): Stand bzw. Ergebnis → `{ "running", "done", "total", "checked", "unread", "documents": [{ "id", "title", "pages", "split_into" }] }` · starten · abbrechen |
| `GET` | `/api/trash` | Dokumente im Papierkorb |
| `POST` | `/api/trash/restore` · `/api/trash/delete` | Wiederherstellen · endgültig löschen: `{ "ids": [1, 2] }` |
| `GET/POST` | `/api/collections` · `PATCH/DELETE /api/collections/{id}` | Sammlungen (mit `parent_id`) |
| `GET` | `/api/sync?since=` | Alle Dokumente und Sammlungen in Kurzform für den Sync-Ordner → `{ "state", "unchanged", "collections", "documents" }`; mit `since` = letzter `state` nur dann Listen, wenn sich etwas geändert hat |
| `GET/POST` | `/api/tags` · `PATCH/DELETE /api/tags/{id}` | Tags |
| `GET/POST` | `/api/todos` · `PATCH/DELETE /api/todos/{id}` | Aufgaben samt Listen · anlegen, ändern, löschen. `remind`: Erinnerung `JJJJ-MM-TTTHH:MM` in deutscher Zeit, leer = keine. `repeat`: Anzahl und Einheit `d`, `w`, `m`, `y`, z. B. `2w`; `1t` = werktags; leer = keine. `assignee_id`: Benutzer, `-1` = Hauptanmeldung, `0` = niemand |
| `GET` | `/api/documents/{id}/history` · `/api/todos/{id}/history` · `/api/contracts/{id}/history` · `/api/history?q=&actor=&kind=&before=` | Verlauf eines Dokuments, einer Aufgabe bzw. eines Vertrags · alles (nur Verwalter; je 100, weiter mit `before` = letzte `id`) |
| `POST` | `/api/todos/{id}/move` | Karte im Board verschieben: `{ "column_id", "before" }` (vor diese Aufgabe, sonst ans Ende) |
| `POST` | `/api/todo-lists` · `PATCH/DELETE /api/todo-lists/{id}` · `POST /api/todo-lists/{id}/columns` · `PATCH/DELETE /api/todo-columns/{id}` | Aufgabenlisten (`{ "name", "color", "private", "group" }`) · Board-Spalten |
| `POST/GET/DELETE` | `/api/todo-import` · `POST /api/todo-import/run` | Import aus Microsoft To Do: anmelden, Stand, abbrechen · Listen übernehmen (`{ "lists", "done", "private" }`) |
| `GET/POST` | `/api/todo-photo?handwriting=true` | Ist die Erkennung eingeschaltet? · Aufgaben aus einem JPEG lesen, ohne sie anzulegen |
| `GET` | `/api/stats` | Anzahl, Größe, offene Verarbeitung |
| `GET/POST` | `/api/shares[?document_id=&collection_id=]` · `DELETE /api/shares/{id}` | Freigabelinks |
| `GET` | `/api/features` · `/api/office/config/{id}` | Aktive Zusatzfunktionen (mit Versionen der Craft-Editoren) · Euro-Office-Editor-Konfiguration |
| `GET` · `POST` | `/api/webapps` · `/api/webapps/check` | Stand der Editoren (Craft, Tupfer) · jetzt nach neuen Versionen suchen und nachladen |
| `POST` | `/api/admin/reindex` · `/api/admin/reprocess-failed` | Wartung |
| `GET` | `/api/admin/backup` | Backup als tar-Archiv |
| `POST` | `/api/admin/restore` | Backup einspielen (Archiv als Anfragekörper), danach Neustart |
| `GET/PATCH` | `/api/onedrive` · `POST/DELETE /api/onedrive/connection` | Sicherung nach OneDrive: Stand und Einstellungen · verbinden, trennen |
| `GET/POST` | `/api/onedrive/backups` · `POST /api/onedrive/backups/{name}/restore` | Sicherungen auflisten, jetzt sichern · einspielen, danach Neustart |
| `GET` | `/api/bank` · `/api/bank/transactions?account=&contract=&q=&offset=&limit=` | Bankzugänge, Konten und laufende Abrufe · Umsätze (Beträge in Cent; nur Verwalter) |
| `POST` | `/api/bank/connections` · `PATCH/DELETE /api/bank/connections/{id}` | Bankzugang anlegen (`{ "blz", "username" }`), ändern, löschen; Banken suchen: `GET /api/bank/banks?q=` |
| `POST` | `/api/bank/connections/{id}/run` · `…/tan` · `…/cancel` | Umsätze abrufen (`{ "pin", "save_pin", "days" }`) · TAN senden bzw. Freigabe bestätigen (`{ "tan" }`) · abbrechen |
| `GET/PATCH` | `/api/shelly` · `POST /api/shelly/fetch` | Stromzähler mit Leistung und Stand (nur Verwalter) · Strompreis ändern (`{ "price" }` in Hundertstel Cent je kWh) · jetzt abrufen |
| `PUT/DELETE` | `/api/shelly/connection` · `PATCH/DELETE /api/shelly/meters/{id}` | Shelly-Cloud verbinden (`{ "server", "auth_key" }`), trennen · Messkanal ändern (`{ "name", "kind" }`, `kind`: `consumer`, `main`, `production`, `ignored`), samt Messwerten löschen |
| `GET` | `/api/shelly/stats?period=&meter=` | Verbrauch in Wh für `JJJJ-MM-TT`, `JJJJ-MM` oder `JJJJ`, auf Wunsch nur ein Messkanal |
| `GET/POST` | `/api/contracts` · `PUT/DELETE /api/contracts/{id}` | Verträge samt Dokumenten, Merkmalen und Summen (nur Verwalter) · anlegen, ändern (immer alle Felder), löschen |
| `POST` | `/api/contracts/{id}/documents` | Mehrere Dokumente verknüpfen: `{ "ids": [1, 2] }` |
| `PUT/DELETE` | `/api/contracts/{id}/documents/{doc}` · `DELETE /api/contracts/{id}/rules/{rule}` | Dokument verknüpfen, lösen · Merkmal für die Erkennung löschen |
| `POST` | `/api/bank/transactions/{id}/contract` | Buchung zuordnen: `{ "contract_id", "remember", "same_amount" }` (`null` = keinem Vertrag, `"automatic": true` = der Erkennung überlassen) |
| `GET/POST` | `/api/persons` · `PUT/DELETE /api/persons/{id}` | Personen · anlegen, ändern (immer alle Felder), löschen (nur Verwalter). `attributes`: weitere Angaben (`[{ "name": "Steuer-ID", "value": "…" }]`). `user_id`: gekoppelter Benutzer, `-1` = Hauptanmeldung |
| `GET/POST` | `/api/person-fields` · `PUT/DELETE /api/person-fields/{id}` | Felder aller Personen (`{ "name": "Steuer-ID", "kind": "text", "options": [] }`, Ändern: immer alle), nur Verwalter. `kind`: `text`, `multiline`, `number`, `date` (`JJJJ-MM-TT`), `bool` (`Ja`/`Nein`), `choice` (Werte in `options`). Die Werte stehen unter demselben Namen in `attributes` |
| `PUT/DELETE` | `/api/persons/{id}/contracts/{vertrag}` · `/api/persons/{id}/accounts/{konto}` | Vertrag bzw. Bankkonto zuordnen, lösen |
| `GET/POST` | `/api/work-times?month=JJJJ-MM&user=` · `PUT/DELETE /api/work-times/{id}` | Arbeitszeiten eines Monats mit Summen (`user=0`: Hauptanmeldung, `-1`: alle; fremde nur für Verwalter) · eintragen, ändern (immer alle Felder: `{ "date", "start", "end", "pause", "note", "project_id" }`, Uhrzeiten in Minuten ab Mitternacht), löschen |
| `GET` | `/api/work-times/running` · `POST /api/work-times/start` · `…/stop` | Eigene laufende Zeit · kommen (`{ "project_id" }` oder `null`) · gehen |
| `GET/POST` | `/api/work-keys` · `DELETE /api/work-keys/{id}` | Eigene Schlüssel zum automatischen Stempeln · erzeugen (`{ "name", "wlan", "project_id" }`), löschen |
| `POST` | `/api/work-trigger/kommen?wlan=` · `/api/work-trigger/gehen` | Automatisch stempeln (Schlüssel `bwork_…` statt Anmeldung) |
| `GET/POST` | `/api/projects` · `PUT/DELETE /api/projects/{id}` | Projekte für Arbeitszeiten · anlegen, ändern (`{ "name", "archived" }`), löschen (nur Verwalter; nur ohne Zeiten) |
| `GET` | `/api/work-times/export/{user}/{JJJJ-MM}` · `POST /api/work-times/export-link/{user}/{JJJJ-MM}` | CSV-Export · 5 Minuten gültiger Link dazu |
| `GET` | `/api/push` | Benachrichtigungen: öffentlicher Schlüssel (VAPID) und eigene angemeldete Geräte |
| `PUT/DELETE` | `/api/push/device` · `POST /api/push/test` | Gerät anmelden bzw. Anlässe ändern, abmelden · Test-Benachrichtigung (`{ "endpoint" }`) |

Ohne Anmeldung erreichbar (über Token, Passwort-Schlüssel bzw. signierte
Links geschützt): `/api/public/shares/{token}…` für Freigabelinks (Seite
`/s/{token}`) sowie `/api/office/file/{id}` und `/api/office/callback/{id}` für
den Document Server.

Beispiel – Scan direkt aus einem Skript hochladen:

```bash
TOKEN=$(curl -s -X POST https://buero.example.com/api/auth/login \
  -H 'content-type: application/json' -d '{"password":"…"}' | jq -r .token)
curl -H "Authorization: Bearer $TOKEN" -F file=@scan.pdf https://buero.example.com/api/documents
```

## Lizenz

Copyright (C) 2026 Manfred Roßkamp

Dieses Programm ist freie Software: Sie können es unter den Bedingungen der
**GNU Affero General Public License**, wie von der Free Software Foundation
veröffentlicht, weitergeben und/oder modifizieren, entweder gemäß Version 3
der Lizenz oder (nach Ihrer Wahl) jeder späteren Version.

Dieses Programm wird in der Hoffnung verbreitet, dass es nützlich sein wird,
jedoch OHNE JEDE GEWÄHRLEISTUNG – sogar ohne die implizite Gewährleistung der
MARKTFÄHIGKEIT oder EIGNUNG FÜR EINEN BESTIMMTEN ZWECK. Details stehen in der
Datei [`LICENSE`](LICENSE).

Wer eine veränderte Version als Netzwerkdienst anbietet, muss den Nutzern den
Quellcode dieser Version zugänglich machen (§ 13 AGPL). Die Oberfläche verlinkt
dazu unter *Einstellungen* auf den Quellcode.

Die Lizenzen aller verwendeten Bibliotheken stehen in
[`crates/web/licenses.html`](crates/web/licenses.html) und sind in der
Anwendung unter *Einstellungen → Lizenzen von Drittanbietern* abrufbar
(Webseite, Desktop-Client und Docker-Image). Die Datei ist eingecheckt und wird
nicht beim Build erzeugt (das kostete jeden Release-Build 1–2 Minuten). Nach
Änderungen an Abhängigkeiten (`Cargo.lock`) bitte von Hand neu erzeugen und
mit einchecken:

```bash
cargo install cargo-about --locked --features cli
cargo about generate --offline about.hbs -o crates/web/licenses.html
```

Das Docker-Image enthält zusätzlich `poppler-utils` (GPL), `qpdf` und Tesseract
(beide Apache-2.0) aus den Debian-Paketen; sie werden als eigenständige Programme
aufgerufen. Die Lizenzen der verwendeten Rust-Bibliotheken (überwiegend
MIT/Apache-2.0) sind mit der AGPL vereinbar.
