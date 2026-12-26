// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Verbindung zur Bank über FinTS. VORLÄUFIG: Die Bibliothek ist noch nicht
//! eingebunden, jeder Abruf endet mit einer Fehlermeldung.

use anyhow::{bail, Result};
use shared::{BankInfo, BankTanMethod};

use crate::bank::{Job, Session, Stop};
use crate::state::AppState;

pub fn find_banks(_query: &str) -> Vec<BankInfo> {
    Vec::new()
}

pub fn bank_name(_blz: &str) -> Option<String> {
    None
}

/// Erlaubte TAN-Verfahren, gewähltes Verfahren und Gerät aus dem Sitzungsstand
pub fn tan_methods(_session: &str) -> (Vec<BankTanMethod>, String, String) {
    Default::default()
}

pub fn choose_tan(_session: &str, _method: Option<&str>, _medium: Option<&str>) -> Result<String> {
    bail!("FinTS ist noch nicht eingebunden")
}

pub async fn fetch(_st: &AppState, _job: Job, _session: &mut Session, _new: &mut i64) -> Result<(), Stop> {
    Err(Stop::Failed("FinTS ist noch nicht eingebunden".into()))
}
