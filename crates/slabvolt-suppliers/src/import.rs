// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Manual offer snapshot importer (CSV, JSON, TOML).

use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;

use serde::Deserialize;
use slabvolt_bom::availability::{
    AltKind, Alternate, Currency, Fact, Lifecycle, Money, PartAvailability, PriceBreak, Source, SupplierOffer,
    Timestamp, part_key,
};

use crate::SupplierError;

/// Supported file formats for manual offer snapshot imports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportFormat {
    /// Comma-separated values (RFC-4180).
    Csv,
    /// JSON array or object with `offers` / `parts`.
    Json,
    /// TOML document with `[[offers]]` or `[[parts]]`.
    Toml,
}

impl ImportFormat {
    /// Infer format from a file extension (`.csv`, `.json`, `.toml`).
    ///
    /// # Errors
    /// Returns [`SupplierError::InvalidInput`] if the extension is missing or unsupported.
    pub fn from_path(path: &Path) -> Result<Self, SupplierError> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match ext.as_str() {
            "csv" => Ok(Self::Csv),
            "json" => Ok(Self::Json),
            "toml" => Ok(Self::Toml),
            _ => Err(SupplierError::InvalidInput(format!(
                "unsupported import format for '{}' (expected .csv, .json or .toml)",
                path.display()
            ))),
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawBreak {
    quantity: u32,
    unit_price: String,
}

#[derive(Debug, Deserialize)]
struct RawAlternate {
    manufacturer: String,
    mpn: String,
    #[serde(default)]
    part_id: Option<String>,
    #[serde(default = "default_alt_kind")]
    kind: AltKind,
    #[serde(default)]
    note: Option<String>,
}

fn default_alt_kind() -> AltKind {
    AltKind::Functional
}

#[derive(Debug, Deserialize)]
struct RawOfferRecord {
    manufacturer: String,
    mpn: String,
    #[serde(default)]
    part_id: Option<String>,
    #[serde(default)]
    supplier: Option<String>,
    sku: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    stock: Option<u64>,
    #[serde(default)]
    moq: Option<u32>,
    #[serde(default)]
    multiple: Option<u32>,
    #[serde(default)]
    lead_time_days: Option<u32>,
    #[serde(default)]
    packaging: Option<String>,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    unit_price: Option<String>,
    #[serde(default)]
    breaks: Vec<RawBreak>,
    #[serde(default)]
    lifecycle: Option<String>,
    #[serde(default)]
    alternates: Vec<RawAlternate>,
}

#[derive(Debug, Deserialize)]
struct WrappedOffers {
    #[serde(default)]
    offers: Vec<RawOfferRecord>,
    #[serde(default)]
    parts: Vec<RawOfferRecord>,
}

/// Import supplier offers from a file on disk, inferring format from its extension.
///
/// # Errors
/// Returns [`SupplierError`] on I/O or parse failure.
pub fn import_offers_from_file(
    path: impl AsRef<Path>,
    supplier_override: Option<&str>,
    imported_at: Timestamp,
) -> Result<Vec<PartAvailability>, SupplierError> {
    let path = path.as_ref();
    let format = ImportFormat::from_path(path)?;
    let content = std::fs::read_to_string(path)?;
    let label = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    import_offers_from_str(&content, format, supplier_override, &label, imported_at)
}

/// Import supplier offers from a CSV, JSON, or TOML string.
///
/// # Errors
/// Returns [`SupplierError`] if the document is malformed or missing required fields.
pub fn import_offers_from_str(
    content: &str,
    format: ImportFormat,
    supplier_override: Option<&str>,
    file_label: &str,
    imported_at: Timestamp,
) -> Result<Vec<PartAvailability>, SupplierError> {
    let records = match format {
        ImportFormat::Csv => parse_csv_records(content)?,
        ImportFormat::Json => {
            let trimmed = content.trim();
            if trimmed.starts_with('[') {
                serde_json::from_str::<Vec<RawOfferRecord>>(trimmed)?
            } else {
                let w: WrappedOffers = serde_json::from_str(trimmed)?;
                let mut v = w.offers;
                v.extend(w.parts);
                v
            }
        }
        ImportFormat::Toml => {
            let w: WrappedOffers = toml::from_str(content)?;
            let mut v = w.offers;
            v.extend(w.parts);
            v
        }
    };

    let source = Source::ManualImport {
        file: file_label.to_owned(),
        imported_at,
    };

    let mut by_part: BTreeMap<(String, String), PartAvailability> = BTreeMap::new();

    for rec in records {
        let mfr = rec.manufacturer.trim();
        let mpn = rec.mpn.trim();
        if mfr.is_empty() || mpn.is_empty() {
            return Err(SupplierError::InvalidInput(
                "offer record missing manufacturer or mpn".to_owned(),
            ));
        }
        let supplier = supplier_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(rec.supplier.as_deref().map(str::trim))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| SupplierError::InvalidInput(format!("{mpn}: missing supplier (pass --supplier)")))?
            .to_ascii_lowercase();
        let sku = rec.sku.trim().to_owned();
        if sku.is_empty() {
            return Err(SupplierError::InvalidInput(format!("{mpn}: missing sku")));
        }
        let default_cur = match rec.currency.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(c) => Currency::try_new(c).map_err(|e| SupplierError::InvalidInput(format!("{mpn}: {e}")))?,
            None => Currency::zar(),
        };

        let mut breaks = Vec::new();
        for b in &rec.breaks {
            let price = Money::parse(&b.unit_price, default_cur.clone())
                .map_err(|e| SupplierError::InvalidInput(format!("{mpn}: {e}")))?;
            breaks.push(PriceBreak {
                quantity: b.quantity.max(1),
                unit_price: price,
            });
        }
        if breaks.is_empty()
            && let Some(p) = rec.unit_price.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            let price =
                Money::parse(p, default_cur.clone()).map_err(|e| SupplierError::InvalidInput(format!("{mpn}: {e}")))?;
            breaks.push(PriceBreak {
                quantity: rec.moq.unwrap_or(1).max(1),
                unit_price: price,
            });
        }
        breaks.sort_by_key(|b| b.quantity);

        let key = part_key(mfr, mpn);
        let entry = by_part.entry(key).or_insert_with(|| PartAvailability::new(mfr, mpn));
        if entry.part_id.is_none() {
            entry.part_id = rec.part_id.clone();
        }

        if let Some(lc_str) = rec.lifecycle.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let lc = Lifecycle::from_str(lc_str).map_err(|e| SupplierError::InvalidInput(format!("{mpn}: {e}")))?;
            if !entry.lifecycle.iter().any(|f| f.value == lc && f.source == source) {
                entry.lifecycle.push(Fact {
                    value: lc,
                    fetched_at: imported_at,
                    source: source.clone(),
                });
            }
        }

        for alt in rec.alternates {
            entry.alternates.push(Alternate {
                manufacturer: alt.manufacturer,
                mpn: alt.mpn,
                part_id: alt.part_id,
                kind: alt.kind,
                note: alt.note,
                source: source.clone(),
            });
        }

        // Merge price breaks if another row had the same (supplier, sku).
        if let Some(existing) = entry.offers.iter_mut().find(|o| o.supplier == supplier && o.sku == sku) {
            for b in breaks {
                if !existing.breaks.iter().any(|eb| eb.quantity == b.quantity) {
                    existing.breaks.push(b);
                }
            }
            existing.breaks.sort_by_key(|b| b.quantity);
        } else {
            entry.offers.push(SupplierOffer {
                supplier,
                sku,
                url: rec.url.filter(|s| !s.trim().is_empty()),
                stock: rec.stock,
                moq: rec.moq,
                multiple: rec.multiple,
                lead_time_days: rec.lead_time_days,
                packaging: rec.packaging.filter(|s| !s.trim().is_empty()),
                breaks,
                fetched_at: imported_at,
                source: source.clone(),
            });
        }
    }

    Ok(by_part.into_values().collect())
}

fn parse_csv_records(content: &str) -> Result<Vec<RawOfferRecord>, SupplierError> {
    let rows = parse_csv_rows(content);
    let mut iter = rows
        .into_iter()
        .filter(|r| !r.is_empty() && !(r.len() == 1 && r[0].trim().is_empty()));
    let Some(header_row) = iter.next() else {
        return Ok(Vec::new());
    };
    let headers: Vec<String> = header_row
        .into_iter()
        .map(|h| h.trim().to_ascii_lowercase().replace([' ', '-'], "_"))
        .collect();

    let col = |names: &[&str]| -> Option<usize> { names.iter().find_map(|n| headers.iter().position(|h| h == n)) };

    let c_mfr = col(&["manufacturer", "mfr"]);
    let c_mpn = col(&["mpn", "manufacturer_part_number", "part_number"]);
    let c_pid = col(&["part_id", "part"]);
    let c_sup = col(&["supplier", "vendor", "distributor"]);
    let c_sku = col(&["sku", "supplier_sku", "supplier_part", "lcsc"]);
    let c_url = col(&["url", "product_url", "link"]);
    let c_stock = col(&["stock", "qty_in_stock", "available", "inventory"]);
    let c_moq = col(&["moq", "min_qty", "minimum_order"]);
    let c_mult = col(&["multiple", "order_multiple"]);
    let c_lead = col(&["lead_time_days", "lead_time"]);
    let c_pkg = col(&["packaging", "package"]);
    let c_cur = col(&["currency", "cur"]);
    let c_price = col(&["unit_price", "price", "price_zar", "unit_price_zar"]);
    let c_bqty = col(&["break_qty", "qty", "quantity"]);
    let c_breaks = col(&["breaks", "price_breaks"]);
    let c_lc = col(&["lifecycle", "status"]);

    let get = |row: &[String], idx: Option<usize>| -> Option<String> {
        idx.and_then(|i| row.get(i))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };

    let mut out = Vec::new();
    for (row_idx, row) in iter.enumerate() {
        let manufacturer = get(&row, c_mfr)
            .ok_or_else(|| SupplierError::InvalidInput(format!("CSV row {}: missing manufacturer", row_idx + 2)))?;
        let mpn = get(&row, c_mpn)
            .ok_or_else(|| SupplierError::InvalidInput(format!("CSV row {}: missing mpn", row_idx + 2)))?;
        let sku = get(&row, c_sku)
            .ok_or_else(|| SupplierError::InvalidInput(format!("CSV row {}: missing sku", row_idx + 2)))?;
        let stock = get(&row, c_stock)
            .map(|s| {
                s.parse::<u64>()
                    .map_err(|_| SupplierError::InvalidInput(format!("CSV row {}: invalid stock '{s}'", row_idx + 2)))
            })
            .transpose()?;
        let moq = get(&row, c_moq)
            .map(|s| {
                s.parse::<u32>()
                    .map_err(|_| SupplierError::InvalidInput(format!("CSV row {}: invalid moq '{s}'", row_idx + 2)))
            })
            .transpose()?;
        let multiple = get(&row, c_mult)
            .map(|s| {
                s.parse::<u32>().map_err(|_| {
                    SupplierError::InvalidInput(format!("CSV row {}: invalid multiple '{s}'", row_idx + 2))
                })
            })
            .transpose()?;
        let lead_time_days = get(&row, c_lead)
            .map(|s| {
                s.parse::<u32>().map_err(|_| {
                    SupplierError::InvalidInput(format!("CSV row {}: invalid lead_time_days '{s}'", row_idx + 2))
                })
            })
            .transpose()?;

        let mut breaks = Vec::new();
        if let Some(b_str) = get(&row, c_breaks) {
            for item in b_str.split(';').filter(|s| !s.trim().is_empty()) {
                let (q_s, p_s) = item.split_once(':').ok_or_else(|| {
                    SupplierError::InvalidInput(format!(
                        "CSV row {}: invalid break '{item}' (expected qty:price)",
                        row_idx + 2
                    ))
                })?;
                let quantity: u32 = q_s.trim().parse().map_err(|_| {
                    SupplierError::InvalidInput(format!("CSV row {}: invalid break qty '{q_s}'", row_idx + 2))
                })?;
                breaks.push(RawBreak {
                    quantity,
                    unit_price: p_s.trim().to_owned(),
                });
            }
        } else if let Some(p_s) = get(&row, c_price) {
            let quantity = get(&row, c_bqty)
                .and_then(|s| s.parse::<u32>().ok())
                .or(moq)
                .unwrap_or(1);
            breaks.push(RawBreak {
                quantity,
                unit_price: p_s,
            });
        }

        out.push(RawOfferRecord {
            manufacturer,
            mpn,
            part_id: get(&row, c_pid),
            supplier: get(&row, c_sup),
            sku,
            url: get(&row, c_url),
            stock,
            moq,
            multiple,
            lead_time_days,
            packaging: get(&row, c_pkg),
            currency: get(&row, c_cur),
            unit_price: None,
            breaks,
            lifecycle: get(&row, c_lc),
            alternates: Vec::new(),
        });
    }
    Ok(out)
}

/// Minimal RFC-4180 CSV parser supporting quoted fields and escaped quotes.
pub(crate) fn parse_csv_rows(input: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else {
            match c {
                '"' => in_quotes = true,
                ',' => {
                    row.push(std::mem::take(&mut field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                _ => field.push(c),
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}
