// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use std::collections::HashSet;
use std::future::Future;

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{Collection, DocumentSummary, FarmObject, Features, ListResponse, Person, Project, Stats, Tag, Todos, WorkTime};

use crate::api::Api;

#[derive(Clone, Debug, PartialEq)]
pub struct UploadItem {
    pub key: u32,
    pub name: String,
    /// waiting | uploading | done | version | duplicate | error
    pub status: String,
    pub message: String,
    pub doc_id: Option<i64>,
    /// Datei und Ziel, um ein Duplikat doch als eigenes Dokument hochzuladen
    pub retry: Option<UploadRetry>,
    /// Nach einem Fehler: was nötig ist, um es noch einmal zu versuchen
    pub again: Option<UploadAgain>,
}

impl UploadItem {
    /// Läuft noch oder ist fehlgeschlagen und lässt sich wiederholen
    pub fn is_open(&self) -> bool {
        self.again.is_some() || matches!(self.status.as_str(), "waiting" | "uploading")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct UploadAgain {
    pub file: web_sys::File,
    pub target: Option<i64>,
    pub as_version: bool,
}

/// Erkanntes Duplikat: was nötig ist, um es doch als eigenes Dokument anzulegen
#[derive(Clone, Debug, PartialEq)]
pub struct UploadRetry {
    pub file: web_sys::File,
    pub target: Option<i64>,
    /// Vorhandenes Dokument mit gleichem Inhalt
    pub existing: i64,
    /// Sammlungen, denen das vorhandene Dokument durch den Upload neu zugeordnet wurde
    pub linked: Vec<i64>,
}

/// Ziel des Freigabe-Dialogs. Ohne Dokument und Sammlung: alle Freigaben verwalten.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShareTarget {
    pub document_id: Option<i64>,
    pub collection_id: Option<i64>,
    pub name: String,
}

/// localStorage: Zeitpunkt des HI-Tier-Fehlers, dessen Hinweis weggeklickt wurde
pub const HIT_DISMISSED_KEY: &str = "buero.hit_dismissed";

/// Weitere Bereiche, siehe `Ctx::area` („konten“, „vertraege“ und „strom“ nur für Verwalter)
pub const AREAS: [&str; 5] = ["konten", "vertraege", "strom", "personen", "arbeitszeit"];

/// Reiter im Bereich „Betrieb“ (Teil der Adresse `#/betrieb/<reiter>`)
pub const FARM_TABS: [&str; 3] = ["schlaege", "tiere", "austausch"];

/// Feste Ansichten im Bereich „Aufgaben“ (Teil der Adresse `#/aufgaben/<ansicht>`)
pub const TODO_TABS: [&str; 5] = ["mein-tag", "mir", "wichtig", "geplant", "alle"];

#[derive(Clone, Copy)]
pub struct Ctx {
    pub api: Api,
    /// Wer angemeldet ist und ob er verwalten darf
    pub me: RwSignal<shared::AuthStatus>,
    pub collections: RwSignal<Vec<Collection>>,
    pub tags: RwSignal<Vec<Tag>>,
    /// Landwirtschaft: Schläge und Tiere (auch abgegebene)
    pub farm: RwSignal<Vec<FarmObject>>,
    pub persons: RwSignal<Vec<Person>>,
    /// Im Bereich „Personen“ aufgeklappt
    pub person: RwSignal<Option<i64>>,
    /// Eigene laufende Arbeitszeit
    pub work: RwSignal<Option<WorkTime>>,
    /// Projekte für Arbeitszeiten, auch abgeschlossene
    pub projects: RwSignal<Vec<Project>>,
    pub stats: RwSignal<Stats>,
    /// Heutiger Tag `YYYY-MM-DD` (Ortszeit), mit den Aufgaben aufgefrischt
    pub today: RwSignal<String>,
    /// Aufgaben mit ihren Listen
    pub todos: RwSignal<Todos>,

    pub query: RwSignal<String>,
    pub collection: RwSignal<Option<i64>>,
    /// Bei gewählter Sammlung auch Dokumente aus Untersammlungen zeigen
    pub include_sub: RwSignal<bool>,
    pub tag_filter: RwSignal<Vec<i64>>,
    /// Filter nach Schlägen bzw. Tieren (UND-verknüpft)
    pub farm_filter: RwSignal<Vec<i64>>,
    /// Filter nach Personen (UND-verknüpft)
    pub person_filter: RwSignal<Vec<i64>>,
    pub kind: RwSignal<String>,
    pub unfiled: RwSignal<bool>,
    pub sort: RwSignal<String>,

    pub results: RwSignal<Vec<DocumentSummary>>,
    /// Vorschläge zum Einsortieren für `results` (nur im Eingang)
    pub suggestions: RwSignal<Vec<shared::Suggestion>>,
    pub total: RwSignal<u64>,
    pub took_ms: RwSignal<f64>,
    pub fuzzy: RwSignal<bool>,
    pub loading: RwSignal<bool>,
    pub request_seq: RwSignal<u32>,

    pub selected: RwSignal<Option<i64>>,
    pub checked: RwSignal<HashSet<i64>>,
    /// Markierte Dokumente der Liste (Klick, Strg, Umschalt, Pfeiltasten); die Leertaste hakt sie an
    pub marked: RwSignal<HashSet<i64>>,
    /// Anfang des Bereichs bei Umschalt + Klick bzw. Pfeiltaste
    pub mark_anchor: RwSignal<Option<i64>>,
    /// Zeile, von der aus die Pfeiltasten weitergehen
    pub mark_cursor: RwSignal<Option<i64>>,
    pub uploads: RwSignal<Vec<UploadItem>>,
    /// Scans auf diesem Gerät, die der Server noch nicht hat
    pub kept: RwSignal<Vec<crate::components::scan_store::Kept>>,
    /// Seiten eines angefangenen Scans auf diesem Gerät
    pub scan_draft: RwSignal<usize>,
    /// Hinweis auf beides weggeklickt
    pub kept_hidden: RwSignal<bool>,
    pub toast: RwSignal<Option<(String, bool)>>,
    pub show_settings: RwSignal<bool>,
    /// Übersicht (Dashboard) statt der Dokumentliste
    pub dashboard: RwSignal<bool>,
    /// Bei `dashboard`: die Betriebs-Übersicht (Schläge und Tiere) statt der allgemeinen
    pub farm_dashboard: RwSignal<bool>,
    /// Bei `dashboard`: der Papierkorb (geht der Betriebs-Übersicht vor)
    pub trash: RwSignal<bool>,
    /// Einer der Bereiche [`AREAS`] statt der Übersicht (nur mit `dashboard`; leer = keiner)
    pub area: RwSignal<String>,
    /// Bei `dashboard`: der Bereich „Aufgaben“ mit dieser Ansicht – eine aus [`TODO_TABS`],
    /// `liste/<id>` oder `board/<id>`; leer = nicht offen
    pub todo_tab: RwSignal<String>,
    /// Suchtext im Bereich „Aufgaben“
    pub todo_query: RwSignal<String>,
    /// Aufgabe, die gerade im Bearbeiten-Dialog offen ist
    pub todo: RwSignal<Option<i64>>,
    /// Reiter im Bereich „Betrieb“: [`FARM_TABS`] (leer = Übersicht)
    pub farm_tab: RwSignal<String>,
    /// HI-Tier-Zugang samt Stand des täglichen Abrufs (nur bei eingeschaltetem Betrieb)
    pub hit: RwSignal<Option<shared::HitSettings>>,
    /// Desktop-Client: Ergebnis der Update-Suche
    pub update: RwSignal<Option<crate::components::update::UpdateInfo>>,
    pub update_dismissed: RwSignal<bool>,
    /// Zähler, der ein Neuladen der Liste auslöst
    pub refresh: RwSignal<u32>,
    /// Zähler, der ein Neuladen der Detailansicht auslöst
    pub detail_refresh: RwSignal<u32>,
    pub features: RwSignal<Features>,
    pub share_target: RwSignal<Option<ShareTarget>>,
    /// PDF, die gerade in einzelne Dokumente getrennt wird
    pub split_doc: RwSignal<Option<i64>>,
    /// Dokument, das gerade in Euro-Office geöffnet ist
    pub office_doc: RwSignal<Option<i64>>,
    /// Dokument, das gerade in einem Craft-Editor (WordCraft, GridCraft, DeckCraft) geöffnet ist
    pub craft_doc: RwSignal<Option<i64>>,
    /// Dokument, das gerade im Tupfer Designer geöffnet ist
    pub tupfer_doc: RwSignal<Option<i64>>,
    /// MuseScore-Dokument in der Noten-Ansicht (0 = erstes Lied der Sammlung)
    pub noten: RwSignal<Option<i64>>,
    /// Noten-Ansicht gleich im Bearbeitungsmodus öffnen (gilt für das nächste Öffnen)
    pub noten_edit: RwSignal<bool>,
    /// Bild bzw. Video in der Diashow (0 = erstes der Liste)
    pub diashow: RwSignal<Option<i64>>,
    /// Diashow gleich abspielen (beim Öffnen per Knopf; nicht Teil der Adresse)
    pub diashow_play: RwSignal<bool>,
    /// Dokument, das gerade im Text-/Markdown-Editor geöffnet ist
    pub text_doc: RwSignal<Option<i64>>,
    /// Ansicht im Markdown-Editor: leer = nur Text, `beides` oder `vorschau`
    pub text_view: RwSignal<String>,
    /// Titel für Editoren, wenn das Dokument (noch) nicht in der Liste steht
    pub editor_title: RwSignal<String>,
    /// „Aufgaben aus Foto“ geöffnet
    pub todo_photo: RwSignal<bool>,
    /// Dokumentenscanner (Kamera) geöffnet
    pub scan: RwSignal<bool>,
    /// Smartphone: Seitenleiste (Sammlungen, Tags, …) als Menü eingeblendet
    pub sidebar_open: RwSignal<bool>,
}

pub const PAGE: usize = 50;

impl Ctx {
    pub fn new() -> Self {
        Ctx {
            api: Api::new(),
            me: RwSignal::new(shared::AuthStatus::default()),
            collections: RwSignal::new(Vec::new()),
            tags: RwSignal::new(Vec::new()),
            farm: RwSignal::new(Vec::new()),
            persons: RwSignal::new(Vec::new()),
            person: RwSignal::new(None),
            work: RwSignal::new(None),
            projects: RwSignal::new(Vec::new()),
            stats: RwSignal::new(Stats::default()),
            today: RwSignal::new(crate::components::todos::today()),
            todos: RwSignal::new(Todos::default()),
            query: RwSignal::new(String::new()),
            collection: RwSignal::new(None),
            include_sub: RwSignal::new(false),
            tag_filter: RwSignal::new(Vec::new()),
            farm_filter: RwSignal::new(Vec::new()),
            person_filter: RwSignal::new(Vec::new()),
            kind: RwSignal::new(String::new()),
            unfiled: RwSignal::new(false),
            sort: RwSignal::new(String::new()),
            results: RwSignal::new(Vec::new()),
            suggestions: RwSignal::new(Vec::new()),
            total: RwSignal::new(0),
            took_ms: RwSignal::new(0.0),
            fuzzy: RwSignal::new(false),
            loading: RwSignal::new(false),
            request_seq: RwSignal::new(0),
            selected: RwSignal::new(None),
            checked: RwSignal::new(HashSet::new()),
            marked: RwSignal::new(HashSet::new()),
            mark_anchor: RwSignal::new(None),
            mark_cursor: RwSignal::new(None),
            uploads: RwSignal::new(Vec::new()),
            kept: RwSignal::new(Vec::new()),
            scan_draft: RwSignal::new(0),
            kept_hidden: RwSignal::new(false),
            toast: RwSignal::new(None),
            show_settings: RwSignal::new(false),
            dashboard: RwSignal::new(false),
            farm_dashboard: RwSignal::new(false),
            trash: RwSignal::new(false),
            area: RwSignal::new(String::new()),
            todo_tab: RwSignal::new(String::new()),
            todo_query: RwSignal::new(String::new()),
            todo: RwSignal::new(None),
            farm_tab: RwSignal::new(String::new()),
            hit: RwSignal::new(None),
            update: RwSignal::new(None),
            update_dismissed: RwSignal::new(false),
            refresh: RwSignal::new(0),
            detail_refresh: RwSignal::new(0),
            features: RwSignal::new(Features::default()),
            share_target: RwSignal::new(None),
            split_doc: RwSignal::new(None),
            office_doc: RwSignal::new(None),
            craft_doc: RwSignal::new(None),
            tupfer_doc: RwSignal::new(None),
            noten: RwSignal::new(None),
            noten_edit: RwSignal::new(false),
            diashow: RwSignal::new(None),
            diashow_play: RwSignal::new(false),
            text_doc: RwSignal::new(None),
            text_view: RwSignal::new(String::new()),
            editor_title: RwSignal::new(String::new()),
            todo_photo: RwSignal::new(false),
            scan: RwSignal::new(false),
            sidebar_open: RwSignal::new(false),
        }
    }

    pub fn notify(&self, msg: impl Into<String>, error: bool) {
        let msg = msg.into();
        self.toast.set(Some((msg.clone(), error)));
        let toast = self.toast;
        set_timeout(
            move || {
                if toast.get_untracked().map(|(m, _)| m == msg).unwrap_or(false) {
                    toast.set(None);
                }
            },
            std::time::Duration::from_millis(if error { 6000 } else { 3000 }),
        );
    }

    /// Bereich „Betrieb“ mit einem Reiter öffnen ([`FARM_TABS`], leer = Übersicht)
    pub fn open_farm(&self, tab: &str) {
        self.show_settings.set(false);
        self.farm_tab.set(tab.to_string());
        self.trash.set(false);
        self.area.set(String::new());
        self.todo_tab.set(String::new());
        self.farm_dashboard.set(true);
        self.dashboard.set(true);
    }

    /// Papierkorb statt der Dokumentliste zeigen
    pub fn open_trash(&self) {
        self.selected.set(None);
        self.farm_dashboard.set(false);
        self.todo_tab.set(String::new());
        self.area.set(String::new());
        self.trash.set(true);
        self.dashboard.set(true);
    }

    /// Einen der Bereiche [`AREAS`] öffnen
    pub fn open_area(&self, area: &str) {
        self.selected.set(None);
        self.farm_dashboard.set(false);
        self.todo_tab.set(String::new());
        self.trash.set(false);
        self.area.set(area.to_string());
        self.dashboard.set(true);
    }

    /// Person im Bereich „Personen“ aufklappen
    pub fn open_person(&self, id: i64) {
        self.person.set(Some(id));
        self.open_area("personen");
    }

    /// Bereich „Aufgaben“ mit einer Ansicht öffnen (siehe `todo_tab`)
    pub fn open_todos(&self, tab: &str) {
        self.farm_dashboard.set(false);
        self.trash.set(false);
        self.area.set(String::new());
        self.todo_tab.set(tab.to_string());
        self.todo_query.set(String::new());
        self.dashboard.set(true);
    }

    /// Aufgaben neu laden
    pub async fn load_todos(&self) {
        let today = crate::components::todos::today();
        if self.today.with_untracked(|t| *t != today) {
            self.today.set(today);
        }
        if let Ok(v) = self.api.get::<Todos>("/api/todos").await {
            if self.todos.with_untracked(|t| *t != v) {
                self.todos.set(v);
            }
        }
    }

    /// Dokumente der Liste vom Anfang des Bereichs bis `id` (einschließlich, in beide Richtungen).
    /// Ohne Anfang gilt das geöffnete Dokument, sonst nur `id` selbst.
    fn range_to(&self, id: i64) -> Vec<i64> {
        self.results.with_untracked(|r| {
            let pos = |id: i64| r.iter().position(|d| d.id == id);
            let start = self.mark_anchor.get_untracked().and_then(pos)
                .or_else(|| self.selected.get_untracked().and_then(pos));
            match (start, pos(id)) {
                (Some(a), Some(b)) => r[a.min(b)..=a.max(b)].iter().map(|d| d.id).collect(),
                _ => vec![id],
            }
        })
    }

    /// Nur dieses Dokument markieren
    pub fn mark_only(&self, id: i64) {
        self.marked.set(HashSet::from([id]));
        self.mark_anchor.set(Some(id));
        self.mark_cursor.set(Some(id));
    }

    /// Markierung eines Dokuments umschalten (Strg + Klick, Strg + Leertaste)
    pub fn mark_toggle(&self, id: i64) {
        self.marked.update(|m| if !m.remove(&id) { m.insert(id); });
        self.mark_anchor.set(Some(id));
        self.mark_cursor.set(Some(id));
    }

    /// Vom Anfang des Bereichs bis zu diesem Dokument markieren (Umschalttaste); mit `add`
    /// bleibt die bisherige Markierung bestehen. Der Anfang bleibt für den nächsten Bereich.
    pub fn mark_range(&self, id: i64, add: bool) {
        let ids = self.range_to(id);
        if self.mark_anchor.get_untracked().is_none() {
            self.mark_anchor.set(self.selected.get_untracked().filter(|s| ids.contains(s)).or(Some(id)));
        }
        self.marked.update(|m| {
            if !add { m.clear(); }
            m.extend(ids);
        });
        self.mark_cursor.set(Some(id));
    }

    pub fn clear_marks(&self) {
        self.marked.set(HashSet::new());
        self.mark_anchor.set(None);
        self.mark_cursor.set(None);
    }

    fn set_checked(&self, ids: impl IntoIterator<Item = i64>, on: bool) {
        self.checked.update(|s| {
            for i in ids {
                if on { s.insert(i); } else { s.remove(&i); }
            }
        });
    }

    /// Leertaste: alle markierten Dokumente anhaken; sind es schon alle, abhaken
    pub fn check_marked(&self) {
        let ids = self.marked.get_untracked();
        let on = self.checked.with_untracked(|s| ids.iter().any(|i| !s.contains(i)));
        self.set_checked(ids, on);
    }

    /// Klick auf ein Kästchen: gilt für alle markierten Dokumente, wenn dieses dazugehört
    /// (mit Umschalttaste wird vorher bis hierher markiert), sonst nur für dieses.
    pub fn check_click(&self, id: i64, on: bool, shift: bool) {
        if shift {
            self.mark_range(id, false);
        } else if !self.marked.with_untracked(|m| m.contains(&id)) {
            self.mark_only(id);
        }
        self.set_checked(self.marked.get_untracked(), on);
    }

    pub fn reload(&self) {
        self.refresh.update(|r| *r += 1);
    }

    pub fn load_meta(&self) {
        let c = *self;
        spawn_local(async move {
            if let Ok(v) = c.api.get::<Vec<Collection>>("/api/collections").await {
                c.collections.set(v);
            }
            if let Ok(v) = c.api.get::<Vec<Tag>>("/api/tags").await {
                c.tags.set(v);
            }
            if let Ok(v) = c.api.get::<Stats>("/api/stats").await {
                c.stats.set(v);
            }
            if let Ok(v) = c.api.get::<Features>("/api/features").await {
                if v != c.features.get_untracked() {
                    c.features.set(v);
                }
            }
            if c.features.get_untracked().farm {
                c.load_farm().await;
            }
            c.load_persons().await;
            c.load_work().await;
            c.load_todos().await;
        });
    }

    pub async fn load_persons(&self) {
        if let Ok(v) = self.api.get::<Vec<Person>>("/api/persons").await {
            if self.persons.with_untracked(|p| *p != v) {
                self.persons.set(v);
            }
        }
    }

    pub async fn load_work(&self) {
        if let Ok(v) = self.api.get::<Option<WorkTime>>("/api/work-times/running").await {
            if self.work.with_untracked(|w| *w != v) {
                self.work.set(v);
            }
        }
    }

    pub async fn load_projects(&self) {
        if let Ok(v) = self.api.get::<Vec<Project>>("/api/projects").await {
            if self.projects.with_untracked(|p| *p != v) {
                self.projects.set(v);
            }
        }
    }

    pub fn person_name(&self, id: i64) -> Option<String> {
        self.persons.with(|v| v.iter().find(|p| p.id == id).map(|p| p.data.name.clone()))
    }

    /// Schläge und Tiere neu laden
    pub async fn load_farm(&self) {
        if let Ok(v) = self.api.get::<Vec<FarmObject>>("/api/farm").await {
            if v != self.farm.get_untracked() {
                self.farm.set(v);
            }
        }
        self.load_hit().await;
    }

    /// Darf Einstellungen, Sicherung und Benutzer ändern
    pub fn is_admin(&self) -> bool {
        self.me.with_untracked(|m| m.admin)
    }

    /// Sieht nur ausgewählte Sammlungen, keinen Eingang
    pub fn is_scoped(&self) -> bool {
        self.me.with_untracked(|m| m.scoped)
    }

    /// Darf in diese Sammlung ablegen (`None` = Eingang)?
    pub fn can_file(&self, collection: Option<i64>) -> bool {
        match collection {
            Some(id) => self.collections.with(|cs| !cs.iter().any(|x| x.id == id && x.read_only)),
            None => !self.is_scoped(),
        }
    }

    /// Stand des HI-Tier-Abrufs (für den Hinweis bei Fehlern)
    pub async fn load_hit(&self) {
        if !self.is_admin() {
            return;
        }
        if let Ok(v) = self.api.get::<shared::HitSettings>("/api/farm/hit").await {
            if self.hit.with_untracked(|h| h.as_ref() != Some(&v)) {
                self.hit.set(Some(v));
            }
        }
    }

    /// Fehler des letzten täglichen HI-Tier-Abrufs, solange er nicht weggeklickt ist:
    /// (Zeitpunkt, Meldung)
    pub fn hit_problem(&self) -> Option<(i64, String)> {
        if !self.features.with(|f| f.farm) {
            return None;
        }
        self.hit.with(|h| {
            let h = h.as_ref()?;
            let at = h.auto_last_run?;
            let dismissed = crate::api::load(HIT_DISMISSED_KEY).and_then(|v| v.parse::<i64>().ok());
            (h.auto && !h.auto_error.is_empty() && dismissed != Some(at)).then(|| (at, h.auto_error.clone()))
        })
    }

    /// Name eines Schlags bzw. Tiers (mit Nummer)
    pub fn farm_label(&self, id: i64) -> String {
        self.farm.with_untracked(|v| v.iter().find(|o| o.id == id).map(FarmObject::label)).unwrap_or_default()
    }

    fn query_string(&self, offset: usize) -> String {
        self.list_query(PAGE, offset)
    }

    /// Abfrage der angezeigten Liste (Suche, Sammlung, Filter, Sortierung) für `/api/documents`
    pub fn list_query(&self, limit: usize, offset: usize) -> String {
        let mut parts = vec![format!("limit={limit}"), format!("offset={offset}")];
        let enc = |s: &str| String::from(js_sys::encode_uri_component(s));
        let q = self.query.get_untracked();
        if !q.trim().is_empty() {
            parts.push(format!("q={}", enc(&q)));
        }
        if let Some(c) = self.collection.get_untracked() {
            parts.push(format!("collections={c}"));
            if !self.include_sub.get_untracked() {
                parts.push("direct=true".into());
            }
        }
        let tags = self.tag_filter.get_untracked();
        if !tags.is_empty() {
            parts.push(format!(
                "tags={}",
                tags.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(",")
            ));
        }
        let farm = self.farm_filter.get_untracked();
        if !farm.is_empty() {
            parts.push(format!("farm={}", farm.iter().map(i64::to_string).collect::<Vec<_>>().join(",")));
        }
        let persons = self.person_filter.get_untracked();
        if !persons.is_empty() {
            parts.push(format!("persons={}", persons.iter().map(i64::to_string).collect::<Vec<_>>().join(",")));
        }
        let k = self.kind.get_untracked();
        if !k.is_empty() {
            parts.push(format!("kind={k}"));
        }
        // Beim Stöbern erscheinen Unterdokumente unter ihrem Dokument; bei
        // Suche oder Filter nach Dateiart/Tag/Schlag/Tier/Person einzeln
        if q.trim().is_empty() && k.is_empty() && tags.is_empty() && farm.is_empty() && persons.is_empty() {
            parts.push("hide_children=true".into());
        }
        if self.unfiled.get_untracked() {
            parts.push("unfiled=true".into());
        }
        let s = self.sort.get_untracked();
        if !s.is_empty() {
            parts.push(format!("sort={s}"));
        }
        parts.join("&")
    }

    /// Suche ausführen. `append`: nächste Seite anhängen.
    pub fn search(&self, append: bool) {
        spawn_local(self.search_task(append));
    }

    /// Wie `search`; fertig, sobald die Antwort da ist
    pub fn search_task(&self, append: bool) -> impl Future<Output = ()> + use<> {
        let c = *self;
        let offset = if append { c.results.get_untracked().len() } else { 0 };
        let qs = c.query_string(offset);
        c.request_seq.update(|s| *s += 1);
        let seq = c.request_seq.get_untracked();
        c.loading.set(true);
        async move {
            let res = c.api.get::<ListResponse>(&format!("/api/documents?{qs}")).await;
            // Veraltete Antworten (schnelles Tippen) verwerfen
            if c.request_seq.get_untracked() != seq {
                return;
            }
            c.loading.set(false);
            match res {
                Ok(r) => {
                    c.total.set(r.total);
                    c.took_ms.set(r.took_ms);
                    c.fuzzy.set(r.fuzzy);
                    if append {
                        c.results.update(|v| v.extend(r.items));
                    } else {
                        c.results.set(r.items);
                    }
                }
                Err(e) => c.notify(e, true),
            }
        }
    }

    /// Pfad einer Sammlung, einmalig gelesen (Meldungen, Dialoge)
    pub fn collection_name(&self, id: i64) -> String {
        self.collections.with_untracked(|cs| collection_path(cs, id))
    }

    /// Wie `collection_name`, für die Anzeige: folgt Änderungen, auch wenn die
    /// Sammlungen erst nach den Dokumenten geladen sind
    pub fn collection_label(&self, id: i64) -> String {
        self.collections.with(|cs| collection_path(cs, id))
    }
}

/// "Eltern / Kind / Enkel"
pub fn collection_path(cs: &[Collection], id: i64) -> String {
    let mut parts = Vec::new();
    let mut cur = Some(id);
    let mut guard = 0;
    while let Some(c) = cur {
        let Some(col) = cs.iter().find(|x| x.id == c) else { break };
        parts.push(col.name.clone());
        cur = col.parent_id;
        guard += 1;
        if guard > 32 {
            break;
        }
    }
    parts.reverse();
    parts.join(" / ")
}

/// Öffentlicher Link einer Freigabe
pub fn share_url(c: &Ctx, token: &str) -> String {
    let base = c.api.base.get_untracked();
    let base = if base.is_empty() { window().location().origin().unwrap_or_default() } else { base };
    format!("{base}/s/{token}")
}

pub fn ctx() -> Ctx {
    expect_context::<Ctx>()
}
