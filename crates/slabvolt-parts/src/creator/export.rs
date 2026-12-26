// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Export of a self-contained testbench deck for a pack, runnable by
//! Slabvolt and by ngspice unchanged.

use std::fmt::Write as _;
use std::path::Path;

use super::validate::encrypted_reason;
use super::{read_part, toml_float};
use crate::PartFile;

/// Which analysis the exported deck runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeckAnalysis {
    /// `.op`: the operating point.
    Op,
    /// `.tran`: a short transient (1 ms, 10 µs steps).
    Tran,
}

impl DeckAnalysis {
    /// `op` or `tran`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Op => "op",
            Self::Tran => "tran",
        }
    }
}

/// A deck plus the notes about how it was built.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportedDeck {
    /// The deck text.
    pub deck: String,
    /// Signals worth comparing between Slabvolt and ngspice.
    pub compare: Vec<String>,
    /// Replacements applied so ngspice accepts the deck.
    pub replacements: Vec<String>,
    /// Why the deck is not claimed ngspice-runnable, if so.
    pub not_runnable: Vec<String>,
}

fn param(part: &PartFile, key: &str, default: f64) -> f64 {
    part.analog_default(key).unwrap_or(default)
}

/// Terminal node names for a part, from `[analog] pins`. Names that
/// sanitise to the same SPICE node (such as `+` and `-`, both `_`) or to
/// ground (`0`) get a `_p<n>` suffix or a `p<n>` name, so distinct pins
/// stay on distinct nodes.
fn nodes(part: &PartFile) -> Vec<String> {
    let Some(a) = &part.analog else {
        return Vec::new();
    };
    let raw: Vec<String> = a
        .pins
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let name = part.pin(p).map_or(p.as_str(), |pin| pin.name.as_str());
            let clean: String = name
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            if clean.is_empty() || clean.chars().all(|c| c == '_') || clean == "0" {
                format!("p{}", i + 1)
            } else {
                clean
            }
        })
        .collect();
    raw.iter()
        .enumerate()
        .map(|(i, n)| {
            if raw.iter().filter(|m| *m == n).count() > 1 {
                format!("{n}_p{}", i + 1)
            } else {
                n.clone()
            }
        })
        .collect()
}

/// Builds a testbench deck for the pack in `dir`.
///
/// Primitive parts get a small fixture (a source and the device);
/// subcircuit parts get the library inlined and one `X` instance whose
/// supply ports (`power`/`ground` pins) are biased and whose other ports
/// are loaded with 1 MΩ to ground. Parts without `[analog]` (Rust models
/// such as the MCU) have no deck.
///
/// # Errors
/// When the pack cannot be read, has no analog model, names a missing or
/// encrypted model file, or uses a kind with no fixture.
pub fn export_deck(dir: &Path, analysis: Option<DeckAnalysis>) -> Result<ExportedDeck, String> {
    let (_, part) = read_part(dir)?;
    let id = part.part.id.clone();
    let Some(a) = &part.analog else {
        return Err(format!(
            "{id}: no [analog] section, so there is no SPICE deck (its behaviour is a Rust model)"
        ));
    };
    let mut replacements = Vec::new();
    let mut not_runnable = Vec::new();
    let mut body = String::new();
    let n = nodes(&part);
    let node = |i: usize| n.get(i).cloned().unwrap_or_else(|| format!("p{}", i + 1));
    let mut compare = Vec::new();

    match a.kind.as_str() {
        "resistor" | "potentiometer" => {
            let r = param(&part, "resistance", 1000.0);
            let _ = writeln!(body, "V1 in 0 DC 1");
            let _ = writeln!(body, "R1 in out {}", toml_float(r));
            let _ = writeln!(body, "R2 out 0 {}", toml_float(r));
            compare.push("v(out)".into());
        }
        "capacitor" => {
            let c = param(&part, "capacitance", 1e-6);
            let esr = param(&part, "esr", 0.0);
            let esl = param(&part, "esl", 0.0);
            let _ = writeln!(body, "V1 in 0 PULSE(0 1 0 1n 1n 1 2)");
            let _ = writeln!(body, "R1 in out 1k");
            if esr > 0.0 || esl > 0.0 {
                let mut extra = String::new();
                if esr > 0.0 {
                    let _ = write!(extra, " esr={}", toml_float(esr));
                }
                if esl > 0.0 {
                    let _ = write!(extra, " esl={}", toml_float(esl));
                }
                let _ = writeln!(body, "C1 out 0 {}{extra}", toml_float(c));
                let mut plain = String::from("C1 out cx ");
                plain.push_str(&toml_float(c));
                let mut prev = "cx";
                if esr > 0.0 {
                    let _ = write!(plain, "\nRESR cx cesr {}", toml_float(esr));
                    prev = "cesr";
                }
                if esl > 0.0 {
                    let _ = write!(plain, "\nLESL {prev} 0 {}", toml_float(esl));
                } else {
                    let _ = write!(plain, "\nVSHORT {prev} 0 0");
                }
                replacements.push(format!("C1 out 0 {}{extra} => {plain}", toml_float(c)));
            } else {
                let _ = writeln!(body, "C1 out 0 {}", toml_float(c));
            }
            compare.push("v(out)".into());
        }
        "inductor" => {
            let l = param(&part, "inductance", 1e-3);
            let rser = param(&part, "rser", 0.0);
            let _ = writeln!(body, "V1 in 0 PULSE(0 1 0 1n 1n 1 2)");
            let _ = writeln!(body, "R1 in out 100");
            if rser > 0.0 {
                let _ = writeln!(body, "L1 out 0 {} rser={}", toml_float(l), toml_float(rser));
                replacements.push(format!(
                    "L1 out 0 {} rser={} => L1 out lr {}\nRL1 lr 0 {}",
                    toml_float(l),
                    toml_float(rser),
                    toml_float(l),
                    toml_float(rser)
                ));
            } else {
                let _ = writeln!(body, "L1 out 0 {}", toml_float(l));
            }
            compare.push("v(out)".into());
        }
        "diode" | "led" => {
            let _ = writeln!(body, "V1 in 0 DC 5");
            let _ = writeln!(body, "R1 in a 1k");
            let _ = writeln!(body, "D1 a 0 DMOD");
            let keys: &[&str] = if a.kind == "led" {
                &["is", "n", "rs", "cjo", "vf", "if", "wavelength", "eqe"]
            } else {
                &["is", "n", "rs", "cjo", "vj", "bv", "ibv", "tt"]
            };
            let mut params = Vec::new();
            for k in keys {
                if let Some(v) = part.analog_default(k) {
                    params.push(format!("{k}={}", toml_float(v)));
                }
            }
            let list = params.join(" ");
            if a.kind == "led" {
                let _ = writeln!(body, ".model DMOD led({list})");
                let plain: Vec<String> = ["is", "n", "rs", "cjo"]
                    .iter()
                    .filter_map(|k| part.analog_default(k).map(|v| format!("{k}={}", toml_float(v))))
                    .collect();
                replacements.push(format!("led({list}) => d({})", plain.join(" ")));
            } else {
                let _ = writeln!(body, ".model DMOD d({list})");
            }
            compare.push("v(a)".into());
        }
        "npn" | "pnp" => {
            let sign = if a.kind == "npn" { "" } else { "-" };
            let _ = writeln!(body, "VCC vcc 0 DC {sign}5");
            let _ = writeln!(body, "RC vcc c 1k");
            let _ = writeln!(body, "VBB vbb 0 DC {sign}5");
            let _ = writeln!(body, "RB vbb b 470k");
            let _ = writeln!(body, "Q1 c b 0 QMOD");
            let mut params = Vec::new();
            for (k, p) in &a.params {
                if let Some(v) = p.spec().typical() {
                    params.push(format!("{k}={}", toml_float(v)));
                }
            }
            let _ = writeln!(body, ".model QMOD {}({})", a.kind, params.join(" "));
            compare.push("v(c)".into());
        }
        "nmos" | "pmos" => {
            let sign = if a.kind == "nmos" { "" } else { "-" };
            let _ = writeln!(body, "VDD vdd 0 DC {sign}5");
            let _ = writeln!(body, "RD vdd d 1k");
            let _ = writeln!(body, "VGG g 0 DC {sign}5");
            let _ = writeln!(body, "M1 d g 0 0 MMOD");
            let mut params = Vec::new();
            for (k, p) in &a.params {
                if let Some(v) = p.spec().typical() {
                    params.push(format!("{k}={}", toml_float(v)));
                }
            }
            let _ = writeln!(body, ".model MMOD {}({})", a.kind, params.join(" "));
            compare.push("v(d)".into());
        }
        "switch" => {
            let ron = param(&part, "ron", 0.1);
            let _ = writeln!(body, "V1 in 0 DC 1");
            let _ = writeln!(body, "R1 in out {}", toml_float(ron));
            let _ = writeln!(body, "R2 out 0 1k");
            compare.push("v(out)".into());
        }
        "subckt" => {
            let file = a.file.as_deref().unwrap_or("");
            let sub = a.subckt.as_deref().unwrap_or("");
            let bytes = std::fs::read(dir.join(file)).map_err(|e| {
                format!(
                    "{id}: analog.file {file} is missing (expected {}): {e}",
                    dir.join(file).display()
                )
            })?;
            if let Some(reason) = encrypted_reason(&bytes) {
                return Err(format!("{id}: analog file {file} looks encrypted or binary: {reason}"));
            }
            let base = dir.join(file).parent().map(Path::to_path_buf).unwrap_or_default();
            let lib = inline_includes(&base, file, &bytes, &mut not_runnable, 0)?;
            let _ = writeln!(body, "* library {file}");
            body.push_str(lib.trim_end());
            body.push('\n');
            let pins: Vec<_> = a.pins.iter().map(|p| part.pin(p)).collect();
            let mut conns = Vec::new();
            let mut supplies = 0;
            let mut loads = Vec::new();
            for (i, pin) in pins.iter().enumerate() {
                let nd = node(i);
                let kind = pin.and_then(|p| p.kind.as_deref()).unwrap_or("");
                let name = pin.map(|p| p.name.to_ascii_lowercase()).unwrap_or_default();
                if kind == "ground" || matches!(name.as_str(), "gnd" | "vss") {
                    conns.push("0".to_owned());
                } else {
                    // Regulators mark their output `kind = "power"` too, so an
                    // output (by kind or by an "out" name) is loaded, not driven.
                    let output = kind == "output" || name.contains("out");
                    let supply = name.starts_with("vcc")
                        || name.starts_with("vdd")
                        || name == "vin"
                        || (kind == "power" && !output);
                    if supply {
                        supplies += 1;
                        let _ = writeln!(body, "V{supplies} {nd} 0 DC 5");
                    } else {
                        loads.push(nd.clone());
                    }
                    conns.push(nd);
                }
            }
            for (i, l) in loads.iter().enumerate() {
                let _ = writeln!(body, "RLOAD{} {l} 0 1meg", i + 1);
            }
            let mut params = Vec::new();
            for (k, p) in &a.params {
                if let Some(v) = p.spec().typical() {
                    params.push(format!("{k}={}", toml_float(v)));
                }
            }
            let extra = if params.is_empty() {
                String::new()
            } else {
                format!(" params: {}", params.join(" "))
            };
            let _ = writeln!(body, "X1 {} {sub}{extra}", conns.join(" "));
            for (i, conn) in conns.iter().enumerate() {
                let nd = node(i);
                if conn != "0" && !compare.contains(&format!("v({nd})")) {
                    compare.push(format!("v({nd})"));
                }
            }
            if supplies == 0 {
                not_runnable.push(format!(
                    "{id}: no supply pin (kind 'power') found, so the fixture has no source"
                ));
            }
        }
        other => {
            return Err(format!("{id}: no testbench fixture for analog kind '{other}' yet"));
        }
    }

    let analysis = analysis.unwrap_or(match a.kind.as_str() {
        "capacitor" | "inductor" => DeckAnalysis::Tran,
        _ => DeckAnalysis::Op,
    });
    let mut deck = format!("* Slabvolt part creator testbench for {id}\n");
    let _ = writeln!(deck, "* compare: {}", compare.join(" "));
    for r in &replacements {
        let _ = writeln!(deck, "* ngspice-replace: {}", r.replace('\n', "\\n"));
    }
    deck.push_str(&body);
    match analysis {
        DeckAnalysis::Op => deck.push_str(".op\n"),
        DeckAnalysis::Tran => deck.push_str(".tran 10u 1m\n"),
    }
    deck.push_str(".end\n");
    Ok(ExportedDeck {
        deck,
        compare,
        replacements,
        not_runnable,
    })
}

/// Library text with `.include` files inlined (relative to the library).
/// Deepest `.include` nesting the exporter follows (cycles stop here).
const MAX_INCLUDE_DEPTH: usize = 16;

/// `base` is the folder that holds `file`; nested includes resolve
/// relative to the folder of the file that names them.
fn inline_includes(
    base: &Path,
    file: &str,
    bytes: &[u8],
    notes: &mut Vec<String>,
    depth: usize,
) -> Result<String, String> {
    let text = String::from_utf8_lossy(bytes).into_owned();
    let mut out = String::new();
    for line in text.lines() {
        let lower = line.trim_start().to_ascii_lowercase();
        if lower.starts_with(".include") || lower.starts_with(".inc ") {
            let arg = line
                .split_whitespace()
                .nth(1)
                .unwrap_or("")
                .trim_matches(['\'', '"'])
                .to_owned();
            let path = base.join(&arg);
            let inc = std::fs::read(&path)
                .map_err(|e| format!("{file}: .include {arg} is missing (expected {}): {e}", path.display()))?;
            if let Some(reason) = encrypted_reason(&inc) {
                return Err(format!("{file}: included {arg} looks encrypted or binary: {reason}"));
            }
            let _ = writeln!(out, "* begin .include {arg}");
            if depth + 1 > MAX_INCLUDE_DEPTH {
                return Err(format!("{file}: .include {arg}: includes nested too deeply (a cycle?)"));
            }
            let next_base = path.parent().map(Path::to_path_buf).unwrap_or_default();
            out.push_str(inline_includes(&next_base, &arg, &inc, notes, depth + 1)?.trim_end());
            let _ = writeln!(out, "\n* end .include {arg}");
            continue;
        }
        if lower.starts_with(".lib") || lower.starts_with(".endl") {
            notes.push(format!(
                "{file}: '{line}' is a .lib section card ngspice and Slabvolt read differently"
            ));
        }
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

/// Applies the deck's `* ngspice-replace:` lines, as
/// `scripts/gen-ngspice-golden.sh` does, for the external ngspice run.
pub fn ngspice_variant(deck: &str) -> String {
    let reps: Vec<(String, String)> = deck
        .lines()
        .filter_map(|l| l.strip_prefix("* ngspice-replace: "))
        .filter_map(|r| r.split_once(" => "))
        .map(|(f, t)| (f.to_owned(), t.replace("\\n", "\n")))
        .collect();
    let mut out = String::new();
    for line in deck.lines() {
        if line.starts_with('*') {
            out.push_str(line);
        } else {
            let mut l = line.to_owned();
            for (from, to) in &reps {
                l = l.replace(from.as_str(), to);
            }
            out.push_str(&l);
        }
        out.push('\n');
    }
    out
}
