// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Scannen über die Windows-Bilderfassung (WIA).
//!
//! * Scanner mit Einzug (Dokumentenscanner): Büro holt Seite für Seite ab,
//!   bis der Einzug leer ist – auf Wunsch beidseitig, leere Seiten fallen dann
//!   weg. Bewusst nicht alles in einem Abruf: Beim Brother ADS-1300 zog der
//!   Scanner dann einen größeren Stapel ein, der Treiber lieferte aber kein Bild.
//!   Dieser Treiber kehrt außerdem mitunter minutenlang nicht zurück (beobachtet
//!   bei leerem Einzug), meldet dabei Papier und beachtet kein Abbrechen. Büro
//!   wartet deshalb höchstens [`QUIET`] auf neue Daten und gibt den Treiber dann
//!   frei, sonst wäre der Scanner noch minutenlang „beschäftigt“ ([`release`]).
//!   Nach einem Papierstau lässt der Treiber die schon gescannten Bilder im Gerät
//!   liegen und hält sie beim nächsten Mal für dessen Antwort: Jeder Scan brach
//!   dann sofort ab, bis man den Scanner neu startete. Büro holt sie ab, siehe
//!   [`drain`].
//! * Flachbettscanner: der Scan-Dialog von Windows (Vorschau, Farbe,
//!   Auflösung), eine Seite je Durchgang.
//!
//! Eine Seite ist unkomprimiert rund 26 MB groß. Die Seiten bleiben deshalb als
//! Dateien im Zwischenspeicher, und die Oberfläche holt sie einzeln ab: Ein
//! ganzer Stapel auf einmal sprengt den Speicher der Webansicht (Absturz).
//!
//! Zuschneiden, Aufbereiten und das Zusammenfügen zur PDF übernimmt die
//! Scan-Ansicht der Oberfläche, die Texterkennung danach der Server.

use std::io::{Read, Write};
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{implement, Interface, BSTR, GUID, HSTRING, PCWSTR};
use windows::Win32::Devices::ImageAcquisition::{
    IWiaDevMgr2, IWiaItem2, IWiaPropertyStorage, IWiaTransfer, IWiaTransferCallback, IWiaTransferCallback_Impl, WiaDevMgr2,
    WiaTransferParams, WIA_CATEGORY_FEEDER, WIA_TRANSFER_MSG_END_OF_STREAM,
};
use windows::Win32::Devices::Usb::{IOCTL_CANCEL_IO, IOCTL_SET_TIMEOUT, READ_DATA_PIPE, USBSCAN_TIMEOUT};
use windows::Win32::Foundation::{HANDLE, HGLOBAL, S_FALSE};
use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, PROPSPEC, PROPSPEC_0, PROPVARIANT, PRSPEC_PROPID};
use windows::Win32::System::Com::{
    CLSIDFromProgID, CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, IStream, CLSCTX_INPROC_SERVER,
    CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, STREAM_SEEK_END, STREAM_SEEK_SET, DISPATCH_FLAGS, DISPATCH_METHOD, DISPATCH_PROPERTYGET,
    DISPPARAMS, EXCEPINFO,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::UI::Shell::{IProgressDialog, PROGDLG_MARQUEEPROGRESS, PROGDLG_NOMINIMIZE, PROGDLG_NOTIME};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE};

/// `WiaDeviceType.ScannerDeviceType`
const SCANNER: i32 = 1;
/// `WiaImageIntent.UnspecifiedIntent` (Farbe wählt man im Dialog)
const INTENT_UNSPECIFIED: i32 = 0;
/// `WiaImageIntent.ColorIntent`
const INTENT_COLOR: i32 = 1;
/// `WiaImageBias.MaximizeQuality`
const MAXIMIZE_QUALITY: i32 = 131072;
/// BMP: das Format, das jeder WIA-Treiber liefern muss
const FORMAT_BMP: &str = "{B96B3CAB-0728-11D3-9D7B-0000F81EF32E}";
/// Auflösung beim Scannen über den Einzug (gut für die Texterkennung)
pub const FEEDER_DPI: i32 = 300;

// WIA-Eigenschaften
const DOCUMENT_HANDLING_CAPABILITIES: &str = "3086";
const PORT_NAME: u32 = 6;
const PNP_ID: u32 = 16;
const DOCUMENT_HANDLING_SELECT: u32 = 3088;
const PAGES: u32 = 3096;
const CURRENT_INTENT: u32 = 6146;
const HORIZONTAL_RESOLUTION: u32 = 6147;
const VERTICAL_RESOLUTION: u32 = 6148;
const FEEDER: i32 = 1;
const DUPLEX: i32 = 4;
const FRONT_ONLY: i32 = 32;

/// So lange darf der Scanner nichts Neues liefern (Aufwärmen, Einziehen)
const QUIET: Duration = Duration::from_secs(30);
/// So lange hat er danach Zeit, auf das Abbrechen zu reagieren
const GRACE: Duration = Duration::from_secs(5);
/// Scheitert ein Abruf schneller, hat der Scanner noch kein Blatt eingezogen
const AT_ONCE: Duration = Duration::from_secs(1);
/// So lange darf das Abholen liegengebliebener Daten dauern
const DRAIN: Duration = Duration::from_secs(20);
/// Größer wird keine Seite: Der Treiber liefert sonst endlos
const MAX_PAGE: u64 = 256 * 1024 * 1024;
/// Mehr Seiten liefert kein Einzug am Stück
const MAX_PAGES: u32 = 1000;

/// `CLSID_ProgressDialog`: Fortschrittsfenster von Windows
const PROGRESS_DIALOG: GUID = GUID::from_u128(0xf8383852_fcd3_11d1_a6b9_006097df5bd4);
const WIA_ERROR_PAPER_EMPTY: u32 = 0x8021_0003;
const DISP_E_EXCEPTION: i32 = 0x8002_0009_u32 as i32;
const LOCALE_USER_DEFAULT: u32 = 0x0400;

/// Endung der Rohdaten, die ein gescheiterter Durchgang im Scanner hinterließ (siehe [`drain`])
const LEFTOVER: &str = "rest";
/// So lange bleiben Seiten liegen, die die Oberfläche nicht abgeholt hat
const KEEP: Duration = Duration::from_secs(24 * 60 * 60);

/// Ergebnis eines Scan-Durchgangs
#[derive(Default, serde::Serialize)]
pub struct Scanned {
    /// Dateinamen der Seiten im Zwischenspeicher (siehe [`page_file`])
    pub pages: Vec<String>,
    /// Hinweis, wenn der Durchgang vorzeitig endete (Seiten bis dahin sind dabei)
    pub warning: Option<String>,
    /// Weggelassene leere Seiten (beidseitig)
    pub blank: u32,
}

/// Datei einer gescannten Seite; nur Namen, die [`save`] vergibt
pub fn page_file(tmp_dir: &Path, name: &str) -> Option<PathBuf> {
    let (nr, ext) = name.strip_prefix("scan-")?.split_once('.')?;
    let ok = !nr.is_empty()
        && nr.chars().all(|c| c.is_ascii_digit())
        && !ext.is_empty()
        && ext.chars().all(|c| c.is_ascii_alphanumeric());
    ok.then(|| tmp_dir.join(name))
}

/// Liegengebliebene Seiten früherer Durchgänge löschen
fn clean_up(tmp_dir: &Path, keep: Duration) {
    for e in std::fs::read_dir(tmp_dir).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|a| a >= keep));
        if let Some(f) = e.file_name().to_str().and_then(|n| page_file(tmp_dir, n)).filter(|_| old) {
            let _ = std::fs::remove_file(f);
        }
    }
}

struct WiaError {
    code: u32,
    message: String,
}

impl From<windows::core::Error> for WiaError {
    fn from(e: windows::core::Error) -> Self {
        failed(e.code().0 as u32, e.message())
    }
}

/// Fehlercode mit verständlicher Meldung
fn failed(code: u32, detail: String) -> WiaError {
    let message = error_text(code).map_or_else(|| format!("Scannen fehlgeschlagen: {detail} (0x{code:08X})"), str::to_string);
    WiaError { code, message }
}

type WiaResult<T> = Result<T, WiaError>;

fn plain(message: impl Into<String>) -> WiaError {
    WiaError { code: 0, message: message.into() }
}

/// Scannt über den Einzug (alle eingelegten Blätter) oder, bei einem
/// Flachbettscanner, eine Seite über den Windows-Dialog.
///
/// `on_page` meldet jede Seite sofort, damit die Oberfläche sie schon verarbeiten
/// kann, während der Scanner weiterläuft; das Ergebnis nennt noch einmal alle.
pub fn acquire(tmp_dir: &Path, duplex: bool, dpi: i32, on_page: &dyn Fn(&str)) -> Result<Scanned, String> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = acquire_inner(tmp_dir, duplex, dpi, on_page).map_err(|e| e.message);
        if init.is_ok() {
            CoUninitialize();
        }
        res
    }
}

unsafe fn acquire_inner(tmp_dir: &Path, duplex: bool, dpi: i32, on_page: &dyn Fn(&str)) -> WiaResult<Scanned> {
    let wide: Vec<u16> = "WIA.CommonDialog\0".encode_utf16().collect();
    let clsid = CLSIDFromProgID(PCWSTR(wide.as_ptr()))
        .map_err(|_| plain("Die Windows-Bilderfassung (WIA) ist auf diesem Rechner nicht verfügbar."))?;
    let dialog: IDispatch = CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER)
        .map_err(|e| plain(format!("Windows-Bilderfassung lässt sich nicht starten: {}", e.message())))?;
    std::fs::create_dir_all(tmp_dir).map_err(|e| plain(format!("Zwischenspeicher: {e}")))?;
    clean_up(tmp_dir, KEEP);

    // Scanner wählen (fragt nur nach, wenn mehrere angeschlossen sind)
    let chosen = invoke(&dialog, "ShowSelectDevice", DISPATCH_METHOD, vec![SCANNER.into(), false.into(), false.into()])?;
    let Ok(device) = IDispatch::try_from(&chosen) else {
        return Ok(Scanned::default());
    };
    // Zählt als eigener Verweis: Sonst bliebe die Verbindung zum Scanner offen
    drop(chosen);
    let caps = get_prop(&device, DOCUMENT_HANDLING_CAPABILITIES).unwrap_or(0);
    if caps & FEEDER == 0 {
        return flatbed(&dialog, tmp_dir);
    }
    let id = invoke(&device, "DeviceID", DISPATCH_PROPERTYGET, vec![])?;
    let id = BSTR::try_from(&id).map_err(|_| plain("Der Scanner nennt keine Kennung."))?.to_string();
    // Der Einzug bekommt seine eigene Verbindung. Mit zweien zugleich brach der
    // Treiber des Brother ADS-1300 bei 600 dpi ab, danach hing der Scanner.
    drop(device);
    feeder(id, duplex && caps & DUPLEX != 0, dpi, tmp_dir, on_page)
}

/// Meldungen aus dem laufenden Durchgang
enum Event {
    /// Es kommen Daten
    Progress,
    /// Fertige Seite (BMP)
    Image(Vec<u8>),
    Done(WiaResult<()>),
}

/// Einzug: alle Blätter nacheinander. Der Treiber läuft in einem eigenen
/// Thread, damit er Büro nicht mit aufhält, wenn er hängt.
unsafe fn feeder(id: String, duplex: bool, dpi: i32, tmp_dir: &Path, on_page: &dyn Fn(&str)) -> WiaResult<Scanned> {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let port = Arc::new(OnceLock::new());
    let found = port.clone();
    let dir = tmp_dir.to_path_buf();
    let driver = std::thread::spawn(move || {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED);
        let res = transfer(&id, duplex, dpi, &tx, &stop, &found, &dir);
        let _ = tx.send(Event::Done(res));
        if init.is_ok() {
            CoUninitialize();
        }
    });
    // Ohne Fenster geht es auch, dann fehlt nur das Abbrechen
    let window: Option<IProgressDialog> = CoCreateInstance(&PROGRESS_DIALOG, None, CLSCTX_INPROC_SERVER).ok();
    if let Some(w) = &window {
        let _ = w.SetTitle(&HSTRING::from("Scannen"));
        let _ = w.SetLine(1, &HSTRING::from("Scanner läuft …"), false, None);
        let _ = w.SetCancelMsg(&HSTRING::from("Scan wird abgebrochen …"), None);
        let _ = w.StartProgressDialog(None, None, PROGDLG_MARQUEEPROGRESS | PROGDLG_NOTIME | PROGDLG_NOMINIMIZE, None);
    }
    let res = collect(&rx, &cancel, (QUIET, GRACE), duplex, tmp_dir, on_page, &|n| {
        // Dieser Thread besitzt COM-Fenster, deren Nachrichten nicht liegen bleiben dürfen
        let mut m = MSG::default();
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        window.as_ref().is_some_and(|w| {
            if n > 0 {
                let _ = w.SetLine(2, &HSTRING::from(format!("Gescannte Seiten: {n}")), false, None);
            }
            w.HasUserCancelled().as_bool()
        })
    });
    if let Some(w) = &window {
        let _ = w.StopProgressDialog();
    }
    // Aufgegeben, aber der Treiber hängt noch
    if cancel.load(Ordering::SeqCst) && !driver.is_finished() {
        if let Some(p) = port.get() {
            let _ = release(p);
        }
    }
    res
}

/// Seiten entgegennehmen, bis der Durchgang endet, abgebrochen wird oder der
/// Scanner sich nicht mehr meldet. `limits`: siehe [`QUIET`] und [`GRACE`];
/// `poll` bekommt die Seitenzahl und meldet, ob der Benutzer abbricht.
fn collect(
    rx: &Receiver<Event>,
    cancel: &AtomicBool,
    limits: (Duration, Duration),
    drop_blank: bool,
    tmp_dir: &Path,
    on_page: &dyn Fn(&str),
    poll: &dyn Fn(u32) -> bool,
) -> WiaResult<Scanned> {
    const SILENT: &str = "Der Scanner liefert nichts mehr. Liegt Papier im Einzug? Bitte noch einmal versuchen. Hilft das nicht, den Scanner aus- und wieder einschalten.";
    const CUT_OFF: &str = "Der Scanner hat mindestens eine Seite unvollständig geliefert.";
    const NOTHING: &str = "Der Scanner hat kein Bild geliefert. Bitte das Papier neu einlegen und noch einmal versuchen. Hilft das nicht, den Scanner aus- und wieder einschalten.";
    const KEPT: &str = "Die Seiten bis dahin sind übernommen.";
    let mut out = Scanned::default();
    let mut last = Instant::now();
    // Seit wann und warum abgebrochen wird (`None`: vom Benutzer)
    let mut stopped: Option<(Instant, Option<WiaError>)> = None;
    let mut end = Ok(());
    // Eine Seite kam ohne (vollständiges) Bild
    let mut lost = false;
    loop {
        let seen = out.pages.len() as u32 + out.blank;
        if stopped.is_none() {
            let why = if poll(seen) {
                Some(None)
            } else if last.elapsed() >= limits.0 {
                Some(Some(plain(SILENT)))
            } else if seen >= MAX_PAGES {
                Some(Some(plain(format!("Nach {MAX_PAGES} Seiten angehalten."))))
            } else {
                None
            };
            if let Some(why) = why {
                cancel.store(true, Ordering::SeqCst);
                stopped = Some((Instant::now(), why));
            }
        } else {
            poll(seen);
        }
        if stopped.as_ref().is_some_and(|(at, _)| at.elapsed() >= limits.1) {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Event::Progress) => last = Instant::now(),
            Ok(Event::Image(data)) => {
                last = Instant::now();
                if stopped.is_some() {
                    continue;
                }
                if is_cut_off(&data) {
                    lost = true;
                    continue;
                }
                if drop_blank && is_blank(&data) {
                    out.blank += 1;
                    continue;
                }
                let name = new_name("bmp");
                if let Err(e) = std::fs::write(tmp_dir.join(&name), &data) {
                    // z. B. Datenträger voll
                    let _ = std::fs::remove_file(tmp_dir.join(&name));
                    cancel.store(true, Ordering::SeqCst);
                    stopped = Some((Instant::now(), Some(plain(format!("Zwischenspeicher: {e}")))));
                    continue;
                }
                on_page(&name);
                out.pages.push(name);
            }
            Ok(Event::Done(r)) => {
                end = r;
                break;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                end = Err(plain("Scannen unerwartet beendet."));
                break;
            }
        }
    }
    let error = match (stopped, end) {
        (Some((_, None)), _) => {
            if !out.pages.is_empty() {
                out.warning = Some(format!("Scan abgebrochen. {KEPT}"));
            }
            return Ok(out);
        }
        (Some((_, Some(e))), _) => e,
        (None, Ok(())) if lost => plain(CUT_OFF),
        (None, Err(e)) if lost && e.code == WIA_ERROR_PAPER_EMPTY => plain(CUT_OFF),
        // So endet der Stapel üblicherweise
        (None, Err(e)) if e.code == WIA_ERROR_PAPER_EMPTY && (!out.pages.is_empty() || out.blank > 0) => return Ok(out),
        (None, Err(e)) => e,
        // Beobachtet beim Brother ADS-1300 nach einem Papierstau
        (None, Ok(())) if out.pages.is_empty() && out.blank == 0 => plain(NOTHING),
        (None, Ok(())) => return Ok(out),
    };
    if out.pages.is_empty() {
        return Err(error);
    }
    out.warning = Some(format!("{} {KEPT}", error.message));
    Ok(out)
}

/// Einzug einstellen und alles abholen
unsafe fn transfer(id: &str, duplex: bool, dpi: i32, tx: &Sender<Event>, cancel: &Arc<AtomicBool>, port: &OnceLock<String>, tmp_dir: &Path) -> WiaResult<()> {
    let manager: IWiaDevMgr2 = CoCreateInstance(&WiaDevMgr2, None, CLSCTX_LOCAL_SERVER)?;
    let root = manager.CreateDevice(0, &BSTR::from(id))?;
    if let Some(p) = usb_port(&root) {
        let _ = port.set(p);
    }
    let item = child(&root, Some(&WIA_CATEGORY_FEEDER))
        .or_else(|| child(&root, None))
        .ok_or_else(|| plain("Der Scanner meldet keinen Scanbereich."))?;
    if duplex {
        write_prop(&item, DOCUMENT_HANDLING_SELECT, DUPLEX)?;
    } else if write_prop(&item, DOCUMENT_HANDLING_SELECT, FRONT_ONLY).is_err() {
        let _ = write_prop(&item, DOCUMENT_HANDLING_SELECT, FEEDER);
    }
    // Je Abruf eine Seite (nicht 0 für alle, siehe oben)
    let _ = write_prop(&item, PAGES, 1);
    // Farbe und Auflösung (die Absicht setzt die Auflösung zurück, daher zuerst)
    let _ = write_prop(&item, CURRENT_INTENT, INTENT_COLOR);
    // Nicht jeder Scanner kann jede Auflösung
    for dpi in [dpi, FEEDER_DPI] {
        if write_prop(&item, HORIZONTAL_RESOLUTION, dpi).is_ok() && write_prop(&item, VERTICAL_RESOLUTION, dpi).is_ok() {
            break;
        }
    }

    let job: IWiaTransfer = item.cast()?;
    // WIA ruft aus anderen Threads derselben COM-Umgebung (MTA) zurück, dort ist das erlaubt
    #[allow(clippy::arc_with_non_send_sync)]
    let images = Arc::new(Mutex::new(Images { tx: tx.clone(), open: None, count: 0 }));
    let callback: IWiaTransferCallback = Callback { images: images.clone(), cancel: cancel.clone(), progress: AtomicU64::new(0) }.into();
    let mut retried = false;
    loop {
        let before = images.lock().unwrap().count;
        let start = Instant::now();
        if let Err(e) = job.Download(0, &callback) {
            let at_once = start.elapsed() < AT_ONCE;
            let mut e = WiaError::from(e);
            // Nach dem Abbrechen nicht: Da kann schon der nächste Durchgang laufen
            if e.code == WIA_ERROR_PAPER_EMPTY || cancel.load(Ordering::SeqCst) {
                return Err(e);
            }
            let left = port.get().and_then(|p| open_port(p).ok()).map_or(0, |mut p| {
                // Zur Fehlersuche aufheben, was der Scanner geschickt hat
                let file = tmp_dir.join(new_name(LEFTOVER));
                let mut keep = std::fs::File::create(&file).ok();
                let n = drain(&mut p, keep.as_mut().map(|f| f as &mut dyn Write), DRAIN, tx, cancel);
                if n == 0 {
                    drop(keep);
                    let _ = std::fs::remove_file(&file);
                }
                n
            });
            if left == 0 || cancel.load(Ordering::SeqCst) {
                return Err(e);
            }
            // Reste vom letzten Mal: Jetzt antwortet der Scanner wieder richtig
            if at_once && before == 0 && !retried {
                retried = true;
                images.lock().unwrap().open = None;
                continue;
            }
            // Reste aus diesem Durchgang. Nicht von selbst weitermachen: Die
            // Blätter dazu sind schon durchgelaufen und fehlten sonst unbemerkt.
            if !at_once {
                e.message.push_str(" Blätter, die schon durchgelaufen sind, aber hier fehlen, bitte noch einmal einlegen.");
            }
            return Err(e);
        }
        let mut i = images.lock().unwrap();
        if !cancel.load(Ordering::SeqCst) {
            i.finish()?;
        }
        // Üblich ist am Ende die Meldung „kein Papier“, siehe [`collect`]
        if i.count == before || cancel.load(Ordering::SeqCst) {
            return Ok(());
        }
    }
}

unsafe fn child(root: &IWiaItem2, category: Option<&GUID>) -> Option<IWiaItem2> {
    let items = root.EnumChildItems(category.map(|c| c as *const _)).ok()?;
    let (mut item, mut n) = (None, 0);
    items.Next(1, &mut item, &mut n).ok()?;
    item
}

unsafe fn write_prop(item: &IWiaItem2, id: u32, value: i32) -> windows::core::Result<()> {
    let spec = PROPSPEC { ulKind: PRSPEC_PROPID, Anonymous: PROPSPEC_0 { propid: id } };
    item.cast::<IWiaPropertyStorage>()?.WriteMultiple(1, &spec, &PROPVARIANT::from(value), 2)
}

unsafe fn read_text(item: &IWiaItem2, id: u32) -> Option<String> {
    let spec = PROPSPEC { ulKind: PRSPEC_PROPID, Anonymous: PROPSPEC_0 { propid: id } };
    let mut value = PROPVARIANT::default();
    item.cast::<IWiaPropertyStorage>().ok()?.ReadMultiple(1, &spec, &mut value).ok()?;
    BSTR::try_from(&value).ok().map(|b| b.to_string())
}

/// USB-Anschluss des Scanners (z. B. `\\.\Usbscan0`). Nur bei Brother: Andere Treiber
/// lassen nach bisheriger Kenntnis nichts liegen.
unsafe fn usb_port(root: &IWiaItem2) -> Option<String> {
    let brother = read_text(root, PNP_ID)?.to_ascii_lowercase().contains("vid_04f9");
    read_text(root, PORT_NAME).filter(|p| brother && p.to_ascii_lowercase().starts_with(r"\\.\usbscan"))
}

/// Anschluss zum Lesen öffnen; wo nichts liegt, kehrt das Lesen nach kurzer Zeit zurück
unsafe fn open_port(port: &str) -> std::io::Result<std::fs::File> {
    let file = std::fs::OpenOptions::new().read(true).write(true).share_mode(3).open(port)?;
    // Sekunden; ohne diese Grenze wartete das Lesen womöglich endlos
    control(&file, IOCTL_SET_TIMEOUT, &USBSCAN_TIMEOUT { TimeoutRead: 1, TimeoutWrite: 1, TimeoutEvent: 1 })?;
    Ok(file)
}

/// Wartendes Lesen des Treibers abbrechen: Er meldet dann „Verbindung unterbrochen“ und gibt den Scanner frei
unsafe fn release(port: &str) -> std::io::Result<()> {
    control(&open_port(port)?, IOCTL_CANCEL_IO, &READ_DATA_PIPE)
}

/// Anweisung an den USB-Scannertreiber von Windows (usbscan.sys)
unsafe fn control<T>(port: &std::fs::File, code: u32, input: &T) -> std::io::Result<()> {
    let mut n = 0;
    DeviceIoControl(HANDLE(port.as_raw_handle()), code, Some(std::ptr::from_ref(input).cast()), std::mem::size_of::<T>() as u32, None, 0, Some(&mut n), None)?;
    Ok(())
}

/// Liegengebliebene Daten abholen und nach `keep` schreiben; Ergebnis: Anzahl Bytes
fn drain(port: &mut dyn Read, mut keep: Option<&mut dyn Write>, limit: Duration, tx: &Sender<Event>, cancel: &AtomicBool) -> u64 {
    let (start, mut sum) = (Instant::now(), 0);
    let mut buf = vec![0u8; 64 * 1024];
    while start.elapsed() < limit && !cancel.load(Ordering::SeqCst) {
        match port.read(&mut buf) {
            Ok(n) if n > 0 => {
                sum += n as u64;
                // Abholen ist wichtiger als Aufheben (z. B. Datenträger voll)
                if keep.as_mut().is_some_and(|k| k.write_all(&buf[..n]).is_err()) {
                    keep = None;
                }
            }
            // Nichts mehr da (Zeitgrenze)
            _ => break,
        }
        let _ = tx.send(Event::Progress);
    }
    sum
}

/// Seite, die gerade ankommt; fertige gehen an [`collect`]
struct Images {
    tx: Sender<Event>,
    open: Option<IStream>,
    count: u32,
}

impl Images {
    fn finish(&mut self) -> windows::core::Result<()> {
        let Some(stream) = self.open.take() else { return Ok(()) };
        let data = unsafe { read_all(&stream)? };
        if !data.is_empty() {
            self.count += 1;
            let _ = self.tx.send(Event::Image(data));
        }
        Ok(())
    }
}

unsafe fn read_all(stream: &IStream) -> windows::core::Result<Vec<u8>> {
    let mut size = 0;
    stream.Seek(0, STREAM_SEEK_END, Some(&mut size))?;
    stream.Seek(0, STREAM_SEEK_SET, None)?;
    let mut data = vec![0u8; size as usize];
    let mut n = 0;
    stream.Read(data.as_mut_ptr().cast(), data.len() as u32, Some(&mut n)).ok()?;
    data.truncate(n as usize);
    Ok(data)
}

#[implement(IWiaTransferCallback)]
struct Callback {
    images: Arc<Mutex<Images>>,
    cancel: Arc<AtomicBool>,
    /// zuletzt gemeldete Bytes
    progress: AtomicU64,
}

impl IWiaTransferCallback_Impl for Callback_Impl {
    fn TransferCallback(&self, _: i32, params: *const WiaTransferParams) -> windows::core::Result<()> {
        let p = unsafe { params.as_ref() };
        let mut i = self.images.lock().unwrap();
        // `S_FALSE` bricht den Durchgang ab
        if self.cancel.load(Ordering::SeqCst) || p.is_some_and(|p| p.ulTransferredBytes > MAX_PAGE) {
            i.open = None;
            return Err(S_FALSE.into());
        }
        let Some(p) = p else { return Ok(()) };
        if cfg!(test) {
            println!("  Meldung {} {} % {} Bytes 0x{:08X}", p.lMessage, p.lPercentComplete, p.ulTransferredBytes, p.hrErrorStatus.0);
        }
        if p.lMessage == WIA_TRANSFER_MSG_END_OF_STREAM as i32 {
            return i.finish();
        }
        // Nur echte Daten zählen: Ein hängender Treiber meldet endlos denselben Stand
        if self.progress.swap(p.ulTransferredBytes, Ordering::SeqCst) != p.ulTransferredBytes {
            let _ = i.tx.send(Event::Progress);
        }
        Ok(())
    }

    fn GetNextStream(&self, _: i32, _: &BSTR, _: &BSTR) -> windows::core::Result<IStream> {
        let mut i = self.images.lock().unwrap();
        if self.cancel.load(Ordering::SeqCst) {
            return Err(S_FALSE.into());
        }
        i.finish()?;
        let stream = unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true)? };
        i.open = Some(stream.clone());
        Ok(stream)
    }
}

/// Flachbett: Scan-Dialog von Windows, eine Seite
unsafe fn flatbed(dialog: &IDispatch, tmp_dir: &Path) -> WiaResult<Scanned> {
    // ShowAcquireImage(DeviceType, Intent, Bias, FormatID, AlwaysSelectDevice, UseCommonUI, CancelError)
    let image = invoke(
        dialog,
        "ShowAcquireImage",
        DISPATCH_METHOD,
        vec![
            SCANNER.into(),
            INTENT_UNSPECIFIED.into(),
            MAXIMIZE_QUALITY.into(),
            FORMAT_BMP.into(),
            false.into(),
            true.into(),
            false.into(),
        ],
    )?;
    let mut out = Scanned::default();
    if let Ok(image) = IDispatch::try_from(&image) {
        out.pages.push(save(&image, tmp_dir)?);
    }
    Ok(out)
}

/// Dateiname einer neuen Seite (siehe [`page_file`])
fn new_name(ext: &str) -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default();
    format!("scan-{nanos}.{ext}")
}

/// Bild (`ImageFile`) im Zwischenspeicher ablegen; Ergebnis: Dateiname
unsafe fn save(image: &IDispatch, tmp_dir: &Path) -> WiaResult<String> {
    let ext = invoke(image, "FileExtension", DISPATCH_PROPERTYGET, vec![])
        .ok()
        .and_then(|v| BSTR::try_from(&v).ok())
        .map(|b| b.to_string())
        .filter(|e| !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or_else(|| "bmp".into());
    let name = new_name(&ext);
    let file = tmp_dir.join(&name);
    if let Err(e) = invoke(image, "SaveFile", DISPATCH_METHOD, vec![file.display().to_string().as_str().into()]) {
        let _ = std::fs::remove_file(&file);
        return Err(e);
    }
    Ok(name)
}

/// `obj.Properties("id")`
unsafe fn property(obj: &IDispatch, id: &str) -> WiaResult<IDispatch> {
    let props = invoke(obj, "Properties", DISPATCH_PROPERTYGET, vec![])?;
    let props = IDispatch::try_from(&props).map_err(|_| plain("WIA: keine Eigenschaften"))?;
    let p = invoke(&props, "Item", DISPATCH_METHOD | DISPATCH_PROPERTYGET, vec![id.into()])?;
    IDispatch::try_from(&p).map_err(|_| plain(format!("WIA: Eigenschaft {id} fehlt")))
}

unsafe fn get_prop(obj: &IDispatch, id: &str) -> WiaResult<i32> {
    let v = invoke(&property(obj, id)?, "Value", DISPATCH_PROPERTYGET, vec![])?;
    i32::try_from(&v).map_err(|_| plain(format!("WIA: Eigenschaft {id} ist keine Zahl")))
}

/// Methode oder Eigenschaft eines Automatisierungsobjekts aufrufen
/// (`args` in der üblichen Reihenfolge)
unsafe fn invoke(obj: &IDispatch, name: &str, flags: DISPATCH_FLAGS, mut args: Vec<VARIANT>) -> WiaResult<VARIANT> {
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let names = [PCWSTR(wide.as_ptr())];
    let mut id = 0i32;
    obj.GetIDsOfNames(&GUID::zeroed(), names.as_ptr(), 1, LOCALE_USER_DEFAULT, &mut id)
        .map_err(|e| plain(format!("WIA: {name} fehlt ({})", e.message())))?;
    // IDispatch erwartet die Argumente in umgekehrter Reihenfolge
    args.reverse();
    let params = DISPPARAMS {
        rgvarg: if args.is_empty() { std::ptr::null_mut() } else { args.as_mut_ptr() },
        rgdispidNamedArgs: std::ptr::null_mut(),
        cArgs: args.len() as u32,
        cNamedArgs: 0,
    };
    let mut result = VARIANT::default();
    let mut excep = EXCEPINFO::default();
    let mut arg_err = 0u32;
    match obj.Invoke(
        id,
        &GUID::zeroed(),
        LOCALE_USER_DEFAULT,
        flags,
        &params,
        Some(&mut result),
        Some(&mut excep),
        Some(&mut arg_err),
    ) {
        Ok(()) => Ok(result),
        Err(e) => {
            let code = if e.code().0 == DISP_E_EXCEPTION && excep.scode != 0 { excep.scode } else { e.code().0 } as u32;
            let detail = excep.bstrDescription.to_string();
            Err(failed(code, if detail.is_empty() { e.message() } else { detail }))
        }
    }
}

/// Fehlercodes der Windows-Bilderfassung
fn error_text(code: u32) -> Option<&'static str> {
    Some(match code {
        0x8021_0015 => "Kein Scanner gefunden. Ist er eingeschaltet und angeschlossen?",
        // Ohne Angabe von Gründen; der Brother ADS-1300 meldet auch die offene Abdeckung als E_FAIL
        0x8021_0001 | 0x8000_4005 => {
            "Der Scanner hat abgebrochen. Bitte Papier und Abdeckung prüfen. Hilft das nicht, den Scanner aus- und wieder einschalten."
        }
        0x8021_0002 => "Papierstau im Scanner.",
        0x8021_0003 => "Kein Papier im Einzug.",
        0x8021_0004 => "Problem mit dem Papier im Scanner.",
        0x8021_0005 => "Der Scanner ist nicht erreichbar (offline).",
        0x8021_0006 => "Der Scanner ist gerade beschäftigt.",
        0x8021_0007 => "Der Scanner wärmt sich noch auf. Bitte gleich noch einmal versuchen.",
        0x8021_0008 => "Der Scanner braucht Ihre Aufmerksamkeit (siehe Gerät).",
        0x8021_000A => "Verbindung zum Scanner unterbrochen.",
        0x8021_0016 => "Die Abdeckung des Scanners ist offen.",
        0x8021_0017 => "Die Lampe des Scanners ist aus.",
        _ => return None,
    })
}

/// Aufbau einer unkomprimierten 24/32-Bit-BMP
struct Bmp {
    /// Beginn der Bildpunkte
    off: usize,
    w: usize,
    h: usize,
    /// Bytes je Bildpunkt und je Zeile
    px: usize,
    stride: usize,
}

/// `None` bei allen anderen Formaten
fn bmp_layout(bmp: &[u8]) -> Option<Bmp> {
    let u32_at = |o: usize| bmp.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let i32_at = |o: usize| u32_at(o).map(|v| v as i32);
    let bpp = bmp.get(28..30).map(|b| u16::from_le_bytes([b[0], b[1]]))?;
    let (off, w, h) = (u32_at(10)? as usize, i32_at(18)?, i32_at(22)?);
    if !bmp.starts_with(b"BM") || u32_at(30)? != 0 || !(bpp == 24 || bpp == 32) || w <= 0 || h == 0 {
        return None;
    }
    let (w, h, px) = (w as usize, h.unsigned_abs() as usize, bpp as usize / 8);
    Some(Bmp { off, w, h, px, stride: (w * px).div_ceil(4) * 4 })
}

/// Fehlen Bildpunkte? Bricht der Treiber des Brother ADS-1300 ab, liefert er
/// nur den Kopf der Datei; als Seite sähe das leer aus.
fn is_cut_off(bmp: &[u8]) -> bool {
    bmp_layout(bmp).is_some_and(|b| bmp.len() < b.off + b.stride * b.h)
}

/// Leere Seite (z. B. unbedruckte Rückseite)? Nur für unkomprimierte
/// 24/32-Bit-BMP; alles andere gilt als nicht leer. Entscheidet wie der Server,
/// siehe [`shared::is_blank_page`].
fn is_blank(bmp: &[u8]) -> bool {
    let Some(Bmp { off, w, h, px, stride }) = bmp_layout(bmp).filter(|_| !is_cut_off(bmp)) else { return false };
    // Wie auf dem Server auf höchstens 1000 Punkte verkleinern (Mittelwert je Feld)
    let long = w.max(h);
    let size = long.min(1000);
    let (sw, sh) = ((w * size / long).max(1), (h * size / long).max(1));
    let mut small = vec![0u8; sw * sh];
    for (i, out) in small.iter_mut().enumerate() {
        let (sx, sy) = (i % sw, i / sw);
        let (mut sum, mut n) = (0u64, 0u64);
        for y in sy * h / sh..(sy + 1) * h / sh {
            let row = off + y * stride;
            for x in sx * w / sw..(sx + 1) * w / sw {
                let p = &bmp[row + x * px..];
                sum += p[0] as u64 * 722 + p[1] as u64 * 7152 + p[2] as u64 * 2126;
                n += 10_000;
            }
        }
        *out = (sum / n) as u8;
    }
    shared::is_blank_page(sw as u32, sh as u32, |x, y| small[y as usize * sw + x as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bmp(w: usize, h: usize, dark: &[(usize, usize)]) -> Vec<u8> {
        let stride = (w * 3).div_ceil(4) * 4;
        let mut v = vec![0u8; 54 + stride * h];
        v[0..2].copy_from_slice(b"BM");
        v[10..14].copy_from_slice(&54u32.to_le_bytes());
        v[14..18].copy_from_slice(&40u32.to_le_bytes());
        v[18..22].copy_from_slice(&(w as i32).to_le_bytes());
        v[22..26].copy_from_slice(&(h as i32).to_le_bytes());
        v[26..28].copy_from_slice(&1u16.to_le_bytes());
        v[28..30].copy_from_slice(&24u16.to_le_bytes());
        for y in 0..h {
            for x in 0..w {
                let p = 54 + y * stride + x * 3;
                let c = if dark.contains(&(x, y)) { 20 } else { 245 };
                v[p..p + 3].fill(c);
            }
        }
        v
    }

    #[test]
    fn blank_pages() {
        assert!(is_blank(&bmp(100, 140, &[])));
        // ein paar Staubkörner sind noch leer
        assert!(is_blank(&bmp(100, 140, &[(50, 50)])));
        // Text: eine Zeile dunkler Punkte
        let text: Vec<_> = (10..90).flat_map(|x| [(x, 70), (x, 71), (x, 72)]).collect();
        assert!(!is_blank(&bmp(100, 140, &text)));
        // Dünne Kulli-Schrift: helles Blau, wenige Striche auf einem großen Blatt
        let (w, h) = (1240, 1754);
        let mut pen = bmp(w, h, &[]);
        let stride = (w * 3).div_ceil(4) * 4;
        for line in 0..4 {
            for x in 300..700 {
                for y in 0..3 {
                    let p = 54 + (300 + line * 100 + y) * stride + x * 3;
                    pen[p..p + 3].copy_from_slice(&[210, 150, 150]);
                }
            }
        }
        assert!(!is_blank(&pen), "Kulli");
        // Lochung am Rand zählt nicht
        let hole: Vec<_> = (0..20).flat_map(|i| [(3 + i % 4, 50 + i / 4), (3 + i % 4, 90 + i / 4)]).collect();
        assert!(is_blank(&bmp(100, 140, &hole)), "Lochung");
        // keine BMP: nie leer
        assert!(!is_blank(b"\x89PNG"));
    }

    /// [`collect`] mit kurzen Fristen; `keep`: Der Treiber lebt weiter, sagt aber nichts mehr
    fn run(events: Vec<Event>, keep: bool, cancel_at: Option<u32>) -> (Result<Scanned, String>, bool, Duration) {
        let dir = std::env::temp_dir().join(format!("buero-scan-collect-{}-{}", std::process::id(), new_name("x")));
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = mpsc::channel();
        events.into_iter().for_each(|e| tx.send(e).unwrap());
        let tx = keep.then_some(tx);
        let (cancel, start) = (AtomicBool::new(false), Instant::now());
        let limits = (Duration::from_millis(300), Duration::from_millis(200));
        let res = collect(&rx, &cancel, limits, true, &dir, &|_| {}, &|n| cancel_at == Some(n)).map_err(|e| e.message);
        if let Ok(r) = &res {
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), r.pages.len());
        }
        drop(tx);
        std::fs::remove_dir_all(&dir).unwrap();
        (res, cancel.into_inner(), start.elapsed())
    }

    fn sheet(blank: bool) -> Event {
        let text: Vec<_> = (20..80).flat_map(|x| [(x, 50), (x, 51)]).collect();
        Event::Image(bmp(100, 140, if blank { &[] } else { &text }))
    }

    #[test]
    fn only_blank_pages_end() {
        for end in [Ok(()), Err(failed(WIA_ERROR_PAPER_EMPTY, String::new()))] {
            let (r, cancelled, _) = run(vec![sheet(true), sheet(true), Event::Done(end)], false, None);
            let r = r.unwrap();
            assert_eq!((r.pages.len(), r.blank, r.warning, cancelled), (0, 2, None, false));
        }
        // Fertig gemeldet, aber nichts geliefert
        assert!(run(vec![Event::Done(Ok(()))], false, None).0.is_err_and(|e| e.contains("kein Bild")));
        // Gar kein Papier
        let r = run(vec![Event::Done(Err(failed(WIA_ERROR_PAPER_EMPTY, String::new())))], false, None).0;
        assert_eq!(r.err().as_deref(), Some("Kein Papier im Einzug."));
    }

    /// Beobachtet beim Brother ADS-1300: nur der Kopf der Datei, dann ein Fehler
    #[test]
    fn page_without_pixels() {
        let head = || Event::Image(bmp(100, 140, &[])[..54].to_vec());
        let r = run(vec![head(), Event::Done(Err(failed(0x8021_0001, String::new())))], false, None).0;
        assert!(r.is_err_and(|e| e.contains("hat abgebrochen")));
        assert!(run(vec![head(), Event::Done(Ok(()))], false, None).0.is_err_and(|e| e.contains("unvollständig")));
        for end in [Ok(()), Err(failed(WIA_ERROR_PAPER_EMPTY, String::new()))] {
            let r = run(vec![sheet(false), head(), Event::Done(end)], false, None).0.unwrap();
            assert_eq!((r.pages.len(), r.blank), (1, 0));
            assert!(r.warning.is_some_and(|w| w.contains("unvollständig") && w.contains("übernommen")));
        }
    }

    #[test]
    fn silent_scanner_is_given_up() {
        let (r, cancelled, took) = run(vec![], true, None);
        assert!(r.is_err_and(|e| e.contains("liefert nichts")) && cancelled);
        assert!(took < Duration::from_secs(5), "{took:?}");
        let r = run(vec![sheet(false), sheet(true)], true, None).0.unwrap();
        assert_eq!((r.pages.len(), r.blank), (1, 1));
        assert!(r.warning.is_some_and(|w| w.contains("liefert nichts") && w.contains("übernommen")));
    }

    #[test]
    fn cancelled_by_user() {
        let (r, cancelled, _) = run(vec![sheet(false), sheet(false), Event::Done(Ok(()))], false, Some(1));
        let r = r.unwrap();
        assert!(cancelled && r.pages.len() == 1 && r.warning.is_some_and(|w| w.starts_with("Scan abgebrochen")));
    }

    /// Mit echtem Scanner und eingelegtem Papier: `cargo test -p buero-desktop real_feeder -- --ignored --nocapture`.
    /// Mit `BUERO_SCAN_KEEP=<Ordner>` bleiben die Bilder zum Ansehen dort liegen,
    /// mit `BUERO_SCAN_SIMPLEX=1` wird nur einseitig gescannt, `BUERO_SCAN_DPI` setzt die Auflösung.
    /// `BUERO_SCAN_AGAIN=<Sekunden>` scannt nach dieser Pause im selben Programm noch einmal.
    #[test]
    #[ignore = "braucht einen Scanner"]
    fn real_feeder() {
        let keep = std::env::var_os("BUERO_SCAN_KEEP").map(PathBuf::from);
        let dir = keep.clone().unwrap_or_else(|| std::env::temp_dir().join(format!("buero-scan-real-{}", std::process::id())));
        let duplex = std::env::var_os("BUERO_SCAN_SIMPLEX").is_none();
        let dpi = std::env::var("BUERO_SCAN_DPI").ok().and_then(|d| d.parse().ok()).unwrap_or(FEEDER_DPI);
        let again = std::env::var("BUERO_SCAN_AGAIN").ok().and_then(|s| s.parse().ok()).map(Duration::from_secs);
        for pause in std::iter::once(None).chain(again.map(Some)) {
            std::thread::sleep(pause.unwrap_or_default());
            // Wie im Programm: jeder Durchgang in seinem eigenen Thread
            let dir = dir.clone();
            std::thread::spawn(move || {
                let start = Instant::now();
                let r = acquire(&dir, duplex, dpi, &|n| println!("Seite {n}"));
                println!("{:?}, {:.1?}", r.map(|r| (r.pages.len(), r.blank, r.warning)), start.elapsed());
            })
            .join()
            .unwrap();
        }
        if keep.is_none() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// Liefert die Stücke nacheinander, danach die Zeitgrenze wie der USB-Anschluss
    struct Port(Vec<usize>);

    impl Read for Port {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.0.is_empty() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            Ok(self.0.remove(0).min(buf.len()))
        }
    }

    #[test]
    fn leftovers_are_drained() {
        let (tx, rx) = mpsc::channel();
        let go = AtomicBool::new(false);
        assert_eq!(drain(&mut Port(vec![]), None, DRAIN, &tx, &go), 0);
        assert_eq!(rx.try_iter().count(), 0);
        let mut port = Port(vec![60_000, 10, 1]);
        let mut kept = Vec::new();
        assert_eq!(drain(&mut port, Some(&mut kept), DRAIN, &tx, &go), 60_011);
        assert_eq!(kept.len(), 60_011);
        assert!(port.0.is_empty());
        // Zählt als Lebenszeichen, sonst gäbe [`collect`] inzwischen auf
        assert_eq!(rx.try_iter().count(), 3);
        // Endlose Daten und Abbrechen
        assert!(drain(&mut std::io::repeat(1), None, Duration::from_millis(50), &tx, &go) > 0);
        assert_eq!(drain(&mut std::io::repeat(1), None, DRAIN, &tx, &AtomicBool::new(true)), 0);
    }

    #[test]
    fn page_names() {
        let dir = Path::new("x");
        assert_eq!(page_file(dir, "scan-123.bmp"), Some(dir.join("scan-123.bmp")));
        for bad in ["", "scan-.bmp", "scan-1", "scan-1.", "a.bmp", "scan-1.b/../c", "../scan-1.bmp", "scan-..\\1.bmp", "scan-1.bmp:x"] {
            assert_eq!(page_file(dir, bad), None, "{bad}");
        }
    }

    #[test]
    fn clean_up_old_pages_only() {
        let dir = std::env::temp_dir().join(format!("buero-scan-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["scan-1.bmp", "anderes.txt"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        clean_up(&dir, KEEP);
        assert!(dir.join("scan-1.bmp").exists());
        clean_up(&dir, Duration::ZERO);
        assert!(!dir.join("scan-1.bmp").exists());
        assert!(dir.join("anderes.txt").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
