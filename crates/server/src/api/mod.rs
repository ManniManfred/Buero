// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{middleware, Json, Router};
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

use shared::Stats;

use crate::error::AppResult;
use crate::rights::Rights;
use crate::state::AppState;

mod auth;
mod bank;
mod blink;
mod branding;
pub(crate) mod backup;
mod collections;
pub mod contracts;
pub(crate) mod dashboard;
pub(crate) mod farm;
mod farm_hit;
pub use farm_hit::spawn as farm_hit_spawn;
pub use desktop::server_version;
mod farm_info;
pub(crate) use farm_info::Cache as FarmInfoCache;
mod farm_io;
mod history;
pub(crate) mod links;
mod mail;
mod mcp;
mod desktop;
pub(crate) mod documents;
pub(crate) mod office;
mod onedrive;
mod persons;
mod projects;
mod push;
mod shares;
mod shelly;
mod searchable;
mod split;
mod suggestions;
mod sync;
mod tags;
mod todo_import;
mod todo_photo;
mod todos;
pub use todos::spawn as todos_spawn;
pub(crate) mod trash;
mod uploads;
mod users;
mod work_keys;
mod work_times;

pub fn router(state: AppState) -> Router {
    // Nur für Verwalter: Einstellungen, Zugänge, Sicherung und Wartung
    let admin = Router::new()
        .route("/api/users", get(users::list).post(users::create))
        .route("/api/users/{id}", axum::routing::patch(users::update).delete(users::delete))
        .route("/api/mail/accounts", get(mail::list).post(mail::create))
        .route("/api/mail/accounts/{id}", axum::routing::patch(mail::update).delete(mail::delete))
        .route("/api/mail/accounts/{id}/folders", post(mail::folders))
        .route("/api/mail/accounts/{id}/run", post(mail::run))
        .route("/api/mail/accounts/{id}/cancel", post(mail::cancel))
        .route("/api/mail/in-collection/{id}", get(mail::count_in))
        .route("/api/mail/move", post(mail::move_mails))
        .route("/api/farm/enabled", axum::routing::put(farm::set_enabled))
        .route("/api/farm/hit", get(farm_hit::get_settings).put(farm_hit::put_settings))
        .route("/api/farm/hit/fetch", post(farm_hit::fetch))
        .route("/api/farm/weather/place", axum::routing::put(farm_info::put_place))
        .route("/api/farm/places", get(farm_info::places))
        .route("/api/farm/news/feeds", axum::routing::put(farm_info::put_feeds))
        .route("/api/webapps", get(crate::webapps::list))
        .route("/api/webapps/check", post(crate::webapps::check_now))
        .route("/api/history", get(history::all))
        .route("/api/admin/reindex", post(reindex))
        .route("/api/admin/reprocess-failed", post(reprocess_failed))
        .route("/api/admin/check-suggestions", post(suggestions::check))
        .route("/api/admin/scan-suggestions", post(suggestions::scan))
        .route("/api/admin/split-scan", get(split::scan).post(split::start_scan).delete(split::stop_scan))
        .route("/api/admin/backup", get(backup::backup))
        .route("/api/admin/restore", post(backup::restore).layer(DefaultBodyLimit::disable()))
        .route("/api/admin/backup-link", post(auth::backup_link))
        .route("/api/onedrive", get(onedrive::status).patch(onedrive::update))
        .route("/api/onedrive/connection", post(onedrive::connect).delete(onedrive::disconnect))
        .route("/api/onedrive/backups", get(onedrive::backups).post(onedrive::backup))
        .route("/api/onedrive/backups/{name}/restore", post(onedrive::restore))
        .route("/api/blink", get(blink::status).patch(blink::update))
        .route("/api/blink/key", post(blink::create_key).delete(blink::delete_key))
        .route("/api/blink/helper-key", post(blink::create_helper_key).delete(blink::delete_helper_key))
        .route("/api/blink/record", post(blink::record))
        .route("/api/bank", get(bank::overview))
        .route("/api/bank/settings", axum::routing::put(bank::put_settings))
        .route("/api/bank/banks", get(bank::banks))
        .route("/api/bank/transactions", get(bank::transactions))
        .route("/api/bank/connections", post(bank::create))
        .route("/api/bank/connections/{id}", axum::routing::patch(bank::update).delete(bank::delete))
        .route("/api/bank/connections/{id}/run", post(bank::run))
        .route("/api/bank/connections/{id}/tan", post(bank::tan))
        .route("/api/bank/connections/{id}/cancel", post(bank::cancel))
        .route("/api/bank/transactions/{id}/contract", post(contracts::assign_booking))
        .route("/api/shelly", get(shelly::status).patch(shelly::update))
        .route("/api/shelly/connection", axum::routing::put(shelly::connect).delete(shelly::disconnect))
        .route("/api/shelly/fetch", post(shelly::fetch))
        .route("/api/shelly/stats", get(shelly::stats))
        .route("/api/shelly/meters/{id}", axum::routing::patch(shelly::update_meter).delete(shelly::delete_meter))
        .route("/api/contracts", get(contracts::list).post(contracts::create))
        .route("/api/contracts/{id}", axum::routing::put(contracts::update).delete(contracts::delete))
        .route("/api/contracts/{id}/history", get(history::contract))
        .route("/api/contracts/{id}/rules/{rule}", axum::routing::delete(contracts::delete_rule))
        .route("/api/contracts/{id}/documents", post(contracts::add_documents))
        .route("/api/contracts/{id}/documents/{doc}", axum::routing::put(contracts::add_document).delete(contracts::remove_document))
        .route("/api/persons", post(persons::create))
        .route("/api/person-fields", get(persons::fields).post(persons::create_field))
        .route("/api/person-fields/{id}", axum::routing::put(persons::update_field).delete(persons::delete_field))
        .route("/api/persons/{id}", axum::routing::put(persons::update).delete(persons::delete))
        .route("/api/persons/{id}/{kind}/{target}", axum::routing::put(persons::add_link).delete(persons::remove_link))
        .route("/api/projects", post(projects::create))
        .route("/api/projects/{id}", axum::routing::put(projects::update).delete(projects::delete))
        .route("/api/mcp/tokens", get(mcp::list_tokens).post(mcp::create_token))
        .route("/api/mcp/tokens/{id}", axum::routing::patch(mcp::update_token).delete(mcp::delete_token))
        .route("/api/mcp/tokens/{id}/collections", axum::routing::put(mcp::set_token_collections))
        .route("/api/branding", axum::routing::put(branding::set))
        .route(
            "/api/branding/logo",
            post(branding::set_logo).delete(branding::delete_logo).layer(DefaultBodyLimit::max(branding::MAX_LOGO + 1024)),
        )
        .route_layer(middleware::from_fn(crate::auth::require_admin));

    let protected = Router::new()
        .route("/api/documents", get(documents::list).post(documents::upload))
        .route("/api/documents/bulk", post(documents::bulk))
        .route("/api/documents/same-name", post(documents::same_name))
        .route("/api/suggestions", post(suggestions::list))
        .route("/api/documents/{id}/suggestion/reject", post(suggestions::reject))
        .route("/api/documents/new", post(documents::create_blank))
        .route(
            "/api/documents/{id}",
            get(documents::get).patch(documents::update).delete(documents::delete),
        )
        .route("/api/documents/{id}/file", get(documents::file))
        .route("/api/documents/{id}/thumbnail", get(documents::thumbnail))
        .route("/api/documents/{id}/preview", get(documents::preview))
        .route("/api/documents/{id}/pages/{page}/thumbnail", get(split::page))
        .route("/api/documents/{id}/split", get(split::suggest).post(split::split))
        .route("/api/scan/page", post(split::read_page).layer(DefaultBodyLimit::max(split::MAX_IMAGE)))
        .route("/api/scan/split", post(split::suggest_texts))
        .route("/api/documents/{id}/text", get(documents::text))
        .route("/api/documents/{id}/versions", post(documents::new_version))
        .route("/api/documents/{id}/searchable", get(searchable::status).post(searchable::start))
        .route("/api/trash", get(trash::list))
        .route("/api/trash/restore", post(trash::restore))
        .route("/api/trash/delete", post(trash::purge))
        .route("/api/uploads", post(uploads::create))
        .route("/api/uploads/{id}", axum::routing::put(uploads::put_chunk).delete(uploads::delete))
        .route("/api/documents/{id}/reprocess", post(documents::reprocess))
        .route("/api/documents/{id}/history", get(history::document))
        .route("/api/documents/{id}/email", get(mail::email_info))
        .route("/api/documents/{id}/links", get(links::get).post(links::add))
        .route("/api/documents/{id}/links/{target}", axum::routing::delete(links::remove))
        .route("/api/collections", get(collections::list).post(collections::create))
        .route(
            "/api/collections/{id}",
            axum::routing::patch(collections::update).delete(collections::delete),
        )
        .route("/api/sync", get(sync::list))
        .route("/api/tags", get(tags::list).post(tags::create))
        .route("/api/farm", get(farm::list).post(farm::create))
        .route("/api/farm/dashboard", get(farm::dashboard))
        .route("/api/farm/import", post(farm_io::import).layer(DefaultBodyLimit::max(farm_io::MAX_IMPORT)))
        .route("/api/farm/export/{kind}", get(farm_io::export))
        .route("/api/farm/export-link/{kind}", post(farm_io::export_link))
        .route("/api/farm/weather", get(farm_info::weather))
        .route("/api/farm/news", get(farm_info::news))
        .route("/api/farm/{id}", axum::routing::patch(farm::update).delete(farm::delete))
        .route("/api/tags/{id}", axum::routing::patch(tags::update).delete(tags::delete))
        .route("/api/persons", get(persons::list))
        .route("/api/projects", get(projects::list))
        .route("/api/work-keys", get(work_keys::list).post(work_keys::create))
        .route("/api/work-keys/{id}", axum::routing::delete(work_keys::delete))
        .route("/api/work-times", get(work_times::list).post(work_times::create))
        .route("/api/work-times/{id}", axum::routing::put(work_times::update).delete(work_times::delete))
        .route("/api/work-times/running", get(work_times::running))
        .route("/api/work-times/start", post(work_times::start))
        .route("/api/work-times/stop", post(work_times::stop))
        .route("/api/work-times/export/{user}/{month}", get(work_times::export))
        .route("/api/work-times/export-link/{user}/{month}", post(work_times::export_link))
        // Aufgaben (To-dos); /api/tasks sind die Hintergrundaufgaben des Servers
        .route("/api/todos", get(todos::list).post(todos::create))
        .route("/api/todos/{id}", axum::routing::patch(todos::update).delete(todos::delete))
        .route("/api/todos/{id}/history", get(history::todo))
        .route("/api/todos/{id}/move", post(todos::move_to))
        .route("/api/todo-import", get(todo_import::status).post(todo_import::start).delete(todo_import::cancel))
        .route("/api/todo-import/run", post(todo_import::run))
        .route("/api/todo-photo", get(todo_photo::status).post(todo_photo::read).layer(DefaultBodyLimit::max(todo_photo::MAX_IMAGE)))
        .route("/api/todo-lists", post(todos::create_list))
        .route("/api/todo-lists/{id}", axum::routing::patch(todos::update_list).delete(todos::delete_list))
        .route("/api/todo-lists/{id}/columns", post(todos::create_column))
        .route("/api/todo-columns/{id}", axum::routing::patch(todos::update_column).delete(todos::delete_column))
        .route("/api/shares", get(shares::list).post(shares::create))
        .route("/api/shares/{id}", axum::routing::delete(shares::delete))
        .route("/api/features", get(office::features))
        .route("/api/office/config/{id}", get(office::config))
        .route("/api/stats", get(stats))
        .route("/api/tasks", get(tasks))
        .route("/api/dashboard", get(dashboard::dashboard))
        .route("/api/auth/password", post(users::change_password))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/auth/logout-all", post(auth::logout_all))
        .route("/api/auth/file-key", get(auth::file_key))
        .route("/api/push", get(push::status))
        .route("/api/push/device", axum::routing::put(push::register).delete(push::unregister))
        .route("/api/push/test", post(push::test))
        .merge(admin)
        .route_layer(middleware::from_fn_with_state(state.clone(), crate::auth::require_auth));

    // KI-Zugang, geprüft über eigene Zugangsschlüssel (api_tokens)
    let mcp = Router::new()
        .route("/mcp", get(mcp::get_mcp).post(mcp::post_mcp))
        .route("/mcp/upload", post(mcp::upload_multipart))
        .route("/mcp/documents/{id}/file", get(mcp::download_file))
        .route("/mcp/documents/{id}/versions", post(mcp::upload_version_multipart))
        .route_layer(middleware::from_fn_with_state(state.clone(), mcp::name_actor));

    let public = Router::new()
        .route("/api/health", get(|| async { "ok" }))
        .route("/api/public/branding", get(branding::get))
        .route("/api/public/branding/logo", get(branding::logo))
        .route("/api/public/manifest", get(push::manifest))
        // Knöpfe in der Erinnerung an eine Aufgabe, geprüft über signierten Schlüssel
        .route("/api/public/todo-action", post(push::todo_action))
        .route("/api/public/web-files", get(web_files))
        .route("/api/public/webapp-versions", get(crate::webapps::versions))
        .route("/api/auth/status", get(auth::status))
        .route("/api/auth/login", post(auth::login))
        .route("/api/desktop", get(desktop::list))
        .route("/api/desktop/update", get(desktop::update))
        // Auslöser für Kamera-Aufnahmen (z. B. vom Handy), geprüft über eigenen Schlüssel
        .route("/api/blink/trigger", post(blink::trigger))
        // Kommen und gehen vom Handy, geprüft über eigenen Schlüssel
        .route("/api/work-trigger/{action}", post(work_keys::trigger))
        .route("/api/blink/helper/poll", post(blink::helper_poll))
        .route("/api/blink/helper/upload", post(blink::helper_upload))
        .route("/api/blink/helper/error", post(blink::helper_error))
        // Freigabelinks (Zugriff ohne Anmeldung, geprüft über Token/Passwort)
        .route("/api/public/shares/{token}", get(shares::public_get))
        .route("/api/public/shares/{token}/unlock", post(shares::public_unlock))
        .route("/api/public/shares/{token}/upload", post(shares::public_upload))
        .route("/api/public/shares/{token}/documents/{doc}/file", get(shares::public_file))
        .route("/api/public/shares/{token}/documents/{doc}/thumbnail", get(shares::public_thumbnail))
        // Euro-Office Document Server (geprüft über signierte Links / JWT)
        .route("/api/office/file/{id}", get(office::file))
        .route("/api/office/callback/{id}", post(office::callback));

    let web = &state.config.web_dir;
    let spa = tower::ServiceBuilder::new().layer(middleware::from_fn(web_cache)).service(
        ServeDir::new(web)
            .precompressed_br()
            .precompressed_gzip()
            .fallback(ServeFile::new(web.join("index.html"))),
    );

    // Tupfer Designer (WebAssembly) zum Bearbeiten von .tupfer-Projekten; spricht selbst die API an
    // (aktuelle Fassung, mitgeliefert oder nachgeladen – siehe webapps.rs)
    let tupfer = Router::new()
        .route("/tupfer", get(crate::webapps::serve_tupfer))
        .route("/tupfer/", get(crate::webapps::serve_tupfer))
        .route("/tupfer/{*rest}", get(crate::webapps::serve_tupfer))
        .layer(middleware::from_fn(tupfer_cache));
    // Craft-Editoren (WordCraft, GridCraft, DeckCraft), je Version eine eigene Adresse
    let craft = Router::new()
        .route("/webapps/{app}/{version}", get(crate::webapps::serve_craft))
        .route("/webapps/{app}/{version}/", get(crate::webapps::serve_craft))
        .route("/webapps/{app}/{version}/{*rest}", get(crate::webapps::serve_craft));
    // Klänge der Noten-Ansicht (die Ansicht selbst liegt in der Weboberfläche unter /notenleser/)
    let sounds = ServeDir::new(&state.config.notenleser_sounds_dir);

    Router::new()
        .merge(public)
        .merge(protected)
        .merge(mcp)
        .merge(tupfer)
        .merge(craft)
        .nest_service("/notenleser/sounds", sounds)
        .nest_service("/desktop", ServeDir::new(&state.config.desktop_dir))
        .fallback_service(spa)
        .layer(DefaultBodyLimit::max(state.config.max_upload_bytes + 1024 * 1024))
        .layer(CompressionLayer::new())
        .layer(middleware::from_fn_with_state(state.clone(), crate::security::security_headers))
        .layer(cors())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

/// Eintrag der Dateiliste der Weboberfläche
#[derive(serde::Serialize)]
struct WebFile {
    path: String,
    size: u64,
    mtime: u64,
    /// Nicht vorladen, erst beim ersten Öffnen speichern
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    lazy: bool,
}

/// Dateien, die der Service Worker nicht vorlädt: die Lizenzliste und die Ersatzdateien von
/// pdf.js für Browser ohne WebAssembly (dort liefe auch die Oberfläche nicht)
fn is_lazy(path: &str) -> bool {
    path == "licenses.html" || path.ends_with("_nowasm_fallback.js")
}

/// Alle Dateien der Weboberfläche (ohne vorkomprimierte `.br`/`.gz`-Fassungen): Der
/// Service Worker lädt sie vor, damit die Oberfläche samt PDF-, Noten- und Bildansicht
/// offline läuft. Größe und Änderungszeit zeigen ihm, was sich seit dem letzten Mal geändert hat.
async fn web_files(State(st): State<AppState>) -> axum::response::Response {
    use axum::response::IntoResponse;
    let root = st.config.web_dir.clone();
    let files = tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        let mut dirs = vec![root.clone()];
        while let Some(dir) = dirs.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let path = e.path();
                let Ok(meta) = e.metadata() else { continue };
                if meta.is_dir() {
                    dirs.push(path);
                    continue;
                }
                let Some(rel) = path.strip_prefix(&root).ok().and_then(|r| r.to_str()) else { continue };
                let rel = rel.replace('\\', "/");
                let hidden = rel.split('/').any(|part| part.starts_with('.'));
                if hidden || rel.ends_with(".br") || rel.ends_with(".gz") || rel == "sw.js" || rel.ends_with(".md") {
                    continue;
                }
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs());
                out.push(WebFile { lazy: is_lazy(&rel), path: rel, size: meta.len(), mtime });
            }
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out
    })
    .await
    .unwrap_or_default();
    ([(axum::http::header::CACHE_CONTROL, "no-cache")], Json(files)).into_response()
}

/// Zwischenspeichern der Dateien des Tupfer Designers (wie in dessen Nextcloud-App): Dateien mit Kennung im
/// Namen (z. B. `Avalonia.Base.m8j039sdf0.wasm`) ändern sich nie und bleiben ein Jahr im Browser. Alle übrigen
/// (`index.html`, `main.js`, `dotnet.js` mit der Liste der Dateinamen) prüft der Browser jedes Mal nach – sonst
/// könnte er nach einem Update eine alte `dotnet.js` verwenden, deren Dateien es nicht mehr gibt.
async fn tupfer_cache(req: axum::extract::Request, next: middleware::Next) -> axum::response::Response {
    use axum::http::{header, HeaderValue};
    let fingerprinted = has_fingerprint(req.uri().path());
    let mut res = next.run(req).await;
    if res.status().is_success() || res.status() == StatusCode::NOT_MODIFIED {
        let h = res.headers_mut();
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(if fingerprinted { "public, max-age=31536000, immutable" } else { "no-cache" }),
        );
        // Je nach Accept-Encoding kommt die .br-, .gz- oder unkomprimierte Fassung
        h.append(header::VARY, HeaderValue::from_static("accept-encoding"));
    }
    // Der Designer läuft als iframe in der Oberfläche, im Desktop-Client von deren eigenem Ursprung
    // (tauri://localhost …): Ohne diese Liste setzt security_headers X-Frame-Options: SAMEORIGIN, und
    // der Desktop-Client zeigt nur eine leere Fläche
    if let Ok(v) = HeaderValue::from_str(&crate::security::file_frame_ancestors()) {
        res.headers_mut().entry(header::CONTENT_SECURITY_POLICY).or_insert(v);
    }
    res
}

/// Zwischenspeichern der Weboberfläche: Dateien, deren Namen Trunk eine Prüfsumme gibt (`web-<16 hex>.js`,
/// `web-<16 hex>_bg.wasm`, `style-<16 hex>.css`), ändern sich nie und bleiben ein Jahr im Browser. Alle übrigen
/// (`index.html`, `sw.js`, die Ansichten unter `/notenleser/`, `/pdfansicht/`, `/diashow/` mit festen Namen)
/// prüft der Browser jedes Mal nach (bei unveränderter Datei nur eine kurze 304-Antwort) – sonst nimmt er nach
/// einem Update noch stunden- oder tagelang die alte Fassung aus seinem Zwischenspeicher.
async fn web_cache(req: axum::extract::Request, next: middleware::Next) -> axum::response::Response {
    use axum::http::{header, HeaderValue};
    let fingerprinted = has_trunk_hash(req.uri().path());
    let mut res = next.run(req).await;
    if res.status().is_success() || res.status() == StatusCode::NOT_MODIFIED {
        let h = res.headers_mut();
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(if fingerprinted { "public, max-age=31536000, immutable" } else { "no-cache" }),
        );
        h.append(header::VARY, HeaderValue::from_static("accept-encoding"));
    }
    res
}

/// true für Dateinamen mit Trunks Prüfsumme: `name-<16 Zeichen 0–9, a–f>` (auch mit `_bg`) vor der Endung.
fn has_trunk_hash(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or("");
    let Some((stem, ext)) = name.split_once('.') else {
        return false;
    };
    let stem = stem.strip_suffix("_bg").unwrap_or(stem);
    let Some((_, hash)) = stem.rsplit_once('-') else {
        return false;
    };
    !ext.is_empty() && hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// true für Dateinamen der Form `name.<10 Zeichen a–z, 0–9>.endung`, wie sie das .NET-SDK beim Veröffentlichen vergibt.
fn has_fingerprint(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or("");
    let mut parts = name.rsplit('.');
    let (Some(ext), Some(hash), Some(_)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !ext.is_empty()
        && hash.len() == 10
        && hash.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Fremde Seiten dürfen die API nicht aus dem Browser heraus aufrufen – nur der
/// Desktop-Client (Tauri), dessen Oberfläche von einem eigenen Ursprung kommt.
fn cors() -> CorsLayer {
    use axum::http::HeaderValue;
    use tower_http::cors::{AllowHeaders, AllowMethods, AllowOrigin};
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(crate::security::DESKTOP_ORIGINS.map(HeaderValue::from_static)))
        .allow_methods(AllowMethods::mirror_request())
        .allow_headers(AllowHeaders::mirror_request())
        .max_age(std::time::Duration::from_secs(3600))
}

async fn stats(State(st): State<AppState>, rights: Rights) -> AppResult<Json<Stats>> {
    let docs = rights.docs();
    let (documents, total_size, pending, failed): (i64, i64, i64, i64) = sqlx::query_as(&format!(
        "SELECT COUNT(*), IFNULL(SUM(size), 0), \
         IFNULL(SUM(extract_status IN ('pending','processing')), 0), \
         IFNULL(SUM(extract_status = 'failed'), 0) FROM {docs}"
    ))
    .fetch_one(&st.pool)
    .await?;
    let unfiled: i64 = sqlx::query_scalar(&format!(
        "SELECT COUNT(*) FROM {docs} d WHERE NOT EXISTS (SELECT 1 FROM document_collections dc WHERE dc.document_id = d.id)"
    ))
    .fetch_one(&st.pool)
    .await?;
    let trash: Vec<i64> = sqlx::query_scalar("SELECT id FROM documents WHERE deleted_at IS NOT NULL").fetch_all(&st.pool).await?;
    let trash = rights.deletable(&st.pool, &trash).await?.len() as i64;
    Ok(Json(Stats { documents, total_size, pending, failed, unfiled, trash }))
}

async fn tasks(State(st): State<AppState>, rights: Rights) -> AppResult<Json<shared::BackgroundTasks>> {
    let queued: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {} WHERE extract_status = 'pending'", rights.docs()))
        .fetch_one(&st.pool)
        .await?;
    let mut tasks = crate::tasks::list();
    if !rights.is_full() {
        // Titel und Schritte fremder Dokumente (und von Postfächern usw.) nicht verraten
        let ids: Vec<i64> = tasks.iter().filter_map(|t| t.document_id).collect();
        let seen = rights.visible(&st.pool, &ids).await?;
        tasks.retain(|t| t.document_id.is_some_and(|d| seen.contains(&d)));
    }
    Ok(Json(shared::BackgroundTasks { tasks, queued, now: crate::util::now() }))
}

async fn reindex(State(st): State<AppState>) -> AppResult<Json<serde_json::Value>> {
    let n = st.reindex_all().await?;
    Ok(Json(serde_json::json!({ "indexed": n })))
}

async fn reprocess_failed(State(st): State<AppState>) -> AppResult<StatusCode> {
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM active_documents WHERE extract_status = 'failed'")
        .fetch_all(&st.pool)
        .await?;
    for id in ids {
        sqlx::query("UPDATE documents SET extract_status = 'pending' WHERE id = ?").bind(id).execute(&st.pool).await?;
        let _ = st.jobs.send(id);
    }
    Ok(StatusCode::ACCEPTED)
}

#[cfg(test)]
mod tests {
    use super::{has_fingerprint, has_trunk_hash};

    #[test]
    fn web_trunk_hash() {
        assert!(has_trunk_hash("/web-1a2b3c4d5e6f7a8b.js"));
        assert!(has_trunk_hash("/web-1a2b3c4d5e6f7a8b_bg.wasm"));
        assert!(has_trunk_hash("/style-0123456789abcdef.css"));
        assert!(!has_trunk_hash("/index.html"));
        assert!(!has_trunk_hash("/sw.js"));
        assert!(!has_trunk_hash("/notenleser/core/scoreEngraver.js"));
        assert!(!has_trunk_hash("/notenleser/fonts/Edwin-Roman.otf"));
        assert!(!has_trunk_hash("/pdfansicht/pdf.worker.min.mjs"));
        assert!(!has_trunk_hash("/s/abc"));
    }

    #[test]
    fn tupfer_fingerprint() {
        assert!(has_fingerprint("/_framework/Avalonia.Base.m8j039sdf0.wasm"));
        assert!(has_fingerprint("/_framework/dotnet.native.hsmcc7vrlm.js"));
        assert!(has_fingerprint("/_framework/icudt_EFIGS.tptq2av103.dat"));
        assert!(!has_fingerprint("/_framework/dotnet.js"));
        assert!(!has_fingerprint("/index.html"));
        assert!(!has_fingerprint("/main.js"));
        assert!(!has_fingerprint("/examples/tic-tac-toi/tic-tac-toi.tupfer.json"));
        assert!(!has_fingerprint("/_framework/Avalonia.Base.M8J039SDF0.wasm"));
    }

    /// Der Desktop-Client bettet den Designer von seinem eigenen Ursprung ein
    #[tokio::test]
    async fn tupfer_embeddable_from_desktop() {
        use super::{get, middleware, tupfer_cache, Router};
        use tower::ServiceExt;
        let app = Router::new().route("/index.html", get(|| async { "x" })).layer(middleware::from_fn(tupfer_cache));
        let req = axum::http::Request::get("/index.html").body(axum::body::Body::empty()).unwrap();
        let res = app.oneshot(req).await.unwrap();
        let csp = res.headers().get(axum::http::header::CONTENT_SECURITY_POLICY).unwrap().to_str().unwrap();
        assert!(csp.starts_with("frame-ancestors 'self'"));
        assert!(csp.contains("tauri://localhost") && csp.contains("http://tauri.localhost"));
    }
}
