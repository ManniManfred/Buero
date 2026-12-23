// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Öffentliche Seite eines Freigabelinks (`/s/<token>`), ohne Anmeldung.
//!
//! MuseScore-Dateien (`.mscz`, `.mscx`) lassen sich hier direkt in der Noten-Ansicht
//! abspielen. Der Link kann sagen, was gespielt wird (siehe [`LinkStart`]):
//! `/s/<token>?lied=Fasan+tot&stimme=Tenor,2&andere=leise` öffnet das Lied (Titel oder
//! Dateiname, siehe [`find_song`]; alternativ `noten=<id>`), spielt nur die
//! genannten Stimmen (Name oder Nummer ab 1; die übrigen stumm bzw. leise) und beginnt
//! gleich mit der Wiedergabe, soweit der Browser das ohne Antippen erlaubt.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gloo_net::http::Request;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use shared::{ApiError, PublicDocument, PublicShare, ShareKey, ShareUnlock};
use wasm_bindgen::prelude::*;

use crate::components::diashow::{is_media, PublicDiashow, Slide};
use crate::components::notenleser::{is_score, natural_cmp};
use crate::icons::{Icon, KindIcon};
use crate::js::{notenleser_close, notenleser_open};
use crate::util::{format_date, format_size, format_ts};

#[derive(Clone, PartialEq)]
enum PState {
    Loading,
    NeedPassword,
    Error(String),
    Ready(PublicShare),
}

fn enc(s: &str) -> String {
    String::from(js_sys::encode_uri_component(s))
}

/// Prozent-Kodierung eines Parameters auflösen (`+` = Leerzeichen)
fn dec(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(x) => {
                        out.push(x);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            x => out.push(x),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Was ein Link für die Noten-Ansicht vorgibt (Parameter der Adresse)
#[derive(Clone, Debug, Default, PartialEq)]
struct LinkStart {
    /// `noten=<id>`: dieses Lied öffnen
    doc: Option<i64>,
    /// `lied=<Titel oder Dateiname>`: dieses Lied öffnen (geht `noten` vor)
    song: Option<String>,
    /// `stimme=Tenor,2` (auch mehrfach): nur diese Stimmen spielen, Name oder Nummer ab 1
    parts: Vec<String>,
    /// `andere=leise`: die übrigen Stimmen leise mitspielen statt stumm
    quiet: bool,
    /// gleich abspielen (`abspielen=0` schaltet das ab)
    play: bool,
}

impl LinkStart {
    /// Aus dem Query-Teil der Adresse (`?noten=…`); `None`, wenn er nichts zu den Noten sagt
    fn parse(search: &str) -> Option<Self> {
        let mut l = LinkStart { play: true, ..Default::default() };
        let mut any = false;
        for pair in search.trim_start_matches('?').split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            match dec(k).as_str() {
                "noten" => {
                    l.doc = v.trim().parse().ok();
                    any = true;
                }
                "lied" => {
                    l.song = Some(dec(v).trim().to_string()).filter(|x| !x.is_empty());
                    any = true;
                }
                "stimme" | "stimmen" => {
                    l.parts.extend(v.split(',').map(dec).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()));
                    any = true;
                }
                "andere" => l.quiet = matches!(dec(v).to_lowercase().as_str(), "leise" | "quiet"),
                "abspielen" => l.play = !matches!(v, "0" | "nein" | "false"),
                _ => {}
            }
        }
        any.then_some(l)
    }

    /// Query-Teil eines Links auf ein Lied mit diesen Stimmen (`None` = alle). Das Lied
    /// steht als `lied=<Titel>` darin, wenn der Titel genau dieses Lied findet (der Link
    /// funktioniert dann auch nach neuem Hochladen), sonst als `noten=<id>`.
    fn query(doc: i64, scores: &[PublicDocument], parts: Option<&[String]>, quiet: bool) -> String {
        let mut q = match scores.iter().find(|d| d.id == doc) {
            Some(d) if find_song(scores, &d.title).as_slice() == [doc] => format!("?lied={}", enc_param(&d.title)),
            _ => format!("?noten={doc}"),
        };
        if let Some(parts) = parts.filter(|p| !p.is_empty()) {
            q.push_str("&stimme=");
            q.push_str(&parts.iter().map(|p| enc_param(p)).collect::<Vec<_>>().join(","));
            if quiet {
                q.push_str("&andere=leise");
            }
        }
        q
    }
}

/// Noten-Ansicht über der Freigabeseite: offen mit diesem Start
#[derive(Clone, Debug, PartialEq)]
struct ScoreStart {
    doc: i64,
    parts: Vec<String>,
    quiet: bool,
    play: bool,
}

/// Lied in der Noten-Ansicht (wie in notenleser.rs, ohne Bearbeiten)
#[derive(Serialize)]
struct Song {
    id: i64,
    name: String,
    url: String,
    version: i64,
}

#[derive(Serialize)]
struct StartJson<'a> {
    parts: &'a [String],
    quiet: bool,
    play: bool,
}

/// Parameter für einen Link: prozentkodiert, Leerzeichen als `+` (lesbarer)
fn enc_param(s: &str) -> String {
    enc(s).replace("%20", "+")
}

/// Name zum Vergleichen: klein, nur Buchstaben und Ziffern
fn song_key(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Lieder zu einem Namen aus dem Link: Titel oder Dateiname (Endung egal, Groß-/Klein-
/// schreibung, Leer- und Satzzeichen egal) – erst genau gleich, sonst am Anfang, sonst irgendwo.
/// Liefert alle Treffer der ersten Stufe, die etwas findet (in der Reihenfolge von `scores`).
fn find_song(scores: &[PublicDocument], name: &str) -> Vec<i64> {
    let strip = |f: &str| {
        let lower = f.to_lowercase();
        match lower.rsplit_once('.') {
            Some((stem, "mscz" | "mscx")) => stem.to_string(),
            _ => lower,
        }
    };
    let key = song_key(&strip(name));
    if key.is_empty() {
        return Vec::new();
    }
    let names: Vec<(i64, [String; 2])> =
        scores.iter().map(|d| (d.id, [song_key(&d.title), song_key(&strip(&d.original_filename))])).collect();
    let tests: [&dyn Fn(&str) -> bool; 3] = [&|n| n == key, &|n| n.starts_with(&key), &|n| n.contains(&key)];
    for test in tests {
        let found: Vec<i64> = names.iter().filter(|(_, n)| n.iter().any(|n| test(n))).map(|(id, _)| *id).collect();
        if !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

/// Lied, das ein Link öffnen soll: nach Name (`lied`), sonst nach ID (`noten`), sonst
/// (nur Stimmen genannt) das erste. Findet ein Name mehrere, das erste davon.
fn link_target(l: &LinkStart, scores: &[PublicDocument]) -> Option<i64> {
    if let Some(name) = &l.song {
        if let Some(id) = find_song(scores, name).first() {
            return Some(*id);
        }
    }
    match l.doc {
        Some(id) => scores.iter().any(|d| d.id == id).then_some(id),
        None if l.song.is_some() => None,
        None => scores.first().map(|d| d.id),
    }
}

/// MuseScore-Dateien einer Freigabe, nach Titel sortiert
fn scores_of(p: &PublicShare) -> Vec<PublicDocument> {
    let mut v: Vec<PublicDocument> = p.documents.iter().filter(|d| is_score(&d.original_filename)).cloned().collect();
    v.sort_by(|a, b| natural_cmp(&a.title, &b.title));
    v
}

fn set_query(q: &str) {
    let w = window();
    let path = w.location().pathname().unwrap_or_default();
    if let Ok(h) = w.history() {
        let _ = h.replace_state_with_url(&JsValue::NULL, "", Some(&format!("{path}{q}")));
    }
}

fn session_key(token: &str) -> String {
    format!("buero.share.{token}")
}

fn session() -> Option<web_sys::Storage> {
    window().session_storage().ok().flatten()
}

async fn error_text(r: gloo_net::http::Response) -> String {
    let status = r.status();
    match r.json::<ApiError>().await {
        Ok(e) => e.error,
        Err(_) => format!("Fehler {status}"),
    }
}

#[component]
pub fn PublicPage(token: String) -> impl IntoView {
    let token = StoredValue::new(token);
    let key = RwSignal::new(
        session().and_then(|s| s.get_item(&session_key(&token.get_value())).ok().flatten()).unwrap_or_default(),
    );
    let state = RwSignal::new(PState::Loading);
    let message = RwSignal::new(None::<(String, bool)>);
    // Vorgabe aus dem Link; wird beim ersten Laden der Freigabe eingelöst
    let link = StoredValue::new(LinkStart::parse(&window().location().search().unwrap_or_default()));
    let score = RwSignal::new(None::<ScoreStart>);

    let base = move || format!("/api/public/shares/{}", enc(&token.get_value()));
    let key_q = move || {
        let k = key.get_untracked();
        if k.is_empty() { String::new() } else { format!("key={}", enc(&k)) }
    };

    let load = move || {
        spawn_local(async move {
            let q = key_q();
            let url = if q.is_empty() { base() } else { format!("{}?{q}", base()) };
            let s = match Request::get(&url).send().await {
                Ok(r) if r.ok() => match r.json::<PublicShare>().await {
                    Ok(p) => PState::Ready(p),
                    Err(e) => PState::Error(e.to_string()),
                },
                Ok(r) if r.status() == 403 => PState::NeedPassword,
                Ok(r) => PState::Error(error_text(r).await),
                Err(e) => PState::Error(format!("Server nicht erreichbar: {e}")),
            };
            if let PState::Ready(p) = &s {
                document().set_title(&format!("{} – {}", p.title, crate::branding::title()));
                if let Some(l) = link.get_value() {
                    link.set_value(None);
                    match link_target(&l, &scores_of(p)) {
                        Some(doc) => score.set(Some(ScoreStart { doc, parts: l.parts, quiet: l.quiet, play: l.play })),
                        None => message.set(Some((
                            match &l.song {
                                Some(name) => format!("Das Lied „{name}“ gibt es in dieser Freigabe nicht."),
                                None => "Die Noten aus dem Link gibt es in dieser Freigabe nicht.".into(),
                            },
                            true,
                        ))),
                    }
                }
            }
            state.set(s);
        });
    };
    load();

    view! {
        <div class="public">
            <header class="public-head">
                <span class="brand-name"><crate::branding::Brand /></span>
                <span class="muted small">"Freigabe"</span>
            </header>
            {move || message.get().map(|(m, err)| view! {
                <div class="notice" class:bad=err on:click=move |_| message.set(None)>{m}</div>
            })}
            {move || match state.get() {
                PState::Loading => view! { <div class="center muted">"Lade…"</div> }.into_any(),
                PState::Error(e) => view! {
                    <div class="center"><div class="card public-msg"><h2>"Nicht verfügbar"</h2><p>{e}</p></div></div>
                }.into_any(),
                PState::NeedPassword => view! { <Unlock token=token key=key on_done=Callback::new(move |_| load()) /> }.into_any(),
                PState::Ready(p) => view! {
                    <ShareView p=p token=token key_q=Callback::new(move |_| key_q()) message=message
                        reload=Callback::new(move |_| load()) score=score />
                }.into_any(),
            }}
            {move || match (score.get(), state.get_untracked()) {
                (Some(start), PState::Ready(p)) => Some(view! {
                    <PublicScore p=p start=start token=token key_q=Callback::new(move |_| key_q()) score=score message=message />
                }),
                _ => None,
            }}
        </div>
    }
}

#[component]
fn Unlock(token: StoredValue<String>, key: RwSignal<String>, on_done: Callback<()>) -> impl IntoView {
    let pw = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        spawn_local(async move {
            let url = format!("/api/public/shares/{}/unlock", enc(&token.get_value()));
            let body = ShareUnlock { password: pw.get_untracked() };
            let r = match Request::post(&url).json(&body) {
                Ok(req) => req.send().await,
                Err(e) => Err(e),
            };
            busy.set(false);
            match r {
                Ok(r) if r.ok() => {
                    if let Ok(k) = r.json::<ShareKey>().await {
                        if let Some(s) = session() {
                            let _ = s.set_item(&session_key(&token.get_value()), &k.key);
                        }
                        key.set(k.key);
                        on_done.run(());
                    }
                }
                Ok(r) => error.set(Some(error_text(r).await)),
                Err(e) => error.set(Some(e.to_string())),
            }
        });
    };
    view! {
        <div class="center">
            <form class="card login" on:submit=submit>
                <h2><Icon name="lock" />" Passwortgeschützt"</h2>
                <p class="muted small">"Bitte das Passwort eingeben, das du zusammen mit dem Link bekommen hast."</p>
                <input type="password" placeholder="Passwort" autofocus
                    prop:value=move || pw.get()
                    on:input=move |ev| pw.set(event_target_value(&ev)) />
                {move || error.get().map(|e| view! { <div class="notice bad">{e}</div> })}
                <button class="primary" type="submit" disabled=move || busy.get()>"Öffnen"</button>
            </form>
        </div>
    }
}

#[component]
fn ShareView(
    p: PublicShare,
    token: StoredValue<String>,
    key_q: Callback<(), String>,
    message: RwSignal<Option<(String, bool)>>,
    reload: Callback<()>,
    score: RwSignal<Option<ScoreStart>>,
) -> impl IntoView {
    // endpoint: "file" oder "thumbnail"
    let file_url = move |id: i64, endpoint: &str, extra: &str| {
        let mut q: Vec<String> = Vec::new();
        let k = key_q.run(());
        if !k.is_empty() {
            q.push(k);
        }
        if !extra.is_empty() {
            q.push(extra.to_string());
        }
        let qs = if q.is_empty() { String::new() } else { format!("?{}", q.join("&")) };
        format!("/api/public/shares/{}/documents/{id}/{endpoint}{qs}", enc(&token.get_value()))
    };

    let single = (!p.is_collection).then(|| p.documents.first().cloned()).flatten();
    // Bilder und Videos der Freigabe für die Diashow (in der Reihenfolge der Liste)
    let media: Vec<i64> = p.documents.iter().filter(|d| is_media(&d.kind)).map(|d| d.id).collect();
    let slides = StoredValue::new(
        p.documents.iter().filter(|d| is_media(&d.kind)).map(|d| Slide {
            id: d.id,
            title: d.title.clone(),
            kind: d.kind.clone(),
            url: file_url(d.id, "file", ""),
            thumb: if d.has_thumbnail { file_url(d.id, "thumbnail", "") } else { String::new() },
        }).collect::<Vec<_>>(),
    );
    let dia = RwSignal::new(None::<usize>);
    let media_count = media.len();
    let upload_input = NodeRef::<leptos::html::Input>::new();
    let uploading = RwSignal::new(false);

    let do_upload = move |_| {
        let Some(input) = upload_input.get() else { return };
        let Some(files) = input.files() else { return };
        if files.length() == 0 {
            return;
        }
        let form = web_sys::FormData::new().unwrap();
        for i in 0..files.length() {
            if let Some(f) = files.get(i) {
                let _ = form.append_with_blob_and_filename("file", &f, &f.name());
            }
        }
        input.set_value("");
        uploading.set(true);
        spawn_local(async move {
            let k = key_q.run(());
            let url = format!(
                "/api/public/shares/{}/upload{}",
                enc(&token.get_value()),
                if k.is_empty() { String::new() } else { format!("?{k}") }
            );
            let r = match Request::post(&url).body(form) {
                Ok(req) => req.send().await,
                Err(e) => Err(e),
            };
            uploading.set(false);
            match r {
                Ok(r) if r.ok() => {
                    let v: serde_json::Value = r.json().await.unwrap_or_default();
                    let stored = v.get("stored").and_then(|x| x.as_u64()).unwrap_or(0);
                    let dup = v.get("duplicates").and_then(|x| x.as_u64()).unwrap_or(0);
                    let mut m = match stored {
                        1 => "1 Datei hochgeladen.".to_string(),
                        n => format!("{n} Dateien hochgeladen."),
                    };
                    if dup > 0 {
                        m.push_str(&format!(" {dup} war(en) bereits vorhanden."));
                    }
                    message.set(Some((m, false)));
                    reload.run(());
                }
                Ok(r) => message.set(Some((error_text(r).await, true))),
                Err(e) => message.set(Some((e.to_string(), true))),
            }
        });
    };

    view! {
        <main class="public-main">
            <div class="public-title">
                <h1>
                    {if p.is_collection { view! { <Icon name="folder" /> }.into_any() } else { view! { <Icon name="file" /> }.into_any() }}
                    {p.title.clone()}
                </h1>
                {(media_count >= 2).then(|| view! {
                    <button class="primary" title="Alle Bilder und Videos als Diashow zeigen (Vollbild)"
                        on:click=move |_| dia.set(Some(0))>
                        <Icon name="play" />"Diashow"
                    </button>
                })}
                <span class="muted small">
                    {[
                        p.is_collection.then(|| format!("{} Dokument(e)", p.documents.len())),
                        p.expires_at.map(|e| format!("Link gültig bis {}", format_ts(e))),
                    ].into_iter().flatten().collect::<Vec<_>>().join(" · ")}
                </span>
            </div>

            {p.allow_upload.then(|| view! {
                <div class="card public-upload">
                    <span><Icon name="upload" />" Dateien für den Empfänger hochladen"</span>
                    <input type="file" multiple node_ref=upload_input on:change=do_upload />
                    {move || uploading.get().then(|| view! { <span class="muted small">"Lädt hoch…"</span> })}
                </div>
            })}

            {single.map(|d| {
                let url = file_url(d.id, "file", "");
                let previewable = d.kind == "pdf" || d.kind == "image" || d.mime.starts_with("text/")
                    || is_score(&d.original_filename);
                previewable.then(|| if d.kind == "image" {
                    view! { <div class="public-preview img"><img src=url alt="" /></div> }.into_any()
                } else if crate::components::pdf::is_pdf(&d.kind, &d.mime) {
                    view! {
                        <crate::components::pdf::PdfView url=url title=d.title.clone()
                            key=format!("s-{}", d.id)
                            download_url=file_url(d.id, "file", "download=1") class="public-preview pdf" />
                    }.into_any()
                } else if is_score(&d.original_filename) {
                    view! { <crate::components::notenleser::ScorePreview url=url class="public-preview" /> }.into_any()
                } else {
                    let full = RwSignal::new(false);
                    view! {
                        <div class="public-full">
                            <button title="Dokument im Vollbild zeigen" on:click=move |_| full.set(true)>
                                <Icon name="fullscreen" />"Vollbild"
                            </button>
                        </div>
                        <crate::components::vollbild::PreviewFrame title=d.title.clone() class="public-frame" full=full>
                            <iframe class="public-preview" src=url></iframe>
                        </crate::components::vollbild::PreviewFrame>
                    }.into_any()
                })
            })}

            <ul class="public-list">
                {p.documents.iter().cloned().map(|d: PublicDocument| {
                    let open = file_url(d.id, "file", "");
                    let download = file_url(d.id, "file", "download=1");
                    let thumb = d.has_thumbnail.then(|| file_url(d.id, "thumbnail", ""));
                    view! {
                        <li class="card public-item">
                            <div class="thumb">
                                {match thumb {
                                    Some(t) => view! { <img src=t alt="" loading="lazy" /> }.into_any(),
                                    None => view! { <KindIcon kind=d.kind.clone() class="kind-icon" /> }.into_any(),
                                }}
                            </div>
                            <div class="row-body">
                                <span class="title">{d.title.clone()}</span>
                                <span class="muted small ellipsis">
                                    {d.original_filename.clone()}" · "{format_size(d.size)}
                                    {d.document_date.as_deref().map(|x| format!(" · {}", format_date(x)))}
                                </span>
                            </div>
                            <div class="public-actions">
                                {is_score(&d.original_filename).then(|| {
                                    let id = d.id;
                                    view! {
                                        <button class="primary" title="Noten ansehen und abspielen"
                                            on:click=move |_| score.set(Some(ScoreStart { doc: id, parts: vec![], quiet: false, play: true }))>
                                            <Icon name="noten" />"Abspielen"
                                        </button>
                                    }
                                })}
                                {media.iter().position(|&m| m == d.id).map(|i| view! {
                                    <button class="primary" title="Im Vollbild ansehen (weiter mit Wischen)"
                                        on:click=move |_| dia.set(Some(i))>
                                        <Icon name="play" />"Ansehen"
                                    </button>
                                })}
                                <a class="button" href=open target="_blank" rel="noopener"><Icon name="external" />"Öffnen"</a>
                                <a class="button" href=download><Icon name="download" />"Herunterladen"</a>
                            </div>
                        </li>
                    }
                }).collect_view()}
            </ul>
            {(p.is_collection && p.documents.is_empty()).then(|| view! { <p class="muted center">"Diese Sammlung ist noch leer."</p> })}
            {move || dia.get().map(|i| view! {
                <PublicDiashow slides=slides.get_value() index=i on_close=Callback::new(move |_| dia.set(None)) />
            })}
        </main>
    }
}

/// Noten-Ansicht über der Freigabeseite: alle MuseScore-Dateien der Freigabe (nach Titel),
/// beginnend mit `start.doc`. Die Adresse zeigt das offene Lied (`?noten=<id>`), damit sie sich
/// als Link weitergeben lässt; der Stimmen-Dialog kopiert auf Wunsch einen Link mit Stimmen.
#[component]
fn PublicScore(
    p: PublicShare,
    start: ScoreStart,
    token: StoredValue<String>,
    key_q: Callback<(), String>,
    score: RwSignal<Option<ScoreStart>>,
    message: RwSignal<Option<(String, bool)>>,
) -> impl IntoView {
    let root = NodeRef::<leptos::html::Div>::new();
    let alive = Arc::new(AtomicBool::new(true));
    let alive_cleanup = alive.clone();
    let scores = scores_of(&p);
    let lookup = StoredValue::new(scores.clone());
    let index = scores.iter().position(|d| d.id == start.doc).unwrap_or(0);
    let base = format!("/api/public/shares/{}/documents", enc(&token.get_value()));
    let k = key_q.run(());
    let songs: Vec<Song> = scores
        .iter()
        .map(|d| Song {
            id: d.id,
            name: d.title.clone(),
            url: format!("{base}/{}/file?v={}{}", d.id, d.updated_at, if k.is_empty() { String::new() } else { format!("&{k}") }),
            version: 0,
        })
        .collect();
    let json = serde_json::to_string(&songs).unwrap_or_else(|_| "[]".into());
    let start_json = serde_json::to_string(&StartJson { parts: &start.parts, quiet: start.quiet, play: start.play })
        .unwrap_or_default();
    let sounds = if p.notenleser_sounds { "/notenleser/sounds/".to_string() } else { String::new() };
    let first = start.doc;
    if start.parts.is_empty() {
        set_query(&LinkStart::query(first, &scores, None, false));
    }

    Effect::new(move |done: Option<bool>| {
        if done == Some(true) {
            return true;
        }
        let Some(el) = root.get() else { return false };
        let alive = alive.clone();
        // Liedwechsel: Adresse auf das neue Lied (ohne Stimmen, die galten dem ersten)
        let on_change = Closure::<dyn FnMut(f64)>::new(move |id: f64| {
            let id = id as i64;
            if alive.load(Ordering::Relaxed) && id != first {
                set_query(&lookup.with_value(|s| LinkStart::query(id, s, None, false)));
            }
        });
        let on_close = Closure::<dyn FnMut()>::new(move || score.set(None));
        let on_error = Closure::<dyn FnMut(String)>::new(move |e: String| {
            message.set(Some((e, true)));
            score.set(None);
        });
        let link_for = Closure::<dyn FnMut(f64, String, bool) -> String>::new(move |id: f64, parts: String, quiet: bool| {
            let parts: Option<Vec<String>> = serde_json::from_str(&parts).ok().flatten();
            let origin = window().location().origin().unwrap_or_default();
            let q = lookup.with_value(|s| LinkStart::query(id as i64, s, parts.as_deref(), quiet));
            format!("{origin}/s/{}{q}", enc(&token.get_value()))
        });
        notenleser_open(
            &el,
            &json,
            index,
            &sounds,
            crate::util::version(),
            on_change.as_ref().unchecked_ref(),
            on_close.as_ref().unchecked_ref(),
            on_error.as_ref().unchecked_ref(),
            &JsValue::NULL,
            &start_json,
            link_for.as_ref(),
        );
        // Leben so lange wie die Ansicht; nach notenleser_close ruft sie niemand mehr
        on_change.forget();
        on_close.forget();
        on_error.forget();
        link_for.forget();
        true
    });
    on_cleanup(move || {
        alive_cleanup.store(false, Ordering::Relaxed);
        notenleser_close();
        set_query("");
    });

    view! { <div class="notenleser-layer" node_ref=root></div> }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_params() {
        assert_eq!(LinkStart::parse(""), None);
        assert_eq!(LinkStart::parse("?key=x"), None);
        let l = LinkStart::parse("?noten=12&stimme=Tenor,2&stimme=Horn%20in%20F&andere=leise").unwrap();
        assert_eq!(l.doc, Some(12));
        assert_eq!(l.parts, vec!["Tenor", "2", "Horn in F"]);
        assert!(l.quiet && l.play);
        let l = LinkStart::parse("?stimme=Bass&abspielen=0").unwrap();
        assert_eq!((l.doc, l.play, l.quiet), (None, false, false));
        assert_eq!(dec("S%C3%A4nger+1%2"), "Sänger 1%2");
        let l = LinkStart::parse("?lied=Fasan+tot&stimme=2").unwrap();
        assert_eq!(l.song.as_deref(), Some("Fasan tot"));
    }

    fn doc(id: i64, title: &str, file: &str) -> PublicDocument {
        PublicDocument {
            id,
            title: title.into(),
            original_filename: file.into(),
            kind: "other".into(),
            mime: String::new(),
            size: 0,
            document_date: None,
            updated_at: 0,
            has_thumbnail: false,
        }
    }

    #[test]
    fn songs_by_name() {
        let s = vec![
            doc(1, "Fasan tot", "Fasan tot.mscz"),
            doc(2, "Fuchs tot", "fuchs_tot.mscz"),
            doc(3, "Begrüßung", "01 Begruessung.mscx"),
            doc(4, "Fasan tot (2. Fassung)", "fasan2.mscz"),
        ];
        assert_eq!(find_song(&s, "fasan TOT"), vec![1]);
        assert_eq!(find_song(&s, "Fuchs_tot.mscz"), vec![2]);
        assert_eq!(find_song(&s, "fuchs"), vec![2]);
        assert_eq!(find_song(&s, "01 Begruessung"), vec![3]);
        assert_eq!(find_song(&s, "begrüß"), vec![3]);
        assert_eq!(find_song(&s, "Fassung"), vec![4]);
        assert_eq!(find_song(&s, "Hase"), Vec::<i64>::new());
        let l = |q: &str| link_target(&LinkStart::parse(q).unwrap(), &s);
        assert_eq!(l("?lied=Fuchs+tot"), Some(2));
        assert_eq!(l("?lied=Hase"), None);
        assert_eq!(l("?lied=Hase&noten=3"), Some(3));
        assert_eq!(l("?stimme=1"), Some(1));
    }
}
