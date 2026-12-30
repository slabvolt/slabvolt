// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

//! ECB daily euro reference exchange rate XML parser (offline-capable).

use std::path::Path;

use slabvolt_bom::availability::{Currency, FxRates};

use crate::SupplierError;

/// Parse an ECB `eurofxref-daily.xml` document into [`FxRates`].
///
/// Always includes `EUR = 1.0`. Handles both single-quoted and double-quoted
/// XML attributes.
///
/// # Errors
/// Returns [`SupplierError::InvalidInput`] if no `<Cube time=...>` date or no
/// valid `<Cube currency=... rate=...>` entries are found.
pub fn parse_ecb_xml(xml: &str) -> Result<FxRates, SupplierError> {
    let mut date: Option<String> = None;
    let mut rates: Option<FxRates> = None;
    let mut found_rate = false;

    for tag in xml.split('<') {
        let trimmed = tag.trim();
        if !trimmed.starts_with("Cube") {
            continue;
        }
        if date.is_none()
            && let Some(t) = extract_attr(trimmed, "time")
        {
            date = Some(t.to_owned());
            rates = Some(FxRates::new(t));
        }
        if let (Some(cur_str), Some(rate_str)) = (extract_attr(trimmed, "currency"), extract_attr(trimmed, "rate")) {
            let cur = Currency::try_new(cur_str).map_err(|e| SupplierError::InvalidInput(format!("ECB XML: {e}")))?;
            let val: f64 = rate_str
                .parse()
                .map_err(|_| SupplierError::InvalidInput(format!("ECB XML: invalid rate '{rate_str}' for {cur}")))?;
            if !val.is_finite() || val <= 0.0 {
                return Err(SupplierError::InvalidInput(format!(
                    "ECB XML: non-positive rate for {cur}"
                )));
            }
            if let Some(table) = rates.as_mut() {
                table.insert(cur, val);
                found_rate = true;
            }
        }
    }

    match rates {
        Some(table) if found_rate => Ok(table),
        Some(_) => Err(SupplierError::InvalidInput(
            "ECB XML contained a date but no currency rates".to_owned(),
        )),
        None => Err(SupplierError::InvalidInput(
            "ECB XML missing <Cube time='YYYY-MM-DD'>".to_owned(),
        )),
    }
}

/// Load and parse an ECB daily XML file from disk.
///
/// # Errors
/// Returns [`SupplierError`] on I/O or XML parse failure.
pub fn load_ecb_xml_file(path: impl AsRef<Path>) -> Result<FxRates, SupplierError> {
    let xml = std::fs::read_to_string(path)?;
    parse_ecb_xml(&xml)
}

fn extract_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    for quote in ['\'', '"'] {
        let pat = format!("{name}={quote}");
        if let Some(pos) = tag.find(&pat) {
            let rest = &tag[pos + pat.len()..];
            if let Some(end) = rest.find(quote) {
                return Some(&rest[..end]);
            }
        }
    }
    None
}
