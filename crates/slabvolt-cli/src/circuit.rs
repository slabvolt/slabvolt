//! `slabvolt circuit check`, `slabvolt circuit fmt`, and `slabvolt circuit diff` (RFC 0003, #136).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use slabvolt_circuit::diff::diff_circuits;
use slabvolt_circuit::erc::{CheckFinding, CheckSeverity, format_json_report, run_checks_with_parts};
use slabvolt_circuit::fs::{FsResolver, find_circuit_files, load_parts_dirs, read_text};
use slabvolt_circuit::library::{
    PartsIndex, check_firmware, check_parts, check_signals, normalize, rail_warnings, update_hashes,
};
use slabvolt_circuit::{CircuitError, CircuitFile, diagnostics, parse, parse_unchecked, save};

use crate::report::{self, Diagnostic, FileReport, Format, Json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sub {
    Check,
    Fmt,
    Diff,
}

#[derive(Debug)]
struct Args {
    sub: Sub,
    check: bool,
    /// Legacy ERC-only JSON output (existing --json flag).
    json: bool,
    format: Option<Format>,
    junit: Option<PathBuf>,
    update_hashes: bool,
    /// `--parts` folders, merged (default `parts`).
    parts: Vec<PathBuf>,
    paths: Vec<PathBuf>,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let sub = match args.first().map(String::as_str) {
        Some("check") => Sub::Check,
        Some("fmt") => Sub::Fmt,
        Some("diff") => Sub::Diff,
        Some(other) => {
            return Err(format!(
                "unknown circuit command '{other}' (expected check, fmt or diff)"
            ));
        }
        None => return Err("circuit needs a command (check, fmt or diff)".into()),
    };
    let mut a = Args {
        sub,
        check: false,
        json: false,
        format: None,
        junit: None,
        update_hashes: false,
        parts: Vec::new(),
        paths: Vec::new(),
    };
    let mut it = args[1..].iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--parts" if sub != Sub::Diff => a.parts.push(it.next().ok_or("--parts needs a directory")?.into()),
            "--json" if sub == Sub::Check => a.json = true,
            "--format" if sub == Sub::Check => a.format = Some(Format::parse(it.next())?),
            "--junit" if sub == Sub::Check => a.junit = Some(report::junit_path(it.next())?),
            "--check" if sub == Sub::Fmt => a.check = true,
            "--update-hashes" if sub == Sub::Fmt => a.update_hashes = true,
            "--json" if sub == Sub::Diff => a.json = true,
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s => a.paths.push(PathBuf::from(s)),
        }
    }
    if sub == Sub::Diff {
        if a.paths.len() != 2 {
            return Err("circuit diff needs exactly two circuit files: <a> <b>".into());
        }
        return Ok(a);
    }
    if a.paths.is_empty() {
        return Err("give at least one circuit file or directory".into());
    }
    if a.json && a.format.is_some() {
        return Err("--json cannot be combined with --format; use one of them".into());
    }
    report::guard_junit(a.junit.as_deref(), a.paths.iter().map(PathBuf::as_path))?;
    if a.parts.is_empty() {
        a.parts.push(PathBuf::from("parts"));
    }
    Ok(a)
}

/// Entry point for `slabvolt circuit ...`.
pub fn run(args: &[String]) -> ExitCode {
    let a = match parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            eprintln!("{}", crate::USAGE);
            return ExitCode::from(2);
        }
    };
    if a.sub == Sub::Diff {
        return diff_files(&a.paths[0], &a.paths[1], a.json);
    }
    let started = Instant::now();
    let setup = load_parts_dirs(&a.parts)
        .map_err(|e| format!("parts library: {e} (use --parts DIR)"))
        .and_then(|lib| find_circuit_files(&a.paths).map(|files| (lib, files)));
    let (lib, files) = match setup {
        Ok(v) => v,
        Err(e) => {
            let machine = a.format == Some(Format::Json) || a.junit.is_some();
            if a.junit.is_some() {
                for input in &a.paths {
                    if let Ok(found) = find_circuit_files(std::slice::from_ref(input))
                        && let Err(conflict) =
                            report::guard_junit(a.junit.as_deref(), found.iter().map(PathBuf::as_path))
                    {
                        eprintln!("error: {conflict}");
                        return ExitCode::from(2);
                    }
                }
            }
            if !machine {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
            let reports: Vec<FileReport> = a
                .paths
                .iter()
                .map(|p| {
                    let mut r = FileReport::new(p);
                    r.failed = true;
                    r.errors.push(Diagnostic::general("circuit.setup", e.clone()));
                    r
                })
                .collect();
            if a.format != Some(Format::Json) {
                eprintln!("error: {e}");
            }
            return emit_reports(&a, &reports, started, None);
        }
    };

    if a.format == Some(Format::Json) || a.junit.is_some() {
        if let Err(e) = report::guard_junit(a.junit.as_deref(), files.iter().map(PathBuf::as_path)) {
            eprintln!("error: {e}");
            eprintln!("{}", crate::USAGE);
            return ExitCode::from(2);
        }
        let mut reports = Vec::with_capacity(files.len());
        let mut legacy: Vec<(String, Vec<CheckFinding>)> = Vec::new();
        for f in &files {
            let file_started = Instant::now();
            let mut r = check_file_report(f, &lib);
            r.elapsed = file_started.elapsed();
            if a.format != Some(Format::Json) {
                if a.json {
                    legacy.push((f.display().to_string(), check_file_collect(f, &lib).1));
                } else {
                    print_check(&r, f);
                }
            }
            reports.push(r);
        }
        let legacy_json = if a.json {
            let refs: Vec<(&str, &[CheckFinding])> = legacy.iter().map(|(p, fs)| (p.as_str(), fs.as_slice())).collect();
            Some(if legacy.is_empty() {
                "[]\n".to_owned()
            } else {
                format_json_report(&refs)
            })
        } else {
            None
        };
        return emit_reports(&a, &reports, started, legacy_json);
    }

    if files.is_empty() {
        if a.json {
            println!("[]");
        } else {
            eprintln!("no circuit files found");
        }
        return ExitCode::SUCCESS;
    }

    if a.sub == Sub::Check && a.json {
        let mut failed = 0usize;
        let mut collected: Vec<(String, Vec<CheckFinding>)> = Vec::with_capacity(files.len());
        for f in &files {
            let (ok, findings) = check_file_collect(f, &lib);
            if !ok {
                failed += 1;
            }
            collected.push((f.display().to_string(), findings));
        }
        let refs: Vec<(&str, &[CheckFinding])> = collected.iter().map(|(p, fs)| (p.as_str(), fs.as_slice())).collect();
        print!("{}", format_json_report(&refs));
        return if failed > 0 {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        };
    }

    let mut failed = 0usize;
    for f in &files {
        let ok = match a.sub {
            Sub::Check => check_file(f, &lib),
            Sub::Fmt => fmt_file(f, &lib, &a),
            Sub::Diff => unreachable!(),
        };
        if !ok {
            failed += 1;
        }
    }
    let verb = if a.sub == Sub::Check { "checked" } else { "formatted" };
    if failed > 0 {
        eprintln!("error: {failed} of {} circuit file(s) failed", files.len());
        ExitCode::FAILURE
    } else {
        eprintln!("{verb} {} circuit file(s)", files.len());
        ExitCode::SUCCESS
    }
}

fn diff_files(before_path: &Path, after_path: &Path, json: bool) -> ExitCode {
    let load = |p: &Path| {
        let src = read_text(p).map_err(|e| e.with_path(p))?;
        parse(&src).map_err(|e| e.with_path(p))
    };
    let before = match load(before_path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let after = match load(after_path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let diff = diff_circuits(&before, &after);
    if json {
        print!("{}", diff.to_json_pretty());
    } else {
        println!("{}", diff.format_human());
    }
    ExitCode::SUCCESS
}

fn report(path: &Path, errors: Vec<CircuitError>) -> bool {
    let ok = errors.is_empty();
    for e in errors {
        eprintln!("{}", e.with_path(path));
    }
    ok
}

fn check_file_collect(path: &Path, lib: &PartsIndex) -> (bool, Vec<CheckFinding>) {
    let src = match read_text(path) {
        Ok(s) => s,
        Err(e) => {
            return (
                false,
                vec![CheckFinding {
                    id: "circuit.schema",
                    severity: CheckSeverity::Error,
                    components: Vec::new(),
                    nets: Vec::new(),
                    message: e.with_path(path).to_string(),
                    citation: None,
                }],
            );
        }
    };
    let file = match parse_unchecked(&src) {
        Ok(f) => f,
        Err(e) => {
            return (
                false,
                vec![CheckFinding {
                    id: "circuit.schema",
                    severity: CheckSeverity::Error,
                    components: Vec::new(),
                    nets: Vec::new(),
                    message: e.with_path(path).to_string(),
                    citation: None,
                }],
            );
        }
    };
    let mut errors = diagnostics(&src, &file);
    errors.extend(check_parts(&src, &file, lib));
    errors.extend(check_signals(&src, &file, lib));
    errors.extend(check_firmware(&src, &file, &FsResolver::for_file(path)));
    errors.sort_by_key(|e| (e.line, e.column));
    if !errors.is_empty() {
        let findings = errors
            .into_iter()
            .map(|e| CheckFinding {
                id: "circuit.schema",
                severity: CheckSeverity::Error,
                components: Vec::new(),
                nets: Vec::new(),
                message: e.with_path(path).to_string(),
                citation: None,
            })
            .collect();
        return (false, findings);
    }
    let findings = run_checks_with_parts(&file, lib.parts_map(), None);
    let has_err = findings.iter().any(|f| f.severity == CheckSeverity::Error);
    (!has_err, findings)
}

/// Collect the same diagnostics as the text output, with source positions.
fn check_file_report(path: &Path, lib: &PartsIndex) -> FileReport {
    let mut r = FileReport::new(path);
    let parsed = read_text(path).and_then(|src| {
        let file = parse_unchecked(&src)?;
        Ok((src, file))
    });
    let (src, file) = match parsed {
        Ok(v) => v,
        Err(e) => {
            r.failed = true;
            r.errors.push(Diagnostic::circuit(&e));
            return r;
        }
    };
    let mut errors = diagnostics(&src, &file);
    errors.extend(check_parts(&src, &file, lib));
    errors.extend(check_signals(&src, &file, lib));
    errors.extend(check_firmware(&src, &file, &FsResolver::for_file(path)));
    errors.sort_by_key(|e| (e.line, e.column));
    if !errors.is_empty() {
        r.failed = true;
        r.errors = errors.iter().map(Diagnostic::circuit).collect();
        return r;
    }
    for w in rail_warnings(&file, lib) {
        let mut d = Diagnostic::general("circuit.rail", w);
        // Rail warnings start with the reference of the bench supply.
        if let Some((reference, _)) = d.message.split_once(": ")
            && let Some(c) = file.components.iter().find(|c| c.reference() == reference)
        {
            d.components.push(reference.to_owned());
            d = d.locate(&src, c.reference.span());
        }
        r.warnings.push(d);
    }
    for f in run_checks_with_parts(&file, lib.parts_map(), None) {
        let mut d = Diagnostic::general(f.id, f.message);
        d.components = f.components;
        d.nets = f.nets;
        d.citation = f.citation;
        if let Some(span) = finding_span(&file, &d) {
            d = d.locate(&src, span);
        }
        match f.severity {
            CheckSeverity::Error => {
                r.failed = true;
                r.errors.push(d);
            }
            CheckSeverity::Warning => r.warnings.push(d),
            CheckSeverity::Info => r.info.push(d),
        }
    }
    r
}

fn finding_span(file: &CircuitFile, d: &Diagnostic) -> Option<std::ops::Range<usize>> {
    d.components
        .iter()
        .find_map(|name| {
            file.components
                .iter()
                .find(|c| c.reference().eq_ignore_ascii_case(name))
                .map(|c| c.reference.span())
        })
        .or_else(|| {
            d.nets.iter().find_map(|name| {
                file.nets
                    .iter()
                    .find(|n| n.name().eq_ignore_ascii_case(name))
                    .map(|n| n.name.span())
            })
        })
}

/// Print a collected check report in the default text format.
fn print_check(r: &FileReport, path: &Path) {
    if r.errors.iter().any(|e| e.code == "circuit.schema") {
        for e in &r.errors {
            let error = match (e.line, e.column) {
                (Some(line), Some(column)) => CircuitError {
                    line,
                    column,
                    message: e.message.clone(),
                    path: None,
                },
                _ => CircuitError::general(e.message.clone()),
            };
            eprintln!("{}", error.with_path(path));
        }
        return;
    }
    for w in r.warnings.iter().filter(|w| w.code == "circuit.rail") {
        eprintln!("warning: {}: {}", path.display(), w.message);
    }
    // The ERC engine orders findings by severity: errors, warnings, then info.
    let erc = r
        .errors
        .iter()
        .map(|d| (CheckSeverity::Error, d))
        .chain(
            r.warnings
                .iter()
                .filter(|w| w.code != "circuit.rail")
                .map(|d| (CheckSeverity::Warning, d)),
        )
        .chain(r.info.iter().map(|d| (CheckSeverity::Info, d)));
    for (severity, f) in erc {
        eprintln!("{}: {}: [{}] {}", severity.as_str(), path.display(), f.code, f.message);
        if let Some(cite) = &f.citation {
            eprintln!("  citation: {cite}");
        }
    }
    if !r.failed {
        println!("ok  {}", path.display());
    }
}

fn emit_reports(a: &Args, reports: &[FileReport], started: Instant, legacy: Option<String>) -> ExitCode {
    let mut failed = reports.iter().filter(|r| r.failed).count() > 0;
    if let Some(path) = &a.junit
        && let Err(e) = report::write_junit(path, "circuit check", reports, started.elapsed())
    {
        eprintln!("error: {e}");
        failed = true;
        if a.format == Some(Format::Json) {
            // Keep the JSON status consistent with the exit code.
            print_check_json(reports, true);
            return ExitCode::FAILURE;
        }
    }
    if a.format == Some(Format::Json) {
        print_check_json(reports, failed);
    } else if a.json {
        if let Some(legacy) = legacy {
            print!("{legacy}");
        }
    } else if reports.is_empty() {
        eprintln!("no circuit files found");
    } else if !reports
        .iter()
        .any(|r| r.errors.iter().any(|e| e.code == "circuit.setup"))
    {
        let count = reports.iter().filter(|r| r.failed).count();
        if count > 0 {
            eprintln!("error: {count} of {} circuit file(s) failed", reports.len());
        } else {
            eprintln!("checked {} circuit file(s)", reports.len());
        }
    }
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn print_check_json(reports: &[FileReport], failed: bool) {
    let json = Json::obj(vec![
        ("schema_version", report::schema_version()),
        ("status", if failed { "error" } else { "ok" }.into()),
        (
            "files",
            Json::Array(reports.iter().map(FileReport::check_json).collect()),
        ),
    ]);
    print!("{}", json.render());
}

/// Every problem in one file; true when there are no schema or ERC errors.
fn check_file(path: &Path, lib: &PartsIndex) -> bool {
    let r = check_file_report(path, lib);
    print_check(&r, path);
    !r.failed
}

/// Canonical form for one file; true when it is (or now is) canonical.
fn fmt_file(path: &Path, lib: &PartsIndex, a: &Args) -> bool {
    let src = match read_text(path) {
        Ok(s) => s,
        Err(e) => return report(path, vec![e]),
    };
    let mut file = match parse_unchecked(&src) {
        Ok(f) => f,
        Err(e) => return report(path, vec![e]),
    };
    if a.update_hashes
        && let Err(e) = update_hashes(&src, &mut file, &FsResolver::for_file(path))
    {
        return report(path, vec![e]);
    }
    normalize(&mut file, Some(lib));
    let errors = diagnostics(&src, &file);
    if !errors.is_empty() {
        return report(path, errors);
    }
    let text = save(&file);
    if text == src {
        return true;
    }
    if a.check {
        println!("would reformat {}", path.display());
        return false;
    }
    match std::fs::write(path, text) {
        Ok(()) => {
            println!("formatted {}", path.display());
            true
        }
        Err(e) => report(path, vec![CircuitError::general(e.to_string())]),
    }
}
