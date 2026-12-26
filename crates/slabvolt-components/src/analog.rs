//! Bridge from placed library parts to analog solver devices.
//!
//! A [`Board`] is a list of [`Placement`]s: a part id, a reference
//! designator, the net each pin connects to and per-placement parameter
//! overrides (for example a resistor's `resistance`). [`build`] turns it
//! into an [`slabvolt_analog::Circuit`] without going through a SPICE deck:
//!
//! * primitive kinds (`resistor`, `capacitor`, `inductor`, `diode`, `led`,
//!   `npn`, `pnp`, `load`) become one device named after the reference
//!   designator (`R1` -> `r1`), with the part's `[analog]` pin order;
//! * a `switch` (push button) becomes a resistor of `ron` (closed) or
//!   `roff` (open), by the placement parameter `closed` (default open);
//!   [`BuiltBoard::switch_param`] gives the run-time change that presses
//!   or releases it;
//! * a `potentiometer` becomes two resistors split at the wiper, `<name>_a`
//!   (first pin to wiper, `position · resistance`) and `<name>_b` (wiper
//!   to last pin, the rest), by the placement parameter `position` (0 to
//!   1, default 0.5; each leg at least 1 mΩ); [`BuiltBoard::pot_params`]
//!   gives the run-time changes that turn it;
//! * `nmos` / `pmos` become one SPICE level-1 or level-3 MOSFET (pins
//!   drain, gate, source; the bulk on the source), `w`/`l` default 100 µm,
//!   plus, for vertical power MOSFETs, a body diode `<name>.bd` (`bd_*`
//!   diode parameters) and a depletion gate-drain capacitor `<name>.cgd`
//!   (`cgd_cj0`, `cgd_vj`, `cgd_m`);
//! * a `photodiode` becomes a diode `<name>` plus a photocurrent source
//!   `<name>.ph` from the cathode to the anode of `sensitivity` times the
//!   placement parameter `irradiance` (W/m², default 0, dark), scaled by
//!   the pack's `spectral` curve at `wavelength` (nm), its `angular` curve
//!   at `angle` (degrees) and `1 + tk_iph · (T − Tnom)`, and collected
//!   more with reverse bias as `1 + bias_a · ((1 + VR/vj)^m − 1)` (the
//!   depletion width, from the diode's `vj` and `m`); a [`Photo`] with a
//!   [`Light`] gives the run-time change;
//! * `subckt` parts parse their SPICE library and are flattened as instance
//!   `x<refdes>` (`U1` -> `xu1`, internal nodes `xu1.*`).
//!
//! Parameters resolve as the part's value at the board's [`Corner`]; a
//! placement override replaces the typical value and keeps the part's
//! relative spread (a 330 Ω placement of a 1 % resistor is 326.7 Ω at
//! [`Corner::Min`]); the relative tolerance is stored on R, C and L for
//! Monte Carlo runs. Net names are case-insensitive; `0` and `gnd` are
//! ground. Pins without an analog role (for example I2C pins) may be left
//! unconnected.
//!
//! The circuit is returned unfinalised, so stimulus (supplies, pin drivers)
//! can be added before an analysis or an [`slabvolt_analog::AnalogEngine`] runs.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use slabvolt_analog::devices::{
    BiasedCurrentSource, Bjt, BjtModel, Capacitor, CmosGate, CmosGateModel, CmosOutput, CmosOutputModel, DcMotor,
    DcMotorModel, Diode, DiodeModel, GateKind, HalfH, HalfHModel, Inductor, JunctionCapacitor, MosModel, Mosfet,
    Resistor,
};
use slabvolt_analog::devices::{CurrentSource, PinDriver, SourceValue};
use slabvolt_analog::netlist::{BuildEnv, BuildError, add_deck};
use slabvolt_analog::{Circuit, CircuitError, SetParam};
use slabvolt_parts::{AnalogModel, Corner, Curve, PartFile};

/// A part plus the text of its SPICE library (for `subckt` parts).
#[derive(Debug, Clone)]
pub struct LibraryPart {
    /// The parsed `part.toml`.
    pub part: PartFile,
    /// Contents of the `[analog] file`, if any.
    pub spice: Option<String>,
}

/// Parts by id.
#[derive(Debug, Clone, Default)]
pub struct Library {
    parts: BTreeMap<String, LibraryPart>,
}

impl Library {
    /// An empty library.
    pub fn new() -> Self {
        Self::default()
    }

    /// Load every `part.toml` below `dir`, with their SPICE files.
    pub fn load_dir(dir: &Path) -> Result<Self, BridgeError> {
        Self::load_dirs(&[dir])
    }

    /// Load every `part.toml` below each of `dirs`, with their SPICE files;
    /// a part id declared twice is an error naming both files
    /// ([`slabvolt_parts::load_dirs`]).
    pub fn load_dirs<P: AsRef<Path>>(dirs: &[P]) -> Result<Self, BridgeError> {
        let mut lib = Self::new();
        for (d, part) in slabvolt_parts::load_dirs(dirs).map_err(|e| BridgeError::Library(e.to_string()))? {
            lib.add_from_dir(part, &d)?;
        }
        Ok(lib)
    }

    /// Add a part whose SPICE file (if any) lives in `dir`.
    pub fn add_from_dir(&mut self, part: PartFile, dir: &Path) -> Result<(), BridgeError> {
        let spice = match part.analog.as_ref().and_then(|a| a.file.as_ref()) {
            Some(f) => {
                let path: PathBuf = dir.join(f);
                Some(
                    std::fs::read_to_string(&path)
                        .map_err(|e| BridgeError::Library(format!("{}: {e}", path.display())))?,
                )
            }
            None => None,
        };
        self.add(part, spice)
    }

    /// Add a part with its SPICE library text.
    pub fn add(&mut self, part: PartFile, spice: Option<String>) -> Result<(), BridgeError> {
        let problems = part.check();
        if !problems.is_empty() {
            return Err(BridgeError::Library(format!(
                "{}: {}",
                part.part.id,
                problems.join("; ")
            )));
        }
        self.parts.insert(part.part.id.clone(), LibraryPart { part, spice });
        Ok(())
    }

    /// A part by id.
    pub fn get(&self, id: &str) -> Option<&LibraryPart> {
        self.parts.get(id)
    }

    /// Part ids, sorted.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.parts.keys().map(String::as_str)
    }
}

/// One placed part.
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    /// Reference designator, e.g. `R1` or `U1`.
    pub refdes: String,
    /// Library part id.
    pub part: String,
    /// Pin (number or name) to net name.
    pub nets: BTreeMap<String, String>,
    /// Parameter overrides, e.g. `resistance = 330`.
    pub params: BTreeMap<String, f64>,
}

impl Placement {
    /// Place `part` as `refdes` with `(pin, net)` connections.
    pub fn new(refdes: &str, part: &str, nets: &[(&str, &str)]) -> Self {
        Self {
            refdes: refdes.to_owned(),
            part: part.to_owned(),
            nets: nets.iter().map(|(p, n)| ((*p).to_owned(), (*n).to_owned())).collect(),
            params: BTreeMap::new(),
        }
    }

    /// Override a parameter.
    pub fn with(mut self, key: &str, value: f64) -> Self {
        self.params.insert(key.to_ascii_lowercase(), value);
        self
    }
}

/// A set of placements plus board-wide settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Board {
    /// Placed parts.
    pub placements: Vec<Placement>,
    /// Which value of toleranced parameters to use.
    pub corner: Corner,
    /// Temperatures for tempcos and device models.
    pub env: Env,
}

/// Board temperatures (°C).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Env {
    /// Ambient (circuit) temperature.
    pub temp_c: f64,
    /// Nominal temperature of the model parameters.
    pub tnom_c: f64,
}

impl Default for Env {
    fn default() -> Self {
        Self {
            temp_c: 27.0,
            tnom_c: 27.0,
        }
    }
}

/// Bridge errors.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum BridgeError {
    /// A part file or library problem.
    #[error("parts library: {0}")]
    Library(String),
    /// A placement refers to an unknown part.
    #[error("{0}: unknown part '{1}'")]
    UnknownPart(String, String),
    /// The part has no analog model.
    #[error("{0}: part '{1}' has no [analog] model")]
    NoAnalogModel(String, String),
    /// A pin needed by the analog model is not connected.
    #[error("{0}: pin '{1}' is not connected")]
    Unconnected(String, String),
    /// A placement connects a pin the part does not have.
    #[error("{0}: part '{1}' has no pin '{2}'")]
    UnknownPin(String, String, String),
    /// A required parameter is missing or invalid.
    #[error("{0}: {1}")]
    Param(String, String),
    /// Two placements share a reference designator.
    #[error("duplicate reference designator '{0}'")]
    Duplicate(String),
    /// The SPICE subcircuit did not parse or build.
    #[error("{0}: {1}")]
    Spice(String, String),
    /// Circuit-level problem.
    #[error(transparent)]
    Circuit(#[from] CircuitError),
}

/// A board turned into a circuit.
#[derive(Debug)]
pub struct BuiltBoard {
    /// The circuit (not yet finalised).
    pub circuit: Circuit,
    /// Device name (or subcircuit instance prefix) of each refdes.
    pub instances: BTreeMap<String, String>,
    /// Ignored parameters and similar notes.
    pub warnings: Vec<String>,
    /// Switches by refdes.
    pub switches: BTreeMap<String, Switch>,
    /// Potentiometers by refdes.
    pub pots: BTreeMap<String, Pot>,
}

/// A placed `potentiometer`: the two resistors that stand for its track
/// and the track's resistance.
#[derive(Debug, Clone, PartialEq)]
pub struct Pot {
    /// Device name of the first-pin-to-wiper resistor.
    pub a: String,
    /// Device name of the wiper-to-last-pin resistor.
    pub b: String,
    /// End-to-end resistance (Ω).
    pub resistance: f64,
}

/// A placed `photodiode`: its photocurrent source and how the current
/// follows the light.
#[derive(Debug, Clone, PartialEq)]
pub struct Photo {
    /// Device name of the photocurrent source (`<name>.ph`).
    pub source: String,
    /// Photocurrent per irradiance (A per W/m²) at `reference_nm`, normal
    /// incidence and the model's nominal temperature.
    pub sensitivity: f64,
    /// Wavelength (nm) `sensitivity` is quoted at (`sensitivity_nm`,
    /// default 950 nm).
    pub reference_nm: f64,
    /// Relative spectral sensitivity against wavelength (nm), if the pack
    /// has a `spectral` curve; it is 0 outside the curve's ends.
    pub spectral: Option<Curve>,
    /// Relative sensitivity against incidence angle (degrees), if the pack
    /// has an `angular` curve; light from 90° or beyond gives nothing.
    pub angular: Option<Curve>,
    /// `1 + tk_iph · (T − Tnom)` at the board temperature.
    pub temp_factor: f64,
}

/// The light on a photodiode: placement and host parameters `irradiance`
/// (W/m²; 0, dark, by default), `wavelength` (nm; the part's reference,
/// 950 nm for the BPW34, by default) and `angle` (degrees from normal,
/// default 0).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Light {
    /// Irradiance (W/m²).
    pub irradiance: f64,
    /// Wavelength (nm), `None` for the part's reference wavelength.
    pub wavelength_nm: Option<f64>,
    /// Angle of incidence (degrees from the normal).
    pub angle_deg: f64,
}

impl Light {
    /// The light set by placement parameters.
    pub fn from_params(p: &BTreeMap<String, f64>) -> Self {
        Self {
            irradiance: p.get("irradiance").copied().unwrap_or(0.0),
            wavelength_nm: p.get("wavelength").copied(),
            angle_deg: p.get("angle").copied().unwrap_or(0.0),
        }
    }
}

impl Photo {
    /// The photocurrent under `light` (negative or NaN irradiance is dark).
    pub fn current(&self, light: Light) -> f64 {
        if light.irradiance.is_nan() || light.irradiance <= 0.0 {
            return 0.0;
        }
        let spectral = match (&self.spectral, light.wavelength_nm) {
            (Some(c), Some(nm)) => {
                let inside = nm >= c.x[0] && nm <= c.x[c.x.len() - 1];
                if inside {
                    c.at(nm) / c.at(self.reference_nm)
                } else {
                    0.0
                }
            }
            _ => 1.0,
        };
        let a = light.angle_deg.abs();
        let angular = match &self.angular {
            _ if a >= 90.0 || a.is_nan() => 0.0,
            Some(c) => c.at(a) / c.at(0.0),
            None => 1.0,
        };
        (self.sensitivity * light.irradiance * spectral.max(0.0) * angular.max(0.0) * self.temp_factor).max(0.0)
    }
}

/// Smallest leg of a potentiometer (Ω), so a wiper at an end stays a
/// finite conductance.
pub const POT_MIN_LEG: f64 = 1e-3;

impl Pot {
    /// The two leg resistances with the wiper at `position` (clamped to
    /// 0..=1).
    pub fn legs(&self, position: f64) -> (f64, f64) {
        let x = if position.is_nan() {
            0.5
        } else {
            position.clamp(0.0, 1.0)
        };
        (
            (x * self.resistance).max(POT_MIN_LEG),
            ((1.0 - x) * self.resistance).max(POT_MIN_LEG),
        )
    }
}

/// A placed `switch` part: the resistor that stands for it and its two
/// resistances.
#[derive(Debug, Clone, PartialEq)]
pub struct Switch {
    /// Device name of the resistor.
    pub device: String,
    /// Closed resistance (Ω).
    pub ron: f64,
    /// Open resistance (Ω).
    pub roff: f64,
}

impl BuiltBoard {
    /// The run-time change that closes (`true`) or opens switch `refdes`,
    /// for [`slabvolt_analog::AnalogEngine::on_code`]; `None` if it is not a
    /// switch.
    pub fn switch_param(&self, refdes: &str, closed: bool) -> Option<SetParam> {
        let s = self.switches.get(refdes)?;
        Some(SetParam {
            device: s.device.clone(),
            param: "r".into(),
            value: if closed { s.ron } else { s.roff },
        })
    }

    /// The run-time changes that put potentiometer `refdes`'s wiper at
    /// `position` (0 = at its first pin, 1 = at its last), for
    /// [`slabvolt_analog::AnalogEngine::on_code`]; `None` if it is not a
    /// potentiometer.
    pub fn pot_params(&self, refdes: &str, position: f64) -> Option<Vec<SetParam>> {
        let p = self.pots.get(refdes)?;
        let (a, b) = p.legs(position);
        let set = |device: &str, value| SetParam {
            device: device.to_owned(),
            param: "r".into(),
            value,
        };
        Some(vec![set(&p.a, a), set(&p.b, b)])
    }
}

/// Parameters of one placement, resolved at the board's corner.
struct Resolved<'a> {
    refdes: &'a str,
    model: &'a AnalogModel,
    overrides: &'a BTreeMap<String, f64>,
    corner: Corner,
}

impl Resolved<'_> {
    /// The override (moved to the corner by the part's relative spread),
    /// else the part's value at the corner.
    fn get(&self, key: &str) -> Option<f64> {
        let spec = self.model.params.get(key).map(|p| p.spec());
        match (self.overrides.get(key), spec) {
            (Some(&v), Some(s)) => match (s.at(self.corner), s.typical()) {
                (Some(c), Some(t)) if t != 0.0 => Some(v * c / t),
                _ => Some(v),
            },
            (Some(&v), None) => Some(v),
            (None, s) => s?.at(self.corner),
        }
    }
    fn need(&self, key: &str) -> Result<f64, BridgeError> {
        self.get(key)
            .filter(|v| v.is_finite())
            .ok_or_else(|| BridgeError::Param(self.refdes.to_owned(), format!("missing parameter '{key}'")))
    }
    /// Tolerance of the principal value: none if overridden without one.
    fn tolerance(&self, key: &str) -> Option<f64> {
        self.overrides
            .get(&format!("{key}_tol"))
            .copied()
            .or_else(|| self.model.params.get(key).and_then(|p| p.spec().tolerance()))
    }
    /// All numeric parameters except `skip` (device model cards).
    fn all(&self, skip: &[&str]) -> BTreeMap<String, f64> {
        let keys: std::collections::BTreeSet<&String> = self.model.params.keys().chain(self.overrides.keys()).collect();
        let mut m: BTreeMap<String, f64> = keys
            .into_iter()
            .filter_map(|k| Some((k.clone(), self.get(k)?)))
            .collect();
        m.retain(|k, _| !skip.contains(&k.as_str()) && !k.ends_with("_tol"));
        m
    }
}

/// The photocurrent model of a placed photodiode (`sensitivity` already
/// resolved and checked).
fn photo_of(name: &str, model: &AnalogModel, r: &Resolved<'_>, env: Env, sensitivity: f64) -> Photo {
    let tnom = r.get("tnom").unwrap_or(env.tnom_c);
    Photo {
        source: format!("{name}.ph"),
        sensitivity,
        reference_nm: r.get("sensitivity_nm").unwrap_or(950.0),
        spectral: model.curves.get("spectral").cloned(),
        angular: model.curves.get("angular").cloned(),
        temp_factor: 1.0 + r.get("tk_iph").unwrap_or(0.0) * (env.temp_c - tnom),
    }
}

/// MOSFET parameters split into the MOSFET's own, the body diode's
/// (`bd_` prefix removed) and the gate-drain capacitor's (`cgd_` removed).
type ParamMap = BTreeMap<String, f64>;
fn split_mos_params(all: ParamMap) -> (ParamMap, ParamMap, ParamMap) {
    let (mut mos, mut body, mut cgd) = (ParamMap::new(), ParamMap::new(), ParamMap::new());
    for (k, v) in all {
        if let Some(b) = k.strip_prefix("bd_") {
            body.insert(b.to_owned(), v);
        } else if let Some(c) = k.strip_prefix("cgd_") {
            cgd.insert(c.to_owned(), v);
        } else {
            mos.insert(k, v);
        }
    }
    (mos, body, cgd)
}

/// Net names of the model's pins, in terminal order.
fn pin_nets(pl: &Placement, part: &PartFile, model: &AnalogModel) -> Result<Vec<String>, BridgeError> {
    for key in pl.nets.keys() {
        if part.pin(key).is_none() {
            return Err(BridgeError::UnknownPin(
                pl.refdes.clone(),
                part.part.id.clone(),
                key.clone(),
            ));
        }
    }
    model
        .pins
        .iter()
        .map(|mp| {
            let pin = part
                .pin(mp)
                .ok_or_else(|| BridgeError::UnknownPin(pl.refdes.clone(), part.part.id.clone(), mp.clone()))?;
            pl.nets
                .iter()
                .find(|(k, _)| part.pin(k).is_some_and(|p| p.number == pin.number))
                .map(|(_, n)| n.to_ascii_lowercase())
                .ok_or_else(|| BridgeError::Unconnected(pl.refdes.clone(), format!("{} ({})", pin.name, pin.number)))
        })
        .collect()
}

const KELVIN: f64 = 273.15;

/// Lead-frame resistance between a half-H driver's ground pins (Ω).
pub const HALF_H_FRAME: f64 = 1e-3;

/// `(a, b, y)` pins of each gate of a 14-pin 74HC package: four 2-input gates
/// (74HC00/08/32/86) or six inverters (74HC04/14; `b` repeats `a`).
pub fn hc_gate_pins(two_input: bool) -> Vec<(usize, usize, usize)> {
    if two_input {
        vec![(1, 2, 3), (4, 5, 6), (9, 10, 8), (12, 13, 11)]
    } else {
        [(1, 2), (3, 4), (5, 6), (9, 8), (11, 10), (13, 12)]
            .into_iter()
            .map(|(a, y)| (a, a, y))
            .collect()
    }
}

/// `(a, b, y)` pins of each gate for a specific 14-pin 74HC gate kind.
/// The 74HC02 (quad 2-input NOR) puts outputs on pins 1, 4, 10, 13.
pub fn hc_gate_pins_for(kind: GateKind) -> Vec<(usize, usize, usize)> {
    match kind {
        GateKind::Nor => vec![(2, 3, 1), (5, 6, 4), (8, 9, 10), (11, 12, 13)],
        GateKind::Nand | GateKind::And | GateKind::Or | GateKind::Xor => hc_gate_pins(true),
        GateKind::Not | GateKind::SchmittNot => hc_gate_pins(false),
    }
}

/// Solver devices of an `hc_gates` placement named `name` (lower case).
pub fn hc_gate_devices(name: &str, nand: bool) -> Vec<String> {
    let mut out = Vec::new();
    for (k, (a, b, _)) in hc_gate_pins(nand).into_iter().enumerate() {
        let g = format!("{name}.g{}", k + 1);
        let mut tags = vec!["a", "y"];
        if b != a {
            tags.push("b");
        }
        out.push(g.clone());
        for t in tags {
            out.push(format!("{g}.{t}h"));
            out.push(format!("{g}.{t}l"));
            if t != "y" {
                out.push(format!("{g}.{t}c"));
            }
        }
    }
    out
}

/// The 74HC595's inputs `(tag, pin)` in datasheet numbering (SCLS041J
/// Table 5-1): SER 14, SRCLK 11, RCLK 12, SRCLR 10, OE 13.
pub const HC595_INPUTS: [(&str, usize); 5] = [("ser", 14), ("srclk", 11), ("rclk", 12), ("srclr", 10), ("oe", 13)];

/// The 74HC595's outputs `(tag, pin)`: QA 15, QB to QH 1 to 7, then QH' 9.
pub const HC595_OUTPUTS: [(&str, usize); 9] = [
    ("qa", 15),
    ("qb", 1),
    ("qc", 2),
    ("qd", 3),
    ("qe", 4),
    ("qf", 5),
    ("qg", 6),
    ("qh", 7),
    ("qhp", 9),
];

/// Solver devices of an `hc595` placement named `name` (lower case): the
/// nine output stages, the clock tree and its tie, and every pin's clamps
/// and input capacitors.
pub fn hc595_devices(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (tag, _) in HC595_OUTPUTS {
        out.push(format!("{name}.{tag}"));
        out.push(format!("{name}.{tag}h"));
        out.push(format!("{name}.{tag}l"));
    }
    for (tag, _) in HC595_INPUTS {
        out.push(format!("{name}.{tag}h"));
        out.push(format!("{name}.{tag}l"));
        out.push(format!("{name}.{tag}c"));
    }
    out.push(format!("{name}.clk"));
    out.push(format!("{name}.clk.tie"));
    out
}

/// The TB6612FNG's control inputs `(tag, pin)` in datasheet numbering:
/// AIN1 21, AIN2 22, PWMA 23, BIN1 17, BIN2 16, PWMB 15, STBY 19.
pub const TB6612_INPUTS: [(&str, usize); 7] = [
    ("ain1", 21),
    ("ain2", 22),
    ("pwma", 23),
    ("bin1", 17),
    ("bin2", 16),
    ("pwmb", 15),
    ("stby", 19),
];

/// The TB6612FNG's half-bridge legs `(tag, out pin, VM pin, PGND pin)`:
/// AO1 on pins 1/2 and AO2 on 5/6 from VM1 (24) to PGND1 (3/4); BO1 on
/// 11/12 and BO2 on 7/8 from VM2/VM3 (13/14) to PGND2 (9/10).
pub const TB6612_LEGS: [(&str, usize, usize, usize); 4] = [
    ("ao1", 1, 24, 3),
    ("ao2", 5, 24, 3),
    ("bo1", 11, 13, 9),
    ("bo2", 7, 13, 9),
];

/// Pins the TB6612FNG ties together inside (the doubled output and PGND
/// pins, VM2 and VM3).
pub const TB6612_TIES: [(usize, usize); 7] = [(1, 2), (3, 4), (5, 6), (7, 8), (9, 10), (11, 12), (13, 14)];

/// Solver devices of a `tb6612` placement named `name` (lower case).
pub fn tb6612_devices(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (leg, ..) in TB6612_LEGS {
        for d in ["u", "l", "gu", "gl", "du", "dl", "cgsu", "cgdu", "cgsl", "cgdl"] {
            out.push(format!("{name}.{leg}{d}"));
        }
    }
    for (tag, _) in TB6612_INPUTS {
        out.push(format!("{name}.{tag}pd"));
    }
    for (a, b) in TB6612_TIES {
        out.push(format!("{name}.t{a}_{b}"));
    }
    out.push(format!("{name}.icc"));
    out
}

/// Solver devices of a `half_h` placement named `name` (lower case).
pub fn half_h_devices(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    for k in 1..=4 {
        out.push(format!("{name}.ch{k}"));
        out.push(format!("{name}.ch{k}.dh"));
        out.push(format!("{name}.ch{k}.dl"));
    }
    for (a, b) in [(4, 5), (12, 13), (4, 12)] {
        out.push(format!("{name}.g{a}_{b}"));
    }
    out
}

/// Solver devices of a `relay` placement named `name` (lower case).
pub fn relay_devices(name: &str, has_nc: bool) -> Vec<String> {
    let mut out = vec![format!("{name}.rc"), format!("{name}.lc"), format!("{name}.no")];
    if has_nc {
        out.push(format!("{name}.nc"));
    }
    out
}

/// Solver devices of a `servo` placement named `name` (lower case).
pub fn servo_devices(name: &str) -> Vec<String> {
    vec![format!("{name}.icc"), format!("{name}.rshunt"), format!("{name}.rin")]
}

/// Result of adding one placement to a circuit.
#[derive(Debug)]
pub struct PlacementAdded {
    /// Device name (or subcircuit instance prefix).
    pub instance: String,
    /// Switch metadata, if this placement is a switch.
    pub switch: Option<Switch>,
    /// Potentiometer metadata, if this placement is a potentiometer.
    pub pot: Option<Pot>,
    /// Photocurrent metadata, if this placement is a photodiode.
    pub photo: Option<Photo>,
    /// Ignored parameters and similar notes.
    pub warnings: Vec<String>,
    /// For a subcircuit placement: `(pin index, solver device)` for every
    /// element terminal that connects straight to a pin (a pin's current is
    /// the sum of those elements' currents at the pin's net). Empty for
    /// every other kind.
    pub pin_taps: Vec<(usize, String)>,
    /// The resolved parameters of a kind whose run-time behaviour lives in
    /// a component (`tb6612`: gate drive, dead times, supply current);
    /// empty for every other kind.
    pub params: BTreeMap<String, f64>,
}

/// Add one placement's devices to an existing (unfinalised) circuit.
pub fn add_placement(
    c: &mut Circuit,
    lib: &Library,
    pl: &Placement,
    corner: Corner,
    env: &Env,
) -> Result<PlacementAdded, BridgeError> {
    let build_env = BuildEnv {
        temp_c: env.temp_c,
        tnom_c: env.tnom_c,
    };
    let temp_k = env.temp_c + KELVIN;
    let dt = env.temp_c - env.tnom_c;
    let lp = lib
        .get(&pl.part)
        .ok_or_else(|| BridgeError::UnknownPart(pl.refdes.clone(), pl.part.clone()))?;
    let model = lp
        .part
        .analog
        .as_ref()
        .ok_or_else(|| BridgeError::NoAnalogModel(pl.refdes.clone(), pl.part.clone()))?;
    let nets = pin_nets(pl, &lp.part, model)?;
    let r = Resolved {
        refdes: &pl.refdes,
        model,
        overrides: &pl.params,
        corner,
    };
    let name = pl.refdes.to_ascii_lowercase();
    let nodes: Vec<usize> = nets.iter().map(|n| c.node(n)).collect();
    let tc = 1.0 + r.get("tc1").unwrap_or(0.0) * dt + r.get("tc2").unwrap_or(0.0) * dt * dt;
    let with_tnom = |mut m: BTreeMap<String, f64>| {
        m.entry("tnom".into()).or_insert(env.tnom_c);
        m
    };
    let mut warnings = Vec::new();
    let mut pin_taps: Vec<(usize, String)> = Vec::new();
    let note = |w: &mut Vec<String>, unknown: Vec<String>| {
        if !unknown.is_empty() {
            w.push(format!(
                "{}: model parameters not supported, ignored: {}",
                pl.refdes,
                unknown.join(", ")
            ));
        }
    };
    let positive = |key: &str| -> Result<f64, BridgeError> {
        let v = r.need(key)?;
        if v > 0.0 {
            Ok(v)
        } else {
            Err(BridgeError::Param(
                pl.refdes.clone(),
                format!("'{key}' must be positive (got {v})"),
            ))
        }
    };
    let mut switch = None;
    let mut pot = None;
    let mut photo = None;
    let mut params = BTreeMap::new();
    let instance = match model.kind.as_str() {
        "resistor" => {
            let ohms = positive("resistance")? * tc;
            c.add(Resistor::new(&name, nodes[0], nodes[1], ohms).with_tolerance(r.tolerance("resistance")))?;
            name
        }
        "load" => {
            let ohms = match r.get("resistance") {
                Some(v) => v,
                None => positive("voltage")? / positive("current")?,
            };
            c.add(Resistor::new(&name, nodes[0], nodes[1], ohms))?;
            name
        }
        "switch" => {
            let s = Switch {
                device: name.clone(),
                ron: positive("ron")?,
                roff: positive("roff")?,
            };
            let ohms = if switch_closed(&pl.params) { s.ron } else { s.roff };
            c.add(Resistor::new(&name, nodes[0], nodes[1], ohms))?;
            switch = Some(s);
            name
        }
        "potentiometer" => {
            let p = Pot {
                a: format!("{name}_a"),
                b: format!("{name}_b"),
                resistance: positive("resistance")? * tc,
            };
            let (ra, rb) = p.legs(pot_position(&pl.params));
            let tol = r.tolerance("resistance");
            c.add(Resistor::new(&p.a, nodes[0], nodes[1], ra).with_tolerance(tol))?;
            c.add(Resistor::new(&p.b, nodes[1], nodes[2], rb).with_tolerance(tol))?;
            pot = Some(p);
            name
        }
        "capacitor" => {
            let cap = positive("capacitance")? * tc;
            c.add(
                Capacitor::new(&name, nodes[0], nodes[1], cap, r.get("ic"))
                    .with_parasitics(r.get("esr").unwrap_or(0.0), r.get("esl").unwrap_or(0.0))
                    .with_tolerance(r.tolerance("capacitance")),
            )?;
            name
        }
        "inductor" => {
            let l = positive("inductance")? * tc;
            c.add(
                Inductor::new(&name, nodes[0], nodes[1], l, r.get("ic"))
                    .with_series_resistance(r.get("rser").unwrap_or(0.0))
                    .with_tolerance(r.tolerance("inductance")),
            )?;
            name
        }
        "diode" | "led" => {
            let p = with_tnom(r.all(&["area"]));
            let (dm, unknown) = if model.kind == "led" {
                DiodeModel::led_from_params(&p)
            } else {
                DiodeModel::from_params(&p)
            };
            note(&mut warnings, unknown);
            let area = r.get("area").unwrap_or(1.0);
            c.add(Diode::new(&name, nodes[0], nodes[1], dm, area, false).with_temp(temp_k))?;
            name
        }
        "hc_gates" => {
            // A 14-pin 74HC gate package (pins in datasheet order 1 to 14,
            // GND 7, VCC 14): six inverters (`inputs` = 1, `schmitt` = 1 for
            // the 74HC14) or four two-input NANDs (`inputs` = 2). Each input
            // has its capacitance `ci` and every input and output its clamp
            // diodes (`clamp_*`) to both rails.
            let all = r.all(&[]);
            let (clamp, rest): (BTreeMap<_, _>, BTreeMap<_, _>) =
                all.into_iter().partition(|(k, _)| k.starts_with("clamp_"));
            let inputs = rest.get("inputs").copied().unwrap_or(1.0);
            let schmitt = rest.get("schmitt").copied().unwrap_or(0.0) != 0.0;
            let gate_code = rest.get("gate").copied().map(|v| v.round() as u32);
            let ci = rest.get("ci").copied().unwrap_or(0.0);
            let rest: BTreeMap<String, f64> = rest
                .into_iter()
                .filter(|(k, _)| !["schmitt", "gate", "ci", "tnom"].contains(&k.as_str()))
                .collect();
            let kind = match gate_code {
                Some(0) => GateKind::Not,
                Some(1) => GateKind::SchmittNot,
                Some(2) => GateKind::Nand,
                Some(3) => GateKind::And,
                Some(4) => GateKind::Or,
                Some(5) => GateKind::Nor,
                Some(6) => GateKind::Xor,
                _ => match (inputs as u32, schmitt) {
                    (2, _) => GateKind::Nand,
                    (_, true) => GateKind::SchmittNot,
                    _ => GateKind::Not,
                },
            };
            let (gm, unknown) = CmosGateModel::from_params(kind, &rest);
            note(&mut warnings, unknown);
            let clamp: BTreeMap<String, f64> = clamp
                .into_iter()
                .map(|(k, v)| (k.trim_start_matches("clamp_").to_owned(), v))
                .collect();
            let (dm, unknown) = DiodeModel::from_params(&with_tnom(clamp));
            note(
                &mut warnings,
                unknown.into_iter().map(|k| format!("clamp_{k}")).collect(),
            );
            let n = |pin: usize| nodes[pin - 1];
            let (vcc, gnd) = (n(14), n(7));
            for (k, (a, b, y)) in hc_gate_pins_for(kind).into_iter().enumerate() {
                let gname = format!("{name}.g{}", k + 1);
                c.add(CmosGate::new(&gname, [n(a), n(b), n(y), vcc, gnd], gm.clone()))?;
                let mut pins = vec![("a", a), ("y", y)];
                if b != a {
                    pins.push(("b", b));
                }
                for (tag, pin) in pins {
                    c.add(
                        Diode::new(&format!("{gname}.{tag}h"), n(pin), vcc, dm.clone(), 1.0, false).with_temp(temp_k),
                    )?;
                    c.add(
                        Diode::new(&format!("{gname}.{tag}l"), gnd, n(pin), dm.clone(), 1.0, false).with_temp(temp_k),
                    )?;
                    if tag != "y" && ci > 0.0 {
                        c.add(Capacitor::new(&format!("{gname}.{tag}c"), n(pin), gnd, ci, None))?;
                    }
                }
            }
            name
        }
        "hc595" => {
            // The 74HC595's analog side (pins in datasheet order 1 to 16,
            // GND 8, VCC 16): an output stage per output (`q_*` for the
            // tri-state QA to QH, which drive `q_drive` times the FET k,
            // `s_*` for QH'), a clock-tree stage carrying `cpd_clk`, input
            // capacitance and clamps. The registers live in the component's
            // kernel engine (`rust:hc595`), which sets the stages' `level`
            // and `enable`; built alone, the outputs stay low and enabled.
            let all = r.all(&[]);
            let (clamp, rest): (BTreeMap<_, _>, BTreeMap<_, _>) =
                all.into_iter().partition(|(k, _)| k.starts_with("clamp_"));
            let get = |k: &str, d: f64| rest.get(k).copied().unwrap_or(d);
            let shared = [
                "kp", "thetap", "vtop", "kn", "thetan", "vton", "td_c", "tr_c", "te_c", "tq_c", "te_a", "toff_a",
                "tq_a",
            ];
            let class = |prefix: &str, drive: f64, cpd: f64| {
                let mut m: BTreeMap<String, f64> = shared
                    .iter()
                    .filter_map(|k| rest.get(*k).map(|v| ((*k).to_owned(), *v)))
                    .collect();
                for k in ["td_a", "tr_a", "vti", "al", "tdf_a", "trf_a", "vtif", "alf"] {
                    if let Some(v) = rest.get(&format!("{prefix}{k}")) {
                        m.insert(k.to_owned(), *v);
                    }
                }
                m.insert("cpd".into(), cpd);
                let (mut om, _) = CmosOutputModel::from_params(&m);
                om.p.k *= drive;
                om.n.k *= drive;
                om
            };
            let known_prefixed: Vec<String> = ["q_", "s_"]
                .iter()
                .flat_map(|p| ["td_a", "tr_a", "vti", "al", "tdf_a", "trf_a", "vtif", "alf"].map(|k| format!("{p}{k}")))
                .collect();
            note(
                &mut warnings,
                rest.keys()
                    .filter(|k| {
                        !shared.contains(&k.as_str())
                            && !known_prefixed.contains(k)
                            && !["q_drive", "cpd_out", "cpd_clk", "ci", "tnom"].contains(&k.as_str())
                    })
                    .cloned()
                    .collect(),
            );
            let cpd_out = get("cpd_out", 0.0);
            let qm = class("q_", get("q_drive", 1.0), cpd_out);
            let sm = class("s_", 1.0, cpd_out);
            // The clock tree switches no load: a stage with a millionth of
            // the drive on an internal node, so it draws only `cpd_clk`.
            let mut cm = class("q_", 1e-6, get("cpd_clk", 0.0));
            cm.cpd = get("cpd_clk", 0.0);
            let ci = get("ci", 0.0);
            let clamp: BTreeMap<String, f64> = clamp
                .into_iter()
                .map(|(k, v)| (k.trim_start_matches("clamp_").to_owned(), v))
                .collect();
            let (dm, unknown) = DiodeModel::from_params(&with_tnom(clamp));
            note(
                &mut warnings,
                unknown.into_iter().map(|k| format!("clamp_{k}")).collect(),
            );
            let n = |pin: usize| nodes[pin - 1];
            let (vcc, gnd) = (n(16), n(8));
            for (tag, pin) in HC595_OUTPUTS {
                let m = if tag == "qhp" { sm.clone() } else { qm.clone() };
                c.add(CmosOutput::new(&format!("{name}.{tag}"), [n(pin), vcc, gnd], m))?;
            }
            for (tag, pin) in HC595_OUTPUTS.into_iter().chain(HC595_INPUTS) {
                c.add(Diode::new(&format!("{name}.{tag}h"), n(pin), vcc, dm.clone(), 1.0, false).with_temp(temp_k))?;
                c.add(Diode::new(&format!("{name}.{tag}l"), gnd, n(pin), dm.clone(), 1.0, false).with_temp(temp_k))?;
            }
            if ci > 0.0 {
                for (tag, pin) in HC595_INPUTS {
                    c.add(Capacitor::new(&format!("{name}.{tag}c"), n(pin), gnd, ci, None))?;
                }
            }
            let tree = c.node(&format!("{name}.clk.y"));
            c.add(CmosOutput::new(&format!("{name}.clk"), [tree, vcc, gnd], cm))?;
            c.add(Resistor::new(&format!("{name}.clk.tie"), tree, gnd, 1e9))?;
            name
        }
        "tb6612" => {
            // Toshiba TB6612FNG dual H-bridge (24 pins in datasheet order):
            // per leg an upper and a lower N-channel DMOS (level-1, W = L)
            // with gate-source and gate-drain capacitors, a gate driver
            // (`PinDriver`: `vg` behind `rg_on` or 0 V behind `rg_off`, set
            // by the component's engine) and the regenerative body diodes;
            // 200 kΩ pull-downs on the inputs, the doubled pins tied, and
            // the logic supply current `icc` (set by the engine). Built
            // alone, every switch is off (standby).
            let all = r.all(&[]);
            let get = |k: &str, d: f64| all.get(k).copied().unwrap_or(d);
            // The body diodes are their own devices (`bd_*`, with RS), so
            // the MOSFETs' own bulk junctions are off (`is` 0).
            let mut mos: BTreeMap<String, f64> = ["kp", "vto", "lambda"]
                .iter()
                .filter_map(|k| all.get(*k).map(|v| ((*k).to_owned(), *v)))
                .collect();
            mos.insert("is".into(), 0.0);
            let (mm, unknown) = MosModel::from_params(1.0, &with_tnom(mos));
            note(&mut warnings, unknown);
            let bd: BTreeMap<String, f64> = all
                .iter()
                .filter_map(|(k, v)| k.strip_prefix("bd_").map(|k| (k.to_owned(), *v)))
                .collect();
            let (dm, unknown) = DiodeModel::from_params(&with_tnom(bd));
            note(&mut warnings, unknown.into_iter().map(|k| format!("bd_{k}")).collect());
            let known = [
                "kp",
                "vto",
                "lambda",
                "vg",
                "rg_on",
                "rg_off",
                "cgs",
                "cgd",
                "rpd",
                "icc_a",
                "icc_b",
                "on_delay_hl",
                "on_delay_lh",
                "tnom",
            ];
            note(
                &mut warnings,
                all.keys()
                    .filter(|k| !known.contains(&k.as_str()) && !k.starts_with("bd_"))
                    .cloned()
                    .collect(),
            );
            let (cgs, cgd, rg_off, rpd) = (
                get("cgs", 0.0),
                get("cgd", 0.0),
                get("rg_off", 100.0),
                get("rpd", 200e3),
            );
            let n = |pin: usize| nodes[pin - 1];
            for (leg, out, vm, pgnd) in TB6612_LEGS {
                let (o, vm, pg) = (n(out), n(vm), n(pgnd));
                let gu = c.node(&format!("{name}.{leg}.gu"));
                let gl = c.node(&format!("{name}.{leg}.gl"));
                c.add(
                    Mosfet::new(
                        &format!("{name}.{leg}u"),
                        vm,
                        gu,
                        o,
                        o,
                        mm.clone(),
                        100e-6,
                        100e-6,
                        1.0,
                        false,
                    )
                    .with_temp(temp_k),
                )?;
                c.add(
                    Mosfet::new(
                        &format!("{name}.{leg}l"),
                        o,
                        gl,
                        pg,
                        pg,
                        mm.clone(),
                        100e-6,
                        100e-6,
                        1.0,
                        false,
                    )
                    .with_temp(temp_k),
                )?;
                c.add(PinDriver::new(&format!("{name}.{leg}gu"), gu, o, 0.0, rg_off))?;
                c.add(PinDriver::new(&format!("{name}.{leg}gl"), gl, pg, 0.0, rg_off))?;
                c.add(Diode::new(&format!("{name}.{leg}du"), o, vm, dm.clone(), 1.0, false).with_temp(temp_k))?;
                c.add(Diode::new(&format!("{name}.{leg}dl"), pg, o, dm.clone(), 1.0, false).with_temp(temp_k))?;
                if cgs > 0.0 {
                    c.add(Capacitor::new(&format!("{name}.{leg}cgsu"), gu, o, cgs, None))?;
                    c.add(Capacitor::new(&format!("{name}.{leg}cgsl"), gl, pg, cgs, None))?;
                }
                if cgd > 0.0 {
                    c.add(Capacitor::new(&format!("{name}.{leg}cgdu"), gu, vm, cgd, None))?;
                    c.add(Capacitor::new(&format!("{name}.{leg}cgdl"), gl, o, cgd, None))?;
                }
            }
            for (tag, pin) in TB6612_INPUTS {
                c.add(Resistor::new(&format!("{name}.{tag}pd"), n(pin), n(18), rpd))?;
            }
            for (a, b) in TB6612_TIES {
                c.add(Resistor::new(&format!("{name}.t{a}_{b}"), n(a), n(b), 1e-3))?;
            }
            c.add(CurrentSource::new(
                &format!("{name}.icc"),
                n(20),
                n(18),
                SourceValue::dc(0.0),
            ))?;
            params = all;
            name
        }
        "half_h" => {
            // Quad half-H driver in the L293D / SN754410 pinout (pins in
            // datasheet order 1 to 16): four channels sharing VCC1, VCC2 and
            // two enables, each with its clamp diodes, and the four ground
            // pins tied through the lead frame.
            let all = r.all(&[]);
            let (clamp, rest): (BTreeMap<_, _>, BTreeMap<_, _>) =
                all.into_iter().partition(|(k, _)| k.starts_with("clamp_"));
            let (hm, unknown) = HalfHModel::from_params(&rest);
            note(&mut warnings, unknown.into_iter().filter(|k| k != "tnom").collect());
            let clamp: BTreeMap<String, f64> = clamp
                .into_iter()
                .map(|(k, v)| (k.trim_start_matches("clamp_").to_owned(), v))
                .collect();
            let (dm, unknown) = DiodeModel::from_params(&with_tnom(clamp));
            note(
                &mut warnings,
                unknown.into_iter().map(|k| format!("clamp_{k}")).collect(),
            );
            let n = |pin: usize| nodes[pin - 1];
            let (vs, vl) = (n(8), n(16));
            for (k, (a, en, y, g)) in [(2, 1, 3, 4), (7, 1, 6, 4), (10, 9, 11, 12), (15, 9, 14, 12)]
                .into_iter()
                .enumerate()
            {
                let ch = format!("{name}.ch{}", k + 1);
                c.add(HalfH::new(&ch, [n(a), n(en), n(y), vs, vl, n(g)], hm.clone()))?;
                c.add(Diode::new(&format!("{ch}.dh"), n(y), vs, dm.clone(), 1.0, false).with_temp(temp_k))?;
                c.add(Diode::new(&format!("{ch}.dl"), n(g), n(y), dm.clone(), 1.0, false).with_temp(temp_k))?;
            }
            for (a, b) in [(4, 5), (12, 13), (4, 12)] {
                c.add(Resistor::new(&format!("{name}.g{a}_{b}"), n(a), n(b), HALF_H_FRAME))?;
            }
            name
        }
        "relay" => {
            let p = r.all(&[]);
            let known = [
                "r_coil",
                "l_coil",
                "i_pull_in",
                "i_drop_out",
                "t_operate",
                "t_release",
                "r_on",
                "r_off",
            ];
            note(
                &mut warnings,
                p.keys()
                    .filter(|k| !known.contains(&k.as_str()) && k.as_str() != "tnom")
                    .cloned()
                    .collect(),
            );
            let r_coil = p.get("r_coil").copied().unwrap_or(62.5).max(1e-6);
            let l_coil = p.get("l_coil").copied().unwrap_or(0.10).max(1e-12);
            let r_on = p.get("r_on").copied().unwrap_or(0.05).max(1e-6);
            let r_off = p.get("r_off").copied().unwrap_or(1.0e9).max(1.0);
            let ci = c.node(&format!("{name}.ci"));
            c.add(Resistor::new(&format!("{name}.rc"), nodes[0], ci, r_coil))?;
            c.add(Inductor::new(&format!("{name}.lc"), ci, nodes[1], l_coil, None))?;
            c.add(Resistor::new(&format!("{name}.no"), nodes[2], nodes[3], r_off))?;
            if nodes.len() >= 5 {
                c.add(Resistor::new(&format!("{name}.nc"), nodes[2], nodes[4], r_on))?;
            }
            params = p;
            name
        }
        "servo" => {
            let p = r.all(&["angle", "load"]);
            let known = [
                "r_in",
                "v_thresh",
                "v_min",
                "pulse_min",
                "pulse_max",
                "angle_min",
                "angle_max",
                "slew_rate",
                "deadband",
                "i_idle",
                "i_run",
                "i_stall",
                "stall_torque",
                "signal_timeout",
            ];
            note(
                &mut warnings,
                p.keys()
                    .filter(|k| !known.contains(&k.as_str()) && k.as_str() != "tnom")
                    .cloned()
                    .collect(),
            );
            let r_in = p.get("r_in").copied().unwrap_or(100.0e3).max(1.0e3);
            c.add(CurrentSource::new(
                &format!("{name}.icc"),
                nodes[0],
                nodes[1],
                SourceValue::dc(0.0),
            ))?;
            c.add(Resistor::new(&format!("{name}.rshunt"), nodes[0], nodes[1], 1.0e6))?;
            c.add(Resistor::new(&format!("{name}.rin"), nodes[2], nodes[1], r_in))?;
            params = p;
            name
        }
        "motor" => {
            let p = r.all(&["load", "j_load"]);
            let known = ["r", "l", "ke", "kt", "vb", "tc", "b", "j"];
            note(
                &mut warnings,
                p.keys()
                    .filter(|k| !known.contains(&k.as_str()) && k.as_str() != "tnom")
                    .cloned()
                    .collect(),
            );
            let mut m = DcMotor::new(&name, nodes[0], nodes[1], DcMotorModel::from_params(&p));
            m.load = pl.params.get("load").copied().unwrap_or(0.0);
            m.j_load = pl.params.get("j_load").copied().unwrap_or(0.0).max(0.0);
            c.add(m)?;
            name
        }
        "photodiode" => {
            let (dm, unknown) = DiodeModel::from_params(&with_tnom(r.all(&[
                "area",
                "sensitivity",
                "sensitivity_nm",
                "tk_iph",
                "bias_a",
                "irradiance",
                "wavelength",
                "angle",
            ])));
            note(&mut warnings, unknown);
            let area = r.get("area").unwrap_or(1.0);
            let (vj, m) = (dm.vj, dm.m);
            c.add(Diode::new(&name, nodes[0], nodes[1], dm, area, false).with_temp(temp_k))?;
            let ph = photo_of(&name, model, &r, *env, positive("sensitivity")?);
            let i = ph.current(Light::from_params(&pl.params));
            // Inside the part the photocurrent runs from the cathode to the
            // anode, collected more as reverse bias widens the junction.
            let bias_a = r.get("bias_a").unwrap_or(0.0);
            c.add(BiasedCurrentSource::new(
                &ph.source, nodes[1], nodes[0], i, bias_a, vj, m,
            ))?;
            photo = Some(ph);
            name
        }
        "nmos" | "pmos" => {
            let pol = if model.kind == "nmos" { 1.0 } else { -1.0 };
            let (mos, body, cgd) = split_mos_params(r.all(&["w", "l"]));
            let (mm, unknown) = MosModel::from_params(pol, &with_tnom(mos));
            note(&mut warnings, unknown);
            let (w, l) = (r.get("w").unwrap_or(100e-6), r.get("l").unwrap_or(100e-6));
            let (d, g, s) = (nodes[0], nodes[1], nodes[2]);
            c.add(Mosfet::new(&name, d, g, s, s, mm, w, l, 1.0, false).with_temp(temp_k))?;
            // Vertical power MOSFETs: the source-drain body diode as its own
            // diode (`bd_*`: full SPICE diode, N and RS included, which the
            // MOSFET's bulk junctions lack), and the gate-drain capacitance as
            // a depletion capacitor (`cgd_cj0`, `cgd_vj`, `cgd_m`).
            if !body.is_empty() {
                let (dm, unknown) = DiodeModel::from_params(&with_tnom(body));
                note(&mut warnings, unknown.into_iter().map(|k| format!("bd_{k}")).collect());
                let (a, k) = if pol > 0.0 { (s, d) } else { (d, s) };
                c.add(Diode::new(&format!("{name}.bd"), a, k, dm, 1.0, false).with_temp(temp_k))?;
            }
            if let Some(&cj0) = cgd.get("cj0") {
                let unknown = cgd.keys().filter(|k| !["cj0", "vj", "m"].contains(&k.as_str()));
                note(&mut warnings, unknown.map(|k| format!("cgd_{k}")).collect());
                let (vj, m) = (
                    cgd.get("vj").copied().unwrap_or(0.7),
                    cgd.get("m").copied().unwrap_or(0.5),
                );
                // Depletes as the drain rises above the gate (NMOS).
                let (p, n) = if pol > 0.0 { (d, g) } else { (g, d) };
                c.add(JunctionCapacitor::new(&format!("{name}.cgd"), p, n, cj0, vj, m))?;
            }
            name
        }
        "npn" | "pnp" => {
            let pol = if model.kind == "npn" { 1.0 } else { -1.0 };
            let (bm, unknown) = BjtModel::from_params(pol, &with_tnom(r.all(&["area"])));
            note(&mut warnings, unknown);
            let area = r.get("area").unwrap_or(1.0);
            c.add(Bjt::new(&name, nodes[0], nodes[1], nodes[2], bm, area, false).with_temp(temp_k))?;
            name
        }
        "subckt" => {
            let text = lp
                .spice
                .as_deref()
                .ok_or_else(|| BridgeError::Library(format!("{}: SPICE file not loaded", pl.part)))?;
            let sub = model.subckt.as_deref().unwrap_or_default();
            let inst = format!("x{name}");
            let mut card = format!("{inst} {} {sub}", nets.join(" "));
            for (k, v) in r.all(&[]) {
                let _ = write!(card, " {k}={v:e}");
            }
            let deck_text = format!("* {} ({})\n{text}\n{card}\n.end\n", pl.refdes, pl.part);
            let deck = slabvolt_netlist::spice::parse_str(&deck_text)
                .map_err(|e| BridgeError::Spice(pl.refdes.clone(), e.to_string()))?;
            warnings.extend(deck.warnings.iter().map(|w| format!("{}: {w}", pl.refdes)));
            add_deck(c, &deck, &build_env, &mut warnings).map_err(|e| match e {
                BuildError::Circuit(ce) => BridgeError::Circuit(ce),
                other => BridgeError::Spice(pl.refdes.clone(), other.to_string()),
            })?;
            if let Some((_, ports)) = deck.instance_ports.iter().find(|(n, _)| *n == inst) {
                let inside = format!("{inst}.");
                for (element, port) in &deck.port_taps {
                    if !element.starts_with(&inside) {
                        continue;
                    }
                    // Once per element and pin, however many terminals it has there.
                    if let Some(k) = ports.iter().position(|p| p == port)
                        && !pin_taps.contains(&(k, element.clone()))
                    {
                        pin_taps.push((k, element.clone()));
                    }
                }
            }
            inst
        }
        other => {
            return Err(BridgeError::Library(format!(
                "{}: unknown analog kind '{other}'",
                pl.part
            )));
        }
    };
    Ok(PlacementAdded {
        instance,
        switch,
        pot,
        photo,
        warnings,
        pin_taps,
        params,
    })
}

/// Build the circuit for `board`.
pub fn build(lib: &Library, board: &Board) -> Result<BuiltBoard, BridgeError> {
    let mut c = Circuit::new();
    let mut instances = BTreeMap::new();
    let mut warnings = Vec::new();
    let mut switches = BTreeMap::new();
    let mut pots = BTreeMap::new();
    for pl in &board.placements {
        if instances.contains_key(&pl.refdes) {
            return Err(BridgeError::Duplicate(pl.refdes.clone()));
        }
        let added = add_placement(&mut c, lib, pl, board.corner, &board.env)?;
        warnings.extend(added.warnings);
        if let Some(s) = added.switch {
            switches.insert(pl.refdes.clone(), s);
        }
        if let Some(p) = added.pot {
            pots.insert(pl.refdes.clone(), p);
        }
        instances.insert(pl.refdes.clone(), added.instance);
    }
    Ok(BuiltBoard {
        circuit: c,
        instances,
        warnings,
        switches,
        pots,
    })
}

/// A potentiometer placement's wiper `position` (default 0.5).
fn pot_position(params: &BTreeMap<String, f64>) -> f64 {
    params.get("position").copied().unwrap_or(0.5)
}

/// A switch placement's `closed` parameter (non-zero is closed).
fn switch_closed(params: &BTreeMap<String, f64>) -> bool {
    params.get("closed").is_some_and(|&v| v != 0.0)
}

/// The board as SPICE cards (for inspection or an external reference
/// run): one card per primitive, `.model` cards, and each subcircuit's
/// library once. Values use the board's corner; LED cards use the Slabvolt
/// `led` model type and capacitor ESR/ESL use `esr=`/`esl=`.
pub fn to_spice(lib: &Library, board: &Board) -> Result<String, BridgeError> {
    let mut cards = String::new();
    let mut models = String::new();
    let mut libs: BTreeMap<String, String> = BTreeMap::new();
    for pl in &board.placements {
        let lp = lib
            .get(&pl.part)
            .ok_or_else(|| BridgeError::UnknownPart(pl.refdes.clone(), pl.part.clone()))?;
        let model = lp
            .part
            .analog
            .as_ref()
            .ok_or_else(|| BridgeError::NoAnalogModel(pl.refdes.clone(), pl.part.clone()))?;
        let nets = pin_nets(pl, &lp.part, model)?.join(" ");
        let r = Resolved {
            refdes: &pl.refdes,
            model,
            overrides: &pl.params,
            corner: board.corner,
        };
        let name = pl.refdes.to_ascii_lowercase();
        let kv = |m: BTreeMap<String, f64>| {
            m.iter()
                .map(|(k, v)| format!("{k}={v:e}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let _ = match model.kind.as_str() {
            "resistor" => writeln!(cards, "R{name} {nets} {:e}", r.need("resistance")?),
            "load" => {
                let ohms = match r.get("resistance") {
                    Some(v) => v,
                    None => r.need("voltage")? / r.need("current")?,
                };
                writeln!(cards, "R{name} {nets} {ohms:e}")
            }
            "switch" => {
                let ohms = r.need(if switch_closed(&pl.params) { "ron" } else { "roff" })?;
                writeln!(cards, "R{name} {nets} {ohms:e}")
            }
            "potentiometer" => {
                let mut parts = nets.split(' ');
                let (n1, nw, n3) = (
                    parts.next().unwrap_or_default(),
                    parts.next().unwrap_or_default(),
                    parts.next().unwrap_or_default(),
                );
                let p = Pot {
                    a: String::new(),
                    b: String::new(),
                    resistance: r.need("resistance")?,
                };
                let (ra, rb) = p.legs(pot_position(&pl.params));
                writeln!(cards, "R{name}_a {n1} {nw} {ra:e}\nR{name}_b {nw} {n3} {rb:e}")
            }
            "capacitor" => {
                let extra = kv(["esr", "esl"]
                    .iter()
                    .filter_map(|k| Some(((*k).to_owned(), r.get(k).filter(|v| *v != 0.0)?)))
                    .collect());
                writeln!(cards, "C{name} {nets} {:e} {extra}", r.need("capacitance")?)
            }
            "inductor" => writeln!(cards, "L{name} {nets} {:e}", r.need("inductance")?),
            "diode" | "led" => {
                let _ = writeln!(
                    models,
                    ".model m{name} {}({})",
                    if model.kind == "led" { "led" } else { "d" },
                    kv(r.all(&["area"]))
                );
                writeln!(cards, "D{name} {nets} m{name}")
            }
            "npn" | "pnp" => {
                let _ = writeln!(models, ".model m{name} {}({})", model.kind, kv(r.all(&["area"])));
                writeln!(cards, "Q{name} {nets} m{name}")
            }
            "nmos" | "pmos" => {
                let (mos, body, cgd) = split_mos_params(r.all(&["w", "l"]));
                let _ = writeln!(models, ".model m{name} {}({})", model.kind, kv(mos));
                let (w, l) = (r.get("w").unwrap_or(100e-6), r.get("l").unwrap_or(100e-6));
                let pins: Vec<&str> = nets.split_whitespace().collect();
                let (d, s) = (
                    pins.first().copied().unwrap_or("0"),
                    pins.get(2).copied().unwrap_or("0"),
                );
                if !body.is_empty() {
                    let _ = writeln!(models, ".model m{name}_bd d({})", kv(body));
                    let (a, k) = if model.kind == "nmos" { (s, d) } else { (d, s) };
                    let _ = writeln!(cards, "D{name}_bd {a} {k} m{name}_bd");
                }
                if let Some(cj0) = cgd.get("cj0") {
                    // No SPICE primitive for the depletion Cgd: its zero-bias value.
                    let g = pins.get(1).copied().unwrap_or("0");
                    let _ = writeln!(cards, "* {name}.cgd is a depletion capacitor in Slabvolt; fixed here");
                    let _ = writeln!(cards, "C{name}_gd {d} {g} {cj0:e}");
                }
                writeln!(cards, "M{name} {nets} {s} m{name} W={w:e} L={l:e}")
            }
            "motor" => {
                let p = r.all(&["load", "j_load"]);
                let m = DcMotorModel::from_params(&p);
                let load = pl.params.get("load").copied().unwrap_or(0.0);
                let j = m.j + pl.params.get("j_load").copied().unwrap_or(0.0).max(0.0);
                let mut pins = nets.split_whitespace();
                let (a, k) = (pins.next().unwrap_or("0"), pins.next().unwrap_or("0"));
                // The armature and the shaft as linear primitives: node
                // {name}_w carries the speed in rad/s, J is a capacitor and
                // K·i charges it. The brush drop and dry friction reverse with
                // direction, which needs B sources; they are given for ngspice
                // in comments, so the deck here is the linear part.
                let _ = writeln!(
                    cards,
                    "* {name}: brushed DC motor, speed v({name}_w) in rad/s. Not in this linear deck, for ngspice:\n\
                     * (in series between L{name} and E{name}_emf) B{name}_vb {name}_3 {name}_3b V={vb:e}*I(V{name}_s)/sqrt(1e-4+I(V{name}_s)^2)\n\
                     * B{name}_tc {name}_w 0 I={tc:e}*V({name}_w)/sqrt(1+V({name}_w)^2)",
                    vb = m.vb,
                    tc = m.tc
                );
                let _ = writeln!(cards, "V{name}_s {a} {name}_1 0");
                let _ = writeln!(cards, "R{name} {name}_1 {name}_2 {:e}", m.r.max(1e-6));
                let _ = writeln!(cards, "L{name} {name}_2 {name}_3 {:e}", m.l.max(1e-12));
                let _ = writeln!(cards, "E{name}_emf {name}_3 {k} {name}_w 0 {:e}", m.ke);
                let _ = writeln!(cards, "F{name}_t 0 {name}_w V{name}_s {:e}", m.ke);
                let _ = writeln!(cards, "C{name}_j {name}_w 0 {j:e}");
                if m.b > 0.0 {
                    let _ = writeln!(cards, "R{name}_b {name}_w 0 {:e}", 1.0 / m.b);
                } else {
                    let _ = writeln!(cards, "R{name}_b {name}_w 0 1e12");
                }
                writeln!(cards, "I{name}_load {name}_w 0 {load:e}")
            }
            "photodiode" => {
                let _ = writeln!(
                    models,
                    ".model m{name} d({})",
                    kv(r.all(&[
                        "area",
                        "sensitivity",
                        "sensitivity_nm",
                        "tk_iph",
                        "bias_a",
                        "irradiance",
                        "wavelength",
                        "angle"
                    ]))
                );
                let ph = photo_of(&name, model, &r, board.env, r.get("sensitivity").unwrap_or(0.0));
                let iph = ph.current(Light::from_params(&pl.params));
                let mut pins = nets.split_whitespace();
                let (a, k) = (
                    pins.next().unwrap_or("0").to_owned(),
                    pins.next().unwrap_or("0").to_owned(),
                );
                let bias_a = r.get("bias_a").unwrap_or(0.0);
                if bias_a != 0.0 {
                    // No B source in Slabvolt's SPICE reader: the zero-bias
                    // photocurrent, with the bias law for ngspice in a comment.
                    let (vj, m) = (r.get("vj").unwrap_or(1.0), r.get("m").unwrap_or(0.5));
                    let _ = writeln!(
                        cards,
                        "* {name}.ph rises with reverse bias in Slabvolt; fixed here. ngspice:\n\
                         * B{name}_ph {k} {a} I={iph:e}*(1+{bias_a:e}*(pwr(1+max(V({k},{a}),0)/{vj:e},{m:e})-1))"
                    );
                }
                writeln!(cards, "D{name} {nets} m{name}\nI{name}_ph {k} {a} {iph:e}")
            }
            "hc_gates" => writeln!(
                cards,
                "* {name}: 74HC gates (slabvolt-analog CmosGate, behavioural) on {nets}: no SPICE equivalent, not exported"
            ),
            "hc595" => writeln!(
                cards,
                "* {name}: 74HC595 (slabvolt-analog CmosOutput plus a kernel engine) on {nets}: no SPICE equivalent, not exported"
            ),
            "relay" => {
                let p = r.all(&[]);
                let r_coil = p.get("r_coil").copied().unwrap_or(62.5).max(1e-6);
                let l_coil = p.get("l_coil").copied().unwrap_or(0.10).max(1e-12);
                let r_on = p.get("r_on").copied().unwrap_or(0.05).max(1e-6);
                let r_off = p.get("r_off").copied().unwrap_or(1.0e9).max(1.0);
                let mut pins = nets.split_whitespace();
                let cp = pins.next().unwrap_or("0");
                let cn = pins.next().unwrap_or("0");
                let com = pins.next().unwrap_or("0");
                let no = pins.next().unwrap_or("0");
                let nc = pins.next();
                let _ = writeln!(
                    cards,
                    "* {name}: electromechanical relay (hysteretic coil & delayed contacts live in the Slabvolt kernel engine)"
                );
                let _ = writeln!(cards, "R{name}_c {cp} {name}_ci {r_coil:e}");
                let _ = writeln!(cards, "L{name}_c {name}_ci {cn} {l_coil:e}");
                if let Some(nc) = nc {
                    let _ = writeln!(cards, "R{name}_no {com} {no} {r_off:e}");
                    writeln!(cards, "R{name}_nc {com} {nc} {r_on:e}")
                } else {
                    writeln!(cards, "R{name}_no {com} {no} {r_off:e}")
                }
            }
            "servo" => {
                let p = r.all(&["angle", "load"]);
                let r_in = p.get("r_in").copied().unwrap_or(100.0e3).max(1.0e3);
                let i_idle = p.get("i_idle").copied().unwrap_or(6.0e-3).max(0.0);
                let mut pins = nets.split_whitespace();
                let vcc = pins.next().unwrap_or("0");
                let gnd = pins.next().unwrap_or("0");
                let sig = pins.next().unwrap_or("0");
                let _ = writeln!(
                    cards,
                    "* {name}: PWM servo (pulse decoder and angular slew live in the Slabvolt kernel engine)"
                );
                let _ = writeln!(cards, "I{name}_cc {vcc} {gnd} {i_idle:e}");
                let _ = writeln!(cards, "R{name}_shunt {vcc} {gnd} 1e6");
                writeln!(cards, "R{name}_in {sig} {gnd} {r_in:e}")
            }
            "tb6612" => writeln!(
                cards,
                "* {name}: TB6612FNG (slabvolt-analog MOSFETs plus a kernel engine) on {nets}: no SPICE equivalent, not exported"
            ),
            "half_h" => writeln!(
                cards,
                "* {name}: half-H driver (slabvolt-analog HalfH, behavioural) on {nets}: no SPICE equivalent, not exported"
            ),
            "subckt" => {
                if let Some(t) = &lp.spice {
                    libs.insert(pl.part.clone(), t.clone());
                }
                let sub = model.subckt.as_deref().unwrap_or_default();
                writeln!(cards, "X{name} {nets} {sub} {}", kv(r.all(&[])))
            }
            other => {
                return Err(BridgeError::Library(format!(
                    "{}: unknown analog kind '{other}'",
                    pl.part
                )));
            }
        };
    }
    let mut out = String::from("* Generated by the Slabvolt parts bridge\n");
    for t in libs.values() {
        out.push_str(t);
        out.push('\n');
    }
    out.push_str(&models);
    out.push_str(&cards);
    Ok(out)
}
