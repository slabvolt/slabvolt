//! Wire and PCB trace properties, standards conversions and physics (W1, #142).
//!
//! Covers:
//! - IEC 60228 nominal metric wire sizes and conductor classes (labels only;
//!   no paywalled tables are copied).
//! - ASTM B258 public AWG ↔ mm² conversion formula.
//! - Temperature-dependent conductor resistance `R(T) = rho_20 * (1 + alpha * (T - 20)) * L / A`.
//! - Steady-state free-air wire thermal rise and ampacity model.
//! - Published IPC-2221 PCB trace ampacity curve fit and inverse temperature rise.
//! - Additive `[interconnect]`, `[[wire]]` and `[[trace]]` TOML types for `CircuitFile`.

use serde::Deserialize;
use serde::de::{self, Deserializer, Visitor};
use toml::Spanned;

/// IEC 60228 nominal metric conductor cross-sections (mm²).
pub const IEC_60228_SIZES_MM2: &[f64] = &[
    0.5, 0.75, 1.0, 1.5, 2.5, 4.0, 6.0, 10.0, 16.0, 25.0, 35.0, 50.0, 70.0, 95.0, 120.0, 150.0, 185.0, 240.0, 300.0,
];

/// Default ambient temperature (°C) when neither `[interconnect] ambient_c`
/// nor `[sim] temperature_c` is set.
pub const DEFAULT_AMBIENT_C: f64 = 25.0;

/// Default supply voltage-drop warning threshold (3 % of rail).
pub const DEFAULT_DROP_WARN: f64 = 0.03;

/// Default allowable PCB trace temperature rise (K) for IPC-2221 ampacity.
pub const DEFAULT_TRACE_MAX_TEMP_RISE_C: f64 = 10.0;

/// Default PCB thickness (mm) used for via barrel length when omitted.
pub const DEFAULT_VIA_BOARD_MM: f64 = 1.6;

/// Copper foil thickness (µm) per 1 oz/ft² (per `docs/design/interconnects.md` §5a).
pub const COPPER_UM_PER_OZ: f64 = 35.0;

/// Combined natural convection and radiation heat transfer coefficient in free
/// air (W/(m²·K)) for a horizontal insulated conductor.
const FREE_AIR_H_W_M2_K: f64 = 12.0;

/// Reference temperature (°C) for `rho_20`.
const REF_TEMP_C: f64 = 20.0;

/// Hard upper bound on reported steady-state temperature (°C) during severe
/// thermal runaway so downstream diagnostics always see a finite value.
const MAX_RUNAWAY_TEMP_C: f64 = 1_000.0;

/// Convert an AWG gauge number to cross-sectional area in mm² (ASTM B258).
///
/// Uses the published ASTM B258 diameter formula:
/// `d(n) = 0.127 mm * 92^((36 - n) / 39)`, `A(n) = (pi / 4) * d(n)^2`.
#[must_use]
pub fn awg_to_mm2(awg: f64) -> f64 {
    let d_mm = 0.127 * 92.0_f64.powf((36.0 - awg) / 39.0);
    std::f64::consts::FRAC_PI_4 * d_mm * d_mm
}

/// Convert a cross-sectional area in mm² to a continuous AWG gauge number (ASTM B258).
#[must_use]
pub fn mm2_to_awg(mm2: f64) -> f64 {
    let d_mm = (4.0 * mm2 / std::f64::consts::PI).sqrt();
    36.0 - 39.0 * (d_mm / 0.127).ln() / 92.0_f64.ln()
}

/// Nearest integer AWG gauge to `mm2` (ASTM B258).
#[must_use]
pub fn nearest_awg(mm2: f64) -> i32 {
    mm2_to_awg(mm2).round() as i32
}

/// Convert PCB copper weight in oz/ft² to thickness in µm.
#[must_use]
pub fn copper_oz_to_um(oz: f64) -> f64 {
    oz * COPPER_UM_PER_OZ
}

/// Convert PCB copper thickness in µm to weight in oz/ft².
#[must_use]
pub fn copper_um_to_oz(um: f64) -> f64 {
    um / COPPER_UM_PER_OZ
}

/// Simulation model for interconnects (`[interconnect] model`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InterconnectModel {
    /// Zero-ohm ideal nets (default when no wires/traces are declared).
    #[default]
    Ideal,
    /// Series resistance at ambient temperature.
    Resistive,
    /// Series resistance with I²R self-heating temperature feedback.
    Thermal,
}

impl InterconnectModel {
    /// Canonical TOML spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ideal => "ideal",
            Self::Resistive => "resistive",
            Self::Thermal => "thermal",
        }
    }
}

/// Preferred display units (`[interconnect] units`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InterconnectUnits {
    /// Metric mm² and mm / µm (default).
    #[default]
    Metric,
    /// AWG and oz/ft² shown first.
    Awg,
}

impl InterconnectUnits {
    /// Canonical TOML spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Metric => "metric",
            Self::Awg => "awg",
        }
    }
}

/// Conductor material and its resistivity parameters at 20 °C.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConductorMaterial {
    /// Pure copper (`1.68e-8 Ω·m`, `alpha = 0.00393 /K`).
    #[default]
    Copper,
    /// Annealed copper to the IACS reference (`1.7241e-8 Ω·m`, `alpha = 0.00393 /K`).
    AnnealedCopper,
    /// Tinned copper estimate (~1.03× pure copper).
    TinnedCopper,
    /// Copper-clad aluminium estimate (~1.55× pure copper).
    Cca,
    /// Aluminium (`2.65e-8 Ω·m`, `alpha = 0.0040 /K`).
    #[serde(alias = "aluminum")]
    Aluminium,
    /// Electrodeposited PCB foil/plated copper (`1.72e-8 Ω·m`, `alpha = 0.00393 /K`).
    PcbCopper,
}

impl ConductorMaterial {
    /// Canonical TOML spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Copper => "copper",
            Self::AnnealedCopper => "annealed_copper",
            Self::TinnedCopper => "tinned_copper",
            Self::Cca => "cca",
            Self::Aluminium => "aluminium",
            Self::PcbCopper => "pcb_copper",
        }
    }

    /// Resistivity at 20 °C in Ω·m.
    #[must_use]
    pub fn rho20_ohm_m(self) -> f64 {
        match self {
            Self::Copper => 1.68e-8,
            Self::AnnealedCopper => 1.7241e-8,
            Self::TinnedCopper => 1.73e-8,
            Self::Cca => 2.60e-8,
            Self::Aluminium => 2.65e-8,
            Self::PcbCopper => 1.72e-8,
        }
    }

    /// Linear temperature coefficient of resistance at 20 °C in 1/K.
    #[must_use]
    pub fn alpha_per_k(self) -> f64 {
        match self {
            Self::Copper | Self::AnnealedCopper | Self::TinnedCopper | Self::PcbCopper => 0.00393,
            Self::Cca | Self::Aluminium => 0.0040,
        }
    }

    /// True when the material resistivity is flagged as an estimate.
    #[must_use]
    pub fn is_estimate(self) -> bool {
        matches!(self, Self::TinnedCopper | Self::Cca)
    }
}

/// IEC 60228 conductor class (stranding / flexibility).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WireClass {
    /// Class 1: solid conductor.
    #[default]
    Solid,
    /// Class 2: stranded conductor.
    Stranded,
    /// Class 5: flexible conductor.
    Flexible,
    /// Class 6: very flexible conductor.
    VeryFlexible,
}

impl WireClass {
    /// IEC 60228 numeric class code (`1`, `2`, `5`, or `6`).
    #[must_use]
    pub fn code(self) -> u8 {
        match self {
            Self::Solid => 1,
            Self::Stranded => 2,
            Self::Flexible => 5,
            Self::VeryFlexible => 6,
        }
    }

    /// Human-readable class label.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Stranded => "stranded",
            Self::Flexible => "flexible",
            Self::VeryFlexible => "very flexible",
        }
    }
}

impl<'de> Deserialize<'de> for WireClass {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ClassVisitor;

        impl Visitor<'_> for ClassVisitor {
            type Value = WireClass;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an IEC 60228 class (1, 2, 5, 6 or solid, stranded, flexible, very_flexible)")
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                match v {
                    1 => Ok(WireClass::Solid),
                    2 => Ok(WireClass::Stranded),
                    5 => Ok(WireClass::Flexible),
                    6 => Ok(WireClass::VeryFlexible),
                    _ => Err(E::custom(format!(
                        "invalid IEC 60228 class {v} (expected 1, 2, 5, or 6)"
                    ))),
                }
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                self.visit_i64(v as i64)
            }

            fn visit_str<E: de::Error>(self, s: &str) -> Result<Self::Value, E> {
                match s.to_ascii_lowercase().as_str() {
                    "solid" | "1" => Ok(WireClass::Solid),
                    "stranded" | "2" => Ok(WireClass::Stranded),
                    "flexible" | "5" => Ok(WireClass::Flexible),
                    "very_flexible" | "very-flexible" | "6" => Ok(WireClass::VeryFlexible),
                    _ => Err(E::custom(format!(
                        "invalid IEC 60228 class '{s}' (expected 1, 2, 5, 6 or solid/stranded/flexible/very_flexible)"
                    ))),
                }
            }
        }

        deserializer.deserialize_any(ClassVisitor)
    }
}

/// Wire insulation material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InsulationMaterial {
    /// PVC (typical 70 °C or 105 °C).
    #[default]
    Pvc,
    /// Silicone rubber (typical 180 °C).
    Silicone,
    /// PTFE / fluoropolymer (typical 200 °C).
    Ptfe,
    /// Polyethylene (typical 75 °C).
    Pe,
    /// Cross-linked polyethylene (typical 90 °C).
    Xlpe,
}

impl InsulationMaterial {
    /// Canonical TOML spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pvc => "pvc",
            Self::Silicone => "silicone",
            Self::Ptfe => "ptfe",
            Self::Pe => "pe",
            Self::Xlpe => "xlpe",
        }
    }

    /// Default rated temperature (°C) for this insulation material.
    #[must_use]
    pub fn default_rated_c(self) -> f64 {
        match self {
            Self::Pvc => 70.0,
            Self::Silicone => 180.0,
            Self::Ptfe => 200.0,
            Self::Pe => 75.0,
            Self::Xlpe => 90.0,
        }
    }
}

/// Wire insulation rating (`insulation = { material = "pvc", rated_c = 70, rated_v = 300 }`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireInsulation {
    /// Insulation material.
    #[serde(default)]
    pub material: InsulationMaterial,
    /// Maximum continuous temperature rating (°C).
    #[serde(default = "default_pvc_rated_c")]
    pub rated_c: f64,
    /// Optional voltage rating (V).
    #[serde(default)]
    pub rated_v: Option<f64>,
}

fn default_pvc_rated_c() -> f64 {
    InsulationMaterial::Pvc.default_rated_c()
}

impl Default for WireInsulation {
    fn default() -> Self {
        Self {
            material: InsulationMaterial::Pvc,
            rated_c: InsulationMaterial::Pvc.default_rated_c(),
            rated_v: Some(300.0),
        }
    }
}

/// PCB trace layer (`external` or `internal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TraceLayer {
    /// Outer copper layer (IPC-2221 `k = 0.048`).
    #[default]
    External,
    /// Inner copper layer (IPC-2221 `k = 0.024`).
    Internal,
}

impl TraceLayer {
    /// Canonical TOML spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::External => "external",
            Self::Internal => "internal",
        }
    }

    /// IPC-2221 curve-fit constant `k`.
    #[must_use]
    pub fn ipc2221_k(self) -> f64 {
        match self {
            Self::External => 0.048,
            Self::Internal => 0.024,
        }
    }
}

/// Via barrel attributes on a `[[trace]]` entry.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViaSpec {
    /// Number of vias in series along this trace segment.
    #[serde(default = "default_via_count")]
    pub count: u32,
    /// Finished drill diameter (mm).
    pub drill_mm: f64,
    /// Copper barrel plating thickness (µm, IPC-6012).
    pub plating_um: f64,
    /// Board thickness (mm); defaults to `1.6`.
    #[serde(default)]
    pub board_mm: Option<f64>,
}

fn default_via_count() -> u32 {
    1
}

/// Project-wide defaults for `[[wire]]` (`[interconnect.defaults.wire]`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct WireDefaults {
    /// Default cross-section (mm²); `0.33` (~22 AWG solid breadboard jumper).
    pub size_mm2: f64,
    /// Default material.
    pub material: ConductorMaterial,
    /// Default IEC 60228 conductor class.
    pub class: WireClass,
    /// Default insulation rating.
    pub insulation: WireInsulation,
    /// Default length (mm).
    pub length_mm: f64,
}

impl Default for WireDefaults {
    fn default() -> Self {
        Self {
            size_mm2: 0.33,
            material: ConductorMaterial::Copper,
            class: WireClass::Solid,
            insulation: WireInsulation::default(),
            length_mm: 100.0,
        }
    }
}

/// Project-wide defaults for `[[trace]]` (`[interconnect.defaults.trace]`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TraceDefaults {
    /// Default trace width (mm).
    pub width_mm: f64,
    /// Default copper thickness (µm; 35 µm = 1 oz/ft²).
    pub copper_um: f64,
    /// Default material (`pcb_copper`).
    pub material: ConductorMaterial,
    /// Default layer (`external`).
    pub layer: TraceLayer,
    /// Default trace length (mm).
    pub length_mm: f64,
    /// Default allowable temperature rise (K).
    pub max_temp_rise_c: f64,
}

impl Default for TraceDefaults {
    fn default() -> Self {
        Self {
            width_mm: 0.25,
            copper_um: COPPER_UM_PER_OZ,
            material: ConductorMaterial::PcbCopper,
            layer: TraceLayer::External,
            length_mm: 20.0,
            max_temp_rise_c: DEFAULT_TRACE_MAX_TEMP_RISE_C,
        }
    }
}

/// `[interconnect.defaults]`.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct InterconnectDefaults {
    /// Defaults for `[[wire]]`.
    pub wire: WireDefaults,
    /// Defaults for `[[trace]]`.
    pub trace: TraceDefaults,
}

/// `[interconnect]` settings in a circuit file.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct InterconnectSettings {
    /// Explicit model override (`ideal`, `resistive`, `thermal`). When `None`,
    /// circuits with no wires/traces are `ideal` and circuits with wires/traces
    /// default to `resistive`.
    pub model: Option<InterconnectModel>,
    /// Display units (`metric` or `awg`).
    pub units: InterconnectUnits,
    /// Ambient temperature (°C); falls back to `[sim] temperature_c` then `25 °C`.
    pub ambient_c: Option<f64>,
    /// Supply voltage-drop warning threshold as a fraction of the rail (default `0.03`).
    pub drop_warn: f64,
    /// Project defaults for wires and traces.
    pub defaults: InterconnectDefaults,
}

impl Default for InterconnectSettings {
    fn default() -> Self {
        Self {
            model: None,
            units: InterconnectUnits::Metric,
            ambient_c: None,
            drop_warn: DEFAULT_DROP_WARN,
            defaults: InterconnectDefaults::default(),
        }
    }
}

/// One physical wire segment between two pins of the same net (`[[wire]]`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireEntry {
    /// Optional human-readable wire name (e.g. `"W_VDD"`).
    #[serde(default)]
    pub name: Option<Spanned<String>>,
    /// Net this wire belongs to.
    pub net: Spanned<String>,
    /// Starting pin (`REF.PIN`).
    pub from: Spanned<String>,
    /// Ending pin (`REF.PIN`).
    pub to: Spanned<String>,
    /// Cross-sectional area in mm².
    #[serde(default)]
    pub size_mm2: Option<f64>,
    /// Alternative AWG gauge entry (ASTM B258); mutually exclusive with `size_mm2`.
    #[serde(default)]
    pub awg: Option<f64>,
    /// Conductor material.
    #[serde(default)]
    pub material: Option<ConductorMaterial>,
    /// IEC 60228 conductor class.
    #[serde(default)]
    pub class: Option<WireClass>,
    /// Insulation rating.
    #[serde(default)]
    pub insulation: Option<WireInsulation>,
    /// Physical wire length in mm.
    #[serde(default)]
    pub length_mm: Option<f64>,
    /// Optional wire colour (for BOM roll-up).
    #[serde(default)]
    pub colour: Option<String>,
    /// Optional user-supplied ampacity rating (A).
    #[serde(default)]
    pub ampacity_a: Option<f64>,
}

impl WireEntry {
    /// Effective cross-sectional area (mm²), resolving `size_mm2`, `awg`, or defaults.
    #[must_use]
    pub fn effective_size_mm2(&self, defaults: &WireDefaults) -> f64 {
        if let Some(a) = self.size_mm2 {
            a
        } else if let Some(awg) = self.awg {
            awg_to_mm2(awg)
        } else {
            defaults.size_mm2
        }
    }

    /// Display name for diagnostics and BOM (`name` if given, else `W{index + 1}`).
    #[must_use]
    pub fn display_name(&self, index: usize) -> String {
        self.name
            .as_ref()
            .map(|n| n.get_ref().clone())
            .unwrap_or_else(|| format!("W{}", index + 1))
    }
}

/// One PCB trace segment between two pins of the same net (`[[trace]]`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraceEntry {
    /// Optional human-readable trace name (e.g. `"T_VDD"`).
    #[serde(default)]
    pub name: Option<Spanned<String>>,
    /// Net this trace belongs to.
    pub net: Spanned<String>,
    /// Starting pin (`REF.PIN`).
    pub from: Spanned<String>,
    /// Ending pin (`REF.PIN`).
    pub to: Spanned<String>,
    /// Trace width in mm.
    #[serde(default)]
    pub width_mm: Option<f64>,
    /// Copper thickness in µm (35 µm = 1 oz/ft²).
    #[serde(default)]
    pub copper_um: Option<f64>,
    /// Alternative copper weight in oz/ft²; mutually exclusive with `copper_um`.
    #[serde(default)]
    pub copper_oz: Option<f64>,
    /// Conductor material (defaults to `pcb_copper`).
    #[serde(default)]
    pub material: Option<ConductorMaterial>,
    /// PCB layer (`external` or `internal`).
    #[serde(default)]
    pub layer: Option<TraceLayer>,
    /// Physical trace length in mm.
    #[serde(default)]
    pub length_mm: Option<f64>,
    /// Allowable temperature rise (K) for IPC-2221 ampacity.
    #[serde(default)]
    pub max_temp_rise_c: Option<f64>,
    /// Optional vias in series along this trace.
    #[serde(default)]
    pub vias: Option<ViaSpec>,
    /// Optional user-supplied ampacity rating (A).
    #[serde(default)]
    pub ampacity_a: Option<f64>,
}

impl TraceEntry {
    /// Effective copper thickness (µm), resolving `copper_um`, `copper_oz`, or defaults.
    #[must_use]
    pub fn effective_copper_um(&self, defaults: &TraceDefaults) -> f64 {
        if let Some(um) = self.copper_um {
            um
        } else if let Some(oz) = self.copper_oz {
            copper_oz_to_um(oz)
        } else {
            defaults.copper_um
        }
    }

    /// Display name for diagnostics (`name` if given, else `T{index + 1}`).
    #[must_use]
    pub fn display_name(&self, index: usize) -> String {
        self.name
            .as_ref()
            .map(|n| n.get_ref().clone())
            .unwrap_or_else(|| format!("T{}", index + 1))
    }
}

/// How a conductor's ampacity rating was obtained (invariant 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RatingMethod {
    /// Free-air convection + radiation thermal model to insulation `rated_c`.
    FreeAirModel,
    /// Published IPC-2221 trace curve fit `I = k * dT^0.44 * A_mil2^0.725`.
    Ipc2221Fit,
    /// User-entered ampacity override.
    UserValue,
}

impl RatingMethod {
    /// Short human-readable description for diagnostics.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::FreeAirModel => "free-air thermal model",
            Self::Ipc2221Fit => "IPC-2221 curve fit",
            Self::UserValue => "user rating",
        }
    }
}

/// Computed ampacity rating and temperature limit for a conductor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConductorRating {
    /// Maximum continuous current (A) at the configured ambient temperature.
    pub ampacity_a: f64,
    /// Method used to derive `ampacity_a`.
    pub method: RatingMethod,
    /// Maximum conductor temperature (°C) corresponding to `ampacity_a`.
    pub max_temp_c: f64,
}

/// Temperature-dependent DC resistance (Ω) of a uniform conductor.
///
/// `R(T) = rho_20 * (1 + alpha * (T - 20 °C)) * L / A`
/// where `length_mm` is in mm and `area_mm2` is in mm².
#[must_use]
pub fn resistance_at_temp(material: ConductorMaterial, length_mm: f64, area_mm2: f64, temp_c: f64) -> f64 {
    let rho_t = material.rho20_ohm_m() * (1.0 + material.alpha_per_k() * (temp_c - REF_TEMP_C));
    // L (m) / A (m^2) = (length_mm * 1e-3) / (area_mm2 * 1e-6) = (length_mm / area_mm2) * 1e3.
    (rho_t * (length_mm / area_mm2) * 1e3).max(1e-9)
}

/// Total series resistance (Ω) of `vias` at `temp_c`.
///
/// Each via barrel has cross-sectional area `pi * drill_mm * (plating_um * 1e-3)` mm²
/// and length `board_mm` (default `1.6 mm`).
#[must_use]
pub fn via_resistance_at_temp(material: ConductorMaterial, vias: &ViaSpec, temp_c: f64) -> f64 {
    if vias.count == 0 {
        return 0.0;
    }
    let area_mm2 = std::f64::consts::PI * vias.drill_mm * (vias.plating_um * 1e-3);
    let board_mm = vias.board_mm.unwrap_or(DEFAULT_VIA_BOARD_MM);
    f64::from(vias.count) * resistance_at_temp(material, board_mm, area_mm2, temp_c)
}

/// Thermal conductance to free air per metre of insulated wire (W/(m·K)).
fn wire_thermal_conductance_per_m(area_mm2: f64) -> f64 {
    let d_cond_mm = (4.0 * area_mm2 / std::f64::consts::PI).sqrt();
    let t_ins_mm = (0.25 * d_cond_mm).max(0.25);
    let d_outer_m = (d_cond_mm + 2.0 * t_ins_mm) * 1e-3;
    FREE_AIR_H_W_M2_K * std::f64::consts::PI * d_outer_m
}

/// Free-air ampacity rating of a wire at `ambient_c` up to `rated_c`.
#[must_use]
pub fn wire_ampacity_a(area_mm2: f64, material: ConductorMaterial, ambient_c: f64, rated_c: f64) -> ConductorRating {
    let dt = (rated_c - ambient_c).max(0.0);
    let g_th_per_m = wire_thermal_conductance_per_m(area_mm2);
    let r_per_m_at_max = resistance_at_temp(material, 1000.0, area_mm2, rated_c);
    let ampacity_a = if dt <= 0.0 {
        0.0
    } else {
        (g_th_per_m * dt / r_per_m_at_max).sqrt()
    };
    ConductorRating {
        ampacity_a,
        method: RatingMethod::FreeAirModel,
        max_temp_c: rated_c,
    }
}

/// Steady-state wire temperature (°C) in free air carrying `current_a`.
///
/// Solves `I^2 * R'(T) = G_th' * (T - T_amb)` in closed form, accounting for
/// the positive temperature coefficient `alpha`.
#[must_use]
pub fn steady_state_wire_temp_c(area_mm2: f64, material: ConductorMaterial, ambient_c: f64, current_a: f64) -> f64 {
    let i2 = current_a * current_a;
    if i2 == 0.0 {
        return ambient_c;
    }
    let g_th = wire_thermal_conductance_per_m(area_mm2);
    let r20_per_m = resistance_at_temp(material, 1000.0, area_mm2, REF_TEMP_C);
    let alpha = material.alpha_per_k();
    let denom = g_th - i2 * r20_per_m * alpha;
    if denom <= 0.0 {
        return MAX_RUNAWAY_TEMP_C;
    }
    let numer = i2 * r20_per_m * (1.0 + alpha * (ambient_c - REF_TEMP_C));
    (ambient_c + numer / denom).min(MAX_RUNAWAY_TEMP_C)
}

/// PCB trace ampacity rating using the published IPC-2221 curve fit:
/// `I = k * dT^0.44 * A_mil2^0.725`.
#[must_use]
pub fn trace_ampacity_ipc2221_a(
    width_mm: f64,
    copper_um: f64,
    layer: TraceLayer,
    ambient_c: f64,
    max_temp_rise_c: f64,
) -> ConductorRating {
    let area_mm2 = width_mm * (copper_um * 1e-3);
    let area_mil2 = area_mm2 / (0.0254 * 0.0254);
    let dt = max_temp_rise_c.max(0.0);
    let ampacity_a = if dt <= 0.0 {
        0.0
    } else {
        layer.ipc2221_k() * dt.powf(0.44) * area_mil2.powf(0.725)
    };
    ConductorRating {
        ampacity_a,
        method: RatingMethod::Ipc2221Fit,
        max_temp_c: ambient_c + dt,
    }
}

/// Steady-state PCB trace temperature (°C) from inverting the IPC-2221 curve fit.
#[must_use]
pub fn steady_state_trace_temp_c(
    width_mm: f64,
    copper_um: f64,
    layer: TraceLayer,
    ambient_c: f64,
    current_a: f64,
) -> f64 {
    let i_abs = current_a.abs();
    if i_abs == 0.0 {
        return ambient_c;
    }
    let area_mm2 = width_mm * (copper_um * 1e-3);
    let area_mil2 = area_mm2 / (0.0254 * 0.0254);
    let denom = layer.ipc2221_k() * area_mil2.powf(0.725);
    if denom <= 0.0 {
        return MAX_RUNAWAY_TEMP_C;
    }
    let dt = (i_abs / denom).powf(1.0 / 0.44);
    (ambient_c + dt).min(MAX_RUNAWAY_TEMP_C)
}
