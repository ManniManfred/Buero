// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Plattformunabhängiger Kern des Laufwerks.
//!
//! Abbildung:
//! - Wurzel: Ordner `Eingang` (Dokumente ohne Sammlung) und alle obersten Sammlungen
//! - Sammlung: Untersammlungen als Ordner, Dokumente der Sammlung als Dateien.
//!   Liegt ein Dokument in mehreren Sammlungen, erscheint es in jedem dieser Ordner.
//!
//! Schreiben:
//! - Datei ändern → neue Version
//! - neue Datei → Upload in die Sammlung des Ordners (Wurzel/Eingang: ohne Sammlung)
//! - Umbenennen → Titel ändern, Verschieben → Sammlung wechseln
//! - Löschen → aus der Sammlung entfernen, im Eingang: Dokument löschen
//! - Ordner anlegen/umbenennen/verschieben/löschen (leer) → Sammlung entsprechend
//!
//! Temporäre Dateien (Sperrdateien, `~$…`, `*.tmp`, versteckte Dateien) bleiben
//! nur lokal. Damit funktionieren die üblichen Speichermuster von Office &
//! Co. (in temporäre Datei schreiben, Original wegbenennen, umbenennen, löschen).
//!
//! Was geschieht (eigene Änderungen, Änderungen am Server, Fehler), landet im
//! Aktivitätsprotokoll, sofern eines gesetzt ist (`with_log`).

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use shared::{Collection, CollectionInput, DocumentSummary, DocumentUpdate};

use crate::activity::SharedLog;
use crate::client::{ApiError, Client};
use crate::sync::{Act, ActKind, Pass};

pub type Ino = u64;
pub const ROOT_INO: Ino = 1;
/// Name des Ordners für Dokumente ohne Sammlung
pub const INBOX_NAME: &str = "Eingang";
/// So lange gilt der geladene Stand, bevor er (im Hintergrund) neu geholt wird
const REFRESH_AFTER: Duration = Duration::from_secs(5);
/// Ohne Zugriffe seit `IDLE_AFTER` wird nur so oft nachgesehen
const REFRESH_IDLE: Duration = Duration::from_secs(30);
const IDLE_AFTER: Duration = Duration::from_secs(60);
/// So lange gilt eine Änderung am Server als eigene (nicht als „vom Server“)
const OWN_FOR: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Dir {
    Root,
    Inbox,
    Coll(i64),
}

impl Dir {
    pub(crate) fn collection(self) -> Option<i64> {
        match self {
            Dir::Coll(c) => Some(c),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Key {
    Dir(Dir),
    Doc(Dir, i64),
    Local(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
}

#[derive(Clone, Debug)]
pub struct Attr {
    pub ino: Ino,
    pub kind: Kind,
    pub size: u64,
    pub mtime: SystemTime,
    pub ctime: SystemTime,
    pub crtime: SystemTime,
}

#[derive(Debug, Clone)]
pub enum Error {
    NotFound,
    Exists,
    NotEmpty,
    NotDir,
    IsDir,
    /// Nicht erlaubt (z. B. Ordner im Eingang anlegen)
    Perm,
    Invalid,
    Io(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e.to_string())
    }
}

impl From<ApiError> for Error {
    fn from(e: ApiError) -> Self {
        log::warn!("Büro-Laufwerk: {e}");
        match e.status {
            Some(404) => Error::NotFound,
            Some(409) => Error::Exists,
            Some(400) => Error::Invalid,
            Some(401) | Some(403) => Error::Perm,
            _ => Error::Io(e.message),
        }
    }
}

/// Zusätzlich ausgeschlossene Namen (Muster mit `*` und `?`, kleingeschrieben)
static EXCLUDES: std::sync::RwLock<Vec<String>> = std::sync::RwLock::new(Vec::new());

/// Eigene Ausschlussmuster setzen (gelten für alle Laufwerke und Sync-Ordner,
/// ab dem nächsten Abgleich). Je Muster ein Datei- oder Ordnername, `*` steht
/// für beliebig viele Zeichen, `?` für eines; Groß-/Kleinschreibung egal.
pub fn set_excludes(patterns: &[String]) {
    let list = patterns.iter().map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()).collect();
    *EXCLUDES.write().unwrap_or_else(|e| e.into_inner()) = list;
}

/// Passt `name` auf das Muster (`*` beliebig viele, `?` genau ein Zeichen)?
fn glob_match(pat: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pat.chars().collect(), name.chars().collect());
    let (mut pi, mut ni) = (0, 0);
    // Letzter `*` und die Stelle im Namen, ab der er gerade passt
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ni));
            pi += 1;
        } else if let Some((sp, sn)) = star {
            pi = sp + 1;
            ni = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// Dateien, die nicht hochgeladen werden, sondern nur lokal existieren
pub fn is_temp(name: &str) -> bool {
    let l = name.to_lowercase();
    EXCLUDES.read().unwrap_or_else(|e| e.into_inner()).iter().any(|p| glob_match(p, &l))
        || l.starts_with('.')
        || l.starts_with('~')
        || l.ends_with('~')
        || [".tmp", ".temp", ".swp", ".swx", ".part", ".crdownload", ".partial"].iter().any(|e| l.ends_with(e))
        || l == "desktop.ini"
        || l == "thumbs.db"
}

/// Zeichen ersetzen, die unter Windows (oder Linux) nicht in Dateinamen erlaubt sind.
pub fn sanitize_name(name: &str) -> String {
    shared::sanitize_file_name(name)
}

pub(crate) fn extension(filename: &str) -> Option<&str> {
    shared::file_extension(filename)
}

/// Dateiname eines Dokuments: Titel + Endung der Originaldatei
pub(crate) fn doc_file_name(d: &DocumentSummary) -> String {
    shared::drive_file_name(&d.title, &d.original_filename)
}

/// Titel aus einem neuen Dateinamen (Endung der Originaldatei abschneiden)
pub(crate) fn title_from_name(name: &str, original_filename: &str) -> String {
    if let Some(ext) = extension(original_filename) {
        let suffix = format!(".{}", ext.to_lowercase());
        if name.to_lowercase().ends_with(&suffix) && name.len() > suffix.len() {
            return name[..name.len() - suffix.len()].to_string();
        }
    }
    name.to_string()
}

pub(crate) fn stem(name: &str) -> &str {
    match extension(name) {
        Some(ext) => &name[..name.len() - ext.len() - 1],
        None => name,
    }
}

pub(crate) fn with_suffix(name: &str, suffix: &str) -> String {
    match extension(name) {
        Some(ext) => format!("{} ({suffix}).{ext}", stem(name)),
        None => format!("{name} ({suffix})"),
    }
}

/// Änderungsdatum der Datei eines Dokuments: das der hochgeladenen Datei,
/// falls der Server es kennt, sonst die letzte Änderung am Server
pub(crate) fn doc_mtime(d: &DocumentSummary) -> i64 {
    d.file_mtime.unwrap_or(d.updated_at)
}

fn ts(secs: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs.max(0) as u64)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Entry {
    Dir(Dir),
    Doc(i64),
}

/// Geladener Stand vom Server, als Ordnerbaum aufbereitet
#[derive(Default)]
pub(crate) struct Snapshot {
    pub(crate) colls: HashMap<i64, Collection>,
    pub(crate) docs: HashMap<i64, DocumentSummary>,
    pub(crate) entries: HashMap<Dir, Vec<(String, Entry)>>,
    /// Index: Name (klein geschrieben) → Stelle in `entries[dir]`
    names: HashMap<Dir, HashMap<String, usize>>,
    /// Index: Eintrag in einem Ordner → Stelle in `entries[dir]`
    pos: HashMap<(Dir, Entry), usize>,
}

impl Snapshot {
    pub(crate) fn build(colls: Vec<Collection>, docs: Vec<DocumentSummary>) -> Self {
        let colls: HashMap<i64, Collection> = colls.into_iter().map(|c| (c.id, c)).collect();
        let mut entries: HashMap<Dir, Vec<(String, Entry)>> = HashMap::new();
        entries.insert(Dir::Root, vec![(INBOX_NAME.to_string(), Entry::Dir(Dir::Inbox))]);
        entries.insert(Dir::Inbox, Vec::new());
        // Vergebene Namen je Ordner (klein geschrieben): sonst wird jeder neue
        // Name mit allen bisherigen verglichen, bei großen Ordnern quadratisch
        let mut taken: HashMap<Dir, HashSet<String>> = HashMap::new();
        taken.entry(Dir::Root).or_default().insert(INBOX_NAME.to_lowercase());

        let mut sorted: Vec<&Collection> = colls.values().collect();
        sorted.sort_by_key(|c| (c.name.to_lowercase(), c.id));
        for c in &sorted {
            entries.entry(Dir::Coll(c.id)).or_default();
        }
        for c in &sorted {
            let parent = match c.parent_id {
                Some(p) if colls.contains_key(&p) => Dir::Coll(p),
                _ => Dir::Root,
            };
            let name = unique(taken.entry(parent).or_default(), sanitize_name(&c.name), c.id);
            entries.entry(parent).or_default().push((name, Entry::Dir(Dir::Coll(c.id))));
        }

        let mut docs_sorted: Vec<&DocumentSummary> = docs.iter().collect();
        docs_sorted.sort_by_key(|d| d.id);
        for d in docs_sorted {
            let name = doc_file_name(d);
            let dirs: Vec<Dir> = if d.collection_ids.is_empty() {
                vec![Dir::Inbox]
            } else {
                d.collection_ids.iter().filter(|c| colls.contains_key(c)).map(|c| Dir::Coll(*c)).collect()
            };
            for dir in dirs {
                let n = unique(taken.entry(dir).or_default(), name.clone(), d.id);
                entries.entry(dir).or_default().push((n, Entry::Doc(d.id)));
            }
        }
        let mut names: HashMap<Dir, HashMap<String, usize>> = HashMap::new();
        let mut pos = HashMap::new();
        for (dir, list) in &entries {
            let n = names.entry(*dir).or_default();
            n.reserve(list.len());
            for (i, (name, e)) in list.iter().enumerate() {
                n.insert(name.to_lowercase(), i);
                pos.insert((*dir, *e), i);
            }
        }
        Snapshot { colls, docs: docs.into_iter().map(|d| (d.id, d)).collect(), entries, names, pos }
    }

    /// Eintrag mit diesem Namen (ohne Rücksicht auf Groß-/Kleinschreibung;
    /// die Namen eines Ordners unterscheiden sich auch so)
    pub(crate) fn lookup(&self, dir: Dir, name: &str) -> Option<&(String, Entry)> {
        let i = *self.names.get(&dir)?.get(&name.to_lowercase())?;
        self.entries.get(&dir)?.get(i)
    }

    /// Name eines Eintrags in einem Ordner
    pub(crate) fn name_of(&self, dir: Dir, e: Entry) -> Option<&str> {
        let i = *self.pos.get(&(dir, e))?;
        self.entries.get(&dir)?.get(i).map(|(n, _)| n.as_str())
    }
}

impl Snapshot {
    /// Pfad eines Ordners im Laufwerk (Wurzel: leer)
    pub(crate) fn dir_path(&self, dir: Dir) -> String {
        let mut parts = Vec::new();
        let mut cur = dir;
        for _ in 0..64 {
            let parent = match cur {
                Dir::Root => break,
                Dir::Inbox => Dir::Root,
                Dir::Coll(c) => match self.colls.get(&c).and_then(|c| c.parent_id) {
                    Some(p) if self.colls.contains_key(&p) => Dir::Coll(p),
                    _ => Dir::Root,
                },
            };
            match self.name_of(parent, Entry::Dir(cur)) {
                Some(n) => parts.push(n.to_string()),
                None => break,
            }
            cur = parent;
        }
        parts.reverse();
        parts.join("/")
    }

    /// Pfad eines Eintrags in einem Ordner
    pub(crate) fn path_in(&self, dir: Dir, name: &str) -> String {
        let d = self.dir_path(dir);
        if d.is_empty() { name.to_string() } else { format!("{d}/{name}") }
    }

    /// Pfad eines Dokuments (im ersten Ordner, in dem es liegt)
    pub(crate) fn doc_path(&self, id: i64) -> Option<String> {
        let d = self.docs.get(&id)?;
        let dir = d.collection_ids.iter().filter(|c| self.colls.contains_key(c)).min().map_or(Dir::Inbox, |c| Dir::Coll(*c));
        self.name_of(dir, Entry::Doc(id)).map(|n| self.path_in(dir, n))
    }
}

/// Von uns selbst geänderte Einträge (nicht als Änderung vom Server melden)
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Own {
    Doc(i64),
    Coll(i64),
}

/// Was sich zwischen zwei Ständen am Server geändert hat. Eigene Änderungen
/// (`own`) werden übergangen und dabei aus `own` entfernt.
pub(crate) fn server_changes(old: &Snapshot, new: &Snapshot, own: &mut HashMap<Own, Instant>) -> Vec<Act> {
    own.retain(|_, t| t.elapsed() < OWN_FOR);
    let mut acts = Vec::new();
    let mut act = |kind, path: String, text: String| acts.push(Act { kind, path, text });
    let mut sorted: Vec<&i64> = new.colls.keys().collect();
    sorted.sort();
    for id in sorted {
        let c = &new.colls[id];
        let mine = own.remove(&Own::Coll(*id)).is_some();
        match old.colls.get(id) {
            _ if mine => {}
            None => act(ActKind::Download, new.dir_path(Dir::Coll(*id)), "Ordner angelegt".into()),
            Some(o) if o.name != c.name || o.parent_id != c.parent_id => act(
                ActKind::Change,
                new.dir_path(Dir::Coll(*id)),
                format!("Am Server umbenannt bzw. verschoben (vorher „{}“)", old.dir_path(Dir::Coll(*id))),
            ),
            Some(_) => {}
        }
    }
    let mut sorted: Vec<&i64> = old.colls.keys().filter(|id| !new.colls.contains_key(id)).collect();
    sorted.sort();
    for id in sorted {
        if own.remove(&Own::Coll(*id)).is_none() {
            act(ActKind::Remove, old.dir_path(Dir::Coll(*id)), "Sammlung am Server gelöscht".into());
        }
    }
    let mut sorted: Vec<&i64> = new.docs.keys().collect();
    sorted.sort();
    for id in sorted {
        let d = &new.docs[id];
        if own.remove(&Own::Doc(*id)).is_some() {
            continue;
        }
        let path = new.doc_path(*id).unwrap_or_else(|| doc_file_name(d));
        match old.docs.get(id) {
            None => act(ActKind::Download, path, "Neu vom Server".into()),
            Some(o) if o.version != d.version => act(ActKind::Download, path, "Neue Version vom Server".into()),
            Some(o) if o.title != d.title || o.collection_ids != d.collection_ids => {
                let before = old.doc_path(*id).unwrap_or_default();
                let text = if before == path || before.is_empty() {
                    "Am Server geändert".to_string()
                } else {
                    format!("Am Server umbenannt bzw. verschoben (vorher „{before}“)")
                };
                act(ActKind::Change, path, text)
            }
            Some(_) => {}
        }
    }
    let mut sorted: Vec<&i64> = old.docs.keys().filter(|id| !new.docs.contains_key(id)).collect();
    sorted.sort();
    for id in sorted {
        if own.remove(&Own::Doc(*id)).is_none() {
            let path = old.doc_path(*id).unwrap_or_else(|| doc_file_name(&old.docs[id]));
            act(ActKind::Remove, path, "Am Server entfernt".into());
        }
    }
    acts
}

/// Bei Namensgleichheit (ohne Groß-/Kleinschreibung) die ID anhängen. Der
/// gewählte Name wird in `taken` (klein geschrieben) vermerkt.
fn unique(taken: &mut HashSet<String>, name: String, id: i64) -> String {
    let mut candidate = name.clone();
    let mut i = 1;
    while !taken.insert(candidate.to_lowercase()) {
        candidate = match i {
            1 => with_suffix(&name, &id.to_string()),
            _ => with_suffix(&name, &format!("{id}-{i}")),
        };
        i += 1;
    }
    candidate
}

/// Nur lokal vorhandene Datei (neu angelegt und noch nicht hochgeladen,
/// temporäre Datei oder weggebenanntes Dokument)
struct LocalFile {
    dir: Dir,
    name: String,
    path: PathBuf,
    created: SystemTime,
    /// Wurde schon etwas hineingeschrieben?
    has_content: bool,
    /// Weggebenanntes Dokument (z. B. von Word vor dem Speichern): Inhalt = Dokument
    shadow_of: Option<i64>,
    /// Das Dokument hat inzwischen eine neue Fassung bekommen
    replaced: bool,
    /// Beim Hochladen als neue Version dieses Dokuments speichern
    target_doc: Option<i64>,
}

struct Handle {
    key: Key,
    file: Arc<File>,
    path: PathBuf,
    write: bool,
    dirty: bool,
    /// Version, auf der die Änderung beruht
    base_version: Option<i64>,
    /// Arbeitskopie, beim Schließen löschen
    work_copy: bool,
}

/// Eigene Änderung am Stand (siehe [`Vfs::apply`])
type Change = Arc<dyn Fn(&mut HashMap<i64, Collection>, &mut HashMap<i64, DocumentSummary>) + Send + Sync>;

/// So lange bleibt ein Kürzen ohne eigenen Schreib-Handle (z. B. `O_TRUNC`
/// vor dem Öffnen) liegen, ob gleich jemand die Datei zum Schreiben öffnet
const PARK_TIME: Duration = Duration::from_secs(2);

struct State {
    snap: Arc<Snapshot>,
    /// Während ein Neuladen läuft: eigene Änderungen seitdem, die auf den
    /// neu geladenen Stand noch einmal angewendet werden
    replay: Option<Vec<Change>>,
    /// Handles, die [`Vfs::set_size`] für ein Kürzen ohne eigenen Handle
    /// geöffnet hat (seit wann): Öffnet gleich jemand die Datei zum Schreiben,
    /// übernimmt er den Handle, sonst lädt [`Vfs::poll`] nach [`PARK_TIME`]
    /// hoch. So wird `cp` auf eine vorhandene Datei eine einzige neue Version
    /// statt erst einer leeren und dann eines Konflikts.
    parked: HashMap<u64, Instant>,
    loaded: Option<Instant>,
    locals: HashMap<u64, LocalFile>,
    next_local: u64,
    /// Dokumente, die in einem Ordner gerade als temporäre Datei weggebenannt sind
    hidden: HashSet<(Dir, i64)>,
    inodes: HashMap<Key, Ino>,
    keys: HashMap<Ino, Key>,
    next_ino: Ino,
    handles: HashMap<u64, Handle>,
    next_fh: u64,
    /// Fassung, die der Kernel von einer Datei zuletzt zwischengespeichert hat
    page_cache: HashMap<Ino, i64>,
}

impl State {
    fn ino(&mut self, key: Key) -> Ino {
        if let Some(i) = self.inodes.get(&key) {
            return *i;
        }
        let i = self.next_ino;
        self.next_ino += 1;
        self.inodes.insert(key.clone(), i);
        self.keys.insert(i, key);
        i
    }

    fn key(&self, ino: Ino) -> Result<Key> {
        self.keys.get(&ino).cloned().ok_or(Error::NotFound)
    }

    fn dir(&self, ino: Ino) -> Result<Dir> {
        match self.key(ino)? {
            Key::Dir(d) => Ok(d),
            _ => Err(Error::NotDir),
        }
    }

    fn dir_exists(&self, d: Dir) -> bool {
        match d {
            Dir::Root | Dir::Inbox => true,
            Dir::Coll(c) => self.snap.colls.contains_key(&c),
        }
    }
}

impl Drop for Vfs {
    fn drop(&mut self) {
        // Eine eben gekürzte Datei nicht verlieren
        self.release_parked(true);
    }
}

/// Fund beim Auflösen eines Namens
#[derive(Clone, Copy, Debug)]
enum Found {
    Dir(Dir),
    Doc(i64),
    Local(u64),
}

pub struct Vfs {
    client: Client,
    cache: PathBuf,
    case_insensitive: bool,
    started: SystemTime,
    state: Mutex<State>,
    /// Immer nur ein Neuladen zugleich (Dateizugriffe warten nie darauf)
    refreshing: Mutex<()>,
    /// Laufende Downloads je Dokument (verschiedene Dokumente laden parallel)
    downloading: Mutex<HashMap<i64, Arc<Mutex<()>>>>,
    /// Letzter Zugriff über das Dateisystem
    last_access: Mutex<Instant>,
    last_error: Mutex<Option<String>>,
    /// Aktivitätsprotokoll (für das Fenster „Synchronisierung“)
    log: Option<SharedLog>,
    /// Eben selbst am Server geänderte Einträge
    own: Mutex<HashMap<Own, Instant>>,
}

impl Vfs {
    pub fn new(client: Client, cache: PathBuf, case_insensitive: bool) -> std::io::Result<Self> {
        for sub in ["docs", "work", "local"] {
            let p = cache.join(sub);
            if sub != "docs" {
                let _ = std::fs::remove_dir_all(&p);
            }
            std::fs::create_dir_all(&p)?;
        }
        let mut st = State {
            snap: Arc::new(Snapshot::default()),
            replay: None,
            parked: HashMap::new(),
            loaded: None,
            locals: HashMap::new(),
            next_local: 1,
            hidden: HashSet::new(),
            inodes: HashMap::new(),
            keys: HashMap::new(),
            next_ino: ROOT_INO,
            handles: HashMap::new(),
            next_fh: 1,
            page_cache: HashMap::new(),
        };
        let root = st.ino(Key::Dir(Dir::Root));
        debug_assert_eq!(root, ROOT_INO);
        Ok(Vfs {
            client,
            cache,
            case_insensitive,
            started: SystemTime::now(),
            state: Mutex::new(st),
            refreshing: Mutex::new(()),
            downloading: Mutex::new(HashMap::new()),
            last_access: Mutex::new(Instant::now()),
            last_error: Mutex::new(None),
            log: None,
            own: Mutex::new(HashMap::new()),
        })
    }

    /// Aktivitäten und Fehler in dieses Protokoll schreiben
    pub fn with_log(mut self, log: SharedLog) -> Self {
        self.log = Some(log);
        self
    }

    fn act(&self, kind: ActKind, path: impl Into<String>, text: impl Into<String>) {
        if let Some(log) = &self.log {
            log.lock().unwrap_or_else(|e| e.into_inner()).add(kind, path, text);
        }
    }

    /// Eigene Änderung am Server vormerken
    fn mine(&self, o: Own) {
        self.own.lock().unwrap_or_else(|e| e.into_inner()).insert(o, Instant::now());
    }

    /// Pfad eines Eintrags im aktuellen Stand
    fn path(&self, dir: Dir, name: &str) -> String {
        self.lock().snap.path_in(dir, name)
    }

    /// Fehlgeschlagene Änderung am Server protokollieren
    fn failed(&self, what: &str, path: &str, e: ApiError) -> Error {
        self.act(ActKind::Error, path, format!("{what} fehlgeschlagen: {e}"));
        e.into()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Letzter Fehler beim Hochladen/Ändern (für die Statusanzeige)
    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok()?.clone()
    }

    fn report(&self, msg: String) {
        log::warn!("Büro-Laufwerk: {msg}");
        self.act(ActKind::Error, "", msg.clone());
        if let Ok(mut e) = self.last_error.lock() {
            *e = Some(msg);
        }
    }

    fn same(&self, a: &str, b: &str) -> bool {
        if self.case_insensitive {
            a.to_lowercase() == b.to_lowercase()
        } else {
            a == b
        }
    }

    // -----------------------------------------------------------------------
    // Stand vom Server
    // -----------------------------------------------------------------------

    /// Stand neu laden, wenn er älter als ein paar Sekunden ist (`force`: immer).
    pub fn refresh(&self, force: bool) -> Result<()> {
        let fresh = |st: &State| st.loaded.is_some_and(|t| t.elapsed() < REFRESH_AFTER);
        if !force && fresh(&self.lock()) {
            return Ok(());
        }
        let _r = self.refreshing.lock().unwrap_or_else(|e| e.into_inner());
        if !force && fresh(&self.lock()) {
            return Ok(());
        }
        if let Some(log) = &self.log {
            log.lock().unwrap_or_else(|e| e.into_inner()).started();
        }
        self.lock().replay = Some(Vec::new());
        let loaded = self.client.collections().and_then(|c| Ok((c, self.client.all_documents()?)));
        let finished = |res: std::result::Result<Pass, String>| {
            if let Some(log) = &self.log {
                log.lock().unwrap_or_else(|e| e.into_inner()).finished(&res);
            }
        };
        match loaded {
            Ok((colls, docs)) => {
                let mut snap = Arc::new(Snapshot::build(colls, docs));
                let (old, first) = {
                    let mut st = self.lock();
                    // Eigene Änderungen während des Ladens: womöglich hat der
                    // Server noch den Stand von vorher geliefert
                    let replay = st.replay.take().unwrap_or_default();
                    if !replay.is_empty() {
                        let (mut colls, mut docs) = (snap.colls.clone(), snap.docs.clone());
                        for f in &replay {
                            f(&mut colls, &mut docs);
                        }
                        snap = Arc::new(Snapshot::build(colls.into_values().collect(), docs.into_values().collect()));
                    }
                    let old = std::mem::replace(&mut st.snap, snap.clone());
                    let first = st.loaded.is_none();
                    st.loaded = Some(Instant::now());
                    (old, first)
                };
                let activity = if first {
                    Vec::new()
                } else {
                    server_changes(&old, &snap, &mut self.own.lock().unwrap_or_else(|e| e.into_inner()))
                };
                finished(Ok(Pass { activity, ..Default::default() }));
                Ok(())
            }
            Err(e) => {
                finished(Err(format!("Server nicht erreichbar: {e}")));
                let mut st = self.lock();
                st.replay = None;
                if st.loaded.is_some() {
                    // Alten Stand weiter zeigen, später erneut versuchen
                    st.loaded = Some(Instant::now());
                    log::warn!("Büro-Laufwerk: Aktualisieren fehlgeschlagen: {e}");
                    Ok(())
                } else {
                    Err(e.into())
                }
            }
        }
    }

    /// Vor Zugriffen über das Dateisystem: Nur beim allerersten Mal wird auf
    /// den Server gewartet, sonst gilt der vorhandene Stand – aktuell hält
    /// ihn [`Vfs::poll`] im Hintergrund. So hängt der Dateimanager nicht,
    /// während die (womöglich lange) Dokumentliste geladen wird.
    fn ensure_loaded(&self) -> Result<()> {
        *self.last_access.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        if self.lock().loaded.is_some() {
            return Ok(());
        }
        self.refresh(false)
    }

    /// Eigene Änderung in den Stand übernehmen, ohne alles neu zu laden (das
    /// macht [`Vfs::poll`] wenig später). Dauert bei vielen Dokumenten ein
    /// paar Millisekunden statt mehrerer Anfragen an den Server. Wartet nicht
    /// auf ein laufendes Neuladen (das kann bei schlechter Verbindung dauern):
    /// Die Änderung wird stattdessen auf dessen Ergebnis noch einmal angewendet.
    fn apply(&self, f: impl Fn(&mut HashMap<i64, Collection>, &mut HashMap<i64, DocumentSummary>) + Send + Sync + 'static) {
        let f: Change = Arc::new(f);
        let mut st = self.lock();
        let (mut colls, mut docs) = (st.snap.colls.clone(), st.snap.docs.clone());
        f(&mut colls, &mut docs);
        st.snap = Arc::new(Snapshot::build(colls.into_values().collect(), docs.into_values().collect()));
        if let Some(r) = &mut st.replay {
            r.push(f);
        }
    }

    fn apply_doc(&self, d: &DocumentSummary) {
        let d = d.clone();
        self.apply(move |_, docs| {
            docs.insert(d.id, d.clone());
        });
    }

    /// Im Hintergrund regelmäßig aufrufen: lädt den Stand neu, wenn er zu alt
    /// ist (bei Zugriffen nach wenigen Sekunden, sonst seltener).
    pub fn poll(&self) {
        self.release_parked(false);
        let idle = self.last_access.lock().unwrap_or_else(|e| e.into_inner()).elapsed() > IDLE_AFTER;
        let max_age = if idle { REFRESH_IDLE } else { REFRESH_AFTER };
        let due = self.lock().loaded.is_none_or(|t| t.elapsed() >= max_age);
        if due {
            let _ = self.refresh(true);
        }
    }

    fn find(&self, st: &State, dir: Dir, name: &str) -> Option<Found> {
        if let Some((id, _)) = st.locals.iter().find(|(_, l)| l.dir == dir && self.same(&l.name, name)) {
            return Some(Found::Local(*id));
        }
        let (n, e) = st.snap.lookup(dir, name)?;
        if !self.same(n, name) || matches!(e, Entry::Doc(d) if st.hidden.contains(&(dir, *d))) {
            return None;
        }
        Some(match e {
            Entry::Dir(d) => Found::Dir(*d),
            Entry::Doc(id) => Found::Doc(*id),
        })
    }

    fn name_of_doc(&self, st: &State, dir: Dir, id: i64) -> Option<String> {
        st.snap.name_of(dir, Entry::Doc(id)).map(str::to_string)
    }

    fn found_key(dir: Dir, f: Found) -> Key {
        match f {
            Found::Dir(d) => Key::Dir(d),
            Found::Doc(id) => Key::Doc(dir, id),
            Found::Local(l) => Key::Local(l),
        }
    }

    fn dir_attr(&self, ino: Ino) -> Attr {
        Attr { ino, kind: Kind::Dir, size: 0, mtime: self.started, ctime: self.started, crtime: self.started }
    }

    fn attr(&self, st: &State, ino: Ino, key: &Key) -> Result<Attr> {
        // Offene, geänderte Arbeitskopie hat Vorrang
        let open_size = st
            .handles
            .values()
            .find(|h| &h.key == key && h.write)
            .and_then(|h| h.file.metadata().ok())
            .map(|m| m.len());
        match key {
            Key::Dir(d) => {
                if st.dir_exists(*d) {
                    Ok(self.dir_attr(ino))
                } else {
                    Err(Error::NotFound)
                }
            }
            Key::Doc(_, id) => {
                let d = st.snap.docs.get(id).ok_or(Error::NotFound)?;
                Ok(Attr {
                    ino,
                    kind: Kind::File,
                    size: open_size.unwrap_or(d.size.max(0) as u64),
                    mtime: ts(doc_mtime(d)),
                    ctime: ts(d.updated_at),
                    crtime: ts(d.created_at),
                })
            }
            Key::Local(l) => {
                let lf = st.locals.get(l).ok_or(Error::NotFound)?;
                let meta = std::fs::metadata(&lf.path).ok();
                let shadow = lf.shadow_of.and_then(|id| st.snap.docs.get(&id));
                let size = open_size
                    .or(meta.as_ref().map(|m| m.len()))
                    .or(shadow.map(|d| d.size.max(0) as u64))
                    .unwrap_or(0);
                let mtime = meta
                    .and_then(|m| m.modified().ok())
                    .or(shadow.map(|d| ts(doc_mtime(d))))
                    .unwrap_or(lf.created);
                Ok(Attr { ino, kind: Kind::File, size, mtime, ctime: mtime, crtime: lf.created })
            }
        }
    }

    // -----------------------------------------------------------------------
    // Lesen der Struktur
    // -----------------------------------------------------------------------

    pub fn getattr(&self, ino: Ino) -> Result<Attr> {
        let _ = self.ensure_loaded();
        let st = self.lock();
        let key = st.key(ino)?;
        self.attr(&st, ino, &key)
    }

    pub fn lookup(&self, parent: Ino, name: &str) -> Result<Attr> {
        self.ensure_loaded()?;
        let mut st = self.lock();
        let dir = st.dir(parent)?;
        let f = self.find(&st, dir, name).ok_or(Error::NotFound)?;
        let key = Self::found_key(dir, f);
        let ino = st.ino(key.clone());
        self.attr(&st, ino, &key)
    }

    pub fn readdir(&self, ino: Ino) -> Result<Vec<(String, Attr)>> {
        self.ensure_loaded()?;
        let mut st = self.lock();
        let dir = st.dir(ino)?;
        if !st.dir_exists(dir) {
            return Err(Error::NotFound);
        }
        let snap = st.snap.clone();
        let mut out = Vec::new();
        for (name, e) in snap.entries.get(&dir).into_iter().flatten() {
            let key = match e {
                Entry::Dir(d) => Key::Dir(*d),
                Entry::Doc(id) => {
                    if st.hidden.contains(&(dir, *id)) {
                        continue;
                    }
                    Key::Doc(dir, *id)
                }
            };
            let i = st.ino(key.clone());
            if let Ok(a) = self.attr(&st, i, &key) {
                out.push((name.clone(), a));
            }
        }
        let locals: Vec<(u64, String)> =
            st.locals.iter().filter(|(_, l)| l.dir == dir).map(|(id, l)| (*id, l.name.clone())).collect();
        for (id, name) in locals {
            let key = Key::Local(id);
            let i = st.ino(key.clone());
            if let Ok(a) = self.attr(&st, i, &key) {
                out.push((name, a));
            }
        }
        Ok(out)
    }

    /// Übergeordneter Ordner (für `..`)
    pub fn parent(&self, ino: Ino) -> Ino {
        let mut st = self.lock();
        let parent = match st.keys.get(&ino) {
            Some(Key::Dir(Dir::Coll(c))) => match st.snap.colls.get(c).and_then(|c| c.parent_id) {
                Some(p) if st.snap.colls.contains_key(&p) => Some(Dir::Coll(p)),
                _ => None,
            },
            _ => None,
        };
        match parent {
            Some(d) => st.ino(Key::Dir(d)),
            None => ROOT_INO,
        }
    }

    // -----------------------------------------------------------------------
    // Dateiinhalt
    // -----------------------------------------------------------------------

    /// Aktuelle Fassung eines Dokuments im Zwischenspeicher bereitstellen
    fn cached(&self, id: i64, version: i64) -> Result<PathBuf> {
        let path = self.cache.join("docs").join(format!("{id}-v{version}"));
        if path.exists() {
            return Ok(path);
        }
        let lock = self.downloading.lock().unwrap_or_else(|e| e.into_inner()).entry(id).or_default().clone();
        let res = self.download_once(&lock, id, &path);
        let mut map = self.downloading.lock().unwrap_or_else(|e| e.into_inner());
        // Nur noch hier und in der Liste: niemand wartet mehr darauf
        if Arc::strong_count(&lock) == 2 {
            map.remove(&id);
        }
        res
    }

    fn download_once(&self, lock: &Mutex<()>, id: i64, path: &Path) -> Result<PathBuf> {
        let _d = lock.lock().unwrap_or_else(|e| e.into_inner());
        if path.exists() {
            return Ok(path.to_path_buf());
        }
        // Ältere Fassungen desselben Dokuments wegräumen
        if let Ok(rd) = std::fs::read_dir(self.cache.join("docs")) {
            let prefix = format!("{id}-v");
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().starts_with(&prefix) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        self.client.download(id, path)?;
        Ok(path.to_path_buf())
    }

    fn add_handle(&self, st: &mut State, h: Handle) -> u64 {
        let fh = st.next_fh;
        st.next_fh += 1;
        st.handles.insert(fh, h);
        fh
    }

    fn work_path(&self, st: &mut State) -> PathBuf {
        let n = st.next_fh;
        self.cache.join("work").join(format!("{n}-{}", st.handles.len()))
    }

    pub fn open(&self, ino: Ino, write: bool, truncate: bool) -> Result<u64> {
        self.open_file(ino, write, truncate).map(|(fh, _)| fh)
    }

    /// Wie [`Vfs::open`]; dazu, ob der Kernel seinen Zwischenspeicher der
    /// Datei behalten darf (nur lesend und Fassung seit dem letzten Öffnen
    /// unverändert)
    pub fn open_file(&self, ino: Ino, write: bool, truncate: bool) -> Result<(u64, bool)> {
        let key = self.lock().key(ino)?;
        if write || !matches!(key, Key::Doc(..)) {
            self.lock().page_cache.remove(&ino);
        }
        // Eben ohne Handle gekürzt: Wer jetzt schreibt, übernimmt den Handle,
        // wer liest, sieht den gekürzten Inhalt
        let parked = {
            let mut st = self.lock();
            let fh = st.parked.keys().copied().find(|f| st.handles.get(f).is_some_and(|h| h.key == key));
            if write {
                if let Some(f) = fh {
                    st.parked.remove(&f);
                }
            }
            fh.and_then(|f| st.handles.get(&f).map(|h| (f, h.file.clone(), h.path.clone())))
        };
        if let Some((fh, file, path)) = parked {
            if write {
                if truncate {
                    file.set_len(0)?;
                }
                return Ok((fh, false));
            }
            let file = Arc::new(File::open(&path)?);
            let mut st = self.lock();
            let h = Handle { key, file, path, write: false, dirty: false, base_version: None, work_copy: false };
            return Ok((self.add_handle(&mut st, h), false));
        }
        match key {
            Key::Dir(_) => Err(Error::IsDir),
            Key::Doc(_, id) => {
                let version = self.lock().snap.docs.get(&id).map(|d| d.version).ok_or(Error::NotFound)?;
                let cached = if truncate { None } else { Some(self.cached(id, version)?) };
                let mut st = self.lock();
                if !write {
                    let path = cached.ok_or(Error::Invalid)?;
                    let file = Arc::new(File::open(&path)?);
                    let keep = st.page_cache.insert(ino, version) == Some(version);
                    let h = Handle { key, file, path, write, dirty: false, base_version: Some(version), work_copy: false };
                    return Ok((self.add_handle(&mut st, h), keep));
                }
                let work = self.work_path(&mut st);
                drop(st);
                match &cached {
                    Some(c) => {
                        std::fs::copy(c, &work)?;
                    }
                    None => {
                        File::create(&work)?;
                    }
                }
                let file = Arc::new(OpenOptions::new().read(true).write(true).open(&work)?);
                let mut st = self.lock();
                let h = Handle {
                    key,
                    file,
                    path: work,
                    write,
                    dirty: truncate,
                    base_version: Some(version),
                    work_copy: true,
                };
                Ok((self.add_handle(&mut st, h), false))
            }
            Key::Local(l) => {
                let (path, shadow) = {
                    let st = self.lock();
                    let lf = st.locals.get(&l).ok_or(Error::NotFound)?;
                    (lf.path.clone(), lf.shadow_of.and_then(|id| st.snap.docs.get(&id).map(|d| (id, d.version))))
                };
                if !path.exists() {
                    match shadow {
                        Some((id, v)) if !truncate => {
                            let c = self.cached(id, v)?;
                            std::fs::copy(c, &path)?;
                        }
                        _ => {
                            File::create(&path)?;
                        }
                    }
                }
                let file = OpenOptions::new().read(true).write(true).open(&path)?;
                if truncate {
                    file.set_len(0)?;
                }
                let mut st = self.lock();
                let h = Handle {
                    key,
                    file: Arc::new(file),
                    path,
                    write,
                    dirty: truncate,
                    base_version: None,
                    work_copy: false,
                };
                Ok((self.add_handle(&mut st, h), false))
            }
        }
    }

    pub fn create(&self, parent: Ino, name: &str) -> Result<(Attr, u64)> {
        self.ensure_loaded()?;
        let mut st = self.lock();
        let dir = st.dir(parent)?;
        if !st.dir_exists(dir) {
            return Err(Error::NotFound);
        }
        if self.find(&st, dir, name).is_some() {
            return Err(Error::Exists);
        }
        if name != sanitize_name(name) && !is_temp(name) {
            return Err(Error::Invalid);
        }
        // Wurde das Original eben weggebenannt (vim, Word), wird das hier seine neue Fassung
        let target_doc = self.shadowed_with_name(&st, dir, name);
        let id = st.next_local;
        st.next_local += 1;
        let path = self.cache.join("local").join(id.to_string());
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path)?;
        st.locals.insert(
            id,
            LocalFile {
                dir,
                name: name.to_string(),
                path: path.clone(),
                created: SystemTime::now(),
                has_content: false,
                shadow_of: None,
                replaced: false,
                target_doc,
            },
        );
        let key = Key::Local(id);
        let ino = st.ino(key.clone());
        let h = Handle { key: key.clone(), file: Arc::new(file), path, write: true, dirty: false, base_version: None, work_copy: false };
        let fh = self.add_handle(&mut st, h);
        let attr = self.attr(&st, ino, &key)?;
        Ok((attr, fh))
    }

    /// Ausgeblendetes Dokument, dessen eigentlicher Name `name` ist
    fn shadowed_with_name(&self, st: &State, dir: Dir, name: &str) -> Option<i64> {
        st.hidden
            .iter()
            .filter(|(d, _)| *d == dir)
            .find(|(_, id)| self.name_of_doc(st, dir, *id).is_some_and(|n| self.same(&n, name)))
            .map(|(_, id)| *id)
    }

    fn handle_file(&self, fh: u64) -> Result<Arc<File>> {
        self.lock().handles.get(&fh).map(|h| h.file.clone()).ok_or(Error::Invalid)
    }

    pub fn read(&self, fh: u64, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let file = self.handle_file(fh)?;
        let mut done = 0;
        while done < buf.len() {
            let n = read_at(&file, &mut buf[done..], offset + done as u64)?;
            if n == 0 {
                break;
            }
            done += n;
        }
        Ok(done)
    }

    pub fn write(&self, fh: u64, offset: u64, data: &[u8]) -> Result<usize> {
        let file = {
            let mut st = self.lock();
            let h = st.handles.get_mut(&fh).ok_or(Error::Invalid)?;
            if !h.write {
                return Err(Error::Perm);
            }
            h.dirty = true;
            h.file.clone()
        };
        let mut done = 0;
        while done < data.len() {
            done += write_at(&file, &data[done..], offset + done as u64)?;
        }
        Ok(done)
    }

    /// Größe ändern (über offenes Handle oder direkt). Ohne eigenen
    /// Schreib-Handle wird nicht sofort hochgeladen: Ist die Datei schon zum
    /// Schreiben offen, gilt die Änderung dort (hochgeladen beim Schließen);
    /// sonst bleibt ein eigener Handle kurz geparkt (siehe `State::parked`).
    pub fn set_size(&self, ino: Ino, fh: Option<u64>, size: u64) -> Result<Attr> {
        let own = fh.filter(|f| self.lock().handles.get(f).is_some_and(|h| h.write));
        let targets: Vec<Arc<File>> = {
            let mut st = self.lock();
            match own {
                Some(f) => st.handles.get_mut(&f).map(|h| h.file.clone()).into_iter().collect(),
                None => {
                    let key = st.key(ino)?;
                    st.handles.values().filter(|h| h.key == key && h.write).map(|h| h.file.clone()).collect()
                }
            }
        };
        let targets = if targets.is_empty() {
            let fh = self.open(ino, true, size == 0)?;
            let mut st = self.lock();
            st.parked.insert(fh, Instant::now());
            st.handles.get(&fh).map(|h| h.file.clone()).into_iter().collect()
        } else {
            targets
        };
        for file in &targets {
            file.set_len(size)?;
        }
        {
            let mut st = self.lock();
            for h in st.handles.values_mut() {
                if targets.iter().any(|f| Arc::ptr_eq(f, &h.file)) {
                    h.dirty = true;
                }
            }
        }
        self.getattr(ino)
    }

    /// Geparkte Handles (siehe `State::parked`) schließen und damit
    /// hochladen: die abgelaufenen bzw. mit `all` alle
    pub fn release_parked(&self, all: bool) {
        let due: Vec<u64> = {
            let mut st = self.lock();
            let due: Vec<u64> =
                st.parked.iter().filter(|(_, t)| all || t.elapsed() >= PARK_TIME).map(|(f, _)| *f).collect();
            for f in &due {
                st.parked.remove(f);
            }
            due
        };
        for fh in due {
            // Fehler meldet `release` selbst (und legt den Inhalt beiseite)
            let _ = self.release(fh);
        }
    }

    pub fn handle_attr(&self, fh: u64) -> Result<Attr> {
        let st = self.lock();
        let key = st.handles.get(&fh).map(|h| h.key.clone()).ok_or(Error::Invalid)?;
        let ino = *st.inodes.get(&key).ok_or(Error::NotFound)?;
        self.attr(&st, ino, &key)
    }

    /// Änderungen hochladen
    pub fn flush(&self, fh: u64) -> Result<()> {
        let (key, path, base) = {
            let st = self.lock();
            let Some(h) = st.handles.get(&fh) else { return Ok(()) };
            if !h.dirty {
                return Ok(());
            }
            (h.key.clone(), h.path.clone(), h.base_version)
        };
        match key {
            Key::Doc(dir, id) => {
                let doc = self.save_version(dir, id, &path, base)?;
                let mut st = self.lock();
                if let Some(h) = st.handles.get_mut(&fh) {
                    h.dirty = false;
                    h.base_version = Some(doc.version);
                    if let Key::Doc(d, _) = h.key {
                        h.key = Key::Doc(d, doc.id);
                    }
                }
                Ok(())
            }
            Key::Local(l) => {
                let temp = {
                    let mut st = self.lock();
                    let lf = st.locals.get_mut(&l).ok_or(Error::NotFound)?;
                    lf.has_content = true;
                    is_temp(&lf.name)
                };
                if temp {
                    if let Some(h) = self.lock().handles.get_mut(&fh) {
                        h.dirty = false;
                    }
                    return Ok(());
                }
                let (dir, doc) = self.commit_local(l, Some(&path))?;
                let mut st = self.lock();
                if let Some(h) = st.handles.get_mut(&fh) {
                    h.dirty = false;
                    h.key = Key::Doc(dir, doc.id);
                    h.base_version = Some(doc.version);
                    h.work_copy = true;
                }
                Ok(())
            }
            Key::Dir(_) => Ok(()),
        }
    }

    pub fn release(&self, fh: u64) -> Result<()> {
        let res = self.flush(fh);
        let h = self.lock().handles.remove(&fh);
        if let Some(h) = h {
            if let Err(e) = &res {
                if h.dirty {
                    self.keep_unsaved(&h, e);
                }
            }
            drop(h.file);
            if h.work_copy {
                let _ = std::fs::remove_file(&h.path);
            }
        }
        res
    }

    /// Nicht hochladbare Änderungen nicht verwerfen, sondern beiseitelegen
    fn keep_unsaved(&self, h: &Handle, e: &Error) {
        let name = {
            let st = self.lock();
            match &h.key {
                Key::Doc(dir, id) => self.name_of_doc(&st, *dir, *id),
                Key::Local(l) => st.locals.get(l).map(|l| l.name.clone()),
                Key::Dir(_) => None,
            }
        }
        .unwrap_or_else(|| "Datei".into());
        let dir = self.cache.parent().unwrap_or(&self.cache).join("Nicht hochgeladen");
        let _ = std::fs::create_dir_all(&dir);
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let dest = dir.join(format!("{stamp}-{name}"));
        let saved = std::fs::copy(&h.path, &dest).is_ok();
        self.report(format!(
            "„{name}“ konnte nicht hochgeladen werden ({e:?}).{}",
            if saved { format!(" Kopie: {}", dest.display()) } else { String::new() }
        ));
    }

    /// Datei als neue Version speichern; bei Konflikt als eigenes Dokument daneben
    fn save_version(&self, dir: Dir, id: i64, path: &Path, base: Option<i64>) -> Result<DocumentSummary> {
        let (doc, shown) = {
            let st = self.lock();
            let doc = st.snap.docs.get(&id).cloned().ok_or(Error::NotFound)?;
            let name = self.name_of_doc(&st, dir, id).unwrap_or_else(|| doc_file_name(&doc));
            (doc, st.snap.path_in(dir, &name))
        };
        let res = match self.client.new_version(id, path, &doc.original_filename, base) {
            Err(e) if e.status == Some(409) => {
                let title = format!("{} (Konflikt)", doc.title);
                log::warn!("Büro-Laufwerk: „{}“ wurde inzwischen anderswo geändert – gespeichert als „{title}“", doc.title);
                if let Ok(mut e) = self.last_error.lock() {
                    *e = Some(format!("„{}“ wurde inzwischen anderswo geändert – gespeichert als „{title}“", doc.title));
                }
                let r = self.client.upload(path, &doc.original_filename, &title, &dir.collection().into_iter().collect::<Vec<_>>());
                if let Ok(d) = &r {
                    self.mine(Own::Doc(d.id));
                    self.act(ActKind::Upload, shown.clone(), format!("Als Konflikt-Kopie „{title}“ hochgeladen"));
                }
                r
            }
            Ok(d) => {
                self.mine(Own::Doc(d.id));
                self.act(ActKind::Upload, shown.clone(), "Neue Version hochgeladen");
                Ok(d)
            }
            r => r,
        };
        match res {
            Ok(d) => {
                self.apply_doc(&d);
                Ok(d)
            }
            Err(e) => {
                let e = self.failed("Hochladen", &shown, e);
                let _ = self.refresh(true);
                Err(e)
            }
        }
    }

    /// Lokale Datei hochladen und zum Dokument machen (gleiche Inode)
    fn commit_local(&self, l: u64, content: Option<&Path>) -> Result<(Dir, DocumentSummary)> {
        let (dir, name, path, target) = {
            let st = self.lock();
            let lf = st.locals.get(&l).ok_or(Error::NotFound)?;
            (lf.dir, lf.name.clone(), lf.path.clone(), lf.target_doc)
        };
        let path = content.map(Path::to_path_buf).unwrap_or(path);
        let doc = match target {
            Some(t) => self.save_version(dir, t, &path, None)?,
            None => {
                let colls: Vec<i64> = dir.collection().into_iter().collect();
                let shown = self.path(if dir == Dir::Root { Dir::Inbox } else { dir }, &name);
                let d = self.client.upload(&path, &name, stem(&name), &colls).map_err(|e| self.failed("Hochladen", &shown, e))?;
                self.mine(Own::Doc(d.id));
                self.act(ActKind::Upload, shown, "Hochgeladen");
                self.apply_doc(&d);
                d
            }
        };
        let doc_dir = if dir == Dir::Root { Dir::Inbox } else { dir };
        let mut st = self.lock();
        st.locals.remove(&l);
        if let Some(t) = target {
            st.hidden.remove(&(dir, t));
            for lf in st.locals.values_mut() {
                if lf.dir == dir && lf.shadow_of == Some(t) {
                    lf.replaced = true;
                }
            }
        }
        if let Some(ino) = st.inodes.remove(&Key::Local(l)) {
            let key = Key::Doc(doc_dir, doc.id);
            st.inodes.insert(key.clone(), ino);
            st.keys.insert(ino, key);
        }
        Ok((doc_dir, doc))
    }

    // -----------------------------------------------------------------------
    // Struktur ändern
    // -----------------------------------------------------------------------

    pub fn unlink(&self, parent: Ino, name: &str) -> Result<()> {
        self.ensure_loaded()?;
        let (dir, found) = {
            let st = self.lock();
            let dir = st.dir(parent)?;
            (dir, self.find(&st, dir, name).ok_or(Error::NotFound)?)
        };
        match found {
            Found::Dir(_) => Err(Error::IsDir),
            Found::Local(l) => {
                let lf = {
                    let mut st = self.lock();
                    let lf = st.locals.remove(&l).ok_or(Error::NotFound)?;
                    if let Some(id) = lf.shadow_of {
                        st.hidden.remove(&(dir, id));
                    }
                    lf
                };
                let _ = std::fs::remove_file(&lf.path);
                match lf.shadow_of {
                    // Weggebenanntes Original ohne Ersatz gelöscht → wirklich entfernen
                    Some(id) if !lf.replaced => self.remove_doc(dir, id),
                    _ => Ok(()),
                }
            }
            Found::Doc(id) => self.remove_doc(dir, id),
        }
    }

    /// Dokument aus dem Ordner entfernen: aus der Sammlung nehmen bzw. im Eingang löschen
    fn remove_doc(&self, dir: Dir, id: i64) -> Result<()> {
        let (doc, shown) = {
            let st = self.lock();
            let doc = st.snap.docs.get(&id).cloned().ok_or(Error::NotFound)?;
            let name = self.name_of_doc(&st, dir, id).unwrap_or_else(|| doc_file_name(&doc));
            (doc, st.snap.path_in(dir, &name))
        };
        let text = match dir {
            Dir::Coll(c) => {
                let ids: Vec<i64> = doc.collection_ids.iter().copied().filter(|x| *x != c).collect();
                match self.client.update_document(id, &DocumentUpdate { collection_ids: Some(ids), ..Default::default() }) {
                    Ok(d) => {
                        self.apply_doc(&d);
                        "Aus der Sammlung entfernt"
                    }
                    Err(e) if e.needs_collection() => {
                        self.client.delete_document(id).map_err(|e| self.failed("Löschen", &shown, e))?;
                        self.apply(move |_, docs| {
                            docs.remove(&id);
                        });
                        "Am Server gelöscht"
                    }
                    Err(e) => return Err(self.failed("Entfernen", &shown, e)),
                }
            }
            Dir::Inbox => {
                self.client.delete_document(id).map_err(|e| self.failed("Löschen", &shown, e))?;
                self.apply(move |_, docs| {
                    docs.remove(&id);
                });
                "Am Server gelöscht"
            }
            Dir::Root => return Err(Error::Perm),
        };
        self.mine(Own::Doc(id));
        self.act(ActKind::Remove, shown, text);
        Ok(())
    }

    pub fn mkdir(&self, parent: Ino, name: &str) -> Result<Attr> {
        self.ensure_loaded()?;
        let dir = {
            let st = self.lock();
            let dir = st.dir(parent)?;
            if self.find(&st, dir, name).is_some() {
                return Err(Error::Exists);
            }
            dir
        };
        if is_temp(name) || dir == Dir::Inbox {
            return Err(Error::Perm);
        }
        if name != sanitize_name(name) {
            return Err(Error::Invalid);
        }
        let shown = self.path(dir, name);
        let c = self.client.create_collection(name, dir.collection()).map_err(|e| self.failed("Ordner anlegen", &shown, e))?;
        self.mine(Own::Coll(c.id));
        self.act(ActKind::Upload, shown, "Als Sammlung angelegt");
        let new = c.clone();
        self.apply(move |colls, _| {
            colls.insert(new.id, new.clone());
        });
        let mut st = self.lock();
        let key = Key::Dir(Dir::Coll(c.id));
        let ino = st.ino(key.clone());
        self.attr(&st, ino, &key)
    }

    pub fn rmdir(&self, parent: Ino, name: &str) -> Result<()> {
        self.ensure_loaded()?;
        let c = {
            let st = self.lock();
            let dir = st.dir(parent)?;
            match self.find(&st, dir, name).ok_or(Error::NotFound)? {
                Found::Dir(Dir::Coll(c)) => {
                    let has_entries = st.snap.entries.get(&Dir::Coll(c)).is_some_and(|e| !e.is_empty());
                    let has_locals = st.locals.values().any(|l| l.dir == Dir::Coll(c));
                    if has_entries || has_locals {
                        return Err(Error::NotEmpty);
                    }
                    c
                }
                Found::Dir(_) => return Err(Error::Perm),
                _ => return Err(Error::NotDir),
            }
        };
        let shown = self.lock().snap.dir_path(Dir::Coll(c));
        self.client.delete_collection(c).map_err(|e| self.failed("Ordner löschen", &shown, e))?;
        self.mine(Own::Coll(c));
        self.act(ActKind::Remove, shown, "Sammlung gelöscht");
        self.apply(move |colls, docs| {
            colls.remove(&c);
            for d in docs.values_mut() {
                d.collection_ids.retain(|x| *x != c);
            }
        });
        Ok(())
    }

    pub fn rename(&self, parent: Ino, name: &str, newparent: Ino, newname: &str, replace: bool) -> Result<()> {
        self.ensure_loaded()?;
        let (dir, newdir, src, dst) = {
            let st = self.lock();
            let dir = st.dir(parent)?;
            let newdir = st.dir(newparent)?;
            if !st.dir_exists(newdir) {
                return Err(Error::NotFound);
            }
            let src = self.find(&st, dir, name).ok_or(Error::NotFound)?;
            let dst = self.find(&st, newdir, newname);
            (dir, newdir, src, dst)
        };
        if dir == newdir && name == newname {
            return Ok(());
        }
        // Nur Groß-/Kleinschreibung geändert: Ziel ist die Quelle selbst
        let dst = match (src, dst) {
            (Found::Doc(a), Some(Found::Doc(b))) if a == b && dir == newdir => None,
            (Found::Dir(a), Some(Found::Dir(b))) if a == b => None,
            (Found::Local(a), Some(Found::Local(b))) if a == b => None,
            _ => dst,
        };
        if dst.is_some() && !replace {
            return Err(Error::Exists);
        }
        if newname != sanitize_name(newname) && !is_temp(newname) {
            return Err(Error::Invalid);
        }

        match src {
            Found::Dir(d) => self.rename_dir(d, newdir, newname, dst),
            Found::Doc(id) => self.rename_doc(dir, id, newdir, newname, dst),
            Found::Local(l) => self.rename_local(l, newdir, newname, dst),
        }
    }

    fn rename_dir(&self, d: Dir, newdir: Dir, newname: &str, dst: Option<Found>) -> Result<()> {
        let Dir::Coll(c) = d else { return Err(Error::Perm) };
        if dst.is_some() {
            return Err(Error::NotEmpty);
        }
        if newdir == Dir::Inbox || is_temp(newname) {
            return Err(Error::Perm);
        }
        let current = self.lock().snap.colls.get(&c).cloned().ok_or(Error::NotFound)?;
        let new_parent = newdir.collection();
        let input = CollectionInput {
            name: (sanitize_name(&current.name) != newname).then(|| newname.to_string()),
            parent_id: (current.parent_id != new_parent).then_some(new_parent.unwrap_or(0)),
            color: None,
            ai_locked: None,
        };
        let (before, after) = {
            let st = self.lock();
            (st.snap.dir_path(d), st.snap.path_in(newdir, newname))
        };
        let updated = self.client.update_collection(c, &input).map_err(|e| self.failed("Umbenennen", &before, e))?;
        self.mine(Own::Coll(c));
        self.act(ActKind::Change, after, format!("Sammlung umbenannt bzw. verschoben (vorher „{before}“)"));
        self.apply(move |colls, _| {
            colls.insert(c, updated.clone());
        });
        Ok(())
    }

    fn rename_doc(&self, dir: Dir, id: i64, newdir: Dir, newname: &str, dst: Option<Found>) -> Result<()> {
        if is_temp(newname) {
            if newdir != dir {
                return Err(Error::Perm);
            }
            // Original wird vor dem Speichern weggebenannt: nur lokal merken
            let mut st = self.lock();
            if let Some(Found::Local(l)) = dst {
                if let Some(old) = st.locals.remove(&l) {
                    let _ = std::fs::remove_file(old.path);
                }
            }
            let l = st.next_local;
            st.next_local += 1;
            let path = self.cache.join("local").join(l.to_string());
            st.locals.insert(
                l,
                LocalFile {
                    dir,
                    name: newname.to_string(),
                    path,
                    created: SystemTime::now(),
                    has_content: true,
                    shadow_of: Some(id),
                    replaced: false,
                    target_doc: None,
                },
            );
            st.hidden.insert((dir, id));
            // Offene Handles und Inode wandern mit
            if let Some(ino) = st.inodes.remove(&Key::Doc(dir, id)) {
                st.inodes.insert(Key::Local(l), ino);
                st.keys.insert(ino, Key::Local(l));
            }
            return Ok(());
        }
        match dst {
            Some(Found::Doc(_)) | Some(Found::Dir(_)) => return Err(Error::Perm),
            Some(Found::Local(l)) => self.drop_local(l),
            None => {}
        }
        if newdir == Dir::Root {
            return Err(Error::Perm);
        }
        let (doc, cur_name) = {
            let st = self.lock();
            (st.snap.docs.get(&id).cloned().ok_or(Error::NotFound)?, self.name_of_doc(&st, dir, id))
        };
        let mut u = DocumentUpdate::default();
        if cur_name.as_deref() != Some(newname) {
            u.title = Some(title_from_name(newname, &doc.original_filename));
        }
        if newdir != dir {
            let mut ids: Vec<i64> = doc.collection_ids.iter().copied().filter(|c| Some(*c) != dir.collection()).collect();
            if let Some(c) = newdir.collection() {
                if !ids.contains(&c) {
                    ids.push(c);
                }
            }
            u.collection_ids = Some(ids);
        }
        let before = self.path(dir, cur_name.as_deref().unwrap_or(newname));
        let after = self.path(newdir, newname);
        let what = match (u.title.is_some(), u.collection_ids.is_some()) {
            (false, false) => None,
            (true, true) => Some("Umbenannt und verschoben"),
            (true, false) => Some("Umbenannt"),
            (false, true) => Some("Verschoben"),
        };
        let updated = self.client.update_document(id, &u).map_err(|e| self.failed("Umbenennen", &before, e))?;
        if let Some(what) = what {
            self.mine(Own::Doc(id));
            self.act(ActKind::Change, after, format!("{what} (vorher „{before}“)"));
        }
        self.apply_doc(&updated);
        let mut st = self.lock();
        if let Some(ino) = st.inodes.remove(&Key::Doc(dir, id)) {
            st.inodes.insert(Key::Doc(newdir, id), ino);
            st.keys.insert(ino, Key::Doc(newdir, id));
        }
        Ok(())
    }

    fn drop_local(&self, l: u64) {
        let mut st = self.lock();
        if let Some(old) = st.locals.remove(&l) {
            if let Some(id) = old.shadow_of {
                st.hidden.remove(&(old.dir, id));
            }
            let _ = std::fs::remove_file(old.path);
        }
    }

    fn rename_local(&self, l: u64, newdir: Dir, newname: &str, dst: Option<Found>) -> Result<()> {
        let shadow = self.lock().locals.get(&l).ok_or(Error::NotFound)?.shadow_of;
        match dst {
            Some(Found::Dir(_)) => return Err(Error::IsDir),
            Some(Found::Doc(target)) => {
                // Gespeicherte Datei ersetzt ein Dokument (LibreOffice, gedit, …)
                if shadow.is_some() {
                    return Err(Error::Perm);
                }
                {
                    let mut st = self.lock();
                    let lf = st.locals.get_mut(&l).ok_or(Error::NotFound)?;
                    lf.dir = newdir;
                    lf.name = newname.to_string();
                    lf.target_doc = Some(target);
                }
                // Inode des Ziels bleibt das Dokument, die lokale Inode verschwindet
                let ino_target = self.lock().inodes.get(&Key::Doc(newdir, target)).copied();
                self.commit_local(l, None)?;
                if let Some(i) = ino_target {
                    let mut st = self.lock();
                    st.inodes.insert(Key::Doc(newdir, target), i);
                    st.keys.insert(i, Key::Doc(newdir, target));
                }
                return Ok(());
            }
            Some(Found::Local(other)) => self.drop_local(other),
            None => {}
        }

        if let Some(id) = shadow {
            if !is_temp(newname) {
                // Weggebenanntes Original kommt zurück
                let dir = {
                    let mut st = self.lock();
                    let lf = st.locals.remove(&l).ok_or(Error::NotFound)?;
                    let _ = std::fs::remove_file(&lf.path);
                    st.hidden.remove(&(lf.dir, id));
                    if let Some(ino) = st.inodes.remove(&Key::Local(l)) {
                        st.inodes.insert(Key::Doc(lf.dir, id), ino);
                        st.keys.insert(ino, Key::Doc(lf.dir, id));
                    }
                    lf.dir
                };
                let name = self.name_of_doc(&self.lock(), dir, id);
                if name.as_deref() == Some(newname) && dir == newdir {
                    return Ok(());
                }
                return self.rename_doc(dir, id, newdir, newname, None);
            }
        }

        let commit = {
            let mut st = self.lock();
            let target = if is_temp(newname) { None } else { self.shadowed_with_name(&st, newdir, newname) };
            let busy = st.handles.values().any(|h| h.key == Key::Local(l) && h.dirty);
            let lf = st.locals.get_mut(&l).ok_or(Error::NotFound)?;
            lf.dir = newdir;
            lf.name = newname.to_string();
            if target.is_some() {
                lf.target_doc = target;
            }
            !is_temp(newname) && lf.has_content && !busy && shadow.is_none()
        };
        if commit {
            self.commit_local(l, None)?;
        }
        Ok(())
    }
}

#[cfg(unix)]
fn read_at(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, buf, off)
}

#[cfg(unix)]
fn write_at(f: &File, buf: &[u8], off: u64) -> std::io::Result<usize> {
    std::os::unix::fs::FileExt::write_at(f, buf, off)
}

#[cfg(windows)]
fn read_at(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, buf, off)
}

#[cfg(windows)]
fn write_at(f: &File, buf: &[u8], off: u64) -> std::io::Result<usize> {
    std::os::windows::fs::FileExt::seek_write(f, buf, off)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(id: i64, title: &str, file: &str, colls: &[i64]) -> DocumentSummary {
        DocumentSummary {
            id,
            title: title.into(),
            original_filename: file.into(),
            mime: String::new(),
            kind: "other".into(),
            size: 1,
            created_at: 0,
            updated_at: 0,
            document_date: None,
            file_mtime: None,
            version: 1,
            extract_status: "done".into(),
            page_count: None,
            has_thumbnail: false,
            collection_ids: colls.to_vec(),
            tag_ids: vec![],
            farm_ids: vec![],
            person_ids: vec![],
            parent_id: None,
            parent_title: None,
            child_count: 0,
            email_from: None,
            email_sent_at: None,
            snippet: None,
            score: None,
            read_only: false,
        }
    }

    fn coll(id: i64, parent: Option<i64>, name: &str) -> Collection {
        Collection { id, parent_id: parent, name: name.into(), color: None, document_count: 0, ai_locked: false, read_only: false }
    }

    #[test]
    fn names() {
        assert_eq!(doc_file_name(&doc(1, "Rechnung 03/2026", "scan.pdf", &[])), "Rechnung 03_2026.pdf");
        assert_eq!(doc_file_name(&doc(1, "brief.pdf", "brief.pdf", &[])), "brief.pdf");
        assert_eq!(doc_file_name(&doc(1, "Notizen", "notes", &[])), "Notizen");
        assert_eq!(title_from_name("Neu.PDF", "x.pdf"), "Neu");
        assert_eq!(title_from_name("Neu.txt", "x.pdf"), "Neu.txt");
        assert_eq!(sanitize_name("a:b. "), "a_b");
        assert!(is_temp("~$Brief.docx") && is_temp(".~lock.a.odt#") && is_temp("lu123.tmp") && !is_temp("a.docx"));
    }

    #[test]
    fn patterns() {
        assert!(glob_match("*.bak", "brief.bak") && !glob_match("*.bak", "brief.bak.pdf"));
        assert!(glob_match("node_modules", "node_modules") && !glob_match("node_modules", "node_modules2"));
        assert!(glob_match("a*b*c", "axxbyyc") && glob_match("a*b*c", "abc") && !glob_match("a*b*c", "axxbyy"));
        assert!(glob_match("entwurf?.docx", "entwurf1.docx") && !glob_match("entwurf?.docx", "entwurf.docx"));
        assert!(glob_match("*", "x") && glob_match("**", ""));
    }

    #[test]
    fn tree() {
        let s = Snapshot::build(
            vec![coll(1, None, "Finanzen"), coll(2, Some(1), "Rechnungen"), coll(3, None, "Eingang")],
            vec![doc(10, "A", "a.pdf", &[1, 2]), doc(11, "A", "b.pdf", &[2]), doc(12, "Neu", "n.txt", &[])],
        );
        let names = |d: Dir| s.entries[&d].iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
        assert_eq!(names(Dir::Root), ["Eingang", "Eingang (3)", "Finanzen"]);
        assert_eq!(names(Dir::Coll(1)), ["Rechnungen", "A.pdf"]);
        assert_eq!(names(Dir::Coll(2)), ["A.pdf", "A (11).pdf"]);
        assert_eq!(names(Dir::Inbox), ["Neu.txt"]);
    }

    #[test]
    fn paths() {
        let s = Snapshot::build(
            vec![coll(1, None, "Finanzen"), coll(2, Some(1), "Rechnungen")],
            vec![doc(10, "A", "a.pdf", &[2]), doc(12, "Neu", "n.txt", &[])],
        );
        assert_eq!(s.dir_path(Dir::Root), "");
        assert_eq!(s.dir_path(Dir::Coll(2)), "Finanzen/Rechnungen");
        assert_eq!(s.doc_path(10).as_deref(), Some("Finanzen/Rechnungen/A.pdf"));
        assert_eq!(s.doc_path(12).as_deref(), Some("Eingang/Neu.txt"));
    }

    #[test]
    fn changes_from_server() {
        let old = Snapshot::build(
            vec![coll(1, None, "Finanzen"), coll(2, None, "Alt")],
            vec![doc(10, "A", "a.pdf", &[1]), doc(11, "B", "b.pdf", &[1]), doc(12, "C", "c.pdf", &[]), doc(13, "D", "d.pdf", &[])],
        );
        let mut b = doc(11, "B", "b.pdf", &[1]);
        b.version = 2;
        let new = Snapshot::build(
            vec![coll(1, None, "Geld"), coll(3, None, "Neu")],
            vec![doc(10, "A", "a.pdf", &[1]), b, doc(13, "D2", "d.pdf", &[]), doc(14, "E", "e.pdf", &[3]), doc(15, "F", "f.pdf", &[])],
        );
        // Eigene Änderung (Dokument 15) wird nicht gemeldet
        let mut own = HashMap::from([(Own::Doc(15), Instant::now())]);
        let acts = server_changes(&old, &new, &mut own);
        let got: Vec<(ActKind, &str, &str)> = acts.iter().map(|a| (a.kind, a.path.as_str(), a.text.as_str())).collect();
        assert_eq!(
            got,
            [
                (ActKind::Change, "Geld", "Am Server umbenannt bzw. verschoben (vorher „Finanzen“)"),
                (ActKind::Download, "Neu", "Ordner angelegt"),
                (ActKind::Remove, "Alt", "Sammlung am Server gelöscht"),
                (ActKind::Download, "Geld/B.pdf", "Neue Version vom Server"),
                (ActKind::Change, "Eingang/D2.pdf", "Am Server umbenannt bzw. verschoben (vorher „Eingang/D.pdf“)"),
                (ActKind::Download, "Neu/E.pdf", "Neu vom Server"),
                (ActKind::Remove, "Eingang/C.pdf", "Am Server entfernt"),
            ]
        );
        assert!(own.is_empty());
    }

    #[test]
    fn name_collisions() {
        // Ohne Groß-/Kleinschreibung; ist auch „Name (id)“ vergeben, folgt „Name (id-2)“
        let s = Snapshot::build(
            vec![],
            vec![doc(5, "x (7)", "x.pdf", &[]), doc(6, "X", "x.pdf", &[]), doc(7, "x", "x.pdf", &[])],
        );
        let names = s.entries[&Dir::Inbox].iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
        assert_eq!(names, ["x (7).pdf", "X.pdf", "x (7-2).pdf"]);
    }

    #[test]
    fn big_folder() {
        // Früher quadratisch: 20 000 Dokumente in einem Ordner dauerten im
        // Debug-Build über eine Minute
        let docs = (0..20_000).map(|i| doc(i, &format!("Dok {}", i % 15_000), "a.pdf", &[])).collect();
        let t = Instant::now();
        let s = Snapshot::build(vec![], docs);
        assert_eq!(s.entries[&Dir::Inbox].len(), 20_000);
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    }

    /// Nachgestellter Server mit einem Dokument (Nr. 10 in Sammlung 1):
    /// liefert Liste und Datei, nimmt neue Versionen an (409 bei veralteter
    /// Basis) und merkt sich, was hochgeladen wurde
    struct FakeServer {
        url: String,
        state: Arc<Mutex<Served>>,
    }

    struct Served {
        doc: DocumentSummary,
        content: Vec<u8>,
        uploads: Vec<Vec<u8>>,
        /// Dokumentliste erst nach einer halben Sekunde liefern
        slow_list: bool,
    }

    impl FakeServer {
        fn start(content: &[u8]) -> Self {
            use std::io::{BufRead, BufReader, Read, Write};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let mut d = doc(10, "16-22 Jagdleitsignale", "16-22 Jagdleitsignale.mscz", &[1]);
            d.size = content.len() as i64;
            let state = Arc::new(Mutex::new(Served { doc: d, content: content.to_vec(), uploads: Vec::new(), slow_list: false }));
            let st = state.clone();
            std::thread::spawn(move || {
                for conn in listener.incoming() {
                    let Ok(conn) = conn else { break };
                    let mut r = BufReader::new(conn.try_clone().unwrap());
                    let mut w = conn;
                    let mut line = String::new();
                    if r.read_line(&mut line).is_err() {
                        continue;
                    }
                    let mut parts = line.split_whitespace();
                    let (method, path) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("").to_string());
                    let (mut len, mut chunked) = (0usize, false);
                    loop {
                        let mut h = String::new();
                        r.read_line(&mut h).unwrap();
                        let h = h.trim().to_lowercase();
                        if h.is_empty() {
                            break;
                        }
                        if let Some(v) = h.strip_prefix("content-length:") {
                            len = v.trim().parse().unwrap();
                        }
                        if h.starts_with("transfer-encoding:") && h.contains("chunked") {
                            chunked = true;
                        }
                    }
                    let mut body = Vec::new();
                    if chunked {
                        loop {
                            let mut size = String::new();
                            r.read_line(&mut size).unwrap();
                            let n = usize::from_str_radix(size.trim().split(';').next().unwrap(), 16).unwrap();
                            let mut chunk = vec![0; n + 2];
                            r.read_exact(&mut chunk).unwrap();
                            if n == 0 {
                                break;
                            }
                            body.extend_from_slice(&chunk[..n]);
                        }
                    } else {
                        body.resize(len, 0);
                        r.read_exact(&mut body).unwrap();
                    }
                    if path.starts_with("/api/documents?") && st.lock().unwrap().slow_list {
                        std::thread::sleep(Duration::from_millis(500));
                    }
                    let mut s = st.lock().unwrap();
                    let (status, ctype, out): (u16, &str, Vec<u8>) = if path == "/api/collections" {
                        (200, "application/json", serde_json::to_vec(&vec![coll(1, None, "G-Gruppe")]).unwrap())
                    } else if path.starts_with("/api/documents?") {
                        let l = shared::ListResponse { total: 1, items: vec![s.doc.clone()], took_ms: 0.0, fuzzy: false };
                        (200, "application/json", serde_json::to_vec(&l).unwrap())
                    } else if path == "/api/documents/10/file" {
                        (200, "application/octet-stream", s.content.clone())
                    } else if method == "POST" && path.starts_with("/api/documents/10/versions") {
                        let basis = path.split("basis=").nth(1).and_then(|b| b.parse::<i64>().ok());
                        if basis.is_some_and(|b| b != s.doc.version) {
                            (409, "application/json", br#"{"error":"Inzwischen gibt es eine neuere Version"}"#.to_vec())
                        } else {
                            // Inhalt des Felds „file“ aus dem Formular
                            let text = body.clone();
                            let start = find(&text, b"name=\"file\"").unwrap();
                            let data = start + find(&text[start..], b"\r\n\r\n").unwrap() + 4;
                            let end = data + find(&text[data..], b"\r\n--").unwrap();
                            let content = text[data..end].to_vec();
                            s.doc.version += 1;
                            s.doc.size = content.len() as i64;
                            s.content = content.clone();
                            s.uploads.push(content);
                            (200, "application/json", serde_json::to_vec(&s.doc).unwrap())
                        }
                    } else {
                        (404, "application/json", br#"{"error":"unbekannt"}"#.to_vec())
                    };
                    drop(s);
                    let head = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        out.len()
                    );
                    let _ = w.write_all(head.as_bytes());
                    let _ = w.write_all(&out);
                }
            });
            FakeServer { url, state }
        }

        /// Hochgeladene Versionen (Inhalt)
        fn uploads(&self) -> Vec<Vec<u8>> {
            self.state.lock().unwrap().uploads.clone()
        }

        fn version(&self) -> i64 {
            self.state.lock().unwrap().doc.version
        }
    }

    fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    /// Laufwerk am nachgestellten Server; liefert es und die Inode der Datei
    fn drive(srv: &FakeServer) -> (Arc<Vfs>, Ino, PathBuf) {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let cache = std::env::temp_dir().join(format!("buero-vfs-test-{}-{n}", std::process::id()));
        let vfs = Arc::new(Vfs::new(Client::new(&srv.url, None), cache.clone(), false).unwrap());
        vfs.refresh(true).unwrap();
        let dir = vfs.lookup(ROOT_INO, "G-Gruppe").unwrap().ino;
        let file = vfs.lookup(dir, "16-22 Jagdleitsignale.mscz").unwrap().ino;
        (vfs, file, cache)
    }

    /// `cp` auf eine vorhandene Datei ohne `FUSE_ATOMIC_O_TRUNC`: Kürzen ohne
    /// Handle, dann Öffnen, Schreiben, Schließen. Früher lud das Kürzen sofort
    /// eine leere Version hoch, das Schreiben scheiterte dann an der alten
    /// Basis (409) und landete als Konflikt-Kopie. Jetzt: genau eine Version.
    #[test]
    fn truncate_then_write_is_one_version() {
        let srv = FakeServer::start(b"alter Inhalt");
        let (vfs, f, cache) = drive(&srv);

        let a = vfs.set_size(f, None, 0).unwrap();
        assert_eq!(a.size, 0);
        assert!(srv.uploads().is_empty(), "Kürzen allein lädt nicht sofort hoch");
        // Wer liest, sieht die gekürzte Datei
        let r = vfs.open(f, false, false).unwrap();
        assert_eq!(vfs.read(r, 0, &mut [0; 32]).unwrap(), 0);
        vfs.release(r).unwrap();

        let fh = vfs.open(f, true, false).unwrap();
        vfs.write(fh, 0, b"neuer Inhalt").unwrap();
        vfs.release(fh).unwrap();
        vfs.release_parked(true);
        assert_eq!(srv.uploads(), vec![b"neuer Inhalt".to_vec()]);
        assert_eq!(srv.version(), 2);
        assert_eq!(vfs.getattr(f).unwrap().size, 12);
        drop(vfs);
        let _ = std::fs::remove_dir_all(cache);
    }

    /// Andere Reihenfolge: erst zum Schreiben geöffnet, dann ohne Handle
    /// gekürzt – das Kürzen gilt für den offenen Handle
    #[test]
    fn open_then_truncate_is_one_version() {
        let srv = FakeServer::start(b"alter Inhalt, etwas laenger");
        let (vfs, f, cache) = drive(&srv);

        let fh = vfs.open(f, true, false).unwrap();
        vfs.set_size(f, None, 0).unwrap();
        vfs.write(fh, 0, b"kurz").unwrap();
        vfs.release(fh).unwrap();
        vfs.release_parked(true);
        assert_eq!(srv.uploads(), vec![b"kurz".to_vec()]);
        drop(vfs);
        let _ = std::fs::remove_dir_all(cache);
    }

    /// Nur gekürzt (`truncate -s 0`): die leere Version kommt etwas später
    #[test]
    fn truncate_alone_uploads_later() {
        let srv = FakeServer::start(b"alter Inhalt");
        let (vfs, f, cache) = drive(&srv);

        vfs.set_size(f, None, 0).unwrap();
        vfs.release_parked(false);
        assert!(srv.uploads().is_empty(), "noch nicht abgelaufen");
        std::thread::sleep(PARK_TIME + Duration::from_millis(200));
        vfs.poll();
        assert_eq!(srv.uploads(), vec![Vec::<u8>::new()]);
        assert_eq!(vfs.getattr(f).unwrap().size, 0);
        drop(vfs);
        let _ = std::fs::remove_dir_all(cache);
    }

    /// Eigene Änderungen warten nicht auf ein laufendes (langsames) Neuladen
    /// und gehen nicht verloren, wenn es den Stand von vorher liefert
    #[test]
    fn own_change_survives_refresh() {
        let srv = FakeServer::start(b"x");
        let (vfs, _, cache) = drive(&srv);
        srv.state.lock().unwrap().slow_list = true;
        let bg = vfs.clone();
        let refresh = std::thread::spawn(move || bg.refresh(true));
        std::thread::sleep(Duration::from_millis(150));
        let t = Instant::now();
        vfs.apply_doc(&doc(11, "Neu", "neu.txt", &[1]));
        assert!(t.elapsed() < Duration::from_millis(200), "wartet nicht aufs Neuladen: {:?}", t.elapsed());
        assert!(vfs.lock().snap.docs.contains_key(&11), "sofort sichtbar");
        refresh.join().unwrap().unwrap();
        let st = vfs.lock();
        assert!(st.snap.docs.contains_key(&11) && st.snap.docs.contains_key(&10));
        assert!(st.replay.is_none());
        drop(st);
        drop(vfs);
        let _ = std::fs::remove_dir_all(cache);
    }
}
