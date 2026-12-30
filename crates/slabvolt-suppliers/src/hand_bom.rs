// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Persistence and CSV import for project-local hand-entered `bom.toml` files.

use std::path::Path;

use slabvolt_bom::availability::{Currency, HandBom, HandOverride, Money, Timestamp};

use crate::SupplierError;
use crate::import::parse_csv_rows;

/// Load a `bom.toml` file from disk.
///
/// # Errors
/// Returns [`SupplierError`] on I/O or TOML parse failure.
pub fn load_hand_bom(path: impl AsRef<Path>) -> Result<HandBom, SupplierError> {
    let content = std::fs::read_to_string(path)?;
    Ok(toml::from_str(&content)?)
}

/// Save a [`HandBom`] to `path` as formatted TOML.
///
/// # Errors
/// Returns [`SupplierError`] on serialization or I/O failure.
pub fn save_hand_bom(path: impl AsRef<Path>, bom: &HandBom) -> Result<(), SupplierError> {
    let path = path.as_ref();
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let text = toml::to_string_pretty(bom)?;
    std::fs::write(path, text)?;
    Ok(())
}

/// Import a hand-entered BOM CSV (matching BOM v1 headers) into a [`HandBom`].
///
/// # Errors
/// Returns [`SupplierError::InvalidInput`] if a price cannot be parsed.
pub fn import_hand_bom_csv(csv: &str, entered_at: Timestamp) -> Result<HandBom, SupplierError> {
    let rows = parse_csv_rows(csv);
    let mut iter = rows
        .into_iter()
        .filter(|r| !r.is_empty() && !(r.len() == 1 && r[0].trim().is_empty()));
    let Some(header_row) = iter.next() else {
        return Ok(HandBom::default());
    };
    let headers: Vec<String> = header_row
        .into_iter()
        .map(|h| h.trim().to_ascii_lowercase().replace([' ', '-'], "_"))
        .collect();
    let col = |names: &[&str]| -> Option<usize> { names.iter().find_map(|n| headers.iter().position(|h| h == n)) };

    let c_refs = col(&["references", "reference", "ref", "refdes"]);
    let c_sup = col(&["supplier", "vendor"]);
    let c_sku = col(&["sku", "supplier_sku"]);
    let c_url = col(&["url", "link"]);
    let c_price = col(&["unitpricezar", "unit_price_zar", "unit_price", "price"]);
    let c_note = col(&["note", "notes"]);

    let get = |row: &[String], idx: Option<usize>| -> Option<String> {
        idx.and_then(|i| row.get(i))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };

    let mut bom = HandBom::default();
    for (idx, row) in iter.enumerate() {
        let Some(refs_str) = get(&row, c_refs) else {
            continue;
        };
        let unit_price = match get(&row, c_price) {
            Some(p) => Some(
                Money::parse(&p, Currency::zar())
                    .map_err(|e| SupplierError::InvalidInput(format!("CSV row {}: {e}", idx + 2)))?,
            ),
            None => None,
        };
        let ov = HandOverride {
            supplier: get(&row, c_sup),
            sku: get(&row, c_sku),
            url: get(&row, c_url),
            unit_price,
            note: get(&row, c_note),
            do_not_fit: false,
            already_have: false,
            entered_at,
        };
        for refdes in refs_str
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .filter(|s| !s.is_empty())
        {
            bom.overrides.insert(refdes.to_owned(), ov.clone());
        }
    }
    Ok(bom)
}
