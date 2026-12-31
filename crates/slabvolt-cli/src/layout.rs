//! `slabvolt layout check|auto` — headless schematic layout metrics, lint, and auto-layout (L1, L2).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use slabvolt_circuit::{parse, save};
use slabvolt_components::analog::Library;
use slabvolt_parts::PartFile;
use slabvolt_ui::editor::palette::catalog;
use slabvolt_ui::layout::{
    AutoLayoutOptions, LayoutMetrics, LayoutReport, LintConfig, PartLookup, auto_layout, check_circuit,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Sub {
    Check,
    Auto,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OutFormat {
    Text,
    Json,
}

#[derive(Debug)]
struct Args {
    sub: Sub,
    file: PathBuf,
    parts: Vec<PathBuf>,
    out: Option<PathBuf>,
    grid: Option<f32>,
    format: OutFormat,
}

struct CombinedLookup {
    lib: Option<Library>,
}

impl PartLookup for CombinedLookup {
    fn part_file(&self, id: &str) -> Option<&PartFile> {
        self.lib
            .as_ref()
            .and_then(|l| l.get(id).map(|p| &p.part))
            .or_else(|| catalog().part_file(id))
    }
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let sub = match args.first().map(String::as_str) {
        Some("check") => Sub::Check,
        Some("auto") => Sub::Auto,
        Some(other) => return Err(format!("unknown layout subcommand '{other}' (expected check or auto)")),
        None => return Err("layout needs a subcommand: check or auto".into()),
    };
    let mut file: Option<PathBuf> = None;
    let mut parts: Vec<PathBuf> = Vec::new();
    let mut out: Option<PathBuf> = None;
    let mut grid: Option<f32> = None;
    let mut format = OutFormat::Text;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--parts" => {
                i += 1;
                let dir = args.get(i).ok_or("--parts needs a directory")?;
                parts.push(PathBuf::from(dir));
            }
            "--out" if sub == Sub::Auto => {
                i += 1;
                let p = args.get(i).ok_or("--out needs a file path")?;
                out = Some(PathBuf::from(p));
            }
            "--grid" if sub == Sub::Check => {
                i += 1;
                let raw = args.get(i).ok_or("--grid needs a positive number")?;
                let val: f32 = raw.parse().map_err(|_| format!("invalid --grid value '{raw}'"))?;
                if !val.is_finite() || val <= 0.0 {
                    return Err(format!("--grid must be positive, got '{raw}'"));
                }
                grid = Some(val);
            }
            "--format" => {
                i += 1;
                match args.get(i).map(String::as_str) {
                    Some("text") => format = OutFormat::Text,
                    Some("json") => format = OutFormat::Json,
                    Some(other) => return Err(format!("unknown --format '{other}' (expected text or json)")),
                    None => return Err("--format needs text or json".into()),
                }
            }
            "--json" => format = OutFormat::Json,
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument '{s}'"));
                }
                file = Some(PathBuf::from(s));
            }
        }
        i += 1;
    }

    let file = file.ok_or("give a circuit file (<FILE.circuit.toml>)")?;
    Ok(Args {
        sub,
        file,
        parts,
        out,
        grid,
        format,
    })
}

fn load_lookup(dirs: &[PathBuf]) -> Result<CombinedLookup, String> {
    if dirs.is_empty() {
        let default_dir = PathBuf::from("parts");
        let lib = if default_dir.is_dir() {
            Library::load_dirs(&[default_dir]).ok()
        } else {
            None
        };
        return Ok(CombinedLookup { lib });
    }
    let lib = Library::load_dirs(dirs).map_err(|e| format!("parts library: {e}"))?;
    Ok(CombinedLookup { lib: Some(lib) })
}

fn metrics_json(m: &LayoutMetrics) -> serde_json::Value {
    serde_json::json!({
        "crossings": m.crossings,
        "hops": m.hops,
        "bends": m.bends,
        "wire_length_grid": m.wire_length_grid,
        "wire_length_units": m.wire_length_units,
        "label_count": m.label_count,
        "net_label_count": m.net_label_count,
        "power_symbol_count": m.power_symbol_count,
        "ground_symbol_count": m.ground_symbol_count,
        "violation_count": m.violation_count,
    })
}

fn report_json(path: &Path, report: &LayoutReport) -> serde_json::Value {
    let violations: Vec<serde_json::Value> = report
        .violations
        .iter()
        .map(|v| serde_json::json!({ "code": v.code, "detail": v.detail }))
        .collect();
    serde_json::json!({
        "file": path.display().to_string(),
        "ok": report.is_clean(),
        "metrics": metrics_json(&report.metrics),
        "violations": violations,
    })
}

fn print_report_text(path: &Path, report: &LayoutReport) {
    let m = &report.metrics;
    println!(
        "{}: crossings={} hops={} bends={} length={:.1}g labels={} violations={}",
        path.display(),
        m.crossings,
        m.hops,
        m.bends,
        m.wire_length_grid,
        m.label_count,
        m.violation_count,
    );
    for v in &report.violations {
        println!("  {}", v.line());
    }
}

/// Entry point for `slabvolt layout check|auto`.
pub fn run(args: &[String]) -> ExitCode {
    let a = match parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            eprintln!("{}", crate::USAGE);
            return ExitCode::from(2);
        }
    };

    let src = match fs::read_to_string(&a.file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {}: {e}", a.file.display());
            return ExitCode::from(2);
        }
    };
    let circuit = match parse(&src) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {}: {e}", a.file.display());
            return ExitCode::from(2);
        }
    };
    let lookup = match load_lookup(&a.parts) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    match a.sub {
        Sub::Check => {
            let cfg = LintConfig { grid_step: a.grid };
            let (_sch, report) = match check_circuit(&circuit, Some(&lookup), &cfg) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("error: {}: {e}", a.file.display());
                    return ExitCode::from(2);
                }
            };
            match a.format {
                OutFormat::Text => print_report_text(&a.file, &report),
                OutFormat::Json => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&report_json(&a.file, &report)).unwrap_or_default()
                    );
                }
            }
            if report.is_clean() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Sub::Auto => {
            let opts = AutoLayoutOptions {
                measure_before: true,
                ..AutoLayoutOptions::default()
            };
            let res = match auto_layout(&circuit, &lookup, &opts) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("error: {}: {e}", a.file.display());
                    return ExitCode::from(2);
                }
            };
            let canonical = save(&res.file);
            if let Some(out_path) = &a.out {
                if let Err(e) = fs::write(out_path, &canonical) {
                    eprintln!("error: writing {}: {e}", out_path.display());
                    return ExitCode::from(2);
                }
                match a.format {
                    OutFormat::Text => {
                        if let Some(before) = &res.before {
                            println!(
                                "before: crossings={} bends={} length={:.1}g violations={}",
                                before.metrics.crossings,
                                before.metrics.bends,
                                before.metrics.wire_length_grid,
                                before.metrics.violation_count
                            );
                        }
                        print_report_text(out_path, &res.after);
                    }
                    OutFormat::Json => {
                        let payload = serde_json::json!({
                            "file": a.file.display().to_string(),
                            "out": out_path.display().to_string(),
                            "ok": res.after.is_clean(),
                            "before": res.before.as_ref().map(|b| metrics_json(&b.metrics)),
                            "after": metrics_json(&res.after.metrics),
                        });
                        println!("{}", serde_json::to_string_pretty(&payload).unwrap_or_default());
                    }
                }
            } else {
                match a.format {
                    OutFormat::Text => print!("{canonical}"),
                    OutFormat::Json => {
                        let payload = serde_json::json!({
                            "file": a.file.display().to_string(),
                            "ok": res.after.is_clean(),
                            "before": res.before.as_ref().map(|b| metrics_json(&b.metrics)),
                            "after": metrics_json(&res.after.metrics),
                            "toml": canonical,
                        });
                        println!("{}", serde_json::to_string_pretty(&payload).unwrap_or_default());
                    }
                }
            }
            if res.after.is_clean() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn layout_check_passes_on_blink_demo() {
        let blink = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../circuits/demos/blink.circuit.toml");
        let code = run(&s(&["check", "--format", "json", blink.to_str().expect("utf8")]));
        assert_eq!(code, ExitCode::SUCCESS);
    }

    #[test]
    fn layout_auto_writes_valid_clean_circuit() {
        let dimmer = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../circuits/demos/dimmer.circuit.toml");
        let out = std::env::temp_dir().join(format!("slabvolt-layout-auto-test-{}.circuit.toml", std::process::id()));
        let code = run(&s(&[
            "auto",
            "--out",
            out.to_str().expect("utf8"),
            dimmer.to_str().expect("utf8"),
        ]));
        assert_eq!(code, ExitCode::SUCCESS);
        let check_code = run(&s(&["check", "--grid", "4", out.to_str().expect("utf8")]));
        let _ = fs::remove_file(&out);
        assert_eq!(check_code, ExitCode::SUCCESS);
    }
}
