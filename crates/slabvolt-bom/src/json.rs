// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! JSON export of a bill of materials (#216).

use std::fmt::Write as _;

use crate::Bom;
use crate::html::push_json_str;

fn price(out: &mut String, cents: Option<u64>) {
    match cents {
        Some(c) => {
            let _ = write!(out, "{}.{:02}", c / 100, c % 100);
        }
        None => out.push_str("null"),
    }
}

pub(crate) fn encode_json(bom: &Bom) -> String {
    // Schema version 1; bump only for incompatible changes.
    let mut out = String::from("{\n  \"schema_version\": 1,\n  \"lines\": [");
    for (i, l) in bom.lines.iter().enumerate() {
        out.push_str(if i == 0 { "\n    {" } else { ",\n    {" });
        out.push_str("\"references\": [");
        for (j, r) in l.references.iter().enumerate() {
            if j > 0 {
                out.push_str(", ");
            }
            push_json_str(&mut out, r);
        }
        out.push(']');
        let _ = write!(out, ", \"quantity\": {}", l.quantity);
        for (key, value) in [
            ("manufacturer", Some(l.manufacturer.as_str())),
            ("mpn", Some(l.mpn.as_str())),
            ("supplier", l.supplier.as_deref()),
            ("sku", l.sku.as_deref()),
            ("url", l.url.as_deref()),
        ] {
            let _ = write!(out, ", \"{key}\": ");
            match value {
                Some(v) => push_json_str(&mut out, v),
                None => out.push_str("null"),
            }
        }
        let extended = l.unit_price_zar_cents.map(|c| c * u64::from(l.quantity));
        for (key, value) in [("unit_price", l.unit_price_zar_cents), ("extended_price", extended)] {
            let _ = write!(out, ", \"{key}_zar\": ");
            price(&mut out, value);
            let _ = write!(out, ", \"{key}_zar_cents\": ");
            match value {
                Some(c) => {
                    let _ = write!(out, "{c}");
                }
                None => out.push_str("null"),
            }
        }
        out.push('}');
    }
    if !bom.lines.is_empty() {
        out.push_str("\n  ");
    }
    let quantity: u64 = bom.lines.iter().map(|l| u64::from(l.quantity)).sum();
    let total = bom.total_zar_cents();
    let unpriced = bom.lines.iter().filter(|l| l.unit_price_zar_cents.is_none()).count();
    let _ = write!(out, "],\n  \"totals\": {{\"quantity\": {quantity}, \"price_zar\": ");
    price(&mut out, Some(total));
    let _ = writeln!(
        out,
        ", \"price_zar_cents\": {total}, \"unpriced_lines\": {unpriced}}}\n}}"
    );
    out
}
