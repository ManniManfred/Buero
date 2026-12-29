// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Auf dem Touchscreen eine Ansicht herunterziehen, um sie neu zu laden.

use std::future::Future;

use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;

use crate::icons::Icon;

/// Gehört als erstes Kind in den rollenden Bereich `list`. Das Zeichen dreht sich, bis `load` fertig ist.
#[component]
pub fn PullRefresh<F, Fut>(list: NodeRef<leptos::html::Div>, load: F) -> impl IntoView
where
    F: Fn() -> Fut + 'static,
    Fut: Future<Output = ()> + 'static,
{
    let mark = NodeRef::<leptos::html::Div>::new();
    let loading = RwSignal::new(false);
    // Eine schnelle Antwort soll trotzdem zu sehen sein
    let hold = RwSignal::new(false);
    let busy = move || loading.get() || hold.get();
    let load = StoredValue::new_local(load);
    Effect::new(move |_| {
        let (Some(list), Some(mark)) = (list.get(), mark.get()) else { return };
        let on_pull = Closure::<dyn FnMut()>::new(move || {
            // Läuft schon, oder die Ansicht ist inzwischen zu
            if loading.try_get_untracked() != Some(false) || hold.try_get_untracked() != Some(false) {
                return;
            }
            let Some(task) = load.try_with_value(|f| f()) else { return };
            loading.set(true);
            hold.set(true);
            spawn_local(async move {
                task.await;
                let _ = loading.try_set(false);
            });
            set_timeout(move || { let _ = hold.try_set(false); }, std::time::Duration::from_millis(500));
        });
        crate::js::pull_refresh(&list, &mark, on_pull.as_ref().unchecked_ref());
        // Lebt so lange wie der Bereich, an dem die Ereignisse hängen
        on_pull.forget();
    });
    view! {
        <div class="pull-refresh" class:busy=busy node_ref=mark aria-hidden="true">
            <span><Icon name="rotate" /></span>
        </div>
    }
}
