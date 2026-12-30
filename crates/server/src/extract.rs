// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Textextraktion für die Volltextsuche.
//!
//! * PDF: `pdftotext` (poppler); bei Scans ohne Textebene OCR mit `tesseract`
//! * Bilder: OCR mit `tesseract`
//! * Office (docx, pptx, odt, odp): XML aus dem ZIP-Container
//! * Tabellen (xlsx, xls, ods): `calamine`
//! * MuseScore (mscz, mscx): Titel, Texte und Liedtext, siehe [`crate::musescore`]
//! * Text, Markdown, HTML, CSV, …: direkt

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{bail, Context, Result};
use futures_util::{StreamExt, TryStreamExt};
use quick_xml::events::Event;
use tokio::process::Command;

/// Maximale Textmenge pro Dokument (Zeichen), damit der Index schlank bleibt.
pub const MAX_TEXT: usize = 4 * 1024 * 1024;

pub struct Extracted {
    pub text: String,
    pub page_count: Option<i64>,
    /// PDF ohne brauchbare Textebene, Text per OCR erkannt
    pub scan: bool,
}

pub struct ExtractOptions {
    pub ocr: bool,
    pub ocr_lang: String,
    pub tmp_dir: PathBuf,
    /// Höchstens so viele PDF-Seiten per OCR erkennen
    pub ocr_max_pages: u32,
}

impl ExtractOptions {
    pub fn new(st: &crate::state::AppState) -> Self {
        ExtractOptions {
            ocr: st.config.ocr_enabled,
            ocr_lang: st.config.ocr_lang.clone(),
            tmp_dir: st.storage.tmp_dir(),
            ocr_max_pages: st.config.ocr_max_pages,
        }
    }
}

/// Zeitlimits für die externen Programme (eine präparierte Datei darf die
/// Verarbeitung nicht endlos blockieren)
const T_INFO: u64 = 30;
const T_TEXT: u64 = 180;
const T_RENDER: u64 = 900;
const T_THUMB: u64 = 60;
const T_OCR_PAGE: u64 = 180;
const T_SPLIT: u64 = 300;

/// Trennt im erkannten Text einer PDF die Seiten (wie bei `pdftotext`)
pub const PAGE_BREAK: char = '\u{c}';

/// Text je Seite; `None`, wenn er sich den Seiten nicht zuordnen lässt (vor der
/// Einführung von [`PAGE_BREAK`] erkannt oder gekürzt)
pub fn split_pages(text: &str, count: i64) -> Option<Vec<&str>> {
    let pages: Vec<&str> = text.split(PAGE_BREAK).collect();
    (pages.len() as i64 == count).then_some(pages)
}

/// Grenzen für ZIP-Container (Office-Dateien), Schutz vor „Zip-Bomben“
const ZIP_MAX_ENTRIES: usize = 20_000;
const ZIP_MAX_ENTRY: u64 = 256 * 1024 * 1024;
const ZIP_MAX_TOTAL: u64 = 1024 * 1024 * 1024;
/// Größtes Vorschaubild, das aus einem MuseScore-Archiv gelesen wird
const THUMB_MAX: u64 = 16 * 1024 * 1024;

pub async fn extract(path: &Path, ext: &str, opts: &ExtractOptions) -> Result<Extracted> {
    let mut out = match ext {
        "pdf" => extract_pdf(path, opts).await?,
        "png" | "jpg" | "jpeg" | "tif" | "tiff" | "bmp" | "gif" | "webp" => {
            if opts.ocr {
                Extracted { text: ocr_image(path, &opts.ocr_lang).await?, page_count: Some(1), scan: false }
            } else {
                Extracted { text: String::new(), page_count: Some(1), scan: false }
            }
        }
        "docx" | "docm" | "dotx" => blocking_zip(path, |z| zip_xml(z, &["word/document.xml"], "word/")).await?,
        "pptx" => blocking_zip(path, |z| zip_xml(z, &[], "ppt/slides/slide")).await?,
        "odt" | "odp" | "ott" => blocking_zip(path, |z| zip_xml(z, &["content.xml"], "")).await?,
        "xlsx" | "xlsm" | "xlsb" | "xls" | "ods" => {
            let p = path.to_path_buf();
            let zipped = ext != "xls";
            tokio::task::spawn_blocking(move || {
                if zipped {
                    let file = std::io::BufReader::new(std::fs::File::open(&p)?);
                    let mut z = zip::ZipArchive::new(file).context("Ungültige Tabellendatei")?;
                    check_zip(&mut z)?;
                }
                spreadsheet(&p)
            })
            .await??
        }
        "mscz" => blocking_zip(path, musescore_zip).await?,
        "mscx" => {
            let p = path.to_path_buf();
            let text = tokio::task::spawn_blocking(move || {
                let mut xml = String::new();
                std::fs::File::open(&p)?.take(ZIP_MAX_ENTRY).read_to_string(&mut xml)?;
                crate::musescore::text(&xml)
            })
            .await??;
            Extracted { text, page_count: None, scan: false }
        }
        "html" | "htm" => Extracted { text: strip_html(&read_text(path).await?), page_count: None, scan: false },
        "rtf" => Extracted { text: strip_rtf(&read_text(path).await?), page_count: None, scan: false },
        "eml" => {
            let raw = tokio::fs::read(path).await?;
            let text = crate::email::parse(&raw).map(|p| crate::email::text(&p)).unwrap_or_default();
            Extracted { text, page_count: None, scan: false }
        }
        _ => {
            if is_probably_text(path).await {
                Extracted { text: read_text(path).await?, page_count: None, scan: false }
            } else {
                Extracted { text: String::new(), page_count: None, scan: false }
            }
        }
    };
    out.text = if ext == "pdf" { normalize_pages(&out.text) } else { normalize(&out.text) };
    Ok(out)
}

/// Wie [`normalize`], aber mit einem [`PAGE_BREAK`] zwischen je zwei Seiten, auch bei
/// leeren. Ganz ohne Text bleibt nichts übrig.
fn normalize_pages(s: &str) -> String {
    // Hinter der letzten Seite steht auch einer
    let s = s.strip_suffix(PAGE_BREAK).unwrap_or(s);
    let pages: Vec<String> = s.split(PAGE_BREAK).map(normalize).collect();
    if pages.iter().all(String::is_empty) {
        return String::new();
    }
    let mut out = pages.join(&format!("\n{PAGE_BREAK}"));
    if out.len() > MAX_TEXT {
        let mut cut = MAX_TEXT;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
    }
    out
}

fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(MAX_TEXT));
    let mut blank_lines = 0;
    for line in s.lines() {
        let l = line.trim_end();
        if l.trim().is_empty() {
            blank_lines += 1;
            if blank_lines > 1 {
                continue;
            }
        } else {
            blank_lines = 0;
        }
        out.push_str(l);
        out.push('\n');
        if out.len() >= MAX_TEXT {
            break;
        }
    }
    if out.len() > MAX_TEXT {
        let mut cut = MAX_TEXT;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
    }
    out.trim().to_string()
}

async fn read_text(path: &Path) -> Result<String> {
    let bytes = tokio::fs::read(path).await?;
    let bytes = if bytes.len() > MAX_TEXT { &bytes[..MAX_TEXT] } else { &bytes[..] };
    Ok(match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        // Fallback: Latin-1 (häufig bei alten Windows-Textdateien)
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    })
}

async fn is_probably_text(path: &Path) -> bool {
    let Ok(mut f) = tokio::fs::File::open(path).await else { return false };
    let mut buf = vec![0u8; 8192];
    use tokio::io::AsyncReadExt;
    let Ok(n) = f.read(&mut buf).await else { return false };
    let buf = &buf[..n];
    !buf.contains(&0) && (std::str::from_utf8(buf).is_ok() || n < 8192)
}

/// Startet ein Programm und bricht es nach `secs` Sekunden ab.
async fn run(cmd: &mut Command, secs: u64) -> Result<Vec<u8>> {
    let program = cmd.as_std().get_program().to_string_lossy().into_owned();
    let fut = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output();
    // Bei Zeitüberschreitung wird der Prozess durch `kill_on_drop` beendet
    let out = tokio::time::timeout(std::time::Duration::from_secs(secs), fut)
        .await
        .map_err(|_| anyhow::anyhow!("{program} nach {secs} s abgebrochen"))?
        .with_context(|| format!("Programm konnte nicht gestartet werden: {cmd:?}"))?;
    if !out.status.success() {
        bail!(
            "{:?} fehlgeschlagen: {}",
            cmd.as_std().get_program(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out.stdout)
}

pub(crate) async fn pdf_page_count(path: &Path) -> Option<i64> {
    let out = run(Command::new("pdfinfo").arg(path), T_INFO).await.ok()?;
    String::from_utf8_lossy(&out)
        .lines()
        .find_map(|l| l.strip_prefix("Pages:").and_then(|v| v.trim().parse().ok()))
}

/// Textebene einer PDF
async fn pdf_text(path: &Path) -> Result<String> {
    let out = run(Command::new("pdftotext").args(["-layout", "-enc", "UTF-8"]).arg(path).arg("-"), T_TEXT).await?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphanumeric()).count()
}

/// Wenig Text pro Seite => vermutlich ein Scan ohne Textebene
fn lacks_text(text: &str, pages: Option<i64>) -> bool {
    letters(text) / (pages.unwrap_or(1).max(1) as usize) < 30
}

/// Stammt der früher erkannte Text `content` einer PDF aus der OCR statt aus ihrer Textebene?
pub async fn is_scan(path: &Path, pages: Option<i64>, content: &str) -> Result<bool> {
    let layer = pdf_text(path).await?;
    Ok(lacks_text(&layer, pages) && letters(content) > letters(&layer))
}

async fn extract_pdf(path: &Path, opts: &ExtractOptions) -> Result<Extracted> {
    let pages = pdf_page_count(path).await;
    let text = pdf_text(path).await.unwrap_or_default();
    if opts.ocr && lacks_text(&text, pages) {
        match ocr_pdf(path, opts, pages).await {
            Ok(ocr) if ocr.trim().len() > text.trim().len() => {
                return Ok(Extracted { text: ocr, page_count: pages, scan: true });
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("OCR fehlgeschlagen für {}: {e:#}", path.display()),
        }
    }
    Ok(Extracted { text, page_count: pages, scan: false })
}

/// Text aller Seiten, hinter jeder ein [`PAGE_BREAK`]; `count`: Seitenzahl der PDF
async fn ocr_pdf(path: &Path, opts: &ExtractOptions, count: Option<i64>) -> Result<String> {
    let dir = opts.tmp_dir.join(format!("ocr-{:016x}", rand::random::<u64>()));
    tokio::fs::create_dir_all(&dir).await?;
    let result = async {
        let last = opts.ocr_max_pages.max(1).to_string();
        run(
            Command::new("pdftoppm")
                .args(["-r", "300", "-gray", "-png", "-l", &last])
                .arg(path)
                .arg(dir.join("p")),
            T_RENDER,
        )
        .await?;
        let mut pages = Vec::new();
        let mut rd = tokio::fs::read_dir(&dir).await?;
        while let Some(e) = rd.next_entry().await? {
            pages.push(e.path());
        }
        pages.sort();
        // Seiten parallel erkennen (tesseract nutzt pro Prozess wenige Kerne gut aus)
        let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(num_cpus::get().clamp(1, 4)));
        let mut handles = Vec::new();
        for p in pages {
            let sem = sem.clone();
            let lang = opts.ocr_lang.clone();
            handles.push(tokio::spawn(async move {
                let _permit = sem.acquire().await;
                ocr_image(&p, &lang).await
            }));
        }
        let mut text = String::new();
        // Seiten hinter `ocr_max_pages` bleiben leer
        let missing = (count.unwrap_or(0).max(0) as usize).saturating_sub(handles.len());
        for h in handles {
            // tesseract beendet seine Ausgabe selbst mit einem Seitenumbruch
            text.push_str(&h.await??.replace(PAGE_BREAK, "\n"));
            text.push_str("\n\n");
            text.push(PAGE_BREAK);
        }
        text.extend(std::iter::repeat_n(PAGE_BREAK, missing));
        Ok::<_, anyhow::Error>(text)
    }
    .await;
    let _ = tokio::fs::remove_dir_all(&dir).await;
    result
}

pub(crate) async fn ocr_image(path: &Path, lang: &str) -> Result<String> {
    let out = run(Command::new("tesseract")
        .arg(path)
        .arg("stdout")
        .args(["-l", lang])
        .env("OMP_THREAD_LIMIT", "1"), T_OCR_PAGE)
    .await?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Einzelne Seite einer PDF als JPEG, längste Seite `size` Pixel
pub async fn render_page(path: &Path, page: u32, size: u32) -> Result<Vec<u8>> {
    static BUSY: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let _permit = BUSY.acquire().await?;
    let (page, size) = (page.to_string(), size.to_string());
    run(Command::new("pdftoppm").args(["-jpeg", "-singlefile", "-f", &page, "-l", &page, "-scale-to", &size]).arg(path), T_THUMB).await
}

/// Aus den genannten Seiten (ab 1) je Teil eine PDF erzeugen, abgelegt in `dir`
pub async fn split_pdf(path: &Path, parts: &[Vec<u32>], dir: &Path) -> Result<Vec<PathBuf>> {
    run(Command::new("pdfseparate").arg(path).arg(dir.join("seite-%d.pdf")), T_SPLIT).await?;
    let mut out = Vec::with_capacity(parts.len());
    for (i, pages) in parts.iter().enumerate() {
        let files: Vec<PathBuf> = pages.iter().map(|p| dir.join(format!("seite-{p}.pdf"))).collect();
        let target = dir.join(format!("teil-{i}.pdf"));
        match files.as_slice() {
            [one] => tokio::fs::rename(one, &target).await?,
            _ => {
                run(Command::new("pdfunite").args(&files).arg(&target), T_SPLIT).await?;
            }
        }
        // Lieber abbrechen als Seiten verlieren
        let n = pdf_page_count(&target).await;
        if n != Some(pages.len() as i64) {
            bail!("Teil {} hat {} statt {} Seiten", i + 1, n.unwrap_or(0), pages.len());
        }
        out.push(target);
    }
    Ok(out)
}

/// Fehlt der PDF eine Textebene? Auch bei wenig Text nicht noch einmal, wenn sie
/// schon eine aus der Texterkennung hat (Tesseract, OCRmyPDF).
pub async fn needs_text_layer(path: &Path) -> Result<bool> {
    if !lacks_text(&pdf_text(path).await?, pdf_page_count(path).await) {
        return Ok(false);
    }
    let fonts = run(Command::new("pdffonts").arg(path), T_INFO).await?;
    Ok(!String::from_utf8_lossy(&fonts).contains("GlyphLessFont"))
}

/// Legt über die Seiten ohne Text eine unsichtbare Textebene aus der OCR; das Original
/// darunter bleibt, wie es ist. Ergebnis liegt in `dir`, `progress` bekommt fertige und alle Seiten.
pub async fn add_text_layer(path: &Path, opts: &ExtractOptions, dir: &Path, progress: impl Fn(usize, usize)) -> Result<PathBuf> {
    let count = pdf_page_count(path).await.filter(|n| *n > 0).context("Die PDF lässt sich nicht lesen")?;
    let text = pdf_text(path).await?;
    let texts: Vec<&str> = text.split(PAGE_BREAK).collect();
    let pages: Vec<i64> = (1..=count).filter(|p| texts.get(*p as usize - 1).is_none_or(|t| letters(t) < 30)).collect();
    if pages.is_empty() {
        bail!("Alle Seiten haben schon Text");
    }

    let layers = pages.clone().into_iter().map(|page| async move {
        let (n, base) = (page.to_string(), dir.join(format!("s{page}")));
        run(
            Command::new("pdftoppm")
                .args(["-cropbox", "-r", "300", "-gray", "-png", "-singlefile", "-f", &n, "-l", &n])
                .arg(path)
                .arg(&base),
            T_OCR_PAGE,
        )
        .await?;
        let image = base.with_extension("png");
        run(
            Command::new("tesseract")
                .arg(&image)
                .arg(&base)
                .args(["-l", &opts.ocr_lang, "--dpi", "300", "-c", "textonly_pdf=1", "pdf"])
                .env("OMP_THREAD_LIMIT", "1"),
            T_OCR_PAGE,
        )
        .await?;
        tokio::fs::remove_file(&image).await?;
        Ok::<_, anyhow::Error>(base.with_extension("pdf"))
    });
    let mut layers = futures_util::stream::iter(layers).buffered(num_cpus::get().clamp(1, 4));
    let mut files = Vec::with_capacity(pages.len());
    while let Some(f) = layers.next().await {
        files.push(f?);
        progress(files.len(), pages.len());
    }

    let (layer, out) = (dir.join("text.pdf"), dir.join("fertig.pdf"));
    run(Command::new("qpdf").args(["--warning-exit-0", "--empty", "--pages"]).args(&files).arg("--").arg(&layer), T_SPLIT).await?;
    if letters(&pdf_text(&layer).await?) == 0 {
        bail!("Es wurde kein Text erkannt");
    }
    let to = pages.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
    run(
        Command::new("qpdf")
            .arg("--warning-exit-0")
            .arg(path)
            .arg("--overlay")
            .arg(&layer)
            .arg(format!("--to={to}"))
            .arg("--from=1-z")
            .arg("--")
            .arg(&out),
        T_SPLIT,
    )
    .await?;

    if pdf_page_count(&out).await != Some(count) {
        bail!("Das Ergebnis hat nicht alle Seiten");
    }
    // qpdf verschiebt z. B. beschnittene Seiten (CropBox): lieber abbrechen als das Original verändern
    let checks = pages.clone().into_iter().map(|page| {
        let out = &out;
        async move {
            let (a, b) = tokio::try_join!(render_page(path, page as u32, 800), render_page(out, page as u32, 800))?;
            let same = tokio::task::spawn_blocking(move || same_image(&a, &b)).await??;
            anyhow::ensure!(same, "Seite {page} sähe danach anders aus, das Dokument bleibt unverändert");
            Ok(())
        }
    });
    futures_util::stream::iter(checks).buffered(4).try_collect::<()>().await?;
    Ok(out)
}

/// Gleich bis auf Rundungsfehler an Kanten: höchstens ein Tausendstel der Punkte weicht deutlich ab
fn same_image(a: &[u8], b: &[u8]) -> Result<bool> {
    let (a, b) = (image::load_from_memory(a)?.into_luma8(), image::load_from_memory(b)?.into_luma8());
    let off = a.iter().zip(b.iter()).filter(|(x, y)| x.abs_diff(**y) > 64).count();
    Ok(a.dimensions() == b.dimensions() && off * 1000 <= a.len())
}

type Zip = zip::ZipArchive<std::io::BufReader<std::fs::File>>;

async fn blocking_zip<F>(path: &Path, f: F) -> Result<Extracted>
where
    F: FnOnce(&mut Zip) -> Result<String> + Send + 'static,
{
    let p = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let file = std::io::BufReader::new(std::fs::File::open(&p)?);
        let mut z = zip::ZipArchive::new(file).context("Ungültige Datei (kein lesbares ZIP-Archiv)")?;
        check_zip(&mut z)?;
        Ok(Extracted { text: f(&mut z)?, page_count: None, scan: false })
    })
    .await?
}

/// Lehnt ZIP-Container ab, die entpackt unverhältnismäßig groß würden.
fn check_zip<R: std::io::Read + std::io::Seek>(z: &mut zip::ZipArchive<R>) -> Result<()> {
    if z.len() > ZIP_MAX_ENTRIES {
        bail!("Datei enthält zu viele Einträge ({})", z.len());
    }
    let mut total = 0u64;
    for i in 0..z.len() {
        let e = z.by_index_raw(i)?;
        if e.size() > ZIP_MAX_ENTRY {
            bail!("Eintrag „{}“ ist entpackt zu groß", String::from_utf8_lossy(e.name_raw()));
        }
        total += e.size();
    }
    if total > ZIP_MAX_TOTAL {
        bail!("Datei ist entpackt zu groß");
    }
    Ok(())
}

/// Liest XML-Dateien aus einem ZIP-Container. `exact`: exakte Pfade,
/// `prefix`: zusätzlich alle `.xml`-Einträge mit diesem Präfix (bei leerem Präfix keine).
fn zip_xml(z: &mut Zip, exact: &[&str], prefix: &str) -> Result<String> {
    let mut names: Vec<String> = exact.iter().map(|s| s.to_string()).collect();
    if !prefix.is_empty() {
        let mut extra: Vec<String> = z
            .file_names()
            .flatten()
            .filter(|n| n.starts_with(prefix) && n.ends_with(".xml") && !names.contains(&n.to_string()))
            .filter(|n| {
                // In Word nur Kopf-/Fußzeilen und Fußnoten zusätzlich
                !prefix.starts_with("word/")
                    || ["header", "footer", "footnotes", "endnotes"].iter().any(|k| n.contains(k))
            })
            .map(|s| s.to_string())
            .collect();
        // Folien in natürlicher Reihenfolge (slide2 vor slide10)
        extra.sort_by_key(|n| {
            let digits: String = n.chars().filter(|c| c.is_ascii_digit()).collect();
            (digits.parse::<u64>().unwrap_or(0), n.clone())
        });
        names.extend(extra);
    }
    let mut text = String::new();
    for name in names {
        let Ok(entry) = z.by_name(&name) else { continue };
        // Angegebene Größen können lügen: nie mehr als die Grenze lesen
        let mut xml = String::new();
        entry.take(ZIP_MAX_ENTRY).read_to_string(&mut xml)?;
        xml_text(&xml, &mut text);
        text.push('\n');
        if text.len() > MAX_TEXT {
            break;
        }
    }
    Ok(text)
}

/// Partitur aus einem MuseScore-Archiv. Neben ihr können dort die
/// Einzelstimmen liegen (`Excerpts/…`), die nur Teile davon wiederholen.
fn musescore_zip(z: &mut Zip) -> Result<String> {
    let mut read = |name: &str| -> Result<String> {
        let mut xml = String::new();
        z.by_name(name)?.take(ZIP_MAX_ENTRY).read_to_string(&mut xml)?;
        Ok(xml)
    };
    let listed = read("META-INF/container.xml").ok().and_then(|c| crate::musescore::score_path(&c));
    if let Some(xml) = listed.and_then(|p| read(&p).ok()) {
        return crate::musescore::text(&xml);
    }
    let name = z
        .file_names()
        .flatten()
        .filter(|n| n.to_ascii_lowercase().ends_with(".mscx"))
        .min_by_key(|n| n.matches('/').count())
        .map(|n| n.to_string())
        .context("Im MuseScore-Archiv fehlt die Partitur")?;
    let mut xml = String::new();
    z.by_name(&name)?.take(ZIP_MAX_ENTRY).read_to_string(&mut xml)?;
    crate::musescore::text(&xml)
}

fn xml_text(xml: &str, out: &mut String) {
    let mut reader = crate::util::xml_reader(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Text(t)) => {
                if let Ok(s) = t.decode() {
                    out.push_str(&s);
                }
            }
            Ok(Event::GeneralRef(r)) => out.push_str(&crate::util::xml_ref(&r, quick_xml::escape::resolve_predefined_entity)),
            Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                b"tab" => out.push('\t'),
                b"br" | b"cr" | b"line-break" => out.push('\n'),
                b"s" => out.push(' '),
                _ => {}
            },
            Ok(Event::End(e)) => {
                if matches!(e.local_name().as_ref(), b"p" | b"h" | b"tr" | b"li") {
                    out.push('\n');
                } else if matches!(e.local_name().as_ref(), b"tc" | b"table-cell") {
                    out.push('\t');
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn spreadsheet(path: &Path) -> Result<Extracted> {
    use calamine::{open_workbook_auto, Data, Reader};
    let mut wb = open_workbook_auto(path).context("Tabelle konnte nicht gelesen werden")?;
    let mut text = String::new();
    let sheets = wb.sheet_names().to_owned();
    for name in &sheets {
        let Ok(range) = wb.worksheet_range(name) else { continue };
        text.push_str(name);
        text.push('\n');
        for row in range.rows() {
            let mut first = true;
            for cell in row {
                if !first {
                    text.push('\t');
                }
                first = false;
                match cell {
                    Data::Empty => {}
                    Data::String(s) => text.push_str(s),
                    other => text.push_str(&other.to_string()),
                }
            }
            text.push('\n');
            if text.len() > MAX_TEXT {
                break;
            }
        }
        text.push('\n');
    }
    Ok(Extracted { text, page_count: Some(sheets.len() as i64), scan: false })
}

pub fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    let mut skip_until: Option<&str> = None;
    let lower = html.to_ascii_lowercase();
    let mut i = 0;
    let bytes = html.as_bytes();
    while i < bytes.len() {
        if let Some(end) = skip_until {
            if let Some(pos) = lower[i..].find(end) {
                i += pos + end.len();
            } else {
                break;
            }
            skip_until = None;
            continue;
        }
        let c = bytes[i];
        if c == b'<' {
            if lower[i..].starts_with("<script") {
                skip_until = Some("</script>");
                continue;
            }
            if lower[i..].starts_with("<style") {
                skip_until = Some("</style>");
                continue;
            }
            if lower[i..].starts_with("<br") || lower[i..].starts_with("<p") || lower[i..].starts_with("</p")
                || lower[i..].starts_with("<div") || lower[i..].starts_with("<li") || lower[i..].starts_with("<tr")
            {
                out.push('\n');
            }
            in_tag = true;
        } else if c == b'>' && in_tag {
            in_tag = false;
            out.push(' ');
        } else if !in_tag {
            // UTF-8-sicher: ganze Zeichen kopieren
            let ch_len = utf8_len(c);
            if let Some(s) = html.get(i..i + ch_len) {
                out.push_str(s);
            }
            i += ch_len;
            continue;
        }
        i += 1;
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&auml;", "ä")
        .replace("&ouml;", "ö")
        .replace("&uuml;", "ü")
        .replace("&Auml;", "Ä")
        .replace("&Ouml;", "Ö")
        .replace("&Uuml;", "Ü")
        .replace("&szlig;", "ß")
}

fn utf8_len(b: u8) -> usize {
    match b {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

/// Sehr einfache RTF-Bereinigung: Steuerwörter und Gruppen entfernen.
pub fn strip_rtf(rtf: &str) -> String {
    let mut out = String::new();
    let mut chars = rtf.chars().peekable();
    let mut depth_skip: Vec<bool> = vec![false];
    while let Some(c) = chars.next() {
        match c {
            '{' => {
                let parent = *depth_skip.last().unwrap_or(&false);
                depth_skip.push(parent);
            }
            '}' => {
                depth_skip.pop();
                if depth_skip.is_empty() {
                    depth_skip.push(false);
                }
            }
            '\\' => {
                let mut word = String::new();
                while let Some(&n) = chars.peek() {
                    if n.is_ascii_alphabetic() {
                        word.push(n);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if word.is_empty() {
                    match chars.next() {
                        Some('\'') => {
                            let h: String = chars.by_ref().take(2).collect();
                            if let Ok(b) = u8::from_str_radix(&h, 16) {
                                if !depth_skip.last().unwrap_or(&false) {
                                    out.push(b as char); // cp1252 ~ latin1
                                }
                            }
                        }
                        Some('*') => {
                            if let Some(l) = depth_skip.last_mut() {
                                *l = true;
                            }
                        }
                        Some(o) if !depth_skip.last().unwrap_or(&false) => out.push(o),
                        _ => {}
                    }
                    continue;
                }
                // numerischer Parameter
                while let Some(&n) = chars.peek() {
                    if n.is_ascii_digit() || n == '-' {
                        chars.next();
                    } else {
                        break;
                    }
                }
                if chars.peek() == Some(&' ') {
                    chars.next();
                }
                match word.as_str() {
                    "par" | "line" | "row" => out.push('\n'),
                    "tab" | "cell" => out.push('\t'),
                    "fonttbl" | "colortbl" | "stylesheet" | "info" | "pict" | "header" | "footer" => {
                        if let Some(l) = depth_skip.last_mut() {
                            *l = true;
                        }
                    }
                    _ => {}
                }
            }
            '\r' | '\n' => {}
            _ => {
                if !depth_skip.last().unwrap_or(&false) {
                    out.push(c);
                }
            }
        }
    }
    out
}

/// Vorschaubild, das MuseScore im Archiv ablegt (erste Seite). Nicht jede
/// Datei hat eins, dann `false`.
fn musescore_thumbnail(src: &Path, dest: &Path) -> Result<bool> {
    let mut z = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(src)?))?;
    check_zip(&mut z)?;
    let mut png = Vec::new();
    match z.by_name("Thumbnails/thumbnail.png") {
        Ok(e) => e.take(THUMB_MAX).read_to_end(&mut png)?,
        Err(zip::result::ZipError::FileNotFound) => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let img = image::ImageReader::new(std::io::Cursor::new(png)).with_guessed_format()?.decode()?;
    let mut page = img.thumbnail(480, 640).to_rgba8();
    // Das Papier kann durchsichtig sein: auf Weiß legen, sonst würde es schwarz
    for p in page.pixels_mut() {
        let a = p.0[3] as u32;
        for c in &mut p.0[..3] {
            *c = ((*c as u32 * a + 255 * (255 - a)) / 255) as u8;
        }
        p.0[3] = 255;
    }
    let rgb = image::DynamicImage::ImageRgba8(page).to_rgb8();
    let mut f = std::io::BufWriter::new(std::fs::File::create(dest)?);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut f, 80).encode_image(&rgb)?;
    Ok(true)
}

/// Vorschaubild erzeugen (JPEG, max. 480 px Breite).
pub async fn thumbnail(path: &Path, ext: &str, dest: &Path, tmp_dir: &Path) -> Result<bool> {
    match ext {
        "pdf" => {
            let prefix = tmp_dir.join(format!("th-{:016x}", rand::random::<u64>()));
            run(Command::new("pdftoppm")
                .args(["-f", "1", "-l", "1", "-singlefile", "-scale-to", "480", "-jpeg", "-jpegopt", "quality=80"])
                .arg(path)
                .arg(&prefix), T_THUMB)
            .await?;
            let produced = prefix.with_extension("jpg");
            tokio::fs::rename(&produced, dest).await?;
            Ok(true)
        }
        "png" | "jpg" | "jpeg" | "tif" | "tiff" | "bmp" | "gif" | "webp" => {
            let src = path.to_path_buf();
            let dst = dest.to_path_buf();
            tokio::task::spawn_blocking(move || -> Result<bool> {
                let img = image::ImageReader::open(&src)?.with_guessed_format()?.decode()?;
                let th = img.thumbnail(480, 640).to_rgb8();
                let mut f = std::io::BufWriter::new(std::fs::File::create(&dst)?);
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut f, 80).encode_image(&th)?;
                Ok(true)
            })
            .await?
        }
        "mscz" => {
            let src = path.to_path_buf();
            let dst = dest.to_path_buf();
            tokio::task::spawn_blocking(move || musescore_thumbnail(&src, &dst)).await?
        }
        _ => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_breaks() {
        // Leere erste Seite, leere mittlere, Umbruch hinter der letzten
        let t = normalize_pages("\n\u{c}  Brief  \n\n\n\nEnde\n\u{c}\u{c}Rechnung\n\u{c}");
        assert_eq!(split_pages(&t, 4).unwrap().iter().map(|p| p.trim()).collect::<Vec<_>>(), ["", "Brief\n\nEnde", "", "Rechnung"]);
        assert!(split_pages(&t, 3).is_none());
        assert_eq!(normalize_pages("\u{c}\n\u{c}"), "");
        assert_eq!(normalize_pages("Nur eine\n\u{c}"), "Nur eine");
    }

    #[test]
    fn html() {
        let t = strip_html("<html><style>x{}</style><p>Grüße &amp; mehr</p><script>alert(1)</script>ende");
        assert!(t.contains("Grüße & mehr"));
        assert!(!t.contains("alert"));
        assert!(t.contains("ende"));
    }

    #[test]
    fn xml_references() {
        let mut t = String::new();
        xml_text("<w><p>M&#252;ller &amp; S&#xF6;hne &lt;GbR&gt;</p><p>Heu & Stroh &unbekannt; Ende</p></w>", &mut t);
        assert_eq!(t, "Müller & Söhne <GbR>\nHeu & Stroh &unbekannt; Ende\n");
    }

    #[test]
    fn rtf() {
        let t = strip_rtf(r"{\rtf1\ansi{\fonttbl{\f0 Arial;}}\f0 Hallo\par Welt \'e4}");
        assert!(t.contains("Hallo"));
        assert!(t.contains("Welt ä"));
        assert!(!t.contains("Arial"));
    }

    #[tokio::test]
    async fn musescore() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("buero-mscz-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let opts = ExtractOptions { ocr: false, ocr_lang: String::new(), tmp_dir: dir.clone(), ocr_max_pages: 1 };
        let score = |t: &str| {
            format!("<museScore><Score><Staff id=\"1\"><VBox><Text><text>{t}</text></Text></VBox></Staff></Score></museScore>")
        };
        let container = r#"<container><rootfiles><rootfile full-path="Lied.mscx"/></rootfiles></container>"#;
        for with_container in [true, false] {
            let path = dir.join("lied");
            let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            let mut add = |name: &str, data: &str| {
                z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                z.write_all(data.as_bytes()).unwrap();
            };
            add("Excerpts/1/1.mscx", &score("Einzelstimme"));
            add("Lied.mscx", &score("Fuchs tot"));
            if with_container {
                add("META-INF/container.xml", container);
            }
            z.finish().unwrap();
            assert_eq!(extract(&path, "mscz", &opts).await.unwrap().text, "Fuchs tot");
        }
        let plain = dir.join("plain");
        std::fs::write(&plain, score("Hase tot")).unwrap();
        assert_eq!(extract(&plain, "mscx", &opts).await.unwrap().text, "Hase tot");
        assert!(extract(&plain, "mscz", &opts).await.is_err());
        // Echte Dateien von Hand prüfen: BUERO_TEST_MSCZ=/pfad/zur/datei.mscz
        if let Ok(p) = std::env::var("BUERO_TEST_MSCZ") {
            println!("{}", extract(Path::new(&p), "mscz", &opts).await.unwrap().text);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn musescore_thumb() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("buero-mscz-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let (src, dest) = (dir.join("lied"), dir.join("bild.jpg"));
        let write = |with_image: bool| {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&src).unwrap());
            z.start_file("Lied.mscx", zip::write::SimpleFileOptions::default()).unwrap();
            if with_image {
                // Durchsichtiges Papier
                let mut png = std::io::Cursor::new(Vec::new());
                image::RgbaImage::new(100, 140).write_to(&mut png, image::ImageFormat::Png).unwrap();
                z.start_file("Thumbnails/thumbnail.png", zip::write::SimpleFileOptions::default()).unwrap();
                z.write_all(png.get_ref()).unwrap();
            }
            z.finish().unwrap();
        };
        write(false);
        assert!(!thumbnail(&src, "mscz", &dest, &dir).await.unwrap());
        write(true);
        assert!(thumbnail(&src, "mscz", &dest, &dir).await.unwrap());
        let img = image::load_from_memory(&std::fs::read(&dest).unwrap()).unwrap().to_rgb8();
        assert!(img.get_pixel(50, 50).0.iter().all(|&c| c > 250));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn xml() {
        let mut s = String::new();
        xml_text("<w:document><w:p><w:r><w:t>Hallo</w:t></w:r><w:r><w:tab/><w:t>Welt</w:t></w:r></w:p></w:document>", &mut s);
        assert_eq!(s, "Hallo\tWelt\n");
    }
}
