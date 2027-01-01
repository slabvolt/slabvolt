// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Cited electrical interface, decoupling, stress limit, I2C, and polarity
//! metadata for `part.toml` (`[interface]`, #136).
//!
//! Every rating used by an electrical rule check carries either a traceable
//! [`RatingSource`] (document or URL plus a page or clause locator) or
//! `pending = true`. Pending figures never produce hard errors.

use serde::Deserialize;

use crate::PartFile;

/// Valid values for [`PolaritySpec::kind`].
pub const POLARITY_KINDS: [&str; 3] = ["polarized_capacitor", "led", "diode"];

/// A traceable datasheet or standard citation for a rating or interface figure.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RatingSource {
    /// Document title, datasheet code, or standard (e.g. `"ESP32-C3 Datasheet"`, `"UM10204"`).
    #[serde(default)]
    pub document: Option<String>,
    /// Source URL (optional when `document` or `[part].datasheet` is present).
    #[serde(default)]
    pub url: Option<String>,
    /// Document revision (e.g. `"v2.5"`, `"SLFS022K"`).
    #[serde(default)]
    pub rev: Option<String>,
    /// Publication or revision date (e.g. `"2024-06"`).
    #[serde(default)]
    pub date: Option<String>,
    /// Page number in the document.
    #[serde(default)]
    pub page: Option<u32>,
    /// Section, table, or clause locator (e.g. `"Table 5-4"`, `"Section 5.3"`).
    #[serde(default)]
    pub clause: Option<String>,
}

impl RatingSource {
    /// Format a compact, human-readable citation string.
    #[must_use]
    pub fn format_citation(&self, fallback_url: Option<&str>) -> String {
        let mut parts = Vec::new();
        if let Some(doc) = self.document.as_deref().filter(|s| !s.trim().is_empty()) {
            parts.push(doc.trim().to_owned());
        }
        if let Some(rev) = self.rev.as_deref().filter(|s| !s.trim().is_empty()) {
            parts.push(rev.trim().to_owned());
        }
        if let Some(date) = self.date.as_deref().filter(|s| !s.trim().is_empty()) {
            parts.push(format!("({date})"));
        }
        if let Some(clause) = self.clause.as_deref().filter(|s| !s.trim().is_empty()) {
            parts.push(clause.trim().to_owned());
        }
        if let Some(page) = self.page {
            parts.push(format!("p. {page}"));
        }
        let head = parts.join(", ");
        let url = self
            .url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| fallback_url.filter(|s| !s.trim().is_empty()));
        match (head.is_empty(), url) {
            (false, Some(u)) => format!("{head} ({u})"),
            (false, None) => head,
            (true, Some(u)) => u.to_owned(),
            (true, None) => String::new(),
        }
    }

    /// Validate that the citation identifies a document and a page or clause locator.
    pub fn check(&self, field_path: &str, has_part_datasheet: bool, out: &mut Vec<String>) {
        let has_doc = self.document.as_deref().is_some_and(|s| !s.trim().is_empty())
            || self.url.as_deref().is_some_and(|s| !s.trim().is_empty())
            || has_part_datasheet;
        if !has_doc {
            out.push(format!(
                "{field_path}.source must set 'document' or 'url' (or [part].datasheet)"
            ));
        }
        let has_locator = self.page.is_some() || self.clause.as_deref().is_some_and(|s| !s.trim().is_empty());
        if !has_locator {
            out.push(format!("{field_path}.source must include a 'page' or 'clause' locator"));
        }
    }
}

/// A single electrical rating or interface threshold with an optional citation.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CitedValue {
    /// Numeric value in SI base units (`V`, `A`, `W`, `F`, or dimensionless ratio).
    #[serde(default)]
    pub value: Option<f64>,
    /// SI unit label (e.g. `"V"`, `"A"`, `"W"`, `"F"`).
    #[serde(default)]
    pub unit: Option<String>,
    /// Operating condition under which the figure holds (e.g. `"VDD = 3.3 V"`).
    #[serde(default)]
    pub condition: Option<String>,
    /// True when the figure has not yet been verified against the datasheet.
    /// Pending ratings are skipped by hard-fail checks.
    #[serde(default)]
    pub pending: bool,
    /// Datasheet or standard source.
    #[serde(default)]
    pub source: Option<RatingSource>,
}

impl CitedValue {
    /// The usable numeric value, or `None` if `pending = true` or absent/non-finite.
    #[must_use]
    pub fn effective_value(&self) -> Option<f64> {
        if self.pending {
            return None;
        }
        self.value.filter(|v| v.is_finite())
    }

    /// True when the value has a traceable datasheet/standard citation and is not pending.
    #[must_use]
    pub fn is_cited(&self) -> bool {
        !self.pending && self.effective_value().is_some() && self.source.is_some()
    }

    /// Format the citation string for findings, when a source is present.
    #[must_use]
    pub fn format_citation(&self, fallback_url: Option<&str>) -> Option<String> {
        self.source.as_ref().map(|s| {
            let base = s.format_citation(fallback_url);
            match self.condition.as_deref().filter(|c| !c.trim().is_empty()) {
                Some(cond) if !base.is_empty() => format!("{base} [{cond}]"),
                _ => base,
            }
        })
    }

    /// Validate value finiteness and citation completeness.
    pub fn check(&self, field_path: &str, has_part_datasheet: bool, out: &mut Vec<String>) {
        if let Some(v) = self.value
            && !v.is_finite()
        {
            out.push(format!("{field_path}.value must be finite"));
        }
        if !self.pending && self.value.is_none() {
            out.push(format!("{field_path} must set 'value' or 'pending = true'"));
        }
        if let Some(src) = &self.source {
            src.check(field_path, has_part_datasheet, out);
        }
    }
}

/// Digital logic-level thresholds and input voltage limits (`[interface.logic]`).
#[derive(Debug, Clone, Deserialize, PartialEq, Default, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogicInterface {
    /// Reference supply voltage (V) for fixed-voltage thresholds, if applicable.
    #[serde(default)]
    pub supply_v: Option<f64>,
    /// Minimum input high voltage (V).
    #[serde(default)]
    pub vih_min: Option<CitedValue>,
    /// Maximum input low voltage (V).
    #[serde(default)]
    pub vil_max: Option<CitedValue>,
    /// Minimum output high voltage (V).
    #[serde(default)]
    pub voh_min: Option<CitedValue>,
    /// Maximum output low voltage (V).
    #[serde(default)]
    pub vol_max: Option<CitedValue>,
    /// Minimum input high voltage as a fraction of supply VDD/VCC (e.g. `0.75`).
    #[serde(default)]
    pub vih_min_vdd_ratio: Option<CitedValue>,
    /// Maximum input low voltage as a fraction of supply VDD/VCC (e.g. `0.25`).
    #[serde(default)]
    pub vil_max_vdd_ratio: Option<CitedValue>,
    /// Minimum output high voltage as a fraction of supply VDD/VCC (e.g. `0.8`).
    #[serde(default)]
    pub voh_min_vdd_ratio: Option<CitedValue>,
    /// Maximum output low voltage as a fraction of supply VDD/VCC (e.g. `0.1`).
    #[serde(default)]
    pub vol_max_vdd_ratio: Option<CitedValue>,
    /// Absolute maximum voltage allowed on a digital input/IO pin (V).
    #[serde(default)]
    pub v_in_abs_max: Option<CitedValue>,
    /// Maximum digital input voltage expressed as `VDD + offset` (V), e.g. `0.3` for `VDD + 0.3 V`.
    #[serde(default)]
    pub v_in_max_vdd_offset: Option<CitedValue>,
}

impl LogicInterface {
    /// Resolve `VIH_min` (V) at `rail_v` along with its citation, when cited and not pending.
    #[must_use]
    pub fn resolve_vih_min(&self, rail_v: f64, fallback_url: Option<&str>) -> Option<(f64, String)> {
        if let Some(cv) = self.vih_min_vdd_ratio.as_ref().filter(|c| c.is_cited()) {
            let ratio = cv.effective_value()?;
            let cite = cv.format_citation(fallback_url)?;
            return Some((ratio * rail_v, cite));
        }
        if let Some(cv) = self.vih_min.as_ref().filter(|c| c.is_cited()) {
            let val = cv.effective_value()?;
            let cite = cv.format_citation(fallback_url)?;
            return Some((val, cite));
        }
        None
    }

    /// Resolve `VIL_max` (V) at `rail_v` along with its citation, when cited and not pending.
    #[must_use]
    pub fn resolve_vil_max(&self, rail_v: f64, fallback_url: Option<&str>) -> Option<(f64, String)> {
        if let Some(cv) = self.vil_max_vdd_ratio.as_ref().filter(|c| c.is_cited()) {
            let ratio = cv.effective_value()?;
            let cite = cv.format_citation(fallback_url)?;
            return Some((ratio * rail_v, cite));
        }
        if let Some(cv) = self.vil_max.as_ref().filter(|c| c.is_cited()) {
            let val = cv.effective_value()?;
            let cite = cv.format_citation(fallback_url)?;
            return Some((val, cite));
        }
        None
    }

    /// Resolve `VOH_min` (V) at `rail_v` along with its citation, when cited and not pending.
    #[must_use]
    pub fn resolve_voh_min(&self, rail_v: f64, fallback_url: Option<&str>) -> Option<(f64, String)> {
        if let Some(cv) = self.voh_min_vdd_ratio.as_ref().filter(|c| c.is_cited()) {
            let ratio = cv.effective_value()?;
            let cite = cv.format_citation(fallback_url)?;
            return Some((ratio * rail_v, cite));
        }
        if let Some(cv) = self.voh_min.as_ref().filter(|c| c.is_cited()) {
            let val = cv.effective_value()?;
            let cite = cv.format_citation(fallback_url)?;
            return Some((val, cite));
        }
        None
    }

    /// Resolve `VOL_max` (V) at `rail_v` along with its citation, when cited and not pending.
    #[must_use]
    pub fn resolve_vol_max(&self, rail_v: f64, fallback_url: Option<&str>) -> Option<(f64, String)> {
        if let Some(cv) = self.vol_max_vdd_ratio.as_ref().filter(|c| c.is_cited()) {
            let ratio = cv.effective_value()?;
            let cite = cv.format_citation(fallback_url)?;
            return Some((ratio * rail_v, cite));
        }
        if let Some(cv) = self.vol_max.as_ref().filter(|c| c.is_cited()) {
            let val = cv.effective_value()?;
            let cite = cv.format_citation(fallback_url)?;
            return Some((val, cite));
        }
        None
    }

    /// Resolve maximum safe input voltage (V) at `rail_v`, returning `(limit_v, is_abs_max, citation)`.
    #[must_use]
    pub fn resolve_v_in_max(&self, rail_v: Option<f64>, fallback_url: Option<&str>) -> Option<(f64, bool, String)> {
        let abs = self.v_in_abs_max.as_ref().and_then(|cv| {
            let v = cv.effective_value()?;
            let cite = cv.format_citation(fallback_url);
            Some((v, cv.is_cited(), cite))
        });
        let offset = self.v_in_max_vdd_offset.as_ref().and_then(|cv| {
            let off = cv.effective_value()?;
            let base = rail_v?;
            let cite = cv.format_citation(fallback_url);
            Some((base + off, cv.is_cited(), cite))
        });
        let chosen = match (abs, offset) {
            (Some(a), Some(b)) => {
                if a.0 <= b.0 {
                    a
                } else {
                    b
                }
            }
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => return None,
        };
        let cite = chosen.2.unwrap_or_default();
        Some((chosen.0, chosen.1, cite))
    }

    fn check(&self, has_part_datasheet: bool, out: &mut Vec<String>) {
        let fields: [(&str, &Option<CitedValue>); 10] = [
            ("interface.logic.vih_min", &self.vih_min),
            ("interface.logic.vil_max", &self.vil_max),
            ("interface.logic.voh_min", &self.voh_min),
            ("interface.logic.vol_max", &self.vol_max),
            ("interface.logic.vih_min_vdd_ratio", &self.vih_min_vdd_ratio),
            ("interface.logic.vil_max_vdd_ratio", &self.vil_max_vdd_ratio),
            ("interface.logic.voh_min_vdd_ratio", &self.voh_min_vdd_ratio),
            ("interface.logic.vol_max_vdd_ratio", &self.vol_max_vdd_ratio),
            ("interface.logic.v_in_abs_max", &self.v_in_abs_max),
            ("interface.logic.v_in_max_vdd_offset", &self.v_in_max_vdd_offset),
        ];
        for (name, val) in fields {
            if let Some(cv) = val {
                cv.check(name, has_part_datasheet, out);
            }
        }
    }
}

/// Decoupling / bypass capacitor requirement for a power pin (`[interface.decoupling]`).
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DecouplingSpec {
    /// Power pin name or number that requires local decoupling (e.g. `"VCC"`, `"VOUT"`).
    pub pin: String,
    /// Minimum recommended bypass capacitance (F).
    #[serde(default)]
    pub min_capacitance: Option<CitedValue>,
    /// Optional placement or capacitor-type guidance.
    #[serde(default)]
    pub note: Option<String>,
}

/// Cited current, power, and reverse-voltage stress limits (`[interface.limits]`).
#[derive(Debug, Clone, Deserialize, PartialEq, Default, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LimitsSpec {
    /// Maximum continuous forward current (A), e.g. for LEDs and diodes.
    #[serde(default)]
    pub if_max: Option<CitedValue>,
    /// Maximum output current (A), e.g. for regulators, drivers, or MCU GPIOs.
    #[serde(default)]
    pub i_out_max: Option<CitedValue>,
    /// Maximum continuous power dissipation (W).
    #[serde(default)]
    pub p_max: Option<CitedValue>,
    /// Maximum reverse voltage (V), e.g. LED `VR` or polarized capacitor rating.
    #[serde(default)]
    pub v_rev_max: Option<CitedValue>,
}

impl LimitsSpec {
    fn check(&self, has_part_datasheet: bool, out: &mut Vec<String>) {
        let fields: [(&str, &Option<CitedValue>); 4] = [
            ("interface.limits.if_max", &self.if_max),
            ("interface.limits.i_out_max", &self.i_out_max),
            ("interface.limits.p_max", &self.p_max),
            ("interface.limits.v_rev_max", &self.v_rev_max),
        ];
        for (name, val) in fields {
            if let Some(cv) = val {
                cv.check(name, has_part_datasheet, out);
            }
        }
    }
}

/// Polarity metadata for polarized 2-pin parts (`[interface.polarity]`).
#[derive(Debug, Clone, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolaritySpec {
    /// Pin number or name of the positive / anode terminal.
    pub positive: String,
    /// Pin number or name of the negative / cathode terminal.
    pub negative: String,
    /// Part polarity class: `"polarized_capacitor"`, `"led"`, or `"diode"` ([`POLARITY_KINDS`]).
    pub kind: String,
}

/// I2C bus interface metadata (`[interface.i2c]`).
#[derive(Debug, Clone, Deserialize, PartialEq, Default, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct I2cInterface {
    /// On-board pull-up resistance (ohm) when the part is a breakout module with built-in pull-ups.
    #[serde(default)]
    pub internal_pullup_ohms: Option<f64>,
    /// Input capacitance per I2C pin (pF), e.g. 10 pF max per UM10204 Table 10.
    #[serde(default)]
    pub pin_capacitance_pf: Option<f64>,
}

/// Cited electrical interface, decoupling, stress, and polarity metadata (`[interface]`).
#[derive(Debug, Clone, Deserialize, PartialEq, Default, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InterfaceSpec {
    /// Digital logic-level thresholds and input voltage limits.
    #[serde(default)]
    pub logic: Option<LogicInterface>,
    /// Bypass / stability capacitor requirement.
    #[serde(default)]
    pub decoupling: Option<DecouplingSpec>,
    /// Current, power, and reverse-voltage stress limits.
    #[serde(default)]
    pub limits: Option<LimitsSpec>,
    /// Polarity metadata for polarized parts.
    #[serde(default)]
    pub polarity: Option<PolaritySpec>,
    /// I2C bus properties (internal pull-ups, pin capacitance).
    #[serde(default)]
    pub i2c: Option<I2cInterface>,
}

impl InterfaceSpec {
    /// Validate all interface sub-blocks against the owning part's pins and datasheet.
    pub fn check(&self, part: &PartFile, out: &mut Vec<String>) {
        let has_ds = part.part.datasheet.as_deref().is_some_and(|s| !s.trim().is_empty());
        if let Some(logic) = &self.logic {
            logic.check(has_ds, out);
        }
        if let Some(dec) = &self.decoupling {
            if part.pin(&dec.pin).is_none() {
                out.push(format!(
                    "interface.decoupling.pin '{}' is not a pin of the part",
                    dec.pin
                ));
            }
            if let Some(cv) = &dec.min_capacitance {
                cv.check("interface.decoupling.min_capacitance", has_ds, out);
            }
        }
        if let Some(limits) = &self.limits {
            limits.check(has_ds, out);
        }
        if let Some(pol) = &self.polarity {
            if !POLARITY_KINDS.contains(&pol.kind.as_str()) {
                out.push(format!(
                    "interface.polarity.kind '{}' is unknown (expected {})",
                    pol.kind,
                    POLARITY_KINDS.join(", ")
                ));
            }
            if part.pin(&pol.positive).is_none() {
                out.push(format!(
                    "interface.polarity.positive '{}' is not a pin of the part",
                    pol.positive
                ));
            }
            if part.pin(&pol.negative).is_none() {
                out.push(format!(
                    "interface.polarity.negative '{}' is not a pin of the part",
                    pol.negative
                ));
            }
        }
        if let Some(i2c) = &self.i2c {
            if let Some(r) = i2c.internal_pullup_ohms
                && (!r.is_finite() || r <= 0.0)
            {
                out.push("interface.i2c.internal_pullup_ohms must be positive".into());
            }
            if let Some(c) = i2c.pin_capacitance_pf
                && (!c.is_finite() || c < 0.0)
            {
                out.push("interface.i2c.pin_capacitance_pf must be non-negative".into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::parse_part;

    const BASE_PART: &str = r#"
format = 1
[part]
id = "test.chip"
name = "Test Chip"
category = "ic/logic"
datasheet = "https://example.invalid/test.pdf"
model = "rust:cmos-gate"
verification = "datasheet"
api = 1
capabilities = ["rust.model"]

[[pin]]
number = "1"
name = "VCC"
kind = "power"
[[pin]]
number = "2"
name = "GND"
kind = "ground"
[[pin]]
number = "3"
name = "IN"
kind = "input"
[[pin]]
number = "4"
name = "OUT"
kind = "output"

[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"
"#;

    #[test]
    fn parses_cited_interface_and_formats_citation() {
        let src = format!(
            r#"{BASE_PART}
[interface.logic]
vih_min_vdd_ratio = {{ value = 0.75, source = {{ document = "Test DS", rev = "v1.0", clause = "Table 5-4", page = 40 }} }}
v_in_abs_max = {{ value = 3.6, unit = "V", source = {{ document = "Test DS", clause = "Table 5-1" }} }}
voh_min_vdd_ratio = {{ pending = true }}

[interface.decoupling]
pin = "VCC"
min_capacitance = {{ value = 100e-9, unit = "F", source = {{ document = "Test DS", clause = "Section 6.2" }} }}

[interface.limits]
i_out_max = {{ value = 0.04, unit = "A", source = {{ document = "Test DS", clause = "Table 5-4" }} }}
"#
        );
        let part = parse_part(&src).expect("parse part with [interface]");
        assert!(part.check().is_empty(), "expected clean check, got: {:?}", part.check());
        let iface = part.interface.as_ref().expect("interface present");
        let logic = iface.logic.as_ref().expect("logic present");
        let vih = logic.vih_min_vdd_ratio.as_ref().expect("vih present");
        assert_eq!(vih.effective_value(), Some(0.75));
        let cite = vih.format_citation(part.part.datasheet.as_deref()).expect("citation");
        assert!(cite.contains("Test DS"), "{cite}");
        assert!(cite.contains("Table 5-4"), "{cite}");
        assert!(cite.contains("p. 40"), "{cite}");
        assert_eq!(logic.voh_min_vdd_ratio.as_ref().unwrap().effective_value(), None);
        assert!(logic.voh_min_vdd_ratio.as_ref().unwrap().pending);
    }

    #[test]
    fn check_rejects_source_without_page_or_clause() {
        let src = format!(
            r#"{BASE_PART}
[interface.logic]
v_in_abs_max = {{ value = 3.6, unit = "V", source = {{ document = "Test DS", rev = "v1.0" }} }}
"#
        );
        let part = parse_part(&src).expect("parse part");
        let problems = part.check();
        assert!(
            problems.iter().any(|p| p.contains("page") && p.contains("clause")),
            "expected locator error, got: {problems:?}"
        );
    }

    #[test]
    fn check_rejects_decoupling_for_unknown_pin() {
        let src = format!(
            r#"{BASE_PART}
[interface.decoupling]
pin = "NO_SUCH_PIN"
min_capacitance = {{ value = 100e-9, unit = "F", source = {{ document = "Test DS", clause = "Sec 6" }} }}
"#
        );
        let part = parse_part(&src).expect("parse part");
        let problems = part.check();
        assert!(
            problems.iter().any(|p| p.contains("NO_SUCH_PIN")),
            "expected unknown pin error, got: {problems:?}"
        );
    }
}
