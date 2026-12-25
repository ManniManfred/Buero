// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Reiter „Import / Export“ im Bereich „Betrieb“: Schläge und Tiere aus
//! CSV- oder Excel-Dateien anderer Programme übernehmen (erst Vorschau, dann
//! Übernahme) und als CSV herunterladen.

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{FarmImport, FarmImportRow, HitFetch, HitSettings, HitSettingsInput, FARM_ANIMAL, FARM_FIELD};

use crate::api::is_desktop;
use crate::icons::Icon;
use crate::state::{ctx, Ctx};

/// Höchstens so viele Zeilen der Vorschau auf einmal
const PREVIEW_LIMIT: usize = 300;

fn download(c: Ctx, kind: &'static str) {
    spawn_local(async move {
        match c.api.signed_link(&format!("/api/farm/export-link/{kind}")).await {
            Ok(url) if is_desktop() => crate::api::open_external(&url),
            Ok(url) => {
                let _ = window().location().assign(&url);
            }
            Err(e) => c.notify(e, true),
        }
    });
}

fn action_label(r: &FarmImportRow) -> (&'static str, &'static str) {
    match r.action.as_str() {
        "new" => ("neu", "farm-new"),
        "update" => ("ändern", "farm-update"),
        "same" => ("unverändert", "farm-same"),
        _ => ("Fehler", "farm-error"),
    }
}

#[component]
pub fn FarmExchange() -> impl IntoView {
    let c = ctx();
    let input = NodeRef::<leptos::html::Input>::new();
    let file_name = RwSignal::new(String::new());
    let kind = RwSignal::new(String::new());
    let preview = RwSignal::new(None::<FarmImport>);
    let busy = RwSignal::new(false);
    let show = RwSignal::new("changes");
    // Woher die Vorschau stammt: "file" oder "hit"
    let source = RwSignal::new("file");
    // HI-Tier: PIN nur für diese Sitzung (wenn nicht gespeichert) und Zeitraum
    let hit_pin = RwSignal::new(String::new());
    let hit_since = RwSignal::new(String::new());

    let file = move || input.get_untracked().and_then(|i| i.files()).and_then(|f| f.get(0));
    // Antwort von Vorschau bzw. Übernahme verarbeiten
    let handle = move |res: Result<FarmImport, String>| {
        spawn_local(async move {
            match res {
                Ok(r) if r.applied => {
                    let mut parts = Vec::new();
                    if r.created > 0 {
                        parts.push(format!("{} neu", r.created));
                    }
                    if r.updated > 0 {
                        parts.push(format!("{} geändert", r.updated));
                    }
                    let what = if r.kind == FARM_FIELD { "Schläge" } else { "Tiere" };
                    c.notify(format!("{what} übernommen: {}", if parts.is_empty() { "keine Änderungen".into() } else { parts.join(", ") }), false);
                    c.load_farm().await;
                    c.reload();
                    let tab = if r.kind == FARM_FIELD { "schlaege" } else { "tiere" };
                    let _ = preview.try_set(None);
                    let _ = file_name.try_set(String::new());
                    if let Some(i) = input.get_untracked() {
                        i.set_value("");
                    }
                    let _ = hit_pin.try_set(String::new());
                    c.farm_tab.set(tab.into());
                }
                Ok(r) => {
                    // Art aus der Datei übernehmen, damit „Übernehmen“ dieselbe verwendet
                    if kind.get_untracked().is_empty() {
                        kind.set(r.kind.clone());
                    }
                    let _ = preview.try_set(Some(r));
                }
                Err(e) => {
                    let _ = preview.try_set(None);
                    c.notify(e, true);
                }
            }
            let _ = busy.try_set(false);
        });
    };
    let run = move |apply: bool| {
        let Some(f) = file() else { return };
        let k = kind.get_untracked();
        busy.set(true);
        source.set("file");
        spawn_local(async move {
            let path = format!("/api/farm/import?kind={k}&apply={}", if apply { 1 } else { 0 });
            handle(c.api.post_file::<FarmImport>(&path, &f).await);
        });
    };
    let run_hit = move |apply: bool| {
        let body = HitFetch { pin: hit_pin.get_untracked(), since: hit_since.get_untracked(), apply };
        busy.set(true);
        source.set("hit");
        if !apply {
            if let Some(i) = input.get_untracked() {
                i.set_value("");
            }
            file_name.set(String::new());
            show.set("changes");
        }
        spawn_local(async move { handle(c.api.send::<_, FarmImport>("POST", "/api/farm/hit/fetch", &body).await) });
    };
    let on_file = move |_| {
        let Some(f) = file() else { return };
        file_name.set(f.name());
        kind.set(String::new());
        show.set("changes");
        run(false);
    };
    let reset = move || {
        preview.set(None);
        hit_pin.set(String::new());
        file_name.set(String::new());
        kind.set(String::new());
        if let Some(i) = input.get_untracked() {
            i.set_value("");
        }
    };

    view! {
        <div class="dash-grid farm-exchange">
            <div class="card dash-card">
                <h3><Icon name="upload" />"Aus Datei übernehmen"</h3>
                <p class="muted small">
                    "CSV- oder Excel-Datei aus einem anderen Programm einlesen. Die Spalten werden an ihren Überschriften erkannt; "
                    "vor dem Speichern zeigt eine Vorschau, was neu angelegt und was geändert wird. "
                    "Vorhandene Tiere werden an der Ohrmarke erkannt, Schläge am Namen. Leere Zellen ändern nichts, "
                    "zugeordnete Dokumente bleiben erhalten."
                </p>
                <ul class="muted small farm-sources">
                    <li><strong>"HI-Tier"</strong>": Bestandsregister als CSV herunterladen (Ohrmarke/LOM, Geburtsdatum, Geschlecht, Rasse, Abgang) – oder unten direkt abrufen"</li>
                    <li><strong>"Agrarantrag"</strong>": Flächen- bzw. Schlagverzeichnis als CSV oder Excel (Schlag-Nr., Name, Feldblock/FLIK, Fläche, Kultur bzw. Nutzcode)"</li>
                    <li><strong>"Herden- und Ackerschlagprogramme"</strong>": deren CSV- bzw. Excel-Export"</li>
                    <li><strong>"Diese Anwendung"</strong>": die Dateien von „Herunterladen“ rechts, z. B. nach dem Bearbeiten in Excel"</li>
                </ul>
                <div class="button-row">
                    <input type="file" hidden node_ref=input accept=".csv,.txt,.tsv,.xlsx,.xls,.ods,text/csv" on:change=on_file />
                    <button class="primary" disabled=move || busy.get() on:click=move |_| if let Some(i) = input.get() { i.click(); }>
                        <Icon name="upload" class="sm" />"Datei wählen …"
                    </button>
                    <Show when=move || !file_name.with(String::is_empty)>
                        <span class="muted small ellipsis">{move || file_name.get()}</span>
                        <label class="small">"Enthält "
                            <select prop:value=move || kind.get() on:change=move |ev| { kind.set(event_target_value(&ev)); run(false); }>
                                <option value="">"automatisch erkennen"</option>
                                <option value=FARM_FIELD>"Schläge"</option>
                                <option value=FARM_ANIMAL>"Tiere"</option>
                            </select>
                        </label>
                    </Show>
                </div>
                <Show when=move || busy.get()>
                    <p class="muted small">"Lese Datei …"</p>
                </Show>
            </div>

            <div class="card dash-card">
                <h3><Icon name="download" />"Herunterladen"</h3>
                <p class="muted small">
                    "Alle Schläge bzw. Tiere (auch abgegebene) als CSV-Datei für Excel und andere Programme: "
                    "Semikolon als Trennzeichen, Dezimalkomma, Datum als TT.MM.JJJJ. "
                    "Die Datei lässt sich bearbeiten und links wieder einlesen."
                </p>
                <div class="button-row">
                    <button on:click=move |_| download(c, FARM_FIELD)><Icon name="sprout" class="sm" />"Schläge (CSV)"</button>
                    <button on:click=move |_| download(c, FARM_ANIMAL)><Icon name="paw" class="sm" />"Tiere (CSV)"</button>
                </div>
                <p class="muted small">
                    "Für eigene Anbindungen gibt es dieselben Daten als JSON unter "<code>"/api/farm"</code>
                    " sowie den Import unter "<code>"POST /api/farm/import"</code>"."
                </p>
            </div>
        </div>

        {c.is_admin().then(|| view! { <HitCard busy=busy pin=hit_pin since=hit_since fetch=Callback::new(move |_| run_hit(false)) /> })}

        {move || preview.get().map(|r| {
            let what = if r.kind == FARM_FIELD { "Schläge" } else { "Tiere" };
            let changes = r.created + r.updated;
            let rows = r.rows.clone();
            let total = rows.len();
            let visible = move || {
                let filter = show.get();
                rows.iter().filter(|x| filter == "all" || x.action != "same").cloned().collect::<Vec<_>>()
            };
            view! {
                <div class="card farm-card farm-preview">
                    <div class="farm-table-head">
                        <h3>{format!("Vorschau: {what}")}<span class="muted small">{format!(" · {}", r.format)}</span></h3>
                        <div class="button-row">
                            <button class="primary" disabled=move || busy.get() || changes == 0
                                on:click=move |_| if source.get_untracked() == "hit" { run_hit(true) } else { run(true) }>
                                {if changes == 0 { "Nichts zu übernehmen".to_string() } else { format!("{changes} übernehmen") }}
                            </button>
                            <button on:click=move |_| reset()>"Abbrechen"</button>
                        </div>
                    </div>
                    <div class="chips">
                        <span class="chip farm-new">{format!("{} neu", r.created)}</span>
                        <span class="chip farm-update">{format!("{} geändert", r.updated)}</span>
                        <span class="chip farm-same">{format!("{} unverändert", r.unchanged)}</span>
                        {(r.failed > 0).then(|| view! { <span class="chip farm-error">{format!("{} mit Fehler (werden übersprungen)", r.failed)}</span> })}
                    </div>
                    <details class="small">
                        <summary>{format!("Erkannte Spalten ({})", r.columns.len())}</summary>
                        <ul class="muted">{r.columns.iter().map(|c| view! { <li>{c.clone()}</li> }).collect_view()}</ul>
                        {(!r.ignored.is_empty()).then(|| view! {
                            <p class="muted">"Nicht verwendet: "{r.ignored.join(", ")}</p>
                        })}
                    </details>
                    <div class="segmented small">
                        <button class:active=move || show.get() == "changes" on:click=move |_| show.set("changes")>"Änderungen und Fehler"</button>
                        <button class:active=move || show.get() == "all" on:click=move |_| show.set("all")>{format!("Alle Zeilen ({total})")}</button>
                    </div>
                    <div class="table-scroll">
                        <table class="farm-grid">
                            <thead><tr><th class="num">"Zeile"</th><th></th><th>"Name"</th><th class="opt">{if r.kind == FARM_FIELD { "Feldblock" } else { "Ohrmarke" }}</th><th>"Angaben"</th></tr></thead>
                            <tbody>
                                {move || {
                                    let v = visible();
                                    let more = v.len().saturating_sub(PREVIEW_LIMIT);
                                    view! {
                                        {v.into_iter().take(PREVIEW_LIMIT).map(|x| {
                                            let (label, class) = action_label(&x);
                                            view! {
                                                <tr>
                                                    <td class="num muted">{x.line}</td>
                                                    <td><span class=format!("chip {class}")>{label}</span></td>
                                                    <td class="ellipsis">{x.name.clone()}</td>
                                                    <td class="opt mono">{x.number.clone()}</td>
                                                    <td>
                                                        {x.details.clone()}
                                                        {(!x.message.is_empty()).then(|| view! { <div class=if x.action == "error" { "error-text small" } else { "muted small" }>{x.message.clone()}</div> })}
                                                    </td>
                                                </tr>
                                            }
                                        }).collect_view()}
                                        {(more > 0).then(|| view! { <tr><td colspan="5" class="muted small">{format!("… und {more} weitere Zeilen")}</td></tr> })}
                                    }
                                }}
                            </tbody>
                        </table>
                    </div>
                    <Show when={let empty = r.rows.iter().all(|x| x.action == "same"); move || empty && show.get() == "changes"}>
                        <p class="muted small">"Alles schon auf dem Stand der Datei."</p>
                    </Show>
                </div>
            }
        })}
    }
}

/// Betriebsnummer gegliedert: `276091311400001` → `09 131 140 0001`
fn format_bnr(bnr: &str) -> String {
    match bnr.strip_prefix("276") {
        Some(n) if n.len() == 12 => format!("{} {} {} {}", &n[..2], &n[2..5], &n[5..8], &n[8..]),
        _ => bnr.to_string(),
    }
}

/// HI-Tier: Zugang einrichten und Bestandsregister abrufen (Vorschau wie beim Datei-Import)
#[component]
fn HitCard(busy: RwSignal<bool>, pin: RwSignal<String>, since: RwSignal<String>, fetch: Callback<()>) -> impl IntoView {
    let c = ctx();
    let settings = RwSignal::new(None::<HitSettings>);
    let editing = RwSignal::new(false);
    // Formular
    let bnr = RwSignal::new(String::new());
    let mbn = RwSignal::new(String::new());
    let new_pin = RwSignal::new(String::new());
    let save_pin = RwSignal::new(false);
    let test = RwSignal::new(false);
    let auto = RwSignal::new(false);
    let auto_hour = RwSignal::new(5_i64);

    let fill = move |s: &HitSettings| {
        auto.set(s.auto);
        auto_hour.set(s.auto_hour);
        bnr.set(format_bnr(&s.bnr));
        mbn.set(if s.mbn.is_empty() { "0".into() } else { s.mbn.clone() });
        new_pin.set(String::new());
        save_pin.set(s.has_pin);
        test.set(s.test);
        since.set(s.last_sync.clone().unwrap_or_default());
    };
    spawn_local(async move {
        match c.api.get::<HitSettings>("/api/farm/hit").await {
            Ok(s) => {
                fill(&s);
                let _ = editing.try_set(s.bnr.is_empty());
                c.hit.set(Some(s.clone()));
                let _ = settings.try_set(Some(s));
            }
            Err(e) => c.notify(e, true),
        }
    });
    let save = move || {
        let had = settings.with_untracked(|s| s.as_ref().is_some_and(|s| s.has_pin));
        let p = new_pin.get_untracked();
        let pin_change = match (save_pin.get_untracked(), p.trim().is_empty()) {
            (true, false) => Some(p.clone()),
            (false, _) if had => Some(String::new()),
            _ => None,
        };
        let body = HitSettingsInput {
            bnr: bnr.get_untracked(),
            mbn: mbn.get_untracked(),
            pin: pin_change,
            test: test.get_untracked(),
            // täglicher Abruf geht nur mit gespeicherter PIN
            auto: auto.get_untracked() && save_pin.get_untracked(),
            auto_hour: auto_hour.get_untracked(),
        };
        spawn_local(async move {
            match c.api.send::<_, HitSettings>("PUT", "/api/farm/hit", &body).await {
                Ok(s) => {
                    // nicht gespeicherte PIN gilt für die Abrufe dieser Sitzung
                    if !s.has_pin && !p.trim().is_empty() {
                        pin.set(p);
                    }
                    fill(&s);
                    c.hit.set(Some(s.clone()));
                    settings.set(Some(s));
                    editing.set(false);
                }
                Err(e) => c.notify(e, true),
            }
        });
    };
    let has_pin = move || settings.with(|s| s.as_ref().is_some_and(|s| s.has_pin));

    view! {
        <div class="card dash-card farm-hit">
            <h3><Icon name="paw" />"HI-Tier: Bestandsregister abrufen"</h3>
            <p class="muted small">
                "Holt den Rinderbestand direkt aus der HI-Tier-Datenbank (Ohrmarke, Geburtsdatum, Geschlecht, Rasse, Abgänge) "
                "und zeigt wie beim Datei-Import erst eine Vorschau. Angemeldet wird mit Betriebsnummer, Mitbenutzerkennung und PIN "
                "wie auf hi-tier.de. Eigene Namen, Notizen und Tierarten bleiben erhalten."
            </p>
            {move || match (settings.get(), editing.get()) {
                (None, _) => view! { <p class="muted small">"Lade…"</p> }.into_any(),
                (Some(_), true) => view! {
                    <form class="farm-form" on:submit=move |ev| { ev.prevent_default(); save(); }>
                        <div class="farm-form-grid">
                            <label>"Betriebsnummer"
                                <input type="text" inputmode="numeric" required placeholder="z. B. 09 123 456 7890" autocomplete="off"
                                    prop:value=move || bnr.get() on:input=move |ev| bnr.set(event_target_value(&ev)) />
                            </label>
                            <label>"Mitbenutzerkennung"
                                <input type="text" inputmode="numeric" placeholder="0" autocomplete="off"
                                    prop:value=move || mbn.get() on:input=move |ev| mbn.set(event_target_value(&ev)) />
                            </label>
                            <label>"PIN"
                                <input type="password" autocomplete="new-password"
                                    placeholder=move || if has_pin() { "gespeichert – leer lassen zum Behalten" } else { "" }
                                    prop:value=move || new_pin.get() on:input=move |ev| new_pin.set(event_target_value(&ev)) />
                            </label>
                        </div>
                        <label class="check small">
                            <input type="checkbox" prop:checked=move || save_pin.get() on:change=move |ev| save_pin.set(event_target_checked(&ev)) />
                            "PIN auf dem Server speichern (sonst bei jedem Abruf eingeben). Wer Zugriff auf diese Anwendung hat, kann dann den Bestand abrufen."
                        </label>
                        <label class="check small">
                            <input type="checkbox" prop:checked=move || test.get() on:change=move |ev| test.set(event_target_checked(&ev)) />
                            "HI-Tier-Testsystem statt Produktion"
                        </label>
                        <div class="hit-auto">
                            <label class="check small">
                                <input type="checkbox" disabled=move || !save_pin.get()
                                    prop:checked=move || auto.get() && save_pin.get() on:change=move |ev| auto.set(event_target_checked(&ev)) />
                                "Täglich automatisch abrufen und übernehmen, ab "
                            </label>
                            <select class="small" disabled=move || !save_pin.get() || !auto.get()
                                prop:value=move || auto_hour.get().to_string()
                                on:change=move |ev| auto_hour.set(event_target_value(&ev).parse().unwrap_or(5))>
                                {(0..24).map(|h| view! { <option value=h.to_string()>{format!("{h:02}:00 Uhr")}</option> }).collect_view()}
                            </select>
                        </div>
                        <p class="muted small">
                            {move || if save_pin.get() {
                                "Der automatische Abruf übernimmt ohne Vorschau: neue Tiere, Geschlecht, Geburtsdatum, Rasse und Abgänge seit dem letzten Abruf. \
                                 Eigene Namen, Notizen und Tierarten bleiben. Lehnt HI-Tier die Anmeldung ab, wird es erst am nächsten Tag wieder versucht."
                            } else {
                                "Der tägliche Abruf braucht eine gespeicherte PIN."
                            }}
                        </p>
                        <div class="button-row">
                            <button type="submit" class="primary">"Speichern"</button>
                            <Show when=move || settings.with(|s| s.as_ref().is_some_and(|s| !s.bnr.is_empty()))>
                                <button type="button" on:click=move |_| { if let Some(s) = settings.get_untracked() { fill(&s); } editing.set(false); }>"Abbrechen"</button>
                            </Show>
                        </div>
                        <p class="muted small">
                            "HI-Tier erlaubt die Nutzung der Schnittstelle nach Registrierung: unterschriebene Nutzungsvereinbarung an "
                            <code>"technik@hi-tier.de"</code>" (siehe hi-tier.de → Entwicklung → REST-Service)."
                        </p>
                    </form>
                }.into_any(),
                (Some(s), false) => view! {
                    <p class="small">
                        "Betrieb "<strong>{format_bnr(&s.bnr)}</strong>
                        {format!(" · Mitbenutzer {}", if s.mbn.is_empty() { "0" } else { &s.mbn })}
                        {s.test.then_some(" · Testsystem")}
                        {s.last_sync.as_deref().map(|d| format!(" · zuletzt übernommen am {}", crate::util::format_date(d)))}
                        " "<button class="link small" on:click=move |_| editing.set(true)>"Ändern"</button>
                    </p>
                    {s.auto.then(|| {
                        let last = s.auto_last_run.map(|t| format!(" · zuletzt {}", crate::util::format_ts(t))).unwrap_or_default();
                        view! {
                            <p class="small hit-auto-status">
                                <Icon name="history" class="sm" />
                                {format!("Täglich automatisch ab {:02}:00 Uhr{last}", s.auto_hour)}
                                {(!s.auto_result.is_empty() && s.auto_error.is_empty()).then(|| format!(": {}", s.auto_result))}
                                {(!s.auto_error.is_empty()).then(|| view! { <span class="error-text">{format!(" – fehlgeschlagen: {}", s.auto_error.trim_start_matches("HI-Tier: "))}</span> })}
                            </p>
                        }
                    })}
                    <div class="farm-form-grid">
                        {(!s.has_pin).then(|| view! {
                            <label class="small">"PIN"
                                <input type="password" autocomplete="current-password"
                                    prop:value=move || pin.get() on:input=move |ev| pin.set(event_target_value(&ev)) />
                            </label>
                        })}
                        <label class="small" title="Leer: nur die Tiere, die heute im Betrieb stehen. Mit Datum: auch Tiere, die seitdem abgegangen sind – sie werden als abgegangen markiert.">
                            "Abgänge einbeziehen seit"
                            <input type="date" prop:value=move || since.get() on:input=move |ev| since.set(event_target_value(&ev)) />
                        </label>
                    </div>
                    <p class="muted small">"Ohne Datum kommt nur der heutige Bestand. Mit Datum auch die Tiere, die seitdem abgegangen sind (verkauft, geschlachtet, verendet) – sie werden als abgegangen markiert."</p>
                    <div class="button-row">
                        <button class="primary" disabled=move || busy.get() || (!has_pin() && pin.with(|p| p.trim().is_empty()))
                            on:click=move |_| fetch.run(())>
                            <Icon name="download" class="sm" />{move || if busy.get() { "Rufe ab …" } else { "Bestand abrufen" }}
                        </button>
                    </div>
                }.into_any(),
            }}
        </div>
    }
}

/// Hinweis über der Hauptansicht, wenn der tägliche HI-Tier-Abruf gescheitert
/// ist – bis er weggeklickt wird oder ein späterer Abruf klappt. Lädt den
/// Stand alle zehn Minuten neu, damit er auch bei offener Seite erscheint.
#[component]
pub fn HitNotice() -> impl IntoView {
    let c = ctx();
    let timer = set_interval_with_handle(
        move || {
            if c.features.get_untracked().farm {
                spawn_local(async move { c.load_hit().await });
            }
        },
        std::time::Duration::from_secs(600),
    )
    .ok();
    on_cleanup(move || {
        if let Some(t) = timer {
            t.clear();
        }
    });
    let problem = move || c.hit_problem();
    view! {
        {move || problem().map(|(at, msg)| view! {
            <div class="hit-notice" role="alert">
                <Icon name="paw" class="sm" />
                <span class="grow">
                    <strong>"HI-Tier: "</strong>
                    {format!("Der tägliche Abruf am {} ist fehlgeschlagen – {}", crate::util::format_ts(at), msg.trim_start_matches("HI-Tier: "))}
                </span>
                <button class="link small" on:click=move |_| c.open_farm("austausch")>"Ansehen"</button>
                <button class="icon" title="Hinweis ausblenden" aria-label="Hinweis ausblenden" on:click=move |_| {
                    crate::api::save(crate::state::HIT_DISMISSED_KEY, Some(&at.to_string()));
                    // Hinweis und Markierung in der Seitenleiste neu auswerten
                    c.hit.update(|_| {});
                }><Icon name="x" class="sm" /></button>
            </div>
        })}
    }
}
