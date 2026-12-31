//! Deterministic grid and corner scenario expansion.

use std::collections::BTreeMap;

use slabvolt_parts::{Corner, ParamSpec};

use crate::SweepError;
use crate::spec::{SweepMode, SweepSpec, ToleranceSpec, VarSource, VarSpec, VarTarget};

/// One concrete scenario produced by expanding a [`SweepSpec`].
#[derive(Debug, Clone, PartialEq)]
pub struct Scenario {
    /// Deterministic 0-based scenario index.
    pub index: u64,
    /// Deterministic per-scenario seed derived from `(spec.seed, index)`.
    pub seed: u64,
    /// Variable assignments in spec declaration order.
    pub values: Vec<(VarTarget, f64)>,
}

/// Context used to resolve `tolerance = "part"` and relative tolerances.
#[derive(Debug, Default)]
pub struct ParamLookup {
    /// Placement nominal parameter values keyed by `(refdes, param_key)`.
    pub placements: BTreeMap<(String, String), f64>,
    /// Part `ParamSpec` definitions keyed by `(refdes, param_key)`.
    pub part_specs: BTreeMap<(String, String), ParamSpec>,
}

/// Derive a deterministic per-scenario seed from the sweep seed and scenario index.
///
/// Uses a SplitMix64 finalizer so consecutive indices produce well-separated
/// 64-bit seeds identically on every platform and thread count.
#[must_use]
pub fn derive_seed(base_seed: u64, index: u64) -> u64 {
    let mut z = base_seed.wrapping_add(index.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn generate_grid(from: f64, to: f64, steps: usize, log: bool) -> Vec<f64> {
    if steps <= 1 {
        return vec![from];
    }
    let denom = (steps - 1) as f64;
    (0..steps)
        .map(|i| {
            let frac = i as f64 / denom;
            if log {
                (from.ln() + frac * (to.ln() - from.ln())).exp()
            } else {
                from + frac * (to - from)
            }
        })
        .collect()
}

fn resolve_tolerance(
    target: &VarTarget,
    tol: ToleranceSpec,
    include_typical: bool,
    lookup: &ParamLookup,
) -> Result<Vec<f64>, SweepError> {
    let VarTarget::Param { refdes, key } = target else {
        return Err(SweepError::Expansion(
            "tolerance cannot be used on 'temperature' (use values or grid)".into(),
        ));
    };
    let k = (refdes.clone(), key.clone());
    let placement = lookup.placements.get(&k).copied();
    let part_spec = lookup.part_specs.get(&k);

    let (lo, typ, hi) = match tol {
        ToleranceSpec::Part => {
            let spec = part_spec.ok_or_else(|| {
                SweepError::Expansion(format!(
                    "no part.toml ParamSpec found for '{target}' (cannot resolve tolerance = \"part\")"
                ))
            })?;
            if let Some(nom) = placement {
                let rel = spec.tolerance().ok_or_else(|| {
                    SweepError::Expansion(format!(
                        "part.toml ParamSpec for '{target}' has no tolerance or min/max spread"
                    ))
                })?;
                (nom * (1.0 - rel), nom, nom * (1.0 + rel))
            } else {
                let lo = spec.at(Corner::Min).ok_or_else(|| {
                    SweepError::Expansion(format!("part.toml ParamSpec for '{target}' has no min/typical"))
                })?;
                let typ = spec.at(Corner::Typical).unwrap_or(lo);
                let hi = spec.at(Corner::Max).unwrap_or(typ);
                (lo, typ, hi)
            }
        }
        ToleranceSpec::Relative(rel) => {
            let nom = placement
                .or_else(|| part_spec.and_then(ParamSpec::typical))
                .ok_or_else(|| {
                    SweepError::Expansion(format!("no nominal value found for '{target}' in circuit or part.toml"))
                })?;
            (nom * (1.0 - rel), nom, nom * (1.0 + rel))
        }
    };

    if (hi - lo).abs() <= f64::EPSILON * lo.abs().max(1.0) {
        return Ok(vec![typ]);
    }
    if include_typical {
        Ok(vec![lo, typ, hi])
    } else {
        Ok(vec![lo, hi])
    }
}

fn resolve_var_values(
    var: &VarSpec,
    mode: SweepMode,
    include_typical: bool,
    lookup: &ParamLookup,
) -> Result<Vec<f64>, SweepError> {
    match (&var.source, mode) {
        (VarSource::Values(v), SweepMode::Grid) => Ok(v.clone()),
        (VarSource::Grid { from, to, steps, log }, SweepMode::Grid) => Ok(generate_grid(*from, *to, *steps, *log)),
        (VarSource::Tolerance(tol), SweepMode::Grid) => resolve_tolerance(&var.target, *tol, true, lookup),
        (VarSource::Tolerance(tol), SweepMode::Corners) => {
            resolve_tolerance(&var.target, *tol, include_typical, lookup)
        }
        (VarSource::Grid { from, to, log, .. }, SweepMode::Corners) => {
            let lo = from.min(*to);
            let hi = from.max(*to);
            if (hi - lo).abs() <= f64::EPSILON * lo.abs().max(1.0) {
                Ok(vec![lo])
            } else if include_typical {
                let mid = if *log { (lo * hi).sqrt() } else { 0.5 * (lo + hi) };
                Ok(vec![lo, mid, hi])
            } else {
                Ok(vec![lo, hi])
            }
        }
        (VarSource::Values(v), SweepMode::Corners) => {
            let lo = v.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            if (hi - lo).abs() <= f64::EPSILON * lo.abs().max(1.0) {
                Ok(vec![lo])
            } else if include_typical && v.len() >= 3 {
                let mut sorted = v.clone();
                sorted.sort_by(f64::total_cmp);
                let mid = sorted[sorted.len() / 2];
                Ok(vec![lo, mid, hi])
            } else {
                Ok(vec![lo, hi])
            }
        }
    }
}

/// Expand a [`SweepSpec`] into its deterministic ordered list of [`Scenario`]s.
///
/// # Errors
/// Returns [`SweepError::Expansion`] if a tolerance cannot be resolved or `max_scenarios` is exceeded.
pub fn expand_scenarios(spec: &SweepSpec, lookup: &ParamLookup) -> Result<Vec<Scenario>, SweepError> {
    if spec.vars.is_empty() {
        return Ok(vec![Scenario {
            index: 0,
            seed: derive_seed(spec.seed, 0),
            values: Vec::new(),
        }]);
    }

    let mut axes: Vec<(&VarTarget, Vec<f64>)> = Vec::with_capacity(spec.vars.len());
    let mut total: usize = 1;
    for var in &spec.vars {
        let vals = resolve_var_values(var, spec.mode, spec.include_typical, lookup)?;
        total = total
            .checked_mul(vals.len())
            .ok_or_else(|| SweepError::Expansion("scenario count overflowed usize".into()))?;
        if total > spec.max_scenarios {
            return Err(SweepError::Expansion(format!(
                "sweep expands to {total} scenarios, exceeding max_scenarios ({})",
                spec.max_scenarios
            )));
        }
        axes.push((&var.target, vals));
    }

    let mut scenarios = Vec::with_capacity(total);
    let mut current: Vec<(VarTarget, f64)> = Vec::with_capacity(axes.len());
    fn recurse(
        depth: usize,
        axes: &[(&VarTarget, Vec<f64>)],
        base_seed: u64,
        current: &mut Vec<(VarTarget, f64)>,
        out: &mut Vec<Scenario>,
    ) {
        if depth == axes.len() {
            let index = out.len() as u64;
            out.push(Scenario {
                index,
                seed: derive_seed(base_seed, index),
                values: current.clone(),
            });
            return;
        }
        let (target, vals) = &axes[depth];
        for &v in vals {
            current.push(((*target).clone(), v));
            recurse(depth + 1, axes, base_seed, current, out);
            current.pop();
        }
    }
    recurse(0, &axes, spec.seed, &mut current, &mut scenarios);
    Ok(scenarios)
}
