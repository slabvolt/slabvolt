//! Pack [[test]] bench runner (E6, #50; #215): slabvolt validate-parts <dir> --run.
//!
//! Each [[test]] of each pack names a bench circuit beside the pack. The
//! bench is built through the same circuit-file path as slabvolt run, with
//! the test's params applied to every placement of the part under test, and
//! expect.signal is read at the operating point (dc) or at `at` seconds
//! (tran). The reading must sit inside every stated bound: min, max and
//! typ +/- tol (relative to typ). Every failure names the part and the test.

use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;

use slabvolt_circuit::build::{build, corner};
use slabvolt_circuit::fs::{FsResolver, load_parts_dirs};
use slabvolt_circuit::library::PartsIndex;
use slabvolt_circuit::{CircuitFile, ParamValue};
use slabvolt_components::analog::{Env, Library};
use slabvolt_core::{SimTime, Stop};
use slabvolt_engine::Registry;
use slabvolt_instruments::{Probeable, Signal};
use slabvolt_parts::creator::Mode;
use slabvolt_parts::{PackTest, load_dir};

/// Outcome counts of a run.
#[derive(Debug, Default)]
pub struct Summary {
    pub passed: usize,
    pub failed: usize,
    pub missing: usize,
}

fn read_signal(b: &mut slabvolt_circuit::build::Built, name: &str) -> Result<f64, String> {
    let sig = Signal::from_str(name).map_err(|e| format!("signal '{name}': {e}"))?;
    b.session
        .sample(&sig)
        .map_err(|_| format!("the bench has no signal '{name}'"))
}

fn run_to(b: &mut slabvolt_circuit::build::Built, t: f64) -> Result<(), String> {
    let target = SimTime::from_secs_f64(t);
    while b.session.now() < target {
        match b.session.run_until(target).map_err(|e| e.to_string())? {
            Stop::Reached(_) | Stop::Breakpoint(_) | Stop::Host(_) => {}
            Stop::Requested(id) => {
                return Err(format!(
                    "engine {id:?} stopped the run at {:.6} ms",
                    b.session.now().as_secs_f64() * 1e3
                ));
            }
        }
    }
    b.session.commit().map_err(|e| e.to_string())?;
    Ok(())
}

/// Runs one bench and returns the reading.
fn simulate(
    pack_dir: &Path,
    parts: &PartsIndex,
    lib: &Arc<Library>,
    part_id: &str,
    t: &PackTest,
) -> Result<f64, String> {
    let path = pack_dir.join(&t.circuit);
    let src = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut file: CircuitFile = slabvolt_circuit::parse(&src).map_err(|e| e.with_path(&path).to_string())?;
    if !t.params.is_empty() {
        let mut placed = false;
        for c in file.components.iter_mut().filter(|c| c.part_id() == part_id) {
            placed = true;
            for (k, v) in &t.params {
                c.params.insert(k.clone(), ParamValue::Number(*v));
            }
        }
        if !placed {
            return Err(format!("the bench places no {part_id}, so its params apply to nothing"));
        }
    }
    if t.kind == "dc" && file.sim.uic {
        return Err(
            "a dc bench reads the operating point, but the bench starts from initial conditions ([sim] uic)".into(),
        );
    }
    let at = match t.kind.as_str() {
        "tran" => Some(
            t.at.filter(|a| a.is_finite() && *a >= 0.0)
                .ok_or("a tran bench needs 'at', the time in seconds at which to read the signal")?,
        ),
        _ => None,
    };
    let env = Env {
        temp_c: file.sim.temperature_c.unwrap_or(Env::default().temp_c),
        ..Env::default()
    };
    let mut reg = Registry::new();
    slabvolt_soc_esp32c3::register_all(&mut reg, Arc::clone(lib), corner(file.sim.corner), env);
    let res = FsResolver::for_file(&path);
    let mut b = build(&src, &file, parts, &reg, &res).map_err(|e| e.with_path(&path).to_string())?;
    if let Some(at) = at {
        run_to(&mut b, at)?;
    }
    read_signal(&mut b, &t.expect.signal)
}

/// Why reading violates the expected band, if it does.
fn outside(t: &PackTest, got: f64) -> Option<String> {
    let e = &t.expect;
    let unit = e.unit.as_deref().map(|u| format!(" {u}")).unwrap_or_default();
    let mut want = Vec::new();
    let mut bad = !got.is_finite();
    if let Some(min) = e.min {
        want.push(format!("min {min}"));
        bad |= got < min;
    }
    if let Some(max) = e.max {
        want.push(format!("max {max}"));
        bad |= got > max;
    }
    if let (Some(typ), Some(tol)) = (e.typ, e.tol) {
        want.push(format!("typ {typ} +/- {}", tol * 100.0) + " %");
        bad |= (got - typ).abs() > tol.abs() * typ.abs();
    } else if let Some(typ) = e.typ
        && e.min.is_none()
        && e.max.is_none()
    {
        want.push(format!("typ {typ}"));
        bad |= got != typ;
    }
    bad.then(|| format!("{} read {got}{unit}, expected {}", e.signal, want.join(", ")))
}

/// Runs every [[test]] of every pack under dir. Lines go to stdout for
/// passes and stderr for failures. In Mode::Official, any pack with no
/// [[test]] bench is reported as a failure.
pub fn run_all(dir: &Path, mode: Mode) -> Result<Summary, String> {
    let loaded = load_dir(dir).map_err(|e| e.to_string())?;
    let parts = load_parts_dirs(&[dir]).map_err(|e| format!("parts library: {e}"))?;
    let lib = Arc::new(Library::load_dirs(&[dir]).map_err(|e| format!("parts library: {e}"))?);
    let mut s = Summary::default();
    for (pack_dir, part) in &loaded {
        let id = &part.part.id;
        if part.tests.is_empty() && mode == Mode::Official {
            eprintln!("FAIL {id}: missing [[test]] smoke bench");
            s.missing += 1;
            s.failed += 1;
            continue;
        }
        for t in &part.tests {
            match simulate(pack_dir, &parts, &lib, id, t).and_then(|got| {
                let unit = t.expect.unit.as_deref().map(|u| format!(" {u}")).unwrap_or_default();
                outside(t, got).map_or(Ok(format!("{got}{unit}")), Err)
            }) {
                Ok(reading) => {
                    println!("pass {id} {} ({} = {reading})", t.name, t.expect.signal);
                    s.passed += 1;
                }
                Err(e) => {
                    eprintln!("FAIL {id} {}: {e}", t.name);
                    s.failed += 1;
                }
            }
        }
    }
    Ok(s)
}
