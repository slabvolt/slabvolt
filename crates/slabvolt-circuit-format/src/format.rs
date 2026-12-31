//! Serde types for `*.circuit.toml` (RFC 0003, format = 1).
//!
//! Values that an error can point at are [`Spanned`], so validation reports a
//! line and column. `Spanned` compares by value only; use
//! [`same_content`](crate::same_content) to compare whole files.

use std::collections::BTreeMap;

use serde::Deserialize;
use toml::Spanned;

use crate::breadboard::{BreadboardSettings, ComponentBreadboard};
use crate::interconnect::{DEFAULT_AMBIENT_C, InterconnectModel, InterconnectSettings, TraceEntry, WireEntry};

/// Newest format this crate reads and writes.
pub const FORMAT_VERSION: u32 = 1;

/// Wrap a value with an empty span (for programmatic construction).
pub fn spanned<T>(value: T) -> Spanned<T> {
    Spanned::new(0..0, value)
}

/// True when `rot` is one of the allowed 90-degree clockwise steps.
pub fn valid_rot(rot: u16) -> bool {
    matches!(rot, 0 | 90 | 180 | 270)
}

/// A whole circuit file.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CircuitFile {
    /// Schema version; must be `1..=FORMAT_VERSION`.
    pub format: Spanned<u32>,
    /// Name, ground net, description.
    pub circuit: CircuitMeta,
    /// Solver and kernel settings.
    #[serde(default)]
    pub sim: SimSettings,
    /// Placed parts, in file order.
    #[serde(default, rename = "component")]
    pub components: Vec<ComponentEntry>,
    /// Schematic-only symbols (ground, later power flags).
    #[serde(default, rename = "symbol")]
    pub symbols: Vec<SymbolEntry>,
    /// Nets in file order (router order input).
    #[serde(default, rename = "net")]
    pub nets: Vec<NetEntry>,
    /// Placed net labels, in file order.
    #[serde(default, rename = "label")]
    pub labels: Vec<LabelEntry>,
    /// Schematic-wide data (keepouts).
    #[serde(default)]
    pub schematic: SchematicSettings,
    /// Optional measurement points (consumed by E5).
    #[serde(default, rename = "probe")]
    pub probes: Vec<ProbeEntry>,
    /// Optional instruments on the probes (RFC 0004, E5e; additive, `format` stays 1).
    #[serde(default, rename = "instrument")]
    pub instruments: Vec<InstrumentEntry>,
    /// Named serial buses and their fidelity level (`transaction` or `pin`, RFC 0002 / B2; additive, `format` stays 1).
    #[serde(default, rename = "bus")]
    pub buses: Vec<BusEntry>,
    /// Wire and PCB trace interconnect settings (W1, #142; additive, `format` stays 1).
    #[serde(default)]
    pub interconnect: InterconnectSettings,
    /// Physical wire segments on nets (W1, #142; additive, `format` stays 1).
    #[serde(default, rename = "wire")]
    pub wires: Vec<WireEntry>,
    /// Physical PCB trace segments on nets (W1, #142; additive, `format` stays 1).
    #[serde(default, rename = "trace")]
    pub traces: Vec<TraceEntry>,
    /// Optional breadboard type and explicit jumper wires (#134; additive, `format` stays 1).
    #[serde(default)]
    pub breadboard: Option<BreadboardSettings>,
}

impl CircuitFile {
    /// The `[[probe]]` with this name (exact match).
    pub fn probe(&self, name: &str) -> Option<&ProbeEntry> {
        self.probes.iter().find(|p| p.name() == name)
    }

    /// The `[[bus]]` with this name (exact match).
    pub fn bus(&self, name: &str) -> Option<&BusEntry> {
        self.buses.iter().find(|b| b.name() == name)
    }

    /// Effective interconnect simulation model: explicit `[interconnect] model`
    /// when set, otherwise `Resistive` if any `[[wire]]` or `[[trace]]` is
    /// present, else `Ideal`.
    #[must_use]
    pub fn effective_interconnect_model(&self) -> InterconnectModel {
        self.interconnect
            .model
            .unwrap_or(if self.wires.is_empty() && self.traces.is_empty() {
                InterconnectModel::Ideal
            } else {
                InterconnectModel::Resistive
            })
    }

    /// Effective ambient temperature (°C) for conductor resistance and ampacity.
    #[must_use]
    pub fn effective_ambient_c(&self) -> f64 {
        self.interconnect
            .ambient_c
            .or(self.sim.temperature_c)
            .unwrap_or(DEFAULT_AMBIENT_C)
    }
}

/// `[circuit]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CircuitMeta {
    /// Display name.
    pub name: String,
    /// The one reference net (default `gnd`).
    #[serde(default = "default_ground")]
    pub ground: Spanned<String>,
    /// Free text.
    #[serde(default)]
    pub description: Option<String>,
}

/// Name of the ground net when `[circuit] ground` is left out.
pub const DEFAULT_GROUND: &str = "gnd";

fn default_ground() -> Spanned<String> {
    Spanned::new(0..0, DEFAULT_GROUND.into())
}

/// Process corner for part parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SimCorner {
    /// Typical values.
    #[default]
    Typ,
    /// Minimum values.
    Min,
    /// Maximum values.
    Max,
}

impl SimCorner {
    /// The file spelling (`typ`, `min`, `max`).
    pub fn as_str(self) -> &'static str {
        match self {
            SimCorner::Typ => "typ",
            SimCorner::Min => "min",
            SimCorner::Max => "max",
        }
    }
}

/// Analog integration method (`[sim] method`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SimMethod {
    /// Trapezoidal rule (the SPICE default). Not L-stable: a capacitor
    /// whose time constant is much shorter than the step (an LED's junction
    /// at a 5 µs step) keeps ringing step to step after a jump, and that
    /// ringing shows in the supply current.
    Trapezoidal,
    /// Gear second order (BDF2): L-stable, so those stiff modes decay
    /// within a step or two, but its errors all lag: fast edges come out
    /// late at SPICE's step control.
    Gear2,
    /// TR-BDF2, the default: a trapezoidal stage then a BDF2 stage in each
    /// step. L-stable like Gear-2, with half the trapezoidal rule's error.
    #[default]
    #[serde(rename = "trbdf2")]
    TrBdf2,
}

impl SimMethod {
    /// The file spelling (`trapezoidal`, `gear2`, `trbdf2`).
    pub fn as_str(self) -> &'static str {
        match self {
            SimMethod::Trapezoidal => "trapezoidal",
            SimMethod::Gear2 => "gear2",
            SimMethod::TrBdf2 => "trbdf2",
        }
    }
}

/// `[sim]`; the defaults reproduce today's blink demo.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SimSettings {
    /// Kernel quantum (µs).
    pub quantum_us: u64,
    /// Analog max step (s).
    pub max_step: f64,
    /// Integration method; `trbdf2` by default.
    pub method: SimMethod,
    /// Parameter corner.
    pub corner: SimCorner,
    /// Ambient temperature (°C); `None` keeps the solver default.
    pub temperature_c: Option<f64>,
    /// Base seed; per-component seeds default to this.
    pub seed: u64,
    /// Start from initial conditions instead of an operating point: every
    /// net at 0 V unless listed in `ic`, the supplies applied at t = 0 (a
    /// cold power-up; needed for circuits with no DC operating point, such
    /// as a 555 astable). Optional; `false` by default.
    pub uic: bool,
    /// Net voltages at t = 0 when `uic` is set (net name to volts).
    pub ic: BTreeMap<String, f64>,
}

impl Default for SimSettings {
    fn default() -> Self {
        Self {
            quantum_us: 50,
            max_step: 5e-6,
            method: SimMethod::TrBdf2,
            corner: SimCorner::Typ,
            temperature_c: None,
            seed: 0,
            uic: false,
            ic: BTreeMap::new(),
        }
    }
}

/// A typed parameter value.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum ParamValue {
    /// Number (TOML integers are read as `f64`).
    Number(f64),
    /// Boolean.
    Bool(bool),
    /// Text, for example a mode name.
    Text(String),
    /// List of names, for example `inputs = ["GPIO9"]`.
    List(Vec<String>),
}

impl ParamValue {
    /// The value as a number, as the engine's `ElabCtx::param` sees it
    /// (`true` is 1, `false` is 0); `None` for text and lists.
    pub fn as_number(&self) -> Option<f64> {
        match self {
            ParamValue::Number(v) => Some(*v),
            ParamValue::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            ParamValue::Text(_) | ParamValue::List(_) => None,
        }
    }
}

/// One `[[component]]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentEntry {
    /// Reference designator.
    #[serde(rename = "ref")]
    pub reference: Spanned<String>,
    /// Library part id.
    pub part: Spanned<String>,
    /// Schematic origin.
    #[serde(default)]
    pub at: Option<[f32; 2]>,
    /// Clockwise rotation in degrees (`0`, `90`, `180`, or `270`; omitted when `0`).
    #[serde(default)]
    pub rot: u16,
    /// Parameters (sorted, deterministic).
    #[serde(default)]
    pub params: BTreeMap<String, ParamValue>,
    /// Per-component seed (defaults to `[sim] seed`).
    #[serde(default)]
    pub seed: Option<u64>,
    /// Firmware reference (MCUs only).
    #[serde(default)]
    pub firmware: Option<FirmwareRef>,
    /// No-connect pins: pins deliberately left open (a datasheet NC pin, or
    /// an unused output). Each sits on its own node, tied to ground through
    /// 1 TΩ (`slabvolt_engine::NC_TIE_OHMS`), and may not also be on a net.
    #[serde(default)]
    pub nc: Vec<Spanned<String>>,
    /// Instance geometry (until E6 symbols).
    #[serde(default)]
    pub schematic: Option<ComponentSchematic>,
    /// Optional breadboard placement (#134; additive, `format` stays 1).
    #[serde(default)]
    pub breadboard: Option<ComponentBreadboard>,
}

impl ComponentEntry {
    /// The ref as a plain str.
    pub fn reference(&self) -> &str {
        self.reference.get_ref()
    }

    /// The part id as a plain str.
    pub fn part_id(&self) -> &str {
        self.part.get_ref()
    }
}

/// Firmware by path and hash, never bytes.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirmwareRef {
    /// App image (ELF for `direct`, flash `.bin` for `rom`, raw binary for `image`), relative to the circuit file, `/` separated.
    pub app: Spanned<String>,
    /// Lower-case hex SHA-256 of `app`.
    pub app_sha256: Spanned<String>,
    /// Boot path.
    pub boot: BootKind,
    /// Partition table (`rom` boot).
    #[serde(default)]
    pub partitions: Option<Spanned<String>>,
    /// SHA-256 of `partitions`.
    #[serde(default)]
    pub partitions_sha256: Option<Spanned<String>>,
    /// Boot is complete once UART0 has printed this text (also the pre-boot cache key).
    #[serde(default)]
    pub ready_text: Option<String>,
}

/// How the chip starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BootKind {
    /// Direct ELF load.
    Direct,
    /// Real mask ROM + second-stage bootloader (fetched, never committed).
    Rom,
    /// Raw binary memory image (for example a parallel ROM `.bin`).
    Image,
}

impl BootKind {
    /// The file spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            BootKind::Direct => "direct",
            BootKind::Rom => "rom",
            BootKind::Image => "image",
        }
    }
}

/// Net kind; drives router order and stroke.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetKind {
    /// Signal net.
    #[default]
    Signal,
    /// Supply rail.
    Power,
    /// The ground net.
    Ground,
}

impl NetKind {
    /// The file spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            NetKind::Signal => "signal",
            NetKind::Power => "power",
            NetKind::Ground => "ground",
        }
    }
}

/// One `[[net]]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetEntry {
    /// Net id (solver node name).
    pub name: Spanned<String>,
    /// Display label (defaults to the name).
    #[serde(default)]
    pub label: Option<String>,
    /// Hide the default net-name text (used when placed `[[label]]`s or hidden single-pin nets replace it).
    #[serde(default)]
    pub label_hidden: bool,
    /// Kind.
    #[serde(default)]
    pub kind: NetKind,
    /// `REF.PIN` terminals in router order.
    pub pins: Vec<Spanned<String>>,
    /// Editor waypoints (empty until wire-routing PR 6).
    #[serde(default)]
    pub waypoints: Vec<[f32; 2]>,
}

impl NetEntry {
    /// The net name as a plain str.
    pub fn name(&self) -> &str {
        self.name.get_ref()
    }

    /// Terminals as str.
    pub fn pins(&self) -> impl Iterator<Item = &str> {
        self.pins.iter().map(|p| p.get_ref().as_str())
    }
}

/// Pin departure direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Dir {
    /// North.
    N,
    /// East.
    E,
    /// South.
    S,
    /// West.
    W,
}

impl Dir {
    /// The file spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Dir::N => "N",
            Dir::E => "E",
            Dir::S => "S",
            Dir::W => "W",
        }
    }
}

/// A pin that slides with a parameter (pot wiper): its position is
/// `at + (to - at) * param`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Slide {
    /// Position at param = 1, relative to the component `at`.
    pub to: [f32; 2],
    /// Component parameter in 0..=1 (0.5 when the component does not set it).
    pub param: Spanned<String>,
}

/// One schematic pin.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchematicPin {
    /// Electrical pin name.
    pub pin: Spanned<String>,
    /// Schematic pin id (defaults to `pin`).
    #[serde(default)]
    pub id: Option<String>,
    /// Display name (defaults to `pin`).
    #[serde(default)]
    pub name: Option<String>,
    /// Position relative to `at` (at param = 0 for sliding pins).
    pub at: [f32; 2],
    /// Stub direction.
    pub dir: Dir,
    /// Stub only (`Pin { routed: false }`); connects by name.
    #[serde(default)]
    pub stub: bool,
    /// Sliding pin.
    #[serde(default)]
    pub slide: Option<Slide>,
}

/// Instance geometry.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentSchematic {
    /// Schematic id (defaults to the lower-case ref).
    #[serde(default)]
    pub id: Option<String>,
    /// Printed reference (defaults to the ref).
    #[serde(default)]
    pub label: Option<String>,
    /// Visual group tags for view-only show/dim/hide filtering.
    #[serde(default)]
    pub groups: Vec<String>,
    /// Routing body `[x0, y0, x1, y1]` relative to `at`.
    pub body: [f32; 4],
    /// Pins.
    pub pins: Vec<SchematicPin>,
}

/// Symbol kinds format 1 knows.
pub const SYMBOL_KINDS: &[&str] = &["ground", "power"];

/// One `[[symbol]]`: schematic only, no electrical model.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SymbolEntry {
    /// Ref (shares the component namespace).
    #[serde(rename = "ref")]
    pub reference: Spanned<String>,
    /// One of [`SYMBOL_KINDS`].
    pub kind: Spanned<String>,
    /// Named power net (only for `kind = "power"`, e.g. `"vdd"`, `"3v3"`).
    #[serde(default)]
    pub net: Option<String>,
    /// Schematic id.
    #[serde(default)]
    pub id: Option<String>,
    /// Origin.
    pub at: [f32; 2],
    /// Clockwise rotation in degrees (`0`, `90`, `180`, or `270`; omitted when `0`).
    #[serde(default)]
    pub rot: u16,
    /// Visual group tags for view-only show/dim/hide filtering.
    #[serde(default)]
    pub groups: Vec<String>,
    /// Body relative to `at`.
    pub body: [f32; 4],
    /// Pins.
    pub pins: Vec<SchematicPin>,
}

/// Net label scope (reserved for local / global / off-sheet labels).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub enum LabelKind {
    /// Sheet-local net label (default; omitted in canonical save).
    #[default]
    #[serde(rename = "local")]
    Local,
    /// Global net label across sheets.
    #[serde(rename = "global")]
    Global,
    /// Off-sheet connector label.
    #[serde(rename = "off-sheet")]
    OffSheet,
}

impl LabelKind {
    /// The file spelling (`local`, `global`, `off-sheet`).
    pub fn as_str(self) -> &'static str {
        match self {
            LabelKind::Local => "local",
            LabelKind::Global => "global",
            LabelKind::OffSheet => "off-sheet",
        }
    }
}

/// One `[[label]]`: a placed net label attached to a wire, pin stub, or pin.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LabelEntry {
    /// The net this label names; must match a declared `[[net]]`.
    pub net: Spanned<String>,
    /// Anchor on the schematic grid.
    pub at: [f32; 2],
    /// Clockwise rotation in degrees (`0`, `90`, `180`, or `270`; omitted when `0`).
    #[serde(default)]
    pub rot: u16,
    /// Label scope (defaults to `local`; omitted in canonical save when `local`).
    #[serde(default)]
    pub kind: LabelKind,
}

impl LabelEntry {
    /// The net name as a plain str.
    pub fn net(&self) -> &str {
        self.net.get_ref()
    }
}

impl SymbolEntry {
    /// The ref as a plain str.
    pub fn reference(&self) -> &str {
        self.reference.get_ref()
    }
}

/// `[schematic]`.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchematicSettings {
    /// Label boxes the router must avoid (absolute coordinates).
    #[serde(default)]
    pub keepouts: Vec<Keepout>,
}

/// A keepout with a note (replaces source comments).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keepout {
    /// `[x0, y0, x1, y1]`.
    pub rect: [f32; 4],
    /// Why it is there.
    #[serde(default)]
    pub note: Option<String>,
}

/// `[[probe]]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeEntry {
    /// Display name; unique in the file.
    pub name: Spanned<String>,
    /// Signal, for example `i(R1)` or `v(led_a)` (RFC 0004 grammar).
    pub signal: Spanned<String>,
}

impl ProbeEntry {
    /// The name as a plain str.
    pub fn name(&self) -> &str {
        self.name.get_ref()
    }

    /// The signal as a plain str.
    pub fn signal(&self) -> &str {
        self.signal.get_ref()
    }
}

/// Instrument kinds format 1 knows (RFC 0004).
pub const INSTRUMENT_KINDS: &[&str] = &["multimeter", "scope", "logic", "logger", "uart"];

/// Multimeter modes (`dc_v`, `dc_a`, and unpowered `ohms` resistance).
pub const MULTIMETER_MODES: &[&str] = &["dc_v", "dc_a", "ohms"];

/// Multimeter current inputs (`params.input`, real-world profiles; default `mA`).
pub const MULTIMETER_INPUTS: &[&str] = &["uA", "mA", "A"];

/// The profile that reads exactly what the solver has and never loads the circuit.
pub const IDEAL_PROFILE: &str = "ideal";

/// Scope `params` keys.
pub const SCOPE_PARAMS: &[&str] = &["time_div", "trigger", "level"];

/// Scope trigger edges.
pub const SCOPE_TRIGGERS: &[&str] = &["rise", "fall"];

/// One `[[instrument]]` (RFC 0004, "`[[instrument]]` table").
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstrumentEntry {
    /// Ref, `X` prefix by convention; shares the ref namespace, never in the BOM.
    #[serde(rename = "ref")]
    pub reference: Spanned<String>,
    /// One of [`INSTRUMENT_KINDS`].
    pub kind: Spanned<String>,
    /// [`IDEAL_PROFILE`] (the default) or a `parts/instruments/<vendor>.<model>` id.
    #[serde(default)]
    pub profile: Option<Spanned<String>>,
    /// Multimeter only: one of [`MULTIMETER_MODES`].
    #[serde(default)]
    pub mode: Option<Spanned<String>>,
    /// `[[probe]]` names, or inline signals such as `v(vdd)`.
    pub probes: Vec<Spanned<String>>,
    /// Schematic placement of the instrument symbol.
    #[serde(default)]
    pub at: Option<[f32; 2]>,
    /// Kind-specific settings (scope: [`SCOPE_PARAMS`]).
    #[serde(default)]
    pub params: BTreeMap<String, ParamValue>,
}

impl InstrumentEntry {
    /// The ref as a plain str.
    pub fn reference(&self) -> &str {
        self.reference.get_ref()
    }

    /// The kind as a plain str.
    pub fn kind(&self) -> &str {
        self.kind.get_ref()
    }

    /// The profile id, [`IDEAL_PROFILE`] when left out.
    pub fn profile(&self) -> &str {
        self.profile.as_ref().map_or(IDEAL_PROFILE, |p| p.get_ref().as_str())
    }

    /// The multimeter mode, if set.
    pub fn mode(&self) -> Option<&str> {
        self.mode.as_ref().map(|m| m.get_ref().as_str())
    }
}

/// Serial bus kinds format 1 knows (RFC 0002 / roadmap B2).
pub const BUS_KINDS: &[&str] = &["i2c", "spi", "uart", "can"];

/// Per-bus fidelity levels (`docs/design/buses.md` §3).
pub const BUS_LEVELS: &[&str] = &["transaction", "pin"];

/// Default per-bus fidelity level when `level` is omitted.
pub const DEFAULT_BUS_LEVEL: &str = "transaction";

/// One `[[bus]]` entry: names a serial bus, selects its simulation level
/// (`transaction` or `pin`), and optionally maps bus roles to circuit nets.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusEntry {
    /// Unique bus name within the circuit (for example `i2c0`).
    pub name: Spanned<String>,
    /// One of [`BUS_KINDS`]: `i2c`, `spi`, `uart`, or `can`.
    pub kind: Spanned<String>,
    /// One of [`BUS_LEVELS`]; defaults to [`DEFAULT_BUS_LEVEL`] (`"transaction"`).
    #[serde(default)]
    pub level: Option<Spanned<String>>,
    /// Optional role-to-net mapping (for example `{ sda = "sda", scl = "scl" }`).
    #[serde(default)]
    pub nets: BTreeMap<String, Spanned<String>>,
}

impl BusEntry {
    /// The bus name as a plain str.
    pub fn name(&self) -> &str {
        self.name.get_ref()
    }

    /// The bus kind as a plain str.
    pub fn kind(&self) -> &str {
        self.kind.get_ref()
    }

    /// The bus fidelity level (`"transaction"` when omitted).
    pub fn level(&self) -> &str {
        self.level.as_ref().map_or(DEFAULT_BUS_LEVEL, |l| l.get_ref().as_str())
    }
}
