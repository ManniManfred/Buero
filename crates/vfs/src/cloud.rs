// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Windows: Sammlungen als Sync-Ordner über die Cloud Files API – so wie
//! OneDrive oder Nextcloud.
//!
//! Der Ordner ist ein normaler Ordner auf der Platte (mit eigenem Eintrag im
//! Explorer). Dokumente liegen dort als Platzhalter und werden erst beim
//! Öffnen geladen; „Immer auf diesem Gerät behalten“ und „Speicherplatz
//! freigeben“ funktionieren wie gewohnt. Kein Zusatzprogramm nötig.
//!
//! Es kann mehrere Sync-Ordner geben: einen für alle Sammlungen (mit
//! „Eingang“) und beliebig viele, die je einer Sammlung zugeordnet sind. Jeder
//! wird bei Windows eigens angemeldet (eigenes Konto je Sammlung).
//!
//! Was wann hoch- oder heruntergeladen wird, entscheidet der Abgleich in
//! [`crate::sync`]; hier steckt nur die Anbindung an Windows:
//! - [`WinLocal`]: Platzhalter lesen, anlegen, aktualisieren
//! - [`Filter`]: Rückrufe von Windows (Inhalt laden, Löschen/Umbenennen erlauben)
//! - ein Hintergrund-Thread, der bei Änderungen und regelmäßig abgleicht

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cloud_filter::error::{CResult, CloudErrorKind};
use cloud_filter::ext::FileExt;
use cloud_filter::filter::{info, ticket, Request, StateWatchEvent, SyncFilter};
use cloud_filter::metadata::Metadata;
use cloud_filter::placeholder::{ConvertOptions, PinOptions, PinState, Placeholder, UpdateOptions};
use cloud_filter::placeholder_create_info::PlaceholderCreateInfo;
use cloud_filter::root::{
    Connection, HydrationPolicy, HydrationType, PopulationType, SecurityId, Session, SyncRootId, SyncRootIdBuilder,
    SyncRootInfo,
};
use cloud_filter::utility::{FileTime, WriteAt};

use crate::client::Client;
use crate::activity::SharedLog;
use crate::core::{is_temp, INBOX_NAME};
use crate::list::{list_dir, Stamp};
use crate::Profile;
use crate::sync::{ActKind, Engine, LocalEntry, LocalFs, Meta};

/// Anbieter in der Windows-Anmeldung. Entwicklungs-Builds können beim Bauen mit
/// `BUERO_SYNC_PROVIDER` einen eigenen setzen, damit sie die Sync-Ordner des
/// installierten Büros nicht übernehmen.
const PROVIDER: &str = match option_env!("BUERO_SYNC_PROVIDER") {
    Some(p) => p,
    None => "Buero",
};
const ACCOUNT: &str = "Buero";
const DISPLAY_NAME: &str = "Büro";
/// `FILE_SHARE_READ`: andere dürfen lesen, aber nicht schreiben
const SHARE_READ: u32 = 0x1;
const DELETE: u32 = 0x0001_0000;
const READ_ATTRIBUTES: u32 = 0x80;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const ERROR_SHARING_VIOLATION: i32 = 32;
const CHUNK: usize = 64 * 1024;
/// So oft wird ohne lokale Änderungen beim Server nachgesehen
const POLL: Duration = Duration::from_secs(20);
/// Nach einer Änderung so lange auf Ruhe warten (Speichern besteht oft aus
/// mehreren Schritten)
const QUIET: Duration = Duration::from_millis(1500);

/// Meldet Windows keine Änderung im Ordner, gilt der zuletzt eingelesene Stand
/// weiter; zur Sicherheit wird trotzdem in diesem Abstand neu eingelesen
const FULL_SCAN: Duration = Duration::from_secs(600);

/// Was Windows über Änderungen im Ordner gemeldet hat
#[derive(Default)]
struct Watch {
    /// Seit dem letzten Einlesen hat sich etwas geändert
    changed: AtomicBool,
    /// Die Überwachung ist ausgefallen: immer neu einlesen
    stopped: AtomicBool,
}

impl Watch {
    fn quiet(&self) -> bool {
        !self.changed.load(Ordering::SeqCst) && !self.stopped.load(Ordering::SeqCst)
    }
}

fn win(e: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Wird der Sync-Ordner von diesem Windows unterstützt?
pub fn check_available() -> Result<(), String> {
    match cloud_filter::root::is_supported() {
        Ok(true) => Ok(()),
        _ => Err("Der Sync-Ordner braucht Windows 10 (Version 1709) oder neuer.".into()),
    }
}

/// Pfad in der Form, die auch die Rückrufe liefern (`C:\…` statt `\\?\C:\…`)
fn canonical(path: &Path) -> std::io::Result<PathBuf> {
    let path = fs::canonicalize(path)?;
    let Some(Component::Prefix(prefix)) = path.components().next() else { return Ok(path) };
    let mut out = match prefix.kind() {
        Prefix::VerbatimDisk(d) => PathBuf::from(format!("{}:\\", char::from(d))),
        Prefix::VerbatimUNC(server, share) => PathBuf::from(r"\\").join(server).join(share),
        _ => return Ok(path),
    };
    out.extend(path.components().skip(2));
    Ok(out)
}

/// Kontoname der Anmeldung: je Server einer für alle Sammlungen und einer je
/// Sammlung. Der erste Server behält die Namen aus der Zeit mit nur einem.
fn account(profile: u32, collection: Option<i64>) -> String {
    let base = match profile {
        0 => ACCOUNT.to_string(),
        p => format!("{ACCOUNT}-s{p}"),
    };
    match collection {
        Some(c) => format!("{base}-{c}"),
        None => base,
    }
}

/// Anmeldung bei Windows
fn sync_root_id(profile: u32, collection: Option<i64>) -> Result<SyncRootId, String> {
    let sid = SecurityId::current_user().map_err(text)?;
    let account = account(profile, collection);
    Ok(SyncRootIdBuilder::new(PROVIDER).user_security_id(sid).account_name(&account).build())
}

/// Sync-Ordner bei Windows abmelden (beim Entfernen eines Ordners). Nur online
/// vorhandene Platzhalter verschwinden, geladene Dateien bleiben.
pub fn unregister(profile: u32, collection: Option<i64>) -> Result<(), String> {
    let id = sync_root_id(profile, collection)?;
    if id.is_registered().unwrap_or(false) {
        id.unregister().map_err(|e| format!("Sync-Ordner abmelden: {e}"))?;
    }
    Ok(())
}

/// Name der Datei, aus der Explorer das Symbol eines Ordners liest
const DESKTOP_INI: &str = "desktop.ini";
/// Kennzeichen der eigenen `desktop.ini` (nur die wird wieder entfernt)
const ICON_PREFIX: &str = "ordnersymbol-";

/// Ordnersymbol des Sync-Ordners: das eigene Logo des Servers, als `.ico` im
/// Zwischenspeicher. Der Dateiname enthält den Stand des Logos, damit
/// Explorer ein neues nicht aus seinem Symbol-Zwischenspeicher übergeht.
/// `None`: kein eigenes Logo (bzw. nicht zu laden), dann das Büro-Symbol.
pub fn folder_icon(client: &Client, cache: &Path) -> Option<PathBuf> {
    let old = |keep: Option<&Path>| {
        for e in fs::read_dir(cache).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with(ICON_PREFIX) && n.ends_with(".ico") && Some(e.path().as_path()) != keep {
                let _ = fs::remove_file(e.path());
            }
        }
    };
    let logo = match client.branding_logo() {
        Ok(Some(l)) => l,
        Ok(None) => {
            old(None);
            return None;
        }
        Err(e) => {
            log::warn!("Logo für das Ordnersymbol: {}", e.message);
            return None;
        }
    };
    let path = cache.join(format!("{ICON_PREFIX}{}.ico", logo.version));
    if !path.exists() {
        let ico = match crate::icon::to_ico(&logo.bytes, logo.ext) {
            Ok(i) => i,
            Err(e) => {
                log::warn!("Logo als Ordnersymbol: {e}");
                return None;
            }
        };
        if let Err(e) = fs::create_dir_all(cache).and_then(|_| fs::write(&path, ico)) {
            log::warn!("Ordnersymbol speichern: {e}");
            return None;
        }
    }
    old(Some(&path));
    Some(path)
}

/// Symbol-Angabe für die Anmeldung bzw. `desktop.ini` (Datei und Index)
fn icon_resource(icon: Option<&Path>) -> String {
    match icon {
        Some(p) => format!("{},0", p.display()),
        None => std::env::current_exe()
            .map(|p| format!("{},0", p.display()))
            .unwrap_or_else(|_| "%SystemRoot%\\system32\\imageres.dll,-1043".into()),
    }
}

fn attributes(path: &Path) -> Option<u32> {
    use windows::Win32::Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES};
    let a = unsafe { GetFileAttributesW(&windows::core::HSTRING::from(path)) };
    (a != INVALID_FILE_ATTRIBUTES).then_some(a)
}

fn set_attributes(path: &Path, attrs: u32) -> std::io::Result<()> {
    use windows::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_FLAGS_AND_ATTRIBUTES};
    unsafe { SetFileAttributesW(&windows::core::HSTRING::from(path), FILE_FLAGS_AND_ATTRIBUTES(attrs)) }.map_err(win)
}

/// Symbol auch in der Ordneransicht (nicht nur links in der Navigation): eine
/// versteckte `desktop.ini` im Sync-Ordner, der dafür schreibgeschützt markiert
/// wird (so verlangt es Explorer). Sie wird nie hochgeladen ([`is_temp`]).
/// Ohne eigenes Logo wird eine früher angelegte wieder entfernt.
fn update_desktop_ini(root: &Path, icon: Option<&Path>) {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM,
    };
    let ini = root.join(DESKTOP_INI);
    let current = fs::read(&ini).ok();
    let ours = current.as_deref().is_some_and(|b| {
        let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        String::from_utf16_lossy(&units).contains(ICON_PREFIX)
    });
    let wanted = icon.map(|p| {
        // UTF-16 mit BOM: Pfade mit Umlauten (z. B. im Benutzernamen)
        let text = format!("[.ShellClassInfo]\r\nIconResource={}\r\n", icon_resource(Some(p)));
        let mut b = vec![0xFF, 0xFE];
        b.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        b
    });
    let res = match &wanted {
        Some(b) if current.as_ref() == Some(b) => return,
        // Eine fremde desktop.ini (selbst angelegt) bleibt
        Some(_) if current.is_some() && !ours => return,
        Some(b) => (|| {
            // Versteckte Systemdateien lassen sich nicht überschreiben
            if current.is_some() {
                set_attributes(&ini, FILE_ATTRIBUTE_NORMAL.0)?;
            }
            fs::write(&ini, b)?;
            set_attributes(&ini, (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM).0)?;
            let dir = attributes(root).unwrap_or(0);
            set_attributes(root, dir | FILE_ATTRIBUTE_READONLY.0)
        })(),
        None if ours => (|| {
            set_attributes(&ini, FILE_ATTRIBUTE_NORMAL.0)?;
            fs::remove_file(&ini)?;
            let dir = attributes(root).unwrap_or(0);
            set_attributes(root, dir & !FILE_ATTRIBUTE_READONLY.0)
        })(),
        None => return,
    };
    if let Err(e) = res {
        log::warn!("Ordnersymbol in {}: {e}", ini.display());
    }
    // Explorer soll das Symbol gleich neu lesen
    use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_UPDATEDIR, SHCNF_PATHW};
    let wide = windows::core::HSTRING::from(root);
    unsafe { SHChangeNotify(SHCNE_UPDATEDIR, SHCNF_PATHW, Some(wide.as_ptr().cast()), None) };
}

/// Ordner bei Windows anmelden. `true`: neu angemeldet (Index verwerfen).
fn register(
    root: &Path,
    server: &str,
    profile: u32,
    collection: Option<i64>,
    display: &str,
    icon: Option<&Path>,
) -> Result<bool, String> {
    let id = sync_root_id(profile, collection)?;
    let blob = match collection {
        Some(c) => format!("{server}#{c}"),
        None => server.to_string(),
    };
    let icon = icon_resource(icon);
    let info_for = || {
        SyncRootInfo::default()
            .with_display_name(display)
            .with_hydration_type(HydrationType::Full)
            .with_hydration_policy(HydrationPolicy::AutoDehydrationAllowed)
            .with_allow_pinning(true)
            .with_population_type(PopulationType::AlwaysFull)
            .with_icon(&icon)
            .with_version(env!("CARGO_PKG_VERSION"))
            .with_blob(blob.as_bytes())
            .with_path(root)
            .map_err(text)
    };
    if id.is_registered().unwrap_or(false) {
        let info = id.info().map_err(text)?;
        let same_path = canonical(&info.path()).ok().as_deref() == Some(root);
        if same_path && info.blob() == blob.as_bytes() {
            if info.icon() != std::ffi::OsStr::new(&icon) {
                // Nur das Symbol ist neu: erneutes Anmelden ändert die
                // bestehende Anmeldung, Platzhalter und Index bleiben
                if let Err(e) = info_for().and_then(|i| id.register(i).map_err(text)) {
                    log::warn!("Symbol des Sync-Ordners ändern: {e}");
                }
            }
            return Ok(false);
        }
        // Anderer Ordner oder anderer Server: alte Anmeldung lösen (nur online
        // vorhandene Platzhalter verschwinden, geladene Dateien bleiben)
        id.unregister().map_err(|e| format!("Bisherigen Sync-Ordner lösen: {e}"))?;
    }
    // Die eigene desktop.ini (Ordnersymbol) zählt nicht
    let not_empty = fs::read_dir(root)
        .map(|d| d.flatten().any(|e| !e.file_name().eq_ignore_ascii_case(DESKTOP_INI)))
        .unwrap_or(false);
    if not_empty {
        return Err(format!(
            "Der Ordner „{}“ ist nicht leer. Bitte einen neuen oder leeren Ordner wählen.",
            root.display()
        ));
    }
    id.register(info_for()?).map_err(|e| format!("Sync-Ordner bei Windows anmelden: {e}"))?;
    Ok(true)
}

/// Verbundener Sync-Ordner. Beim Verwerfen wird die Verbindung getrennt; der
/// Ordner bleibt angemeldet (geladene Dateien bleiben nutzbar).
pub struct Mount {
    connection: Option<Connection<Filter>>,
    stop: Arc<AtomicBool>,
    wake: Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Mount {
    /// Gleich abgleichen statt auf den nächsten Durchlauf zu warten
    pub fn sync_now(&self) {
        let _ = self.wake.send(());
    }
}

impl Drop for Mount {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.wake.send(());
        drop(self.connection.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Sync-Ordner verbinden. `collection`: zugeordnete Sammlung (`None`: alle
/// Sammlungen samt Eingang), `name`: ihr Name für den Explorer. `server`: Adresse
/// für die Anmeldung bei Windows; eine andere als bisher heißt anderer Server.
#[allow(clippy::too_many_arguments)]
pub fn mount(
    client: Client,
    server: &str,
    profile: &Profile,
    root: &Path,
    cache: &Path,
    collection: Option<(i64, String)>,
    log: SharedLog,
    icon: Option<&Path>,
) -> Result<Mount, String> {
    check_available()?;
    fs::create_dir_all(root).map_err(|e| format!("Ordner „{}“ anlegen: {e}", root.display()))?;
    let root = canonical(root).map_err(text)?;
    let mut display = DISPLAY_NAME.to_string();
    let server_name = (profile.id != 0).then_some(profile.name.as_str());
    for part in server_name.into_iter().chain(collection.as_ref().map(|(_, n)| n.as_str())) {
        display.push_str(" – ");
        display.push_str(part);
    }
    let coll = collection.as_ref().map(|(c, _)| *c);
    let fresh = register(&root, server, profile.id, coll, &display, icon)?;
    update_desktop_ini(&root, icon);
    let docs = cache.join("docs");
    let uploads = cache.join("upload");
    for d in [&docs, &uploads] {
        fs::create_dir_all(d).map_err(|e| format!("Zwischenspeicher: {e}"))?;
    }
    let index = cache.join("sync-index.json");
    if fresh {
        let _ = fs::remove_file(&index);
    }

    let (tx, rx) = mpsc::channel();
    let watch = Arc::new(Watch::default());
    let filter = Filter {
        client: client.clone(),
        root: root.clone(),
        inbox: coll.is_none(),
        docs,
        wake: tx.clone(),
        watch: watch.clone(),
        jobs: Arc::default(),
        log: log.clone(),
    };
    let connection = Session::new().connect(&root, filter).map_err(|e| format!("Sync-Ordner verbinden: {e}"))?;
    let local = WinLocal::new(root.clone(), uploads, watch);
    let mut engine = Engine::new(client, local, Some(index));
    if let Some(c) = coll {
        engine = engine.scoped(c);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let thread = std::thread::Builder::new()
        .name("buero-sync".into())
        .spawn(move || run(engine, rx, stop2, log))
        .map_err(text)?;
    let _ = tx.send(());
    Ok(Mount { connection: Some(connection), stop, wake: tx, thread: Some(thread) })
}

/// Abgleich im Hintergrund: nach Änderungen (mit kurzer Ruhepause) und regelmäßig
fn run(
    mut engine: Engine<Client, WinLocal>,
    rx: Receiver<()>,
    stop: Arc<AtomicBool>,
    activity: SharedLog,
) {
    let mut next = Duration::ZERO;
    let mut pin_retries = 0;
    loop {
        match rx.recv_timeout(next) {
            Ok(()) => loop {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                match rx.recv_timeout(QUIET) {
                    Ok(()) => continue,
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if stop.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(mut a) = activity.lock() {
            a.started();
        }
        let scans = engine.local.scans();
        let res = engine.reconcile();
        if let Ok(mut a) = activity.lock() {
            a.finished(&res);
        }
        // Auch ohne Verbindung zum Server: Freigeben braucht kein Netz
        let pins_pending = apply_pins(&engine.local, scans, &activity);
        // Steht etwas aus (Löschen bestätigen, Speichern läuft), entscheidet der
        // nächste Durchlauf anhand des wirklichen Stands
        if pins_pending || res.as_ref().is_ok_and(|p| p.pending) {
            engine.local.watch.changed.store(true, Ordering::SeqCst);
        }
        next = match res {
            Ok(p) if p.pending => Duration::from_secs(3),
            Ok(_) => POLL,
            Err(_) => Duration::from_secs(30),
        };
        // Liegen gebliebenes (meist: Datei kurz von Indexer oder Virenscanner
        // geöffnet) bald erneut versuchen, aber nicht endlos im Sekundentakt
        pin_retries = if pins_pending { pin_retries + 1 } else { 0 };
        if pins_pending && pin_retries <= PIN_RETRIES {
            next = next.min(Duration::from_secs(3));
        }
    }
}

/// So oft wird Liegengebliebenes aus [`apply_pins`] im Schnelltakt wiederholt
const PIN_RETRIES: u32 = 10;

const ATTR_PINNED: u32 = 0x0008_0000;
const ATTR_UNPINNED: u32 = 0x0010_0000;
/// Inhalt (ganz oder teilweise) nur online
const ATTR_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

/// „Speicherplatz freigeben“ und „Immer auf diesem Gerät behalten“ umsetzen.
/// Windows setzt dafür nur den Pin-Status; Laden und Freigeben ist Sache des
/// Anbieters. Bleibt etwas liegen (Datei geöffnet, Änderung noch nicht
/// hochgeladen, kein Netz), klappt es beim nächsten Durchlauf. `true`: es ist
/// etwas liegen geblieben. Grundlage ist das Einlesen dieses Durchlaufs;
/// `scans_before`: [`WinLocal::scans`] vor dem Abgleich.
fn apply_pins(local: &WinLocal, scans_before: u64, activity: &SharedLog) -> bool {
    // Ohne Verbindung zum Server bricht der Abgleich vor dem Einlesen ab
    if local.scans() == scans_before && !local.watch.quiet() {
        if let Err(e) = local.scan() {
            log::debug!("Büro-Sync: Ordner nicht lesbar: {e}");
            return false;
        }
    }
    let mut pending = false;
    for (rel, attrs) in local.pins() {
        let path = local.full(&rel);
        let online = attrs & ATTR_RECALL_ON_DATA_ACCESS != 0;
        if attrs & ATTR_UNPINNED != 0 && online {
            // Schon nur online: Wunsch erfüllt. Zurücksetzen, sonst würde die
            // Datei nach späterem Öffnen gleich wieder freigegeben.
            let _ = open_attr(&path).and_then(|mut p| {
                p.mark_pin(PinState::Unspecified, PinOptions::default()).map(|_| ()).map_err(win)
            });
        } else if attrs & ATTR_UNPINNED != 0 {
            if let Err(e) = free_space(&path) {
                log::debug!("Büro-Sync: {} nicht freigegeben: {e}", path.display());
                pending = true;
            } else if let Ok(mut l) = activity.lock() {
                l.add(ActKind::Change, rel.join("\\"), "Speicherplatz freigegeben");
            }
        } else if online {
            if let Err(e) = open_attr(&path).and_then(|mut p| p.hydrate(..).map_err(win)) {
                log::debug!("Büro-Sync: {} nicht geladen: {e}", path.display());
            }
        } else {
            continue; // „Immer behalten“ und schon geladen
        }
        local.watch.changed.store(true, Ordering::SeqCst);
    }
    pending
}

/// Inhalt einer abgeglichenen Datei freigeben; sie bleibt als Platzhalter
fn free_space(path: &Path) -> std::io::Result<()> {
    let info = open_attr(path)?.info().map_err(win)?;
    // Nur lokal vorhanden (z. B. in „.git“): der Inhalt ließe sich nicht wieder laden
    if !info.as_ref().is_some_and(|i| matches!(Meta::from_blob(i.blob()), Some(Meta::Doc { .. }))) {
        return Err(win("nur lokal vorhanden"));
    }
    let in_sync = info.is_some_and(|i| i.is_in_sync() && i.modified_data_size() == 0);
    if !in_sync {
        return Err(win("noch nicht abgeglichen"));
    }
    // Exklusiv: schlägt fehl, solange die Datei geöffnet ist
    let mut ph = Placeholder::options().exclusive().write_access().open(path).map_err(win)?;
    ph.update(UpdateOptions::default().dehydrate(), None).map_err(win)?;
    // Wie bei OneDrive: wird die Datei später wieder geöffnet, bleibt sie da
    ph.mark_pin(PinState::Unspecified, PinOptions::default()).map_err(win)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Lokaler Ordner
// ---------------------------------------------------------------------------

pub struct WinLocal {
    root: PathBuf,
    uploads: PathBuf,
    counter: AtomicU64,
    /// Kennungen vom letzten Einlesen, siehe [`WinLocal::read_tree`]
    known: Mutex<HashMap<String, Known>>,
    watch: Arc<Watch>,
    last: Mutex<LastScan>,
}

/// Ergebnis des letzten Einlesens
#[derive(Default)]
struct LastScan {
    /// Zeitpunkt und Einträge; `None`: gilt nicht mehr
    entries: Option<(Instant, Vec<LocalEntry>)>,
    /// Dateien mit „Immer behalten“ oder „Speicherplatz freigeben“, samt Attributen
    pins: Vec<(Vec<String>, u32)>,
    /// So oft wurde eingelesen
    count: u64,
}

/// Abgeglichener Eintrag, wie er beim letzten Einlesen vorgefunden wurde
#[derive(Clone)]
struct Known {
    stamp: Stamp,
    meta: Option<Meta>,
}

/// Beim Einlesen gefundener Eintrag
struct Found {
    path: Vec<String>,
    is_dir: bool,
    stamp: Stamp,
}

/// Was in einem Eintrag steht (dafür muss er geöffnet werden)
struct Details {
    meta: Option<Meta>,
    dirty: bool,
    placeholder: bool,
    in_sync: bool,
}

/// Ab so vielen zu öffnenden Einträgen (erstes Einlesen) helfen mehrere
/// Threads; mehr als 4 bringen nichts mehr
const PARALLEL_FROM: usize = 256;
const READERS: usize = 4;

/// Öffnen nur für Attribute: lädt keinen Inhalt und kollidiert mit keiner Sperre
fn open_attr(path: &Path) -> std::io::Result<Placeholder> {
    OpenOptions::new().access_mode(0).custom_flags(BACKUP_SEMANTICS).open(path).map(Placeholder::from)
}

/// Nur lokal vorhandenen Eintrag als abgeglichen markieren (Platzhalter ohne
/// Kennung, der Inhalt bleibt). Klappt es nicht (z. B. Datei gerade zum
/// Schreiben geöffnet), beim nächsten Durchlauf erneut.
fn mark_local_only(path: &Path, is_dir: bool) {
    let res = (|| {
        // Während des Markierens darf niemand schreiben
        let _guard = if is_dir { None } else { Some(open_guard(path)?) };
        let mut ph = open_attr(path)?;
        if ph.info().map_err(win)?.is_none() {
            ph.convert_to_placeholder(ConvertOptions::default().mark_in_sync(), None).map_err(win)?;
        } else {
            ph.update(UpdateOptions::default().mark_in_sync(), None).map_err(win)?;
        }
        Ok::<_, std::io::Error>(())
    })();
    if let Err(e) = res {
        log::debug!("Büro-Sync: {} nicht markiert: {e}", path.display());
    }
}

/// Zum Lesen öffnen und Schreiben anderer verhindern
fn open_guard(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().read(true).share_mode(SHARE_READ).open(path)
}

/// Schreiben anderer verhindern, ohne Inhalt zu laden: Bei nur online
/// vorhandenen Dateien führt schon das Öffnen zum Lesen dazu, dass sie geladen
/// werden (z. B. durch den Virenscanner). Dort sperrt stattdessen ein Zugriff
/// ohne Leserecht.
fn open_guard_online(path: &Path) -> std::io::Result<File> {
    let online = open_attr(path)?.info().map_err(win)?.is_some_and(|i| i.on_disk_data_size() == 0);
    if online {
        // Ohne DELETE prüft Windows die Freigabe (`share_mode`) gar nicht
        match OpenOptions::new().access_mode(DELETE | READ_ATTRIBUTES).share_mode(SHARE_READ).open(path) {
            // Womöglich nur von einem Leser geöffnet, der Löschen nicht erlaubt
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => {}
            res => return res,
        }
    }
    open_guard(path)
}

fn file_time(secs: i64) -> FileTime {
    FileTime::from_unix_time_secs(secs).unwrap_or_else(|_| FileTime::now())
}

/// Kennung und Status eines Eintrags lesen
fn read_details(path: &Path, is_dir: bool) -> std::io::Result<Details> {
    let info = open_attr(path)?.info().map_err(win)?;
    Ok(match &info {
        Some(i) => Details {
            meta: Meta::from_blob(i.blob()),
            dirty: !is_dir && (!i.is_in_sync() || i.modified_data_size() > 0),
            placeholder: true,
            in_sync: i.is_in_sync(),
        },
        None => Details { meta: None, dirty: !is_dir, placeholder: false, in_sync: false },
    })
}

/// Vor dem Verwerfen des Inhalts: hat ihn seit dem Einlesen jemand geändert?
fn ensure_unchanged(ph: &Placeholder) -> std::io::Result<()> {
    match ph.info().map_err(win)? {
        Some(i) if !i.is_in_sync() || i.modified_data_size() > 0 => Err(win("inzwischen lokal geändert")),
        _ => Ok(()),
    }
}

/// Schlüssel für [`WinLocal::known`] (Windows unterscheidet Groß/klein nicht)
fn known_key(path: &[String]) -> String {
    path.join("\\").to_lowercase()
}

impl WinLocal {
    fn new(root: PathBuf, uploads: PathBuf, watch: Arc<Watch>) -> Self {
        WinLocal { root, uploads, counter: AtomicU64::new(0), known: Mutex::default(), watch, last: Mutex::default() }
    }

    fn last(&self) -> MutexGuard<'_, LastScan> {
        self.last.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn scans(&self) -> u64 {
        self.last().count
    }

    fn pins(&self) -> Vec<(Vec<String>, u32)> {
        self.last().pins.clone()
    }

    /// Der Abgleich ändert diesen Eintrag: beim nächsten Einlesen neu lesen.
    /// Die Meldung von Windows darüber käme zu spät.
    fn forget(&self, path: &[String]) {
        self.last().entries = None;
        self.known.lock().unwrap_or_else(|e| e.into_inner()).remove(&known_key(path));
    }

    /// Alle Einträge samt Kennung. Jeden Eintrag zu öffnen dauert bei
    /// Zehntausenden Dateien eine halbe Minute; die Verzeichnisse aufzulisten
    /// nur wenige Sekunden. Geöffnet wird deshalb nur, was beim letzten Mal
    /// noch nicht (abgeglichen) da war oder dessen [`Stamp`] sich geändert hat.
    /// Kennungen ändert nur der Abgleich selbst ([`WinLocal::forget`]).
    fn read_tree(&self) -> std::io::Result<Vec<(Found, Details)>> {
        let mut found: Vec<Found> = Vec::new();
        let mut stack: Vec<Vec<String>> = vec![Vec::new()];
        while let Some(dir) = stack.pop() {
            for item in list_dir(&self.full(&dir))? {
                if item.is_symlink() {
                    continue;
                }
                let mut path = dir.clone();
                path.push(item.name);
                let is_dir = item.stamp.is_dir();
                if is_dir {
                    stack.push(path.clone());
                }
                found.push(Found { path, is_dir, stamp: item.stamp });
            }
        }

        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        let mut details: Vec<Option<Details>> = found
            .iter()
            .map(|f| {
                let k = known.get(&known_key(&f.path)).filter(|k| k.stamp == f.stamp)?;
                Some(Details { meta: k.meta.clone(), dirty: false, placeholder: true, in_sync: true })
            })
            .collect();
        let open: Vec<usize> = (0..found.len()).filter(|&i| details[i].is_none()).collect();
        let read = |list: &[usize]| -> std::io::Result<Vec<(usize, Details)>> {
            list.iter().map(|&i| Ok((i, read_details(&self.full(&found[i].path), found[i].is_dir)?))).collect()
        };
        if open.len() < PARALLEL_FROM {
            for (i, d) in read(&open)? {
                details[i] = Some(d);
            }
        } else {
            let parts = std::thread::scope(|s| {
                let threads: Vec<_> =
                    open.chunks(open.len().div_ceil(READERS)).map(|part| s.spawn(move || read(part))).collect();
                threads
                    .into_iter()
                    .map(|t| t.join().unwrap_or_else(|_| Err(win("Einlesen abgebrochen"))))
                    .collect::<std::io::Result<Vec<_>>>()
            })?;
            for (i, d) in parts.into_iter().flatten() {
                details[i] = Some(d);
            }
        }

        let all: Vec<(Found, Details)> = found.into_iter().zip(details).filter_map(|(f, d)| Some((f, d?))).collect();
        *known = all
            .iter()
            .filter(|(_, d)| d.placeholder && d.in_sync && !d.dirty)
            .map(|(f, d)| (known_key(&f.path), Known { stamp: f.stamp, meta: d.meta.clone() }))
            .collect();
        Ok(all)
    }

    fn full(&self, p: &[String]) -> PathBuf {
        let mut x = self.root.clone();
        x.extend(p);
        x
    }

    fn split<'a>(&self, p: &'a [String]) -> std::io::Result<(PathBuf, &'a str)> {
        let (name, parent) = p.split_last().ok_or_else(|| win("leerer Pfad"))?;
        Ok((self.full(parent), name.as_str()))
    }
}

impl LocalFs for WinLocal {
    fn scan(&self) -> std::io::Result<Vec<LocalEntry>> {
        if self.watch.quiet() {
            if let Some((at, entries)) = &self.last().entries {
                if at.elapsed() < FULL_SCAN {
                    return Ok(entries.clone());
                }
            }
        }
        // Vor dem Lesen zurücksetzen: was sich währenddessen ändert, zählt fürs nächste Mal
        self.watch.changed.store(false, Ordering::SeqCst);
        let started = Instant::now();
        let all = self.read_tree().inspect_err(|_| self.watch.changed.store(true, Ordering::SeqCst))?;
        log::debug!("Büro-Sync: {} Einträge eingelesen ({} ms)", all.len(), started.elapsed().as_millis());
        let mut marked = false;
        let mut pins = Vec::new();
        let mut out = Vec::with_capacity(all.len());
        for (f, d) in all {
            // Versteckte bzw. temporäre Einträge (und alles darunter) gleicht der
            // Abgleich nicht ab. Ohne Markierung zeigte der Explorer bei ihnen
            // dauerhaft „Synchronisierung ausstehend“.
            if d.meta.is_none() && !d.in_sync && f.path.iter().any(|n| is_temp(n)) {
                mark_local_only(&self.full(&f.path), f.is_dir);
                marked = true;
            }
            if !f.is_dir && f.stamp.attributes() & (ATTR_PINNED | ATTR_UNPINNED) != 0 {
                pins.push((f.path.clone(), f.stamp.attributes()));
            }
            out.push(LocalEntry { path: f.path, is_dir: f.is_dir, meta: d.meta, dirty: d.dirty });
        }
        let mut last = self.last();
        last.count += 1;
        last.pins = pins;
        // Markieren kann misslungen sein: dann beim nächsten Mal erneut
        last.entries = (!marked).then(|| (started, out.clone()));
        Ok(out)
    }

    fn create_dir(&self, path: &[String], meta: &Meta) -> std::io::Result<()> {
        self.forget(path);
        let (parent, name) = self.split(path)?;
        let now = FileTime::now();
        PlaceholderCreateInfo::new(name)
            .metadata(Metadata::directory().created(now).written(now).changed(now).accessed(now))
            // Der Abgleich legt alle Einträge selbst an (PopulationType::AlwaysFull);
            // ohne dieses Flag lehnt Windows den Ordner ab (0x8007017C).
            .has_no_children()
            .mark_in_sync()
            .blob(meta.to_blob())
            .create(parent)
            .map_err(win)?;
        Ok(())
    }

    fn create_file(&self, path: &[String], meta: &Meta, size: u64, mtime: i64) -> std::io::Result<()> {
        self.forget(path);
        let (parent, name) = self.split(path)?;
        let t = file_time(mtime);
        PlaceholderCreateInfo::new(name)
            .metadata(Metadata::file().size(size).created(t).written(t).changed(t).accessed(t))
            .mark_in_sync()
            .blob(meta.to_blob())
            .create(parent)
            .map_err(win)?;
        Ok(())
    }

    fn replace_file(&self, path: &[String], meta: &Meta, size: u64, mtime: i64) -> std::io::Result<()> {
        self.forget(path);
        let full = self.full(path);
        let pinned = open_attr(&full)?.info().map_err(win)?.is_some_and(|i| i.pin_state() == PinState::Pinned);
        let t = file_time(mtime);
        let blob = meta.to_blob();
        // Exklusiv: schlägt fehl, solange die Datei geöffnet ist (dann später erneut)
        let mut ph = Placeholder::options().exclusive().write_access().open(&full).map_err(win)?;
        ensure_unchanged(&ph)?;
        ph.update(
            UpdateOptions::default()
                .metadata(Metadata::file().size(size).written(t).changed(t))
                .blob(&blob)
                .mark_in_sync()
                .dehydrate(),
            None,
        )
        .map_err(win)?;
        drop(ph);
        if pinned {
            // „Immer auf diesem Gerät behalten“: neue Fassung gleich laden
            let _ = open_attr(&full).and_then(|mut p| p.hydrate(..).map_err(win));
        }
        Ok(())
    }

    fn snapshot(&self, path: &[String]) -> std::io::Result<(PathBuf, u64)> {
        let mut src = open_guard(&self.full(path))?;
        let usn = src.usn().map_err(win)?;
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        let copy = self.uploads.join(format!("{}-{n}", std::process::id()));
        let mut dst = File::create(&copy)?;
        std::io::copy(&mut src, &mut dst)?;
        // Änderungsdatum mitnehmen: der Client schickt es beim Hochladen mit
        if let Ok(t) = src.metadata().and_then(|m| m.modified()) {
            let _ = dst.set_modified(t);
        }
        dst.sync_all()?;
        Ok((copy, usn as u64))
    }

    fn unchanged_content(&self, path: &[String], size: u64, mtime: i64) -> std::io::Result<Option<u64>> {
        let full = self.full(path);
        // Solange geprüft wird, darf niemand schreiben (lädt keinen Inhalt)
        let guard = open_guard_online(&full)?;
        let Some(info) = open_attr(&full)?.info().map_err(win)? else { return Ok(None) };
        let m = guard.metadata()?;
        if info.modified_data_size() != 0 || m.len() != size {
            return Ok(None);
        }
        // Nur online vorhanden: kann hier niemand geändert haben. Sonst muss
        // auch das Änderungsdatum noch stimmen.
        let online = size > 0 && info.on_disk_data_size() == 0;
        let same_time = m
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .is_ok_and(|d| d.as_secs() as i64 == mtime);
        if !online && !same_time {
            return Ok(None);
        }
        Ok(Some(guard.usn().map_err(win)? as u64))
    }

    fn mark_synced(&self, path: &[String], meta: &Meta, stamp: Option<u64>) -> std::io::Result<bool> {
        self.forget(path);
        let full = self.full(path);
        let is_dir = full.is_dir();
        // Während des Markierens darf niemand schreiben
        let guard = if is_dir {
            None
        } else {
            match open_guard_online(&full) {
                Ok(f) => Some(f),
                // Gerade zum Schreiben geöffnet: später erneut
                Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => return Ok(false),
                Err(e) => return Err(e),
            }
        };
        let unchanged = match (stamp, &guard) {
            (Some(s), Some(g)) => g.usn().map_err(win)? as u64 == s,
            _ => true,
        };
        let blob = meta.to_blob();
        let mut ph = open_attr(&full)?;
        if ph.info().map_err(win)?.is_none() {
            let mut o = ConvertOptions::default().blob(blob.clone());
            if unchanged {
                o = o.mark_in_sync();
            }
            ph.convert_to_placeholder(o, None).map_err(win)?;
        } else {
            let mut o = UpdateOptions::default().blob(&blob);
            if unchanged {
                o = o.mark_in_sync();
            }
            ph.update(o, None).map_err(win)?;
        }
        drop(guard);
        Ok(unchanged)
    }

    fn rename(&self, from: &[String], to: &[String]) -> std::io::Result<()> {
        self.forget(from);
        self.forget(to);
        fs::rename(self.full(from), self.full(to))
    }

    fn remove(&self, path: &[String], is_dir: bool) -> std::io::Result<()> {
        self.forget(path);
        let full = self.full(path);
        if is_dir {
            fs::remove_dir(full)
        } else {
            ensure_unchanged(&open_attr(&full)?)?;
            fs::remove_file(full)
        }
    }
}

// ---------------------------------------------------------------------------
// Rückrufe von Windows
// ---------------------------------------------------------------------------

pub struct Filter {
    client: Client,
    root: PathBuf,
    /// Ordner mit „Eingang“ (alle Sammlungen)
    inbox: bool,
    /// Zwischenspeicher geladener Fassungen (`<id>-v<version>`)
    docs: PathBuf,
    wake: Sender<()>,
    watch: Arc<Watch>,
    /// Laufende Ladevorgänge je Fassung (`id`, `version`)
    jobs: Jobs,
    log: SharedLog,
}

impl Filter {
    /// Im Ordner hat sich etwas geändert: neu einlesen und abgleichen
    fn changed(&self) {
        self.watch.changed.store(true, Ordering::SeqCst);
        self.wake();
    }

    fn wake(&self) {
        let _ = self.wake.send(());
    }

    /// Pfad relativ zum Sync-Ordner (für das Protokoll)
    fn rel(&self, path: &Path) -> String {
        path.strip_prefix(&self.root).unwrap_or(path).display().to_string()
    }

    fn note(&self, kind: ActKind, path: &Path, text: impl Into<String>) {
        if let Ok(mut l) = self.log.lock() {
            l.add(kind, self.rel(path), text);
        }
    }

    fn is_inbox(&self, path: &Path) -> bool {
        self.inbox
            && path.strip_prefix(&self.root).ok().is_some_and(|r| {
                r.components().count() == 1 && r.as_os_str().to_string_lossy().eq_ignore_ascii_case(INBOX_NAME)
            })
    }

    /// Fassung eines Dokuments im Zwischenspeicher bereitstellen. Verschiedene
    /// Dokumente laden parallel; fragt Windows dieselbe Fassung mehrfach an,
    /// teilen sich die Anfragen einen Ladevorgang. `alive` wird beim Warten
    /// regelmäßig mit den bisher empfangenen Bytes aufgerufen.
    fn cached(&self, id: i64, version: i64, mut alive: impl FnMut(u64)) -> Result<PathBuf, String> {
        let path = self.docs.join(format!("{id}-v{version}"));
        if path.exists() {
            return Ok(path);
        }
        let key = (id, version);
        let job = {
            let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
            if path.exists() {
                return Ok(path);
            }
            match jobs.get(&key) {
                Some(j) => j.clone(),
                None => {
                    let j = Arc::new(Job::default());
                    jobs.insert(key, j.clone());
                    if let Err(e) = self.start_download(key, &path, j.clone()) {
                        jobs.remove(&key);
                        return Err(e);
                    }
                    j
                }
            }
        };
        let mut seen = 0;
        let mut last = Instant::now();
        let mut result = job.result.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(r) = result.as_ref() {
                return r.clone().map(|_| path);
            }
            result = job.done.wait_timeout(result, KEEPALIVE).unwrap_or_else(|e| e.into_inner()).0;
            if result.is_some() {
                continue;
            }
            let bytes = job.bytes.load(Ordering::Relaxed);
            if bytes != seen {
                seen = bytes;
                last = Instant::now();
            } else if last.elapsed() >= STALL {
                // Der Vorgang hängt: aufgeben, damit der nächste Versuch neu lädt
                drop(result);
                forget_job(&self.jobs, key, &job);
                return Err(format!("Server antwortet seit {} s nicht", STALL.as_secs()));
            }
            alive(bytes);
        }
    }

    /// Ladevorgang im Hintergrund starten; das Ergebnis landet in `job`
    fn start_download(&self, key: (i64, i64), path: &Path, job: Arc<Job>) -> Result<(), String> {
        let client = self.client.clone();
        let docs = self.docs.clone();
        let jobs = self.jobs.clone();
        let path = path.to_path_buf();
        std::thread::Builder::new()
            .name("buero-download".into())
            .spawn(move || {
                let res = client.download_progress(key.0, &path, &job.bytes).map(|_| ()).map_err(text);
                if res.is_ok() {
                    remove_older(&docs, key.0, &path);
                }
                *job.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
                job.done.notify_all();
                forget_job(&jobs, key, &job);
            })
            .map(|_| ())
            .map_err(text)
    }
}

/// So oft meldet sich ein wartender Rückruf bei Windows (sonst bricht Windows
/// nach 60 s mit 0x800701AA ab)
const KEEPALIVE: Duration = Duration::from_secs(10);
/// Kommen so lange keine Daten an, gilt das Laden als gescheitert
const STALL: Duration = Duration::from_secs(90);

/// Laufende Ladevorgänge je Fassung
type Jobs = Arc<Mutex<HashMap<(i64, i64), Arc<Job>>>>;

/// Ein laufender Ladevorgang, auf den eine oder mehrere Anfragen warten
#[derive(Default)]
struct Job {
    bytes: AtomicU64,
    result: Mutex<Option<Result<(), String>>>,
    done: Condvar,
}

/// Ladevorgang austragen – nur, wenn nicht schon ein neuerer eingetragen ist
fn forget_job(jobs: &Jobs, key: (i64, i64), job: &Arc<Job>) {
    let mut jobs = jobs.lock().unwrap_or_else(|e| e.into_inner());
    if jobs.get(&key).is_some_and(|j| Arc::ptr_eq(j, job)) {
        jobs.remove(&key);
    }
}

/// Ältere Fassungen eines Dokuments aus dem Zwischenspeicher räumen
fn remove_older(docs: &Path, id: i64, keep: &Path) {
    let Ok(rd) = fs::read_dir(docs) else { return };
    let prefix = format!("{id}-v");
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // `.part…`: gehört zu einem noch laufenden Vorgang
        if name.starts_with(&prefix) && !name.contains(".part") && e.path() != keep {
            let _ = fs::remove_file(e.path());
        }
    }
}

impl SyncFilter for Filter {
    fn fetch_data(&self, request: Request, ticket: ticket::FetchData, info: info::FetchData) -> CResult<()> {
        let Some(Meta::Doc { id, version, .. }) = Meta::from_blob(request.file_blob()) else {
            return Err(CloudErrorKind::InvalidRequest);
        };
        let size = request.file_size();
        let alive = |bytes: u64| {
            // Hält Windows hin, solange noch geladen wird
            let _ = ticket.report_progress(size, bytes.min(size));
        };
        let path = self.cached(id, version, alive).map_err(|e| {
            log::warn!("Büro-Sync: Laden fehlgeschlagen: {e}");
            self.note(ActKind::Error, &request.path(), format!("Laden fehlgeschlagen: {e}"));
            CloudErrorKind::NetworkUnavailable
        })?;
        let mut file = File::open(&path).map_err(|_| CloudErrorKind::Unsuccessful)?;
        let len = file.metadata().map_err(|_| CloudErrorKind::Unsuccessful)?.len();
        if len != request.file_size() {
            // Am Server gibt es inzwischen eine andere Fassung: Platzhalter erneuern
            let _ = fs::remove_file(&path);
            self.wake();
            return Err(CloudErrorKind::NotInSync);
        }
        let range = info.required_file_range();
        let end = range.end.min(len);
        file.seek(SeekFrom::Start(range.start)).map_err(|_| CloudErrorKind::Unsuccessful)?;
        let mut pos = range.start;
        let mut buf = vec![0u8; CHUNK];
        while pos < end {
            let n = ((end - pos) as usize).min(CHUNK);
            file.read_exact(&mut buf[..n]).map_err(|_| CloudErrorKind::Unsuccessful)?;
            ticket.write_at(&buf[..n], pos).map_err(|e| {
                log::warn!("Büro-Sync: Übertragen fehlgeschlagen: {e}");
                CloudErrorKind::Unsuccessful
            })?;
            pos += n as u64;
            let _ = ticket.report_progress(end - range.start, pos - range.start);
        }
        // Große Dateien fordert Windows in mehreren Stücken an: nur einmal vermerken
        if range.start == 0 {
            self.note(ActKind::Download, &request.path(), "Geladen");
        }
        Ok(())
    }

    fn dehydrate(&self, _request: Request, ticket: ticket::Dehydrate, _info: info::Dehydrate) -> CResult<()> {
        // Windows prüft selbst, dass nur Abgeglichenes freigegeben wird
        ticket.pass().map_err(|_| CloudErrorKind::Unsuccessful)
    }

    fn delete(&self, request: Request, ticket: ticket::Delete, info: info::Delete) -> CResult<()> {
        if !info.is_undelete() && self.is_inbox(&request.path()) {
            return Err(CloudErrorKind::AccessDenied);
        }
        ticket.pass().map_err(|_| CloudErrorKind::Unsuccessful)
    }

    fn deleted(&self, _request: Request, _info: info::Deleted) {
        self.changed();
    }

    fn rename(&self, request: Request, ticket: ticket::Rename, _info: info::Rename) -> CResult<()> {
        if self.is_inbox(&request.path()) {
            return Err(CloudErrorKind::AccessDenied);
        }
        ticket.pass().map_err(|_| CloudErrorKind::Unsuccessful)
    }

    fn renamed(&self, _request: Request, _info: info::Renamed) {
        self.changed();
    }

    fn closed(&self, _request: Request, _info: info::Closed) {
        // Kommt auch nach bloßem Lesen (Explorer, Virenscanner, Suche).
        // Geschriebenes meldet schon `state_changed`.
        if self.watch.stopped.load(Ordering::SeqCst) {
            self.wake();
        }
    }

    fn state_changed(&self, event: StateWatchEvent) {
        if let StateWatchEvent::Stopped(e) = &event {
            log::warn!("Büro-Sync: Überwachung des Ordners beendet: {e}");
            self.watch.stopped.store(true, Ordering::SeqCst);
        }
        self.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_per_server() {
        // Bestehende Anmeldungen müssen wiedergefunden werden
        assert_eq!(account(0, None), "Buero");
        assert_eq!(account(0, Some(5)), "Buero-5");
        assert_eq!(account(1, None), "Buero-s1");
        assert_eq!(account(1, Some(5)), "Buero-s1-5");
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("buero-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn local(root: &Path) -> WinLocal {
        WinLocal::new(root.to_path_buf(), root.to_path_buf(), Arc::default())
    }

    fn sorted(v: Vec<(Found, Details)>) -> Vec<(Vec<String>, bool, Option<Meta>, bool)> {
        let mut v: Vec<_> = v.into_iter().map(|(f, d)| (f.path, f.is_dir, d.meta, d.dirty)).collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    #[test]
    fn reads_all_entries() {
        // Genug Einträge für mehrere Pufferfüllungen und das parallele Öffnen
        let t = TempDir::new("read-tree");
        fs::create_dir_all(t.0.join("Ärger/leer")).unwrap();
        for i in 0..1200 {
            fs::write(t.0.join(format!("Ärger/Übersicht mit längerem Namen {i}.txt")), "x").unwrap();
        }
        let l = local(&t.0);
        let v = sorted(l.read_tree().unwrap());
        assert_eq!(v.len(), 1202);
        assert_eq!(v.iter().filter(|e| e.1).count(), 2);
        // Nie abgeglichen: immer als geändert melden, nichts davon merken
        assert!(v.iter().all(|e| e.2.is_none() && e.3 != e.1));
        assert!(l.known.lock().unwrap().is_empty());
    }

    #[test]
    fn guard_without_read_access_blocks_writers() {
        let t = TempDir::new("guard");
        let file = t.0.join("a.txt");
        fs::write(&file, "x").unwrap();
        let open = || OpenOptions::new().access_mode(DELETE | READ_ATTRIBUTES).share_mode(SHARE_READ).open(&file);
        let guard = open().unwrap();
        assert!(guard.usn().is_ok());
        assert_eq!(OpenOptions::new().write(true).open(&file).unwrap_err().raw_os_error(), Some(ERROR_SHARING_VIOLATION));
        drop(guard);
        let _writer = OpenOptions::new().write(true).open(&file).unwrap();
        assert_eq!(open().unwrap_err().raw_os_error(), Some(ERROR_SHARING_VIOLATION));
    }

    #[test]
    fn rescans_only_after_changes() {
        let t = TempDir::new("quiet");
        fs::write(t.0.join("a.txt"), "x").unwrap();
        let l = local(&t.0);
        let names = || l.scan().unwrap().len();
        assert_eq!(names(), 1);
        fs::write(t.0.join("b.txt"), "x").unwrap();
        // Keine Meldung von Windows: letzter Stand
        assert_eq!((names(), l.scans()), (1, 1));
        l.watch.changed.store(true, Ordering::SeqCst);
        assert_eq!((names(), l.scans()), (2, 2));
        assert_eq!((names(), l.scans()), (2, 2));
        // Eigene Änderung: nicht auf die Meldung warten
        l.remove(&["b.txt".into()], false).unwrap();
        assert_eq!((names(), l.scans()), (1, 3));
        // Zu alt
        l.last().entries.as_mut().unwrap().0 = Instant::now().checked_sub(FULL_SCAN).unwrap();
        assert_eq!((names(), l.scans()), (1, 4));
        // Überwachung ausgefallen: immer einlesen
        l.watch.stopped.store(true, Ordering::SeqCst);
        assert_eq!((names(), l.scans()), (1, 5));
        assert_eq!((names(), l.scans()), (1, 6));
        // Fehler: der alte Stand darf nicht als aktuell gelten
        l.watch.stopped.store(false, Ordering::SeqCst);
        l.last().entries = None;
        fs::remove_dir_all(&t.0).unwrap();
        assert!(l.scan().is_err());
        assert!(!l.watch.quiet());
    }

    #[test]
    fn known_entry_is_reread_after_change() {
        let t = TempDir::new("known");
        let file = t.0.join("a.txt");
        fs::write(&file, "eins").unwrap();
        let l = local(&t.0);
        let meta = Some(Meta::Doc { id: 7, dir: 0, version: 1, name: "a.txt".into() });
        let remember = || {
            let stamp = list_dir(&t.0).unwrap().remove(0).stamp;
            l.known.lock().unwrap().insert("a.txt".into(), Known { stamp, meta: meta.clone() });
        };
        // Unverändert: aus dem Gedächtnis
        remember();
        assert_eq!(l.read_tree().unwrap()[0].1.meta, meta);
        // Beschrieben: neu gelesen (hier kein Platzhalter, also geändert)
        fs::write(&file, "zwei!").unwrap();
        let d = l.read_tree().unwrap().remove(0).1;
        assert!(d.meta.is_none() && d.dirty);
        // Durch andere Datei gleichen Namens ersetzt (Speichern über Temp-Datei)
        remember();
        let modified = fs::metadata(&file).unwrap().modified().unwrap();
        fs::write(t.0.join("neu"), "drei!").unwrap();
        File::options().write(true).open(t.0.join("neu")).unwrap().set_modified(modified).unwrap();
        fs::rename(t.0.join("neu"), &file).unwrap();
        assert!(l.read_tree().unwrap()[0].1.dirty);
        // Vom Abgleich selbst geändert
        remember();
        l.forget(&["A.txt".into()]);
        assert!(l.read_tree().unwrap()[0].1.dirty);
    }

    /// Messung an einem vorhandenen Sync-Ordner (nur lesend):
    /// `BUERO_SYNC_DIR=… cargo test --release -p buero-vfs measure -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn measure_existing_folder() {
        let root = PathBuf::from(std::env::var_os("BUERO_SYNC_DIR").expect("BUERO_SYNC_DIR"));
        let l = local(&root);
        let mut runs = Vec::new();
        for i in 1..=3 {
            let t = Instant::now();
            let v = l.read_tree().unwrap();
            println!("Lauf {i}: {} Einträge in {:.1} s", v.len(), t.elapsed().as_secs_f64());
            runs.push(sorted(v));
        }
        assert!(runs[0] == runs[2], "gemerkter Stand weicht vom gelesenen ab");
    }
}
