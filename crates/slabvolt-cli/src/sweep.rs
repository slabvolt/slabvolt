//! `slabvolt sweep [run] <file.sweep.toml>`: run a headless deterministic scenario sweep (S1, #141).

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use slabvolt_sweep::{RunOptions, format_csv, format_json, format_junit, format_text, run_sweep_file};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Text,
    Csv,
    Json,
    Junit,
}

#[derive(Debug)]
struct Args {
    file: PathBuf,
    jobs: usize,
    parts: Vec<PathBuf>,
    format: OutputFormat,
    out: Option<PathBuf>,
    csv: Option<PathBuf>,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let rest = if args.first().map(String::as_str) == Some("run") {
        &args[1..]
    } else {
        args
    };
    let mut file: Option<PathBuf> = None;
    let mut jobs = 0usize;
    let mut parts: Vec<PathBuf> = Vec::new();
    let mut format = OutputFormat::Text;
    let mut out: Option<PathBuf> = None;
    let mut csv: Option<PathBuf> = None;

    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        let mut value = |what: &str| it.next().cloned().ok_or_else(|| format!("{arg} needs {what}"));
        match arg.as_str() {
            "--jobs" | "-j" => {
                let raw = value("a positive integer")?;
                jobs = raw.parse().map_err(|_| format!("invalid --jobs value '{raw}'"))?;
            }
            "--parts" => parts.push(PathBuf::from(value("a directory")?)),
            "--format" => {
                let raw = value("text, csv, json, or junit")?;
                format = match raw.to_ascii_lowercase().as_str() {
                    "text" => OutputFormat::Text,
                    "csv" => OutputFormat::Csv,
                    "json" => OutputFormat::Json,
                    "junit" => OutputFormat::Junit,
                    other => {
                        return Err(format!(
                            "unknown --format '{other}' (expected text, csv, json, or junit)"
                        ));
                    }
                };
            }
            "--out" | "-o" => out = Some(PathBuf::from(value("a file path")?)),
            "--csv" => csv = Some(PathBuf::from(value("a .csv file path")?)),
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s if file.is_none() => file = Some(PathBuf::from(s)),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }
    let file = file.ok_or_else(|| "missing sweep file (<FILE.sweep.toml>)".to_owned())?;
    if parts.is_empty() {
        parts.push(PathBuf::from("parts"));
    }
    Ok(Args {
        file,
        jobs,
        parts,
        format,
        out,
        csv,
    })
}

/// Entry point for `slabvolt sweep`.
pub fn run(args: &[String]) -> ExitCode {
    let parsed = match parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let opts = RunOptions {
        jobs: parsed.jobs,
        parts_dirs: parsed.parts,
    };
    let report = match run_sweep_file(&parsed.file, &opts) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let rendered = match parsed.format {
        OutputFormat::Text => format_text(&report),
        OutputFormat::Csv => format_csv(&report),
        OutputFormat::Json => format_json(&report),
        OutputFormat::Junit => format_junit(&report),
    };
    if let Some(out_path) = &parsed.out {
        if let Err(e) = fs::write(out_path, &rendered) {
            eprintln!("error: {}: {e}", out_path.display());
            return ExitCode::FAILURE;
        }
        eprintln!("wrote {}", out_path.display());
    } else {
        print!("{rendered}");
    }
    if let Some(csv_path) = &parsed.csv {
        let csv_text = format_csv(&report);
        if let Err(e) = fs::write(csv_path, &csv_text) {
            eprintln!("error: {}: {e}", csv_path.display());
            return ExitCode::FAILURE;
        }
        eprintln!("wrote {}", csv_path.display());
    }
    if report.all_passed() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
