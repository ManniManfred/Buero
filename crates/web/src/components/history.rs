// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Verlauf: wer wann was geändert hat – je Dokument, Aufgabe und Vertrag zum Aufklappen,
//! alles zusammen unter Einstellungen → Verlauf (nur Verwalter).

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{Change, ChangeList};

use crate::components::bank::money;
use crate::components::contracts::interval;
use crate::components::todos::repeat_label;
use crate::state::ctx;
use crate::util::{format_date, format_ts};

const KINDS: [(&str, &str); 11] = [
    ("document", "Dokumente"),
    ("collection", "Sammlungen"),
    ("tag", "Tags"),
    ("farm", "Schläge und Tiere"),
    ("person", "Personen"),
    ("todo", "Aufgaben"),
    ("user", "Benutzer"),
    ("work_time", "Arbeitszeiten"),
    ("project", "Projekte"),
    ("contract", "Verträge"),
    ("bank", "Bankzugänge"),
];

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "document" => "Dokument",
        "collection" => "Sammlung",
        "tag" => "Tag",
        "farm" => "Schlag/Tier",
        "person" => "Person",
        "todo" => "Aufgabe",
        "todo_list" => "Aufgabenliste",
        "user" => "Benutzer",
        "work_time" => "Arbeitszeit",
        "project" => "Projekt",
        "contract" => "Vertrag",
        "bank" => "Bankzugang",
        _ => "",
    }
}

/// Die Änderung in Worten, z. B. `Titel: „Scan“ → „Rechnung“`
fn text(c: &Change) -> String {
    let on = c.new.is_some();
    let pick = |a: &str, b: &str| if on { a } else { b }.to_string();
    let (label, member) = match c.field.as_str() {
        "created" if c.kind == "document" => return format!("Hinzugefügt: {}", c.new.as_deref().unwrap_or("")),
        "created" => return "Angelegt".into(),
        "deleted" if c.kind == "document" => return "Endgültig gelöscht".into(),
        "deleted" => return "Gelöscht".into(),
        "version" => return format!("Neue Version {}", c.new.as_deref().unwrap_or("")),
        "trashed" => return "In den Papierkorb gelegt".into(),
        "restored" => return "Aus dem Papierkorb geholt".into(),
        "private" if c.kind == "todo" => return "In eine private Liste verschoben".into(),
        "private" => return "Privat gemacht".into(),
        "shared" if c.kind == "todo" => return "Aus einer privaten Liste geholt".into(),
        "shared" => return "Für alle geteilt".into(),
        "note" => return "Notiz geändert".into(),
        "steps" => return "Teilschritte geändert".into(),
        "password" => return "Passwort geändert".into(),
        "login" => return "Anmeldename geändert, gespeicherte PIN gelöscht".into(),
        "pin" => return pick("PIN gespeichert", "Gespeicherte PIN gelöscht"),
        "tan" => return "TAN-Verfahren geändert".into(),
        "auto" => return pick("Täglicher Abruf eingeschaltet", "Täglicher Abruf ausgeschaltet"),
        "starred" => return pick("Mit Stern markiert", "Stern entfernt"),
        "done" => return pick("Erledigt", "Wieder geöffnet"),
        "archived" if c.kind == "project" => return pick("Abgeschlossen", "Wieder geöffnet"),
        "archived" => return pick("Archiviert", "Wieder aktiv"),
        "locked" => return pick("Für den KI-Zugang gesperrt", "Für den KI-Zugang freigegeben"),
        "share" => return pick("Freigabelink angelegt", "Freigabelink gelöscht"),
        "admin" => return pick("Zum Verwalter gemacht", "Kein Verwalter mehr"),
        "blocked" => return pick("Gesperrt", "Entsperrt"),
        "scoped" => return pick("Auf ausgewählte Sammlungen eingeschränkt", "Sieht wieder alle Sammlungen"),
        "title" => ("Titel", false),
        "name" => ("Name", false),
        "date" => ("Datum", false),
        "due" => ("Fällig", false),
        "start" | "start_date" => ("Beginn", false),
        "end" | "end_date" => ("Ende", false),
        "cancel_by" => ("Kündigen bis", false),
        "partner" => ("Vertragspartner", false),
        "amount" => ("Betrag", false),
        "months" => ("Zahlung", false),
        "rule" => ("Erkennungsmerkmal", true),
        "pause" => ("Pause", false),
        "project" => ("Projekt", false),
        "remind" => ("Erinnerung", false),
        "repeat" => ("Wiederholung", false),
        "list" => ("Liste", false),
        "group" => ("Gruppe", false),
        "column" => ("Spalte", false),
        "assignee" => ("Zuständig", false),
        "number" => ("Nummer", false),
        "area" => ("Fläche", false),
        "crop" => ("Kultur", false),
        "species" => ("Tierart", false),
        "sex" => ("Geschlecht", false),
        "birth_date" => ("Geburtsdatum", false),
        "collection" => ("Sammlung", true),
        "tag" => ("Tag", true),
        "farm" => ("Schlag/Tier", true),
        "person" => ("Person", true),
        "contract" => ("Vertrag", true),
        "account" => ("Konto", true),
        "user" => ("Gekoppelter Benutzer", false),
        "email" => ("E-Mail", false),
        "phone" => ("Telefon", false),
        "address" => ("Anschrift", false),
        "attributes" => ("Weitere Angaben", false),
        "document" => ("Dokument", true),
        "related" => ("Verweis auf", true),
        "parent" => ("Übergeordnetes Dokument", true),
        "in" => ("Übergeordnete Sammlung", true),
        other => (other, false),
    };
    let value = |v: &String| match c.field.as_str() {
        "date" | "due" | "birth_date" | "start_date" | "end_date" | "cancel_by" => format_date(v),
        "amount" => v.parse().map_or_else(|_| v.clone(), |a| money(a, "EUR")),
        "months" => v.parse().map_or_else(|_| v.clone(), interval),
        "remind" => crate::util::format_minute(v),
        "repeat" => repeat_label(v),
        _ => format!("„{v}“"),
    };
    match (&c.old, &c.new) {
        (Some(o), Some(n)) => format!("{label}: {} → {}", value(o), value(n)),
        (None, Some(n)) if member => format!("{label} {} hinzugefügt", value(n)),
        (Some(o), None) if member => format!("{label} {} entfernt", value(o)),
        (None, Some(n)) => format!("{label}: {}", value(n)),
        (Some(o), None) => format!("{label} entfernt (war {})", value(o)),
        (None, None) => format!("{label} geändert"),
    }
}

/// Aufeinanderfolgende Einträge derselben Änderung (gleiche Zeit, Person und Sache) zusammenfassen
fn groups(list: &[Change]) -> Vec<&[Change]> {
    list.chunk_by(|a, b| (a.at, &a.actor, &a.kind, a.object_id) == (b.at, &b.actor, &b.kind, b.object_id)).collect()
}

fn lines(group: &[Change]) -> impl IntoView {
    // Innerhalb einer Änderung in der Reihenfolge des Eintragens
    group.iter().rev().map(|c| view! { <div class="change-text">{text(c)}</div> }).collect_view()
}

/// Verlauf eines Dokuments, einer Aufgabe oder eines Vertrags; geladen wird erst beim Aufklappen
#[component]
pub fn HistorySection(#[prop(into)] url: String) -> impl IntoView {
    let c = ctx();
    let list = RwSignal::new(None::<Result<Vec<Change>, String>>);
    let load = move |ev: leptos::ev::Event| {
        if !event_target::<web_sys::Element>(&ev).has_attribute("open") {
            return;
        }
        let url = url.clone();
        spawn_local(async move {
            let _ = list.try_set(Some(c.api.get::<Vec<Change>>(&url).await));
        });
    };
    view! {
        <details class="history" on:toggle=load>
            <summary>"Verlauf"</summary>
            {move || list.with(|l| match l {
                None => view! { <p class="muted small">"Lade…"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="muted small">{e.clone()}</p> }.into_any(),
                Some(Ok(v)) if v.is_empty() => view! { <p class="muted small">"Noch keine Änderungen aufgezeichnet."</p> }.into_any(),
                Some(Ok(v)) => view! {
                    <ul class="change-list">
                        {groups(v).into_iter().map(|g| view! {
                            <li>
                                <div class="muted small">{format!("{} · {}", format_ts(g[0].at), g[0].actor)}</div>
                                {lines(g)}
                            </li>
                        }).collect_view()}
                    </ul>
                }.into_any(),
            })}
        </details>
    }
}

/// Einstellungen → Verlauf
#[component]
pub fn HistoryPane() -> impl IntoView {
    let c = ctx();
    let data = RwSignal::new(ChangeList::default());
    let loading = RwSignal::new(true);
    let (query, actor, kind) = (RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()));
    // Antworten auf überholte Anfragen verwerfen
    let run = StoredValue::new(0u32);
    let load = move |more: bool| {
        let n = run.get_value() + 1;
        run.set_value(n);
        loading.set(true);
        let before = if more { data.with_untracked(|d| d.items.last().map_or(0, |x| x.id)) } else { 0 };
        let enc = |s: RwSignal<String>| String::from(js_sys::encode_uri_component(&s.get_untracked()));
        let url = format!("/api/history?before={before}&q={}&actor={}&kind={}", enc(query), enc(actor), enc(kind));
        spawn_local(async move {
            let r = c.api.get::<ChangeList>(&url).await;
            if run.try_get_value() != Some(n) {
                return;
            }
            loading.set(false);
            match r {
                Ok(mut new) => data.update(|d| {
                    if more {
                        let mut items = std::mem::take(&mut d.items);
                        items.append(&mut new.items);
                        new.items = items;
                    }
                    *d = new;
                }),
                Err(e) => c.notify(e, true),
            }
        });
    };
    load(false);
    let actors = Memo::new(move |_| data.with(|d| d.actors.clone()));
    let open = move |k: &str, id: i64| match k {
        "document" => {
            c.show_settings.set(false);
            c.selected.set(Some(id));
        }
        _ => {
            c.show_settings.set(false);
            c.todo.set(Some(id));
        }
    };
    view! {
        <h3>"Verlauf"</h3>
        <p class="muted small">
            "Wer wann was geändert hat: Dokumente, Sammlungen, Tags, Schläge und Tiere, Aufgaben, Verträge, Bankzugänge und Benutzer, auch über Laufwerk, "
            "KI-Zugang und Postfächer. Notizen, Teilschritte, Passwörter und PINs stehen nur als „geändert“ darin, private Aufgabenlisten gar nicht. "
            "Dokumente, Aufgaben und Verträge zeigen ihren Verlauf auch selbst, für alle, die sie sehen."
        </p>
        <div class="change-filter">
            <input type="search" placeholder="Name suchen" aria-label="Name suchen" prop:value=move || query.get()
                on:input=move |ev| { query.set(event_target_value(&ev)); load(false); } />
            <select aria-label="Wer" on:change=move |ev| { actor.set(event_target_value(&ev)); load(false); }>
                <option value="">"Alle Personen"</option>
                {move || actors.get().into_iter().map(|a| view! {
                    <option value=a.clone() prop:selected=actor.get_untracked() == a>{a.clone()}</option>
                }).collect_view()}
            </select>
            <select aria-label="Was" on:change=move |ev| { kind.set(event_target_value(&ev)); load(false); }>
                <option value="">"Alles"</option>
                {KINDS.iter().map(|(k, l)| view! { <option value=*k>{*l}</option> }).collect_view()}
            </select>
        </div>
        <ul class="change-list">
            {move || data.with(|d| groups(&d.items).into_iter().map(|g| {
                let (k, id) = (g[0].kind.clone(), g[0].object_id);
                let gone = g.iter().any(|x| matches!(x.field.as_str(), "deleted" | "trashed" | "private"));
                let title = format!("{} „{}“", kind_label(&k), g[0].title);
                view! {
                    <li>
                        <div class="muted small">{format!("{} · {}", format_ts(g[0].at), g[0].actor)}</div>
                        {if !gone && matches!(k.as_str(), "document" | "todo") {
                            view! { <button type="button" class="link change-title" on:click=move |_| open(&k, id)>{title}</button> }.into_any()
                        } else {
                            view! { <div class="change-title">{title}</div> }.into_any()
                        }}
                        {lines(g)}
                    </li>
                }
            }).collect_view())}
        </ul>
        {move || (data.with(|d| d.items.is_empty())).then(|| view! {
            <p class="muted small">{if loading.get() { "Lade…" } else { "Keine Änderungen gefunden." }}</p>
        })}
        <Show when=move || data.with(|d| d.more)>
            <div class="button-row"><button disabled=move || loading.get() on:click=move |_| load(true)>"Ältere anzeigen"</button></div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(kind: &str, field: &str, old: Option<&str>, new: Option<&str>) -> Change {
        Change { kind: kind.into(), field: field.into(), old: old.map(Into::into), new: new.map(Into::into), ..Default::default() }
    }

    #[test]
    fn texts() {
        for (kind, field, old, new, want) in [
            ("document", "title", Some("Scan"), Some("Rechnung"), "Titel: „Scan“ → „Rechnung“"),
            ("document", "date", None, Some("2026-03-01"), "Datum: 01.03.2026"),
            ("document", "date", Some("2026-03-01"), None, "Datum entfernt (war 01.03.2026)"),
            ("document", "collection", None, Some("Steuer"), "Sammlung „Steuer“ hinzugefügt"),
            ("document", "tag", Some("offen"), None, "Tag „offen“ entfernt"),
            ("document", "note", None, None, "Notiz geändert"),
            ("todo", "done", None, Some(""), "Erledigt"),
            ("todo", "done", Some(""), None, "Wieder geöffnet"),
            ("todo", "repeat", None, Some("3w"), "Wiederholung: Alle 3 Wochen"),
            ("todo", "remind", None, Some("2026-03-04T09:30"), "Erinnerung: 04.03.2026, 09:30"),
            ("contract", "cancel_by", Some("2026-11-30"), Some("2027-11-30"), "Kündigen bis: 30.11.2026 → 30.11.2027"),
            ("contract", "months", Some("1"), Some("12"), "Zahlung: monatlich → jährlich"),
            ("contract", "rule", None, Some("M-17"), "Erkennungsmerkmal „M-17“ hinzugefügt"),
            ("bank", "auto", None, Some(""), "Täglicher Abruf eingeschaltet"),
            ("bank", "pin", None, None, "Gespeicherte PIN gelöscht"),
            ("user", "collection", Some("A (nur lesen)"), Some("A (bearbeiten)"), "Sammlung: „A (nur lesen)“ → „A (bearbeiten)“"),
        ] {
            assert_eq!(text(&change(kind, field, old, new)), want);
        }
    }

    #[test]
    fn same_change_is_one_group() {
        let e = |at, object_id| Change { at, object_id, ..Default::default() };
        let v = [e(5, 1), e(5, 1), e(5, 2), e(4, 2)];
        assert_eq!(groups(&v).iter().map(|g| g.len()).collect::<Vec<_>>(), [2, 1, 1]);
    }
}
