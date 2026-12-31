// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Büro – Desktop-Client.
//!
//! Der Desktop-Client verwendet exakt dieselbe Oberfläche wie die Webseite
//! (Rust/Leptos, nach WebAssembly kompiliert) und spricht dieselbe HTTP-API an.
//! Unterschiede: Server-Adresse ist frei wählbar, Dateien werden mit dem
//! Standardprogramm des Systems geöffnet, und die Sammlungen lassen sich in
//! den Dateimanager einbinden (Windows: Sync-Ordner wie OneDrive, Linux:
//! Laufwerk über FUSE).
//!
//! Solange ein Laufwerk oder Sync-Ordner verbunden ist, muss Büro laufen:
//! „Schließen“ blendet das Fenster dann nur aus, Büro bleibt im Infobereich.
//!
//! Mehrere Server: Die Oberfläche zeigt immer einen, die Sync-Ordner aller
//! Server laufen aber gleichzeitig (Einstellungen je Server: `settings`).
//!
//! Updates kommen vom eigenen Büro-Server (`/api/desktop/update`), damit die
//! App zur Version des Servers passt. Installiert wird nur, was mit dem
//! Schlüssel aus `tauri.conf.json` (`plugins.updater.pubkey`) signiert ist.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod scan;
mod settings;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, RunEvent, State, WindowEvent};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_updater::UpdaterExt;

use settings::{FolderSetting, Settings};

struct Mounted {
    drive: buero_vfs::Drive,
    server: String,
    token: Option<String>,
}

/// Server und Sammlung (`None`: alle Sammlungen) eines Sync-Ordners bzw. Laufwerks
type Key = (u32, Option<i64>);

#[derive(Default)]
struct DriveState {
    mounted: Mutex<HashMap<Key, Mounted>>,
    /// Verhindert gleichzeitiges Ein-/Aushängen beim selben Server; ein nicht
    /// erreichbarer Server hält die anderen nicht auf
    busy: Mutex<HashMap<u32, Arc<tokio::sync::Mutex<()>>>>,
}

impl DriveState {
    fn mounted(&self) -> std::sync::MutexGuard<'_, HashMap<Key, Mounted>> {
        self.mounted.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn busy(&self, id: u32) -> tokio::sync::OwnedMutexGuard<()> {
        let m = self.busy.lock().unwrap_or_else(|e| e.into_inner()).entry(id).or_default().clone();
        m.lock_owned().await
    }

    /// Trennen; das Verwerfen wartet auf den laufenden Abgleich, daher ohne Sperre
    fn disconnect(&self, which: impl Fn(&Key) -> bool) {
        let gone: Vec<Mounted> = self.mounted().extract_if(|k, _| which(k)).map(|(_, m)| m).collect();
        drop(gone);
    }
}

#[derive(Serialize)]
struct ModeInfo {
    id: &'static str,
    /// Vorgeschlagener Ort
    default_path: String,
    /// Fehlende Systemvoraussetzung, sonst `None`
    unavailable: Option<String>,
}

#[derive(Serialize)]
struct FolderStatus {
    collection_id: i64,
    name: String,
    path: String,
    connected: bool,
    last_error: Option<String>,
}

#[derive(Serialize)]
struct DriveStatus {
    supported: bool,
    /// Fehlende Systemvoraussetzung (FUSE bzw. Windows-Version) der gewählten Art, sonst `None`
    unavailable: Option<String>,
    enabled: bool,
    mounted: bool,
    /// Gewählte bzw. eingebundene Art („sync“ / „drive“)
    mode: String,
    modes: Vec<ModeInfo>,
    mount_point: String,
    last_error: Option<String>,
    /// Sync-Ordner je Sammlung möglich (Windows); sonst Grund
    folders_unavailable: Option<String>,
    folders: Vec<FolderStatus>,
}

fn settings_path(app: &tauri::AppHandle) -> Option<PathBuf> {
    app.path().app_config_dir().ok().map(|d| d.join("laufwerk.json"))
}

fn load_settings(app: &tauri::AppHandle) -> Settings {
    settings::load(settings_path(app).as_deref())
}

fn update_settings<T>(app: &tauri::AppHandle, change: impl FnOnce(&mut Settings) -> T) -> Result<T, String> {
    settings::update(settings_path(app), change)
}

fn status(app: &tauri::AppHandle, st: &DriveState, server: &str) -> DriveStatus {
    let s = load_settings(app).find(server).cloned();
    // Noch nichts eingerichtet: Vorschläge wie für einen neuen Server
    let s = s.unwrap_or_default();
    let profile = s.profile();
    let mounted = st.mounted();
    let m = mounted.get(&(s.id, None)).filter(|_| !s.server.is_empty());
    let mode = m.map(|m| m.drive.mode()).unwrap_or_else(|| s.mode());
    let default_path = |md| buero_vfs::default_folder(&profile, md, None).display().to_string();
    let mount_point = match m {
        Some(m) => m.drive.mount_point().display().to_string(),
        None => s.mount_point().filter(|_| s.mode() == mode).unwrap_or_else(|| default_path(mode)),
    };
    DriveStatus {
        supported: buero_vfs::SUPPORTED,
        unavailable: buero_vfs::check_available(mode).err(),
        enabled: s.enabled(),
        mounted: m.is_some(),
        mode: mode.as_str().into(),
        modes: buero_vfs::modes()
            .into_iter()
            .map(|md| ModeInfo {
                id: md.as_str(),
                default_path: default_path(md),
                unavailable: buero_vfs::check_available(md).err(),
            })
            .collect(),
        mount_point,
        last_error: m.and_then(|m| m.drive.last_error()),
        folders_unavailable: buero_vfs::check_available(buero_vfs::Mode::SyncFolder).err(),
        folders: s
            .folders
            .iter()
            .map(|x| {
                let m = mounted.get(&(s.id, Some(x.collection_id)));
                FolderStatus {
                    collection_id: x.collection_id,
                    name: x.name.clone(),
                    path: x.path.clone(),
                    connected: m.is_some(),
                    last_error: m.and_then(|m| m.drive.last_error()),
                }
            })
            .collect(),
    }
}

fn cache_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_cache_dir().map_err(|e| e.to_string())?.join("laufwerk"))
}

/// Sync-Ordner bzw. Laufwerk verbinden (`collection`: nur diese Sammlung)
#[allow(clippy::too_many_arguments)]
async fn connect(
    app: &tauri::AppHandle,
    st: &DriveState,
    profile: buero_vfs::Profile,
    server: String,
    token: Option<String>,
    mode: buero_vfs::Mode,
    path: PathBuf,
    collection: Option<(i64, String)>,
) -> Result<(), String> {
    let key = (profile.id, collection.as_ref().map(|(c, _)| *c));
    st.disconnect(|k| *k == key);
    buero_vfs::set_excludes(&load_settings(app).exclude);
    let opts = buero_vfs::Options {
        profile,
        server: server.clone(),
        token: token.clone(),
        mode,
        mount_point: path,
        cache_dir: cache_dir(app)?,
        collection,
    };
    let drive = tauri::async_runtime::spawn_blocking(move || buero_vfs::mount(opts))
        .await
        .map_err(|e| e.to_string())??;
    st.mounted().insert(key, Mounted { drive, server, token });
    Ok(())
}

fn taken(path: &str) -> String {
    format!("„{path}“ überschneidet sich mit einem anderen Sync-Ordner.")
}

#[derive(Deserialize)]
struct ServerName {
    server: String,
    name: String,
}

#[derive(Serialize)]
struct KnownServer {
    server: String,
    name: String,
    /// Sync-Ordner bzw. Laufwerk eingerichtet
    configured: bool,
}

/// Bekannte Server der Oberfläche abgleichen. `active` übernimmt beim ersten
/// Mal die Einstellungen aus der Zeit mit nur einem Server. Liefert alle hier
/// bekannten Server (der Oberfläche kann nach einem Absturz einer fehlen).
#[tauri::command]
fn servers_set(app: tauri::AppHandle, servers: Vec<ServerName>, active: String) -> Result<Vec<KnownServer>, String> {
    update_settings(&app, |s| {
        // Der angezeigte zuerst (siehe `Settings::entry`)
        let (first, rest): (Vec<_>, Vec<_>) = servers.iter().partition(|x| x.server == active);
        for x in first.into_iter().chain(rest) {
            s.entry(&x.server).label = x.name.trim().to_string();
        }
        s.all()
            .map(|e| KnownServer { server: e.server.clone(), name: e.profile().name, configured: e.active() })
            .collect()
    })
}

/// Server unter neuer Adresse weiterführen. Gilt die Anmeldung auch dort, ist es
/// derselbe Server und die Sync-Ordner bleiben, wie sie sind. Sonst geschieht
/// nichts (`false`), außer mit `force`: dann sind die Ordner neu einzurichten.
#[tauri::command]
async fn server_move(
    app: tauri::AppHandle,
    st: State<'_, DriveState>,
    from: String,
    to: String,
    token: Option<String>,
    force: bool,
) -> Result<bool, String> {
    let s = load_settings(&app);
    let Some(e) = s.find(&from).cloned() else { return Ok(true) };
    if s.find(&to).is_some_and(|x| x.id != e.id) {
        return Err(format!("„{to}“ ist schon eingerichtet."));
    }
    let same = !force && {
        let client = buero_vfs::client::Client::new(&to, token);
        tauri::async_runtime::spawn_blocking(move || client.knows_session())
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("Unter „{to}“ antwortet kein Büro-Server: {e}"))?
    };
    if !same && !force && e.active() {
        return Ok(false);
    }
    let _busy = st.busy(e.id).await;
    st.disconnect(|k| k.0 == e.id);
    update_settings(&app, |s| s.relocate(&from, &to, same))?;
    Ok(true)
}

/// Server vergessen: Sync-Ordner trennen und bei Windows abmelden. Geladene
/// Dateien bleiben in den Ordnern.
#[tauri::command]
async fn server_remove(app: tauri::AppHandle, st: State<'_, DriveState>, server: String) -> Result<(), String> {
    let Some(e) = load_settings(&app).find(&server).cloned() else { return Ok(()) };
    let _busy = st.busy(e.id).await;
    st.disconnect(|k| k.0 == e.id);
    let (id, whole) = (e.id, e.mount_point.is_some());
    let folders: Vec<i64> = e.folders.iter().map(|f| f.collection_id).collect();
    tauri::async_runtime::spawn_blocking(move || {
        if whole {
            buero_vfs::forget_sync_folder(id, None)?;
        }
        folders.into_iter().try_for_each(|c| buero_vfs::forget_sync_folder(id, Some(c)))
    })
    .await
    .map_err(|e| e.to_string())??;
    update_settings(&app, |s| s.remove(&server))?;
    Ok(())
}

#[tauri::command]
fn drive_status(app: tauri::AppHandle, st: State<'_, DriveState>, server: String) -> DriveStatus {
    status(&app, &st, &server)
}

/// Einbinden und für künftige Starts merken
#[tauri::command]
async fn drive_mount(
    app: tauri::AppHandle,
    st: State<'_, DriveState>,
    server: String,
    token: Option<String>,
    mode: Option<String>,
    mount_point: Option<String>,
) -> Result<DriveStatus, String> {
    let e = update_settings(&app, |s| s.entry(&server).clone())?;
    let _busy = st.busy(e.id).await;
    let mode = mode.as_deref().and_then(buero_vfs::Mode::parse).unwrap_or_else(|| e.mode());
    let path = mount_point
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| buero_vfs::default_folder(&e.profile(), mode, None).display().to_string());
    if load_settings(&app).path_taken(&path, (e.id, None)) {
        return Err(taken(&path));
    }
    connect(&app, &st, e.profile(), server.clone(), token, mode, path.into(), None).await?;
    let actual = st.mounted().get(&(e.id, None)).map(|m| m.drive.mount_point().display().to_string());
    update_settings(&app, |s| {
        let e = s.entry(&server);
        e.enabled = true;
        e.mount_point = actual;
        e.mode = Some(mode.as_str().into());
    })?;
    Ok(status(&app, &st, &server))
}

/// Sync-Ordner für eine Sammlung einrichten (bzw. Ort ändern) und merken
#[tauri::command]
async fn folder_add(
    app: tauri::AppHandle,
    st: State<'_, DriveState>,
    server: String,
    token: Option<String>,
    collection_id: i64,
    name: String,
    path: Option<String>,
) -> Result<DriveStatus, String> {
    let e = update_settings(&app, |s| s.entry(&server).clone())?;
    let _busy = st.busy(e.id).await;
    let mode = buero_vfs::Mode::SyncFolder;
    let path = path
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| buero_vfs::default_folder(&e.profile(), mode, Some(&name)).display().to_string());
    if load_settings(&app).path_taken(&path, (e.id, Some(collection_id))) {
        return Err(taken(&path));
    }
    let coll = Some((collection_id, name.clone()));
    connect(&app, &st, e.profile(), server.clone(), token, mode, PathBuf::from(&path), coll).await?;
    update_settings(&app, |s| {
        let folders = &mut s.entry(&server).folders;
        folders.retain(|x| x.collection_id != collection_id);
        folders.push(FolderSetting { collection_id, name, path });
    })?;
    Ok(status(&app, &st, &server))
}

/// Sync-Ordner einer Sammlung trennen, bei Windows abmelden und vergessen
#[tauri::command]
async fn folder_remove(
    app: tauri::AppHandle,
    st: State<'_, DriveState>,
    server: String,
    collection_id: i64,
) -> Result<DriveStatus, String> {
    let id = load_settings(&app).find(&server).ok_or("Server nicht eingerichtet")?.id;
    let _busy = st.busy(id).await;
    st.disconnect(|k| *k == (id, Some(collection_id)));
    update_settings(&app, |s| s.entry(&server).folders.retain(|x| x.collection_id != collection_id))?;
    tauri::async_runtime::spawn_blocking(move || buero_vfs::forget_sync_folder(id, Some(collection_id)))
        .await
        .map_err(|e| e.to_string())??;
    Ok(status(&app, &st, &server))
}

/// Aushängen und nicht mehr automatisch einbinden
#[tauri::command]
async fn drive_unmount(app: tauri::AppHandle, st: State<'_, DriveState>, server: String) -> Result<DriveStatus, String> {
    let id = load_settings(&app).find(&server).ok_or("Server nicht eingerichtet")?.id;
    let _busy = st.busy(id).await;
    st.disconnect(|k| *k == (id, None));
    update_settings(&app, |s| s.entry(&server).enabled = false)?;
    Ok(status(&app, &st, &server))
}

/// Nach der Anmeldung an einem Server: dessen Sync-Ordner bzw. Laufwerk
/// verbinden, bei neuer Anmeldung neu verbinden. Abgemeldet: trennen.
#[tauri::command]
async fn drive_sync(
    app: tauri::AppHandle,
    st: State<'_, DriveState>,
    server: String,
    token: Option<String>,
    logged_in: bool,
) -> Result<DriveStatus, String> {
    let Some(id) = load_settings(&app).find(&server).map(|e| e.id) else {
        return Ok(status(&app, &st, &server));
    };
    let _busy = st.busy(id).await;
    if !logged_in {
        st.disconnect(|k| k.0 == id);
        return Ok(status(&app, &st, &server));
    }
    // Erst jetzt lesen: beim Warten kann sich etwas geändert haben
    let Some(e) = load_settings(&app).find(&server).cloned() else {
        return Ok(status(&app, &st, &server));
    };
    let current = |c: Option<i64>| {
        st.mounted().get(&(id, c)).is_some_and(|m| m.server == server && m.token == token)
    };
    // Ein Fehler hält die übrigen Ordner nicht auf
    let mut problems = Vec::new();
    let mode = e.mode();
    if e.enabled() && !current(None) && buero_vfs::check_available(mode).is_ok() {
        let path = e.mount_point().map(PathBuf::from).unwrap_or_else(|| buero_vfs::default_folder(&e.profile(), mode, None));
        if let Err(x) = connect(&app, &st, e.profile(), server.clone(), token.clone(), mode, path, None).await {
            problems.push(x);
        }
    }
    let mode = buero_vfs::Mode::SyncFolder;
    if buero_vfs::check_available(mode).is_ok() {
        for f in &e.folders {
            if current(Some(f.collection_id)) {
                continue;
            }
            let coll = Some((f.collection_id, f.name.clone()));
            let path = PathBuf::from(f.path.trim());
            if let Err(x) = connect(&app, &st, e.profile(), server.clone(), token.clone(), mode, path, coll).await {
                problems.push(format!("{}: {x}", f.name));
            }
        }
    }
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    Ok(status(&app, &st, &server))
}

/// Laufwerk bzw. Sync-Ordner (`collection_id`) im Dateimanager öffnen
#[tauri::command]
fn drive_open(app: tauri::AppHandle, st: State<'_, DriveState>, server: String, collection_id: Option<i64>) -> Result<(), String> {
    let id = load_settings(&app).find(&server).ok_or("Server nicht eingerichtet")?.id;
    let mut p = st
        .mounted()
        .get(&(id, collection_id))
        .map(|m| m.drive.mount_point().display().to_string())
        .ok_or("Nicht verbunden")?;
    // „B:“ allein wäre das aktuelle Verzeichnis auf B:
    if p.len() == 2 && p.ends_with(':') {
        p.push('\\');
    }
    app.opener().open_path(p, None::<&str>).map_err(|e| e.to_string())
}

/// Dokument mit dem passenden Programm öffnen (Excel, Word, …). Der Browser
/// kann solche Dateien nicht anzeigen und lädt sie nur still herunter.
///
/// Die Datei landet schreibgeschützt im Zwischenspeicher, je Dokument und
/// Fassung in einem eigenen Ordner: Erneutes Öffnen nimmt die vorhandene Datei
/// (auch wenn sie noch geöffnet ist), und versehentliche Änderungen gehen nicht
/// unbemerkt verloren (Speichern geht nur unter neuem Namen; zurück nach Büro
/// über „Neue Version“ oder den Sync-Ordner).
#[tauri::command]
async fn document_open(
    app: tauri::AppHandle,
    server: String,
    token: Option<String>,
    id: i64,
    version: i64,
    filename: String,
) -> Result<(), String> {
    // Je Server getrennt: dieselbe Dokumentnummer ist anderswo ein anderes Dokument
    let profile = update_settings(&app, |s| s.entry(&server).profile())?;
    let opened = app.path().app_cache_dir().map_err(|e| e.to_string())?.join("geoeffnet");
    let dir = profile.dir(&opened).join(format!("{id}-v{version}"));
    let file = dir.join(safe_file_name(&filename));
    if !file.exists() {
        let target = file.clone();
        tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
            std::fs::create_dir_all(&dir).map_err(|e| format!("Zwischenspeicher: {e}"))?;
            // Ältere Fassungen desselben Dokuments wegräumen (geöffnete bleiben liegen)
            if let Some(parent) = dir.parent() {
                let prefix = format!("{id}-v");
                for e in std::fs::read_dir(parent).into_iter().flatten().flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if name.starts_with(&prefix) && e.path() != dir {
                        let _ = remove_tree(&e.path());
                    }
                }
            }
            let client = buero_vfs::client::Client::new(&server, token);
            client.download(id, &target).map_err(|e| format!("Laden fehlgeschlagen: {e}"))?;
            let mut perm = std::fs::metadata(&target).map_err(|e| e.to_string())?.permissions();
            perm.set_readonly(true);
            let _ = std::fs::set_permissions(&target, perm);
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())??;
    }
    app.opener().open_path(file.display().to_string(), None::<&str>).map_err(|e| e.to_string())
}

/// Vom Scanner holen: über den Einzug alle eingelegten Blätter (`duplex`:
/// beidseitig, leere Rückseiten fallen weg), beim Flachbett eine Seite über
/// den Scan-Dialog von Windows. Liefert nur die Namen der Seiten; die Bilder
/// holt die Oberfläche einzeln mit `scan_page` und gibt sie mit `scan_drop` frei.
/// `on_page` nennt jede Seite schon, während der Scanner weiterläuft. `dpi` gilt
/// nur für den Einzug; eine ältere Oberfläche nennt keine.
#[tauri::command]
async fn scan_acquire(
    app: tauri::AppHandle,
    duplex: bool,
    dpi: Option<i32>,
    on_page: tauri::ipc::Channel<String>,
) -> Result<serde_json::Value, String> {
    #[cfg(windows)]
    {
        let dir = scan_dir(&app)?;
        // Mehr als 600 dpi sprengt den Speicher der Oberfläche
        let dpi = dpi.unwrap_or(scan::FEEDER_DPI).clamp(100, 600);
        let scanned = tauri::async_runtime::spawn_blocking(move || {
            scan::acquire(&dir, duplex, dpi, &|name| {
                let _ = on_page.send(name.to_string());
            })
        })
        .await
        .map_err(|e| e.to_string())??;
        serde_json::to_value(scanned).map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        let _ = (app, duplex, dpi, on_page);
        Err("Scannen mit dem Scanner ist nur unter Windows möglich.".into())
    }
}

#[cfg(windows)]
fn scan_dir(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    Ok(app.path().app_cache_dir().map_err(|e| e.to_string())?.join("scan"))
}

/// Bild einer gescannten Seite
#[cfg(windows)]
#[tauri::command]
async fn scan_page(app: tauri::AppHandle, name: String) -> Result<tauri::ipc::Response, String> {
    let file = scan::page_file(&scan_dir(&app)?, &name).ok_or("Unbekannte Seite")?;
    let data = tauri::async_runtime::spawn_blocking(move || std::fs::read(file))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("Gescanntes Bild: {e}"))?;
    Ok(tauri::ipc::Response::new(data))
}

/// Abgeholte oder nicht mehr gebrauchte Seiten löschen
#[cfg(windows)]
#[tauri::command]
async fn scan_drop(app: tauri::AppHandle, names: Vec<String>) -> Result<(), String> {
    let dir = scan_dir(&app)?;
    for f in names.iter().filter_map(|n| scan::page_file(&dir, n)) {
        let _ = std::fs::remove_file(f);
    }
    Ok(())
}

/// Dateiname ohne Zeichen, die Windows nicht erlaubt
fn safe_file_name(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    let s = s.trim().trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() {
        "Dokument".into()
    } else {
        s
    }
}

/// Ordner samt (schreibgeschützter) Dateien löschen
fn remove_tree(dir: &std::path::Path) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)?.flatten() {
        let p = e.path();
        if let Ok(m) = e.metadata() {
            let mut perm = m.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            let _ = std::fs::set_permissions(&p, perm);
        }
        let _ = std::fs::remove_file(&p);
    }
    std::fs::remove_dir(dir)
}

// ---------------------------------------------------------------------------
// Aktivität der Sync-Ordner bzw. des Laufwerks
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct FolderActivity {
    server: String,
    /// Name des Servers, wenn es mehrere gibt
    server_name: Option<String>,
    /// `None`: Sync-Ordner bzw. Laufwerk für alle Sammlungen
    collection_id: Option<i64>,
    name: String,
    path: String,
    connected: bool,
    /// Zustand und letzte Aktivitäten (nur wenn verbunden)
    state: Option<buero_vfs::SyncState>,
}

/// Alle eingerichteten Sync-Ordner (bzw. das Laufwerk) mit Zustand und letzten Aktivitäten
#[tauri::command]
fn sync_activity(app: tauri::AppHandle, st: State<'_, DriveState>) -> Vec<FolderActivity> {
    let s = load_settings(&app);
    let several = s.all().count() > 1;
    let mounted = st.mounted();
    let mut out = Vec::new();
    for e in s.all() {
        let entry = |collection_id, name: &str, path: String, m: Option<&Mounted>| FolderActivity {
            server: e.server.clone(),
            server_name: several.then(|| e.profile().name),
            collection_id,
            name: name.into(),
            path,
            connected: m.is_some(),
            state: m.and_then(|m| m.drive.activity()),
        };
        let whole = mounted.get(&(e.id, None));
        if let Some(m) = whole.filter(|m| m.drive.activity().is_some()) {
            out.push(entry(None, "Alle Sammlungen", m.drive.mount_point().display().to_string(), whole));
        } else if several && e.enabled() {
            // Ein anderer Server als der angezeigte: hier fällt auf, dass er fehlt
            out.push(entry(None, "Alle Sammlungen", e.mount_point().unwrap_or_default(), None));
        }
        for f in &e.folders {
            let m = mounted.get(&(e.id, Some(f.collection_id)));
            out.push(entry(Some(f.collection_id), &f.name, f.path.clone(), m));
        }
    }
    out
}

/// Sofort abgleichen: alles bzw. nur diesen Ordner von `server`
#[tauri::command]
fn sync_now(app: tauri::AppHandle, st: State<'_, DriveState>, server: Option<String>, collection_id: Option<i64>) {
    let only = match server {
        Some(server) => match load_settings(&app).find(&server) {
            Some(e) => Some((e.id, collection_id)),
            None => return,
        },
        None => None,
    };
    for (k, m) in st.mounted().iter() {
        if only.is_none_or(|o| o == *k) {
            m.drive.sync_now();
        }
    }
}

/// Eigene Ausschlussmuster
#[tauri::command]
fn exclude_get(app: tauri::AppHandle) -> Vec<String> {
    load_settings(&app).exclude
}

/// Ausschlussmuster speichern und gleich abgleichen
#[tauri::command]
fn exclude_set(app: tauri::AppHandle, st: State<'_, DriveState>, patterns: Vec<String>) -> Result<Vec<String>, String> {
    let exclude = update_settings(&app, |s| {
        s.exclude = patterns.iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
        s.exclude.dedup();
        s.exclude.clone()
    })?;
    buero_vfs::set_excludes(&exclude);
    sync_now(app, st, None, None);
    Ok(exclude)
}

/// Protokolldatei im Standardprogramm öffnen
#[tauri::command]
fn sync_log_open(app: tauri::AppHandle) -> Result<(), String> {
    let file = buero_vfs::log_file(&cache_dir(&app)?);
    if !file.exists() {
        return Err("Noch keine Einträge im Protokoll".into());
    }
    app.opener().open_path(file.display().to_string(), None::<&str>).map_err(|e| e.to_string())
}

/// Aktivitätsfenster zeigen (bzw. anlegen)
fn show_activity(app: &tauri::AppHandle) -> tauri::Result<()> {
    if let Some(w) = app.get_webview_window(ACTIVITY_WINDOW) {
        w.show()?;
        w.unminimize()?;
        return w.set_focus();
    }
    // Dieselbe Oberfläche wie das Hauptfenster, aber nur die Aktivitätsansicht
    tauri::WebviewWindowBuilder::new(app, ACTIVITY_WINDOW, tauri::WebviewUrl::App("index.html".into()))
        .title("Büro – Synchronisierung")
        .inner_size(560.0, 680.0)
        .min_inner_size(380.0, 360.0)
        .initialization_script("window.__BUERO_VIEW__ = 'activity';")
        .build()?;
    Ok(())
}

const ACTIVITY_WINDOW: &str = "activity";

/// Aktivitätsfenster öffnen (async: unter Windows dürfen Fenster nicht aus
/// einem synchronen Befehl heraus entstehen)
#[tauri::command]
async fn activity_open(app: tauri::AppHandle) -> Result<(), String> {
    show_activity(&app).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Updates
// ---------------------------------------------------------------------------

/// Gefundenes, noch nicht installiertes Update
#[derive(Default)]
struct UpdateState(Mutex<Option<tauri_plugin_updater::Update>>);

#[derive(Serialize)]
struct UpdateInfo {
    /// Ohne Signaturschlüssel im Build gibt es keine Updates
    available: bool,
    current: String,
    /// Neue Version, falls es eine gibt
    version: Option<String>,
}

/// Öffentlicher Schlüssel aus `plugins.updater.pubkey` (leer = Updates aus)
fn updater_pubkey(app: &tauri::AppHandle) -> Option<String> {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|u| u.get("pubkey"))
        .and_then(|k| k.as_str())
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
}

/// Beim Server nach einer neueren Version fragen
#[tauri::command]
async fn update_check(app: tauri::AppHandle, st: State<'_, UpdateState>, server: String) -> Result<UpdateInfo, String> {
    let current = app.package_info().version.to_string();
    if updater_pubkey(&app).is_none() || server.trim().is_empty() {
        return Ok(UpdateInfo { available: false, current, version: None });
    }
    let endpoint = format!(
        "{}/api/desktop/update?target={{{{target}}}}&arch={{{{arch}}}}&bundle={{{{bundle_type}}}}&version={{{{current_version}}}}",
        server.trim().trim_end_matches('/')
    );
    let url = endpoint.parse().map_err(|e| format!("Ungültige Server-Adresse: {e}"))?;
    let update = app
        .updater_builder()
        .endpoints(vec![url])
        .map_err(|e| e.to_string())?
        .build()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| format!("Suche nach Updates fehlgeschlagen: {e}"))?;
    let version = update.as_ref().map(|u| u.version.clone());
    *st.0.lock().unwrap_or_else(|e| e.into_inner()) = update;
    Ok(UpdateInfo { available: true, current, version })
}

/// Gefundenes Update herunterladen, installieren und neu starten
#[tauri::command]
async fn update_install(
    app: tauri::AppHandle,
    st: State<'_, UpdateState>,
    drive: State<'_, DriveState>,
) -> Result<(), String> {
    let update = st.0.lock().unwrap_or_else(|e| e.into_inner()).take().ok_or("Kein Update gefunden")?;
    let bytes = update.download(|_, _| {}, || {}).await.map_err(|e| format!("Download fehlgeschlagen: {e}"))?;
    // Vor dem Installieren aushängen: unter Windows beendet der Installer die App
    for id in load_settings(&app).all().map(|s| s.id).collect::<Vec<_>>() {
        let _busy = drive.busy(id).await;
        drive.disconnect(|k| k.0 == id);
    }
    update.install(bytes).map_err(|e| format!("Installation fehlgeschlagen: {e}"))?;
    app.restart()
}

// ---------------------------------------------------------------------------
// Infobereich (Tray)
// ---------------------------------------------------------------------------

/// Ist ein Laufwerk oder Sync-Ordner verbunden? Dann muss Büro weiterlaufen,
/// sonst wird nichts mehr abgeglichen und Platzhalter lassen sich nicht laden.
fn sync_active(st: &DriveState) -> bool {
    !st.mounted().is_empty()
}

/// Hauptfenster zeigen und nach vorn holen
fn show_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// Fenster zeigen (die Oberfläche ruft das, wenn sie Eingaben braucht, z. B.
/// nach einem versteckten Autostart ohne gültige Anmeldung)
#[tauri::command]
fn show_window(app: tauri::AppHandle) {
    show_main(&app);
}

// ---------------------------------------------------------------------------
// Autostart
// ---------------------------------------------------------------------------

/// Kennzeichen des Starts bei der Anmeldung (wird im Autostart-Eintrag hinterlegt)
const AUTOSTART_ARG: &str = "--autostart";

/// Startet Büro mit der Anmeldung am System?
#[tauri::command]
fn autostart_get(app: tauri::AppHandle) -> Result<bool, String> {
    app.autolaunch().is_enabled().map_err(|e| e.to_string())
}

/// Autostart ein- oder ausschalten
#[tauri::command]
fn autostart_set(app: tauri::AppHandle, enabled: bool) -> Result<bool, String> {
    let al = app.autolaunch();
    if enabled { al.enable() } else { al.disable() }.map_err(|e| format!("Autostart: {e}"))?;
    al.is_enabled().map_err(|e| e.to_string())
}

/// Beim Autostart nur im Infobereich starten, wenn es etwas abzugleichen gibt;
/// sonst (und bei jedem normalen Start) das Fenster zeigen.
fn start_hidden(app: &tauri::AppHandle) -> bool {
    let s = load_settings(app);
    // `first` auch ohne Adresse (Datei aus der Zeit mit nur einem Server)
    std::env::args().any(|a| a == AUTOSTART_ARG) && (s.first.active() || s.servers.iter().any(|x| x.active()))
}

fn setup_tray(app: &tauri::AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Büro öffnen", true, None::<&str>)?;
    let activity = MenuItem::with_id(app, "activity", "Synchronisierung …", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Beenden", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &activity, &PredefinedMenuItem::separator(app)?, &quit])?;
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("Büro")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_main(app),
            "activity" => {
                let _ = show_activity(app);
            }
            // Beim Beenden trennt RunEvent::Exit Laufwerk und Sync-Ordner
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// Vollbild von WebKit abschalten (auch der Knopf am Video): es bringt das Programm
/// zum Absturz. Ersatz: `vollbild.js`
#[cfg(target_os = "linux")]
fn disable_webkit_fullscreen(app: &tauri::AppHandle) {
    use webkit2gtk::{SettingsExt, WebViewExt};
    let Some(w) = app.get_webview_window("main") else { return };
    let _ = w.with_webview(|webview| {
        if let Some(settings) = webview.inner().settings() {
            settings.set_enable_fullscreen(false);
        }
    });
}

fn main() {
    let builder = tauri::Builder::default();
    // Muss als erstes Plugin stehen
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_main(app)));
    #[cfg(target_os = "linux")]
    let builder = builder.plugin(
        tauri::plugin::Builder::<tauri::Wry>::new("vollbild").js_init_script(include_str!("vollbild.js")).build(),
    );
    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_autostart::Builder::new().args([AUTOSTART_ARG]).build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(DriveState::default())
        .manage(UpdateState::default())
        .invoke_handler(tauri::generate_handler![
            servers_set,
            server_move,
            server_remove,
            drive_status,
            drive_mount,
            drive_unmount,
            drive_sync,
            drive_open,
            document_open,
            scan_acquire,
            #[cfg(windows)]
            scan_page,
            #[cfg(windows)]
            scan_drop,
            folder_add,
            folder_remove,
            update_check,
            update_install,
            show_window,
            autostart_get,
            autostart_set,
            sync_activity,
            sync_now,
            exclude_get,
            exclude_set,
            sync_log_open,
            activity_open
        ])
        .setup(|app| {
            #[cfg(target_os = "linux")]
            disable_webkit_fullscreen(app.handle());
            setup_tray(app.handle())?;
            // Das Fenster startet unsichtbar (tauri.conf.json), damit es beim
            // Autostart nicht kurz aufblitzt
            if !start_hidden(app.handle()) {
                show_main(app.handle());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // Schließen bei verbundenem Sync-Ordner: nur ausblenden, Büro läuft im
            // Infobereich weiter (Beenden über dessen Menü)
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" && sync_active(&window.app_handle().state::<DriveState>()) {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("Fehler beim Starten von Büro")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                // Sauber aushängen, sonst bleibt ein toter Einhängepunkt zurück
                app.state::<DriveState>().disconnect(|_| true);
            }
        });
}
