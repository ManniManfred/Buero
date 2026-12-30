// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use leptos::prelude::*;
use leptos::task::spawn_local;

use super::settings_search as search;
use crate::api::is_desktop;
use crate::icons::Icon;
use crate::state::ctx;

/// Pflichtangabe nach § 13 AGPL: Bezugsquelle des Quellcodes
const SOURCE_URL: &str = env!("CARGO_PKG_REPOSITORY");

/// Bereiche der Einstellungen (links die Liste, rechts der gewählte Bereich)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pane {
    General,
    Users,
    Appearance,
    Sync,
    Offline,
    Push,
    Todos,
    Shares,
    Mail,
    Bank,
    Power,
    Camera,
    Farm,
    Mcp,
    History,
    Backup,
    Maintenance,
    Search,
    About,
}

impl Pane {
    /// Bereiche für die angemeldete Person; Verwaltung nur für Verwalter
    pub fn all(desktop: bool, admin: bool) -> Vec<Pane> {
        let mut v = vec![Pane::General];
        if admin {
            v.extend([Pane::Users, Pane::Appearance]);
        }
        if desktop {
            v.push(Pane::Sync);
        } else {
            v.push(Pane::Offline);
            v.push(Pane::Push);
        }
        v.extend([Pane::Todos, Pane::Shares]);
        if admin {
            v.extend([Pane::Mail, Pane::Bank, Pane::Power, Pane::Camera, Pane::Farm, Pane::Mcp, Pane::History, Pane::Backup, Pane::Maintenance]);
        }
        v.extend([Pane::Search, Pane::About]);
        v
    }

    pub fn label(self) -> &'static str {
        match self {
            Pane::General => "Allgemein",
            Pane::Users => "Benutzer",
            Pane::Appearance => "Erscheinungsbild",
            Pane::Sync => "Sync-Ordner",
            Pane::Offline => "Offline",
            Pane::Push => "Benachrichtigungen",
            Pane::Todos => "Aufgaben",
            Pane::Shares => "Freigaben",
            Pane::Mail => "E-Mail",
            Pane::Bank => "Bankkonten",
            Pane::Power => "Strom",
            Pane::Camera => "Kameras",
            Pane::Farm => "Betrieb",
            Pane::Mcp => "KI-Zugang",
            Pane::History => "Verlauf",
            Pane::Backup => "Datensicherung",
            Pane::Maintenance => "Wartung",
            Pane::Search => "Suche – Tipps",
            Pane::About => "Über Büro",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Pane::General => "settings",
            Pane::Users => "users",
            Pane::Appearance => "image",
            Pane::Sync => "folder",
            Pane::Offline => "cloud-download",
            Pane::Push => "bell",
            Pane::Todos => "todo",
            Pane::Shares => "link",
            Pane::Mail => "email",
            Pane::Bank => "bank",
            Pane::Power => "plug",
            Pane::Camera => "video",
            Pane::Farm => "sprout",
            Pane::Mcp => "lock",
            Pane::History => "history",
            Pane::Backup => "save",
            Pane::Maintenance => "rotate",
            Pane::Search => "search",
            Pane::About => "logo",
        }
    }
}

#[component]
pub fn Settings() -> impl IntoView {
    let c = ctx();
    let close = move || c.show_settings.set(false);
    let pane = RwSignal::new(Pane::General);
    let query = RwSignal::new(String::new());
    let searching = Memo::new(move |_| !query.with(|q| q.trim().is_empty()));
    let hits = Memo::new(move |_| query.with(|q| search::find(q, is_desktop(), c.is_admin())));
    let open = move |e: search::Entry| {
        query.set(String::new());
        // Den offenen Bereich nicht neu aufbauen: Eingaben darin blieben sonst nicht stehen
        if pane.get_untracked() != e.pane {
            pane.set(e.pane);
        }
        search::reveal(e);
    };
    let on_key = move |ev: leptos::ev::KeyboardEvent| match ev.key().as_str() {
        "Enter" => {
            if let Some(e) = hits.with_untracked(|h| h.first().copied()) {
                open(e);
            }
        }
        "Escape" => {
            ev.prevent_default();
            ev.stop_propagation();
            query.set(String::new());
        }
        _ => {}
    };
    view! {
        <div class="modal-bg" on:click=move |_| close()>
            <div class="card modal settings" on:click=|ev| ev.stop_propagation()>
                <div class="settings-head">
                    <h2>"Einstellungen"</h2>
                    <input type="search" class="settings-search" placeholder="Einstellungen durchsuchen …" aria-label="Einstellungen durchsuchen"
                        prop:value=move || query.get()
                        on:input=move |ev| query.set(event_target_value(&ev))
                        on:keydown=on_key />
                    <button class="icon" title="Schließen" on:click=move |_| close()><Icon name="x" /></button>
                </div>
                <div class="settings-body">
                    <nav class="settings-nav">
                        {Pane::all(is_desktop(), c.is_admin()).into_iter().map(|p| view! {
                            <button class:active=move || !searching.get() && pane.get() == p
                                on:click=move |_| { query.set(String::new()); pane.set(p); }>
                                <Icon name=p.icon() />{p.label()}
                            </button>
                        }).collect_view()}
                    </nav>
                    <Show when=move || searching.get()>
                        <div class="settings-hits">
                            {move || hits.get().into_iter().map(|e| view! {
                                <button on:click=move |_| open(e)>
                                    <Icon name=e.pane.icon() />
                                    <span class="grow">{e.title}</span>
                                    <span class="muted small">{e.pane.label()}</span>
                                </button>
                            }).collect_view()}
                            <Show when=move || hits.with(Vec::is_empty)>
                                <p class="muted">"Nichts gefunden. Dokumente findet die Suche oben in der Hauptansicht."</p>
                            </Show>
                        </div>
                    </Show>
                    // Beim Suchen nur ausgeblendet, damit Eingaben stehen bleiben
                    <div class="settings-pane" class:hidden=move || searching.get()>
                        {move || match pane.get() {
                            Pane::General => view! { <GeneralPane /> }.into_any(),
                            Pane::Users => view! { <crate::components::users::UsersSection /> }.into_any(),
                            Pane::Appearance => view! { <AppearancePane /> }.into_any(),
                            Pane::Sync => view! { <crate::components::drive::DriveSection /> }.into_any(),
                            Pane::Offline => view! { <crate::offline::OfflineSection /> }.into_any(),
                            Pane::Push => view! { <crate::push::PushSection /> }.into_any(),
                            Pane::Todos => view! { <crate::components::todo_import::TodoImportSection /> }.into_any(),
                            Pane::Shares => view! { <SharesPane /> }.into_any(),
                            Pane::Mail => view! { <crate::components::mail::MailSection /> }.into_any(),
                            Pane::Bank => view! { <crate::components::bank::BankSection /> }.into_any(),
                            Pane::Power => view! { <crate::components::shelly::PowerSection /> }.into_any(),
                            Pane::Camera => view! { <crate::components::blink::BlinkSection /> }.into_any(),
                            Pane::Farm => view! { <crate::components::farm::FarmSection /> }.into_any(),
                            Pane::Mcp => view! { <crate::components::mcp::McpSection /> }.into_any(),
                            Pane::History => view! { <crate::components::history::HistoryPane /> }.into_any(),
                            Pane::Backup => view! { <BackupSection /> }.into_any(),
                            Pane::Maintenance => view! { <MaintenancePane /> }.into_any(),
                            Pane::Search => view! { <SearchTips /> }.into_any(),
                            Pane::About => view! { <About /> }.into_any(),
                        }}
                    </div>
                </div>
            </div>
        </div>
    }
}

/// Server, Autostart, Updates bzw. Desktop-App – und Abmelden
#[component]
fn GeneralPane() -> impl IntoView {
    let c = ctx();
    view! {
        <Show when=is_desktop>
            <crate::servers::ServerSection />
            <hr />
            <crate::components::drive::AutostartSection />
            <crate::components::update::UpdateSection />
            <hr />
        </Show>
        <Show when=|| !is_desktop()>
            <crate::components::desktop::DesktopSection />
            <hr />
        </Show>
        <h3>"Anmeldung"</h3>
        <crate::components::users::OwnAccount />
        <div class="button-row">
            <button on:click=move |_| {
                spawn_local(async move {
                    if !crate::offline::confirm_logout(c).await {
                        return;
                    }
                    crate::push::disable(c).await;
                    let _ = c.api.send_empty::<()>("POST", "/api/auth/logout", None).await;
                    if is_desktop() {
                        crate::components::drive::sync(c, false);
                    }
                    crate::offline::clear().await;
                    crate::draft::clear(&c.api.base.get_untracked());
                    c.api.set_token(None);
                    let _ = window().location().reload();
                });
            }>"Abmelden"</button>
            <button title="Beendet alle Anmeldungen auf allen Geräten, auch diese" on:click=move |_| {
                spawn_local(async move {
                    if !crate::dialog::confirm("Auf allen Geräten abmelden?", "Danach muss man sich überall neu anmelden, auch hier.")
                        .ok("Überall abmelden")
                        .ask_ok()
                        .await
                    {
                        return;
                    }
                    if !crate::offline::confirm_logout(c).await {
                        return;
                    }
                    match c.api.send_empty::<()>("POST", "/api/auth/logout-all", None).await {
                        Ok(()) => {
                            crate::push::disable(c).await;
                            if is_desktop() {
                                crate::components::drive::sync(c, false);
                            }
                            crate::offline::clear().await;
                            crate::draft::clear(&c.api.base.get_untracked());
                            c.api.set_token(None);
                            let _ = window().location().reload();
                        }
                        Err(e) => c.notify(e, true),
                    }
                });
            }>"Überall abmelden"</button>
        </div>
    }
}

/// Eigener Titel und eigenes Logo (für alle, die diesen Server nutzen, auch auf Freigabeseiten)
#[component]
fn AppearancePane() -> impl IntoView {
    use crate::branding;
    let c = ctx();
    let title = RwSignal::new(branding::current().title.unwrap_or_default());
    let busy = RwSignal::new(false);
    let file_input = NodeRef::<leptos::html::Input>::new();
    let save_title = move || {
        busy.set(true);
        spawn_local(async move {
            let input = shared::BrandingInput { title: Some(title.get_untracked()) };
            match c.api.send::<_, shared::Branding>("PUT", "/api/branding", &input).await {
                Ok(b) => {
                    title.set(b.title.clone().unwrap_or_default());
                    branding::set(b);
                    c.notify("Titel gespeichert", false);
                }
                Err(e) => c.notify(e, true),
            }
            busy.set(false);
        });
    };
    let upload = move |_| {
        let Some(input) = file_input.get() else { return };
        let Some(file) = input.files().and_then(|f| f.get(0)) else { return };
        input.set_value("");
        busy.set(true);
        spawn_local(async move {
            match c.api.post_file::<shared::Branding>("/api/branding/logo", &file).await {
                Ok(b) => {
                    branding::set(b);
                    c.notify("Logo gespeichert", false);
                }
                Err(e) => c.notify(e, true),
            }
            busy.set(false);
        });
    };
    let reset_logo = move |_| {
        busy.set(true);
        spawn_local(async move {
            match c.api.send::<(), shared::Branding>("DELETE", "/api/branding/logo", &()).await {
                Ok(b) => branding::set(b),
                Err(e) => c.notify(e, true),
            }
            busy.set(false);
        });
    };
    view! {
        <h3>"Erscheinungsbild"</h3>
        <p class="muted small">
            "Titel und Logo erscheinen in der Seitenleiste, bei der Anmeldung, auf Freigabeseiten, im Fenstertitel "
            "und als Symbol im Browser-Tab – für alle, die diesen Server nutzen."
        </p>
        <form on:submit=move |ev: leptos::ev::SubmitEvent| { ev.prevent_default(); save_title(); }>
            <label>"Titel"
                <input type="text" maxlength="60" placeholder=branding::DEFAULT_TITLE
                    prop:value=move || title.get()
                    on:input=move |ev| title.set(event_target_value(&ev)) />
            </label>
            <div class="button-row">
                <button class="primary" type="submit" disabled=move || busy.get()>"Titel speichern"</button>
                <button type="button" disabled=move || busy.get() on:click=move |_| { title.set(String::new()); save_title(); }>
                    {format!("Zurück auf „{}“", branding::DEFAULT_TITLE)}
                </button>
            </div>
        </form>
        <hr />
        <h4>"Logo"</h4>
        <div class="branding-preview">
            <span class="brand-name"><branding::Brand /></span>
        </div>
        <p class="muted small">"PNG, JPEG, WebP, GIF oder SVG, höchstens 512 KB. Am besten quadratisch oder breiter als hoch."</p>
        <div class="button-row">
            <input type="file" hidden accept="image/png,image/jpeg,image/webp,image/gif,image/svg+xml,.svg"
                node_ref=file_input on:change=upload />
            <button disabled=move || busy.get() on:click=move |_| {
                if let Some(i) = file_input.get() {
                    i.click();
                }
            }><Icon name="upload" />"Logo hochladen …"</button>
            <Show when=move || branding::logo_url().is_some()>
                <button disabled=move || busy.get() on:click=reset_logo>"Standard-Logo"</button>
            </Show>
        </div>
    }
}

#[component]
fn SharesPane() -> impl IntoView {
    let c = ctx();
    view! {
        <h3>"Freigaben"</h3>
        <p class="muted small">"Links zu Dokumenten und Sammlungen, die ohne Anmeldung erreichbar sind."</p>
        <div class="button-row">
            <button on:click=move |_| {
                c.show_settings.set(false);
                c.share_target.set(Some(crate::state::ShareTarget::default()));
            }><Icon name="link" />"Alle Freigaben verwalten"</button>
        </div>
    }
}

#[component]
fn MaintenancePane() -> impl IntoView {
    let c = ctx();
    view! {
        <crate::components::craft::WebAppsSection />
        <hr />
        <h3>"Wartung"</h3>
        <p class="muted small">"Suchindex aus der Datenbank neu aufbauen (z. B. nach einem Update)."</p>
        <div class="button-row">
            <button on:click=move |_| {
                spawn_local(async move {
                    match c.api.send_empty::<()>("POST", "/api/admin/reindex", None).await {
                        Ok(()) => { c.notify("Suchindex neu aufgebaut", false); c.reload(); }
                        Err(e) => c.notify(e, true),
                    }
                });
            }>"Suchindex neu aufbauen"</button>
            <button on:click=move |_| {
                spawn_local(async move {
                    match c.api.send_empty::<()>("POST", "/api/admin/reprocess-failed", None).await {
                        Ok(()) => { c.notify("Fehlgeschlagene Dokumente werden erneut verarbeitet", false); c.reload(); }
                        Err(e) => c.notify(e, true),
                    }
                });
            }>"Fehlgeschlagene erneut verarbeiten"</button>
        </div>
        <hr />
        <crate::components::suggestions::CheckSection />
        <hr />
        <crate::components::suggestion_review::ScanSection />
        <hr />
        <crate::components::split::ScanSection />
    }
}

#[component]
fn SearchTips() -> impl IntoView {
    view! {
        <h3>"Suche – Tipps"</h3>
        <ul class="small tips">
            <li><code>"rechnung strom"</code>" – alle Wörter müssen vorkommen, das letzte auch als Wortanfang"</li>
            <li><code>"\"kaution 1500\""</code>" – genaue Wortfolge"</li>
            <li><code>"title:vertrag"</code>" – nur im Titel (auch: tags:, filename:, content:, farm:, person:)"</li>
            <li><code>"versicherung -kfz"</code>" – Wort ausschließen"</li>
            <li><code>"miete OR pacht"</code>" – eines von beiden"</li>
            <li>"Tippfehler werden automatisch toleriert, wenn es keine exakten Treffer gibt."</li>
        </ul>
    }
}

#[component]
fn About() -> impl IntoView {
    let c = ctx();
    view! {
        <h3>"Über Büro"</h3>
        <p class="small">"Version "{crate::util::version()}</p>
        <p class="small muted">
            "Copyright © 2026 Manfred Roßkamp · Freie Software unter der "
            <a href="#" on:click=|ev| { ev.prevent_default(); crate::api::open_external("https://www.gnu.org/licenses/agpl-3.0.html"); }>"GNU AGPL v3"</a>
            " · "
            <a href="#" on:click=|ev| { ev.prevent_default(); crate::api::open_external(SOURCE_URL); }>"Quellcode"</a>
            " · "
            <a href="#" on:click=move |ev| { ev.prevent_default(); crate::api::open_external(&c.api.url("/licenses.html")); }>
                "Lizenzen von Drittanbietern"
            </a>
        </p>
    }
}

/// Backup herunterladen und aus einem Backup wiederherstellen.
#[component]
fn BackupSection() -> impl IntoView {
    let c = ctx();
    let input = NodeRef::<leptos::html::Input>::new();
    let busy = RwSignal::new(false);

    // Backup über einen signierten, fünf Minuten gültigen Link laden
    // (im Desktop-Client im Standardbrowser)
    let download = move |_| {
        spawn_local(async move {
            match c.api.signed_link("/api/admin/backup-link").await {
                Ok(url) if is_desktop() => crate::api::open_external(&url),
                Ok(url) => {
                    let _ = window().location().assign(&url);
                }
                Err(e) => c.notify(e, true),
            }
        });
    };

    let restore = move |_| {
        let Some(i) = input.get() else { return };
        let Some(file) = i.files().and_then(|f| f.get(0)) else { return };
        i.set_value("");
        let msg = format!(
            "Alle Dokumente, Sammlungen, Schlagwörter und Freigaben werden durch den Stand aus „{}“ ersetzt.\n\
             Der bisherige Stand bleibt auf dem Server im Ordner „vor-wiederherstellung“.",
            file.name()
        );
        spawn_local(async move {
            if !crate::dialog::confirm("Backup einspielen?", msg).ok("Einspielen").danger().ask_ok().await {
                return;
            }
            busy.set(true);
            match c.api.post_file::<shared::RestoreResult>("/api/admin/restore", &file).await {
                Ok(r) => {
                    let mut m = format!("Backup mit {} Dokument(en) wird eingespielt, der Server startet neu …", r.documents);
                    if r.missing_files > 0 {
                        m.push_str(&format!(" Achtung: {} Datei(en) fehlen im Backup.", r.missing_files));
                    }
                    c.notify(m, r.missing_files > 0);
                    wait_and_reload(c.api);
                }
                Err(e) => {
                    busy.set(false);
                    c.notify(format!("Wiederherstellung fehlgeschlagen: {e}"), true);
                }
            }
        });
    };

    view! {
        <h3>"Datensicherung"</h3>
        <p class="muted small">
            "Das Backup enthält alle Dokumente mit ihren Versionen, Sammlungen, Schlagwörter, Freigaben "
            "und den Schlüssel für Freigabelinks. Der Suchindex wird nach dem Einspielen neu aufgebaut."
        </p>
        <button on:click=download>
            <crate::icons::Icon name="download" />"Backup herunterladen"
        </button>
        <button disabled=move || busy.get() on:click=move |_| { if let Some(i) = input.get() { i.click(); } }>
            <crate::icons::Icon name="upload" />
            {move || if busy.get() { "Wird eingespielt …" } else { "Aus Backup wiederherstellen" }}
        </button>
        <input type="file" accept=".tar,application/x-tar" style="display:none" node_ref=input on:change=restore />
        <crate::components::onedrive::OneDriveSection />
    }
}

/// Wartet, bis der Server nach dem Neustart wieder antwortet, und lädt dann neu.
pub(crate) fn wait_and_reload(api: crate::api::Api) {
    spawn_local(async move {
        let url = api.url("/api/health");
        for _ in 0..120 {
            sleep_ms(1_000).await;
            if let Ok(r) = gloo_net::http::Request::get(&url).send().await {
                if r.ok() {
                    let _ = window().location().reload();
                    return;
                }
            }
        }
        let _ = window().location().reload();
    });
}

pub async fn sleep_ms(ms: i32) {
    let p = js_sys::Promise::new(&mut |resolve, _| {
        let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
    });
    let _ = wasm_bindgen_futures::JsFuture::from(p).await;
}
