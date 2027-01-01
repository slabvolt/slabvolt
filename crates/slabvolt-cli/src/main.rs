//! `slabvolt` command-line runner.
//!
//! ```text
//! slabvolt run <netlist.cir> [--out results.csv] [--vcd waves.vcd] [--fst [waves.fst]] [--format text|json] [--junit FILE.xml]
//! slabvolt run <file.circuit.toml> [--format text|json] [--junit FILE.xml] [--until 10ms] [--step 10us] [--out FILE.csv] [--vcd FILE.vcd] [--fst [FILE.fst]] [--raw FILE.raw] [--log FILE.csv|FILE.vcd|FILE.fst|FILE.raw] [--uart] [--ohms] [--parts DIR]...
//! slabvolt validate-parts <parts-dir> [--run] [--official|--personal]
//! slabvolt part schema [--check [FILE]]
//! slabvolt bom <file.circuit.toml|demo> [--parts DIR]... [--out FILE] [--format csv|xlsx|html|json] [--xlsx FILE.xlsx] [--html FILE.html] [--checklist FILE.md]
//! slabvolt fab <file.circuit.toml|demo> [--parts DIR]... [--out DIR] [--footprints DIR]
//! slabvolt circuit check [--json | --format text|json] [--junit FILE.xml] [--parts DIR]... <file|dir>...
//! slabvolt circuit fmt [--check] [--update-hashes] [--parts DIR]... <file|dir>...
//! slabvolt circuit diff [--json] <a.circuit.toml> <b.circuit.toml>
//! ```
//!
//! Runs every analysis in a SPICE netlist (`.op`, `.dc` including nested
//! sweeps, `.ac`, `.tran`). Operating points are printed as a table; sweeps
//! and transients are written as CSV to `--out` (or standard output) and
//! optionally as a VCD file; `.ac` results are written as CSV with
//! magnitude and phase (degrees) columns.
//!
//! `run` on a circuit file (`*.circuit.toml`, RFC 0003) builds it through
//! the model registry, firmware included, and runs it headless: every
//! non-ground net voltage and every `[[probe]]` signal is sampled each
//! `--step` (default 10 us) until `--until` (default 10 ms) and written as
//! CSV (standard output unless `--out` or `--uart` is given) and optionally
//! VCD; `--uart` prints the MCU's UART0 text. ROM-booted firmware needs the
//! fetched ESP32-C3 ROM (`scripts/fetch-esp-rom-elfs.sh`).
//!
//! `validate-parts` walks a parts tree, parses every `part.toml`, runs the
//! loader consistency checks and the official-pack rules (format 1 with
//! `api`, capabilities this build runs, a `[symbol]`, CC-BY-SA-4.0 data and
//! artwork, an orderable variant unless `bom = false`, and the model and
//! bench files it names).
//!
//! `bom` builds a circuit file's bill of materials (a path, or a demo name
//! such as `dimmer` for `circuits/demos/dimmer.circuit.toml`): one line per
//! purchasable variant, picked by each component's value (a 10 kohm
//! resistor buys the 10 kohm variant), with MPN, supplier link and ZAR
//! snapshot; bench gear (`bom = false`) is left off. A component with no
//! matching variant is an error naming it. `--checklist` also writes a
//! Markdown build checklist whose power steps use the circuit's bench supply.
//!
//! `--parts DIR` may be given more than once (`run`, `bom` and `circuit`):
//! the folders are merged, and a part id declared twice is an error.
//!
//! `circuit check` parses circuit files (`*.circuit.toml`, RFC 0003; a
//! directory means every circuit file below it), and reports every structural,
//! parts-library, firmware-hash and signal problem (`[[probe]]` and
//! `[[instrument]]` signals must parse and resolve, RFC 0004) as
//! `file:line:column: message`.
//! `circuit fmt` rewrites files in canonical form (`--check` only reports
//! files that would change; `--update-hashes` recomputes firmware hashes).

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use slabvolt_analog::{analysis, netlist};
use slabvolt_netlist::spice::{self, Analysis};

mod availability;
mod circuit;
mod gdb;
mod layout;
mod pack;
mod pack_test_run;
mod part;
mod report;
mod run_circuit;
mod serve;
mod sweep;
mod themes;

const USAGE: &str = "Usage:
  slabvolt run <netlist.cir> [--format text|json] [--junit FILE.xml] [--out FILE.csv] [--vcd FILE.vcd] [--fst [FILE.fst]] [--raw FILE.raw]
  slabvolt run <FILE.circuit.toml> [--format text|json] [--junit FILE.xml] [--until 10ms] [--step 10us] [--out FILE.csv] [--vcd FILE.vcd] [--fst [FILE.fst]] [--raw FILE.raw] [--log FILE.csv|FILE.vcd|FILE.fst|FILE.raw] [--uart] [--ohms] [--parts DIR]...
  slabvolt validate-parts <parts-dir> [--run] [--official|--personal]
  slabvolt part schema [--check [FILE]]
  slabvolt bom <FILE.circuit.toml|demo> [--parts DIR]... [--out FILE] [--format csv|xlsx|html|json] [--xlsx FILE.xlsx] [--html FILE.html] [--checklist FILE.md]
  slabvolt bom check <FILE.circuit.toml|demo> [--qty N] [--offline] [--max-age 24h] [--cache FILE] [--bom-toml FILE] [--fx-file FILE] [--currency ZAR] [--out FILE.csv] [--fail-on-warn]
  slabvolt bom set <REF> --price R12.50 --supplier ID [--sku SKU] [--url URL] [--note TEXT] [--bom-toml FILE]
  slabvolt bom import <FILE.csv> [--bom-toml FILE]
  slabvolt parts <import|import-fx|export-cache> ...
  slabvolt fab <FILE.circuit.toml|demo> [--parts DIR]... [--out DIR] [--footprints DIR]
  slabvolt circuit check [--json | --format text|json] [--junit FILE.xml] [--parts DIR]... <FILE.circuit.toml|DIR>...
  slabvolt circuit fmt [--check] [--update-hashes] [--parts DIR]... <FILE.circuit.toml|DIR>...
  slabvolt circuit diff [--json] <A.circuit.toml> <B.circuit.toml>
  slabvolt layout check [--format text|json] [--grid STEP] [--parts DIR]... <FILE.circuit.toml>
  slabvolt layout auto [--out FILE] [--format text|json] [--parts DIR]... <FILE.circuit.toml>
  slabvolt part <new|check|fmt|import-spice|export-spice> ...
  slabvolt pack <PROJECT_DIR|FILE.circuit.toml> [--out FILE.slabvolt] [--parts DIR] [--name TITLE] [--share-url HTTPS_URL]
  slabvolt unpack [--list] [--force] <ARCHIVE.slabvolt|ARCHIVE.zip|DIR|file://...> [DEST_DIR]
  slabvolt gdb <FILE.circuit.toml|FILE.elf> [--port 3333] [--mcu REFDES] [--parts DIR]...
  slabvolt sweep [run] <FILE.sweep.toml> [--jobs N] [--parts DIR]... [--format text|csv|json|junit] [--out FILE] [--csv FILE.csv]
  slabvolt serve [FILE.circuit.toml] [--elf FILE.elf|FILE.bin] [--listen 127.0.0.1:0] [--unix PATH] [--rfc2217 127.0.0.1:0] [--raw-serial 127.0.0.1:0] [--pty] [--watch PATH] [--session-file PATH] [--paused]
  slabvolt themes <list|check> [FILE.toml]...
  slabvolt --version";

#[derive(Debug, Default)]
struct RunArgs {
    netlist: PathBuf,
    out: Option<PathBuf>,
    vcd: Option<PathBuf>,
    fst: Option<PathBuf>,
    raw: Option<PathBuf>,
    format: report::Format,
    junit: Option<PathBuf>,
}

fn parse_run(args: &[String]) -> Result<RunArgs, String> {
    let mut r = RunArgs::default();
    let mut it = args.iter().peekable();
    let mut netlist = None;
    let mut fst_default = false;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" | "-o" => r.out = Some(it.next().ok_or("--out needs a file name")?.into()),
            "--vcd" => r.vcd = Some(it.next().ok_or("--vcd needs a file name")?.into()),
            "--fst" => {
                // Accept `--fst FILE.fst` or bare `--fst` (defaults to <netlist>.fst).
                let take_value = match it.peek() {
                    Some(next) if !next.starts_with('-') => {
                        if netlist.is_some() {
                            true
                        } else {
                            // If netlist hasn't been seen yet, only consume `next` as the FST
                            // file when another positional argument follows for the netlist.
                            it.clone().skip(1).any(|arg| !arg.starts_with('-'))
                        }
                    }
                    _ => false,
                };
                if take_value {
                    r.fst = Some(PathBuf::from(it.next().expect("peeked")));
                    fst_default = false;
                } else {
                    fst_default = true;
                }
            }
            "--raw" => r.raw = Some(it.next().ok_or("--raw needs a file name")?.into()),
            "--format" => r.format = report::Format::parse(it.next())?,
            "--junit" => r.junit = Some(report::junit_path(it.next())?),
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s if netlist.is_none() => netlist = Some(PathBuf::from(s)),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }
    r.netlist = netlist.ok_or("missing netlist file")?;
    if fst_default && r.fst.is_none() {
        r.fst = Some(r.netlist.with_extension("fst"));
    }
    let others = std::iter::once(r.netlist.as_path()).chain(
        [&r.out, &r.vcd, &r.fst, &r.raw]
            .into_iter()
            .filter_map(|p| p.as_deref()),
    );
    report::guard_junit(r.junit.as_deref(), others)?;
    Ok(r)
}

/// `base` for the first analysis of its kind, `base.N` style suffix after.
fn numbered(path: &Path, index: usize) -> PathBuf {
    if index == 0 {
        return path.to_owned();
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    path.with_file_name(format!("{stem}.{}{ext}", index + 1))
}

fn run(args: &RunArgs, mut cap: Option<&mut report::RunReport>) -> Result<(), String> {
    let deck = spice::parse_file(&args.netlist).map_err(|e| format!("{}: {e}", args.netlist.display()))?;
    let mut built = netlist::build(&deck).map_err(|e| format!("{}: {e}", args.netlist.display()))?;
    let json = args.format == report::Format::Json;
    for w in &built.warnings {
        match cap.as_deref_mut() {
            Some(c) => c.warn(w.clone()),
            None => eprintln!("warning: {w}"),
        }
    }
    if built.analyses.is_empty() {
        return Err("the netlist has no analysis (.op, .dc, .ac or .tran)".into());
    }
    if args.junit.is_some() {
        let mut outputs = Vec::new();
        let mut index = 0;
        for a in &built.analyses {
            if matches!(a, Analysis::Op) {
                continue;
            }
            for p in [&args.out, &args.vcd, &args.fst, &args.raw].into_iter().flatten() {
                outputs.push(numbered(p, index));
            }
            index += 1;
        }
        if let Err(e) = report::guard_junit(args.junit.as_deref(), outputs.iter().map(PathBuf::as_path)) {
            if let Some(c) = cap.as_deref_mut() {
                c.conflict = true;
            }
            return Err(e);
        }
    }
    eprintln!("{}: {} unknowns", deck.title, built.circuit.unknowns());
    let mut written = 0;
    for a in built.analyses.clone() {
        let opts = built.options.clone();
        let waves = match &a {
            Analysis::Op => {
                let op = analysis::operating_point(&mut built.circuit, &opts).map_err(|e| e.to_string())?;
                if let Some(c) = cap.as_deref_mut().filter(|c| c.json) {
                    c.op(&op);
                } else {
                    println!("Operating point ({:?}, {} iterations)", op.method, op.iterations);
                    for (n, v) in op.names.iter().zip(&op.values) {
                        println!("  {n:<24} {v:>16.9e}");
                    }
                }
                continue;
            }
            Analysis::Dc {
                source,
                start,
                stop,
                step,
                outer,
            } => {
                let inner = analysis::DcAxis {
                    source: source.clone(),
                    start: *start,
                    stop: *stop,
                    step: *step,
                };
                let outer = outer.as_ref().map(|o| analysis::DcAxis {
                    source: o.source.clone(),
                    start: o.start,
                    stop: o.stop,
                    step: o.step,
                });
                analysis::dc_sweep_nested(&mut built.circuit, &opts, &inner, outer.as_ref())
                    .map_err(|e| e.to_string())?
            }
            Analysis::Ac { .. } => {
                let freqs = netlist::Built::ac_frequencies(&a).expect("ac");
                let ac = analysis::ac_analysis(&mut built.circuit, &opts, &freqs).map_err(|e| e.to_string())?;
                let io = |e: io::Error| e.to_string();
                if let Some(c) = cap.as_deref_mut() {
                    c.ac(&ac);
                }
                match &args.out {
                    Some(p) => {
                        let p = numbered(p, written);
                        let mut f = BufWriter::new(File::create(&p).map_err(|e| format!("{}: {e}", p.display()))?);
                        ac.write_csv(&mut f).and_then(|()| f.flush()).map_err(io)?;
                        eprintln!("wrote {}", p.display());
                    }
                    None if json => {}
                    None => ac.write_csv(&mut io::stdout().lock()).map_err(io)?,
                }
                if args.vcd.is_some() {
                    eprintln!("note: no VCD output for .ac (frequency-domain data)");
                }
                if args.fst.is_some() {
                    eprintln!("note: no FST output for .ac (frequency-domain data)");
                }
                if let Some(p) = &args.raw {
                    let p = numbered(p, written);
                    let mut f = BufWriter::new(File::create(&p).map_err(|e| format!("{}: {e}", p.display()))?);
                    ac.write_spice_raw(&mut f, &deck.title)
                        .and_then(|()| f.flush())
                        .map_err(io)?;
                    eprintln!("wrote {}", p.display());
                }
                written += 1;
                continue;
            }
            Analysis::Tran { .. } => {
                let req = built.tran_request(&a).expect("tran");
                let w = analysis::transient(&mut built.circuit, &opts, &req).map_err(|e| e.to_string())?;
                let s = &w.stats;
                eprintln!(
                    "transient: {} points, {} LTE and {} Newton rejections, {} breakpoints, {} Newton iterations",
                    s.accepted, s.rejected_lte, s.rejected_newton, s.breakpoints, s.newton_iterations
                );
                w
            }
        };
        let io = |e: io::Error| e.to_string();
        if let Some(c) = cap.as_deref_mut() {
            let kind = if matches!(a, Analysis::Dc { .. }) {
                "dc"
            } else {
                "transient"
            };
            c.waves(kind, &waves);
        }
        match &args.out {
            Some(p) => {
                let p = numbered(p, written);
                let mut f = BufWriter::new(File::create(&p).map_err(|e| format!("{}: {e}", p.display()))?);
                waves.write_csv(&mut f).and_then(|()| f.flush()).map_err(io)?;
                eprintln!("wrote {}", p.display());
            }
            None if json => {}
            None => waves.write_csv(&mut io::stdout().lock()).map_err(io)?,
        }
        if let Some(p) = &args.vcd {
            let p = numbered(p, written);
            let mut f = BufWriter::new(File::create(&p).map_err(|e| format!("{}: {e}", p.display()))?);
            waves.write_vcd(&mut f).and_then(|()| f.flush()).map_err(io)?;
            eprintln!("wrote {}", p.display());
        }
        if let Some(p) = &args.fst {
            let p = numbered(p, written);
            let mut f = BufWriter::new(File::create(&p).map_err(|e| format!("{}: {e}", p.display()))?);
            waves.write_fst(&mut f).and_then(|()| f.flush()).map_err(io)?;
            eprintln!("wrote {}", p.display());
        }
        if let Some(p) = &args.raw {
            let p = numbered(p, written);
            let mut f = BufWriter::new(File::create(&p).map_err(|e| format!("{}: {e}", p.display()))?);
            waves
                .write_spice_raw(&mut f, &deck.title)
                .and_then(|()| f.flush())
                .map_err(io)?;
            eprintln!("wrote {}", p.display());
        }
        written += 1;
    }
    Ok(())
}

/// Allow report options before the input file without changing the existing
/// dispatch: a circuit file remains a circuit wherever these options appear.
fn run_cmd(args: &[String]) -> ExitCode {
    enum RunCommand {
        Circuit(run_circuit::Args),
        Spice(RunArgs),
    }
    let parsed = match args.first() {
        Some(f) if run_circuit::is_circuit_file(Path::new(f)) => {
            run_circuit::parse_args(PathBuf::from(f), &args[1..]).map(RunCommand::Circuit)
        }
        _ => parse_run(args).map(RunCommand::Spice),
    };
    let command = match parsed {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    let (file, format, junit) = match &command {
        RunCommand::Circuit(a) => (&a.file, a.format, a.junit.as_deref()),
        RunCommand::Spice(a) => (&a.netlist, a.format, a.junit.as_deref()),
    };
    let mut cap = (format == report::Format::Json || junit.is_some()).then(|| report::RunReport::new(file, format));
    let started = std::time::Instant::now();
    let result = match &command {
        RunCommand::Circuit(a) => run_circuit::run(a, cap.as_mut()),
        RunCommand::Spice(a) => run(a, cap.as_mut()),
    };
    let elapsed = started.elapsed();

    let mut failed = false;
    if let Err(e) = result {
        failed = true;
        if let Some(c) = cap.as_mut() {
            c.result.failed = true;
            if c.result.errors.is_empty() {
                let code = if c.stopped { "run.stopped" } else { "run.error" };
                c.result.errors.push(report::Diagnostic::general(code, e.as_str()));
            }
            if c.conflict {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        }
        eprintln!("error: {e}");
    }
    if let Some(mut c) = cap {
        c.result.elapsed = elapsed;
        if let Some(path) = junit
            && let Err(e) = report::write_junit(path, "run", std::slice::from_ref(&c.result), elapsed)
        {
            eprintln!("error: {e}");
            failed = true;
            c.result.failed = true;
            c.result.errors.push(report::Diagnostic::general("run.junit", e));
        }
        if format == report::Format::Json {
            print!("{}", c.render());
        }
    }
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn validate_parts(dir: &Path, mode: slabvolt_parts::creator::Mode) -> Result<usize, String> {
    use slabvolt_parts::creator::Severity;
    let report = slabvolt_parts::creator::check_library(dir, mode)?;
    print!("{}", report.render());
    let tree_errors = report.findings.iter().filter(|f| f.severity == Severity::Error).count();
    let errors = report.failed() + tree_errors;
    if errors > 0 {
        return Err(format!(
            "{errors} problem(s) in {} part(s) ({} mode)",
            report.packs.len(),
            mode.name()
        ));
    }
    Ok(report.packs.len())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("slabvolt {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("sweep") => sweep::run(&args[1..]),
        Some("run") => run_cmd(&args[1..]),
        Some("validate-parts") => {
            let mut rest: Vec<String> = args[1..].to_vec();
            let official = rest.iter().any(|a| a == "--official");
            let personal = rest.iter().any(|a| a == "--personal");
            let run = rest.iter().any(|a| a == "--run");
            rest.retain(|a| a != "--official" && a != "--personal" && a != "--run");
            let dir = rest.first().map(Path::new);
            if rest.len() > 1 {
                eprintln!("error: validate-parts takes one parts directory");
                return ExitCode::from(2);
            }
            match dir {
                None => {
                    eprintln!("error: validate-parts needs a parts directory");
                    eprintln!("{USAGE}");
                    ExitCode::from(2)
                }
                Some(_) if official && personal => {
                    eprintln!("error: --official and --personal cannot be combined");
                    ExitCode::from(2)
                }
                Some(d) => {
                    use slabvolt_parts::creator::{Mode, default_mode};
                    let mode = if official {
                        Mode::Official
                    } else if personal {
                        Mode::Personal
                    } else {
                        default_mode(d)
                    };
                    match validate_parts(d, mode) {
                        Ok(n) => {
                            eprintln!("validated {n} part(s) ({} mode)", mode.name());
                            if !run {
                                return ExitCode::SUCCESS;
                            }
                            match pack_test_run::run_all(d, mode) {
                                Ok(s) if s.failed == 0 => {
                                    eprintln!("{} bench(es) passed", s.passed);
                                    ExitCode::SUCCESS
                                }
                                Ok(s) => {
                                    eprintln!("error: {} of {} bench(es) failed", s.failed, s.failed + s.passed);
                                    ExitCode::FAILURE
                                }
                                Err(e) => {
                                    eprintln!("error: {e}");
                                    ExitCode::FAILURE
                                }
                            }
                        }
                        Err(e) => {
                            eprintln!("error: {e}");
                            ExitCode::FAILURE
                        }
                    }
                }
            }
        }
        Some("bom") if matches!(args.get(1).map(String::as_str), Some("check" | "set" | "import")) => {
            availability::run_bom_subcmd(&args[1..])
        }
        Some("bom") => match parse_bom(&args[1..]) {
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::from(2)
            }
            Ok(a) => match bom_cmd(&a) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            },
        },
        Some("parts") => availability::run_parts_cmd(&args[1..]),
        Some("fab") => match fab_cmd(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("part") => part::run(&args[1..]),
        Some("pack") => pack::run_pack(&args[1..]),
        Some("unpack") => pack::run_unpack(&args[1..]),
        Some("circuit") => circuit::run(&args[1..]),
        Some("layout") => layout::run(&args[1..]),
        Some("gdb") => match gdb::parse_args(&args[1..]).and_then(|a| gdb::run(&a)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("serve") => serve::run(&args[1..]),
        Some("themes") => themes::run(&args[1..]),
        Some("--help" | "-h") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// The circuit file `bom` reads: a path, or the name of a shipped demo
/// (`circuits/demos/<name>.circuit.toml` below the current directory).
fn bom_source(arg: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(arg);
    if path.is_file() || run_circuit::is_circuit_file(&path) {
        return Ok(path);
    }
    let demos = Path::new("circuits").join("demos");
    let demo = demos.join(format!("{arg}{}", slabvolt_circuit::fs::SUFFIX));
    if demo.is_file() {
        return Ok(demo);
    }
    let mut names: Vec<String> = std::fs::read_dir(&demos)
        .map(|d| {
            d.filter_map(|e| {
                let n = e.ok()?.file_name().to_string_lossy().into_owned();
                n.strip_suffix(slabvolt_circuit::fs::SUFFIX).map(str::to_owned)
            })
            .collect()
        })
        .unwrap_or_default();
    names.sort();
    Err(match names.is_empty() {
        true => format!(
            "'{arg}' is not a circuit file (and there is no {} here)",
            demos.display()
        ),
        false => format!(
            "'{arg}' is neither a circuit file nor a demo in {} ({})",
            demos.display(),
            names.join(", ")
        ),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BomFormat {
    Csv,
    Xlsx,
    Html,
    Json,
}

struct BomArgs {
    source: String,
    parts_dirs: Vec<PathBuf>,
    out: Option<PathBuf>,
    format: Option<BomFormat>,
    xlsx_out: Option<PathBuf>,
    html_out: Option<PathBuf>,
    checklist: Option<PathBuf>,
}

fn parse_bom(args: &[String]) -> Result<BomArgs, String> {
    let mut source = None;
    let mut parts_dirs: Vec<PathBuf> = Vec::new();
    let mut out: Option<PathBuf> = None;
    let mut format: Option<BomFormat> = None;
    let mut xlsx_out: Option<PathBuf> = None;
    let mut html_out: Option<PathBuf> = None;
    let mut checklist: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--parts" => parts_dirs.push(it.next().ok_or("--parts needs a directory")?.into()),
            "--out" | "-o" => out = Some(it.next().ok_or("--out needs a file name")?.into()),
            "--format" => {
                let raw = it.next().ok_or("--format needs csv, xlsx, html, or json")?;
                format = Some(match raw.as_str() {
                    "csv" => BomFormat::Csv,
                    "xlsx" => BomFormat::Xlsx,
                    "html" => BomFormat::Html,
                    "json" => BomFormat::Json,
                    _ => return Err(format!("unknown --format '{raw}' (expected csv, xlsx, html, or json)")),
                });
            }
            "--xlsx" => xlsx_out = Some(it.next().ok_or("--xlsx needs a file name")?.into()),
            "--html" => html_out = Some(it.next().ok_or("--html needs a file name")?.into()),
            "--checklist" => checklist = Some(it.next().ok_or("--checklist needs a file name")?.into()),
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s if source.is_none() => source = Some(s.to_owned()),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }
    if parts_dirs.is_empty() {
        parts_dirs.push(PathBuf::from("parts"));
    }
    let source = source.ok_or("bom needs a circuit file or demo name (for example dimmer)")?;
    if format == Some(BomFormat::Xlsx) && out.is_none() {
        return Err("--format xlsx writes binary data and requires --out FILE".to_owned());
    }
    Ok(BomArgs {
        source,
        parts_dirs,
        out,
        format,
        xlsx_out,
        html_out,
        checklist,
    })
}

fn bom_cmd(a: &BomArgs) -> Result<(), String> {
    let BomArgs {
        source,
        parts_dirs,
        out,
        format,
        xlsx_out,
        html_out,
        checklist,
    } = a;
    let format = *format;
    let path = bom_source(source)?;
    let (_, file) = slabvolt_circuit::fs::read_circuit(&path).map_err(|e| e.to_string())?;
    let lib = slabvolt_circuit::fs::load_parts_dirs(parts_dirs)
        .map_err(|e| format!("parts library: {e} (use --parts DIR)"))?;
    let (bom, errors) = slabvolt_circuit::bom::bom_lenient(&file, &lib);
    if !errors.is_empty() {
        for e in &errors {
            eprintln!("error: {}: {e}", path.display());
        }
        return Err(format!(
            "{} component(s) of {} have no BOM line",
            errors.len(),
            path.display()
        ));
    }

    let needs_html = html_out.is_some() || format == Some(BomFormat::Html);
    let html_schematic = if needs_html {
        let parts: std::collections::BTreeMap<String, slabvolt_parts::PartFile> =
            lib.as_map().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        Some(slabvolt_kicad::html_schematic_for_circuit(&file, &parts))
    } else {
        None
    };

    let emit_primary = out.is_some() || format.is_some() || (xlsx_out.is_none() && html_out.is_none());
    if emit_primary {
        match format.unwrap_or(BomFormat::Csv) {
            primary @ (BomFormat::Csv | BomFormat::Json) => {
                let text = if primary == BomFormat::Json {
                    bom.to_json()
                } else {
                    bom.to_csv()
                };
                match out {
                    Some(p) => {
                        std::fs::write(p, &text).map_err(|e| format!("{}: {e}", p.display()))?;
                        eprintln!(
                            "wrote {} ({} lines, total {})",
                            p.display(),
                            bom.lines.len(),
                            slabvolt_bom::Bom::format_zar(bom.total_zar_cents())
                        );
                    }
                    None => print!("{text}"),
                }
            }
            BomFormat::Xlsx => {
                let Some(p) = out else {
                    return Err("--format xlsx writes binary data and requires --out FILE".to_owned());
                };
                let bytes = bom.to_xlsx();
                std::fs::write(p, bytes).map_err(|e| format!("{}: {e}", p.display()))?;
                eprintln!(
                    "wrote {} ({} lines, total {})",
                    p.display(),
                    bom.lines.len(),
                    slabvolt_bom::Bom::format_zar(bom.total_zar_cents())
                );
            }
            BomFormat::Html => {
                let html = bom.to_html_with_schematic(html_schematic.as_ref());
                match out {
                    Some(p) => {
                        std::fs::write(p, &html).map_err(|e| format!("{}: {e}", p.display()))?;
                        eprintln!("wrote interactive HTML BOM {}", p.display());
                    }
                    None => print!("{html}"),
                }
            }
        }
    }

    if let Some(p) = xlsx_out {
        let bytes = bom.to_xlsx();
        std::fs::write(p, bytes).map_err(|e| format!("{}: {e}", p.display()))?;
        eprintln!("wrote XLSX BOM {}", p.display());
    }
    if let Some(p) = html_out {
        let html = bom.to_html_with_schematic(html_schematic.as_ref());
        std::fs::write(p, html).map_err(|e| format!("{}: {e}", p.display()))?;
        eprintln!("wrote interactive HTML BOM {}", p.display());
    }
    if let Some(p) = checklist {
        let md = bom.checklist();
        std::fs::write(p, md).map_err(|e| format!("{}: {e}", p.display()))?;
        eprintln!("wrote checklist {}", p.display());
    }
    Ok(())
}

/// `slabvolt fab`: the fabrication handoff (#162). Writes `<stem>.net` (KiCad
/// s-expression netlist), `<stem>-bom.csv` (assembly BOM) and
/// `<stem>-fab-report.txt` into `--out` (default: the current directory).
fn fab_cmd(args: &[String]) -> Result<(), String> {
    let mut source = None;
    let mut parts_dirs: Vec<PathBuf> = Vec::new();
    let mut out = PathBuf::from(".");
    let mut footprints: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--parts" => parts_dirs.push(it.next().ok_or("--parts needs a directory")?.into()),
            "--out" | "-o" => out = it.next().ok_or("--out needs a directory")?.into(),
            "--footprints" => {
                footprints = Some(it.next().ok_or("--footprints needs a directory")?.into());
            }
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s if source.is_none() => source = Some(s.to_owned()),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }
    if parts_dirs.is_empty() {
        parts_dirs.push(PathBuf::from("parts"));
    }
    let source = source.ok_or("fab needs a circuit file or demo name (for example blink)")?;
    let path = bom_source(&source)?;
    let (_, file) = slabvolt_circuit::fs::read_circuit(&path).map_err(|e| e.to_string())?;
    let lib = slabvolt_circuit::fs::load_parts_dirs(&parts_dirs)
        .map_err(|e| format!("parts library: {e} (use --parts DIR)"))?;
    let parts: std::collections::BTreeMap<String, slabvolt_parts::PartFile> =
        lib.as_map().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = file_name
        .strip_suffix(slabvolt_circuit::fs::SUFFIX)
        .unwrap_or(&file_name)
        .to_owned();
    let options = slabvolt_kicad::FabOptions {
        source: Some(file_name),
        footprint_libs: footprints,
    };
    let export =
        slabvolt_kicad::export_fabrication(&file, &parts, &options).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    for (name, text) in [
        (format!("{stem}.kicad_sch"), &export.schematic),
        (format!("{stem}.net"), &export.netlist),
        (format!("{stem}-bom.csv"), &export.bom_csv),
        (format!("{stem}-fab-report.txt"), &export.report.to_text()),
    ] {
        let target = out.join(name);
        std::fs::write(&target, text).map_err(|e| format!("{}: {e}", target.display()))?;
        eprintln!("wrote {}", target.display());
    }
    let (bom, _) = slabvolt_circuit::bom::bom_lenient(&file, &lib);
    let xlsx_target = out.join(format!("{stem}-bom.xlsx"));
    std::fs::write(&xlsx_target, bom.to_xlsx()).map_err(|e| format!("{}: {e}", xlsx_target.display()))?;
    eprintln!("wrote {}", xlsx_target.display());
    let report = &export.report;
    for m in &report.missing_footprints {
        eprintln!(
            "warning: {}: {} ({}) has no footprint in its part pack",
            m.refdes, m.part_id, m.mpn
        );
    }
    for n in &report.no_variant {
        eprintln!("warning: {}", n.message);
    }
    for u in &report.unresolved_footprints {
        eprintln!(
            "warning: {}: footprint {} is not in the checked footprint library",
            u.refdes, u.footprint
        );
    }
    Ok(())
}
