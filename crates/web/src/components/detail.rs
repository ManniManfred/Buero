// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{Collection, DocumentDetail, DocumentSummary, DocumentUpdate, Tag, TagInput};

use crate::api::open_external;
use crate::components::colltree::{ancestors, CollectionTree, TreeState};
use crate::icons::Icon;
use crate::state::{ctx, Ctx, ShareTarget};
use crate::util::{format_size, format_ts, status_label};

/// Dateiname zum Öffnen: Titel mit der Endung der Originaldatei
fn open_file_name(s: &DocumentSummary) -> String {
    let ext = shared::extension_of(&s.original_filename);
    let title = s.title.trim();
    if title.is_empty() {
        s.original_filename.clone()
    } else if ext.is_empty() || title.to_lowercase().ends_with(&format!(".{}", ext.to_lowercase())) {
        title.to_string()
    } else {
        format!("{title}.{ext}")
    }
}

/// „Öffnen“: im Desktop-Client mit dem passenden Programm (Excel, Word, …),
/// sonst im Browser (neuer Tab)
fn open_document(c: Ctx, s: &DocumentSummary, url: &str) {
    if !crate::api::is_desktop() {
        open_external(url);
        return;
    }
    let args = serde_json::json!({
        "server": c.api.base.get_untracked(),
        "token": c.api.token.get_untracked(),
        "id": s.id,
        "version": s.version,
        "filename": open_file_name(s),
    });
    spawn_local(async move {
        if let Err(e) = crate::api::invoke::<()>("document_open", args).await {
            c.notify(e, true);
        }
    });
}

pub(crate) fn save(c: Ctx, id: i64, upd: DocumentUpdate, detail: RwSignal<Option<DocumentDetail>>) {
    spawn_local(async move {
        match c.api.send::<_, DocumentSummary>("PATCH", &format!("/api/documents/{id}"), &upd).await {
            Ok(s) => {
                detail.update(|d| {
                    if let Some(d) = d {
                        d.summary = s.clone();
                    }
                });
                c.results.update(|r| {
                    if let Some(x) = r.iter_mut().find(|x| x.id == id) {
                        let snippet = x.snippet.take();
                        *x = s;
                        x.snippet = snippet;
                    }
                });
                c.load_meta();
            }
            Err(e) => c.notify(e, true),
        }
    });
}

#[component]
pub fn DetailPanel(id: i64) -> impl IntoView {
    let c = ctx();
    let detail = RwSignal::new(None::<DocumentDetail>);
    let text = RwSignal::new(None::<String>);
    let tab = RwSignal::new("preview");

    let load = move || {
        spawn_local(async move {
            match c.api.get::<DocumentDetail>(&format!("/api/documents/{id}")).await {
                Ok(d) => {
                    if c.selected.get_untracked() == Some(id) {
                        detail.set(Some(d));
                    }
                }
                Err(e) => {
                    c.notify(e, true);
                    c.selected.set(None);
                }
            }
        });
    };
    load();
    // Von außen angestoßenes Neuladen (z. B. nach Speichern in Euro-Office)
    Effect::new(move |prev: Option<()>| {
        c.detail_refresh.track();
        if prev.is_some() {
            load();
        }
    });

    // Solange verarbeitet wird, Detail nachladen
    let handle = set_interval_with_handle(
        move || {
            let busy = detail.with_untracked(|d| {
                d.as_ref().map(|d| matches!(d.summary.extract_status.as_str(), "pending" | "processing")).unwrap_or(false)
            });
            if busy {
                load();
                text.set(None);
            }
        },
        std::time::Duration::from_secs(2),
    )
    .ok();
    on_cleanup(move || {
        if let Some(h) = handle {
            h.clear();
        }
    });

    Effect::new(move |_| {
        if tab.get() == "text" && text.with_untracked(|t| t.is_none()) {
            spawn_local(async move {
                let t = c.api.get_text(&format!("/api/documents/{id}/text")).await.unwrap_or_else(|e| e);
                text.set(Some(t));
            });
        }
    });

    // Nur bei neuer Version / Statuswechsel neu aufbauen – nicht bei jeder Änderung
    // von Titel, Tags usw. (sonst würde z. B. die Vorschau neu geladen)
    let render_key = Memo::new(move |_| {
        detail.with(|d| {
            d.as_ref().map(|d| (d.summary.id, d.summary.version, d.summary.extract_status.clone(), d.content_length))
        })
    });

    view! {
        <aside class="detail">
            {move || match render_key.get() {
                None => view! { <div class="center muted">"Lade…"</div> }.into_any(),
                Some(_) => {
                    let d = detail.get_untracked().unwrap();
                    view! { <DetailBody d=d detail=detail tab=tab text=text reload=Callback::new(move |_| load()) /> }.into_any()
                }
            }}
        </aside>
    }
}

#[component]
fn DetailBody(
    d: DocumentDetail,
    detail: RwSignal<Option<DocumentDetail>>,
    tab: RwSignal<&'static str>,
    text: RwSignal<Option<String>>,
    reload: Callback<()>,
) -> impl IntoView {
    let c = ctx();
    let s = d.summary.clone();
    let id = s.id;
    // Nur lesen: Felder gesperrt, nichts zum Ändern anbieten
    let ro = s.read_only;
    let version_input = NodeRef::<leptos::html::Input>::new();
    let file_url = c.api.file_url(&format!("/api/documents/{id}/file?v={}", s.version));
    let download_url = c.api.file_url(&format!("/api/documents/{id}/file?download=1"));
    let kind = s.kind.clone();
    let mime = s.mime.clone();
    let previewable = kind == "pdf" || kind == "image" || mime.starts_with("text/") || mime == "application/json";
    // Office-Dateien: PDF-Vorschau, die Euro-Office erzeugt
    let office_preview = shared::office_previewable(shared::extension_of(&s.original_filename));
    let office_preview_url = c.api.file_url(&format!("/api/documents/{id}/preview?v={}", s.version));

    let title = RwSignal::new(s.title.clone());
    let date = RwSignal::new(s.document_date.clone().unwrap_or_default());
    let description = RwSignal::new(d.description.clone());

    let version = s.version;
    let is_score = crate::components::notenleser::is_score(&s.original_filename);
    let is_pdf = crate::components::pdf::is_pdf(&kind, &mime);
    let pdf_title = s.title.clone();
    let preview = {
        let file_url = file_url.clone();
        let download_url = download_url.clone();
        let kind = kind.clone();
        move || -> AnyView {
            match tab.get() {
                "text" => view! {
                    <pre class="fulltext">{move || text.get().unwrap_or_else(|| "Lade…".into())}</pre>
                }.into_any(),
                _ => {
                    if kind == "image" {
                        view! { <div class="preview img"><img src=file_url.clone() alt="" /></div> }.into_any()
                    } else if kind == "email" {
                        view! { <crate::components::email::EmailView id=id /> }.into_any()
                    } else if kind == "audio" {
                        view! {
                            <div class="preview media audio">
                                <crate::icons::KindIcon kind="audio" class="media-icon" />
                                // Der Listen-Player pausiert, damit nicht zwei Stücke gleichzeitig laufen
                                <audio controls preload="metadata" src=file_url.clone()
                                    on:play=move |_| crate::player::pause()></audio>
                            </div>
                        }.into_any()
                    } else if kind == "video" {
                        view! {
                            <div class="preview media">
                                <video controls preload="metadata" src=file_url.clone()
                                    on:play=move |_| crate::player::pause()></video>
                            </div>
                        }.into_any()
                    } else if kind == "markdown" {
                        view! { <crate::components::editor::MarkdownView id=id version=version /> }.into_any()
                    } else if is_pdf {
                        view! {
                            <crate::components::pdf::PdfView url=file_url.clone() title=pdf_title.clone()
                                key=format!("doc-{id}") download_url=download_url.clone() class="preview pdf" />
                        }.into_any()
                    } else if is_score {
                        view! {
                            <crate::components::notenleser::ScorePreview url=file_url.clone() class="preview" />
                        }.into_any()
                    } else if previewable {
                        view! { <iframe class="preview" src=file_url.clone()></iframe> }.into_any()
                    } else if office_preview && c.features.get().office {
                        // Office-Dateien: als PDF (von Euro-Office erzeugt) in derselben Ansicht
                        view! {
                            <crate::components::pdf::PdfView url=office_preview_url.clone() title=pdf_title.clone()
                                key=format!("doc-{id}") download_url=download_url.clone() class="preview pdf" />
                        }.into_any()
                    } else {
                        view! {
                            <div class="preview none">
                                <p>"Keine Vorschau für diesen Dateityp."</p>
                                <button on:click=move |_| tab.set("text")>"Erkannten Text anzeigen"</button>
                            </div>
                        }.into_any()
                    }
                }
            }
        }
    };

    // Vollbild: eigene Ansicht, wo es eine gibt (Diashow, Noten, PDF), sonst die Vorschau
    let full = RwSignal::new(false);
    let frame = NodeRef::<leptos::html::Div>::new();
    let is_media = crate::components::diashow::is_media(&kind);
    let is_score = crate::components::notenleser::is_score(&s.original_filename);
    let has_preview = previewable || is_pdf || matches!(kind.as_str(), "email" | "audio" | "markdown");
    let show_full = move |_| {
        if tab.get_untracked() != "text" {
            if is_media {
                c.diashow_play.set(false);
                c.diashow.set(Some(id));
                return;
            }
            if is_score {
                c.noten.set(Some(id));
                return;
            }
            if frame.get_untracked().is_some_and(|el| crate::js::pdf_full(&el)) {
                return;
            }
            // Ohne Vorschau: der erkannte Text
            if !has_preview && !(office_preview && c.features.get_untracked().office) {
                tab.set("text");
            }
        }
        full.set(true);
    };

    let open_url = file_url.clone();
    let open_doc = s.clone();
    let ext =shared::extension_of(&s.original_filename).to_ascii_lowercase();
    let tupfer_ext = ext.clone();
    let craft_ext = ext.clone();
    let dia_btn = crate::components::diashow::is_media(&kind).then(|| view! {
        <button title="Bilder und Videos der Liste ab diesem als Diashow zeigen (Vollbild)"
            on:click=move |_| { c.diashow_play.set(true); c.diashow.set(Some(id)); }>
            <Icon name="play" />"Diashow"
        </button>
    });
    let noten_btn = crate::components::notenleser::is_score(&s.original_filename).then(|| view! {
        <button class="primary" title="In der Noten-Ansicht lesen und abspielen (Vollbild, Blättern systemweise)"
            on:click=move |_| c.noten.set(Some(id))>
            <Icon name="noten" />"Noten lesen"
        </button>
        {(!ro).then(|| view! {
            <button title="Noten ändern (Tonhöhen, Längen, Pausen, Takte, Titel); Speichern legt eine neue Version an"
                on:click=move |_| { c.noten_edit.set(true); c.noten.set(Some(id)); }>
                <Icon name="pencil" />"Bearbeiten"
            </button>
        })}
    });
    let office_btn = move || {
        (c.features.get().office && shared::office_document_type(&ext).is_some()).then(|| {
            let edit = !ro && shared::office_editable(&ext);
            view! {
                <button class="primary" title="In Euro-Office öffnen" on:click=move |_| c.office_doc.set(Some(id))>
                    <Icon name="file-pen" />{if edit { "Bearbeiten" } else { "Ansehen" }}
                </button>
            }
        })
    };
    // Craft-Editor (WordCraft, GridCraft, DeckCraft): ergänzend zu Euro-Office, ohne Document Server
    // und auch offline; mit Euro-Office (online) heißt der Knopf wie der Editor
    let craft_btn = move || {
        let app = shared::craft_app(&craft_ext)?;
        let f = c.features.get();
        (!ro && f.webapps.contains_key(app)).then(|| {
            let name = shared::craft_name(app);
            let online = crate::offline::offline().online.get();
            let label = if f.office && online { name.to_string() } else { "Bearbeiten".to_string() };
            view! {
                <button class:primary=!f.office || !online title=format!("In {name} bearbeiten") on:click=move |_| c.craft_doc.set(Some(id))>
                    <Icon name="file-pen" />{label}
                </button>
            }
        })
    };
    let tupfer_btn = move || {
        (!ro && c.features.get().tupfer && tupfer_ext == "tupfer").then(|| view! {
            <button class="primary" title="Im Tupfer Designer bearbeiten" on:click=move |_| c.tupfer_doc.set(Some(id))>
                <Icon name="file-pen" />"Bearbeiten"
            </button>
        })
    };
    let text_btn = {
        let can = !ro && crate::components::editor::editable(&s);
        move || can.then(|| view! {
            <button class="primary" title="Im Editor bearbeiten" on:click=move |_| c.text_doc.set(Some(id))>
                <Icon name="file-pen" />"Bearbeiten"
            </button>
        })
    };
    let share_name = s.title.clone();
    let status = status_label(&s.extract_status);

    view! {
        <div class="detail-head">
            <input class="title-input" readonly=ro prop:value=move || title.get()
                on:input=move |ev| title.set(event_target_value(&ev))
                on:change=move |_| save(c, id, DocumentUpdate { title: Some(title.get_untracked()), ..Default::default() }, detail) />
            <button class="icon" title="Schließen (Esc)" on:click=move |_| c.selected.set(None)><Icon name="x" /></button>
        </div>
        <div class="actions">
            {noten_btn}
            {dia_btn}
            {office_btn}
            {craft_btn}
            {tupfer_btn}
            {text_btn}
            <button on:click=move |_| open_document(c, &open_doc, &open_url)><Icon name="external" />"Öffnen"</button>
            <button on:click=move |_| open_external(&download_url)><Icon name="download" />"Herunterladen"</button>
            {(!ro).then(|| view! {
                <button title="Bearbeitete Datei als neue Version hochladen"
                    on:click=move |_| { if let Some(i) = version_input.get() { i.click(); } }><Icon name="history" />"Neue Version"</button>
            })}
            {(!ro && is_pdf && s.page_count != Some(1)).then(|| view! {
                <button title="Mehrere am Stück gescannte Schreiben in einzelne Dokumente trennen"
                    on:click=move |_| c.split_doc.set(Some(id))><Icon name="scissors" />"Trennen"</button>
            })}
            {(!ro && is_pdf && s.extract_status == "done").then(|| view! { <crate::components::searchable::SearchableButton id=id /> })}
            {
                let o = crate::offline::offline();
                o.supported.then(|| {
                    let pinned = move || o.state.with(|s| s.pinned_docs.contains(&id));
                    let stored = move || o.state.with(|s| s.docs.contains(&id));
                    view! {
                        <button class:active=pinned
                            title=move || if pinned() {
                                "Offline gespeichert – klicken, um es nicht mehr offline zu speichern"
                            } else if stored() {
                                "Offline gespeichert über eine Sammlung – klicken, um es zusätzlich einzeln zu speichern"
                            } else {
                                "In diesem Browser speichern, um es auch ohne Verbindung zu öffnen"
                            }
                            on:click=move |_| crate::offline::set_doc(c, id, !pinned())>
                            {move || view! { <Icon name=if pinned() || stored() { "check" } else { "cloud-download" } /> }}
                            {move || if pinned() || stored() { "Offline" } else { "Offline speichern" }}
                        </button>
                    }
                })
            }
            {(!ro).then(|| view! {
                <button title="Link zum Teilen erstellen" on:click=move |_| c.share_target.set(Some(ShareTarget {
                    document_id: Some(id), collection_id: None, name: share_name.clone(),
                }))><Icon name="link" />"Freigeben"</button>
            })}
            <input type="file" style="display:none" node_ref=version_input on:change=move |_| {
                let Some(i) = version_input.get() else { return };
                let Some(f) = i.files().and_then(|f| f.get(0)) else { return };
                i.set_value("");
                spawn_local(async move {
                    let form = web_sys::FormData::new().unwrap();
                    let _ = form.append_with_blob_and_filename("file", &f, &f.name());
                    match c.api.upload::<DocumentSummary>(&format!("/api/documents/{id}/versions"), form).await {
                        Ok(_) => { c.notify("Neue Version gespeichert", false); text.set(None); reload.run(()); c.reload(); }
                        Err(e) => c.notify(e, true),
                    }
                });
            } />
            {(!ro).then(|| view! {
            <button class="danger" title="Löschen" on:click=move |_| {
                let children = s.child_count;
                spawn_local(async move {
                    let mut d = crate::dialog::confirm("In den Papierkorb verschieben?", "Im Papierkorb lässt sich das Dokument wiederherstellen oder endgültig löschen.")
                        .ok("In den Papierkorb")
                        .danger();
                    if children > 0 {
                        d = d.check(format!("Auch die {children} Unterdokument(e) verschieben (sonst bleiben sie eigenständig)"), false);
                    }
                    if let Some(a) = d.ask().await {
                        let url = format!("/api/documents/{id}{}", if a.checked { "?with_children=true" } else { "" });
                        match c.api.send_empty::<()>("DELETE", &url, None).await {
                            Ok(()) => { c.notify("In den Papierkorb verschoben", false); c.selected.set(None); c.load_meta(); c.reload(); }
                            Err(e) => c.notify(e, true),
                        }
                    }
                });
            }><Icon name="trash" /></button>
            })}
        </div>
        {ro.then(|| view! { <p class="muted small read-only-note"><Icon name="eye" class="sm" />"Dieses Dokument darfst du nur lesen."</p> })}
        {(!status.is_empty()).then(|| view! {
            <div class="notice" class:bad=s.extract_status == "failed">
                {status}
                {d.extract_error.clone().map(|e| view! { <div class="small">{e}</div> })}
                {(!ro && s.extract_status == "failed").then(|| view! {
                    <button class="link" on:click=move |_| {
                        spawn_local(async move {
                            let _ = c.api.send_empty::<()>("POST", &format!("/api/documents/{id}/reprocess"), None).await;
                            reload.run(());
                        });
                    }>"Erneut versuchen"</button>
                })}
            </div>
        })}
        <crate::components::email::AttachedTo id=id />
        <div class="tabs">
            <button class:active=move || tab.get() == "preview" on:click=move |_| tab.set("preview")>"Vorschau"</button>
            <button class:active=move || tab.get() == "text" on:click=move |_| tab.set("text")>
                {format!("Text ({} Zeichen)", d.content_length)}
            </button>
            <button class="tab-full" title="Dokument im Vollbild zeigen" on:click=show_full>
                <Icon name="fullscreen" class="sm" />"Vollbild"
            </button>
        </div>
        <crate::components::vollbild::PreviewFrame title=s.title.clone() class="preview-wrap" full=full node_ref=frame>
            {preview}
        </crate::components::vollbild::PreviewFrame>

        <div class="fields" class:read-only=ro>
            <label>"Dokumentdatum"
                <input type="date" disabled=ro prop:value=move || date.get()
                    on:change=move |ev| {
                        let v = event_target_value(&ev);
                        date.set(v.clone());
                        save(c, id, DocumentUpdate { document_date: Some(v), ..Default::default() }, detail);
                    } />
            </label>
            <label>"Notiz"
                <textarea rows="3" readonly=ro prop:value=move || description.get()
                    on:input=move |ev| description.set(event_target_value(&ev))
                    on:change=move |_| save(c, id, DocumentUpdate { description: Some(description.get_untracked()), ..Default::default() }, detail)>
                </textarea>
            </label>

            {(!ro).then(|| view! { <crate::components::suggestions::DetailSuggestions id=id detail=detail /> })}

            <div class="field-label">"Sammlungen"</div>
            // `inert`: weder klickbar noch per Tastatur erreichbar
            <div inert=ro><CollectionPicker id=id detail=detail /></div>

            <div class="field-label">"Tags"</div>
            <div inert=ro>
                <TagEditor id=id detail=detail />
                <crate::components::persons::PersonEditor id=id detail=detail />
                <crate::components::farm::FarmEditor id=id detail=detail />
            </div>

            <crate::components::todos::TodoSection doc=id />

            {c.is_admin().then(|| view! { <crate::components::contracts::ContractSection doc=id title=s.title.clone() /> })}

            <crate::components::links::LinksSection id=id title=s.title.clone() />

            <div class="field-label">"Infos"</div>
            <table class="info">
                <tr><td>"Datei"</td><td class="ellipsis">{s.original_filename.clone()}</td></tr>
                <tr><td>"Typ"</td><td>{s.mime.clone()}</td></tr>
                <tr><td>"Größe"</td><td>{format_size(s.size)}</td></tr>
                {s.page_count.map(|p| view! { <tr><td>"Seiten"</td><td>{p}</td></tr> })}
                <tr><td>"Hochgeladen"</td><td>{format_ts(s.created_at)}</td></tr>
                <tr><td>"Geändert"</td><td>{format_ts(s.updated_at)}</td></tr>
            </table>

            {(d.versions.len() > 1).then(|| view! {
                <div class="field-label">"Versionen"</div>
                <ul class="versions">
                    {d.versions.iter().map(|v| {
                        let url = c.api.file_url(&format!("/api/documents/{id}/file?download=1&version={}", v.version));
                        view! {
                            <li>
                                <a href="#" on:click=move |ev| { ev.prevent_default(); open_external(&url); }>
                                    {format!("v{}", v.version)}
                                </a>
                                " · "{format_ts(v.created_at)}" · "{format_size(v.size)}
                                <span class="muted small ellipsis">" "{v.original_filename.clone()}</span>
                            </li>
                        }
                    }).collect_view()}
                </ul>
            })}

            <crate::components::history::HistorySection url=format!("/api/documents/{id}/history") />
        </div>
    }
}

/// Mehrfachzuordnung zu Sammlungen als aufklappbarer Baum mit Checkboxen
#[component]
fn CollectionPicker(id: i64, detail: RwSignal<Option<DocumentDetail>>) -> impl IntoView {
    let c = ctx();
    let tree = TreeState::new();
    let filter = tree.filter;
    let assigned = move || detail.with(|d| d.as_ref().map(|d| d.summary.collection_ids.clone()).unwrap_or_default());
    let assigned_now = move || detail.with_untracked(|d| d.as_ref().map(|d| d.summary.collection_ids.clone()).unwrap_or_default());

    // Anfangs den Weg zu den zugeordneten Sammlungen aufklappen (sobald sie geladen sind)
    Effect::new(move |done: Option<bool>| {
        if done == Some(true) {
            return true;
        }
        c.collections.with(|cs| {
            if cs.is_empty() {
                return false;
            }
            tree.expanded.set(ancestors(cs, assigned_now()));
            true
        })
    });

    let toggle = move |cid: i64, on: bool| {
        let mut ids = assigned_now();
        if on {
            if !ids.contains(&cid) {
                ids.push(cid);
            }
        } else {
            ids.retain(|x| *x != cid);
        }
        let children = detail.with_untracked(|d| d.as_ref().map(|d| d.summary.child_count).unwrap_or(0));
        spawn_local(async move {
            let Some(with_children) = crate::components::links::ask_children(children).await else { return };
            save(c, id, DocumentUpdate { collection_ids: Some(ids), with_children, ..Default::default() }, detail);
        });
    };

    view! {
        <div class="chips">
            {move || assigned().into_iter().map(|cid| view! {
                <span class="chip coll removable" title="Entfernen" on:click=move |_| toggle(cid, false)>
                    <Icon name="folder" class="sm" />{c.collection_label(cid)}<Icon name="x" class="sm" />
                </span>
            }).collect_view()}
        </div>
        <details class="picker">
            <summary>"Sammlungen zuordnen …"</summary>
            <input type="search" placeholder="Filtern oder neue Sammlung anlegen (Enter)"
                prop:value=move || filter.get()
                on:input=move |ev| filter.set(event_target_value(&ev))
                on:keydown=move |ev| {
                    if ev.key() == "Enter" {
                        ev.prevent_default();
                        let name = filter.get_untracked().trim().to_string();
                        if name.is_empty() { return; }
                        let exists = c.collections.with_untracked(|cs| cs.iter().find(|x| x.name.eq_ignore_ascii_case(&name)).map(|x| x.id));
                        if let Some(cid) = exists {
                            toggle(cid, true);
                        } else {
                            spawn_local(async move {
                                let body = shared::CollectionInput { name: Some(name), parent_id: None, color: None, ai_locked: None };
                                match c.api.send::<_, Collection>("POST", "/api/collections", &body).await {
                                    Ok(col) => { c.collections.update(|v| v.push(col.clone())); toggle(col.id, true); }
                                    Err(e) => c.notify(e, true),
                                }
                            });
                        }
                        filter.set(String::new());
                    }
                } />
            <CollectionTree state=tree checked=Signal::derive(assigned) on_pick=move |(cid, on)| toggle(cid, on) />
        </details>
    }
}

#[component]
fn TagEditor(id: i64, detail: RwSignal<Option<DocumentDetail>>) -> impl IntoView {
    let c = ctx();
    let input = RwSignal::new(String::new());
    let assigned = move || detail.with(|d| d.as_ref().map(|d| d.summary.tag_ids.clone()).unwrap_or_default());
    let assigned_now = move || detail.with_untracked(|d| d.as_ref().map(|d| d.summary.tag_ids.clone()).unwrap_or_default());
    let set_tags = move |ids: Vec<i64>| save(c, id, DocumentUpdate { tag_ids: Some(ids), ..Default::default() }, detail);

    let add = move || {
        let name = input.get_untracked().trim().trim_start_matches('#').to_string();
        if name.is_empty() {
            return;
        }
        input.set(String::new());
        spawn_local(async move {
            match c.api.send::<_, Tag>("POST", "/api/tags", &TagInput { name: Some(name), color: None }).await {
                Ok(t) => {
                    c.tags.update(|ts| if !ts.iter().any(|x| x.id == t.id) { ts.push(t.clone()) });
                    let mut ids = assigned_now();
                    if !ids.contains(&t.id) {
                        ids.push(t.id);
                    }
                    set_tags(ids);
                }
                Err(e) => c.notify(e, true),
            }
        });
    };

    view! {
        <div class="chips">
            {move || assigned().into_iter().map(|tid| {
                let name = c.tags.with(|ts| ts.iter().find(|t| t.id == tid).map(|t| t.name.clone()).unwrap_or_default());
                view! {
                    <span class="chip tag removable" title="Entfernen" on:click=move |_| {
                        let mut ids = assigned_now();
                        ids.retain(|x| *x != tid);
                        set_tags(ids);
                    }><Icon name="tag" class="sm" />{name}<Icon name="x" class="sm" /></span>
                }
            }).collect_view()}
            <input class="tag-input" list="tag-suggestions" placeholder="+ Tag"
                prop:value=move || input.get()
                on:input=move |ev| input.set(event_target_value(&ev))
                on:keydown=move |ev| if ev.key() == "Enter" || ev.key() == "," { ev.prevent_default(); add(); }
                on:change=move |_| add() />
            <datalist id="tag-suggestions">
                {move || c.tags.get().into_iter().map(|t| view! { <option value=t.name></option> }).collect_view()}
            </datalist>
        </div>
    }
}
