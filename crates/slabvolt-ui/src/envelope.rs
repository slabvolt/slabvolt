//! Operating envelope view (#146): a sampled two-axis feasibility map
//! (shmoo plot) over the current schematic's adjustable settings.
//!
//! Sweeps a grid of two knobs (for example supply voltage and the pot, or
//! supply voltage and current limit / resistor value) in a background worker
//! using the same checks as the status strip (`supply::rating_warning`,
//! `StressMonitor`, and solver errors), colouring each cell green (OK),
//! amber (warning) or red (broken) and naming the failing schematic parts.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc;

use egui::{
    Align2, Color32, ComboBox, Context, CornerRadius, FontId, Frame, Margin, Rect, RichText, Sense, Stroke, Vec2, pos2,
    vec2,
};
use slabvolt_circuit::library::RailPart;
use slabvolt_circuit::stress::{ComponentStress, StressMonitor, StressState, fmt_si};
use slabvolt_circuit::{CircuitFile, ParamValue};
use slabvolt_core::SimTime;
use slabvolt_instruments::{MeasurementService, Probeable, PsuReadout, SamplePlan};

use crate::kind::DemoKind;
use crate::supply::{self, SupplyMode, SupplySettings, SupplyStatus};

/// Available grid resolutions (NxN).
pub(crate) const RESOLUTIONS: [usize; 5] = [5, 7, 9, 11, 13];
/// Default grid resolution (9x9 = 81 cells: crisp and fast).
pub(crate) const DEFAULT_RESOLUTION: usize = 9;
/// Short settle window for analog-only circuits (s) so RC/555/PSU currents settle.
const ANALOG_SETTLE_S: f64 = 1.0e-3;
/// Short settle window for MCU circuits (s) so DC & initial pin currents settle quickly.
const MCU_SETTLE_S: f64 = 200.0e-6;

/// Brand ink background.
const INK: Color32 = Color32::from_rgb(0x06, 0x06, 0x08);
/// Brand panel fill.
const PANEL_BG: Color32 = Color32::from_rgb(0x0f, 0x0f, 0x13);
/// Brand outer rule.
const RULE: Color32 = Color32::from_rgb(0x4e, 0x4e, 0x54);
/// Brand subtle inner rule.
const RULE_DIM: Color32 = Color32::from_rgb(0x26, 0x26, 0x2a);
/// Brand accent orange.
const ORANGE: Color32 = Color32::from_rgb(0xff, 0x5a, 0x14);
/// Cell colour: OK (green).
const CELL_OK: Color32 = Color32::from_rgb(38, 128, 74);
/// Cell colour: Warning (amber).
const CELL_WARN: Color32 = Color32::from_rgb(196, 134, 34);
/// Cell colour: Broken (red).
const CELL_BROKEN: Color32 = Color32::from_rgb(186, 52, 42);
/// Cell colour: not yet sampled.
const CELL_PENDING: Color32 = Color32::from_rgb(24, 24, 28);

/// An adjustable setting on the loaded schematic that can serve as a sweep axis.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Knob {
    /// Bench supply set voltage (`PSU.volts`, V).
    SupplyVolts,
    /// Bench supply current limit (`PSU.current_limit`, A).
    SupplyCurrentLimit,
    /// Bench supply series resistance (`PSU.series_r`, Ω).
    SupplySeriesR,
    /// Potentiometer wiper position (`RV1.position`, 0..=1).
    PotPosition,
    /// A resistor's resistance parameter (`<ref>.resistance`, Ω).
    Resistor { refdes: String },
}

impl Knob {
    /// Human-readable axis label.
    #[must_use]
    pub(crate) fn label(&self) -> String {
        match self {
            Self::SupplyVolts => "Supply Vset (V)".to_owned(),
            Self::SupplyCurrentLimit => "Supply Ilim (mA)".to_owned(),
            Self::SupplySeriesR => "Supply Rs (Ω)".to_owned(),
            Self::PotPosition => "Potentiometer RV1 (%)".to_owned(),
            Self::Resistor { refdes } => format!("Resistor {refdes} (Ω)"),
        }
    }

    /// Short label for compact readouts and delta strings.
    #[must_use]
    pub(crate) fn short_label(&self) -> String {
        match self {
            Self::SupplyVolts => "Vset".to_owned(),
            Self::SupplyCurrentLimit => "Ilim".to_owned(),
            Self::SupplySeriesR => "Rs".to_owned(),
            Self::PotPosition => "RV1".to_owned(),
            Self::Resistor { refdes } => refdes.clone(),
        }
    }

    /// Format a physical value of this knob for ticks, tooltips, and margin strings.
    #[must_use]
    pub(crate) fn format_value(&self, v: f64) -> String {
        match self {
            Self::SupplyVolts => format!("{v:.2} V"),
            Self::SupplyCurrentLimit => {
                if v >= 1.0 {
                    format!("{v:.2} A")
                } else {
                    format!("{:.1} mA", v * 1e3)
                }
            }
            Self::SupplySeriesR => format!("{v:.2} Ω"),
            Self::PotPosition => format!("{:.0}%", v.clamp(0.0, 1.0) * 100.0),
            Self::Resistor { .. } => fmt_si(v, "Ω"),
        }
    }

    /// Format a signed delta along this knob.
    #[must_use]
    pub(crate) fn format_delta(&self, dv: f64) -> String {
        let sign = if dv >= 0.0 { "+" } else { "-" };
        format!("{sign}{}", self.format_value(dv.abs()))
    }

    /// Read the current value of this knob from the live app state and circuit file.
    #[must_use]
    pub(crate) fn current_value(&self, supply: SupplySettings, pot: f64, file: &CircuitFile) -> f64 {
        match self {
            Self::SupplyVolts => supply.volts,
            Self::SupplyCurrentLimit => supply.current_limit,
            Self::SupplySeriesR => supply.series_r,
            Self::PotPosition => pot,
            Self::Resistor { refdes } => file
                .components
                .iter()
                .find(|c| c.reference() == refdes)
                .and_then(|c| match c.params.get("resistance") {
                    Some(ParamValue::Number(n)) => Some(*n),
                    _ => None,
                })
                .unwrap_or(1000.0),
        }
    }

    /// Apply this knob's value to the sweep's supply settings, pot position, and circuit file.
    pub(crate) fn apply(&self, value: f64, supply: &mut SupplySettings, pot: &mut f64, file: &mut CircuitFile) {
        match self {
            Self::SupplyVolts => {
                supply.volts = value.max(0.0);
                supply.on = true;
            }
            Self::SupplyCurrentLimit => {
                supply.current_limit = value.max(1e-4);
            }
            Self::SupplySeriesR => {
                supply.series_r = value.max(1e-3);
            }
            Self::PotPosition => {
                *pot = value.clamp(0.0, 1.0);
            }
            Self::Resistor { refdes } => {
                if let Some(c) = file.components.iter_mut().find(|c| c.reference() == refdes) {
                    c.params
                        .insert("resistance".into(), ParamValue::Number(value.max(1e-3)));
                }
            }
        }
    }
}

/// Specification of one sweep axis (knob, bounds, scale).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AxisSpec {
    pub knob: Knob,
    pub min: f64,
    pub max: f64,
    pub logarithmic: bool,
}

impl AxisSpec {
    /// Ensure `min < max` and positive bounds for logarithmic axes.
    #[must_use]
    pub(crate) fn sanitized(&self) -> Self {
        let mut lo = self.min.min(self.max);
        let mut hi = self.min.max(self.max);
        if self.logarithmic {
            lo = lo.max(1e-4);
            hi = hi.max(lo * 1.1);
        } else if (hi - lo).abs() < 1e-12 {
            hi = lo + 1.0;
        }
        Self {
            knob: self.knob.clone(),
            min: lo,
            max: hi,
            logarithmic: self.logarithmic,
        }
    }

    /// Sample `steps` values across `min..=max` (clamped to at least 2).
    #[must_use]
    pub(crate) fn sample_values(&self, steps: usize) -> Vec<f64> {
        let n = steps.max(2);
        let spec = self.sanitized();
        let denom = (n - 1) as f64;
        if spec.logarithmic {
            let log_lo = spec.min.ln();
            let log_hi = spec.max.ln();
            (0..n)
                .map(|i| {
                    if i == 0 {
                        spec.min
                    } else if i == n - 1 {
                        spec.max
                    } else {
                        (log_lo + (log_hi - log_lo) * (i as f64 / denom)).exp()
                    }
                })
                .collect()
        } else {
            (0..n)
                .map(|i| {
                    if i == 0 {
                        spec.min
                    } else if i == n - 1 {
                        spec.max
                    } else {
                        spec.min + (spec.max - spec.min) * (i as f64 / denom)
                    }
                })
                .collect()
        }
    }

    /// Map a physical value onto normalized `[0.0, 1.0]` (clamped).
    #[must_use]
    pub(crate) fn normalize(&self, value: f64) -> f64 {
        let spec = self.sanitized();
        let t = if spec.logarithmic {
            let v = value.max(spec.min);
            (v.ln() - spec.min.ln()) / (spec.max.ln() - spec.min.ln())
        } else {
            (value - spec.min) / (spec.max - spec.min)
        };
        t.clamp(0.0, 1.0)
    }
}

/// Feasibility classification of one sampled grid cell, using the same rules
/// as the status strip and component stress checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum CellStatus {
    /// All checks pass: PSU in rated range, all parts normal, solver converged.
    Ok,
    /// Warning: supply rating warning or any part in `StressState::Warning`.
    Warn,
    /// Broken: solver error or any part in `StressState::OverLimit` / `Damaged`.
    Broken,
}

impl CellStatus {
    /// Short uppercase badge label.
    #[must_use]
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::Warn => "WARN",
            Self::Broken => "BROKEN",
        }
    }
}

/// Evaluated result for one grid cell.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EnvelopeCell {
    pub x_value: f64,
    pub y_value: f64,
    pub status: CellStatus,
    /// Deduplicated reference designators of parts that warned or failed.
    pub failing_parts: Vec<String>,
    /// Human-readable check messages (same wording as status strip / stress).
    pub reasons: Vec<String>,
    pub supply_volts: Option<f64>,
    pub supply_current_a: Option<f64>,
    pub supply_mode: Option<SupplyMode>,
    pub load_current_a: Option<f64>,
}

/// Margin from the live operating point to the nearest boundary cell.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MarginInfo {
    /// Status at the current operating point's nearest sampled cell.
    pub current_status: CellStatus,
    /// Nearest edge cell's indices `(ix, iy)`, if a boundary exists in the grid.
    pub edge_cell: Option<(usize, usize)>,
    /// Status of the nearest boundary cell (`Warn`/`Broken` when currently `Ok`, or `Ok` when outside).
    pub edge_status: Option<CellStatus>,
    /// Signed delta along X from current setting to the nearest boundary cell.
    pub dx: f64,
    /// Signed delta along Y from current setting to the nearest boundary cell.
    pub dy: f64,
    /// Normalized Euclidean distance in `[0, sqrt(2)]`.
    pub normalized_distance: f64,
    /// Failing parts at the nearest boundary cell (when currently `Ok`).
    pub edge_parts: Vec<String>,
}

/// Borrowed circuit inputs shared by envelope evaluation and UI rendering.
pub(crate) struct SweepContext<'a> {
    pub kind: DemoKind,
    pub doc_rev: u64,
    pub open_serial: u64,
    pub file: &'a CircuitFile,
    pub base_dir: Option<&'a PathBuf>,
    pub supply: SupplySettings,
    pub pot: f64,
    pub rail: &'a [RailPart],
}

/// Settings requested when the user clicks a cell to jump the schematic.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct JumpTarget {
    pub x_knob: Knob,
    pub x_value: f64,
    pub y_knob: Knob,
    pub y_value: f64,
}

/// Discover all adjustable knobs on `file` and pick sensible default `(x, y)` axes.
#[must_use]
pub(crate) fn discover_knobs(
    kind: DemoKind,
    file: &CircuitFile,
    supply: SupplySettings,
    rail: &[RailPart],
) -> (Vec<AxisSpec>, usize, usize) {
    let mut axes = Vec::new();
    let has_psu = file.components.iter().any(|c| c.reference() == "PSU");

    if has_psu {
        let rail_hi = rail.iter().map(|p| p.max).fold(0.0_f64, f64::max);
        let vmax = if rail_hi > 5.0 {
            (rail_hi * 1.15).ceil().max(supply.volts + 1.0)
        } else {
            5.0_f64.max(supply.volts)
        };
        axes.push(AxisSpec {
            knob: Knob::SupplyVolts,
            min: 0.0,
            max: vmax,
            logarithmic: false,
        });
    }

    let has_pot = kind.has_pot()
        || file
            .components
            .iter()
            .any(|c| c.reference() == "RV1" && c.params.contains_key("position"));
    if has_pot {
        axes.push(AxisSpec {
            knob: Knob::PotPosition,
            min: 0.0,
            max: 1.0,
            logarithmic: false,
        });
    }

    if has_psu {
        axes.push(AxisSpec {
            knob: Knob::SupplyCurrentLimit,
            min: 0.005,
            max: 0.500_f64.max(supply.current_limit),
            logarithmic: true,
        });
        axes.push(AxisSpec {
            knob: Knob::SupplySeriesR,
            min: 0.01,
            max: 10.0_f64.max(supply.series_r),
            logarithmic: true,
        });
    }

    for comp in &file.components {
        if let Some(ParamValue::Number(r)) = comp.params.get("resistance")
            && *r > 0.0
        {
            axes.push(AxisSpec {
                knob: Knob::Resistor {
                    refdes: comp.reference().to_owned(),
                },
                min: (*r * 0.2).max(1.0),
                max: (*r * 5.0).max(10.0),
                logarithmic: true,
            });
        }
    }

    let default_x = 0;
    let default_y = if axes.len() >= 2 { 1 } else { 0 };
    (axes, default_x, default_y)
}

/// Classify a single cell using the exact same rules as the status strip and stress monitor.
#[must_use]
pub(crate) fn classify_cell(
    supply: SupplySettings,
    supply_status: &SupplyStatus,
    rail: &[RailPart],
    stress: &[ComponentStress],
    sim_error: Option<&str>,
) -> (CellStatus, Vec<String>, Vec<String>) {
    let mut status = CellStatus::Ok;
    let mut parts = BTreeSet::new();
    let mut reasons = Vec::new();

    if let Some(err) = sim_error {
        status = CellStatus::Broken;
        reasons.push(format!("Simulation error: {err}"));
    }

    for c in stress {
        match c.state {
            StressState::Normal => {}
            StressState::Warning => {
                status = status.max(CellStatus::Warn);
                parts.insert(c.refdes.clone());
                if let Some(w) = c.worst() {
                    reasons.push(format!(
                        "{}: {} {} of {} ({:.0}%)",
                        c.refdes,
                        w.quantity,
                        fmt_si(w.value, &w.unit),
                        fmt_si(w.limit, &w.unit),
                        w.ratio * 100.0
                    ));
                } else {
                    reasons.push(format!("{}: warning", c.refdes));
                }
            }
            StressState::OverLimit | StressState::Damaged => {
                status = CellStatus::Broken;
                parts.insert(c.refdes.clone());
                if let Some(w) = c.worst() {
                    reasons.push(format!(
                        "{} ({}): {} {} of {} ({:.0}%)",
                        c.refdes,
                        c.state.name(),
                        w.quantity,
                        fmt_si(w.value, &w.unit),
                        fmt_si(w.limit, &w.unit),
                        w.ratio * 100.0
                    ));
                } else {
                    reasons.push(format!("{}: {}", c.refdes, c.state.name()));
                }
            }
        }
    }

    if let Some(warn) = supply::rating_warning(supply_status, &supply, rail) {
        status = status.max(CellStatus::Warn);
        for p in rail {
            if warn.contains(&p.reference) {
                parts.insert(p.reference.clone());
            }
        }
        reasons.push(warn);
    }

    (status, parts.into_iter().collect(), reasons)
}

fn set_file_param(file: &mut CircuitFile, reference: &str, name: &str, value: ParamValue) {
    if let Some(c) = file.components.iter_mut().find(|c| c.reference() == reference) {
        c.params.insert(name.into(), value);
    }
}

/// Evaluate one grid point against the real engine.
#[must_use]
pub(crate) fn evaluate_cell(
    ctx: &SweepContext<'_>,
    src: &str,
    x_knob: &Knob,
    x_value: f64,
    y_knob: &Knob,
    y_value: f64,
) -> EnvelopeCell {
    let (kind, file, base_dir, base_supply, base_pot, rail) =
        (ctx.kind, ctx.file, ctx.base_dir, ctx.supply, ctx.pot, ctx.rail);
    let mut work = file.clone();
    let mut supply = base_supply;
    let mut pot = base_pot;
    x_knob.apply(x_value, &mut supply, &mut pot, &mut work);
    y_knob.apply(y_value, &mut supply, &mut pot, &mut work);
    supply = supply.sanitized();

    set_file_param(&mut work, "PSU", "volts", ParamValue::Number(supply.volts));
    set_file_param(&mut work, "PSU", "series_r", ParamValue::Number(supply.series_r));
    set_file_param(
        &mut work,
        "PSU",
        "current_limit",
        ParamValue::Number(supply.current_limit),
    );
    set_file_param(&mut work, "PSU", "on", ParamValue::Bool(supply.on));
    if work.components.iter().any(|c| c.reference() == "RV1") {
        set_file_param(&mut work, "RV1", "position", ParamValue::Number(pot.clamp(0.0, 1.0)));
    }

    let built = crate::session_sim::build_envelope_session(kind, &work, src, base_dir.map(PathBuf::as_path));
    let (mut session, index) = match built {
        Ok(pair) => pair,
        Err(err) => {
            let (status, failing_parts, reasons) =
                classify_cell(supply, &SupplyStatus::default(), rail, &[], Some(&err));
            return EnvelopeCell {
                x_value,
                y_value,
                status,
                failing_parts,
                reasons,
                supply_volts: None,
                supply_current_a: None,
                supply_mode: None,
                load_current_a: None,
            };
        }
    };

    let mut monitor = StressMonitor::new(&work, index);
    let mut settled = MeasurementService::new(SamplePlan::default());
    let psu = PsuReadout::watch(&mut settled, "PSU");
    let settle = if kind.has_mcu() { MCU_SETTLE_S } else { ANALOG_SETTLE_S };

    let step_res: Result<(), String> = (|| {
        let h0 = session.commit().map_err(|e| e.to_string())?;
        monitor.observe(&mut session, &h0);
        const SAMPLES: usize = 4;
        for s in 1..=SAMPLES {
            let t = settle * (s as f64 / SAMPLES as f64);
            let _ = session
                .run_until(SimTime::from_secs_f64(t))
                .map_err(|e| e.to_string())?;
            let h = session.commit().map_err(|e| e.to_string())?;
            monitor.observe(&mut session, &h);
            settled.record(&mut session).map_err(|e| e.to_string())?;
        }
        Ok(())
    })();

    let supply_status = psu.status(&mut session, supply);
    let load_current_a = crate::session_sim::load_current_probe(&work).and_then(|sig| session.sample(&sig).ok());
    let stress: Vec<ComponentStress> = monitor.components().cloned().collect();

    let (status, failing_parts, reasons) = match step_res {
        Ok(_) => classify_cell(supply, &supply_status, rail, &stress, None),
        Err(err) => classify_cell(supply, &supply_status, rail, &stress, Some(&err)),
    };

    EnvelopeCell {
        x_value,
        y_value,
        status,
        failing_parts,
        reasons,
        supply_volts: Some(supply_status.volts),
        supply_current_a: Some(supply_status.amps),
        supply_mode: Some(supply_status.mode),
        load_current_a,
    }
}

/// Compute margin from `(cur_x, cur_y)` to the nearest boundary in `cells`.
#[must_use]
pub(crate) fn compute_margin(
    x_axis: &AxisSpec,
    y_axis: &AxisSpec,
    x_values: &[f64],
    y_values: &[f64],
    cells: &[Option<EnvelopeCell>],
    cur_x: f64,
    cur_y: f64,
) -> Option<MarginInfo> {
    let nx = x_values.len();
    let ny = y_values.len();
    if nx == 0 || ny == 0 || cells.len() != nx * ny {
        return None;
    }
    let cx = x_axis.normalize(cur_x);
    let cy = y_axis.normalize(cur_y);

    // Nearest completed cell determines the current operating status.
    let mut nearest_cur: Option<(f64, CellStatus)> = None;
    for (iy, &yv) in y_values.iter().enumerate() {
        let ny_pos = y_axis.normalize(yv);
        for (ix, &xv) in x_values.iter().enumerate() {
            let Some(cell) = &cells[iy * nx + ix] else {
                continue;
            };
            let d = (x_axis.normalize(xv) - cx).hypot(ny_pos - cy);
            if nearest_cur.is_none_or(|(best, _)| d < best) {
                nearest_cur = Some((d, cell.status));
            }
        }
    }
    let (_, current_status) = nearest_cur?;

    // When currently OK, search for nearest Warn/Broken cell; otherwise search for nearest OK cell.
    let want_ok = current_status != CellStatus::Ok;
    let mut best_edge: Option<(f64, usize, usize, &EnvelopeCell)> = None;
    for (iy, &yv) in y_values.iter().enumerate() {
        let ny_pos = y_axis.normalize(yv);
        for (ix, &xv) in x_values.iter().enumerate() {
            let Some(cell) = &cells[iy * nx + ix] else {
                continue;
            };
            let is_target = if want_ok {
                cell.status == CellStatus::Ok
            } else {
                cell.status != CellStatus::Ok
            };
            if !is_target {
                continue;
            }
            let d = (x_axis.normalize(xv) - cx).hypot(ny_pos - cy);
            if best_edge.is_none_or(|(best, _, _, _)| d < best) {
                best_edge = Some((d, ix, iy, cell));
            }
        }
    }

    match best_edge {
        Some((dist, ix, iy, edge)) => Some(MarginInfo {
            current_status,
            edge_cell: Some((ix, iy)),
            edge_status: Some(edge.status),
            dx: edge.x_value - cur_x,
            dy: edge.y_value - cur_y,
            normalized_distance: dist,
            edge_parts: edge.failing_parts.clone(),
        }),
        None => Some(MarginInfo {
            current_status,
            edge_cell: None,
            edge_status: None,
            dx: 0.0,
            dy: 0.0,
            normalized_distance: 1.0,
            edge_parts: Vec::new(),
        }),
    }
}

/// Cell fill colour: green for OK, amber for warning, red for broken.
#[must_use]
pub(crate) fn status_color(status: CellStatus) -> Color32 {
    match status {
        CellStatus::Ok => CELL_OK,
        CellStatus::Warn => CELL_WARN,
        CellStatus::Broken => CELL_BROKEN,
    }
}

/// Format a cell's hover tooltip with readings, status, and failing parts.
#[must_use]
pub(crate) fn cell_tooltip(x_knob: &Knob, y_knob: &Knob, cell: &EnvelopeCell) -> String {
    let mut s = format!(
        "{}: {}  |  {}: {}
Status: {}",
        x_knob.short_label(),
        x_knob.format_value(cell.x_value),
        y_knob.short_label(),
        y_knob.format_value(cell.y_value),
        cell.status.label(),
    );
    if !cell.failing_parts.is_empty() {
        s.push_str(&format!(
            "
Parts: {}",
            cell.failing_parts.join(", ")
        ));
    }
    for reason in &cell.reasons {
        s.push_str(&format!(
            "
- {reason}"
        ));
    }
    match (cell.supply_volts, cell.supply_current_a, cell.supply_mode) {
        (Some(v), Some(i), Some(m)) => {
            s.push_str(&format!(
                "
PSU out: {:.2} V, {} ({})",
                v,
                fmt_si(i, "A"),
                supply::mode_label(m)
            ));
        }
        _ => {
            s.push_str(
                "
PSU out: not modelled",
            );
        }
    }
    match cell.load_current_a {
        Some(i) => s.push_str(&format!(
            "
Load current: {}",
            fmt_si(i, "A")
        )),
        None => s.push_str(
            "
Load current: not modelled",
        ),
    }
    s.push_str(
        "
Click cell to jump settings",
    );
    s
}

/// A background sweep job sent to the worker thread.
#[derive(Clone)]
struct SweepJob {
    generation: u64,
    kind: DemoKind,
    file: CircuitFile,
    src: String,
    base_dir: Option<PathBuf>,
    base_supply: SupplySettings,
    base_pot: f64,
    rail: Vec<RailPart>,
    x_knob: Knob,
    y_knob: Knob,
    x_values: Vec<f64>,
    y_values: Vec<f64>,
}

/// Messages streamed back from the background worker.
enum SweepUpdate {
    Cell {
        generation: u64,
        ix: usize,
        iy: usize,
        cell: EnvelopeCell,
    },
    Done {
        generation: u64,
    },
}

#[cfg(not(target_arch = "wasm32"))]
enum WorkerCmd {
    Start(Box<SweepJob>),
    Shutdown,
}

/// Owns the operating envelope window state and background sweep worker.
pub(crate) struct EnvelopeState {
    pub open: bool,
    /// Circuit identity key `(kind, doc_revision, open_serial)` last synced.
    circuit_key: Option<(DemoKind, u64, u64)>,
    /// Document revision created by clicking a resistor cell in this view (do not reset/resweep).
    skip_doc_rev: Option<u64>,
    available: Vec<AxisSpec>,
    x_idx: usize,
    y_idx: usize,
    x_axis: Option<AxisSpec>,
    y_axis: Option<AxisSpec>,
    resolution: usize,
    x_values: Vec<f64>,
    y_values: Vec<f64>,
    cells: Vec<Option<EnvelopeCell>>,
    completed: usize,
    sweeping: bool,
    generation: u64,
    active_gen: Arc<AtomicU64>,
    #[cfg(not(target_arch = "wasm32"))]
    tx: Option<mpsc::Sender<WorkerCmd>>,
    #[cfg(not(target_arch = "wasm32"))]
    rx: Option<mpsc::Receiver<SweepUpdate>>,
    #[cfg(target_arch = "wasm32")]
    pending_job: Option<(SweepJob, usize)>,
}

impl Default for EnvelopeState {
    fn default() -> Self {
        Self::new()
    }
}

impl EnvelopeState {
    /// Create a closed envelope state (the background thread starts lazily on first sweep).
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            open: false,
            circuit_key: None,
            skip_doc_rev: None,
            available: Vec::new(),
            x_idx: 0,
            y_idx: 0,
            x_axis: None,
            y_axis: None,
            resolution: DEFAULT_RESOLUTION,
            x_values: Vec::new(),
            y_values: Vec::new(),
            cells: Vec::new(),
            completed: 0,
            sweeping: false,
            generation: 0,
            active_gen: Arc::new(AtomicU64::new(0)),
            #[cfg(not(target_arch = "wasm32"))]
            tx: None,
            #[cfg(not(target_arch = "wasm32"))]
            rx: None,
            #[cfg(target_arch = "wasm32")]
            pending_job: None,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn ensure_worker(&mut self) {
        if self.tx.is_some() {
            return;
        }
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
        let (upd_tx, upd_rx) = mpsc::channel::<SweepUpdate>();
        let active_gen = Arc::clone(&self.active_gen);
        std::thread::Builder::new()
            .name("slabvolt-envelope".into())
            .spawn(move || {
                while let Ok(cmd) = cmd_rx.recv() {
                    let WorkerCmd::Start(job) = cmd else {
                        break;
                    };
                    'sweep: for (iy, &yv) in job.y_values.iter().enumerate() {
                        for (ix, &xv) in job.x_values.iter().enumerate() {
                            if active_gen.load(Ordering::Relaxed) != job.generation {
                                break 'sweep;
                            }
                            let sctx = SweepContext {
                                kind: job.kind,
                                doc_rev: 0,
                                open_serial: 0,
                                file: &job.file,
                                base_dir: job.base_dir.as_ref(),
                                supply: job.base_supply,
                                pot: job.base_pot,
                                rail: &job.rail,
                            };
                            let cell = evaluate_cell(&sctx, &job.src, &job.x_knob, xv, &job.y_knob, yv);
                            if active_gen.load(Ordering::Relaxed) != job.generation {
                                break 'sweep;
                            }
                            if upd_tx
                                .send(SweepUpdate::Cell {
                                    generation: job.generation,
                                    ix,
                                    iy,
                                    cell,
                                })
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                    if active_gen.load(Ordering::Relaxed) == job.generation {
                        let _ = upd_tx.send(SweepUpdate::Done {
                            generation: job.generation,
                        });
                    }
                }
            })
            .ok();
        self.tx = Some(cmd_tx);
        self.rx = Some(upd_rx);
    }

    /// Cancel any in-flight background sweep.
    pub(crate) fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.active_gen.store(self.generation, Ordering::Relaxed);
        self.sweeping = false;
        #[cfg(target_arch = "wasm32")]
        {
            self.pending_job = None;
        }
    }

    /// Record a `doc.revision` produced by jumping a swept resistor knob so
    /// the next frame keeps the current axes and sampled grid intact.
    pub(crate) fn note_jump_doc_rev(&mut self, rev: u64) {
        self.skip_doc_rev = Some(rev);
    }

    /// Start a fresh background sweep for the current axes and resolution.
    pub(crate) fn start_sweep(&mut self, sctx: &SweepContext<'_>) {
        let (kind, file, base_dir, supply, pot, rail) =
            (sctx.kind, sctx.file, sctx.base_dir, sctx.supply, sctx.pot, sctx.rail);
        let (Some(x_axis), Some(y_axis)) = (self.x_axis.clone(), self.y_axis.clone()) else {
            return;
        };
        let x_values = x_axis.sample_values(self.resolution);
        let y_values = y_axis.sample_values(self.resolution);
        let total = x_values.len() * y_values.len();
        self.x_values = x_values.clone();
        self.y_values = y_values.clone();
        self.cells = vec![None; total];
        self.completed = 0;
        self.sweeping = true;
        self.generation = self.generation.wrapping_add(1);
        self.active_gen.store(self.generation, Ordering::Relaxed);

        let src = slabvolt_circuit::save(file);
        let job = SweepJob {
            generation: self.generation,
            kind,
            file: file.clone(),
            src,
            base_dir: base_dir.cloned(),
            base_supply: supply,
            base_pot: pot,
            rail: rail.to_vec(),
            x_knob: x_axis.knob,
            y_knob: y_axis.knob,
            x_values,
            y_values,
        };

        #[cfg(not(target_arch = "wasm32"))]
        {
            self.ensure_worker();
            if let Some(tx) = &self.tx {
                let _ = tx.send(WorkerCmd::Start(Box::new(job)));
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.pending_job = Some((job, 0));
        }
    }

    /// Drain any completed cells from the background worker.
    pub(crate) fn poll(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(rx) = &self.rx {
            while let Ok(upd) = rx.try_recv() {
                match upd {
                    SweepUpdate::Cell {
                        generation,
                        ix,
                        iy,
                        cell,
                    } if generation == self.generation => {
                        let nx = self.x_values.len();
                        let idx = iy * nx + ix;
                        if idx < self.cells.len() {
                            if self.cells[idx].is_none() {
                                self.completed += 1;
                            }
                            self.cells[idx] = Some(cell);
                        }
                    }
                    SweepUpdate::Done { generation } if generation == self.generation => {
                        self.sweeping = false;
                    }
                    _ => {}
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        if let Some((job, next_idx)) = &mut self.pending_job {
            let nx = job.x_values.len();
            let total = nx * job.y_values.len();
            if *next_idx < total {
                let ix = *next_idx % nx;
                let iy = *next_idx / nx;
                let sctx = SweepContext {
                    kind: job.kind,
                    doc_rev: 0,
                    open_serial: 0,
                    file: &job.file,
                    base_dir: job.base_dir.as_ref(),
                    supply: job.base_supply,
                    pot: job.base_pot,
                    rail: &job.rail,
                };
                let cell = evaluate_cell(
                    &sctx,
                    &job.src,
                    &job.x_knob,
                    job.x_values[ix],
                    &job.y_knob,
                    job.y_values[iy],
                );
                if self.cells[*next_idx].is_none() {
                    self.completed += 1;
                }
                self.cells[*next_idx] = Some(cell);
                *next_idx += 1;
            }
            if *next_idx >= total {
                self.sweeping = false;
                self.pending_job = None;
            }
        }
    }

    /// Synchronize available knobs when the open circuit or document revision changes.
    fn sync_circuit(&mut self, sctx: &SweepContext<'_>) {
        let key = (sctx.kind, sctx.doc_rev, sctx.open_serial);
        if self.circuit_key == Some(key) {
            return;
        }
        let same_circuit = self
            .circuit_key
            .is_some_and(|(k, _, s)| k == sctx.kind && s == sctx.open_serial);
        self.circuit_key = Some(key);
        if same_circuit && self.skip_doc_rev == Some(sctx.doc_rev) {
            self.skip_doc_rev = None;
            return;
        }
        self.skip_doc_rev = None;

        let prev_x = same_circuit.then(|| self.x_axis.clone()).flatten();
        let prev_y = same_circuit.then(|| self.y_axis.clone()).flatten();
        let (axes, dx, dy) = discover_knobs(sctx.kind, sctx.file, sctx.supply, sctx.rail);
        self.available = axes;

        if let (Some(px), Some(py)) = (prev_x, prev_y)
            && let (Some(nx), Some(ny)) = (
                self.available.iter().position(|a| a.knob == px.knob),
                self.available.iter().position(|a| a.knob == py.knob),
            )
            && nx != ny
        {
            self.x_idx = nx;
            self.y_idx = ny;
            self.x_axis = Some(px);
            self.y_axis = Some(py);
        } else {
            self.x_idx = dx;
            self.y_idx = dy;
            self.x_axis = self.available.get(dx).cloned();
            self.y_axis = self.available.get(dy).cloned();
        }

        if self.available.len() >= 2 {
            self.start_sweep(sctx);
        } else {
            self.cancel();
            self.cells.clear();
            self.completed = 0;
        }
    }

    /// Render the non-modal Operating Envelope window. Returns `Some(JumpTarget)`
    /// when the user clicks a grid cell to jump the live settings.
    pub(crate) fn show(&mut self, ctx: &Context, sctx: &SweepContext<'_>) -> Option<JumpTarget> {
        if !self.open {
            return None;
        }
        let (file, supply, pot) = (sctx.file, sctx.supply, sctx.pot);
        self.sync_circuit(sctx);
        self.poll();

        if self.sweeping {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        } else {
            // Gentle repaint for the live animated operating-point reticle.
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }

        let mut open = self.open;
        let mut jump: Option<JumpTarget> = None;
        let mut need_resweep = false;

        let frame = Frame::new()
            .fill(INK)
            .stroke(Stroke::new(1.0, RULE))
            .corner_radius(CornerRadius::same(2))
            .inner_margin(Margin::same(12));

        egui::Window::new(
            RichText::new("OPERATING ENVELOPE")
                .monospace()
                .strong()
                .color(Color32::WHITE),
        )
        .id(egui::Id::NULL.with("slabvolt-operating-envelope"))
        .open(&mut open)
        .resizable(true)
        .default_size(vec2(560.0, 560.0))
        .min_size(vec2(440.0, 440.0))
        .frame(frame)
        .show(ctx, |ui| {
            if self.available.len() < 2 {
                ui.colored_label(
                    Color32::from_rgb(180, 180, 186),
                    "This circuit needs at least two adjustable settings (for example a PSU and a pot or resistor) to sample an operating envelope.",
                );
                return;
            }

            // Controls bar: X axis, Y axis, resolution, Swap, Resweep.
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("X:").monospace().color(Color32::WHITE));
                let cur_x_label = self
                    .x_axis
                    .as_ref()
                    .map_or_else(|| "—".to_owned(), |a| a.knob.label());
                ComboBox::from_id_salt("env-x-axis")
                    .selected_text(RichText::new(cur_x_label).monospace())
                    .width(170.0)
                    .show_ui(ui, |ui| {
                        for (i, spec) in self.available.iter().enumerate() {
                            if ui
                                .selectable_label(self.x_idx == i, RichText::new(spec.knob.label()).monospace())
                                .clicked()
                            {
                                if i == self.y_idx {
                                    self.y_idx = self.x_idx;
                                    self.y_axis = self.available.get(self.y_idx).cloned();
                                }
                                self.x_idx = i;
                                self.x_axis = Some(spec.clone());
                                need_resweep = true;
                            }
                        }
                    });

                if let Some(ax) = &mut self.x_axis {
                    let r1 = ui.add(
                        egui::DragValue::new(&mut ax.min)
                            .speed(0.05)
                            .prefix("min ")
                            .max_decimals(3),
                    );
                    let r2 = ui.add(
                        egui::DragValue::new(&mut ax.max)
                            .speed(0.05)
                            .prefix("max ")
                            .max_decimals(3),
                    );
                    if r1.lost_focus() || r2.lost_focus() || r1.drag_stopped() || r2.drag_stopped() {
                        need_resweep = true;
                    }
                }
            });

            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Y:").monospace().color(Color32::WHITE));
                let cur_y_label = self
                    .y_axis
                    .as_ref()
                    .map_or_else(|| "—".to_owned(), |a| a.knob.label());
                ComboBox::from_id_salt("env-y-axis")
                    .selected_text(RichText::new(cur_y_label).monospace())
                    .width(170.0)
                    .show_ui(ui, |ui| {
                        for (i, spec) in self.available.iter().enumerate() {
                            if ui
                                .selectable_label(self.y_idx == i, RichText::new(spec.knob.label()).monospace())
                                .clicked()
                            {
                                if i == self.x_idx {
                                    self.x_idx = self.y_idx;
                                    self.x_axis = self.available.get(self.x_idx).cloned();
                                }
                                self.y_idx = i;
                                self.y_axis = Some(spec.clone());
                                need_resweep = true;
                            }
                        }
                    });

                if let Some(ay) = &mut self.y_axis {
                    let r1 = ui.add(
                        egui::DragValue::new(&mut ay.min)
                            .speed(0.05)
                            .prefix("min ")
                            .max_decimals(3),
                    );
                    let r2 = ui.add(
                        egui::DragValue::new(&mut ay.max)
                            .speed(0.05)
                            .prefix("max ")
                            .max_decimals(3),
                    );
                    if r1.lost_focus() || r2.lost_focus() || r1.drag_stopped() || r2.drag_stopped() {
                        need_resweep = true;
                    }
                }
            });

            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("GRID:").monospace().weak());
                ComboBox::from_id_salt("env-grid-res")
                    .selected_text(RichText::new(format!("{}×{}", self.resolution, self.resolution)).monospace())
                    .width(72.0)
                    .show_ui(ui, |ui| {
                        for r in RESOLUTIONS {
                            if ui
                                .selectable_label(self.resolution == r, RichText::new(format!("{r}×{r}")).monospace())
                                .clicked()
                            {
                                self.resolution = r;
                                need_resweep = true;
                            }
                        }
                    });

                if ui.button(RichText::new("Swap X/Y").monospace()).clicked() {
                    std::mem::swap(&mut self.x_idx, &mut self.y_idx);
                    std::mem::swap(&mut self.x_axis, &mut self.y_axis);
                    need_resweep = true;
                }
                if ui.button(RichText::new("Resweep").monospace()).clicked() {
                    need_resweep = true;
                }

                let total = self.cells.len();
                let (mut ok_n, mut warn_n, mut broken_n) = (0usize, 0usize, 0usize);
                for c in self.cells.iter().flatten() {
                    match c.status {
                        CellStatus::Ok => ok_n += 1,
                        CellStatus::Warn => warn_n += 1,
                        CellStatus::Broken => broken_n += 1,
                    }
                }
                let summary = if self.sweeping {
                    format!("Sweeping {}/{total}…", self.completed)
                } else {
                    format!("{}/{total} · {ok_n} OK · {warn_n} WARN · {broken_n} BROKEN", self.completed)
                };
                ui.label(RichText::new(summary).monospace().small().color(Color32::from_rgb(190, 190, 198)));
            });

            // Thin crisp progress bar while sweeping.
            if self.sweeping && !self.cells.is_empty() {
                let frac = (self.completed as f32 / self.cells.len() as f32).clamp(0.0, 1.0);
                let (bar_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(bar_rect, CornerRadius::ZERO, RULE_DIM);
                let fill = Rect::from_min_size(bar_rect.min, vec2(bar_rect.width() * frac, bar_rect.height()));
                p.rect_filled(fill, CornerRadius::ZERO, ORANGE);
            }

            let (Some(x_axis), Some(y_axis)) = (&self.x_axis, &self.y_axis) else {
                return;
            };
            let cur_x = x_axis.knob.current_value(supply, pot, file);
            let cur_y = y_axis.knob.current_value(supply, pot, file);
            let margin = compute_margin(
                x_axis,
                y_axis,
                &self.x_values,
                &self.y_values,
                &self.cells,
                cur_x,
                cur_y,
            );

            // Margin readout bar.
            ui.add_space(4.0);
            Frame::new()
                .fill(PANEL_BG)
                .stroke(Stroke::new(1.0, RULE_DIM))
                .corner_radius(CornerRadius::ZERO)
                .inner_margin(Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "LIVE: {} {} · {} {}",
                                x_axis.knob.short_label(),
                                x_axis.knob.format_value(cur_x),
                                y_axis.knob.short_label(),
                                y_axis.knob.format_value(cur_y),
                            ))
                            .monospace()
                            .small()
                            .color(Color32::WHITE),
                        );
                        ui.separator();
                        let (margin_text, margin_col) = match &margin {
                            None => ("Sampling…".to_owned(), Color32::from_rgb(160, 160, 168)),
                            Some(m) if m.current_status == CellStatus::Ok => match m.edge_status {
                                Some(st) => {
                                    let parts = if m.edge_parts.is_empty() {
                                        String::new()
                                    } else {
                                        format!(" [{}]", m.edge_parts.join(", "))
                                    };
                                    (
                                        format!(
                                            "Margin to {}{}: Δ{} {}, Δ{} {} ({:.0}%)",
                                            st.label(),
                                            parts,
                                            x_axis.knob.short_label(),
                                            x_axis.knob.format_delta(m.dx),
                                            y_axis.knob.short_label(),
                                            y_axis.knob.format_delta(m.dy),
                                            m.normalized_distance * 100.0,
                                        ),
                                        CELL_OK,
                                    )
                                }
                                None => (
                                    "All sampled cells OK (margin > sampled range)".to_owned(),
                                    CELL_OK,
                                ),
                            },
                            Some(m) => match m.edge_status {
                                Some(CellStatus::Ok) => (
                                    format!(
                                        "Outside OK ({}) · nearest OK: Δ{} {}, Δ{} {}",
                                        m.current_status.label(),
                                        x_axis.knob.short_label(),
                                        x_axis.knob.format_delta(m.dx),
                                        y_axis.knob.short_label(),
                                        y_axis.knob.format_delta(m.dy),
                                    ),
                                    status_color(m.current_status),
                                ),
                                _ => (
                                    format!("Outside OK ({}) · no OK cell in sampled range", m.current_status.label()),
                                    status_color(m.current_status),
                                ),
                            },
                        };
                        ui.label(RichText::new(margin_text).monospace().small().color(margin_col));
                    });
                });

            ui.add_space(6.0);

            // 2D Shmoo heatmap plot area.
            let plot_h = (ui.available_height() - 34.0).max(240.0);
            let outer_size = vec2(ui.available_width(), plot_h);
            let (outer_rect, response) = ui.allocate_exact_size(outer_size, Sense::click_and_drag());
            let painter = ui.painter_at(outer_rect);

            // Crisp frame + 2px white corner brackets.
            painter.rect_filled(outer_rect, CornerRadius::ZERO, PANEL_BG);
            painter.rect_stroke(outer_rect, CornerRadius::ZERO, Stroke::new(1.0, RULE), egui::StrokeKind::Inside);
            crate::kit::brackets(&painter, outer_rect, Stroke::new(2.0, Color32::WHITE), 8.0);

            let left_pad = 68.0;
            let right_pad = 14.0;
            let top_pad = 12.0;
            let bottom_pad = 40.0;
            let grid_rect = Rect::from_min_max(
                pos2(outer_rect.left() + left_pad, outer_rect.top() + top_pad),
                pos2(outer_rect.right() - right_pad, outer_rect.bottom() - bottom_pad),
            );

            let nx = self.x_values.len();
            let ny = self.y_values.len();
            if nx >= 2 && ny >= 2 && grid_rect.width() > 20.0 && grid_rect.height() > 20.0 {
                let cw = grid_rect.width() / nx as f32;
                let ch = grid_rect.height() / ny as f32;
                let hover_pos = response.hover_pos();
                let mut hovered_cell: Option<(usize, usize, &EnvelopeCell)> = None;

                for iy in 0..ny {
                    // Y increases upward (iy = 0 at bottom, iy = ny - 1 at top).
                    let y_top = grid_rect.bottom() - (iy + 1) as f32 * ch;
                    for ix in 0..nx {
                        let x_left = grid_rect.left() + ix as f32 * cw;
                        let cell_rect = Rect::from_min_size(pos2(x_left, y_top), vec2(cw, ch));
                        let cell_opt = &self.cells[iy * nx + ix];
                        let fill = match cell_opt {
                            Some(c) => status_color(c.status),
                            None => CELL_PENDING,
                        };
                        painter.rect_filled(cell_rect, CornerRadius::ZERO, fill);
                        painter.rect_stroke(
                            cell_rect,
                            CornerRadius::ZERO,
                            Stroke::new(1.0, INK),
                            egui::StrokeKind::Inside,
                        );

                        if hover_pos.is_some_and(|p| cell_rect.contains(p)) {
                            painter.rect_stroke(
                                cell_rect.shrink(1.0),
                                CornerRadius::ZERO,
                                Stroke::new(2.0, Color32::WHITE),
                                egui::StrokeKind::Inside,
                            );
                            if let Some(c) = cell_opt {
                                hovered_cell = Some((ix, iy, c));
                            }
                            if response.clicked() {
                                jump = Some(JumpTarget {
                                    x_knob: x_axis.knob.clone(),
                                    x_value: self.x_values[ix],
                                    y_knob: y_axis.knob.clone(),
                                    y_value: self.y_values[iy],
                                });
                            }
                        }
                    }
                }

                // Draw axis ticks (min, mid, max).
                let tick_font = FontId::monospace(10.0);
                let tick_col = Color32::from_rgb(190, 190, 198);
                for &idx in &[0, nx / 2, nx - 1] {
                    let tx = grid_rect.left() + (idx as f32 + 0.5) * cw;
                    painter.text(
                        pos2(tx, grid_rect.bottom() + 4.0),
                        Align2::CENTER_TOP,
                        x_axis.knob.format_value(self.x_values[idx]),
                        tick_font.clone(),
                        tick_col,
                    );
                }
                painter.text(
                    pos2(grid_rect.center().x, outer_rect.bottom() - 12.0),
                    Align2::CENTER_CENTER,
                    x_axis.knob.label(),
                    FontId::monospace(10.5),
                    Color32::WHITE,
                );

                for &idx in &[0, ny / 2, ny - 1] {
                    let ty = grid_rect.bottom() - (idx as f32 + 0.5) * ch;
                    painter.text(
                        pos2(grid_rect.left() - 6.0, ty),
                        Align2::RIGHT_CENTER,
                        y_axis.knob.format_value(self.y_values[idx]),
                        tick_font.clone(),
                        tick_col,
                    );
                }

                // Map live operating point into grid_rect.
                let live_px = grid_rect.left() + (x_axis.normalize(cur_x) as f32) * grid_rect.width();
                let live_py = grid_rect.bottom() - (y_axis.normalize(cur_y) as f32) * grid_rect.height();
                let live_pos = pos2(live_px, live_py);

                // Thin line to nearest boundary cell if one exists.
                if let Some(m) = &margin
                    && let Some((eix, eiy)) = m.edge_cell
                {
                    let ex = grid_rect.left() + (eix as f32 + 0.5) * cw;
                    let ey = grid_rect.bottom() - (eiy as f32 + 0.5) * ch;
                    painter.line_segment([live_pos, pos2(ex, ey)], Stroke::new(1.0, Color32::WHITE));
                }

                // Live animated reticle (crisp brand strokes, no glow or blur).
                let t = ui.input(|i| i.time);
                let pulse = (0.5 + 0.5 * (t * 4.0).sin()) as f32;
                let outer_half = 6.0 + 3.0 * pulse;
                let crosshair = 10.0;
                painter.line_segment(
                    [live_pos - Vec2::new(crosshair, 0.0), live_pos + Vec2::new(crosshair, 0.0)],
                    Stroke::new(1.5, INK),
                );
                painter.line_segment(
                    [live_pos - Vec2::new(0.0, crosshair), live_pos + Vec2::new(0.0, crosshair)],
                    Stroke::new(1.5, INK),
                );
                painter.rect_stroke(
                    Rect::from_center_size(live_pos, Vec2::splat(outer_half * 2.0)),
                    CornerRadius::ZERO,
                    Stroke::new(1.5, Color32::WHITE),
                    egui::StrokeKind::Outside,
                );
                painter.rect_filled(
                    Rect::from_center_size(live_pos, Vec2::splat(6.0)),
                    CornerRadius::ZERO,
                    ORANGE,
                );
                painter.rect_stroke(
                    Rect::from_center_size(live_pos, Vec2::splat(6.0)),
                    CornerRadius::ZERO,
                    Stroke::new(1.0, INK),
                    egui::StrokeKind::Outside,
                );

                // Hover tooltip with full readings.
                if let Some((_, _, cell)) = hovered_cell {
                    let tip = cell_tooltip(&x_axis.knob, &y_axis.knob, cell);
                    response.on_hover_text(RichText::new(tip).monospace().small());
                }
            }

            // Legend footer.
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                for (col, label) in [
                    (CELL_OK, "OK"),
                    (CELL_WARN, "WARN"),
                    (CELL_BROKEN, "BROKEN"),
                    (ORANGE, "LIVE POINT"),
                ] {
                    let (swatch, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                    ui.painter().rect_filled(swatch, CornerRadius::ZERO, col);
                    ui.label(RichText::new(label).monospace().small().color(Color32::from_rgb(200, 200, 208)));
                    ui.add_space(8.0);
                }
                ui.label(
                    RichText::new("Hover cell for readings · Click to jump")
                        .monospace()
                        .small()
                        .weak(),
                );
            });
        });

        self.open = open;
        if !self.open {
            self.cancel();
        } else if need_resweep {
            self.start_sweep(sctx);
        }
        jump
    }
}

impl Drop for EnvelopeState {
    fn drop(&mut self) {
        self.cancel();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(WorkerCmd::Shutdown);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slabvolt_circuit::stress::{StressCheck, StressState};

    fn rail_part(reference: &str, part: &str, min: f64, max: f64) -> RailPart {
        RailPart {
            reference: reference.into(),
            part: part.into(),
            min,
            max,
        }
    }

    #[test]
    fn sample_values_linear_and_logarithmic() {
        let lin = AxisSpec {
            knob: Knob::SupplyVolts,
            min: 0.0,
            max: 4.0,
            logarithmic: false,
        };
        assert_eq!(lin.sample_values(5), vec![0.0, 1.0, 2.0, 3.0, 4.0]);

        let log = AxisSpec {
            knob: Knob::SupplyCurrentLimit,
            min: 0.01,
            max: 1.0,
            logarithmic: true,
        };
        let vals = log.sample_values(3);
        assert_eq!(vals.len(), 3);
        assert!((vals[0] - 0.01).abs() < 1e-9);
        assert!((vals[1] - 0.1).abs() < 1e-9);
        assert!((vals[2] - 1.0).abs() < 1e-9);
    }

    #[test]
    fn discover_knobs_picks_vset_and_pot_when_pot_present() {
        let file = crate::session_sim::parsed(DemoKind::Ne555Pwm).expect("parse ne555 pwm");
        let supply = crate::session_sim::file_supply(DemoKind::Ne555Pwm);
        let rail = crate::session_sim::rail_parts(DemoKind::Ne555Pwm);
        let (knobs, ix, iy) = discover_knobs(DemoKind::Ne555Pwm, file, supply, &rail);
        assert_eq!(knobs[ix].knob, Knob::SupplyVolts);
        assert_eq!(knobs[iy].knob, Knob::PotPosition);
        assert!(knobs[ix].max >= 16.0, "555 supply range should cover 16 V");
    }

    #[test]
    fn discover_knobs_picks_vset_and_ilim_when_no_pot() {
        let file = crate::session_sim::parsed(DemoKind::Blink).expect("parse blink");
        let supply = crate::session_sim::file_supply(DemoKind::Blink);
        let rail = crate::session_sim::rail_parts(DemoKind::Blink);
        let (knobs, ix, iy) = discover_knobs(DemoKind::Blink, file, supply, &rail);
        assert_eq!(knobs[ix].knob, Knob::SupplyVolts);
        assert_eq!(knobs[iy].knob, Knob::SupplyCurrentLimit);
        assert!(knobs.iter().any(|k| matches!(k.knob, Knob::Resistor { .. })));
    }

    #[test]
    fn classify_cell_matches_status_strip_and_stress_rules() {
        let rail = [rail_part("U1", "espressif.esp32-c3", 3.0, 3.6)];
        let ok_status = SupplyStatus {
            volts: 3.3,
            amps: 0.03,
            amps_avg: Some(0.03),
            mode: SupplyMode::Cv,
            outside_rated: false,
        };
        let s_ok = SupplySettings {
            volts: 3.3,
            ..SupplySettings::default()
        };
        let (st, parts, reasons) = classify_cell(s_ok, &ok_status, &rail, &[], None);
        assert_eq!(st, CellStatus::Ok);
        assert!(parts.is_empty());
        assert!(reasons.is_empty());

        // Under-voltage triggers rating_warning -> Warn naming U1.
        let s_low = SupplySettings {
            volts: 2.0,
            ..SupplySettings::default()
        };
        let (st, parts, reasons) = classify_cell(s_low, &ok_status, &rail, &[], None);
        assert_eq!(st, CellStatus::Warn);
        assert!(parts.iter().any(|p| p == "U1"), "parts: {parts:?}");
        assert!(!reasons.is_empty());

        // OverLimit stress -> Broken naming the stressed part.
        let stressed = vec![ComponentStress {
            refdes: "U1".into(),
            state: StressState::OverLimit,
            checks: vec![StressCheck {
                quantity: "supply voltage".into(),
                pin: Some("VDD".into()),
                value: 5.0,
                limit: 3.6,
                unit: "V".into(),
                ratio: 5.0 / 3.6,
                source: "datasheet".into(),
                assumed: false,
            }],
            over_limit_s: 0.0,
            health: None,
        }];
        let s_hi = SupplySettings {
            volts: 5.0,
            ..SupplySettings::default()
        };
        let (st, parts, reasons) = classify_cell(s_hi, &ok_status, &rail, &stressed, None);
        assert_eq!(st, CellStatus::Broken);
        assert!(parts.iter().any(|p| p == "U1"));
        assert!(reasons.iter().any(|r| r.contains("U1")));

        // Solver error -> Broken.
        let (st, _, reasons) = classify_cell(s_ok, &ok_status, &rail, &[], Some("singular matrix"));
        assert_eq!(st, CellStatus::Broken);
        assert!(reasons.iter().any(|r| r.contains("singular matrix")));
    }

    #[test]
    fn evaluate_cell_ne555_ok_warn_and_broken() {
        let kind = DemoKind::Ne555Astable;
        let file = crate::session_sim::parsed(kind).expect("parse");
        let src = crate::session_sim::demo_file(kind).text;
        let supply = crate::session_sim::file_supply(kind);
        let rail = crate::session_sim::rail_parts(kind);

        let sctx = SweepContext {
            kind,
            doc_rev: 0,
            open_serial: 0,
            file,
            base_dir: None,
            supply,
            pot: 0.5,
            rail: &rail,
        };

        // 9 V, 200 mA limit: inside NE555 4.5..16 V -> OK.
        let ok = evaluate_cell(&sctx, src, &Knob::SupplyVolts, 9.0, &Knob::SupplyCurrentLimit, 0.2);
        assert_eq!(ok.status, CellStatus::Ok, "9 V should be OK: {ok:?}");
        assert!(ok.supply_volts.is_some());

        // 2 V: below NE555 4.5 V rating -> Warn naming U1.
        let low = evaluate_cell(&sctx, src, &Knob::SupplyVolts, 2.0, &Knob::SupplyCurrentLimit, 0.2);
        assert_eq!(low.status, CellStatus::Warn, "2 V should warn: {low:?}");
        assert!(low.failing_parts.iter().any(|p| p == "U1"), "low: {low:?}");

        // 16 V with 1 A supply limit and R3 = 5 Ω: over-limit LED/resistor stress -> Broken.
        let high_lim = SweepContext {
            supply: SupplySettings {
                current_limit: 1.0,
                ..supply
            },
            ..sctx
        };
        let over = evaluate_cell(
            &high_lim,
            src,
            &Knob::SupplyVolts,
            16.0,
            &Knob::Resistor { refdes: "R3".into() },
            5.0,
        );
        assert_eq!(
            over.status,
            CellStatus::Broken,
            "16 V + 5 Ω R3 should be Broken: {over:?}"
        );
        assert!(!over.failing_parts.is_empty(), "over: {over:?}");
    }

    #[test]
    fn compute_margin_finds_nearest_boundary_cell() {
        let x_axis = AxisSpec {
            knob: Knob::SupplyVolts,
            min: 0.0,
            max: 4.0,
            logarithmic: false,
        };
        let y_axis = AxisSpec {
            knob: Knob::PotPosition,
            min: 0.0,
            max: 1.0,
            logarithmic: false,
        };
        let xs = x_axis.sample_values(5); // 0, 1, 2, 3, 4
        let ys = y_axis.sample_values(3); // 0, 0.5, 1.0
        let mut cells = Vec::new();
        for &y in &ys {
            for &x in &xs {
                let status = if x < 2.0 {
                    CellStatus::Warn
                } else if x > 3.0 {
                    CellStatus::Broken
                } else {
                    CellStatus::Ok
                };
                cells.push(Some(EnvelopeCell {
                    x_value: x,
                    y_value: y,
                    status,
                    failing_parts: if status == CellStatus::Ok {
                        vec![]
                    } else {
                        vec!["U1".into()]
                    },
                    reasons: vec![],
                    supply_volts: Some(x),
                    supply_current_a: Some(0.01),
                    supply_mode: Some(SupplyMode::Cv),
                    load_current_a: None,
                }));
            }
        }
        let m = compute_margin(&x_axis, &y_axis, &xs, &ys, &cells, 2.8, 0.5).expect("margin");
        assert_eq!(m.current_status, CellStatus::Ok);
        assert_eq!(m.edge_status, Some(CellStatus::Broken));
        assert!((m.dx - 1.2).abs() < 1e-9, "dx={}", m.dx);
        assert_eq!(m.edge_parts, vec!["U1".to_owned()]);
    }

    #[test]
    fn background_worker_completes_sweep_and_honours_cancellation() {
        let kind = DemoKind::Ne555Pwm;
        let file = crate::session_sim::parsed(kind).expect("parse");
        let supply = crate::session_sim::file_supply(kind);
        let rail = crate::session_sim::rail_parts(kind);

        let mut env = EnvelopeState::new();
        env.resolution = 5;
        let sctx = SweepContext {
            kind,
            doc_rev: 1,
            open_serial: 0,
            file,
            base_dir: None,
            supply,
            pot: 0.5,
            rail: &rail,
        };
        env.sync_circuit(&sctx);
        assert!(env.sweeping);
        assert_eq!(env.cells.len(), 25);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while env.sweeping && std::time::Instant::now() < deadline {
            env.poll();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            !env.sweeping,
            "sweep should finish in time (completed {}/25)",
            env.completed
        );
        assert_eq!(env.completed, 25);
        assert!(env.cells.iter().all(Option::is_some));
        // Should contain at least one OK and at least one Warn or Broken across 0..18 V.
        assert!(env.cells.iter().flatten().any(|c| c.status == CellStatus::Ok));
        assert!(env.cells.iter().flatten().any(|c| c.status != CellStatus::Ok));

        // Jumping a swept resistor knob bumps doc_rev; note_jump_doc_rev preserves axes and grid.
        let prev_gen = env.generation;
        env.note_jump_doc_rev(2);
        let sctx2 = SweepContext { doc_rev: 2, ..sctx };
        env.sync_circuit(&sctx2);
        assert_eq!(env.generation, prev_gen);
        assert_eq!(env.completed, 25);
    }

    #[test]
    fn tooltip_names_parts_and_shows_not_modelled_for_missing_readings() {
        let cell = EnvelopeCell {
            x_value: 5.0,
            y_value: 0.5,
            status: CellStatus::Broken,
            failing_parts: vec!["U1".into()],
            reasons: vec!["U1 (over limit): supply voltage 5.00 V of 3.60 V (139%)".into()],
            supply_volts: None,
            supply_current_a: None,
            supply_mode: None,
            load_current_a: None,
        };
        let tip = cell_tooltip(&Knob::SupplyVolts, &Knob::PotPosition, &cell);
        assert!(tip.contains("U1"));
        assert!(tip.contains("BROKEN"));
        assert!(tip.contains("not modelled"));
    }
}
