// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Schema and validator for shareable `availability/` dataset TOML files.

use std::path::Path;
use std::str::FromStr;

use serde::Deserialize;
use slabvolt_bom::availability::{AltKind, Lifecycle};

use crate::SupplierError;

/// One curated SKU mapping in an `availability/*.toml` file.
#[derive(Debug, Clone, Deserialize)]
pub struct DatasetSkuMapping {
    /// Supplier key (e.g. `lcsc`, `mouser`).
    pub supplier: String,
    /// Supplier SKU.
    pub sku: String,
    /// Optional product page URL.
    #[serde(default)]
    pub url: Option<String>,
}

/// One curated alternate entry in an `availability/*.toml` file.
#[derive(Debug, Clone, Deserialize)]
pub struct DatasetAlternate {
    /// Alternate manufacturer.
    pub manufacturer: String,
    /// Alternate MPN.
    pub mpn: String,
    /// Optional library part id.
    #[serde(default)]
    pub part_id: Option<String>,
    /// Compatibility classification.
    pub kind: AltKind,
    /// Reviewer note describing differences.
    #[serde(default)]
    pub note: Option<String>,
}

/// One shareable `availability/*.toml` record (CC-BY-SA-4.0; no live prices/stock).
#[derive(Debug, Clone, Deserialize)]
pub struct AvailabilityDatasetEntry {
    /// Manufacturer name.
    pub manufacturer: String,
    /// Manufacturer part number.
    pub mpn: String,
    /// Optional library part id.
    #[serde(default)]
    pub part_id: Option<String>,
    /// Optional curated lifecycle string.
    #[serde(default)]
    pub lifecycle: Option<String>,
    /// Curated SKU mappings.
    #[serde(default)]
    pub skus: Vec<DatasetSkuMapping>,
    /// Curated alternates.
    #[serde(default)]
    pub alternates: Vec<DatasetAlternate>,
}

/// Validate every `.toml` file under `dir` against the `availability/` dataset schema.
///
/// Returns the number of validated files.
///
/// # Errors
/// Returns [`SupplierError`] on I/O, TOML syntax, or schema validation failure.
pub fn validate_availability_dir(dir: impl AsRef<Path>) -> Result<usize, SupplierError> {
    let dir = dir.as_ref();
    let mut count = 0usize;
    let mut entries: Vec<_> = std::fs::read_dir(dir)?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|e| e.path())
        .collect();
    entries.sort();

    for path in entries {
        if path.is_dir() {
            count += validate_availability_dir(&path)?;
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let content = std::fs::read_to_string(&path)?;
        let entry: AvailabilityDatasetEntry =
            toml::from_str(&content).map_err(|e| SupplierError::InvalidInput(format!("{}: {e}", path.display())))?;
        if entry.manufacturer.trim().is_empty() || entry.mpn.trim().is_empty() {
            return Err(SupplierError::InvalidInput(format!(
                "{}: manufacturer and mpn must be non-empty",
                path.display()
            )));
        }
        if let Some(lc) = &entry.lifecycle {
            Lifecycle::from_str(lc).map_err(|e| SupplierError::InvalidInput(format!("{}: {e}", path.display())))?;
        }
        for sku in &entry.skus {
            if sku.supplier.trim().is_empty() || sku.sku.trim().is_empty() {
                return Err(SupplierError::InvalidInput(format!(
                    "{}: sku mapping needs supplier and sku",
                    path.display()
                )));
            }
        }
        for alt in &entry.alternates {
            if alt.manufacturer.trim().is_empty() || alt.mpn.trim().is_empty() {
                return Err(SupplierError::InvalidInput(format!(
                    "{}: alternate needs manufacturer and mpn",
                    path.display()
                )));
            }
        }
        count += 1;
    }
    Ok(count)
}
