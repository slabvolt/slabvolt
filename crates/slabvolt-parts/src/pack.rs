// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pack format 1: the parts of a `part.toml` that make a part a
//! self-contained pack the core loads without a special case in Rust.
//!
//! A pack carries its pins, parameters and tiered model (the existing
//! `[part]`, `[[pin]]`, `[electrical]` and `[analog]` tables), plus:
//!
//! - `format` (top level, like circuit files): the schema generation. A
//!   newer format is refused with an error that names it.
//! - `[part] api`: the Component API generation the pack was written for,
//!   and `[part] capabilities`: the engine features it needs.
//! - `[part] bom`: `false` for bench equipment that is never bought.
//! - `[symbol]`: the schematic symbol, as data the shared painter in
//!   `slabvolt-ui` draws (see [`Symbol`]).
//! - `[[test]]`: pack-local benches with cited expected readings.
//!
//! The design is `docs/design/component-packs.md`.

use serde::Deserialize;

use crate::{PartFile, PartMeta};

/// The newest `part.toml` format this build reads.
pub const FORMAT: u32 = 1;

/// The Component API generation this build provides (RFC 0001).
pub const API: u32 = 1;

/// Every capability a pack may declare.
pub const CAPABILITIES: &[&str] = &[
    // `[analog]` maps onto a primitive device kind.
    "analog.primitive",
    // `[analog] kind = "subckt"`: a SPICE-subset subcircuit file.
    "analog.subckt",
    // A MOSFET device (levels 1 and 3 in slabvolt-analog).
    "analog.mosfet",
    // A brushed DC motor: armature circuit plus a shaft speed unknown.
    "analog.motor",
    // An electromechanical relay: inductive coil plus hysteretic delayed contacts.
    "analog.relay",
    // A PWM hobby servo: pulse-width decoder, angular slew and supply current.
    "analog.servo",
    // A behavioural bipolar half-H driver (slabvolt-analog `HalfH`, L293D class).
    "analog.driver",
    // Behavioural CMOS logic gates with analog I/O (slabvolt-analog `CmosGate`).
    "analog.logic",
    // Sequential logic in a kernel engine with analog I/O (the 74HC595:
    // slabvolt-analog `CmosOutput` stages set by the slabvolt-components engine).
    "logic.sequential",
    // An in-tree Rust model (`model = "rust:..."`, no `[analog]`).
    "rust.model",
    // `[symbol]`: a schematic symbol drawn from the pack.
    "symbol.schematic",
    // The model reports terminal currents that sum to zero.
    "currents.terminals",
    // `[[test]]` benches with datasheet values.
    "tests.datasheet",
    // Event-driven 4-state digital logic kernel (slabvolt-digital).
    "digital.logic",
    // Sandboxed WASM behaviour (P6, not in this build).
    "wasm.behaviour",
    // Self-heating and thermal limits (not in this build).
    "thermal",
];

/// The capabilities this build can run.
pub const SUPPORTED_CAPABILITIES: &[&str] = &[
    "analog.primitive",
    "analog.subckt",
    "analog.mosfet",
    "analog.motor",
    "analog.relay",
    "analog.servo",
    "analog.driver",
    "analog.logic",
    "logic.sequential",
    "rust.model",
    "symbol.schematic",
    "currents.terminals",
    "tests.datasheet",
    "digital.logic",
];

/// Symbol classes the shared painter knows. The class picks the few things
/// that are behaviour rather than artwork (a box's pin labels, a switch's
/// press target, a pot's wiper, the supply's live readout); the shapes are
/// the artwork.
pub const SYMBOL_CLASSES: &[&str] = &[
    "box",
    "resistor",
    "potentiometer",
    "capacitor",
    "inductor",
    "led",
    "diode",
    "photodiode",
    "nmos",
    "pmos",
    "npn",
    "pnp",
    "motor",
    "switch",
    "supply",
    "ground",
];

/// Shape kinds of a [`SymbolShape`].
pub const SHAPE_KINDS: &[&str] = &["line", "segment", "polygon", "circle", "zigzag", "rect", "text", "slot"];

/// Stroke and fill roles: the painter maps each to the theme.
pub const PAINT_ROLES: &[&str] = &["wire", "lit", "led", "muted", "text"];

/// Conditions a shape may be drawn under.
pub const CONDITIONS: &[&str] = &[
    "lit",
    "unlit",
    "closed",
    "open",
    "vertical",
    "horizontal",
    "mirrored",
    "unmirrored",
];

/// Named alternative drawings of a symbol (`[symbol.view.<name>]`). The
/// `inline` view is the symbol drawn in line with routed wires on the fixed
/// ESP32-C3 demo boards: the resistor zigzag spliced into the signal wire,
/// the tactile switch lying along its wire, the chip and pot bodies.
pub const VIEWS: &[&str] = &["inline"];

/// Text alignments of a `text` shape.
pub const ALIGNS: &[&str] = &[
    "left-top",
    "left-center",
    "left-bottom",
    "center-top",
    "center-center",
    "center-bottom",
    "right-top",
    "right-center",
    "right-bottom",
];

/// How symbol coordinates map onto the placement.
pub const FRAMES: &[&str] = &["body", "body-y", "pins", "box"];

/// The schematic symbol of a pack.
///
/// Shapes are in symbol units in a frame set by the placement: `u` runs
/// along the symbol's axis (from the start end to the far end) and `v` is
/// at right angles to it (`v = (dir.y, -dir.x)`, "up" for an axis to the
/// right). A point is `[u, v]` about the centre of the body, or
/// `[u, v, end]` about the start end (`-1`) or the far end (`1`) of the
/// axis, so leads reach the pins of a stretched body. The frame is the
/// longer side of the body (`body`), always top to bottom (`body-y`) or
/// from the first to the second pin of `axis` (`pins`). The `box` frame
/// runs left to right across the body with its start end at the top-left
/// corner and its far end at the bottom-right one (so `v` is up the
/// screen), for artwork laid out on the body like a panel.
///
/// A point may also be `[u, v, eu, ev]`, measuring `u` from end `eu` and
/// `v` from end `ev` (on axis-aligned frames, `x` from one and `y` from the
/// other), and either coordinate may be a pair `[a, b]`, added in turn
/// (`a` then `b`), so artwork that offsets one point from another lands
/// on exactly the same float the hand-written arithmetic did.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Symbol {
    /// Drawing standard, `iec` (the default) or later `ansi`.
    #[serde(default = "iec")]
    pub standard: String,
    /// One of [`SYMBOL_CLASSES`].
    pub class: String,
    /// Text a `box` symbol prints under its reference (for example `NE555`).
    #[serde(default)]
    pub title: Option<String>,
    /// One of [`FRAMES`]; needed when there are shapes.
    #[serde(default)]
    pub frame: Option<String>,
    /// The two pins the `pins` frame runs between.
    #[serde(default)]
    pub axis: Option<[String; 2]>,
    /// Default body `[x0, y0, x1, y1]`; a circuit file may override it.
    pub body: [f32; 4],
    /// Default pin anchors (a `box` takes its pins from the placement).
    #[serde(default, rename = "anchor")]
    pub anchors: Vec<Anchor>,
    /// Artwork, painted in order.
    #[serde(default, rename = "shape")]
    pub shapes: Vec<SymbolShape>,
    /// Alternative drawings by name (one of [`VIEWS`]).
    #[serde(default, rename = "view")]
    pub views: std::collections::BTreeMap<String, SymbolView>,
}

/// An alternative drawing of a [`Symbol`], in its own frame.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SymbolView {
    /// One of [`FRAMES`].
    pub frame: String,
    /// The two pins the `pins` frame runs between.
    #[serde(default)]
    pub axis: Option<[String; 2]>,
    /// Artwork, painted in order.
    #[serde(default, rename = "shape")]
    pub shapes: Vec<SymbolShape>,
}

impl Symbol {
    /// The shapes of view `name` (`None`: the default drawing).
    pub fn view_shapes(&self, name: Option<&str>) -> Option<&[SymbolShape]> {
        match name {
            None => Some(&self.shapes),
            Some(n) => self.views.get(n).map(|v| v.shapes.as_slice()),
        }
    }
}

/// A symbol with no part: the artwork of a circuit-file net symbol (the
/// ground mark), in its own `symbol.toml`.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SymbolFile {
    /// Schema generation, as in `part.toml`.
    pub format: u32,
    /// The artwork.
    pub symbol: Symbol,
    /// Licence of the artwork.
    #[serde(default)]
    pub license: Option<crate::PartLicense>,
}

/// Parse a net symbol's `symbol.toml` and check its shapes.
pub fn parse_symbol(src: &str) -> Result<SymbolFile, String> {
    let f: SymbolFile = toml::from_str(src).map_err(|e| e.to_string())?;
    if f.format > FORMAT {
        return Err(format!(
            "symbol.toml is format {}; this build reads up to format {FORMAT}",
            f.format
        ));
    }
    let mut out = Vec::new();
    check_artwork(&f.symbol, &mut out);
    if out.is_empty() { Ok(f) } else { Err(out.join("; ")) }
}

/// One coordinate of a point: a number, or `[a, b]` added in turn.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(untagged)]
pub enum Coord {
    /// A single offset.
    One(f32),
    /// Two offsets, added in order.
    Two([f32; 2]),
}

impl Coord {
    fn split(self) -> (f32, Option<f32>) {
        match self {
            Self::One(a) => (a, None),
            Self::Two([a, b]) => (a, Some(b)),
        }
    }

    fn as_end(self) -> Option<End> {
        match self {
            Self::One(0.0) => Some(End::Centre),
            Self::One(-1.0) => Some(End::Start),
            Self::One(1.0) => Some(End::Far),
            _ => None,
        }
    }
}

fn iec() -> String {
    "iec".into()
}

/// Where a pin meets the symbol, relative to the body origin.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Anchor {
    /// Pin name or number.
    pub pin: String,
    /// Position `[x, y]`.
    pub at: [f32; 2],
    /// Direction the wire leaves in: `N`, `E`, `S` or `W`.
    pub dir: String,
}

/// A stroke or fill.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Paint {
    /// One of [`PAINT_ROLES`].
    pub role: String,
    /// Stroke width in points (the role's own width when absent).
    #[serde(default)]
    pub width: Option<f32>,
    /// Opacity `a + b * brightness` (`[a, b]`), for light that follows a
    /// simulated value; full opacity when absent.
    #[serde(default)]
    pub alpha: Option<[f32; 2]>,
}

/// One drawing primitive of a [`Symbol`].
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SymbolShape {
    /// One of [`SHAPE_KINDS`]: `line` (open polyline), `segment` (two
    /// points), `polygon` (closed, convex), `circle` (`centre`, `radius`)
    /// or `zigzag` (from the start end to the far end of the axis).
    pub kind: String,
    /// Points, see [`Symbol`].
    #[serde(default, rename = "points")]
    pub raw_points: Vec<Vec<Coord>>,
    /// Circle centre (or a `text` anchor), a point like those in `points`.
    #[serde(default)]
    pub centre: Option<Vec<Coord>>,
    /// Circle radius, or a `rect`'s corner radius.
    #[serde(default)]
    pub radius: Option<f32>,
    /// A `text` shape's text.
    #[serde(default)]
    pub text: Option<String>,
    /// A `text` shape's monospace font size (points).
    #[serde(default)]
    pub size: Option<f32>,
    /// A `text` shape's anchor, one of [`ALIGNS`].
    #[serde(default)]
    pub align: Option<String>,
    /// A `rect` stroked outside its edges (inside when false).
    #[serde(default)]
    pub outside: bool,
    /// A `line` the caller splices into the wire through the symbol's pins
    /// (painted with the wire's stroke, in one polyline) rather than paints.
    #[serde(default)]
    pub join: bool,
    /// A `slot`'s name: where the class painter draws live content (the
    /// supply's readout) in the shape order.
    #[serde(default)]
    pub name: Option<String>,
    /// Zigzag peaks.
    #[serde(default)]
    pub segments: Option<u32>,
    /// Zigzag amplitude.
    #[serde(default)]
    pub amplitude: Option<f32>,
    /// Outline.
    #[serde(default)]
    pub stroke: Option<Paint>,
    /// Outline while the part is lit (an LED conducting), instead of `stroke`.
    #[serde(default)]
    pub lit: Option<Paint>,
    /// Fill.
    #[serde(default)]
    pub fill: Option<Paint>,
    /// One of [`CONDITIONS`]; always drawn when absent.
    #[serde(default)]
    pub when: Option<String>,
    /// A lead to a pin: drawn only where the placement has pin ends.
    #[serde(default)]
    pub lead: bool,
}

/// Which point of the frame a [`SymbolPoint`] is measured from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The start end of the axis.
    Start,
    /// The centre of the body.
    Centre,
    /// The far end of the axis.
    Far,
}

/// A point of a symbol shape.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SymbolPoint {
    /// Along the axis.
    pub u: f32,
    /// Across the axis.
    pub v: f32,
    /// What `u` (and, unless [`Self::end_v`] says otherwise, `v`) is
    /// measured from.
    pub end: End,
    /// A second offset along the axis, added after `u`.
    pub u2: Option<f32>,
    /// A second offset across the axis, added after `v`.
    pub v2: Option<f32>,
    /// What `v` is measured from, when not [`Self::end`].
    pub end_v: Option<End>,
}

impl SymbolPoint {
    /// `[u, v]` from `end`, with no second offsets.
    pub fn at(u: f32, v: f32, end: End) -> Self {
        Self {
            u,
            v,
            end,
            u2: None,
            v2: None,
            end_v: None,
        }
    }
}

fn point(raw: &[Coord]) -> Option<SymbolPoint> {
    let (u, v, end, end_v) = match raw {
        [u, v] => (*u, *v, End::Centre, None),
        [u, v, e] => (*u, *v, e.as_end()?, None),
        [u, v, eu, ev] => (*u, *v, eu.as_end()?, Some(ev.as_end()?)),
        _ => return None,
    };
    let ((u, u2), (v, v2)) = (u.split(), v.split());
    Some(SymbolPoint {
        u,
        v,
        end,
        u2,
        v2,
        end_v,
    })
}

impl SymbolShape {
    /// The points (malformed ones, which [`PartFile::check`] reports, are
    /// left out).
    pub fn points(&self) -> Vec<SymbolPoint> {
        self.raw_points.iter().filter_map(|p| point(p)).collect()
    }

    /// The circle centre.
    pub fn centre(&self) -> Option<SymbolPoint> {
        self.centre.as_deref().and_then(point)
    }
}

/// A pack-local test bench.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PackTest {
    /// Name, unique in the pack.
    pub name: String,
    /// `dc` (operating point) or `tran` (transient).
    pub kind: String,
    /// The bench, a `*.circuit.toml` relative to the pack.
    pub circuit: String,
    /// Placement parameters for the part under test.
    #[serde(default)]
    pub params: std::collections::BTreeMap<String, f64>,
    /// The expected reading.
    pub expect: Expect,
    /// Conditions and source.
    #[serde(default)]
    pub note: Option<String>,
    /// For `tran`: the simulation time (s) at which `expect.signal` is read.
    /// A `dc` bench reads the operating point and ignores it.
    #[serde(default)]
    pub at: Option<f64>,
}

/// An expected reading with a cited band.
#[derive(Debug, Clone, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    /// The signal, for example `i(D1.A)` or `v(out)`.
    pub signal: String,
    /// Minimum.
    #[serde(default)]
    pub min: Option<f64>,
    /// Typical.
    #[serde(default)]
    pub typ: Option<f64>,
    /// Maximum.
    #[serde(default)]
    pub max: Option<f64>,
    /// Relative tolerance about `typ`.
    #[serde(default)]
    pub tol: Option<f64>,
    /// SI unit.
    #[serde(default)]
    pub unit: Option<String>,
}

impl PartMeta {
    /// Whether the part belongs on a bill of materials (`bom`, default true).
    pub fn in_bom(&self) -> bool {
        self.bom.unwrap_or(true)
    }
}

impl PartFile {
    /// Whether the part belongs on a bill of materials.
    pub fn in_bom(&self) -> bool {
        self.part.in_bom()
    }

    /// Declared capabilities this build cannot run (empty when it can run
    /// the whole pack). A circuit that places such a part still opens; the
    /// caller skips the part with a named error.
    pub fn missing_capabilities(&self) -> Vec<&str> {
        self.part
            .capabilities
            .iter()
            .map(String::as_str)
            .filter(|c| !SUPPORTED_CAPABILITIES.contains(c))
            .collect()
    }

    /// Problems that keep the pack out of the official library under
    /// `parts/` ([`PartFile::check`] plus completeness and licence rules);
    /// `dir` is the folder of its `part.toml`. Personal packs only need
    /// [`PartFile::check`].
    pub fn check_official(&self, dir: &std::path::Path) -> Vec<String> {
        let mut out = self.check();
        if self.format != Some(FORMAT) {
            out.push(format!("format must be {FORMAT} (a top-level `format = {FORMAT}`)"));
        }
        if self.part.api.is_none() {
            out.push(format!("[part] api is missing (this build has API {API})"));
        }
        if self.part.capabilities.is_empty() {
            out.push("[part] capabilities is empty".into());
        }
        let missing = self.missing_capabilities();
        if !missing.is_empty() {
            out.push(format!("needs {}, which this build cannot run", missing.join(", ")));
        }
        if self.symbol.is_none() {
            out.push("no [symbol]".into());
        }
        if self.license.data != "CC-BY-SA-4.0" {
            out.push(format!(
                "license.data must be CC-BY-SA-4.0, got '{}'",
                self.license.data
            ));
        }
        if self.license.artwork != "CC-BY-SA-4.0" {
            out.push(format!(
                "license.artwork must be CC-BY-SA-4.0, got '{}'",
                self.license.artwork
            ));
        }
        if self.in_bom() {
            if self.variants.is_empty() {
                out.push("on the BOM but has no orderable [[variant]] (or set `bom = false`)".into());
            }
            for v in &self.variants {
                if v.footprint.as_deref().is_none_or(|f| f.trim().is_empty()) {
                    out.push(format!(
                        "variant {} ({}) is on the BOM but has no `footprint`",
                        v.mpn, v.label
                    ));
                }
            }
            if self.part.datasheet.as_deref().is_none_or(|d| d.trim().is_empty()) {
                out.push(
                    "missing provenance: [part] datasheet is missing (official packs must cite a datasheet or source reference)"
                        .into(),
                );
            }
        }
        if let Some(file) = self.analog.as_ref().and_then(|a| a.file.as_deref())
            && self.model_source.is_none()
        {
            out.push(format!(
                "missing provenance: [analog] file '{file}' has no [model_source] record"
            ));
        }
        if self.tests.is_empty() {
            out.push("missing [[test]] smoke bench: official packs must include at least one [[test]] bench".into());
        }
        if let (Some(ms), Some(file)) = (&self.model_source, self.analog.as_ref().and_then(|a| a.file.as_deref())) {
            let path = dir.join(file);
            if !ms.redistributable {
                if path.exists() {
                    out.push(format!(
                        "model_source.redistributable is false, so '{file}' must not be copied into the pack"
                    ));
                }
            } else if let Ok(bytes) = std::fs::read(&path) {
                let got = slabvolt_netlist::import::sha256_hex(&bytes);
                if !got.eq_ignore_ascii_case(&ms.sha256) {
                    out.push(format!(
                        "model_source.sha256 mismatch for '{file}': expected {}, got {got}",
                        ms.sha256
                    ));
                }
            }
        }
        for v in &self.variants {
            for key in self.value_params() {
                if !v.params.contains_key(*key) {
                    out.push(format!(
                        "variant {} does not state its {key} (`params = {{ {key} = ... }}`), so a BOM cannot pick it",
                        v.mpn
                    ));
                }
            }
        }
        if let Some(f) = self.analog.as_ref().and_then(|a| a.file.as_ref())
            && !dir.join(f).is_file()
        {
            out.push(format!("analog file {f} is missing"));
        }
        for t in &self.tests {
            if !dir.join(&t.circuit).is_file() {
                out.push(format!("test '{}': bench {} is missing", t.name, t.circuit));
            }
        }
        out
    }

    /// Capabilities the pack's own tables need.
    fn needed_capabilities(&self) -> Vec<&'static str> {
        let mut need = Vec::new();
        match self.analog.as_ref().map(|a| a.kind.as_str()) {
            Some("subckt") => need.push("analog.subckt"),
            Some("nmos" | "pmos") => need.push("analog.mosfet"),
            Some("motor") => need.push("analog.motor"),
            Some("relay") => need.push("analog.relay"),
            Some("servo") => need.push("analog.servo"),
            Some("half_h") => need.push("analog.driver"),
            Some("hc_gates") => need.push("analog.logic"),
            Some("hc595") => need.extend(["analog.logic", "logic.sequential"]),
            Some("tb6612") => need.extend(["analog.driver", "logic.sequential"]),
            Some(_) => need.push("analog.primitive"),
            None if self.part.model.starts_with("rust:") => need.push("rust.model"),
            None => {}
        }
        if self.symbol.is_some() {
            need.push("symbol.schematic");
        }
        if !self.tests.is_empty() {
            need.push("tests.datasheet");
        }
        need
    }

    /// Problems with the pack tables (part of [`PartFile::check`]).
    pub(crate) fn check_pack(&self, out: &mut Vec<String>) {
        if let Some(api) = self.part.api.filter(|&a| a > API) {
            out.push(format!(
                "{} needs Component API {api}; this build has API {API}",
                self.part.id
            ));
        }
        for c in &self.part.capabilities {
            if !CAPABILITIES.contains(&c.as_str()) {
                out.push(format!("unknown capability '{c}'"));
            }
        }
        if !self.part.capabilities.is_empty() {
            for c in self.needed_capabilities() {
                if !self.part.capabilities.iter().any(|d| d == c) {
                    out.push(format!("capabilities do not list '{c}', which the pack uses"));
                }
            }
        }
        if let Some(s) = &self.symbol {
            self.check_symbol(s, out);
        }
        for (name, c) in self.analog.iter().flat_map(|a| &a.curves) {
            out.extend(c.problems().into_iter().map(|p| format!("curve '{name}': {p}")));
        }
        let mut names = std::collections::BTreeSet::new();
        for t in &self.tests {
            if !names.insert(t.name.as_str()) {
                out.push(format!("test '{}' is listed twice", t.name));
            }
            if !matches!(t.kind.as_str(), "dc" | "tran") {
                out.push(format!("test '{}' has kind '{}', not dc or tran", t.name, t.kind));
            }
            let e = &t.expect;
            if e.typ.is_none() && e.min.is_none() && e.max.is_none() {
                out.push(format!("test '{}' has no expected value", t.name));
            }
            if e.tol.is_some() && e.typ.is_none() {
                out.push(format!("test '{}' has a tolerance but no typical value", t.name));
            }
        }
    }

    fn check_symbol(&self, s: &Symbol, out: &mut Vec<String>) {
        if !matches!(s.standard.as_str(), "iec" | "ansi") {
            out.push(format!("unknown symbol standard '{}'", s.standard));
        }
        for a in &s.anchors {
            if self.pin(&a.pin).is_none() {
                out.push(format!("symbol anchor '{}' is not a pin of the part", a.pin));
            }
            if !matches!(a.dir.as_str(), "N" | "E" | "S" | "W") {
                out.push(format!(
                    "symbol anchor '{}' has direction '{}', not N/E/S/W",
                    a.pin, a.dir
                ));
            }
        }
        if s.class != "box" {
            for p in &self.pins {
                let anchored = s
                    .anchors
                    .iter()
                    .any(|a| a.pin == p.number || a.pin.eq_ignore_ascii_case(&p.name));
                if !anchored {
                    out.push(format!("pin {} has no symbol anchor", p.name));
                }
            }
        }
        for p in s
            .axis
            .iter()
            .flatten()
            .chain(s.views.values().flat_map(|v| v.axis.iter().flatten()))
        {
            if self.pin(p).is_none() {
                out.push(format!("symbol axis pin '{p}' is not a pin of the part"));
            }
        }
        // An LED is drawn and glows in its own colour, never a stock red.
        if s.class == "led" && self.led_wavelength().is_none() {
            out.push(
                "an LED symbol needs the LED's colour: add its peak `wavelength` (m) to the [analog] params".to_owned(),
            );
        }
        check_artwork(s, out);
    }
}

/// The checks on a symbol's frames and shapes (default and views).
fn check_artwork(s: &Symbol, out: &mut Vec<String>) {
    if !SYMBOL_CLASSES.contains(&s.class.as_str()) {
        out.push(format!("unknown symbol class '{}'", s.class));
    }
    check_frame(
        s.frame.as_deref(),
        s.axis.is_some(),
        !s.shapes.is_empty(),
        "symbol",
        out,
    );
    check_shapes(&s.shapes, "symbol shape", out);
    for (name, v) in &s.views {
        if !VIEWS.contains(&name.as_str()) {
            out.push(format!("unknown symbol view '{name}'"));
        }
        let what = format!("symbol view '{name}'");
        check_frame(Some(&v.frame), v.axis.is_some(), true, &what, out);
        check_shapes(&v.shapes, &format!("{what} shape"), out);
    }
}

fn check_frame(frame: Option<&str>, axis: bool, shapes: bool, what: &str, out: &mut Vec<String>) {
    match frame {
        None if shapes => out.push(format!("{what} shapes need a 'frame'")),
        Some(f) if !FRAMES.contains(&f) => out.push(format!("unknown {what} frame '{f}'")),
        Some("pins") if !axis => out.push(format!("{what} frame 'pins' needs an 'axis'")),
        _ => {}
    }
}

fn check_shapes(shapes: &[SymbolShape], what: &str, out: &mut Vec<String>) {
    for (i, sh) in shapes.iter().enumerate() {
        let n = i + 1;
        if !SHAPE_KINDS.contains(&sh.kind.as_str()) {
            out.push(format!("{what} {n} has unknown kind '{}'", sh.kind));
        }
        for (j, p) in sh.raw_points.iter().enumerate() {
            if point(p).is_none() {
                out.push(format!(
                    "{what} {n} point {} is not [u, v], [u, v, -1|0|1] or [u, v, -1|0|1, -1|0|1]",
                    j + 1
                ));
            }
        }
        let points = sh.raw_points.len();
        let bad_count = match sh.kind.as_str() {
            "line" => points < 2,
            "segment" => points != 2,
            "polygon" => points < 3,
            "rect" => points != 2,
            _ => false,
        };
        if bad_count {
            out.push(format!("{what} {n} ({}) has {points} points", sh.kind));
        }
        if sh.kind == "circle" && (sh.centre().is_none() || sh.radius.is_none()) {
            out.push(format!("{what} {n} (circle) needs 'centre' and 'radius'"));
        }
        if sh.kind == "zigzag" && (sh.segments.unwrap_or(0) == 0 || sh.amplitude.is_none()) {
            out.push(format!("{what} {n} (zigzag) needs 'segments' and 'amplitude'"));
        }
        if sh.kind == "text" && (sh.text.is_none() || sh.centre().is_none()) {
            out.push(format!("{what} {n} (text) needs 'text' and 'centre'"));
        }
        if let Some(a) = sh.align.as_deref().filter(|a| !ALIGNS.contains(a)) {
            out.push(format!("{what} {n} has unknown align '{a}'"));
        }
        if sh.kind == "slot" && sh.name.is_none() {
            out.push(format!("{what} {n} (slot) needs a 'name'"));
        }
        if sh.join && sh.kind != "line" {
            out.push(format!("{what} {n}: only a line can join a wire"));
        }
        if sh.stroke.is_none() && sh.fill.is_none() && sh.kind != "slot" {
            out.push(format!("{what} {n} has neither 'stroke' nor 'fill'"));
        }
        for paint in [&sh.stroke, &sh.lit, &sh.fill].into_iter().flatten() {
            if !PAINT_ROLES.contains(&paint.role.as_str()) {
                out.push(format!("{what} {n} has unknown paint role '{}'", paint.role));
            }
        }
        if let Some(w) = sh.when.as_deref().filter(|w| !CONDITIONS.contains(w)) {
            out.push(format!("{what} {n} has unknown condition '{w}'"));
        }
    }
}
