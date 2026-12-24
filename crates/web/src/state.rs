// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

use std::collections::HashSet;

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{Collection, DocumentSummary, FarmObject, Features, ListResponse, Stats, Tag};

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

/// Reiter im Bereich „Betrieb“ (Teil der Adresse `#/betrieb/<reiter>`)
pub const FARM_TABS: [&str; 3] = ["schlaege", "tiere", "austausch"];

#[derive(Clone, Copy)]
pub struct Ctx {
    pub api: Api,
    pub collections: RwSignal<Vec<Collection>>,
    pub tags: RwSignal<Vec<Tag>>,
    /// Landwirtschaft: Schläge und Tiere (auch abgegebene)
    pub farm: RwSignal<Vec<FarmObject>>,
    pub stats: RwSignal<Stats>,

    pub query: RwSignal<String>,
    pub collection: RwSignal<Option<i64>>,
    /// Bei gewählter Sammlung auch Dokumente aus Untersammlungen zeigen
    pub include_sub: RwSignal<bool>,
    pub tag_filter: RwSignal<Vec<i64>>,
    /// Filter nach Schlägen bzw. Tieren (UND-verknüpft)
    pub farm_filter: RwSignal<Vec<i64>>,
    pub kind: RwSignal<String>,
    pub unfiled: RwSignal<bool>,
    pub sort: RwSignal<String>,

    pub results: RwSignal<Vec<DocumentSummary>>,
    pub total: RwSignal<u64>,
    pub took_ms: RwSignal<f64>,
    pub fuzzy: RwSignal<bool>,
    pub loading: RwSignal<bool>,
    pub request_seq: RwSignal<u32>,

    pub selected: RwSignal<Option<i64>>,
    pub checked: RwSignal<HashSet<i64>>,
    pub uploads: RwSignal<Vec<UploadItem>>,
    pub toast: RwSignal<Option<(String, bool)>>,
    pub show_settings: RwSignal<bool>,
    /// Übersicht (Dashboard) statt der Dokumentliste
    pub dashboard: RwSignal<bool>,
    /// Bei `dashboard`: die Betriebs-Übersicht (Schläge und Tiere) statt der allgemeinen
    pub farm_dashboard: RwSignal<bool>,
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
            collections: RwSignal::new(Vec::new()),
            tags: RwSignal::new(Vec::new()),
            farm: RwSignal::new(Vec::new()),
            stats: RwSignal::new(Stats::default()),
            query: RwSignal::new(String::new()),
            collection: RwSignal::new(None),
            include_sub: RwSignal::new(false),
            tag_filter: RwSignal::new(Vec::new()),
            farm_filter: RwSignal::new(Vec::new()),
            kind: RwSignal::new(String::new()),
            unfiled: RwSignal::new(false),
            sort: RwSignal::new(String::new()),
            results: RwSignal::new(Vec::new()),
            total: RwSignal::new(0),
            took_ms: RwSignal::new(0.0),
            fuzzy: RwSignal::new(false),
            loading: RwSignal::new(false),
            request_seq: RwSignal::new(0),
            selected: RwSignal::new(None),
            checked: RwSignal::new(HashSet::new()),
            uploads: RwSignal::new(Vec::new()),
            toast: RwSignal::new(None),
            show_settings: RwSignal::new(false),
            dashboard: RwSignal::new(false),
            farm_dashboard: RwSignal::new(false),
            farm_tab: RwSignal::new(String::new()),
            hit: RwSignal::new(None),
            update: RwSignal::new(None),
            update_dismissed: RwSignal::new(false),
            refresh: RwSignal::new(0),
            detail_refresh: RwSignal::new(0),
            features: RwSignal::new(Features::default()),
            share_target: RwSignal::new(None),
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
        self.farm_dashboard.set(true);
        self.dashboard.set(true);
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
        });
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

    /// Stand des HI-Tier-Abrufs (für den Hinweis bei Fehlern)
    pub async fn load_hit(&self) {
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
        let k = self.kind.get_untracked();
        if !k.is_empty() {
            parts.push(format!("kind={k}"));
        }
        // Beim Stöbern erscheinen Unterdokumente unter ihrem Dokument; bei
        // Suche oder Filter nach Dateiart/Tag/Schlag/Tier einzeln
        if q.trim().is_empty() && k.is_empty() && tags.is_empty() && farm.is_empty() {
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
        let c = *self;
        let offset = if append { c.results.get_untracked().len() } else { 0 };
        let qs = c.query_string(offset);
        c.request_seq.update(|s| *s += 1);
        let seq = c.request_seq.get_untracked();
        c.loading.set(true);
        spawn_local(async move {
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
        });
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
