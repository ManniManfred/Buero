// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Browser-Verlauf für die Navigation innerhalb der Oberfläche: Die Ansicht
//! steht in der Adresse (`#/sammlung/12/dokument/345?q=…`), jeder Wechsel legt
//! einen Verlaufseintrag an, „Zurück“ / „Vor“ stellt die Ansicht wieder her.
//! Lesezeichen und Neuladen landen an derselben Stelle.
//!
//! Aufbau der Adresse (Teile in dieser Reihenfolge, alle optional):
//! `#/uebersicht`, `#/papierkorb`, `#/konten`, `#/vertraege`, `#/personen`, `#/strom`, `#/arbeitszeit`, `#/aufgaben/<ansicht>` (`mein-tag`, `mir`, `wichtig`, `geplant`, `alle`, `liste/<id>`, `board/<id>`) bzw. `#/betrieb[/schlaege|/tiere|/austausch]` (Bereich Betrieb) · `/eingang` · `/sammlung/<id>` · `/dokument/<id>` · `/aufgabe/<id>` ·
//! `/text/<id>` · `/office/<id>` · `/craft/<id>` · `/tupfer/<id>` · `/noten/<id>` · `/diashow/<id>` · `/einstellungen` · `/scannen`,
//! dahinter `?q=…&tags=1,2&bezug=3,4&person=5&art=pdf&sort=…&unter=1` (`bezug`: Schläge bzw. Tiere).
//! Zu `/text/<id>` gehört `ansicht=vorschau` bzw. `ansicht=beides` (Markdown; ohne Angabe nur der Text).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use leptos::prelude::*;
use wasm_bindgen::JsValue;

use crate::state::Ctx;

#[derive(Clone, Debug, Default, PartialEq)]
struct Route {
    dashboard: bool,
    /// Betriebs-Übersicht statt der allgemeinen (nur mit `dashboard`)
    farm_dashboard: bool,
    /// Papierkorb statt der Übersicht (nur mit `dashboard`)
    trash: bool,
    /// Einer der Bereiche [`crate::state::AREAS`] (nur mit `dashboard`)
    area: String,
    /// Ansicht im Bereich Aufgaben (nur mit `dashboard`; leer = nicht offen)
    todo_tab: String,
    /// Reiter im Bereich Betrieb (leer = Übersicht)
    farm_tab: String,
    // Liste (in der Übersicht nicht Teil der Adresse)
    unfiled: bool,
    collection: Option<i64>,
    include_sub: bool,
    query: String,
    tags: Vec<i64>,
    farm: Vec<i64>,
    persons: Vec<i64>,
    kind: String,
    sort: String,
    // Ebenen darüber
    doc: Option<i64>,
    todo: Option<i64>,
    text: Option<i64>,
    /// Ansicht im Markdown-Editor (nur mit `text`; leer = nur Text)
    text_view: String,
    office: Option<i64>,
    craft: Option<i64>,
    tupfer: Option<i64>,
    noten: Option<i64>,
    diashow: Option<i64>,
    settings: bool,
    scan: bool,
    todo_photo: bool,
}

impl Route {
    /// Aktuelle Ansicht (liest die Signale reaktiv)
    fn current(c: &Ctx) -> Self {
        let dashboard = c.dashboard.get();
        let mut r = Route {
            dashboard,
            farm_dashboard: dashboard && c.farm_dashboard.get(),
            trash: dashboard && c.trash.get(),
            area: if dashboard { c.area.get() } else { String::new() },
            todo_tab: if dashboard { c.todo_tab.get() } else { String::new() },
            farm_tab: if dashboard && c.farm_dashboard.get() { c.farm_tab.get() } else { String::new() },
            doc: c.selected.get(),
            todo: c.todo.get(),
            text: c.text_doc.get(),
            text_view: if c.text_doc.get().is_some() { c.text_view.get() } else { String::new() },
            office: c.office_doc.get(),
            craft: c.craft_doc.get(),
            tupfer: c.tupfer_doc.get(),
            noten: c.noten.get(),
            diashow: c.diashow.get(),
            settings: c.show_settings.get(),
            scan: c.scan.get(),
            todo_photo: c.todo_photo.get(),
            ..Default::default()
        };
        if !dashboard {
            r.unfiled = c.unfiled.get();
            r.collection = c.collection.get();
            r.include_sub = r.collection.is_some() && c.include_sub.get();
            r.query = c.query.get().trim().to_string();
            r.tags = c.tag_filter.get();
            r.farm = c.farm_filter.get();
            r.persons = c.person_filter.get();
            r.kind = c.kind.get();
            r.sort = c.sort.get();
        }
        r
    }

    /// Ohne die Ebenen (Detailansicht, Editoren, Einstellungen, Scanner)
    fn base(&self) -> Self {
        Route { doc: None, todo: None, text: None, text_view: String::new(), office: None, craft: None, tupfer: None, noten: None, diashow: None, settings: false, scan: false, todo_photo: false, ..self.clone() }
    }

    /// `self` entsteht aus `old` nur durch Schließen von Ebenen
    fn closes_layers_of(&self, old: &Route) -> bool {
        fn sub<T: PartialEq>(new: &Option<T>, old: &Option<T>) -> bool {
            new.is_none() || new == old
        }
        self != old
            && self.base() == old.base()
            && sub(&self.doc, &old.doc)
            && sub(&self.todo, &old.todo)
            && sub(&self.text, &old.text)
            && (self.text.is_none() || self.text_view == old.text_view)
            && sub(&self.office, &old.office)
            && sub(&self.craft, &old.craft)
            && sub(&self.tupfer, &old.tupfer)
            && sub(&self.noten, &old.noten)
            && sub(&self.diashow, &old.diashow)
            && (!self.settings || old.settings)
            && (!self.scan || old.scan)
            && (!self.todo_photo || old.todo_photo)
    }

    /// Schließt eine Ebene, die vor dem Schließen nachfragen kann
    fn closes_guarded_layer_of(&self, old: &Route) -> bool {
        (old.text.is_some() && self.text != old.text)
            || (old.office.is_some() && self.office != old.office)
            || (old.craft.is_some() && self.craft != old.craft)
            || (old.tupfer.is_some() && self.tupfer != old.tupfer)
            || (old.scan && !self.scan)
    }

    fn to_hash(&self) -> String {
        let mut h = String::from("#/");
        let mut seg = |s: String| {
            if h.len() > 2 {
                h.push('/');
            }
            h.push_str(&s);
        };
        if self.dashboard {
            seg(if !self.todo_tab.is_empty() { format!("aufgaben/{}", self.todo_tab) } else if self.trash { "papierkorb".into() } else if !self.area.is_empty() { self.area.clone() } else if self.farm_dashboard { "betrieb".into() } else { "uebersicht".into() });
            if self.farm_dashboard && !self.farm_tab.is_empty() {
                seg(self.farm_tab.clone());
            }
        }
        if self.unfiled {
            seg("eingang".into());
        }
        let ids = [
            ("sammlung", self.collection),
            ("dokument", self.doc),
            ("aufgabe", self.todo),
            ("text", self.text),
            ("office", self.office),
            ("craft", self.craft),
            ("tupfer", self.tupfer),
            ("noten", self.noten),
            ("diashow", self.diashow),
        ];
        for (name, id) in ids {
            if let Some(id) = id {
                seg(format!("{name}/{id}"));
            }
        }
        if self.settings {
            seg("einstellungen".into());
        }
        if self.scan {
            seg("scannen".into());
        }
        if self.todo_photo {
            seg("foto".into());
        }

        let enc = |s: &str| String::from(js_sys::encode_uri_component(s));
        let mut q = Vec::new();
        if !self.query.is_empty() {
            q.push(format!("q={}", enc(&self.query)));
        }
        if !self.tags.is_empty() {
            q.push(format!("tags={}", self.tags.iter().map(i64::to_string).collect::<Vec<_>>().join(",")));
        }
        if !self.farm.is_empty() {
            q.push(format!("bezug={}", self.farm.iter().map(i64::to_string).collect::<Vec<_>>().join(",")));
        }
        if !self.persons.is_empty() {
            q.push(format!("person={}", self.persons.iter().map(i64::to_string).collect::<Vec<_>>().join(",")));
        }
        if !self.kind.is_empty() {
            q.push(format!("art={}", enc(&self.kind)));
        }
        if !self.sort.is_empty() {
            q.push(format!("sort={}", enc(&self.sort)));
        }
        if self.include_sub {
            q.push("unter=1".into());
        }
        if !self.text_view.is_empty() {
            q.push(format!("ansicht={}", self.text_view));
        }
        if !q.is_empty() {
            h.push('?');
            h.push_str(&q.join("&"));
        }
        h
    }

    fn parse(hash: &str) -> Self {
        let hash = hash.trim_start_matches('#');
        let (path, query) = hash.split_once('?').unwrap_or((hash, ""));
        let mut r = Route::default();
        let mut parts = path.split('/').filter(|s| !s.is_empty()).peekable();
        while let Some(p) = parts.next() {
            let mut id = || parts.next().and_then(|s| s.parse::<i64>().ok());
            match p {
                "uebersicht" => r.dashboard = true,
                "papierkorb" => {
                    r.dashboard = true;
                    r.trash = true;
                }
                area if crate::state::AREAS.contains(&area) => {
                    r.dashboard = true;
                    r.area = area.to_string();
                }
                "betrieb" => {
                    r.dashboard = true;
                    r.farm_dashboard = true;
                    if let Some(tab) = parts.next_if(|t| crate::state::FARM_TABS.contains(t)) {
                        r.farm_tab = tab.to_string();
                    }
                }
                "aufgaben" => {
                    r.dashboard = true;
                    r.todo_tab = crate::state::TODO_TABS[0].into();
                    if let Some(tab) = parts.next_if(|t| crate::state::TODO_TABS.contains(t)) {
                        r.todo_tab = tab.into();
                    } else if let Some(view) = parts.next_if(|t| matches!(*t, "liste" | "board")) {
                        if let Some(id) = parts.next().and_then(|s| s.parse::<i64>().ok()) {
                            r.todo_tab = format!("{view}/{id}");
                        }
                    }
                }
                "eingang" => r.unfiled = true,
                "einstellungen" => r.settings = true,
                "scannen" => r.scan = true,
                "foto" => r.todo_photo = true,
                "sammlung" => r.collection = id(),
                "dokument" => r.doc = id(),
                "aufgabe" => r.todo = id(),
                "text" => r.text = id(),
                "office" => r.office = id(),
                "craft" => r.craft = id(),
                "tupfer" => r.tupfer = id(),
                "noten" => r.noten = id(),
                "diashow" => r.diashow = id(),
                _ => {}
            }
        }
        let dec = |s: &str| {
            js_sys::decode_uri_component(&s.replace('+', " ")).map(String::from).unwrap_or_else(|_| s.to_string())
        };
        for kv in query.split('&') {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            match k {
                "q" => r.query = dec(v).trim().to_string(),
                "tags" => r.tags = v.split(',').filter_map(|t| t.parse().ok()).collect(),
                "bezug" => r.farm = v.split(',').filter_map(|t| t.parse().ok()).collect(),
                "person" => r.persons = v.split(',').filter_map(|t| t.parse().ok()).collect(),
                "art" => r.kind = dec(v),
                "sort" => r.sort = dec(v),
                "unter" => r.include_sub = v == "1",
                "ansicht" if matches!(v, "beides" | "vorschau") => r.text_view = v.to_string(),
                _ => {}
            }
        }
        if r.dashboard {
            // Die Übersicht hat keine Liste: Filter in der Adresse gelten nicht
            r = Route { dashboard: true, farm_dashboard: r.farm_dashboard, trash: r.trash, area: r.area.clone(), todo_tab: r.todo_tab.clone(), farm_tab: r.farm_tab.clone(), ..r.base_layers_only() };
        }
        if r.text.is_none() {
            r.text_view.clear();
        }
        if r.collection.is_none() {
            r.include_sub = false;
        }
        r
    }

    /// Nur die Ebenen übernehmen (für die Übersicht)
    fn base_layers_only(&self) -> Self {
        Route {
            doc: self.doc,
            todo: self.todo,
            text: self.text,
            text_view: self.text_view.clone(),
            office: self.office,
            craft: self.craft,
            tupfer: self.tupfer,
            noten: self.noten,
            diashow: self.diashow,
            settings: self.settings,
            scan: self.scan,
            todo_photo: self.todo_photo,
            ..Default::default()
        }
    }

    /// Ansicht in die Signale übernehmen; nur Geändertes wird gesetzt, damit
    /// nicht unnötig neu gesucht wird.
    fn apply(&self, c: &Ctx) {
        fn set<T: PartialEq + Clone + Send + Sync + 'static>(s: RwSignal<T>, v: &T) {
            if s.with_untracked(|cur| cur != v) {
                s.set(v.clone());
            }
        }
        if !self.dashboard {
            set(c.unfiled, &self.unfiled);
            set(c.collection, &self.collection);
            if self.collection.is_some() {
                set(c.include_sub, &self.include_sub);
            }
            if c.query.with_untracked(|q| q.trim() != self.query) {
                c.query.set(self.query.clone());
            }
            set(c.tag_filter, &self.tags);
            set(c.farm_filter, &self.farm);
            set(c.person_filter, &self.persons);
            set(c.kind, &self.kind);
            set(c.sort, &self.sort);
        }
        if self.dashboard {
            set(c.farm_dashboard, &self.farm_dashboard);
            set(c.trash, &self.trash);
            set(c.area, &self.area);
            set(c.todo_tab, &self.todo_tab);
            set(c.farm_tab, &self.farm_tab);
        }
        set(c.dashboard, &self.dashboard);
        set(c.selected, &self.doc);
        set(c.todo, &self.todo);
        set(c.text_view, &self.text_view);
        set(c.text_doc, &self.text);
        set(c.office_doc, &self.office);
        set(c.craft_doc, &self.craft);
        set(c.tupfer_doc, &self.tupfer);
        set(c.noten, &self.noten);
        set(c.diashow, &self.diashow);
        set(c.show_settings, &self.settings);
        set(c.scan, &self.scan);
        set(c.todo_photo, &self.todo_photo);
    }
}

fn current_hash() -> String {
    window().location().hash().unwrap_or_default()
}

/// Adresse des vorigen Eintrags, im Verlaufseintrag gespeichert (übersteht Neuladen)
fn prev_hash() -> Option<String> {
    let state = window().history().ok()?.state().ok()?;
    js_sys::Reflect::get(&state, &"prev".into()).ok()?.as_string()
}

fn state_with_prev(prev: &str) -> JsValue {
    let o = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&o, &"prev".into(), &prev.into());
    o.into()
}

fn push(hash: &str) {
    let prev = current_hash();
    if let Ok(h) = window().history() {
        let _ = h.push_state_with_url(&state_with_prev(&prev), "", Some(hash));
    }
}

fn replace(hash: &str) {
    let prev = prev_hash().unwrap_or_default();
    if let Ok(h) = window().history() {
        let _ = h.replace_state_with_url(&state_with_prev(&prev), "", Some(hash));
    }
}

/// Ebenen mit Rückfrage (ungespeicherte Änderungen, gescannte Seiten)
type Guard = Rc<dyn Fn()>;

thread_local! {
    static GUARDS: RefCell<Vec<(u32, Guard)>> = const { RefCell::new(Vec::new()) };
    static NEXT_GUARD: Cell<u32> = const { Cell::new(0) };
    /// Erwartete Adresse nach `history.back()`
    static PENDING_BACK: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Für die Lebenszeit der aufrufenden Komponente: „Zurück“ schließt die Ebene
/// nicht direkt, sondern ruft `close` (das ggf. nachfragt und dann schließt).
pub fn guard_back(close: impl Fn() + 'static) {
    let id = NEXT_GUARD.with(|n| {
        let id = n.get();
        n.set(id.wrapping_add(1));
        id
    });
    GUARDS.with(|g| g.borrow_mut().push((id, Rc::new(close))));
    on_cleanup(move || GUARDS.with(|g| g.borrow_mut().retain(|(i, _)| *i != id)));
}

fn top_guard() -> Option<Guard> {
    GUARDS.with(|g| g.borrow().last().map(|(_, f)| f.clone()))
}

/// In der Hauptansicht einmal aufrufen, bevor die Suche startet
pub fn init(c: Ctx) {
    // Ansicht aus der Adresse (Lesezeichen, Neuladen)
    let start = Route::parse(&current_hash());
    start.apply(&c);
    let route = Memo::new(move |_| Route::current(&c));
    replace(&route.get_untracked().to_hash());

    // Ansicht geändert -> Verlaufseintrag
    Effect::new(move |_| {
        let new = route.get();
        let hash = new.to_hash();
        if PENDING_BACK.with(|p| p.borrow().as_deref() == Some(hash.as_str())) {
            return;
        }
        let cur = current_hash();
        if hash == cur {
            return;
        }
        let old = Route::parse(&cur);
        if new.closes_layers_of(&old) && prev_hash().as_deref() == Some(hash.as_str()) {
            // Ebene geschlossen und vorher war genau diese Ansicht: zurückgehen,
            // statt einen neuen Eintrag anzulegen ("Zurück" öffnet sie nicht wieder)
            PENDING_BACK.with(|p| *p.borrow_mut() = Some(hash));
            if let Ok(h) = window().history() {
                let _ = h.back();
            }
        } else if new.with_query("") == old.with_query("") && !old.query.is_empty() {
            // Weitertippen in der Suche: kein Eintrag pro Buchstabe
            replace(&hash);
        } else if new.switches_song_of(&old) || new.switches_slide_of(&old) || new.switches_text_view_of(&old) {
            // Liedwechsel in der Noten-Ansicht, Bildwechsel in der Diashow bzw. andere Ansicht im
            // Markdown-Editor: „Zurück“ schließt die Ebene, statt durch die Lieder, Bilder bzw. Ansichten zu gehen
            replace(&hash);
        } else {
            push(&hash);
        }
    });

    // Zurück / Vor / Adresse von Hand geändert
    let _ = window_event_listener(leptos::ev::hashchange, move |_| {
        let hash = current_hash();
        let expected = PENDING_BACK.with(|p| p.borrow_mut().take());
        let target = Route::parse(&hash);
        let now = route.get_untracked();
        c.sidebar_open.set(false);
        c.share_target.set(None);
        c.split_doc.set(None);
        if expected.as_deref() == Some(hash.as_str()) || target == now {
            return;
        }
        if target.closes_guarded_layer_of(&now) {
            if let Some(close) = top_guard() {
                // Ebene bleibt erst einmal offen; nach dem Schließen geht es
                // über history.back() wieder hierher zurück.
                let open = now.to_hash();
                if let Ok(h) = window().history() {
                    let _ = h.push_state_with_url(&state_with_prev(&hash), "", Some(&open));
                }
                close();
                return;
            }
        }
        target.apply(&c);
    });
}

impl Route {
    fn with_query(&self, q: &str) -> Self {
        Route { query: q.to_string(), ..self.clone() }
    }

    /// Nur ein anderes Lied in der offenen Noten-Ansicht
    fn switches_song_of(&self, old: &Route) -> bool {
        self.noten.is_some() && old.noten.is_some() && Route { noten: old.noten, ..self.clone() } == *old
    }

    /// Nur eine andere Ansicht (Text, Beides, Vorschau) im offenen Markdown-Editor
    fn switches_text_view_of(&self, old: &Route) -> bool {
        self.text.is_some() && self.text_view != old.text_view && Route { text_view: old.text_view.clone(), ..self.clone() } == *old
    }

    /// Nur ein anderes Bild in der offenen Diashow
    fn switches_slide_of(&self, old: &Route) -> bool {
        self.diashow.is_some() && old.diashow.is_some() && Route { diashow: old.diashow, ..self.clone() } == *old
    }
}
