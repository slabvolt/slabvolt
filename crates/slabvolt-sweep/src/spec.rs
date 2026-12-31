//! Sweep TOML specification and validation.

use std::collections::HashSet;
use std::path::PathBuf;

use serde::Deserialize;

use crate::SweepError;
use crate::measure::MeasureExpr;

/// Default maximum number of scenarios allowed unless overridden in `[sweep]`.
pub const DEFAULT_MAX_SCENARIOS: usize = 10_000;

/// Top-level sweep specification parsed from a `.sweep.toml` file.
#[derive(Debug, Clone, PartialEq)]
pub struct SweepSpec {
    /// Human-readable name of the sweep.
    pub name: String,
    /// Circuit path (relative to the sweep file unless absolute).
    pub circuit: PathBuf,
    /// Analysis to run for each scenario.
    pub analysis: AnalysisSpec,
    /// Base RNG seed for deterministic per-scenario seeding.
    pub seed: u64,
    /// Scenario generation mode.
    pub mode: SweepMode,
    /// In corners mode, also include the typical/nominal value per variable.
    pub include_typical: bool,
    /// Safety cap on total expanded scenarios.
    pub max_scenarios: usize,
    /// Swept variables.
    pub vars: Vec<VarSpec>,
    /// Pass/fail checks evaluated per scenario.
    pub checks: Vec<CheckSpec>,
}

/// Analysis mode for each scenario.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AnalysisSpec {
    /// DC operating point (`t = 0`).
    Op,
    /// Transient simulation from `0` to `stop` sampled every `step`.
    Tran {
        /// Stop time in seconds.
        stop: f64,
        /// Sample interval in seconds.
        step: f64,
    },
}

/// Scenario expansion mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SweepMode {
    /// Full Cartesian product of all variable value lists.
    Grid,
    /// Min/max (and optionally typical) extremes of every variable.
    Corners,
}

/// Target modified by a sweep variable.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum VarTarget {
    /// Global ambient temperature in degrees Celsius.
    Temperature,
    /// A component parameter (`REF.key`).
    Param {
        /// Component reference designator.
        refdes: String,
        /// Parameter key in `component.params`.
        key: String,
    },
}

impl std::fmt::Display for VarTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Temperature => f.write_str("temperature"),
            Self::Param { refdes, key } => write!(f, "{refdes}.{key}"),
        }
    }
}

impl VarTarget {
    fn parse(raw: &str) -> Result<Self, SweepError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(SweepError::InvalidSpec("variable target cannot be empty".into()));
        }
        if matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "temperature" | "temp" | "ambient"
        ) {
            return Ok(Self::Temperature);
        }
        let Some((refdes, key)) = trimmed.split_once('.') else {
            return Err(SweepError::InvalidSpec(format!(
                "variable target '{trimmed}' must be 'temperature' or '<REF>.<param>'"
            )));
        };
        let refdes = refdes.trim();
        let key = key.trim();
        if refdes.is_empty() || key.is_empty() || key.contains('.') {
            return Err(SweepError::InvalidSpec(format!(
                "malformed variable target '{trimmed}' (expected '<REF>.<param>')"
            )));
        }
        Ok(Self::Param {
            refdes: refdes.to_owned(),
            key: key.to_owned(),
        })
    }
}

/// Tolerance specification for a variable.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ToleranceSpec {
    /// Resolve tolerance/min/max from `part.toml`.
    Part,
    /// Relative tolerance fraction (e.g. `0.05` for +/-5%).
    Relative(f64),
}

/// How values for a variable are generated.
#[derive(Debug, Clone, PartialEq)]
pub enum VarSource {
    /// Explicit list of values.
    Values(Vec<f64>),
    /// Linearly or logarithmically spaced grid.
    Grid {
        /// Starting value.
        from: f64,
        /// Ending value.
        to: f64,
        /// Number of points (`>= 1`).
        steps: usize,
        /// Use logarithmic spacing when true.
        log: bool,
    },
    /// Tolerance-derived range.
    Tolerance(ToleranceSpec),
}

/// One `[[var]]` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct VarSpec {
    /// Target parameter or ambient temperature.
    pub target: VarTarget,
    /// Value source.
    pub source: VarSource,
}

/// One `[[check]]` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckSpec {
    /// Human-readable check name.
    pub name: String,
    /// Parsed measure expression.
    pub measure: MeasureExpr,
    /// Optional lower bound (inclusive).
    pub min: Option<f64>,
    /// Optional upper bound (inclusive).
    pub max: Option<f64>,
}

/// Parse a non-negative finite time string such as `"20ms"`, `"10us"`, `"10µs"`, `"100ns"`, `"0.5s"`.
///
/// # Errors
/// Returns [`SweepError::InvalidSpec`] when the text is not a valid finite non-negative time.
pub fn parse_time(text: &str) -> Result<f64, SweepError> {
    let s = text.trim();
    if s.is_empty() {
        return Err(SweepError::InvalidSpec("empty time value".into()));
    }
    let units: &[(&str, f64)] = &[
        ("ps", 1e-12),
        ("ns", 1e-9),
        ("us", 1e-6),
        ("\u{00b5}s", 1e-6),
        ("\u{03bc}s", 1e-6),
        ("ms", 1e-3),
        ("s", 1.0),
    ];
    let (num_str, scale) = units
        .iter()
        .find_map(|&(suffix, scale)| s.strip_suffix(suffix).map(|n| (n.trim(), scale)))
        .unwrap_or((s, 1.0));
    let v: f64 = num_str
        .parse()
        .map_err(|_| SweepError::InvalidSpec(format!("invalid time '{text}' (use e.g. 20ms, 10us, 0.5s)")))?;
    if !v.is_finite() || v < 0.0 {
        return Err(SweepError::InvalidSpec(format!(
            "time '{text}' must be finite and non-negative"
        )));
    }
    Ok(v * scale)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSweepFile {
    sweep: RawSweepHeader,
    #[serde(default)]
    var: Vec<RawVar>,
    #[serde(default)]
    check: Vec<RawCheck>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSweepHeader {
    name: String,
    circuit: PathBuf,
    #[serde(default)]
    analysis: RawAnalysis,
    #[serde(default)]
    seed: u64,
    #[serde(default = "default_mode")]
    mode: String,
    #[serde(default)]
    include_typical: bool,
    #[serde(default = "default_max_scenarios")]
    max_scenarios: usize,
}

fn default_mode() -> String {
    "grid".to_owned()
}

fn default_max_scenarios() -> usize {
    DEFAULT_MAX_SCENARIOS
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAnalysis {
    kind: String,
    stop: Option<String>,
    step: Option<String>,
}

impl Default for RawAnalysis {
    fn default() -> Self {
        Self {
            kind: "op".to_owned(),
            stop: None,
            step: None,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGrid {
    from: f64,
    to: f64,
    steps: usize,
    #[serde(default)]
    log: bool,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawTolerance {
    Keyword(String),
    Relative(f64),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawVar {
    target: String,
    values: Option<Vec<f64>>,
    grid: Option<RawGrid>,
    tolerance: Option<RawTolerance>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCheck {
    name: String,
    measure: String,
    min: Option<f64>,
    max: Option<f64>,
}

impl SweepSpec {
    /// Parse and validate a sweep specification from TOML text.
    ///
    /// # Errors
    /// Returns [`SweepError::Toml`] or [`SweepError::InvalidSpec`] on malformed input.
    pub fn from_toml(src: &str) -> Result<Self, SweepError> {
        let raw: RawSweepFile = toml::from_str(src)?;
        let name = raw.sweep.name.trim().to_owned();
        if name.is_empty() {
            return Err(SweepError::InvalidSpec("[sweep].name cannot be empty".into()));
        }
        if raw.sweep.circuit.as_os_str().is_empty() {
            return Err(SweepError::InvalidSpec("[sweep].circuit cannot be empty".into()));
        }
        if raw.sweep.max_scenarios == 0 {
            return Err(SweepError::InvalidSpec("[sweep].max_scenarios must be >= 1".into()));
        }
        let mode = match raw.sweep.mode.trim().to_ascii_lowercase().as_str() {
            "grid" => SweepMode::Grid,
            "corners" | "corner" => SweepMode::Corners,
            other => {
                return Err(SweepError::InvalidSpec(format!(
                    "unsupported [sweep].mode '{other}' (expected 'grid' or 'corners')"
                )));
            }
        };
        let analysis = match raw.sweep.analysis.kind.trim().to_ascii_lowercase().as_str() {
            "op" => AnalysisSpec::Op,
            "tran" => {
                let stop_s = raw
                    .sweep
                    .analysis
                    .stop
                    .as_deref()
                    .ok_or_else(|| SweepError::InvalidSpec("tran analysis requires 'stop'".into()))?;
                let step_s = raw
                    .sweep
                    .analysis
                    .step
                    .as_deref()
                    .ok_or_else(|| SweepError::InvalidSpec("tran analysis requires 'step'".into()))?;
                let stop = parse_time(stop_s)?;
                let step = parse_time(step_s)?;
                if stop <= 0.0 || step <= 0.0 {
                    return Err(SweepError::InvalidSpec(
                        "tran analysis requires stop > 0 and step > 0".into(),
                    ));
                }
                if step > stop {
                    return Err(SweepError::InvalidSpec(
                        "tran analysis 'step' cannot exceed 'stop'".into(),
                    ));
                }
                AnalysisSpec::Tran { stop, step }
            }
            other => {
                return Err(SweepError::InvalidSpec(format!(
                    "unsupported analysis kind '{other}' (expected 'op' or 'tran')"
                )));
            }
        };

        let mut seen_targets = HashSet::new();
        let mut vars = Vec::with_capacity(raw.var.len());
        for rv in raw.var {
            let target = VarTarget::parse(&rv.target)?;
            if !seen_targets.insert(target.clone()) {
                return Err(SweepError::InvalidSpec(format!("duplicate [[var]] target '{target}'")));
            }
            let specified =
                usize::from(rv.values.is_some()) + usize::from(rv.grid.is_some()) + usize::from(rv.tolerance.is_some());
            if specified != 1 {
                return Err(SweepError::InvalidSpec(format!(
                    "[[var]] '{target}' must set exactly one of 'values', 'grid', or 'tolerance'"
                )));
            }
            let source = if let Some(values) = rv.values {
                if values.is_empty() {
                    return Err(SweepError::InvalidSpec(format!(
                        "[[var]] '{target}' values list cannot be empty"
                    )));
                }
                if values.iter().any(|v| !v.is_finite()) {
                    return Err(SweepError::InvalidSpec(format!(
                        "[[var]] '{target}' values must be finite"
                    )));
                }
                VarSource::Values(values)
            } else if let Some(g) = rv.grid {
                if g.steps == 0 {
                    return Err(SweepError::InvalidSpec(format!(
                        "[[var]] '{target}' grid.steps must be >= 1"
                    )));
                }
                if !g.from.is_finite() || !g.to.is_finite() {
                    return Err(SweepError::InvalidSpec(format!(
                        "[[var]] '{target}' grid endpoints must be finite"
                    )));
                }
                if g.log && (g.from <= 0.0 || g.to <= 0.0) {
                    return Err(SweepError::InvalidSpec(format!(
                        "[[var]] '{target}' log grid requires from > 0 and to > 0"
                    )));
                }
                VarSource::Grid {
                    from: g.from,
                    to: g.to,
                    steps: g.steps,
                    log: g.log,
                }
            } else if let Some(t) = rv.tolerance {
                let tol = match t {
                    RawTolerance::Keyword(k) if k.trim().eq_ignore_ascii_case("part") => ToleranceSpec::Part,
                    RawTolerance::Keyword(k) => {
                        return Err(SweepError::InvalidSpec(format!(
                            "[[var]] '{target}' unknown tolerance keyword '{k}' (expected \"part\" or a number)"
                        )));
                    }
                    RawTolerance::Relative(r) => {
                        if !r.is_finite() || r <= 0.0 || r >= 1.0 {
                            return Err(SweepError::InvalidSpec(format!(
                                "[[var]] '{target}' relative tolerance must be in (0, 1), got {r}"
                            )));
                        }
                        ToleranceSpec::Relative(r)
                    }
                };
                VarSource::Tolerance(tol)
            } else {
                unreachable!("checked specified == 1")
            };
            vars.push(VarSpec { target, source });
        }

        let mut checks = Vec::with_capacity(raw.check.len());
        for rc in raw.check {
            let cname = rc.name.trim().to_owned();
            if cname.is_empty() {
                return Err(SweepError::InvalidSpec("[[check]].name cannot be empty".into()));
            }
            let measure: MeasureExpr = rc.measure.parse()?;
            if rc.min.is_none() && rc.max.is_none() {
                return Err(SweepError::InvalidSpec(format!(
                    "[[check]] '{cname}' must specify at least 'min' or 'max'"
                )));
            }
            if let Some(lo) = rc.min
                && !lo.is_finite()
            {
                return Err(SweepError::InvalidSpec(format!(
                    "[[check]] '{cname}' min must be finite"
                )));
            }
            if let Some(hi) = rc.max
                && !hi.is_finite()
            {
                return Err(SweepError::InvalidSpec(format!(
                    "[[check]] '{cname}' max must be finite"
                )));
            }
            if let (Some(lo), Some(hi)) = (rc.min, rc.max)
                && lo > hi
            {
                return Err(SweepError::InvalidSpec(format!(
                    "[[check]] '{cname}' has min ({lo}) > max ({hi})"
                )));
            }
            checks.push(CheckSpec {
                name: cname,
                measure,
                min: rc.min,
                max: rc.max,
            });
        }

        Ok(Self {
            name,
            circuit: raw.sweep.circuit,
            analysis,
            seed: raw.sweep.seed,
            mode,
            include_typical: raw.sweep.include_typical,
            max_scenarios: raw.sweep.max_scenarios,
            vars,
            checks,
        })
    }
}
