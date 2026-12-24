// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Editor für Text- und Markdown-Dateien als Vollbild-Ebene.
//!
//! Speichern legt eine neue Version an. Hat inzwischen jemand anderes
//! gespeichert, wird vorher gefragt (der Server lehnt mit `basis` ab).
//! Bis dahin liegen Änderungen als Entwurf im Browser (`draft`) und sind nach dem
//! Schließen des Browsers wieder da, ebenso die Cursorposition.
//! Markdown zeigt auf Wunsch daneben (oder statt des Textes) eine Vorschau;
//! die gewählte Ansicht steht in der Adresse (`ansicht=vorschau`).

use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{DocumentDetail, DocumentSummary};
use wasm_bindgen::JsCast;

use crate::draft::{self, Cursor};
use crate::icons::Icon;
use crate::state::{ctx, Ctx};

/// Lässt sich das Dokument im Text-Editor öffnen?
pub fn editable(d: &DocumentSummary) -> bool {
    const MAX: i64 = 5 * 1024 * 1024;
    let ext = shared::extension_of(&d.original_filename).to_ascii_lowercase();
    d.size <= MAX
        && (d.kind == "markdown"
            || matches!(
                ext.as_str(),
                "txt" | "text" | "log" | "csv" | "json" | "xml" | "yaml" | "yml" | "toml" | "ini" | "conf" | "cfg"
                    | "sh" | "py" | "js" | "ts" | "rs" | "css" | "sql"
            ))
}

/// Links in gerendertem Markdown extern öffnen statt in der Oberfläche
fn link_click(ev: web_sys::MouseEvent) {
    let Some(t) = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) else { return };
    if let Ok(Some(a)) = t.closest("a[href]") {
        let href = a.get_attribute("href").unwrap_or_default();
        // Sprungmarken (Fußnoten) normal behandeln
        if href.starts_with('#') {
            return;
        }
        ev.prevent_default();
        if href.starts_with("http://") || href.starts_with("https://") || href.starts_with("mailto:") {
            crate::api::open_external(&href);
        }
    }
}

fn is_markdown(d: &DocumentSummary) -> bool {
    d.kind == "markdown"
}

/// Wartezeit, bis die Cursorposition im Browser gespeichert wird
const CURSOR_DELAY: Duration = Duration::from_millis(400);
/// Wartezeit nach `SYNC_DELAY`, bis der Entwurf im Browser gespeichert wird; große Texte seltener
const DRAFT_DELAY: Duration = Duration::from_millis(100);
const DRAFT_DELAY_LARGE: Duration = Duration::from_millis(1500);
/// Tipp-Pause, nach der Vorschau und Entwurf den neuen Text bekommen
const SYNC_DELAY: Duration = Duration::from_millis(250);

type Timer = StoredValue<Option<TimeoutHandle>>;

fn stop_timer(timer: Timer) {
    if let Some(t) = timer.try_update_value(Option::take).flatten() {
        t.clear();
    }
}

/// `f` nach `delay` ausführen; ein noch laufender Aufruf wird dadurch verschoben
fn start_timer(timer: Timer, delay: Duration, f: impl FnOnce() + 'static) {
    stop_timer(timer);
    timer.set_value(set_timeout_with_handle(f, delay).ok());
}

/// Dateiinhalt als Blob (UTF-8)
fn blob(text: &str, mime: &str) -> Option<web_sys::Blob> {
    let parts = js_sys::Array::of1(&wasm_bindgen::JsValue::from_str(text));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type(&format!("{mime};charset=utf-8"));
    web_sys::Blob::new_with_str_sequence_and_options(&parts, &opts).ok()
}

async fn upload(c: Ctx, d: &DocumentSummary, text: &str, basis: Option<i64>) -> Result<DocumentSummary, String> {
    let b = blob(text, &d.mime).ok_or("Speichern nicht möglich")?;
    let form = web_sys::FormData::new().map_err(|_| "Speichern nicht möglich")?;
    form.append_with_blob_and_filename("file", &b, &d.original_filename).map_err(|_| "Speichern nicht möglich")?;
    let path = match basis {
        Some(v) => format!("/api/documents/{}/versions?basis={v}", d.id),
        None => format!("/api/documents/{}/versions", d.id),
    };
    c.api.upload(&path, form).await
}

#[component]
pub fn TextEditor(id: i64) -> impl IntoView {
    let c = ctx();
    let doc = RwSignal::new(None::<DocumentSummary>);
    let content = RwSignal::new(String::new());
    let saved = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let changed = RwSignal::new(false);
    // Markdown: leer (nur Text) | beides | vorschau
    let mode = c.text_view;
    // `content` von außen geändert (geladen, verworfen): ins Textfeld einsetzen
    let refill = RwSignal::new(0u32);
    let area = NodeRef::<leptos::html::Textarea>::new();
    // Version, auf der der Text beruht (bei einem älteren Entwurf nicht die neueste)
    let basis = RwSignal::new(0i64);
    // Hinweis auf einen wiederhergestellten Entwurf
    let restored = RwSignal::new(None::<String>);
    // Version zu `saved`
    let latest = StoredValue::new(0i64);
    let cursor = StoredValue::new(None::<Cursor>);
    let server = StoredValue::new(c.api.base.get_untracked());

    spawn_local(async move {
        let d = match c.api.get::<DocumentDetail>(&format!("/api/documents/{id}")).await {
            Ok(d) => d.summary,
            Err(e) => {
                error.set(Some(e));
                return;
            }
        };
        match c.api.get_text(&format!("/api/documents/{id}/file?v={}", d.version)).await {
            Ok(t) => {
                // Zeilenenden so lassen, wie sie sind; nur das Byte-Order-Mark weg
                let t = t.strip_prefix('\u{feff}').map(str::to_string).unwrap_or(t);
                let server = server.get_value();
                cursor.set_value(draft::load_cursor(&server, &d));
                basis.set(d.version);
                match draft::load(&server, &d) {
                    Some(e) if e.text != t => {
                        let mut hint =
                            format!("Nicht gespeicherte Änderungen vom {} wiederhergestellt.", crate::util::format_ts(e.at));
                        if e.version != d.version {
                            hint.push_str(" Das Dokument wurde inzwischen anderswo geändert; diese Fassung fehlt hier im Text.");
                        }
                        restored.set(Some(hint));
                        // Beim Speichern fragt der Server dann nach, falls es eine neuere Version gibt
                        basis.set(e.version);
                        content.set(e.text);
                    }
                    e => {
                        if e.is_some() {
                            draft::remove(&server, d.id);
                        }
                        content.set(t.clone());
                    }
                }
                saved.set(t);
                latest.set_value(d.version);
                doc.set(Some(d));
                refill.update(|n| *n += 1);
            }
            Err(e) => error.set(Some(e)),
        }
    });

    // Getippter Text wird erst nach einer kurzen Pause aus dem Textfeld übernommen (`sync`): Ihn bei
    // jedem Buchstaben zu kopieren, macht große Dateien zäh, vor allem auf dem Smartphone.
    // Bis dahin steht hier das Textfeld; es behält seinen Text auch, wenn es schon ausgeblendet ist.
    let typed = StoredValue::new_local(None::<web_sys::HtmlTextAreaElement>);
    let typing = RwSignal::new(false);
    let differs = Memo::new(move |_| content.with(|a| saved.with(|b| a != b)));
    let dirty = move || typing.get() || differs.get();
    let sync_timer = StoredValue::new(None::<TimeoutHandle>);
    let sync = move || {
        stop_timer(sync_timer);
        if let Some(a) = typed.try_update_value(Option::take).flatten() {
            content.try_set(a.value());
            typing.try_set(false);
        }
    };
    let on_typed = move |a: web_sys::HtmlTextAreaElement| {
        typed.set_value(Some(a));
        if !typing.get_untracked() {
            typing.set(true);
        }
        start_timer(sync_timer, SYNC_DELAY, sync);
    };

    // Cursorposition und Entwurf im Browser festhalten
    let cursor_timer = StoredValue::new(None::<TimeoutHandle>);
    let draft_timer = StoredValue::new(None::<TimeoutHandle>);
    let had_draft = StoredValue::new(false);
    let warned = StoredValue::new(false);
    // Steht der Cursor im Textfeld schon an seiner Stelle?
    let placed = StoredValue::new(false);
    let store_cursor = move || {
        stop_timer(cursor_timer);
        let Some(Some(d)) = doc.try_get_untracked() else { return };
        if let Some(a) = area.try_get_untracked().flatten().filter(|_| placed.get_value()) {
            let pos = |p: Result<Option<u32>, _>| p.ok().flatten().unwrap_or(0);
            let now = Cursor { start: pos(a.selection_start()), end: pos(a.selection_end()), scroll: a.scroll_top() };
            if cursor.get_value() != Some(now) {
                cursor.set_value(Some(now));
                draft::store_cursor(&server.get_value(), &d, now);
            }
        }
    };
    let remember_cursor = move || start_timer(cursor_timer, CURSOR_DELAY, store_cursor);
    let store_draft = move || {
        sync();
        stop_timer(draft_timer);
        let Some(Some(d)) = doc.try_get_untracked() else { return };
        let server = server.get_value();
        if differs.get_untracked() {
            had_draft.set_value(true);
            if !draft::store(&server, &d, basis.get_untracked(), content.get_untracked()) && !warned.get_value() {
                warned.set_value(true);
                c.notify("Der Browser kann die Änderungen nicht zwischenspeichern. Bitte rechtzeitig speichern.", true);
            }
        } else if had_draft.get_value() {
            had_draft.set_value(false);
            draft::remove(&server, d.id);
        }
    };
    let store = move || {
        store_cursor();
        store_draft();
    };
    Effect::new(move |_| {
        content.track();
        saved.track();
        if doc.with(Option::is_some) {
            if restored.with_untracked(Option::is_some) {
                had_draft.set_value(true);
            }
            let delay = if content.with_untracked(String::len) > 300_000 { DRAFT_DELAY_LARGE } else { DRAFT_DELAY };
            start_timer(draft_timer, delay, store_draft);
        }
    });
    // Fenster wird geschlossen, neu geladen oder (Smartphone) in den Hintergrund gelegt
    let on_hide = window_event_listener(leptos::ev::pagehide, move |_| store());
    let on_visibility = window_event_listener(leptos::ev::visibilitychange, move |_| store());
    on_cleanup(move || {
        on_hide.remove();
        on_visibility.remove();
        store();
        // Das Übernehmen kann noch einen Timer gestartet haben
        stop_timer(draft_timer);
        crate::js::keyboard_unfit();
    });

    // Bildschirmtastatur: der Editor endet darüber
    let overlay = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        if let Some(el) = overlay.get() {
            crate::js::keyboard_fit(&el);
        }
    });

    let loaded = Memo::new(move |_| doc.with(Option::is_some));
    Effect::new(move |_| {
        refill.track();
        let Some(a) = area.get() else { return };
        sync();
        content.with_untracked(|t| a.set_value(t));
    });
    // Textfeld neu da (geladen oder zurück aus der Vorschau): Cursor wieder an seine Stelle,
    // erst nachdem der Text eingesetzt ist
    Effect::new(move |_| {
        let Some(a) = area.get().filter(|_| loaded.get()) else { return };
        placed.set_value(false);
        request_animation_frame(move || {
            let p = cursor.try_get_value().flatten().unwrap_or_default();
            let _ = a.focus();
            let _ = a.set_selection_range(p.start, p.end);
            a.set_scroll_top(p.scroll);
            // Das Feld kann kleiner sein als zuletzt (Hinweis oben, anderes Fenster)
            crate::js::reveal_cursor(&a);
            placed.try_update_value(|p| *p = true);
        });
    });

    // Vorschau
    let preview = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        if let Some(el) = preview.get() {
            crate::js::patch_html(&el, &content.with(|t| crate::markdown::to_html(t)));
        }
    });
    let set_mode = move |m: &str| {
        // Solange das Textfeld noch da ist
        store_cursor();
        sync();
        mode.set(m.to_string());
    };

    let discard_draft = move || {
        crate::dialog::confirm_then(
            crate::dialog::confirm("Änderungen verwerfen?", "Danach steht hier wieder der gespeicherte Stand des Dokuments.")
                .ok("Verwerfen")
                .danger(),
            move || {
                sync();
                restored.set(None);
                basis.set(latest.get_value());
                content.set(saved.get_untracked());
                refill.update(|n| *n += 1);
                store_draft();
            },
        );
    };

    let save = move || {
        sync();
        if saving.get_untracked() || !differs.get_untracked() {
            return;
        }
        let Some(d) = doc.get_untracked() else { return };
        let text = content.get_untracked();
        saving.set(true);
        spawn_local(async move {
            let mut res = upload(c, &d, &text, Some(basis.get_untracked())).await;
            if matches!(&res, Err(e) if e.contains("neuere Version")) {
                let ok = crate::dialog::confirm(
                    "Inzwischen geändert",
                    "Jemand anderes hat das Dokument inzwischen gespeichert. Trotzdem deinen Stand als neueste Version \
                     speichern? Die andere Version bleibt erhalten.",
                )
                .ok("Trotzdem speichern")
                .ask_ok()
                .await;
                res = if ok { upload(c, &d, &text, None).await } else { Err(String::new()) };
            }
            saving.set(false);
            match res {
                Ok(s) => {
                    c.notify(format!("Gespeichert (Version {})", s.version), false);
                    basis.set(s.version);
                    latest.set_value(s.version);
                    restored.set(None);
                    doc.set(Some(s));
                    saved.set(text);
                    store_draft();
                    changed.set(true);
                    c.detail_refresh.update(|n| *n += 1);
                    c.reload();
                }
                Err(e) if e.is_empty() => {}
                Err(e) => c.notify(e, true),
            }
        });
    };

    let close_now = move || {
        // Geschlossen ohne Speichern: der Entwurf ist damit verworfen
        store_cursor();
        sync();
        content.set(saved.get_untracked());
        store_draft();
        c.text_doc.set(None);
        // Das nächste Dokument öffnet wieder nur mit Text
        c.text_view.set(String::new());
        if changed.get_untracked() {
            c.detail_refresh.update(|n| *n += 1);
        }
    };
    let close = move || {
        sync();
        if differs.get_untracked() {
            crate::dialog::confirm_then(
                crate::dialog::confirm("Ungespeicherte Änderungen", "Die Änderungen wurden noch nicht gespeichert. Trotzdem schließen?")
                    .ok("Schließen ohne Speichern")
                    .danger(),
                close_now,
            );
        } else {
            close_now();
        }
    };
    crate::nav::guard_back(close);

    let keydown = move |ev: web_sys::KeyboardEvent| {
        if (ev.ctrl_key() || ev.meta_key()) && ev.key().eq_ignore_ascii_case("s") {
            ev.prevent_default();
            save();
        } else if ev.key() == "Tab" && !ev.shift_key() && !ev.ctrl_key() && !ev.alt_key() {
            // Tab rückt ein, statt das Feld zu verlassen
            let Some(a) = area.get_untracked() else { return };
            ev.prevent_default();
            let indent = if doc.with_untracked(|d| d.as_ref().is_some_and(is_markdown)) { "    " } else { "\t" };
            let _ = a.set_range_text(indent);
            let pos = a.selection_end().ok().flatten().unwrap_or(0) + indent.encode_utf16().count() as u32;
            let _ = a.set_selection_range(pos, pos);
            on_typed(a);
            remember_cursor();
        } else if ev.key() == "Escape" {
            ev.prevent_default();
            close();
        }
    };

    let is_md = move || doc.with(|d| d.as_ref().is_some_and(is_markdown));
    let show_text = move || !is_md() || mode.with(|m| m != "vorschau");
    let show_preview = move || is_md() && mode.with(|m| !m.is_empty());

    view! {
        <div class="office-overlay text-editor" node_ref=overlay>
            <div class="office-bar">
                <Icon name="file-pen" />
                <span class="grow ellipsis">
                    <b>{move || doc.with(|d| d.as_ref().map(|d| d.original_filename.clone()).unwrap_or_default())}</b>
                    {move || dirty().then(|| view! { <span class="muted">" – geändert"</span> })}
                </span>
                <Show when=is_md>
                    <div class="segmented" role="group" aria-label="Ansicht">
                        <button class:active=move || mode.with(|m| m.is_empty()) on:click=move |_| set_mode("")>"Text"</button>
                        <button class:active=move || mode.with(|m| m == "beides") on:click=move |_| set_mode("beides")>"Beides"</button>
                        <button class:active=move || mode.with(|m| m == "vorschau") on:click=move |_| set_mode("vorschau")>"Vorschau"</button>
                    </div>
                </Show>
                <button on:click=move |_| save() disabled=move || saving.get() || !dirty() title="Als neue Version speichern (Strg+S)" aria-label="Speichern">
                    <Icon name="save" /><span class="bar-label">{move || if saving.get() { "Speichert …" } else { "Speichern" }}</span>
                </button>
                <button class="primary" title="Schließen" on:click=move |_| close()><Icon name="x" /><span class="bar-label">"Schließen"</span></button>
            </div>
            {move || error.get().map(|e| view! { <div class="notice bad">{e}</div> })}
            {move || restored.get().map(|t| view! {
                <div class="notice draft-notice" role="status">
                    <span class="grow">{t}</span>
                    <button on:click=move |_| discard_draft()>"Verwerfen"</button>
                    <button class="icon" title="Hinweis schließen" on:click=move |_| restored.set(None)><Icon name="x" /></button>
                </div>
            })}
            <div class="editor-body" class:split=move || show_text() && show_preview()>
                <Show when=show_text>
                    <textarea node_ref=area class="editor-text" spellcheck="true"
                        on:input=move |ev| {
                            on_typed(event_target(&ev));
                            remember_cursor();
                        }
                        on:keyup=move |_| remember_cursor()
                        on:click=move |_| remember_cursor()
                        on:select=move |_| remember_cursor()
                        on:scroll=move |_| remember_cursor()
                        on:keydown=keydown
                        disabled=move || doc.with(|d| d.is_none())></textarea>
                </Show>
                <Show when=show_preview>
                    <div class="editor-preview markdown" node_ref=preview on:click=link_click></div>
                </Show>
            </div>
        </div>
    }
}

/// Markdown-Datei gerendert (Detailansicht)
#[component]
pub fn MarkdownView(id: i64, version: i64) -> impl IntoView {
    let c = ctx();
    let html = RwSignal::new(None::<String>);
    spawn_local(async move {
        let t = c
            .api
            .get_text(&format!("/api/documents/{id}/file?v={version}"))
            .await
            .map(|t| crate::markdown::to_html(&t))
            .unwrap_or_else(|e| format!("<p>{}</p>", e.replace('<', "&lt;")));
        html.set(Some(t));
    });
    view! {
        <div class="preview markdown md-view" on:click=link_click
            inner_html=move || html.get().unwrap_or_else(|| "<p class=\"muted\">Lade…</p>".into())></div>
    }
}

/// „Neu“: Art wählen, Namen abfragen, Dokument anlegen und gleich öffnen
pub fn new_document(c: Ctx) {
    use crate::dialog::{choice, menu, prompt};
    spawn_local(async move {
        let mut choices = vec![
            choice("word", "Word-Dokument", "word"),
            choice("spreadsheet", "Excel-Tabelle", "spreadsheet"),
            choice("presentation", "PowerPoint-Präsentation", "presentation"),
            choice("text", "Textdatei", "text"),
            choice("markdown", "Markdown", "markdown"),
        ];
        if c.features.get_untracked().tupfer {
            choices.push(choice("tupfer", "Tupfer-Projekt", "tupfer"));
        }
        let Some(kind) = menu("Neues Dokument", choices).ask().await.map(|a| a.value) else { return };
        if kind == "tupfer" {
            // Der Designer legt das Dokument beim ersten Speichern selbst an (im Eingang)
            c.editor_title.set("Neues Tupfer-Projekt".into());
            c.tupfer_doc.set(Some(0));
            return;
        }
        let (heading, default) = match kind.as_str() {
            "word" => ("Neues Word-Dokument", "Neues Dokument"),
            "spreadsheet" => ("Neue Excel-Tabelle", "Neue Tabelle"),
            "presentation" => ("Neue PowerPoint-Präsentation", "Neue Präsentation"),
            "markdown" => ("Neue Markdown-Datei", "Notizen"),
            _ => ("Neue Textdatei", "Notiz"),
        };
        let coll = c.collection.get_untracked();
        let place = match coll {
            Some(id) => format!("Name – wird in der Sammlung „{}“ angelegt", c.collection_name(id)),
            None => "Name – wird im Eingang angelegt (ohne Sammlung)".to_string(),
        };
        let Some(title) = prompt(heading, place).value(default).ok("Anlegen").ask_text().await else { return };
        let body = serde_json::json!({ "kind": kind, "title": title, "collection_ids": coll.into_iter().collect::<Vec<_>>() });
        match c.api.send::<_, DocumentSummary>("POST", "/api/documents/new", &body).await {
            Ok(d) => {
                c.reload();
                c.load_meta();
                c.selected.set(Some(d.id));
                c.editor_title.set(d.title.clone());
                match kind.as_str() {
                    "text" | "markdown" => c.text_doc.set(Some(d.id)),
                    _ if c.features.get_untracked().office => c.office_doc.set(Some(d.id)),
                    // Ohne Euro-Office: im passenden Craft-Editor (WordCraft, GridCraft, DeckCraft)
                    _ if shared::craft_app(shared::extension_of(&d.original_filename))
                        .is_some_and(|app| c.features.get_untracked().webapps.contains_key(app)) =>
                    {
                        c.craft_doc.set(Some(d.id))
                    }
                    _ => c.notify(format!("„{}“ angelegt – zum Bearbeiten öffnen bzw. herunterladen", d.original_filename), false),
                }
            }
            Err(e) => c.notify(e, true),
        }
    });
}
