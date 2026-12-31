// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Bill of materials derived from placed parts.
//!
//! The input is a list of [`BomPlacement`]s (reference, part id and the
//! values the placement chooses) and the part library. This crate stays
//! free of the circuit format: the AGPL `slabvolt-circuit` crate turns a circuit
//! file into placements and [`Supply`] rails (`slabvolt_circuit::bom`), and the
//! CLI and the desktop both go through it.
//!
//! Each placement buys the part's [`Variant`] whose `params` equal the
//! placement's values ([`PartFile::value_params`], for example a resistor's
//! `resistance`; a value the placement leaves out is the part's `[analog]`
//! default). When none does, the placement is an error naming its
//! reference: a BOM never falls back to a different part.

pub mod availability;
pub mod html;
mod json;
pub mod xlsx;

use std::collections::BTreeMap;

pub use html::{HtmlPin, HtmlSchematic, HtmlSymbol, HtmlWire};

use slabvolt_parts::{Offer, PartFile, Variant};

/// One placed part that should appear on the BOM.
#[derive(Debug, Clone, PartialEq)]
pub struct BomPlacement {
    /// Reference designator, for example `R1`.
    pub refdes: String,
    /// Library part id, for example `generic.resistor`.
    pub part_id: String,
    /// Numeric placement parameters, for example `resistance = 10000`
    /// (keys lower case). Only the part's value parameters pick the variant.
    pub params: BTreeMap<String, f64>,
}

impl BomPlacement {
    /// Placement of `refdes` using library part `part_id`.
    pub fn new(refdes: impl Into<String>, part_id: impl Into<String>) -> Self {
        Self {
            refdes: refdes.into(),
            part_id: part_id.into(),
            params: BTreeMap::new(),
        }
    }

    /// Set a placement parameter.
    pub fn with_param(mut self, key: &str, value: f64) -> Self {
        self.params.insert(key.to_ascii_lowercase(), value);
        self
    }
}

/// Errors while building a BOM. Each names the placement's reference.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum BomError {
    /// A placement names a part that is not in the library.
    #[error("{refdes}: unknown part '{part}'")]
    UnknownPart {
        /// Reference designator.
        refdes: String,
        /// Part id.
        part: String,
    },
    /// A part has no `[[variant]]` to buy.
    #[error("{refdes}: part '{part}' has no purchasable variant")]
    NoVariant {
        /// Reference designator.
        refdes: String,
        /// Part id.
        part: String,
    },
    /// No variant of the part has the placement's values.
    #[error("{refdes}: no {part} variant has {wanted} (variants: {})", available.join(", "))]
    NoMatchingVariant {
        /// Reference designator.
        refdes: String,
        /// Part id.
        part: String,
        /// The values asked for, for example `resistance = 10k`.
        wanted: String,
        /// Each variant's values and MPN, for example `resistance = 330 (RC0603FR-07330RL)`.
        available: Vec<String>,
    },
}

/// One BOM line: a purchasable variant and how many are needed.
#[derive(Debug, Clone, PartialEq)]
pub struct BomLine {
    /// Reference designators, for example `R1, R2`.
    pub references: Vec<String>,
    /// Library part id.
    pub part_id: String,
    /// Manufacturer part number.
    pub mpn: String,
    /// Manufacturer.
    pub manufacturer: String,
    /// Human-readable variant value or label (for example `10k`, `100nF`).
    pub value: String,
    /// KiCad footprint identifier, if the variant records one.
    pub footprint: Option<String>,
    /// LCSC part number, if any offer is from LCSC.
    pub lcsc: Option<String>,
    /// Quantity.
    pub quantity: u32,
    /// Chosen supplier key, if any.
    pub supplier: Option<String>,
    /// Supplier SKU, if any.
    pub sku: Option<String>,
    /// Product page URL, if any.
    pub url: Option<String>,
    /// Unit price in ZAR cents, if known.
    pub unit_price_zar_cents: Option<u64>,
}

/// A part on a supply rail with its stated supply range.
#[derive(Debug, Clone, PartialEq)]
pub struct RailLimit {
    /// Reference designator, for example `U1`.
    pub reference: String,
    /// Part id, for example `espressif.esp32-c3`.
    pub part: String,
    /// Lowest supply (V).
    pub min: f64,
    /// Highest supply (V).
    pub max: f64,
}

/// A bench supply of the circuit, for the checklist's power steps.
#[derive(Debug, Clone, PartialEq)]
pub struct Supply {
    /// Reference designator of the supply, for example `PSU`.
    pub reference: String,
    /// Set point (V).
    pub volts: f64,
    /// Rail the + terminal drives, as labelled (for example `VDD`).
    pub rail: String,
    /// Ground net, as labelled (for example `GND`).
    pub ground: String,
    /// Parts on the rail that state a supply range.
    pub limits: Vec<RailLimit>,
}

/// A whole bill of materials.
#[derive(Debug, Clone, Default)]
pub struct Bom {
    /// Lines in display order (first-seen part order, refs sorted within a line).
    pub lines: Vec<BomLine>,
    /// Optional board title for the checklist (for example `dimmer`).
    pub title: Option<String>,
    /// The circuit's bench supplies, for the checklist's power steps.
    pub supplies: Vec<Supply>,
}

impl Bom {
    /// Build a BOM from `placements`, looking up parts by id in `parts`;
    /// the first problem is the error.
    ///
    /// Placements for the same part id and MPN are merged. Each placement
    /// buys the variant with its values (see the crate docs). The first
    /// offer with a price is preferred; otherwise the first offer.
    pub fn from_placements(parts: &BTreeMap<String, PartFile>, placements: &[BomPlacement]) -> Result<Self, BomError> {
        let (bom, mut errors) = Self::from_placements_lenient(parts, placements);
        match errors.is_empty() {
            true => Ok(bom),
            false => Err(errors.swap_remove(0)),
        }
    }

    /// As [`Self::from_placements`], but a placement with a problem is left
    /// off and its error (naming its reference) returned beside the BOM of
    /// the rest, in placement order.
    pub fn from_placements_lenient(
        parts: &BTreeMap<String, PartFile>,
        placements: &[BomPlacement],
    ) -> (Self, Vec<BomError>) {
        // Preserve first-seen order of (part_id, mpn).
        let mut order: Vec<(String, String)> = Vec::new();
        let mut groups: BTreeMap<(String, String), LineDraft> = BTreeMap::new();
        let mut errors = Vec::new();

        for p in placements {
            let variant = match parts
                .get(&p.part_id)
                .ok_or_else(|| BomError::UnknownPart {
                    refdes: p.refdes.clone(),
                    part: p.part_id.clone(),
                })
                .and_then(|part| select_variant(part, p))
            {
                Ok(v) => v,
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            };
            let key = (p.part_id.clone(), variant.mpn.clone());
            groups
                .entry(key.clone())
                .or_insert_with(|| {
                    order.push(key);
                    LineDraft::from_variant(&p.part_id, variant)
                })
                .references
                .push(p.refdes.clone());
        }

        let mut lines = Vec::with_capacity(order.len());
        for key in order {
            let mut draft = groups.remove(&key).expect("ordered key");
            draft.references.sort();
            draft.quantity = draft.references.len() as u32;
            lines.push(draft.into_line());
        }
        (
            Self {
                lines,
                title: None,
                supplies: Vec::new(),
            },
            errors,
        )
    }

    /// Set the circuit's bench supplies used by [`Self::checklist`].
    pub fn with_supplies(mut self, supplies: Vec<Supply>) -> Self {
        self.supplies = supplies;
        self
    }

    /// Set the board title used by [`Self::checklist`].
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Total cost in ZAR cents for lines with a known price.
    pub fn total_zar_cents(&self) -> u64 {
        self.lines
            .iter()
            .filter_map(|l| l.unit_price_zar_cents.map(|p| p * u64::from(l.quantity)))
            .sum()
    }

    /// Format a ZAR amount from cents as `R12.34`.
    pub fn format_zar(cents: u64) -> String {
        format!("R{}.{:02}", cents / 100, cents % 100)
    }

    /// The bill of materials as a standards-compliant `.xlsx` workbook.
    #[must_use]
    pub fn to_xlsx(&self) -> Vec<u8> {
        xlsx::encode_xlsx(self)
    }

    /// The bill of materials as a self-contained offline interactive HTML page.
    #[must_use]
    pub fn to_html(&self) -> String {
        html::render_html(self, None)
    }

    /// The bill of materials as a self-contained offline interactive HTML page,
    /// optionally embedding an interactive inline SVG schematic map.
    #[must_use]
    pub fn to_html_with_schematic(&self, schematic: Option<&HtmlSchematic>) -> String {
        html::render_html(self, schematic)
    }

    /// CSV export (RFC 4180 quoting) with supplier links and ZAR prices.
    pub fn to_csv(&self) -> String {
        let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        let mut out = String::from("References,Manufacturer,MPN,Quantity,Supplier,SKU,URL,UnitPriceZAR,ExtPriceZAR\n");
        for l in &self.lines {
            let unit = l
                .unit_price_zar_cents
                .map(|c| format!("{}.{:02}", c / 100, c % 100))
                .unwrap_or_default();
            let ext = l
                .unit_price_zar_cents
                .map(|c| {
                    let e = c * u64::from(l.quantity);
                    format!("{}.{:02}", e / 100, e % 100)
                })
                .unwrap_or_default();
            out += &format!(
                "{},{},{},{},{},{},{},{},{}\n",
                q(&l.references.join(", ")),
                q(&l.manufacturer),
                q(&l.mpn),
                l.quantity,
                q(l.supplier.as_deref().unwrap_or("")),
                q(l.sku.as_deref().unwrap_or("")),
                q(l.url.as_deref().unwrap_or("")),
                unit,
                ext
            );
        }
        let total_cents = self.total_zar_cents();
        let total = format!("{}.{:02}", total_cents / 100, total_cents % 100);
        out += &format!(
            "{},{},{},{},{},{},{},{},{}\n",
            q("TOTAL"),
            q(""),
            q(""),
            "",
            q(""),
            q(""),
            q(""),
            "",
            total
        );
        out
    }

    /// JSON export with the same lines and totals as the CSV export.
    ///
    /// Prices are given both in ZAR and as integer ZAR cents. Unknown values
    /// are null; the total counts only lines with a known price.
    #[must_use]
    pub fn to_json(&self) -> String {
        json::encode_json(self)
    }

    /// Markdown build checklist: buy list, then generic pre-power and first-power steps.
    pub fn checklist(&self) -> String {
        let title = self.title.as_deref().unwrap_or("board");
        let mut out = format!("# Build checklist: {title}\n\n");
        out.push_str("## Buy\n\n");
        for l in &self.lines {
            let refs = l.references.join(", ");
            let price = l
                .unit_price_zar_cents
                .map(|c| format!(" — {}", Self::format_zar(c * u64::from(l.quantity))))
                .unwrap_or_default();
            let link = l.url.as_ref().map(|u| format!(" ([order]({u}))")).unwrap_or_default();
            out.push_str(&format!(
                "- [ ] **{refs}** ×{}: {} {} (`{}`){price}{link}\n",
                l.quantity, l.manufacturer, l.mpn, l.part_id
            ));
        }
        out.push_str(&format!(
            "\n**Parts total (known prices):** {}\n\n",
            Self::format_zar(self.total_zar_cents())
        ));
        out.push_str("## Wire\n\n");
        out.push_str("- [ ] Place each part on the breadboard / PCB per the schematic references\n");
        out.push_str("- [ ] Wire power and ground before signal nets\n");
        out.push_str("- [ ] Double-check LED cathode (K) to ground and series resistor on the anode path\n\n");
        out.push_str("## Pre-power checks\n\n");
        if self.supplies.is_empty() {
            out.push_str("- [ ] Supply voltage within every part's rated range (the circuit has no bench supply)\n");
            out.push_str("- [ ] No shorts between the supply rail and ground\n");
        }
        for s in &self.supplies {
            let volts = fmt_volts(s.volts);
            let rated: Vec<String> = s
                .limits
                .iter()
                .map(|l| {
                    format!(
                        "{} {} rated {}–{} V",
                        l.reference,
                        l.part,
                        fmt_volts(l.min),
                        fmt_volts(l.max)
                    )
                })
                .collect();
            let rated = match rated.is_empty() {
                true => String::new(),
                false => format!(" ({})", rated.join("; ")),
            };
            out.push_str(&format!(
                "- [ ] Supply {} set to {volts} V on {}{rated}\n",
                s.reference, s.rail
            ));
            for l in s.limits.iter().filter(|l| s.volts < l.min || s.volts > l.max) {
                out.push_str(&format!(
                    "- [ ] **Warning:** {volts} V is outside {}'s rated {}–{} V\n",
                    l.reference,
                    fmt_volts(l.min),
                    fmt_volts(l.max)
                ));
            }
            out.push_str(&format!("- [ ] No shorts between {} and {}\n", s.rail, s.ground));
        }
        out.push_str("- [ ] LED polarity correct; series resistor present\n\n");
        out.push_str("## First power\n\n");
        if self.supplies.is_empty() {
            out.push_str("- [ ] Supply rail reads the intended voltage\n");
        }
        for s in &self.supplies {
            out.push_str(&format!("- [ ] {} rail reads about {} V\n", s.rail, fmt_volts(s.volts)));
        }
        out.push_str("- [ ] Firmware boots (UART banner if attached)\n");
        out.push_str("- [ ] LED behaviour matches the demo (blink / dim / fade / button)\n");
        out
    }
}

struct LineDraft {
    part_id: String,
    mpn: String,
    manufacturer: String,
    value: String,
    footprint: Option<String>,
    lcsc: Option<String>,
    references: Vec<String>,
    quantity: u32,
    offer: Option<Offer>,
}

impl LineDraft {
    fn from_variant(part_id: &str, variant: &Variant) -> Self {
        let lcsc = variant
            .offers
            .iter()
            .find(|o| o.supplier.eq_ignore_ascii_case("lcsc"))
            .map(|o| o.sku.clone());
        Self {
            part_id: part_id.to_owned(),
            mpn: variant.mpn.clone(),
            manufacturer: variant.manufacturer.clone(),
            value: variant.label.clone(),
            footprint: variant.footprint.clone(),
            lcsc,
            references: Vec::new(),
            quantity: 0,
            offer: pick_offer(&variant.offers),
        }
    }

    fn into_line(self) -> BomLine {
        let (supplier, sku, url, price) = match self.offer {
            Some(o) => (Some(o.supplier), Some(o.sku), o.url, o.price_zar_cents),
            None => (None, None, None, None),
        };
        BomLine {
            references: self.references,
            part_id: self.part_id,
            mpn: self.mpn,
            manufacturer: self.manufacturer,
            value: self.value,
            footprint: self.footprint,
            lcsc: self.lcsc,
            quantity: self.quantity,
            supplier,
            sku,
            url,
            unit_price_zar_cents: price,
        }
    }
}

fn pick_offer(offers: &[Offer]) -> Option<Offer> {
    offers
        .iter()
        .find(|o| o.price_zar_cents.is_some())
        .or_else(|| offers.first())
        .cloned()
}

/// The variant a placement buys, chosen exactly as the BOM chooses it:
/// the first whose `params` equal the placement's values for every value
/// parameter of the part (and every key a variant states), a value the
/// placement leaves out being the `[analog]` default.
///
/// # Errors
///
/// Returns [`BomError`] (naming the placement's reference) when the part has
/// no variant or none matches the placement's values.
pub fn variant_for_placement<'a>(part: &'a PartFile, placement: &BomPlacement) -> Result<&'a Variant, BomError> {
    select_variant(part, placement)
}

fn select_variant<'a>(part: &'a PartFile, p: &BomPlacement) -> Result<&'a Variant, BomError> {
    if part.variants.is_empty() {
        return Err(BomError::NoVariant {
            refdes: p.refdes.clone(),
            part: p.part_id.clone(),
        });
    }
    let mut keys: Vec<&str> = part.value_params().to_vec();
    for v in &part.variants {
        for k in v.params.keys() {
            if !keys.contains(&k.as_str()) {
                keys.push(k);
            }
        }
    }
    let wanted: Vec<(&str, Option<f64>)> = keys
        .iter()
        .map(|k| (*k, p.params.get(*k).copied().or_else(|| part.analog_default(k))))
        .collect();
    let matches = |v: &Variant| {
        wanted.iter().all(|(k, want)| match (v.params.get(*k), want) {
            (Some(have), Some(want)) => same_value(*have, *want),
            (None, None) => true,
            _ => false,
        })
    };
    part.variants.iter().find(|v| matches(v)).ok_or_else(|| {
        let show = |pairs: Vec<(&str, Option<f64>)>| {
            pairs
                .iter()
                .map(|(k, v)| format!("{k} = {}", v.map_or("unset".to_owned(), si)))
                .collect::<Vec<_>>()
                .join(", ")
        };
        BomError::NoMatchingVariant {
            refdes: p.refdes.clone(),
            part: p.part_id.clone(),
            wanted: show(wanted.clone()),
            available: part
                .variants
                .iter()
                .map(|v| {
                    let vals = show(keys.iter().map(|k| (*k, v.params.get(*k).copied())).collect());
                    format!("{vals} ({})", v.mpn)
                })
                .collect(),
        }
    })
}

/// Equal to a part in a million (`22e-6` is `2.2e-5`).
fn same_value(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * a.abs().max(b.abs())
}

/// A value with an SI prefix: `10k`, `330`, `100n`, `2.2u`.
fn si(v: f64) -> String {
    const PREFIXES: [(f64, &str); 9] = [
        (1e9, "G"),
        (1e6, "M"),
        (1e3, "k"),
        (1.0, ""),
        (1e-3, "m"),
        (1e-6, "u"),
        (1e-9, "n"),
        (1e-12, "p"),
        (1e-15, "f"),
    ];
    if v == 0.0 || !v.is_finite() {
        return format!("{v}");
    }
    let (scale, prefix) = PREFIXES
        .iter()
        .find(|(s, _)| v.abs() >= *s * (1.0 - 1e-9))
        .copied()
        .unwrap_or((1e-15, "f"));
    let n = v / scale;
    let text = format!("{n:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    format!("{text}{prefix}")
}

/// Volts with up to two decimals: `3.3`, `5`, `3.05`.
fn fmt_volts(v: f64) -> String {
    let text = format!("{v:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Load every `part.toml` under `dir` into an id → part map (a repeated id
/// is an error).
pub fn load_parts_map(dir: &std::path::Path) -> Result<BTreeMap<String, PartFile>, String> {
    load_parts_maps(&[dir])
}

/// Load every `part.toml` under each of `dirs` into one id → part map; an
/// id declared twice, in one folder or across them, is an error naming both
/// files ([`slabvolt_parts::load_dirs`]).
pub fn load_parts_maps<P: AsRef<std::path::Path>>(dirs: &[P]) -> Result<BTreeMap<String, PartFile>, String> {
    let loaded = slabvolt_parts::load_dirs(dirs).map_err(|e| e.to_string())?;
    Ok(loaded.into_iter().map(|(_, p)| (p.part.id.clone(), p)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use slabvolt_parts::parse_part;

    /// A resistor pack with 330 ohm and 10 kohm variants (default 1 kohm).
    fn resistors() -> PartFile {
        parse_part(
            r#"
[part]
id = "generic.resistor"
name = "Chip resistor"
category = "passive/resistor"
model = "rust:resistor"
verification = "datasheet"
[[pin]]
number = "1"
name = "1"
[[pin]]
number = "2"
name = "2"
[analog]
kind = "resistor"
pins = ["1", "2"]
params = { resistance = { typ = 1000.0, tol = 0.01, unit = "ohm" } }
[[variant]]
label = "330 ohm"
mpn = "RC0603FR-07330RL"
manufacturer = "Yageo"
params = { resistance = 330.0 }
offers = [{ supplier = "lcsc", sku = "C22805", url = "https://www.lcsc.com/product-detail/C22805.html", price_zar_cents = 12 }]
[[variant]]
label = "10 kohm"
mpn = "RC0603FR-0710KL"
manufacturer = "Yageo"
params = { resistance = 10000.0 }
offers = [{ supplier = "lcsc", sku = "C98220" }]
[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"
"#,
        )
        .unwrap()
    }

    fn library() -> BTreeMap<String, PartFile> {
        BTreeMap::from([("generic.resistor".to_owned(), resistors())])
    }

    fn r(refdes: &str, ohms: f64) -> BomPlacement {
        BomPlacement::new(refdes, "generic.resistor").with_param("resistance", ohms)
    }

    #[test]
    fn json_matches_csv_and_escapes_strings() {
        let mut bom = Bom::from_placements(&library(), &[r("R1", 330.0), r("R2", 330.0), r("R3", 10000.0)]).unwrap();
        bom.lines[0].manufacturer = "A \"quoted\"\nname\\".into();
        bom.lines[1].sku = None;
        let json = bom.to_json();
        for expected in [
            r#""references": ["R1", "R2"]"#,
            r#""manufacturer": "A \"quoted\"\nname\\""#,
            r#""quantity": 2"#,
            r#""unit_price_zar": 0.12"#,
            r#""extended_price_zar": 0.24"#,
            r#""unit_price_zar": null"#,
            r#""sku": null"#,
            r#""totals": {"quantity": 3, "price_zar": 0.24, "price_zar_cents": 24, "unpriced_lines": 1}"#,
        ] {
            assert!(json.contains(expected), "missing {expected} in {json}");
        }
        let empty = Bom::default().to_json();
        assert!(empty.contains(r#""lines": []"#), "{empty}");
    }

    #[test]
    fn totals_csv_and_checklist() {
        let bom = Bom::from_placements(&library(), &[r("R1", 330.0), r("R2", 330.0)])
            .unwrap()
            .with_title("test");
        assert_eq!(bom.total_zar_cents(), 24);
        let csv = bom.to_csv();
        assert!(csv.contains("\"R1, R2\""));
        assert!(csv.contains("RC0603FR-07330RL"));
        assert!(csv.contains("https://www.lcsc.com/product-detail/C22805.html"));
        assert!(csv.contains("0.12"));
        assert!(csv.contains("TOTAL"));
        let check = bom.checklist();
        assert!(check.contains("Build checklist: test"));
        assert!(check.contains("R1, R2"));
        assert!(check.contains("Pre-power"));
        assert!(check.contains("no bench supply"), "{check}");
        assert!(!check.contains("ESP32-C3"), "{check}");
    }

    /// The resistance picks the variant: 10 kohm is not bought as 330 ohm.
    #[test]
    fn the_placement_value_picks_the_variant() {
        let bom = Bom::from_placements(&library(), &[r("R1", 10e3), r("R2", 330.0), r("R3", 1e4)]).unwrap();
        let mpns: Vec<(&str, Vec<String>)> = bom
            .lines
            .iter()
            .map(|l| (l.mpn.as_str(), l.references.clone()))
            .collect();
        assert_eq!(
            mpns,
            vec![
                ("RC0603FR-0710KL", vec!["R1".to_owned(), "R3".to_owned()]),
                ("RC0603FR-07330RL", vec!["R2".to_owned()]),
            ]
        );
        assert_eq!(bom.lines[0].unit_price_zar_cents, None);
        assert_eq!(bom.lines[0].sku.as_deref(), Some("C98220"));
    }

    /// No variant with the value: an error naming the reference, never another value.
    #[test]
    fn a_value_with_no_variant_names_the_reference() {
        let err = Bom::from_placements(&library(), &[r("R2", 330.0), r("R7", 4700.0)]).unwrap_err();
        assert_eq!(
            err.to_string(),
            "R7: no generic.resistor variant has resistance = 4.7k \
             (variants: resistance = 330 (RC0603FR-07330RL), resistance = 10k (RC0603FR-0710KL))"
        );
        // Left unset, the value is the [analog] default (1 kohm): no variant either.
        let err = Bom::from_placements(&library(), &[BomPlacement::new("R1", "generic.resistor")]).unwrap_err();
        assert!(
            matches!(&err, BomError::NoMatchingVariant { refdes, wanted, .. } if refdes == "R1" && wanted == "resistance = 1k"),
            "{err}"
        );
    }

    /// A resistor variant that does not state its value is never bought.
    #[test]
    fn a_variant_without_its_value_never_matches() {
        let mut part = resistors();
        for v in &mut part.variants {
            v.params.clear();
        }
        let lib = BTreeMap::from([("generic.resistor".to_owned(), part)]);
        assert!(matches!(
            Bom::from_placements(&lib, &[r("R1", 330.0)]),
            Err(BomError::NoMatchingVariant { .. })
        ));
    }

    #[test]
    fn lenient_lists_the_rest_and_every_problem() {
        let (bom, errors) = Bom::from_placements_lenient(
            &library(),
            &[r("R1", 330.0), BomPlacement::new("X1", "nope"), r("R9", 1.0)],
        );
        assert_eq!(bom.lines.len(), 1);
        let errors: Vec<String> = errors.iter().map(ToString::to_string).collect();
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[0], "X1: unknown part 'nope'");
        assert!(
            errors[1].starts_with("R9: no generic.resistor variant has resistance = 1 "),
            "{}",
            errors[1]
        );
    }

    #[test]
    fn unknown_part_errors() {
        let err = Bom::from_placements(&BTreeMap::new(), &[BomPlacement::new("R1", "nope")]).unwrap_err();
        assert_eq!(
            err,
            BomError::UnknownPart {
                refdes: "R1".into(),
                part: "nope".into()
            }
        );
    }

    /// The power steps name the circuit's supply, rail and rated parts.
    #[test]
    fn the_checklist_uses_the_circuit_supply() {
        let supply = |volts| Supply {
            reference: "PSU".into(),
            volts,
            rail: "VDD".into(),
            ground: "GND".into(),
            limits: vec![RailLimit {
                reference: "U1".into(),
                part: "ti.ne555".into(),
                min: 4.5,
                max: 16.0,
            }],
        };
        let check = Bom::default().with_supplies(vec![supply(5.0)]).checklist();
        assert!(
            check.contains("- [ ] Supply PSU set to 5 V on VDD (U1 ti.ne555 rated 4.5–16 V)\n"),
            "{check}"
        );
        assert!(check.contains("- [ ] No shorts between VDD and GND\n"), "{check}");
        assert!(check.contains("- [ ] VDD rail reads about 5 V\n"), "{check}");
        assert!(!check.contains("Warning"), "{check}");
        assert!(!check.contains("3.3 V"), "{check}");
        let check = Bom::default().with_supplies(vec![supply(3.3)]).checklist();
        assert!(
            check.contains("**Warning:** 3.3 V is outside U1's rated 4.5–16 V"),
            "{check}"
        );
    }

    #[test]
    fn si_values() {
        for (v, s) in [
            (330.0, "330"),
            (1e4, "10k"),
            (4.7e3, "4.7k"),
            (1e-7, "100n"),
            (2.2e-5, "22u"),
            (1e6, "1M"),
        ] {
            assert_eq!(si(v), s);
        }
    }
}
