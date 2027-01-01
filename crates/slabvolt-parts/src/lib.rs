// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Parts library: the `part.toml` schema and a loader.
//!
//! Part data is licensed CC-BY-SA-4.0 (see parts/LICENSE.md).
//!
//! Besides metadata, electrical ratings and purchasable variants, a part
//! may list its pins (`[[pin]]`) and an analog model (`[analog]`): either a
//! primitive device (resistor, capacitor, LED, ...) or a SPICE subcircuit
//! from a library file next to `part.toml`, with min/typ/max/tolerance
//! parameters. `slabvolt-components` turns a placed part into solver devices.

use serde::Deserialize;
use std::collections::BTreeMap;

pub mod breadboard;
pub mod creator;
pub mod interface;
pub use breadboard::{BreadboardPackage, BreadboardPin, BreadboardSpec};
pub mod pack;
pub use interface::{
    CitedValue, DecouplingSpec, I2cInterface, InterfaceSpec, LimitsSpec, LogicInterface, POLARITY_KINDS, PolaritySpec,
    RatingSource,
};
pub mod schema;
pub mod spice_import;
pub use pack::{
    API, Anchor, CAPABILITIES, End, Expect, FORMAT, PackTest, Paint, SUPPORTED_CAPABILITIES, SYMBOL_CLASSES, Symbol,
    SymbolFile, SymbolPoint, SymbolShape, SymbolView, VIEWS, parse_symbol,
};

/// A min/typ/max electrical parameter with a unit.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
pub struct Param {
    /// Minimum value.
    pub min: Option<f64>,
    /// Typical value.
    pub typ: Option<f64>,
    /// Maximum value.
    pub max: Option<f64>,
    /// SI unit, for example `V` or `A`.
    pub unit: String,
    /// Free-text note.
    pub note: Option<String>,
}

/// A supplier offer for a variant.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
pub struct Offer {
    /// Supplier key, for example `lcsc`.
    pub supplier: String,
    /// Supplier SKU.
    pub sku: String,
    /// Product page URL, if known.
    #[serde(default)]
    pub url: Option<String>,
    /// Snapshot unit price in ZAR cents (dated; not live).
    #[serde(default)]
    pub price_zar_cents: Option<u64>,
}

/// A purchasable variant of a part.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
pub struct Variant {
    /// Human label.
    pub label: String,
    /// Manufacturer part number.
    pub mpn: String,
    /// Manufacturer.
    pub manufacturer: String,
    /// Footprint reference (name only).
    pub footprint: Option<String>,
    /// Supplier offers.
    #[serde(default)]
    pub offers: Vec<Offer>,
    /// The values this variant is, for parts whose value is chosen per
    /// placement ([`PartFile::value_params`]), for example
    /// `params = { resistance = 330.0 }`. A BOM picks the variant whose
    /// params equal the placement's (or the `[analog]` default).
    #[serde(default)]
    pub params: BTreeMap<String, f64>,
}

/// Core metadata of a part.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
pub struct PartMeta {
    /// Unique id, for example `bosch.bme280`.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Category path.
    pub category: String,
    /// Datasheet URL.
    pub datasheet: Option<String>,
    /// Behaviour model reference (`rust:`, `wasm:` or `spice:`).
    pub model: String,
    /// `datasheet`, `bench-measured` or `community`.
    pub verification: String,
    /// Component API generation the pack was written for ([`pack::API`]).
    #[serde(default)]
    pub api: Option<u32>,
    /// Engine features the pack needs ([`pack::CAPABILITIES`]).
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// `false` for bench equipment that is never bought (default true).
    #[serde(default)]
    pub bom: Option<bool>,
}

/// Provenance and licence record for an imported third-party SPICE model.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelSource {
    /// Source URL where the unencrypted model was retrieved.
    pub url: String,
    /// Retrieval date (ISO-8601).
    pub retrieved: String,
    /// Lower-case hex SHA-256 of the exact imported model bytes.
    pub sha256: String,
    /// SPDX licence identifier or licence statement.
    pub license: String,
    /// Whether the licence permits redistributing the model file inside the pack.
    pub redistributable: bool,
    /// Original copyright notice, if any.
    #[serde(default)]
    pub copyright: Option<String>,
    /// Instructions for user-side fetch when `redistributable` is `false`.
    #[serde(default)]
    pub fetch_hint: Option<String>,
    /// Optional `.lib` section name imported from the file.
    #[serde(default)]
    pub section: Option<String>,
}

/// Licence of the part data and artwork.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
pub struct PartLicense {
    /// Licence of the data, normally `CC-BY-SA-4.0`.
    pub data: String,
    /// Licence of symbols and breadboard art.
    pub artwork: String,
}

/// A pin of the part.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
pub struct Pin {
    /// Pin number on the package, for example `1`.
    pub number: String,
    /// Pin name, for example `VDD`.
    pub name: String,
    /// `power`, `ground`, `input`, `output`, `io` or `passive`
    /// ([`PIN_KINDS`]).
    pub kind: Option<String>,
}

/// Pin kinds a `[[pin]]` may declare.
pub const PIN_KINDS: [&str; 6] = ["power", "ground", "input", "output", "io", "passive"];

/// Which value of a toleranced parameter to use.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Corner {
    /// The typical value.
    #[default]
    Typical,
    /// The minimum (or `typ * (1 - tol)`).
    Min,
    /// The maximum (or `typ * (1 + tol)`).
    Max,
    /// A deviation in -1..=1 from typical towards min (negative) or max
    /// (positive), for Monte Carlo and sweeps.
    Deviation(f64),
}

/// A model parameter with optional spread.
#[derive(Debug, Clone, Deserialize, PartialEq, Default, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParamSpec {
    /// Minimum value.
    pub min: Option<f64>,
    /// Typical value.
    pub typ: Option<f64>,
    /// Maximum value.
    pub max: Option<f64>,
    /// Relative tolerance, e.g. 0.01 for 1 % (used when min/max are absent).
    pub tol: Option<f64>,
    /// SI unit.
    pub unit: Option<String>,
    /// Free-text note (source of the value, conditions).
    pub note: Option<String>,
}

impl ParamSpec {
    /// A bare value.
    pub fn value(v: f64) -> Self {
        Self {
            typ: Some(v),
            ..Self::default()
        }
    }

    /// The typical value: `typ`, else the middle of `min` and `max`.
    pub fn typical(&self) -> Option<f64> {
        self.typ.or(match (self.min, self.max) {
            (Some(a), Some(b)) => Some(0.5 * (a + b)),
            (a, b) => a.or(b),
        })
    }

    fn low(&self) -> Option<f64> {
        self.min.or_else(|| Some(self.typical()? * (1.0 - self.tol?)))
    }

    fn high(&self) -> Option<f64> {
        self.max.or_else(|| Some(self.typical()? * (1.0 + self.tol?)))
    }

    /// The value at a corner (the typical value when the spread is unknown).
    pub fn at(&self, corner: Corner) -> Option<f64> {
        let typ = self.typical()?;
        Some(match corner {
            Corner::Typical => typ,
            Corner::Min => self.low().unwrap_or(typ),
            Corner::Max => self.high().unwrap_or(typ),
            Corner::Deviation(k) => {
                let k = k.clamp(-1.0, 1.0);
                if k < 0.0 {
                    typ + k * (typ - self.low().unwrap_or(typ))
                } else {
                    typ + k * (self.high().unwrap_or(typ) - typ)
                }
            }
        })
    }

    /// Relative tolerance: `tol`, else derived from min/max around typ.
    pub fn tolerance(&self) -> Option<f64> {
        self.tol.or_else(|| {
            let typ = self.typical()?;
            let spread = (self.max? - typ).abs().max((typ - self.min?).abs());
            (typ != 0.0).then(|| spread / typ.abs())
        })
    }
}

/// A model parameter: a bare number or a [`ParamSpec`] table.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(untagged)]
pub enum ModelParam {
    /// A plain value.
    Value(f64),
    /// Value with spread and unit.
    Spec(ParamSpec),
}

impl ModelParam {
    /// As a [`ParamSpec`].
    pub fn spec(&self) -> ParamSpec {
        match self {
            Self::Value(v) => ParamSpec::value(*v),
            Self::Spec(s) => s.clone(),
        }
    }
}

/// Analog device kinds a part can map to.
pub const ANALOG_KINDS: &[&str] = &[
    "resistor",
    "capacitor",
    "inductor",
    "diode",
    "led",
    "npn",
    "pnp",
    "nmos",
    "pmos",
    "photodiode",
    "motor",
    "relay",
    "servo",
    "half_h",
    "hc_gates",
    "hc595",
    "tb6612",
    "load",
    "switch",
    "potentiometer",
    "subckt",
];

/// How the part is simulated by the analog solver.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnalogModel {
    /// One of [`ANALOG_KINDS`].
    pub kind: String,
    /// Part pins (numbers or names) in device terminal order, e.g.
    /// anode then cathode, or the subcircuit's port order.
    pub pins: Vec<String>,
    /// Model parameters. Primitive kinds use `resistance`, `capacitance`
    /// (with `esr`, `esl`), `inductance` (with `rser`), SPICE diode/BJT model
    /// names (`is`, `n`, `rs`, `bf`, ...), MOSFET `.model` names for `nmos`
    /// and `pmos` (`level` 1 or 3, `vto`, `kp`, `lambda`, `rd`, `rs`, ...;
    /// pins drain, gate, source, with the bulk on the source, and `w`/`l`
    /// in metres, default 100 µm each as in SPICE), `photodiode` diode
    /// names plus `sensitivity` (A per W/m², photocurrent from the
    /// placement parameter `irradiance` in W/m²), LED extras (`vf`, `if`,
    /// `wavelength`, `eqe`), `tc1`/`tc2`, `voltage` and `current` for a
    /// `load`, `ron` and `roff` for a `switch` (state from the placement
    /// parameter `closed`), or `resistance` (end to end) for a
    /// `potentiometer` (pins: end, wiper, end; wiper from the placement
    /// parameter `position`). For `subckt` they are passed as subcircuit
    /// parameters.
    #[serde(default)]
    pub params: BTreeMap<String, ModelParam>,
    /// SPICE library file, relative to the directory of `part.toml`.
    pub file: Option<String>,
    /// Subcircuit name in `file`.
    pub subckt: Option<String>,
    /// Notes on the model's origin and limits.
    pub note: Option<String>,
    /// Tabulated curves the model reads, by name (`[analog.curves.<name>]`),
    /// such as a photodiode's `spectral` (relative sensitivity against
    /// wavelength in nm) and `angular` (against incidence angle in degrees).
    #[serde(default)]
    pub curves: BTreeMap<String, Curve>,
}

/// A curve read off a datasheet figure: `y` against `x`, interpolated
/// linearly and held at its end values outside `x`'s range.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Curve {
    /// Unit of `x` (for example `nm` or `deg`).
    pub x_unit: Option<String>,
    /// Where the points come from (figure, reading method).
    pub source: Option<String>,
    /// Abscissae, strictly rising.
    pub x: Vec<f64>,
    /// Values at `x`.
    pub y: Vec<f64>,
}

impl Curve {
    /// The value at `x`.
    pub fn at(&self, x: f64) -> f64 {
        let (xs, ys) = (&self.x, &self.y);
        let n = xs.len().min(ys.len());
        if n == 0 || x.is_nan() {
            return f64::NAN;
        }
        if x <= xs[0] {
            return ys[0];
        }
        if x >= xs[n - 1] {
            return ys[n - 1];
        }
        let i = xs[..n].partition_point(|&v| v <= x);
        let (x0, x1, y0, y1) = (xs[i - 1], xs[i], ys[i - 1], ys[i]);
        y0 + (y1 - y0) * (x - x0) / (x1 - x0)
    }

    /// What is wrong with the table, if anything.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.x.len() != self.y.len() {
            out.push(format!(
                "x and y lengths differ ({} and {})",
                self.x.len(),
                self.y.len()
            ));
        }
        if self.x.len() < 2 {
            out.push("needs at least two points".into());
        }
        if self
            .x
            .windows(2)
            .any(|w| w[1].partial_cmp(&w[0]) != Some(std::cmp::Ordering::Greater))
        {
            out.push("x must be strictly rising".into());
        }
        if self.x.iter().chain(&self.y).any(|v| !v.is_finite()) {
            out.push("every point must be finite".into());
        }
        out
    }
}

/// A whole `part.toml` file.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
pub struct PartFile {
    /// Schema generation (top level, like circuit files); absent on a
    /// pre-pack part. [`parse_part`] refuses one newer than [`pack::FORMAT`].
    #[serde(default)]
    pub format: Option<u32>,
    /// Metadata.
    pub part: PartMeta,
    /// Pins.
    #[serde(default, rename = "pin")]
    pub pins: Vec<Pin>,
    /// Electrical parameters (free-form keys).
    #[serde(default)]
    #[schemars(with = "BTreeMap<String, serde_json::Value>")]
    pub electrical: BTreeMap<String, toml::Value>,
    /// Cited electrical interface, decoupling, stress, and polarity metadata (`[interface]`).
    #[serde(default)]
    pub interface: Option<InterfaceSpec>,
    /// Analog behaviour, if the part takes part in the analog solve.
    pub analog: Option<AnalogModel>,
    /// Purchasable variants.
    #[serde(default, rename = "variant")]
    pub variants: Vec<Variant>,
    /// Provenance and licence record for an imported SPICE model file.
    #[serde(default)]
    pub model_source: Option<ModelSource>,
    /// Licence block (required).
    pub license: PartLicense,
    /// Schematic symbol.
    #[serde(default)]
    pub symbol: Option<Symbol>,
    /// Pack-local test benches.
    #[serde(default, rename = "test")]
    pub tests: Vec<PackTest>,
    /// Optional physical breadboard dimensions and pin offsets (`[breadboard]`).
    #[serde(default)]
    pub breadboard: Option<BreadboardSpec>,
}

impl PartFile {
    /// An LED's peak emission wavelength (m), its `[analog] params`
    /// `wavelength`: the colour its symbol and glow are drawn in.
    pub fn led_wavelength(&self) -> Option<f64> {
        self.analog.as_ref()?.params.get("wavelength")?.spec().typ
    }

    /// The `[analog] params` a placement chooses for this part's kind
    /// (`resistance` for a resistor or potentiometer, `capacitance`,
    /// `inductance`): every `[[variant]]` must state them in its `params`
    /// so a BOM can pick the right one.
    pub fn value_params(&self) -> &'static [&'static str] {
        match self.analog.as_ref().map(|a| a.kind.as_str()) {
            Some("resistor" | "potentiometer") => &["resistance"],
            Some("capacitor") => &["capacitance"],
            Some("inductor") => &["inductance"],
            _ => &[],
        }
    }

    /// The typical `[analog]` value of parameter `key`, if the part has one.
    pub fn analog_default(&self, key: &str) -> Option<f64> {
        self.analog.as_ref()?.params.get(key)?.spec().typical()
    }

    /// The pin with this number or (case-insensitive) name.
    pub fn pin(&self, key: &str) -> Option<&Pin> {
        self.pins
            .iter()
            .find(|p| p.number == key)
            .or_else(|| self.pins.iter().find(|p| p.name.eq_ignore_ascii_case(key)))
    }

    /// Consistency problems (empty when the part is valid).
    pub fn check(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for p in &self.pins {
            if !seen.insert(p.number.as_str()) {
                out.push(format!("pin number {} is used twice", p.number));
            }
            if let Some(k) = p.kind.as_deref().filter(|k| !PIN_KINDS.contains(k)) {
                out.push(format!(
                    "pin {} has unknown pin kind '{k}' (expected {})",
                    p.number,
                    PIN_KINDS.join(", ")
                ));
            }
        }
        if let Some(a) = &self.analog {
            if !ANALOG_KINDS.contains(&a.kind.as_str()) {
                out.push(format!("unknown analog kind '{}'", a.kind));
            }
            if a.kind == "relay" && !(4..=5).contains(&a.pins.len()) {
                out.push(format!(
                    "analog kind 'relay' needs 4 (SPST) or 5 (SPDT) pins, got {}",
                    a.pins.len()
                ));
            }
            let want = match a.kind.as_str() {
                "npn" | "pnp" | "nmos" | "pmos" | "potentiometer" | "servo" => Some(3),
                "relay" => None,
                "half_h" => Some(16),
                "hc_gates" => Some(14),
                "hc595" => Some(16),
                "tb6612" => Some(24),
                "subckt" => None,
                _ => Some(2),
            };
            if let Some(n) = want.filter(|&n| n != a.pins.len()) {
                out.push(format!("analog kind '{}' needs {n} pins, got {}", a.kind, a.pins.len()));
            }
            for p in &a.pins {
                if self.pin(p).is_none() {
                    out.push(format!("analog pin '{p}' is not a pin of the part"));
                }
            }
            if a.kind == "subckt" && (a.file.is_none() || a.subckt.is_none()) {
                out.push("analog kind 'subckt' needs 'file' and 'subckt'".into());
            }
            for (k, v) in &a.params {
                if v.spec().typical().is_none() {
                    out.push(format!("analog parameter '{k}' has no value"));
                }
            }
        }
        if let Some(ms) = &self.model_source {
            if ms.url.trim().is_empty() {
                out.push("model_source.url is empty".into());
            }
            if ms.retrieved.trim().is_empty() {
                out.push("model_source.retrieved is empty".into());
            }
            if ms.license.trim().is_empty() {
                out.push("model_source.license is empty".into());
            }
            let valid_hash = ms.sha256.len() == 64 && ms.sha256.bytes().all(|b| b.is_ascii_hexdigit());
            if !valid_hash {
                out.push(format!("model_source.sha256 must be 64 hex chars, got '{}'", ms.sha256));
            }
        }
        if let Some(iface) = &self.interface {
            iface.check(self, &mut out);
        }
        self.check_pack(&mut out);
        out
    }
}

/// Loader errors.
#[derive(Debug, thiserror::Error)]
pub enum PartError {
    /// TOML syntax or schema error.
    #[error("invalid part.toml: {0}")]
    Parse(#[from] toml::de::Error),
    /// The pack is a newer format than this build reads.
    #[error("part.toml is format {0}; this build reads up to format {max}", max = pack::FORMAT)]
    Format(u32),
    /// Invalid `[breadboard]` metadata.
    #[error("{0}")]
    Breadboard(String),
}

/// Parse a `part.toml` document. A newer `format` is refused before the
/// rest is read, so its new fields do not show up as schema errors.
pub fn parse_part(src: &str) -> Result<PartFile, PartError> {
    #[derive(Deserialize)]
    struct Head {
        format: Option<u32>,
    }
    if let Some(f) = toml::from_str::<Head>(src)?.format.filter(|&f| f > pack::FORMAT) {
        return Err(PartError::Format(f));
    }
    let part: PartFile = toml::from_str(src)?;
    if let Some(bb) = &part.breadboard {
        bb.validate().map_err(PartError::Breadboard)?;
    }
    Ok(part)
}

/// Read every `part.toml` below `dir` (sorted by path), with the
/// directory each one lives in.
pub fn load_dir(dir: &std::path::Path) -> Result<Vec<(std::path::PathBuf, PartFile)>, LoadError> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let entries = std::fs::read_dir(&d).map_err(|e| LoadError::Io(d.display().to_string(), e.to_string()))?;
        for e in entries {
            let p = e
                .map_err(|e| LoadError::Io(d.display().to_string(), e.to_string()))?
                .path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().is_some_and(|n| n == "part.toml") {
                found.push(p);
            }
        }
    }
    found.sort();
    found
        .into_iter()
        .map(|p| {
            let text =
                std::fs::read_to_string(&p).map_err(|e| LoadError::Io(p.display().to_string(), e.to_string()))?;
            let part = parse_part(&text).map_err(|e| LoadError::Part(p.display().to_string(), e.to_string()))?;
            Ok((p.parent().map(|d| d.to_path_buf()).unwrap_or_default(), part))
        })
        .collect()
}

/// Read every `part.toml` below each of `dirs`, in order, as [`load_dir`]
/// does for one. A part id that appears twice (in one folder or across
/// folders) is an error naming both files: no folder silently shadows
/// another.
pub fn load_dirs<P: AsRef<std::path::Path>>(dirs: &[P]) -> Result<Vec<(std::path::PathBuf, PartFile)>, LoadError> {
    let mut out: Vec<(std::path::PathBuf, PartFile)> = Vec::new();
    let mut seen: BTreeMap<String, std::path::PathBuf> = BTreeMap::new();
    for dir in dirs {
        for (d, part) in load_dir(dir.as_ref())? {
            if let Some(first) = seen.get(&part.part.id) {
                return Err(LoadError::Duplicate {
                    id: part.part.id.clone(),
                    first: first.join("part.toml").display().to_string(),
                    second: d.join("part.toml").display().to_string(),
                });
            }
            seen.insert(part.part.id.clone(), d.clone());
            out.push((d, part));
        }
    }
    Ok(out)
}

/// Errors reading a parts directory.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoadError {
    /// A file or directory could not be read.
    #[error("{0}: {1}")]
    Io(String, String),
    /// A `part.toml` did not parse.
    #[error("{0}: {1}")]
    Part(String, String),
    /// Two `part.toml` files declare the same `[part] id`.
    #[error("part id '{id}' is declared twice: {first} and {second}")]
    Duplicate {
        /// The repeated id.
        id: String,
        /// The first file that declares it.
        first: String,
        /// The later file.
        second: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_library_part_parses_and_checks() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
        let parts = load_dir(&dir).unwrap();
        assert!(parts.len() >= 7, "found {}", parts.len());
        let mut ids = std::collections::BTreeSet::new();
        for (_, p) in &parts {
            assert!(ids.insert(p.part.id.clone()), "duplicate id {}", p.part.id);
        }
    }

    /// Every official part is a complete format-1 pack: format, API,
    /// capabilities this build runs, a schematic symbol, CC-BY-SA data and
    /// artwork, an orderable variant unless it is off the BOM, and the
    /// model and bench files it names.
    #[test]
    fn every_library_part_is_a_complete_format_1_pack() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
        for (d, p) in load_dir(&dir).unwrap() {
            let problems = p.check_official(&d);
            assert!(problems.is_empty(), "{}: {problems:?}", p.part.id);
        }
    }

    #[test]
    fn corners_and_tolerances() {
        let s = ParamSpec {
            typ: Some(100.0),
            tol: Some(0.05),
            ..ParamSpec::default()
        };
        assert_eq!(s.at(Corner::Typical), Some(100.0));
        assert!((s.at(Corner::Min).unwrap() - 95.0).abs() < 1e-12);
        assert!((s.at(Corner::Max).unwrap() - 105.0).abs() < 1e-12);
        assert!((s.at(Corner::Deviation(-0.5)).unwrap() - 97.5).abs() < 1e-12);
        let m = ParamSpec {
            min: Some(0.9),
            max: Some(1.5),
            typ: Some(1.1),
            ..ParamSpec::default()
        };
        assert_eq!(m.at(Corner::Max), Some(1.5));
        assert!((m.tolerance().unwrap() - 0.4 / 1.1).abs() < 1e-12);
        let bare: AnalogModel = toml::from_str(
            "kind = 'resistor'\npins = ['1', '2']\nparams = { resistance = 330.0, tc1 = { typ = 1e-4 } }",
        )
        .unwrap();
        assert_eq!(bare.params["resistance"].spec().typical(), Some(330.0));
        assert_eq!(bare.params["tc1"].spec().typical(), Some(1e-4));
    }

    #[test]
    fn check_reports_bad_analog_sections() {
        let src = include_str!("../../../parts/sensors/bosch-bme280/part.toml");
        let mut p = parse_part(src).unwrap();
        let a = p.analog.as_mut().unwrap();
        a.pins = vec!["VDD".into(), "nope".into()];
        a.kind = "flux-capacitor".into();
        let problems = p.check();
        assert!(problems.iter().any(|m| m.contains("nope")), "{problems:?}");
        assert!(problems.iter().any(|m| m.contains("flux-capacitor")), "{problems:?}");
    }

    /// Each LED pack carries its colour (peak wavelength), and a pack with
    /// an LED symbol but no wavelength is refused.
    #[test]
    fn an_led_pack_needs_its_wavelength() {
        for (src, nm) in [
            (include_str!("../../../parts/leds/red-0603/part.toml"), 625.0),
            (include_str!("../../../parts/leds/green-0603/part.toml"), 568.0),
            (include_str!("../../../parts/leds/blue-0603/part.toml"), 465.0),
        ] {
            let mut p = parse_part(src).unwrap();
            assert_eq!(p.led_wavelength().map(|w| (w * 1e9).round()), Some(nm));
            assert!(p.check().is_empty(), "{:?}", p.check());
            p.analog.as_mut().unwrap().params.remove("wavelength");
            assert!(p.check().iter().any(|m| m.contains("wavelength")), "{:?}", p.check());
        }
    }

    /// A part whose value is chosen per placement needs that value on
    /// every variant, or a BOM could not pick between them.
    #[test]
    fn value_chosen_parts_state_the_value_on_each_variant() {
        let src = include_str!("../../../parts/passives/resistor/part.toml");
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts/passives/resistor");
        let mut p = parse_part(src).unwrap();
        assert_eq!(p.value_params(), ["resistance"]);
        assert!(p.variants.iter().all(|v| v.params.contains_key("resistance")));
        assert!(p.check_official(&dir).is_empty(), "{:?}", p.check_official(&dir));
        p.variants[0].params.clear();
        let problems = p.check_official(&dir);
        assert!(
            problems
                .iter()
                .any(|m| m.contains("RC0603FR-07330RL") && m.contains("resistance")),
            "{problems:?}"
        );
    }

    /// Several folders merge; an id in two of them is an error naming both.
    #[test]
    fn load_dirs_refuses_a_repeated_id() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
        let leds = root.join("leds");
        let merged = load_dirs(&[root.join("passives"), leds.clone()]).unwrap();
        assert!(merged.iter().any(|(_, p)| p.part.id == "generic.resistor"));
        assert!(merged.iter().any(|(_, p)| p.part.id == "generic.led-red-0603"));
        // Overlapping folders read the same file twice: still refused.
        match load_dirs(&[leds.clone(), leds.join("red-0603")]) {
            Err(LoadError::Duplicate { id, first, second }) => {
                assert_eq!(id, "generic.led-red-0603");
                assert!(first.ends_with("part.toml") && second.ends_with("part.toml"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn example_part_parses() {
        let src = include_str!("../../../parts/sensors/bosch-bme280/part.toml");
        let p = parse_part(src).unwrap();
        assert_eq!(p.part.id, "bosch.bme280");
        assert_eq!(p.license.data, "CC-BY-SA-4.0");
        assert!(!p.variants.is_empty());
    }

    #[test]
    fn relay_and_servo_analog_kinds_validate_pins() {
        let relay_spdt = r#"
format = 1
[part]
id = "test.relay-spdt"
name = "Test SPDT relay"
category = "electromechanical/relay"
model = "rust:relay"
verification = "datasheet"
api = 1
capabilities = ["analog.relay"]
[[pin]]
number = "1"
name = "COIL+"
[[pin]]
number = "2"
name = "COIL-"
[[pin]]
number = "3"
name = "COM"
[[pin]]
number = "4"
name = "NO"
[[pin]]
number = "5"
name = "NC"
[analog]
kind = "relay"
pins = ["COIL+", "COIL-", "COM", "NO", "NC"]
params = { r_coil = 62.5, l_coil = 0.1 }
[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"
"#;
        let p = parse_part(relay_spdt).unwrap();
        assert!(p.check().is_empty(), "{:?}", p.check());

        let relay_spst = r#"
format = 1
[part]
id = "test.relay-spst"
name = "Test SPST relay"
category = "electromechanical/relay"
model = "rust:relay"
verification = "datasheet"
api = 1
capabilities = ["analog.relay"]
[[pin]]
number = "1"
name = "COIL+"
[[pin]]
number = "2"
name = "COIL-"
[[pin]]
number = "3"
name = "COM"
[[pin]]
number = "4"
name = "NO"
[analog]
kind = "relay"
pins = ["COIL+", "COIL-", "COM", "NO"]
params = { r_coil = 62.5, l_coil = 0.1 }
[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"
"#;
        let p = parse_part(relay_spst).unwrap();
        assert!(p.check().is_empty(), "{:?}", p.check());

        let mut bad_relay = parse_part(relay_spst).unwrap();
        bad_relay.analog.as_mut().unwrap().pins.pop();
        assert!(
            bad_relay.check().iter().any(|m| m.contains("relay") && m.contains("4")),
            "{:?}",
            bad_relay.check()
        );

        let servo = r#"
format = 1
[part]
id = "test.servo"
name = "Test PWM servo"
category = "electromechanical/servo"
model = "rust:servo"
verification = "datasheet"
api = 1
capabilities = ["analog.servo"]
[[pin]]
number = "1"
name = "VCC"
[[pin]]
number = "2"
name = "GND"
[[pin]]
number = "3"
name = "SIG"
[analog]
kind = "servo"
pins = ["VCC", "GND", "SIG"]
params = { slew_rate = 600.0 }
[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"
"#;
        let p = parse_part(servo).unwrap();
        assert!(p.check().is_empty(), "{:?}", p.check());

        let mut bad_servo = parse_part(servo).unwrap();
        bad_servo.analog.as_mut().unwrap().pins.pop();
        assert!(
            bad_servo.check().iter().any(|m| m.contains("servo") && m.contains("3")),
            "{:?}",
            bad_servo.check()
        );
    }
}

#[cfg(test)]
mod pack_tests;
