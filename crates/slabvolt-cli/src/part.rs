//! `slabvolt part`: the part creator command line (slice C1).
//!
//! ```text
//! slabvolt part new <dir> [--id ID] [--name NAME] [--category CAT] [--template resistor|capacitor|led|ic] [--license L]
//! slabvolt part check <pack|parts-dir> [--official|--personal] [--model] [--report FILE.md|FILE.toml]
//! slabvolt part fmt [--check] <pack|part.toml>...
//! slabvolt part import-spice <file> --out <dir> --id ID --license L --url URL --retrieved DATE [--name NAME] [--category CAT] [--subckt NAME|--model NAME] [--section NAME] [--personal]
//! slabvolt part export-spice <pack> [--out FILE.cir] [--op|--tran]
//! ```

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use slabvolt_analog::{analysis, netlist};
use slabvolt_netlist::spice::{self, Analysis};
use slabvolt_parts::creator::export::ngspice_variant;
use slabvolt_parts::creator::import::read_with_includes;
use slabvolt_parts::creator::{
    DeckAnalysis, ImportLicense, ImportRequest, ImportTarget, Mode, NewPack, Template, check_library, check_pack,
    default_mode, export_deck, format_part, import_spice, new_pack, pack_dir,
};
use slabvolt_parts::load_dir;

const USAGE: &str = "Usage:
  slabvolt part new <dir> [--id ID] [--name NAME] [--category CAT] [--template resistor|capacitor|led|ic] [--license L]
  slabvolt part check <pack|parts-dir> [--official|--personal] [--model] [--report FILE.md|FILE.toml]
  slabvolt part fmt [--check] <pack|part.toml>...
  slabvolt part import-spice <file> --out <dir> --id ID --license L --url URL --retrieved DATE [--name NAME] [--category CAT] [--subckt NAME|--model NAME] [--section NAME] [--personal]
  slabvolt part export-spice <pack> [--out FILE.cir] [--op|--tran]
  slabvolt part schema [--check [FILE]]";

/// Runs `slabvolt part ...`.
pub fn run(args: &[String]) -> ExitCode {
    let result = match args.first().map(String::as_str) {
        Some("new") => cmd_new(&args[1..]),
        Some("check") => cmd_check(&args[1..]),
        Some("fmt") => cmd_fmt(&args[1..]),
        Some("import-spice") => cmd_import(&args[1..]),
        Some("export-spice") => cmd_export(&args[1..]),
        Some("schema") => cmd_schema(&args[1..]),
        Some("--help" | "-h") | None => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Some(other) => Err(format!("unknown part command '{other}'\n{USAGE}")),
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Reads `--flag value` pairs; returns the value and removes both.
fn take_opt(args: &mut Vec<String>, flag: &str) -> Result<Option<String>, String> {
    if let Some(i) = args.iter().position(|a| a == flag) {
        if i + 1 >= args.len() {
            return Err(format!("{flag} needs a value"));
        }
        let v = args.remove(i + 1);
        args.remove(i);
        return Ok(Some(v));
    }
    Ok(None)
}

fn take_flag(args: &mut Vec<String>, flag: &str) -> bool {
    if let Some(i) = args.iter().position(|a| a == flag) {
        args.remove(i);
        true
    } else {
        false
    }
}

fn positional(args: &[String]) -> Result<Vec<String>, String> {
    if let Some(bad) = args.iter().find(|a| a.starts_with("--")) {
        return Err(format!("unknown option '{bad}'\n{USAGE}"));
    }
    Ok(args.to_vec())
}

fn mode_from(args: &mut Vec<String>, path: &Path) -> Result<Mode, String> {
    let official = take_flag(args, "--official");
    let personal = take_flag(args, "--personal");
    match (official, personal) {
        (true, true) => Err("--official and --personal cannot be combined".into()),
        (true, false) => Ok(Mode::Official),
        (false, true) => Ok(Mode::Personal),
        (false, false) => Ok(default_mode(path)),
    }
}

fn cmd_new(args: &[String]) -> Result<ExitCode, String> {
    let mut args = args.to_vec();
    let id = take_opt(&mut args, "--id")?;
    let name = take_opt(&mut args, "--name")?;
    let category = take_opt(&mut args, "--category")?;
    let template = take_opt(&mut args, "--template")?;
    let license = take_opt(&mut args, "--license")?.unwrap_or_else(|| "CC-BY-SA-4.0".into());
    let pos = positional(&args)?;
    let dir = PathBuf::from(pos.first().ok_or_else(|| format!("part new needs a folder\n{USAGE}"))?);
    let id = id.unwrap_or_else(|| {
        dir.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "new.part".into())
    });
    let template = match template {
        Some(t) => {
            Template::parse(&t).ok_or_else(|| format!("unknown template '{t}' (resistor, capacitor, led or ic)"))?
        }
        None => Template::Resistor,
    };
    let path = dir.join("part.toml");
    if path.exists() {
        return Err(format!("{} already exists; not overwriting it", path.display()));
    }
    let text = new_pack(&NewPack {
        id: id.clone(),
        name,
        category,
        template,
        license,
    });
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    println!("created {} ({id})", path.display());
    Ok(ExitCode::SUCCESS)
}

fn cmd_fmt(args: &[String]) -> Result<ExitCode, String> {
    let mut args = args.to_vec();
    let check = take_flag(&mut args, "--check");
    let pos = positional(&args)?;
    if pos.is_empty() {
        return Err(format!("part fmt needs a pack\n{USAGE}"));
    }
    let mut changed = 0;
    let mut files = Vec::new();
    for p in pos {
        let path = Path::new(&p);
        if path.is_dir() && !path.join("part.toml").is_file() {
            for (d, _) in load_dir(path).map_err(|e| e.to_string())? {
                files.push(d.join("part.toml"));
            }
        } else {
            files.push(pack_dir(path).join("part.toml"));
        }
    }
    for path in files {
        let path = path.as_path();
        let src = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let formatted = format_part(&src).map_err(|e| format!("{}: {e}", path.display()))?;
        if formatted != src {
            changed += 1;
            if check {
                println!("would reformat {}", path.display());
            } else {
                std::fs::write(path, formatted).map_err(|e| format!("{}: {e}", path.display()))?;
                println!("reformatted {}", path.display());
            }
        }
    }
    if check && changed > 0 {
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_import(args: &[String]) -> Result<ExitCode, String> {
    let mut args = args.to_vec();
    let out = take_opt(&mut args, "--out")?.ok_or("import-spice needs --out <dir>")?;
    let id = take_opt(&mut args, "--id")?.ok_or("import-spice needs --id <id>")?;
    let license = take_opt(&mut args, "--license")?.ok_or(
        "import-spice needs --license <licence> (or 'unknown': do not copy an unknown-licence model into the official tree)",
    )?;
    let url = take_opt(&mut args, "--url")?.ok_or("import-spice needs --url <source URL>")?;
    let retrieved = take_opt(&mut args, "--retrieved")?
        .ok_or("import-spice needs --retrieved <YYYY-MM-DD>, the date the file was retrieved")?;
    let name = take_opt(&mut args, "--name")?;
    let category = take_opt(&mut args, "--category")?;
    let subckt = take_opt(&mut args, "--subckt")?;
    let model = take_opt(&mut args, "--model")?;
    let section = take_opt(&mut args, "--section")?;
    let copyright = take_opt(&mut args, "--copyright")?;
    let fetch_hint = take_opt(&mut args, "--fetch-hint")?;
    let no_redistribute = take_flag(&mut args, "--no-redistribute");
    let personal = take_flag(&mut args, "--personal");
    let pos = positional(&args)?;
    let file = PathBuf::from(
        pos.first()
            .ok_or_else(|| format!("import-spice needs a SPICE file\n{USAGE}"))?,
    );
    if subckt.is_some() && model.is_some() {
        return Err("--subckt and --model cannot be combined".into());
    }
    let (bytes, includes) = read_with_includes(&file)?;
    let target = match model {
        Some(m) => ImportTarget::Model(m),
        None => ImportTarget::Subckt(subckt),
    };
    let file_name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let pack = import_spice(
        &bytes,
        &includes,
        &ImportRequest {
            file_name,
            lib_section: section,
            target,
            part_id: id.clone(),
            part_name: name.unwrap_or_else(|| id.clone()),
            category: category.unwrap_or_else(|| "ic/other".into()),
            license: ImportLicense {
                url,
                retrieved,
                license,
                redistributable: !no_redistribute,
                copyright,
                fetch_hint,
            },
            official: !personal,
        },
    )?;
    let dir = PathBuf::from(out);
    pack.write_to(&dir)?;
    for w in &pack.warnings {
        eprintln!("warning: {w}");
    }
    if let Some((original, stored)) = &pack.names {
        println!(
            "bound .subckt {original} (stored as {stored}) with {} port(s): {}",
            pack.ports.len(),
            pack.ports.join(" ")
        );
    }
    println!("sha256 {}", pack.sha256);
    println!("wrote {}", dir.join("part.toml").display());
    Ok(ExitCode::SUCCESS)
}

fn cmd_export(args: &[String]) -> Result<ExitCode, String> {
    let mut args = args.to_vec();
    let out = take_opt(&mut args, "--out")?;
    let op = take_flag(&mut args, "--op");
    let tran = take_flag(&mut args, "--tran");
    let pos = positional(&args)?;
    let pack = pos
        .first()
        .ok_or_else(|| format!("export-spice needs a pack\n{USAGE}"))?;
    let analysis = match (op, tran) {
        (true, true) => return Err("--op and --tran cannot be combined".into()),
        (true, false) => Some(DeckAnalysis::Op),
        (false, true) => Some(DeckAnalysis::Tran),
        _ => None,
    };
    let deck = export_deck(&pack_dir(Path::new(pack)), analysis)?;
    for r in &deck.replacements {
        eprintln!("note: ngspice replacement: {}", r.replace('\n', " ; "));
    }
    for n in &deck.not_runnable {
        eprintln!("warning: not claimed ngspice-runnable: {n}");
    }
    match out {
        Some(p) => {
            std::fs::write(&p, &deck.deck).map_err(|e| format!("{p}: {e}"))?;
            eprintln!("wrote {p}");
        }
        None => print!("{}", deck.deck),
    }
    Ok(ExitCode::SUCCESS)
}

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
fn model_check(dir: &Path, lines: &mut Vec<String>) -> bool {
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

fn cmd_check(args: &[String]) -> Result<ExitCode, String> {
    let mut args = args.to_vec();
    let model = take_flag(&mut args, "--model");
    let report = take_opt(&mut args, "--report")?;
    let probe = args.iter().find(|a| !a.starts_with("--")).cloned();
    let path = PathBuf::from(probe.ok_or_else(|| format!("part check needs a pack or parts folder\n{USAGE}"))?);
    let mode = mode_from(&mut args, &path)?;
    let pos = positional(&args)?;
    if pos.len() > 1 {
        return Err("part check takes one pack or parts folder".into());
    }
    if !path.exists() {
        return Err(format!("{} does not exist", path.display()));
    }
    let single = path.join("part.toml").is_file() || path.file_name().is_some_and(|n| n == "part.toml");
    let mut text = String::new();
    let mut failed = false;
    let mut dirs: Vec<PathBuf> = Vec::new();
    if single {
        let r = check_pack(&path, mode);
        text.push_str(&r.render());
        failed |= !r.passed();
        dirs.push(pack_dir(&path));
    } else {
        let r = check_library(&path, mode)?;
        text.push_str(&r.render());
        failed |= !r.passed();
        for (d, _) in load_dir(&path).map_err(|e| e.to_string())? {
            dirs.push(d);
        }
    }
    if model {
        for d in &dirs {
            let mut lines = Vec::new();
            let ok = model_check(d, &mut lines);
            failed |= !ok;
            let id = d
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            text.push_str(&format!("check model {id}:\n"));
            for l in lines {
                text.push_str(&format!("  - {l}\n"));
            }
        }
    }
    print!("{text}");
    if let Some(report) = report {
        let body = if report.ends_with(".toml") {
            let escaped = text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
            format!(
                "mode = \"{}\"\npassed = {}\nreport = \"{escaped}\"\n",
                mode.name(),
                !failed
            )
        } else {
            format!("# Part check report\n\n```text\n{text}```\n")
        };
        std::fs::write(&report, body).map_err(|e| format!("{report}: {e}"))?;
        eprintln!("wrote report {report}");
    }
    Ok(if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

/// `slabvolt part schema [--check [FILE]]`: print the JSON Schema for
/// `part.toml`, or with `--check` compare a schema file (default
/// `docs/schema/part.schema.json`) with the one generated from the loader.
fn cmd_schema(args: &[String]) -> Result<ExitCode, String> {
    use slabvolt_parts::schema::{SCHEMA_PATH, part_toml_schema};
    use std::io::Write;
    let generated = part_toml_schema();
    match args {
        [] => {
            std::io::stdout()
                .write_all(generated.as_bytes())
                .map_err(|e| format!("writing the schema: {e}"))?;
            Ok(ExitCode::SUCCESS)
        }
        [flag] if flag == "--check" => check_schema(Path::new(SCHEMA_PATH), &generated),
        [flag, file] if flag == "--check" => check_schema(Path::new(file), &generated),
        _ => Err(format!("part schema takes --check and an optional file\n{USAGE}")),
    }
}

fn check_schema(file: &Path, generated: &str) -> Result<ExitCode, String> {
    let on_disk = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    if on_disk == generated {
        eprintln!("{} matches the loader types", file.display());
        Ok(ExitCode::SUCCESS)
    } else {
        Err(format!(
            "{} is out of date; regenerate it with `slabvolt part schema > {}`",
            file.display(),
            file.display()
        ))
    }
}
