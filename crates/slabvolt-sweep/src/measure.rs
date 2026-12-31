//! Measure expression grammar, waveform reducers, and pass/fail bound checks.

use std::fmt;
use std::str::FromStr;

use slabvolt_instruments::{Signal, stats};

use crate::SweepError;
use crate::spec::{CheckSpec, parse_time};

/// Signal referenced inside a measure expression.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MeasureSignal {
    /// Any RFC 0004 instrument signal (`v(...)`, `i(...)`, `r(...)`, `d(...)`).
    Signal(Signal),
    /// Instantaneous electrical power dissipated by a component: `p(REF)`.
    Power(String),
}

impl fmt::Display for MeasureSignal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Signal(s) => write!(f, "{s}"),
            Self::Power(refdes) => write!(f, "p({refdes})"),
        }
    }
}

impl FromStr for MeasureSignal {
    type Err = SweepError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let t = s.trim();
        if let Some(open) = t.find('(')
            && let Some(inner) = t[open + 1..].strip_suffix(')')
            && t[..open].trim().eq_ignore_ascii_case("p")
        {
            let refdes = inner.trim();
            if refdes.is_empty() || refdes.contains(['(', ')', ',', '.']) {
                return Err(SweepError::Measure(format!(
                    "invalid component reference in power signal '{t}'"
                )));
            }
            return Ok(Self::Power(refdes.to_owned()));
        }
        let sig: Signal = t.parse().map_err(|e| SweepError::Measure(format!("{e}")))?;
        Ok(Self::Signal(sig))
    }
}

/// How a time-series signal is reduced to a single scalar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reducer {
    /// Final / steady-state value (or operating point value for `op`).
    Steady,
    /// Minimum sample in window.
    Min,
    /// Maximum sample in window.
    Max,
    /// Time-weighted average in window.
    Avg,
    /// Time-weighted root-mean-square in window.
    Rms,
    /// Peak-to-peak amplitude (`max - min`) in window.
    Pp,
    /// Linearly interpolated value at a specific time (s).
    At(f64),
    /// Waveform frequency (Hz) from rising crossings.
    Freq {
        /// Optional explicit crossing threshold (defaults to midpoint).
        threshold: Option<f64>,
    },
    /// Waveform duty cycle (0..=1) from rising/falling crossings.
    Duty {
        /// Optional explicit crossing threshold (defaults to midpoint).
        threshold: Option<f64>,
    },
}

/// Parsed measure expression, e.g. `avg(i(D1.A), 1ms..20ms)` or `v(out)`.
#[derive(Debug, Clone, PartialEq)]
pub struct MeasureExpr {
    /// Reducer applied to the sampled trace.
    pub reducer: Reducer,
    /// Signal to sample.
    pub signal: MeasureSignal,
    /// Optional `(start_s, end_s)` time window.
    pub window: Option<(f64, f64)>,
}

impl fmt::Display for MeasureExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.reducer {
            Reducer::Steady => write!(f, "{}", self.signal),
            Reducer::At(t) => write!(f, "at({}, {t}s)", self.signal),
            other => {
                let name = match other {
                    Reducer::Min => "min",
                    Reducer::Max => "max",
                    Reducer::Avg => "avg",
                    Reducer::Rms => "rms",
                    Reducer::Pp => "pp",
                    Reducer::Freq { .. } => "freq",
                    Reducer::Duty { .. } => "duty",
                    Reducer::Steady | Reducer::At(_) => unreachable!(),
                };
                if let Some((t0, t1)) = self.window {
                    write!(f, "{name}({}, {t0}s..{t1}s)", self.signal)
                } else {
                    write!(f, "{name}({})", self.signal)
                }
            }
        }
    }
}

/// Split top-level comma-separated arguments (respecting nested parentheses).
fn split_top_level_args(s: &str) -> Result<Vec<&str>, SweepError> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    return Err(SweepError::Measure(format!("unbalanced ')' in '{s}'")));
                }
                depth -= 1;
            }
            ',' if depth == 0 => {
                parts.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(SweepError::Measure(format!("unbalanced '(' in '{s}'")));
    }
    parts.push(s[start..].trim());
    Ok(parts)
}

fn parse_window(text: &str) -> Result<(f64, f64), SweepError> {
    let Some((a, b)) = text.split_once("..") else {
        return Err(SweepError::Measure(format!(
            "expected time window 'start..end', got '{text}'"
        )));
    };
    let t0 = parse_time(a).map_err(|e| SweepError::Measure(e.to_string()))?;
    let t1 = parse_time(b).map_err(|e| SweepError::Measure(e.to_string()))?;
    if t1 <= t0 {
        return Err(SweepError::Measure(format!(
            "time window '{text}' must have start < end"
        )));
    }
    Ok((t0, t1))
}

impl FromStr for MeasureExpr {
    type Err = SweepError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let t = s.trim();
        let Some(open) = t.find('(') else {
            return Err(SweepError::Measure(format!(
                "expected signal or reducer(...), got '{t}'"
            )));
        };
        let Some(inner) = t[open + 1..].strip_suffix(')') else {
            return Err(SweepError::Measure(format!("missing closing ')' in measure '{t}'")));
        };
        let head = t[..open].trim().to_ascii_lowercase();
        if matches!(head.as_str(), "v" | "i" | "r" | "d" | "p") {
            let signal: MeasureSignal = t.parse()?;
            return Ok(Self {
                reducer: Reducer::Steady,
                signal,
                window: None,
            });
        }
        let args = split_top_level_args(inner)?;
        if args.is_empty() || args[0].is_empty() {
            return Err(SweepError::Measure(format!("missing signal in '{t}'")));
        }
        let signal: MeasureSignal = args[0].parse()?;
        match head.as_str() {
            "steady" | "last" => {
                if args.len() != 1 {
                    return Err(SweepError::Measure(format!("'{head}' takes 1 argument in '{t}'")));
                }
                Ok(Self {
                    reducer: Reducer::Steady,
                    signal,
                    window: None,
                })
            }
            "at" => {
                if args.len() != 2 {
                    return Err(SweepError::Measure(format!("'at' requires (signal, time) in '{t}'")));
                }
                let at_s = parse_time(args[1]).map_err(|e| SweepError::Measure(e.to_string()))?;
                Ok(Self {
                    reducer: Reducer::At(at_s),
                    signal,
                    window: None,
                })
            }
            "min" | "max" | "avg" | "rms" | "pp" => {
                if args.len() > 2 {
                    return Err(SweepError::Measure(format!(
                        "'{head}' takes at most 2 arguments in '{t}'"
                    )));
                }
                let window = if args.len() == 2 {
                    Some(parse_window(args[1])?)
                } else {
                    None
                };
                let reducer = match head.as_str() {
                    "min" => Reducer::Min,
                    "max" => Reducer::Max,
                    "avg" => Reducer::Avg,
                    "rms" => Reducer::Rms,
                    "pp" => Reducer::Pp,
                    _ => unreachable!(),
                };
                Ok(Self {
                    reducer,
                    signal,
                    window,
                })
            }
            "freq" | "duty" => {
                if args.len() > 3 {
                    return Err(SweepError::Measure(format!(
                        "'{head}' takes at most 3 arguments in '{t}'"
                    )));
                }
                let mut window = None;
                let mut threshold = None;
                for arg in &args[1..] {
                    if arg.contains("..") {
                        window = Some(parse_window(arg)?);
                    } else {
                        let thr: f64 = arg
                            .parse()
                            .map_err(|_| SweepError::Measure(format!("invalid threshold '{arg}' in '{t}'")))?;
                        if !thr.is_finite() {
                            return Err(SweepError::Measure(format!("threshold must be finite in '{t}'")));
                        }
                        threshold = Some(thr);
                    }
                }
                let reducer = if head == "freq" {
                    Reducer::Freq { threshold }
                } else {
                    Reducer::Duty { threshold }
                };
                Ok(Self {
                    reducer,
                    signal,
                    window,
                })
            }
            other => Err(SweepError::Measure(format!(
                "unknown measure reducer '{other}' in '{t}'"
            ))),
        }
    }
}

/// Outcome of evaluating one [`CheckSpec`] against a measured value.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckOutcome {
    /// Check name.
    pub name: String,
    /// Canonical measure string.
    pub measure: String,
    /// Measured scalar value.
    pub value: f64,
    /// Lower bound, if any.
    pub min: Option<f64>,
    /// Upper bound, if any.
    pub max: Option<f64>,
    /// Whether the measured value satisfied all bounds.
    pub passed: bool,
    /// Signed margin to the nearest bound (>= 0 passes, < 0 fails).
    pub margin: f64,
}

fn interpolate_at(times: &[f64], values: &[f64], target_t: f64) -> Result<f64, SweepError> {
    if times.is_empty() {
        return Err(SweepError::Measure("no samples in trace".into()));
    }
    let t_first = times[0];
    let t_last = times[times.len() - 1];
    if target_t < t_first - 1e-15 || target_t > t_last + 1e-15 {
        return Err(SweepError::Measure(format!(
            "requested time {target_t}s outside trace range {t_first}s..{t_last}s"
        )));
    }
    if times.len() == 1 || target_t <= t_first {
        return Ok(values[0]);
    }
    if target_t >= t_last {
        return Ok(values[values.len() - 1]);
    }
    let idx = times.partition_point(|&t| t < target_t);
    if idx == 0 {
        return Ok(values[0]);
    }
    let (t0, v0) = (times[idx - 1], values[idx - 1]);
    let (t1, v1) = (times[idx], values[idx]);
    let dt = t1 - t0;
    if dt <= 1e-18 {
        return Ok(v1);
    }
    let alpha = (target_t - t0) / dt;
    Ok(v0 + alpha * (v1 - v0))
}

fn windowed_samples(times: &[f64], values: &[f64], window: Option<(f64, f64)>) -> Result<Vec<(f64, f64)>, SweepError> {
    if times.is_empty() || times.len() != values.len() {
        return Err(SweepError::Measure("empty or mismatched trace".into()));
    }
    let Some((t0, t1)) = window else {
        return Ok(times.iter().copied().zip(values.iter().copied()).collect());
    };
    let mut out = Vec::new();
    let t_first = times[0];
    let t_last = times[times.len() - 1];
    let start = t0.max(t_first);
    let end = t1.min(t_last);
    if end < start - 1e-15 {
        return Err(SweepError::Measure(format!(
            "window {t0}s..{t1}s does not overlap trace {t_first}s..{t_last}s"
        )));
    }
    if start >= t_first && start <= t_last {
        out.push((start, interpolate_at(times, values, start)?));
    }
    for (&t, &v) in times.iter().zip(values.iter()) {
        if t > start + 1e-15 && t < end - 1e-15 {
            out.push((t, v));
        }
    }
    if end > start + 1e-15 && end >= t_first && end <= t_last {
        out.push((end, interpolate_at(times, values, end)?));
    }
    if out.is_empty() {
        return Err(SweepError::Measure(format!("no samples inside window {t0}s..{t1}s")));
    }
    Ok(out)
}

/// Reduce a sampled trace `(times, values)` according to `expr`.
///
/// # Errors
/// Returns [`SweepError::Measure`] when the trace is empty, mismatched, or cannot produce a value.
pub fn evaluate_measure(expr: &MeasureExpr, times: &[f64], values: &[f64]) -> Result<f64, SweepError> {
    if times.is_empty() || times.len() != values.len() {
        return Err(SweepError::Measure("empty or mismatched trace".into()));
    }
    match expr.reducer {
        Reducer::Steady => Ok(values[values.len() - 1]),
        Reducer::At(t) => interpolate_at(times, values, t),
        Reducer::Min => {
            let s = windowed_samples(times, values, expr.window)?;
            Ok(s.iter().map(|&(_, v)| v).fold(f64::INFINITY, f64::min))
        }
        Reducer::Max => {
            let s = windowed_samples(times, values, expr.window)?;
            Ok(s.iter().map(|&(_, v)| v).fold(f64::NEG_INFINITY, f64::max))
        }
        Reducer::Pp => {
            let s = windowed_samples(times, values, expr.window)?;
            let lo = s.iter().map(|&(_, v)| v).fold(f64::INFINITY, f64::min);
            let hi = s.iter().map(|&(_, v)| v).fold(f64::NEG_INFINITY, f64::max);
            Ok(hi - lo)
        }
        Reducer::Avg => {
            let s = windowed_samples(times, values, expr.window)?;
            if s.len() == 1 {
                return Ok(s[0].1);
            }
            let mut area = 0.0;
            let mut span = 0.0;
            for w in s.windows(2) {
                let dt = w[1].0 - w[0].0;
                if dt > 0.0 {
                    area += 0.5 * (w[0].1 + w[1].1) * dt;
                    span += dt;
                }
            }
            if span > 0.0 {
                Ok(area / span)
            } else {
                Ok(s[s.len() - 1].1)
            }
        }
        Reducer::Rms => {
            let s = windowed_samples(times, values, expr.window)?;
            if s.len() == 1 {
                return Ok(s[0].1.abs());
            }
            let mut sq_area = 0.0;
            let mut span = 0.0;
            for w in s.windows(2) {
                let dt = w[1].0 - w[0].0;
                if dt > 0.0 {
                    let (a, b) = (w[0].1, w[1].1);
                    sq_area += ((a * a + a * b + b * b) / 3.0) * dt;
                    span += dt;
                }
            }
            if span > 0.0 {
                Ok((sq_area / span).sqrt())
            } else {
                Ok(s[s.len() - 1].1.abs())
            }
        }
        Reducer::Freq { threshold } | Reducer::Duty { threshold } => {
            let s = windowed_samples(times, values, expr.window)?;
            let thr = match threshold {
                Some(v) => v,
                None => {
                    let lo = s.iter().map(|&(_, v)| v).fold(f64::INFINITY, f64::min);
                    let hi = s.iter().map(|&(_, v)| v).fold(f64::NEG_INFINITY, f64::max);
                    0.5 * (lo + hi)
                }
            };
            let now = s[s.len() - 1].0;
            let (duty, freq) = stats::pwm_duty_freq(&s, now, thr);
            if matches!(expr.reducer, Reducer::Freq { .. }) {
                freq.ok_or_else(|| {
                    SweepError::Measure(format!(
                        "could not measure frequency for {} (fewer than 2 rising edges across {thr:.4})",
                        expr.signal
                    ))
                })
            } else {
                duty.map(|pct| pct / 100.0).ok_or_else(|| {
                    SweepError::Measure(format!(
                        "could not measure duty cycle for {} (fewer than 2 rising edges across {thr:.4})",
                        expr.signal
                    ))
                })
            }
        }
    }
}

/// Evaluate a [`CheckSpec`] against a measured value.
#[must_use]
pub fn evaluate_check(check: &CheckSpec, value: f64) -> CheckOutcome {
    if !value.is_finite() {
        return CheckOutcome {
            name: check.name.clone(),
            measure: check.measure.to_string(),
            value,
            min: check.min,
            max: check.max,
            passed: false,
            margin: f64::NEG_INFINITY,
        };
    }
    let low_margin = check.min.map(|lo| value - lo);
    let high_margin = check.max.map(|hi| hi - value);
    let margin = match (low_margin, high_margin) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => f64::INFINITY,
    };
    CheckOutcome {
        name: check.name.clone(),
        measure: check.measure.to_string(),
        value,
        min: check.min,
        max: check.max,
        passed: margin >= 0.0,
        margin,
    }
}
