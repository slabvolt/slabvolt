//! Deterministic parallel scenario runner.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use slabvolt_circuit::build::{build, corner};
use slabvolt_circuit::fs::{FsResolver, RomSource, load_parts_dirs, read_circuit};
use slabvolt_circuit::library::PartsIndex;
use slabvolt_circuit::{CircuitFile, ParamValue};
use slabvolt_components::analog::{Env, Library};
use slabvolt_core::{SimTime, Stop};
use slabvolt_engine::{Registry, Session};
use slabvolt_instruments::Probeable;

const C3_ROM: RomSource = RomSource {
    release: slabvolt_soc_esp32c3::rom::ROM_ELFS_RELEASE,
    rom_file: slabvolt_soc_esp32c3::rom::C3_ROM_FILE,
    rom_sha256: slabvolt_soc_esp32c3::rom::C3_ROM_SHA256,
    bootloader_file: slabvolt_soc_esp32c3::bootloader::C3_BOOTLOADER_FILE,
    bootloader_sha256: slabvolt_soc_esp32c3::bootloader::C3_BOOTLOADER_SHA256,
};

use crate::SweepError;
use crate::expand::{ParamLookup, Scenario, expand_scenarios};
use crate::measure::{MeasureSignal, evaluate_check, evaluate_measure};
use crate::report::{RunResult, RunStatus, SweepReport};
use crate::spec::{AnalysisSpec, SweepSpec, VarTarget};

/// Execution options for [`run_sweep`] and [`run_sweep_file`].
#[derive(Debug, Clone)]
pub struct RunOptions {
    /// Worker thread count (`0` means available CPU parallelism).
    pub jobs: usize,
    /// Parts library directories.
    pub parts_dirs: Vec<PathBuf>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            jobs: 0,
            parts_dirs: vec![PathBuf::from("parts")],
        }
    }
}

fn build_param_lookup(file: &CircuitFile, parts: &PartsIndex) -> ParamLookup {
    let mut lookup = ParamLookup::default();
    for comp in &file.components {
        let refdes = comp.reference().to_owned();
        for (k, v) in &comp.params {
            if let Some(num) = v.as_number() {
                lookup.placements.insert((refdes.clone(), k.clone()), num);
            }
        }
        if let Some(part) = parts.get(comp.part_id())
            && let Some(analog) = &part.analog
        {
            for (k, mp) in &analog.params {
                lookup.part_specs.insert((refdes.clone(), k.clone()), mp.spec());
            }
        }
    }
    lookup
}

fn sample_power(session: &mut Session, refdes: &str) -> Result<f64, String> {
    if let Some((_, p)) = session
        .readings(refdes)
        .into_iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("power"))
    {
        return Ok(p);
    }
    let pins: Vec<String> = session
        .components()
        .iter()
        .map(|c| c.component.info())
        .find(|info| info.refdes == refdes)
        .map(|info| info.pins.iter().map(|p| p.name.clone()).collect())
        .ok_or_else(|| format!("unknown component '{refdes}' for p({refdes})"))?;
    let currents = session
        .terminal_currents(refdes)
        .ok_or_else(|| format!("component '{refdes}' has no terminal currents for p({refdes})"))?;
    if currents.len() != pins.len() {
        return Err(format!(
            "pin/current count mismatch on '{refdes}' ({} pins vs {} currents)",
            pins.len(),
            currents.len()
        ));
    }
    let mut watts = 0.0;
    for (pin, i_in) in pins.iter().zip(currents.iter()) {
        let v_pin = session
            .pin_volts(refdes, pin)
            .map_err(|e| format!("failed to read pin voltage {refdes}.{pin}: {e}"))?;
        watts += v_pin * i_in;
    }
    Ok(watts)
}

fn sample_signal(session: &mut Session, sig: &MeasureSignal) -> Result<f64, String> {
    match sig {
        MeasureSignal::Signal(s) => session.sample(s).map_err(|e| format!("{e}")),
        MeasureSignal::Power(refdes) => sample_power(session, refdes),
    }
}

fn run_to(session: &mut Session, t: f64) -> Result<(), String> {
    let target = SimTime::from_secs_f64(t);
    while session.now() < target {
        match session.run_until(target).map_err(|e| e.to_string())? {
            Stop::Reached(_) | Stop::Breakpoint(_) | Stop::Host(_) => {}
            Stop::Requested(id) => {
                return Err(format!(
                    "engine {id:?} stopped the run at {:.6} ms",
                    session.now().as_secs_f64() * 1e3
                ));
            }
        }
    }
    session.commit().map_err(|e| e.to_string())?;
    Ok(())
}

fn apply_overrides(file: &mut CircuitFile, scenario: &Scenario) -> Result<(), String> {
    file.sim.seed = scenario.seed;
    for (target, value) in &scenario.values {
        match target {
            VarTarget::Temperature => {
                file.sim.temperature_c = Some(*value);
            }
            VarTarget::Param { refdes, key } => {
                let comp = file
                    .components
                    .iter_mut()
                    .find(|c| c.reference() == refdes)
                    .ok_or_else(|| format!("unknown component '{refdes}' in variable '{target}'"))?;
                comp.params.insert(key.clone(), ParamValue::Number(*value));
            }
        }
    }
    Ok(())
}

fn run_one_scenario(
    spec: &SweepSpec,
    scenario: &Scenario,
    circuit_src: &str,
    base_file: &CircuitFile,
    circuit_path: &Path,
    parts_map: &PartsIndex,
    library: &Arc<Library>,
    unique_signals: &[MeasureSignal],
) -> RunResult {
    let error_result = |msg: String| RunResult {
        index: scenario.index,
        seed: scenario.seed,
        values: scenario.values.clone(),
        status: RunStatus::Error(msg),
        measures: Vec::new(),
        checks: Vec::new(),
    };

    let mut file = base_file.clone();
    if let Err(msg) = apply_overrides(&mut file, scenario) {
        return error_result(msg);
    }

    let env = Env {
        temp_c: file.sim.temperature_c.unwrap_or(Env::default().temp_c),
        ..Env::default()
    };
    let mut reg = Registry::new();
    slabvolt_soc_esp32c3::register_all(&mut reg, Arc::clone(library), corner(file.sim.corner), env);
    let resolver = FsResolver::for_file(circuit_path).with_rom("espressif.esp32-c3", C3_ROM);
    let mut built = match build(circuit_src, &file, parts_map, &reg, &resolver) {
        Ok(b) => b,
        Err(e) => return error_result(e.with_path(circuit_path).to_string()),
    };

    let mut times: Vec<f64> = Vec::new();
    let mut traces: Vec<Vec<f64>> = vec![Vec::new(); unique_signals.len()];

    match spec.analysis {
        AnalysisSpec::Op => {
            if let Err(e) = built.session.commit() {
                return error_result(e.to_string());
            }
            times.push(built.session.now().as_secs_f64());
            for (i, sig) in unique_signals.iter().enumerate() {
                match sample_signal(&mut built.session, sig) {
                    Ok(v) => traces[i].push(v),
                    Err(msg) => return error_result(msg),
                }
            }
        }
        AnalysisSpec::Tran { stop, step } => {
            let steps = (stop / step).round().max(1.0) as u64;
            times.reserve(steps as usize + 1);
            for tr in &mut traces {
                tr.reserve(steps as usize + 1);
            }
            for k in 0..=steps {
                let t = (k as f64 * step).min(stop);
                if k == 0 {
                    if let Err(e) = built.session.commit() {
                        return error_result(e.to_string());
                    }
                } else if let Err(msg) = run_to(&mut built.session, t) {
                    return error_result(msg);
                }
                times.push(built.session.now().as_secs_f64());
                for (i, sig) in unique_signals.iter().enumerate() {
                    match sample_signal(&mut built.session, sig) {
                        Ok(v) => traces[i].push(v),
                        Err(msg) => return error_result(msg),
                    }
                }
            }
        }
    }

    let sig_index: HashMap<&MeasureSignal, usize> = unique_signals.iter().enumerate().map(|(i, s)| (s, i)).collect();

    let mut measures = Vec::with_capacity(spec.checks.len());
    let mut checks = Vec::with_capacity(spec.checks.len());
    for check in &spec.checks {
        let idx = sig_index[&check.measure.signal];
        let val = match evaluate_measure(&check.measure, &times, &traces[idx]) {
            Ok(v) => v,
            Err(e) => return error_result(format!("check '{}': {e}", check.name)),
        };
        measures.push((check.name.clone(), val));
        checks.push(evaluate_check(check, val));
    }

    let status = if checks.iter().all(|c| c.passed) {
        RunStatus::Pass
    } else {
        RunStatus::Fail
    };
    RunResult {
        index: scenario.index,
        seed: scenario.seed,
        values: scenario.values.clone(),
        status,
        measures,
        checks,
    }
}

/// Run a parsed [`SweepSpec`] with circuit paths resolved relative to `base_dir`.
///
/// Each scenario runs in a fresh engine instance on a scoped worker pool;
/// output ordering and per-scenario seeds are deterministic and independent of
/// `options.jobs`.
///
/// # Errors
/// Returns [`SweepError`] if the circuit, parts library, or scenario expansion fails.
pub fn run_sweep(spec: &SweepSpec, base_dir: &Path, options: &RunOptions) -> Result<SweepReport, SweepError> {
    let circuit_path = if spec.circuit.is_absolute() {
        spec.circuit.clone()
    } else {
        base_dir.join(&spec.circuit)
    };
    let (circuit_src, base_file) = read_circuit(&circuit_path)
        .map_err(|e| SweepError::Load(format!("circuit '{}': {e}", circuit_path.display())))?;
    let parts_dirs = if options.parts_dirs.is_empty() {
        vec![PathBuf::from("parts")]
    } else {
        options.parts_dirs.clone()
    };
    let parts_map =
        load_parts_dirs(&parts_dirs).map_err(|e| SweepError::Load(format!("parts library: {e} (use --parts DIR)")))?;
    let library = Arc::new(
        Library::load_dirs(&parts_dirs)
            .map_err(|e| SweepError::Load(format!("parts library: {e} (use --parts DIR)")))?,
    );

    let lookup = build_param_lookup(&base_file, &parts_map);
    let scenarios = expand_scenarios(spec, &lookup)?;

    let mut unique_signals: Vec<MeasureSignal> = Vec::new();
    for check in &spec.checks {
        if !unique_signals.contains(&check.measure.signal) {
            unique_signals.push(check.measure.signal.clone());
        }
    }

    let worker_count = if options.jobs == 0 {
        std::thread::available_parallelism().map_or(1, usize::from)
    } else {
        options.jobs
    }
    .min(scenarios.len())
    .max(1);

    let next_idx = AtomicUsize::new(0);
    let mut results: Vec<RunResult> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let next = &next_idx;
            let scenarios_ref = &scenarios;
            let src_ref = circuit_src.as_str();
            let base_ref = &base_file;
            let path_ref = circuit_path.as_path();
            let parts_ref = &parts_map;
            let lib_ref = &library;
            let sigs_ref = unique_signals.as_slice();
            handles.push(scope.spawn(move || {
                let mut local = Vec::new();
                loop {
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    if idx >= scenarios_ref.len() {
                        break;
                    }
                    let res = run_one_scenario(
                        spec,
                        &scenarios_ref[idx],
                        src_ref,
                        base_ref,
                        path_ref,
                        parts_ref,
                        lib_ref,
                        sigs_ref,
                    );
                    local.push(res);
                }
                local
            }));
        }
        let mut all = Vec::with_capacity(scenarios.len());
        for h in handles {
            all.extend(h.join().expect("sweep worker panicked"));
        }
        all
    });
    results.sort_by_key(|r| r.index);

    Ok(SweepReport {
        name: spec.name.clone(),
        circuit: spec.circuit.display().to_string(),
        targets: spec.vars.iter().map(|v| v.target.clone()).collect(),
        results,
    })
}

/// Load a `.sweep.toml` file from disk and execute it.
///
/// # Errors
/// Returns [`SweepError`] on I/O, parse, validation, or load failure.
pub fn run_sweep_file(path: &Path, options: &RunOptions) -> Result<SweepReport, SweepError> {
    let src = fs::read_to_string(path).map_err(|source| SweepError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let spec = SweepSpec::from_toml(&src)?;
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
    run_sweep(&spec, base_dir, options)
}
