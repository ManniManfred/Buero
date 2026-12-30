// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! PDF mit mehreren am Stück gescannten Schreiben trennen: Der Server schlägt vor,
//! wo ein neues beginnt; Trennstellen, Titel und Datum lassen sich hier ändern und
//! einzelne Seiten weglassen.

use leptos::prelude::*;
use leptos::task::spawn_local;
use shared::{DocumentSummary, SplitPage, SplitPart, SplitRequest, SplitScan, SplitSuggestion, SuggestionReject};

use crate::icons::Icon;
use crate::state::ctx;

/// Seite mit dem, was daran geändert wurde. Titel und Datum gelten, wenn `start` gesetzt ist.
#[derive(Clone, PartialEq, Default)]
struct Page {
    start: bool,
    skip: bool,
    blank: bool,
    reason: String,
    title: String,
    date: String,
}

impl From<&SplitPage> for Page {
    fn from(p: &SplitPage) -> Self {
        Page { start: p.start, skip: p.blank, blank: p.blank, reason: p.reason.clone(), title: p.title.clone(), date: p.date.clone() }
    }
}

/// Seiten (Index ab 0) je Dokument, auch weggelassene
fn groups(pages: &[Page]) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = Vec::new();
    for (i, p) in pages.iter().enumerate() {
        match out.last_mut() {
            Some(g) if !p.start => g.push(i),
            _ => out.push(vec![i]),
        }
    }
    out
}

/// Was der Server anlegen soll; Dokumente ganz ohne Seiten fallen weg
fn parts(pages: &[Page]) -> Vec<SplitPart> {
    groups(pages)
        .into_iter()
        .filter_map(|g| {
            let head = &pages[g[0]];
            let kept: Vec<u32> = g.iter().filter(|i| !pages[**i].skip).map(|i| *i as u32 + 1).collect();
            (!kept.is_empty()).then(|| SplitPart {
                pages: kept,
                title: head.title.trim().to_string(),
                date: Some(head.date.clone()).filter(|d| !d.is_empty()),
            })
        })
        .collect()
}

fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

#[component]
pub fn SplitDialog(id: i64) -> impl IntoView {
    let c = ctx();
    // Antwort des Servers; bis dahin bzw. während der Texterkennung wird gewartet
    let found = RwSignal::new(None::<SplitSuggestion>);
    let waiting = RwSignal::new(false);
    let pages = RwSignal::new(Vec::<Page>::new());
    let original = RwSignal::new(Vec::<Page>::new());
    let large = RwSignal::new(None::<usize>);
    let trash = RwSignal::new(true);
    let busy = RwSignal::new(false);

    let show = move |s: &SplitSuggestion| {
        let mut list: Vec<Page> = s.pages.iter().map(Page::from).collect();
        // Lauter leere Seiten: dann doch nichts weglassen
        if list.iter().all(|p| p.skip) {
            list.iter_mut().for_each(|p| p.skip = false);
        }
        original.set(list.clone());
        pages.set(list);
        waiting.set(false);
    };
    spawn_local(async move {
        let mut reread = false;
        loop {
            match c.api.get::<SplitSuggestion>(&format!("/api/documents/{id}/split")).await {
                Ok(s) => {
                    let again = s.needs_text && !reread;
                    let wait = s.pending || again;
                    // Geschlossen, oder es geht schon ohne Vorschlag weiter
                    let skipped = found.try_with_untracked(|f| f.is_some()).is_none_or(|had| had && !waiting.get_untracked());
                    if skipped {
                        return;
                    }
                    waiting.set(wait);
                    if !wait {
                        show(&s);
                    }
                    found.set(Some(s));
                    if !wait {
                        return;
                    }
                    if again {
                        // Vor längerer Zeit erkannt: Text je Seite fehlt noch
                        reread = true;
                        if let Err(e) = c.api.send_empty::<()>("POST", &format!("/api/documents/{id}/reprocess"), None).await {
                            c.notify(e, true);
                        }
                    }
                }
                Err(e) => {
                    if found.try_with_untracked(|_| ()).is_some() {
                        c.notify(e, true);
                        c.split_doc.set(None);
                    }
                    return;
                }
            }
            crate::components::settings::sleep_ms(1500).await;
        }
    });

    let layout = Memo::new(move |_| pages.with(|p| groups(p)));
    let wanted = Memo::new(move |_| pages.with(|p| parts(p)));
    let skipped = Memo::new(move |_| pages.with(|p| p.iter().filter(|p| p.skip).count()));
    let changed = Memo::new(move |_| pages.with(|p| original.with(|o| p != o)));
    let ready = move || found.with(Option::is_some) && !waiting.get();
    let change = move |i: usize, f: &dyn Fn(&mut Page)| {
        pages.update(|p| {
            if let Some(p) = p.get_mut(i) {
                f(p);
            }
        });
    };
    let read = move |i: usize, f: fn(&Page) -> String| pages.with(|p| p.get(i).map(f).unwrap_or_default());
    let image = move |i: usize, extra: &str| {
        let v = found.with_untracked(|f| f.as_ref().map_or(0, |f| f.version));
        c.api.file_url(&format!("/api/documents/{id}/pages/{}/thumbnail?v={v}{extra}", i + 1))
    };

    let close = move || {
        if busy.get_untracked() {
            return;
        }
        if !changed.get_untracked() {
            c.split_doc.set(None);
            return;
        }
        let d = crate::dialog::confirm("Änderungen verwerfen?", "Getrennt wurde noch nichts.").ok("Verwerfen").danger();
        crate::dialog::confirm_then(d, move || c.split_doc.set(None));
    };
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "Escape" && !crate::dialog::is_open() {
            if large.get_untracked().is_some() {
                large.set(None);
            } else {
                close();
            }
        }
    });
    on_cleanup(move || keys.remove());

    let apply = move |_| {
        let Some(version) = found.with_untracked(|f| f.as_ref().map(|f| f.version)) else { return };
        let body = SplitRequest { version, parts: wanted.get_untracked(), trash_original: trash.get_untracked() };
        busy.set(true);
        spawn_local(async move {
            match c.api.send::<_, Vec<DocumentSummary>>("POST", &format!("/api/documents/{id}/split"), &body).await {
                Ok(docs) => {
                    c.notify(format!("{} angelegt", count(docs.len(), "Dokument", "Dokumente")), false);
                    if body.trash_original && c.selected.get_untracked() == Some(id) {
                        c.selected.set(None);
                    }
                    if c.split_doc.get_untracked() == Some(id) {
                        c.split_doc.set(None);
                    }
                    c.load_meta();
                    c.reload();
                }
                Err(e) => {
                    c.notify(e, true);
                    let _ = busy.try_set(false);
                }
            }
        });
    };

    let page_view = move |i: usize, first: bool| view! {
        <div class="split-page" class:skip=move || pages.with(|p| p.get(i).is_some_and(|p| p.skip))>
            {(!first).then(|| view! {
                <button type="button" class="split-cut" title=format!("Vor Seite {} trennen", i + 1) aria-label=format!("Vor Seite {} trennen", i + 1)
                    on:click=move |_| change(i, &|p| p.start = true)><Icon name="scissors" class="sm" /></button>
            })}
            <figure>
                <button type="button" class="thumb" title="Vergrößern" on:click=move |_| large.set(Some(i))>
                    <img src=image(i, "") alt=format!("Seite {}", i + 1) loading="lazy" />
                </button>
                <figcaption class="small">
                    <span>{format!("Seite {}{}", i + 1, if pages.with_untracked(|p| p.get(i).is_some_and(|p| p.blank)) { " (leer)" } else { "" })}</span>
                    {move || {
                        let skip = pages.with(|p| p.get(i).is_some_and(|p| p.skip));
                        let (icon, title) = if skip { ("plus", "Seite doch übernehmen") } else { ("trash", "Seite weglassen") };
                        view! {
                            <button type="button" class="icon" title=title on:click=move |_| change(i, &|p| p.skip = !p.skip)>
                                <Icon name=icon class="sm" />
                            </button>
                        }
                    }}
                </figcaption>
            </figure>
        </div>
    };

    let part_view = move |n: usize, g: Vec<usize>| {
        let head = g[0];
        let all = g.clone();
        let kept = Memo::new(move |_| pages.with(|p| all.iter().filter(|i| p.get(**i).is_some_and(|p| !p.skip)).count()));
        view! {
            <section class="split-part" class:off=move || kept.get() == 0>
                <div class="split-part-head">
                    <strong>{format!("Dokument {}", n + 1)}</strong>
                    <span class="muted small">
                        {move || if kept.get() == 0 { "wird nicht angelegt".to_string() } else { count(kept.get(), "Seite", "Seiten") }}
                    </span>
                    // Begründung nur, wo der Server die Trennung vorgeschlagen hat
                    <span class="muted small">{read(head, |p| p.reason.clone())}</span>
                    {(n > 0).then(|| view! {
                        <button type="button" class="link small" title="Trennung aufheben" on:click=move |_| change(head, &|p| p.start = false)>
                            "Mit vorigem verbinden"
                        </button>
                    })}
                </div>
                <div class="split-fields">
                    <input type="text" aria-label="Titel" placeholder="Titel (leer: Dateiname mit Nummer)"
                        prop:value=move || read(head, |p| p.title.clone())
                        on:input=move |ev| { let v = event_target_value(&ev); change(head, &|p| p.title = v.clone()); } />
                    <input type="date" aria-label="Dokumentdatum" title="Dokumentdatum"
                        prop:value=move || read(head, |p| p.date.clone())
                        on:change=move |ev| { let v = event_target_value(&ev); change(head, &|p| p.date = v.clone()); } />
                </div>
                <div class="split-pages">{g.iter().enumerate().map(|(k, i)| page_view(*i, k == 0)).collect_view()}</div>
            </section>
        }
    };

    view! {
        <div class="modal-bg">
            <div class="card modal split" role="dialog" aria-modal="true" aria-label="PDF trennen">
                <div class="dialog-head">
                    <h3>"In einzelne Dokumente trennen"</h3>
                    <button type="button" class="icon" title="Schließen" on:click=move |_| close()><Icon name="x" /></button>
                </div>
                <Show when=ready fallback=move || view! {
                    <div class="split-body wait">
                        {move || if waiting.get() {
                            view! {
                                <p>"Die Texterkennung liest gerade die Seiten. Danach erscheint der Vorschlag."</p>
                                <button type="button" on:click=move |_| {
                                    if let Some(s) = found.get_untracked() {
                                        show(&s);
                                    }
                                }>"Ohne Vorschlag trennen"</button>
                            }.into_any()
                        } else {
                            view! { <p class="muted">"Lade…"</p> }.into_any()
                        }}
                    </div>
                }>
                    <p class="muted small">
                        {move || if original.with(|o| groups(o).len() > 1) {
                            "Vorschlag aus dem erkannten Text, bitte prüfen. Die Schere trennt vor einer Seite."
                        } else {
                            "Keine Trennstelle erkannt. Die Schere trennt vor einer Seite."
                        }}
                        {move || original.with(|o| o.iter().any(|p| p.skip)).then_some(" Leere Seiten sind schon weggelassen; das Plus holt sie zurück.")}
                    </p>
                    <div class="split-body" inert=move || busy.get()>
                        {move || layout.get().into_iter().enumerate().map(|(n, g)| part_view(n, g)).collect_view()}
                    </div>
                    <div class="split-foot">
                        <label>
                            <input type="checkbox" prop:checked=move || trash.get() on:change=move |ev| trash.set(event_target_checked(&ev)) />
                            "Bisheriges Dokument in den Papierkorb"
                        </label>
                        {move || (skipped.get() > 0).then(|| view! { <span class="muted small">{count(skipped.get(), "Seite", "Seiten")}" weggelassen"</span> })}
                        {move || changed.get().then(|| view! {
                            <button type="button" class="link" on:click=move |_| pages.set(original.get_untracked())>"Zurücksetzen"</button>
                        })}
                        <button type="button" class="primary" on:click=apply
                            disabled=move || busy.get() || wanted.with(|w| w.is_empty() || w.len() == 1 && skipped.get() == 0)>
                            {move || if busy.get() {
                                "Trenne …".to_string()
                            } else {
                                format!("{} anlegen", count(wanted.with(Vec::len), "Dokument", "Dokumente"))
                            }}
                        </button>
                    </div>
                </Show>
            </div>
        </div>
        {move || large.get().map(|i| view! {
            <div class="split-large" title="Schließen" on:click=move |_| large.set(None)>
                <img src=image(i, "&large=1") alt=format!("Seite {}", i + 1) />
            </div>
        })}
    }
}

/// Einstellungen → Wartung: Stapel im ganzen Bestand suchen, auch in älteren Dokumenten
#[component]
pub fn ScanSection() -> impl IntoView {
    const URL: &str = "/api/admin/split-scan";
    let c = ctx();
    let state = RwSignal::new(None::<SplitScan>);
    let busy = RwSignal::new(false);
    let stopping = RwSignal::new(false);
    // Bis zum Ergebnis nachfragen
    let poll = move || async move {
        loop {
            match c.api.get::<SplitScan>(URL).await {
                Ok(s) => {
                    let running = s.running;
                    // Einstellungen geschlossen: Der Server liest allein weiter
                    if state.try_set(Some(s)).is_some() {
                        return;
                    }
                    let _ = busy.try_set(running);
                    if !running {
                        return;
                    }
                }
                Err(e) => {
                    if busy.try_set(false).is_none() {
                        c.notify(e, true);
                    }
                    return;
                }
            }
            crate::components::settings::sleep_ms(2000).await;
        }
    };
    // Läuft noch eine von vorhin?
    spawn_local(async move {
        if c.api.get::<SplitScan>(&format!("{URL}?status=1")).await.is_ok_and(|s| s.running) {
            poll().await;
        }
    });
    // Nach dem Trennen eines Funds neu laden
    Effect::new(move |prev: Option<u32>| {
        let n = c.refresh.get();
        if prev.is_some_and(|p| p != n) && !busy.get_untracked() && state.with_untracked(Option::is_some) {
            spawn_local(poll());
        }
        n
    });
    let run = move |_| {
        busy.set(true);
        stopping.set(false);
        state.set(None);
        spawn_local(async move {
            match c.api.send_empty::<()>("POST", URL, None).await {
                Ok(()) => poll().await,
                Err(e) => {
                    c.notify(e, true);
                    let _ = busy.try_set(false);
                }
            }
        });
    };
    let stop = move |_| {
        stopping.set(true);
        spawn_local(async move {
            if let Err(e) = c.api.send_empty::<()>("DELETE", URL, None).await {
                c.notify(e, true);
            }
        });
    };
    let reject = move |id: i64| {
        spawn_local(async move {
            let body = SuggestionReject { split: true, ..Default::default() };
            match c.api.send_empty("POST", &format!("/api/documents/{id}/suggestion/reject"), Some(&body)).await {
                Ok(()) => {
                    state.try_update(|s| if let Some(s) = s { s.documents.retain(|d| d.id != id) });
                }
                Err(e) => c.notify(e, true),
            }
        });
    };
    view! {
        <h3>"Gescannte Stapel finden"</h3>
        <p class="muted small">
            "Sucht in allen mehrseitigen PDFs nach mehreren am Stück gescannten Schreiben. Ältere liest Büro dafür einmal neu ein; das kann \
             bei vielen Scans dauern und läuft weiter, wenn du die Einstellungen schließt. Getrennt wird nichts von selbst."
        </p>
        <div class="button-row">
            <button disabled=move || busy.get() on:click=run>{move || if busy.get() { "Durchsuche …" } else { "Stapel suchen" }}</button>
            {move || busy.get().then(|| view! {
                <button disabled=move || stopping.get() on:click=stop>{move || if stopping.get() { "Wird beendet …" } else { "Abbrechen" }}</button>
            })}
        </div>
        {move || state.get().map(|s| {
            if s.running {
                return (s.total > 0).then(|| view! { <p class="small">{format!("{} von {} älteren PDFs neu gelesen", s.done, s.total)}</p> }).into_any();
            }
            let found = if s.documents.is_empty() { "keine Stapel gefunden".to_string() } else { format!("{} gefunden", count(s.documents.len(), "Stapel", "Stapel")) };
            view! {
                <p class="small">
                    {format!("{} durchsucht, {found}.", count(s.checked as usize, "mehrseitige PDF", "mehrseitige PDFs"))}
                    {(s.unread > 0).then(|| format!(" Bei {} fehlt noch der Text je Seite, sie sind nicht beurteilt.", s.unread))}
                </p>
                {s.documents.into_iter().map(|d| {
                    let id = d.id;
                    view! {
                        <div class="suggestion">
                            <button class="small" title="Vorschlag zum Trennen ansehen und anpassen" on:click=move |_| c.split_doc.set(Some(id))>
                                <Icon name="scissors" class="sm" /><span class="ellipsis">{d.title}</span>
                            </button>
                            <button class="icon" title="Kein Stapel, nicht mehr vorschlagen" on:click=move |_| reject(id)><Icon name="x" class="sm" /></button>
                            <span class="muted small">{format!("{} Seiten, vermutlich {} Dokumente", d.pages, d.split_into)}</span>
                        </div>
                    }
                }).collect_view()}
            }.into_any()
        })}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skipped_pages_and_parts() {
        let page = |start: bool, skip: bool, title: &str| Page { start, skip, title: title.into(), ..Default::default() };
        let pages = [page(true, false, "A"), page(false, true, ""), page(true, true, "B"), page(true, true, " C "), page(false, false, "x")];
        assert_eq!(groups(&pages), vec![vec![0, 1], vec![2], vec![3, 4]]);
        let p = parts(&pages);
        assert_eq!(p.iter().map(|p| (p.pages.clone(), p.title.as_str())).collect::<Vec<_>>(), [(vec![1], "A"), (vec![5], "C")]);
    }
}
