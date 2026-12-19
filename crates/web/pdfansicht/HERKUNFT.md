# PDF-Ansicht

Eigene PDF-Ansicht von Büro (`index.js`, `pdfansicht.css`, AGPL-3.0-or-later) auf
Basis von [pdf.js](https://github.com/mozilla/pdf.js). Trunk kopiert den Ordner
unverändert nach `dist/pdfansicht/` (siehe `index.html`); es gibt keinen eigenen
Build-Schritt. Die Oberfläche lädt `index.js` erst beim ersten PDF per `import()`
(`pdf_open` in `crates/web/src/js.rs`, Komponente `crates/web/src/components/pdf.rs`).

## pdf.js

`pdfjs/` stammt unverändert aus dem npm-Paket `pdfjs-dist` **6.5.438** (Apache-2.0):

| hier | im Paket |
| --- | --- |
| `pdfjs/pdf.min.js` | `build/pdf.min.mjs` |
| `pdfjs/pdf.worker.min.js` | `build/pdf.worker.min.mjs` |
| `pdfjs/cmaps/`, `pdfjs/standard_fonts/`, `pdfjs/iccs/` | gleichnamige Ordner |
| `pdfjs/wasm/` | `wasm/` ohne QuickJS (`quickjs-eval.*`, nur für PDF-Skripte, die die Ansicht nicht ausführt) |
| `pdfjs/LICENSE` | `LICENSE` |

Die Endung ist `.js` statt `.mjs`, damit jeder Server (auch der Desktop-Client) die
Dateien als JavaScript ausliefert.

Aktualisieren:

```bash
npm pack pdfjs-dist@<version> && tar xzf pdfjs-dist-<version>.tgz
cp package/build/pdf.min.mjs     crates/web/pdfansicht/pdfjs/pdf.min.js
cp package/build/pdf.worker.min.mjs crates/web/pdfansicht/pdfjs/pdf.worker.min.js
# cmaps/, standard_fonts/, iccs/, wasm/ (ohne quickjs-eval.*) und LICENSE ebenso ersetzen
```

Danach Version hier und in `about.hbs`/`licenses.html` (Abschnitt „PDF-Ansicht“) anpassen.
