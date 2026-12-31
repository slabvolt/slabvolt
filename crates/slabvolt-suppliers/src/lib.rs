// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Host-only parts availability service: SQLite cache with per-field TTLs,
//! ECB daily reference FX rate parsing, manual offer import (CSV/JSON/TOML),
//! hand-entered project `bom.toml` persistence, and `availability/` dataset
//! validation.
//!
//! This crate is host-only and never depended on by simulation crates or
//! `slabvolt-bom`.

pub mod cache;
pub mod dataset;
pub mod fx;
pub mod hand_bom;
pub mod import;

use std::time::{SystemTime, UNIX_EPOCH};

use slabvolt_bom::availability::Timestamp;

/// Errors returned by `slabvolt-suppliers` operations.
#[derive(Debug, thiserror::Error)]
pub enum SupplierError {
    /// Filesystem I/O failure.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// SQLite database error.
    #[error("SQLite cache error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// JSON serialization or parsing error.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// TOML deserialization error.
    #[error("TOML parse error: {0}")]
    TomlDe(#[from] toml::de::Error),
    /// TOML serialization error.
    #[error("TOML serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),
    /// Invalid input file, schema or format.
    #[error("{0}")]
    InvalidInput(String),
}

/// Return the current host UTC timestamp.
#[must_use]
pub fn now_utc() -> Timestamp {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Timestamp::from_unix_secs(secs)
}
