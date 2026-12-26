//! `slabvolt circuit check`, `slabvolt circuit fmt`, and `slabvolt circuit diff` (RFC 0003).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use slabvolt_circuit::diff::diff_circuits;
use slabvolt_circuit::fs::{FsResolver, find_circuit_files, load_parts_dirs, read_text};
use slabvolt_circuit::library::{
    PartsIndex, check_firmware, check_parts, check_signals, normalize, rail_warnings, update_hashes,
};
use slabvolt_circuit::{CircuitError, diagnostics, parse, parse_unchecked, save};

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
    update_hashes: bool,
    json: bool,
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
        update_hashes: false,
        json: false,
        parts: Vec::new(),
        paths: Vec::new(),
    };
    let mut it = args[1..].iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--parts" if sub != Sub::Diff => a.parts.push(it.next().ok_or("--parts needs a directory")?.into()),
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
    let setup = load_parts_dirs(&a.parts)
        .map_err(|e| format!("parts library: {e} (use --parts DIR)"))
        .and_then(|lib| find_circuit_files(&a.paths).map(|files| (lib, files)));
    let (lib, files) = match setup {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    if files.is_empty() {
        eprintln!("no circuit files found");
        return ExitCode::SUCCESS;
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

/// Every problem in one file; true when there are none.
fn check_file(path: &Path, lib: &PartsIndex) -> bool {
    let src = match read_text(path) {
        Ok(s) => s,
        Err(e) => return report(path, vec![e]),
    };
    let file = match parse_unchecked(&src) {
        Ok(f) => f,
        Err(e) => return report(path, vec![e]),
    };
    let mut errors = diagnostics(&src, &file);
    errors.extend(check_parts(&src, &file, lib));
    errors.extend(check_signals(&src, &file, lib));
    errors.extend(check_firmware(&src, &file, &FsResolver::for_file(path)));
    errors.sort_by_key(|e| (e.line, e.column));
    let ok = report(path, errors);
    if ok {
        // Warnings do not fail the check.
        for w in rail_warnings(&file, lib) {
            eprintln!("warning: {}: {w}", path.display());
        }
        println!("ok  {}", path.display());
    }
    ok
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
