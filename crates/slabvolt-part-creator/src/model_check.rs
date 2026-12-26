//! "Check model" for the desktop part creator: the same steps as
//! `slabvolt part check --model` (export the testbench, run Slabvolt, and
//! compare with external ngspice within 1 % of span, or report that the
//! oracle was skipped).

use std::path::Path;

use slabvolt_analog::{analysis, netlist};
use slabvolt_netlist::spice::{self, Analysis};
use slabvolt_parts::creator::export::ngspice_variant;
use slabvolt_parts::creator::export_deck;

/// Signal values from one Slabvolt or ngspice run, keyed by lower-case name.
type Signals = Vec<(String, Vec<f64>)>;

/// Sample times of a transient run (empty for an operating point).
type Trace = (Vec<f64>, Signals);

fn slabvolt_signals(deck_text: &str) -> Result<Trace, String> {
    let deck = spice::parse_str(deck_text).map_err(|e| e.to_string())?;
    let mut built = netlist::build(&deck).map_err(|e| e.to_string())?;
    let mut out = Signals::new();
    let mut times = Vec::new();
    for a in built.analyses.clone() {
        let opts = built.options.clone();
        match &a {
            Analysis::Op => {
                let op = analysis::operating_point(&mut built.circuit, &opts).map_err(|e| e.to_string())?;
                for (n, v) in op.names.iter().zip(&op.values) {
                    out.push((n.to_ascii_lowercase(), vec![*v]));
                }
            }
            Analysis::Tran { .. } => {
                let req = built.tran_request(&a).expect("tran");
                let w = analysis::transient(&mut built.circuit, &opts, &req).map_err(|e| e.to_string())?;
                times = w.x.clone();
                for (i, n) in w.names.iter().enumerate() {
                    out.push((n.to_ascii_lowercase(), w.columns[i].clone()));
                }
            }
            _ => {}
        }
    }
    Ok((times, out))
}

fn ngspice_program() -> Option<String> {
    let candidate = std::env::var("NGSPICE").unwrap_or_else(|_| "ngspice".into());
    std::process::Command::new(&candidate)
        .arg("-v")
        .output()
        .ok()
        .map(|_| candidate)
}

fn ngspice_version(program: &str) -> String {
    std::process::Command::new(program)
        .arg("-v")
        .output()
        .ok()
        .map(|o| {
            let text = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
            text.split_whitespace()
                .find(|w| w.starts_with("ngspice-"))
                .unwrap_or("ngspice")
                .to_owned()
        })
        .unwrap_or_else(|| "ngspice".into())
}

/// Runs ngspice on the deck and returns its signals (operating point or
/// transient columns).
fn ngspice_signals(program: &str, deck: &str, compare: &[String], work: &Path) -> Result<Trace, String> {
    let plain = ngspice_variant(deck);
    let tran = plain
        .lines()
        .any(|l| l.trim_start().to_ascii_lowercase().starts_with(".tran"));
    let mut text: String = plain
        .lines()
        .filter(|l| !l.trim().eq_ignore_ascii_case(".end"))
        .map(|l| format!("{l}\n"))
        .collect();
    let dat = work.join("ngspice.dat");
    if tran {
        text.push_str(&format!(
            ".control\nset wr_singlescale\nset wr_vecnames\nrun\nwrdata {} {}\n.endc\n.end\n",
            dat.display(),
            compare.join(" ")
        ));
    }
    let cir = work.join("ngspice.cir");
    std::fs::write(&cir, text).map_err(|e| format!("{}: {e}", cir.display()))?;
    let output = std::process::Command::new(program)
        .arg("-b")
        .arg(&cir)
        .current_dir(work)
        .output()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    let log = String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr);
    let _ = std::fs::write(work.join("ngspice.log"), &log);
    if !output.status.success() || log.contains("Simulation interrupted") || log.to_ascii_lowercase().contains("error:")
    {
        let tail: Vec<&str> = log.lines().rev().take(8).collect();
        return Err(format!(
            "ngspice failed: {}",
            tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
        ));
    }
    let mut out = Signals::new();
    let mut times = Vec::new();
    if tran {
        let data = std::fs::read_to_string(&dat).map_err(|e| format!("ngspice wrote no data: {e}"))?;
        let mut lines = data.lines();
        let header: Vec<String> = lines
            .next()
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_ascii_lowercase)
            .collect();
        let mut cols: Vec<Vec<f64>> = vec![Vec::new(); header.len()];
        for line in lines {
            for (i, v) in line.split_whitespace().enumerate() {
                if let (Some(c), Ok(x)) = (cols.get_mut(i), v.parse::<f64>()) {
                    c.push(x);
                }
            }
        }
        // wr_singlescale writes the scale once, then each vector.
        times = cols[0].clone();
        for (i, h) in header.iter().enumerate().skip(1) {
            out.push((h.clone(), cols[i].clone()));
        }
    } else {
        for line in log.lines() {
            let toks: Vec<&str> = line.split_whitespace().collect();
            if toks.len() == 2
                && let Ok(v) = toks[1].parse::<f64>()
                && toks[0].chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            {
                let name = toks[0].to_ascii_lowercase();
                let key = if name.ends_with("#branch") {
                    format!("i({})", name.trim_end_matches("#branch"))
                } else {
                    format!("v({name})")
                };
                out.push((key, vec![v]));
            }
        }
    }
    Ok((times, out))
}

/// Linear interpolation of `ys` (sampled at `xs`) at `x`, held at the ends.
fn interp(xs: &[f64], ys: &[f64], x: f64) -> f64 {
    let n = xs.len().min(ys.len());
    if n == 0 {
        return f64::NAN;
    }
    if x <= xs[0] {
        return ys[0];
    }
    if x >= xs[n - 1] {
        return ys[n - 1];
    }
    let i = xs[..n].partition_point(|&v| v <= x);
    let (x0, x1) = (xs[i - 1], xs[i]);
    if x1 == x0 {
        return ys[i];
    }
    ys[i - 1] + (ys[i] - ys[i - 1]) * (x - x0) / (x1 - x0)
}

/// Compares `signal` between Slabvolt and ngspice with the 1 %-of-span
/// rule of `ngspice_compare`: transients interpolate Slabvolt onto the
/// ngspice sample times; the span has a floor of `max(1e-3 * max|ref|,
/// 1e-12)`. Returns the worst error in percent of span.
fn compare(sv_t: &[f64], sv: &[f64], ng_t: &[f64], ng: &[f64]) -> f64 {
    if sv.is_empty() || ng.is_empty() {
        return f64::NAN;
    }
    let peak = ng.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    let floor = (1e-3 * peak).max(1e-12);
    if ng.len() == 1 || ng_t.is_empty() || sv_t.is_empty() {
        return (sv[sv.len() - 1] - ng[ng.len() - 1]).abs() / peak.max(floor) * 100.0;
    }
    let hi = ng.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let lo = ng.iter().copied().fold(f64::INFINITY, f64::min);
    let span = (hi - lo).max(floor);
    let mut worst = 0.0f64;
    for (t, r) in ng_t.iter().zip(ng) {
        let s = interp(sv_t, sv, *t);
        worst = worst.max((s - r).abs() / span * 100.0);
    }
    worst
}

/// The model check of one pack: export the deck, run Slabvolt, and run
/// ngspice when it is installed.
pub fn model_check(dir: &Path, lines: &mut Vec<String>) -> bool {
    let deck = match export_deck(dir, None) {
        Ok(d) => d,
        Err(e) => {
            lines.push(format!("model: skipped ({e})"));
            return true;
        }
    };
    let work = std::env::temp_dir().join(format!(
        "slabvolt-part-check-{}-{}",
        std::process::id(),
        dir.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    ));
    let _ = std::fs::create_dir_all(&work);
    let _ = std::fs::write(work.join("slabvolt.cir"), &deck.deck);
    for r in &deck.replacements {
        lines.push(format!("model: ngspice replacement: {}", r.replace('\n', " ; ")));
    }
    let (sv_t, sv) = match slabvolt_signals(&deck.deck) {
        Ok(s) => s,
        Err(e) => {
            lines.push(format!("model: FAIL Slabvolt could not run the testbench: {e}"));
            return false;
        }
    };
    lines.push(format!(
        "model: Slabvolt ran the testbench ({} signal(s)); decks in {}",
        sv.len(),
        work.display()
    ));
    if !deck.not_runnable.is_empty() {
        for n in &deck.not_runnable {
            lines.push(format!("model: not claimed ngspice-runnable: {n}"));
        }
    }
    let Some(program) = ngspice_program() else {
        lines.push("model: oracle skipped (ngspice not found on PATH or $NGSPICE)".into());
        return true;
    };
    lines.push(format!("model: oracle {}", ngspice_version(&program)));
    let (ng_t, ng) = match ngspice_signals(&program, &deck.deck, &deck.compare, &work) {
        Ok(s) => s,
        Err(e) => {
            lines.push(format!("model: FAIL {e}"));
            return false;
        }
    };
    let mut ok = true;
    for sig in &deck.compare {
        let key = sig.to_ascii_lowercase();
        let a = sv.iter().find(|(n, _)| *n == key).map(|(_, v)| v);
        let b = ng.iter().find(|(n, _)| *n == key).map(|(_, v)| v);
        match (a, b) {
            (Some(a), Some(b)) => {
                let err = compare(&sv_t, a, &ng_t, b);
                let pass = err.is_finite() && err <= 1.0;
                ok &= pass;
                lines.push(format!(
                    "model: {} {sig}: worst {:.4} % of span (band 1 %)",
                    if pass { "ok" } else { "FAIL" },
                    err
                ));
            }
            _ => {
                ok = false;
                lines.push(format!("model: FAIL {sig} missing from one of the runs"));
            }
        }
    }
    ok
}
