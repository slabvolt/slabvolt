//! `slabvolt run <file.circuit.toml>`: build a circuit file through the
//! model registry and run it headless (engine E4b, #48).
//!
//! Every non-ground net voltage (file order) and then every `[[probe]]`
//! signal not already listed is sampled every `--step` until `--until`.
//! The CSV (and VCD) writers are the SPICE path's. A current probe `i(REF)`
//! is the reported terminal current (under trapezoidal, the ringing-free
//! combination of the last three steps, the same value `--log` writes).
//! `i(REF)` of a resistor falls back to V/R from those same averaged pin
//! voltages when the solver has no branch current.
//!
//! `--log FILE.csv|FILE.vcd` (E5e, RFC 0004) logs the file's measurements
//! instead: every `[[probe]]` (column named after the probe) and then every
//! inline `[[instrument]]` signal not already logged, read through the
//! measurement service's `Probeable` view of the session on the same
//! `--step` grid: exactly what the solver has, which includes the inputs of
//! real-world instruments (E5f: `profile = "fluke.87v"` or `"rigol.ds1054z"`
//! re-elaborate the circuit with the meter's or probe's loading). VCD
//! variables are `real`, and digital `d(REF.pin)` signals are 1-bit `wire`s
//! (CSV: 0 or 1): the pin's net voltage through the ideal input (one
//! threshold, `slabvolt_instruments::logic::IDEAL_THRESHOLD`), or the thresholds,
//! with the state held between them, of a logic analyser with a real-world
//! profile that lists the signal (E5g: `saleae.logic8`, VIL 0.6 V / VIH 1.2 V).

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use slabvolt_analog::Waveforms;
use slabvolt_circuit::Health;
use slabvolt_circuit::build::{Built, build, corner};
use slabvolt_circuit::fs::{FsResolver, RomSource, load_parts_dirs, read_circuit};
use slabvolt_circuit::resistance::{ResistanceReading, measure_resistance};
use slabvolt_components::analog::{Env, Library};
use slabvolt_core::{SimTime, Stop};
use slabvolt_engine::Registry;
use slabvolt_instruments::profile::{AmpInput, Profile, lookup};
use slabvolt_instruments::{LogicInput, Probeable, Reading, Signal, UartDecoder, UartEvent};
use slabvolt_soc_esp32::Esp32NativeEngine;
use slabvolt_soc_esp32c3::Esp32c3Engine;

use crate::report::{Diagnostic, Format, Json, RunReport};

/// The pinned ESP32-C3 ROM release (`scripts/fetch-esp-rom-elfs.sh`).
const C3_ROM: RomSource = RomSource {
    release: slabvolt_soc_esp32c3::rom::ROM_ELFS_RELEASE,
    rom_file: slabvolt_soc_esp32c3::rom::C3_ROM_FILE,
    rom_sha256: slabvolt_soc_esp32c3::rom::C3_ROM_SHA256,
    bootloader_file: slabvolt_soc_esp32c3::bootloader::C3_BOOTLOADER_FILE,
    bootloader_sha256: slabvolt_soc_esp32c3::bootloader::C3_BOOTLOADER_SHA256,
};

/// Options of `run` for a circuit file.
#[derive(Debug)]
pub struct Args {
    pub file: PathBuf,
    pub until: f64,
    pub step: f64,
    pub out: Option<PathBuf>,
    pub vcd: Option<PathBuf>,
    pub fst: Option<PathBuf>,
    pub raw: Option<PathBuf>,
    pub log: Option<PathBuf>,
    pub uart: bool,
    /// Measure unpowered `mode = "ohms"` multimeter instruments and print their readings.
    pub ohms: bool,
    /// `--parts` folders, merged (default `parts`).
    pub parts: Vec<PathBuf>,
    pub format: Format,
    pub junit: Option<PathBuf>,
}

/// True for `*.circuit.toml` paths.
pub fn is_circuit_file(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n.to_string_lossy().ends_with(slabvolt_circuit::fs::SUFFIX))
}

/// A time such as `10ms`, `250us`, `1.5e-3` (seconds) or `2s`.
pub fn parse_time(s: &str) -> Result<f64, String> {
    let t = s.trim();
    let (num, scale) = [("ns", 1e-9), ("us", 1e-6), ("\u{b5}s", 1e-6), ("ms", 1e-3), ("s", 1.0)]
        .iter()
        .find_map(|(suffix, k)| t.strip_suffix(suffix).map(|n| (n, *k)))
        .unwrap_or((t, 1.0));
    let v: f64 = num
        .trim()
        .parse()
        .map_err(|_| format!("'{s}' is not a time (for example 10ms, 250us or 1e-3)"))?;
    if !v.is_finite() || v <= 0.0 {
        return Err(format!("'{s}' must be a positive time"));
    }
    Ok(v * scale)
}

/// Parse the options after `run <file.circuit.toml>`.
pub fn parse_args(file: PathBuf, rest: &[String]) -> Result<Args, String> {
    let mut a = Args {
        file,
        until: 10e-3,
        step: 10e-6,
        out: None,
        vcd: None,
        fst: None,
        raw: None,
        log: None,
        uart: false,
        ohms: false,
        parts: Vec::new(),
        format: Format::Text,
        junit: None,
    };
    let mut it = rest.iter().peekable();
    while let Some(arg) = it.next() {
        let mut value = |what: &str| it.next().cloned().ok_or(format!("{arg} needs {what}"));
        match arg.as_str() {
            "--until" => a.until = parse_time(&value("a time")?)?,
            "--step" => a.step = parse_time(&value("a time")?)?,
            "--out" | "-o" => a.out = Some(value("a file name")?.into()),
            "--vcd" => a.vcd = Some(value("a file name")?.into()),
            "--fst" => {
                let path = match it.peek() {
                    Some(next) if !next.starts_with('-') => PathBuf::from(it.next().expect("peeked")),
                    _ => default_fst_path(&a.file),
                };
                a.fst = Some(path);
            }
            "--raw" => a.raw = Some(value("a file name")?.into()),
            "--log" => {
                let path = PathBuf::from(value("a .csv, .vcd, .fst or .raw file name")?);
                log_format(&path)?;
                a.log = Some(path);
            }
            "--parts" => a.parts.push(value("a directory")?.into()),
            "--format" => a.format = Format::parse(it.next())?,
            "--junit" => a.junit = Some(crate::report::junit_path(it.next())?),
            "--uart" => a.uart = true,
            "--ohms" => a.ohms = true,
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }
    if a.step > a.until {
        return Err("--step is longer than --until".into());
    }
    if a.parts.is_empty() {
        a.parts.push(PathBuf::from("parts"));
    }
    let others = std::iter::once(a.file.as_path()).chain(
        [&a.out, &a.vcd, &a.fst, &a.raw, &a.log]
            .into_iter()
            .filter_map(|p| p.as_deref()),
    );
    crate::report::guard_junit(a.junit.as_deref(), others)?;
    Ok(a)
}

pub(crate) fn registry(parts: &[PathBuf], file: &slabvolt_circuit::CircuitFile) -> Result<Registry, String> {
    let lib = Library::load_dirs(parts).map_err(|e| format!("parts library: {e} (use --parts DIR)"))?;
    let env = Env {
        temp_c: file.sim.temperature_c.unwrap_or(Env::default().temp_c),
        ..Env::default()
    };
    let mut reg = Registry::new();
    slabvolt_soc_esp32::register_all(&mut reg, Arc::new(lib), corner(file.sim.corner), env);
    Ok(reg)
}

/// Sampled signals: non-ground net voltages, then probes not yet listed.
fn signals(file: &slabvolt_circuit::CircuitFile) -> Vec<String> {
    let ground = file.circuit.ground.get_ref().to_lowercase();
    let mut out: Vec<String> = file
        .nets
        .iter()
        .filter(|n| n.name().to_lowercase() != ground)
        .map(|n| format!("v({})", n.name()))
        .collect();
    for p in &file.probes {
        if !out.iter().any(|s| s.eq_ignore_ascii_case(p.signal())) {
            out.push(p.signal().to_owned());
        }
    }
    out
}

fn default_fst_path(circuit_file: &Path) -> PathBuf {
    let name = circuit_file
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    if let Some(stem) = name.strip_suffix(slabvolt_circuit::fs::SUFFIX) {
        circuit_file.with_file_name(format!("{stem}.fst"))
    } else {
        circuit_file.with_extension("fst")
    }
}

/// How `--log` writes a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogFormat {
    Csv,
    Vcd,
    Fst,
    Raw,
}

fn log_format(path: &Path) -> Result<LogFormat, String> {
    match path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .as_deref()
    {
        Some("csv") => Ok(LogFormat::Csv),
        Some("vcd") => Ok(LogFormat::Vcd),
        Some("fst") => Ok(LogFormat::Fst),
        Some("raw") => Ok(LogFormat::Raw),
        _ => Err(format!(
            "--log '{}' needs a .csv, .vcd, .fst or .raw file name",
            path.display()
        )),
    }
}

/// Logged columns: probes by name in file order, then inline instrument
/// signals not already logged.
fn logged(file: &slabvolt_circuit::CircuitFile) -> Result<Vec<(String, Signal)>, String> {
    let mut out: Vec<(String, Signal)> = Vec::new();
    let parse = |text: &str, what: &str| -> Result<Signal, String> {
        text.parse()
            .map_err(|e| format!("{what}: {e} (run `slabvolt circuit check`)"))
    };
    for p in &file.probes {
        out.push((
            p.name().to_owned(),
            parse(p.signal(), &format!("probe '{}'", p.name()))?,
        ));
    }
    for i in &file.instruments {
        for p in i.probes.iter().map(|p| p.get_ref()) {
            if file.probe(p).is_some() {
                continue;
            }
            let sig = parse(p, i.reference())?;
            if !out.iter().any(|(_, s)| *s == sig) {
                out.push((sig.to_string(), sig));
            }
        }
    }
    Ok(out)
}

/// The digital input that reads `sig`: `None` for an analog signal, the
/// profile's thresholds when a real-world logic analyser lists it, else ideal.
fn digital_input(file: &slabvolt_circuit::CircuitFile, sig: &Signal) -> Option<LogicInput> {
    if !matches!(sig, Signal::Digital { .. }) {
        return None;
    }
    let lists = |i: &slabvolt_circuit::InstrumentEntry| {
        i.probes.iter().any(|p| {
            let text = file.probe(p.get_ref()).map_or(p.get_ref().as_str(), |q| q.signal());
            text.parse::<Signal>().is_ok_and(|s| s == *sig)
        })
    };
    let real = file
        .instruments
        .iter()
        .filter(|i| i.kind() == "logic" && lists(i))
        .find_map(|i| match slabvolt_instruments::profile::lookup(i.profile()) {
            Some(slabvolt_instruments::profile::Profile::Logic(l)) => Some(l.input()),
            _ => None,
        });
    Some(real.unwrap_or_else(LogicInput::ideal))
}

/// `i(REF)` of a two-pin resistor, from pin 1 to pin 2.
fn resistor_current(b: &mut Built, signal: &str) -> Option<f64> {
    let inner = signal.strip_prefix("i(").or_else(|| signal.strip_prefix("I("))?;
    let reference = inner.strip_suffix(')')?;
    let c = b
        .file
        .components
        .iter()
        .find(|c| c.reference().eq_ignore_ascii_case(reference))?;
    let r = c.params.get("resistance")?.as_number()?;
    let ground = b.file.circuit.ground.get_ref().to_lowercase();
    let net = |pin: &str| {
        let want = format!("{reference}.{pin}").to_lowercase();
        b.file
            .nets
            .iter()
            .find(|n| n.pins().any(|p| p.to_lowercase() == want))
            .map(|n| n.name().to_lowercase())
    };
    let (n1, n2) = (net("1")?, net("2")?);
    let mut v = |n: &str| {
        if n == ground {
            Some(0.0)
        } else {
            b.session.value_averaged(&format!("v({n})"))
        }
    };
    Some((v(&n1)? - v(&n2)?) / r)
}

fn run_to(
    b: &mut Built,
    t: f64,
    stress: &mut slabvolt_circuit::stress::StressMonitor,
    warned: &mut BTreeSet<(String, bool)>,
    cap: &mut Option<&mut RunReport>,
) -> Result<(), String> {
    let target = SimTime::from_secs_f64(t);
    while b.session.now() < target {
        match b.session.run_until(target).map_err(|e| e.to_string())? {
            Stop::Reached(_) | Stop::Breakpoint(_) | Stop::Host(_) => {}
            Stop::Requested(id) => {
                if let Some(c) = cap.as_deref_mut() {
                    c.stopped = true;
                }
                return Err(format!(
                    "engine {id:?} stopped the run at {:.6} ms",
                    b.session.now().as_secs_f64() * 1e3
                ));
            }
        }
    }
    let health = b.session.commit().map_err(|e| e.to_string())?;
    stress.observe(&mut b.session, &health);
    for (refdes, health) in health {
        match health {
            Health::Ok => {}
            Health::Warning(msg) => {
                if warned.insert((refdes, false)) {
                    eprintln!("warning: {msg}");
                }
            }
            Health::Damaged(msg) => {
                if warned.insert((refdes, true)) {
                    eprintln!("warning (over-limit): {msg}");
                }
            }
        }
    }
    Ok(())
}

fn write(path: &Path, f: impl FnOnce(&mut dyn Write) -> io::Result<()>) -> Result<(), String> {
    let mut w = BufWriter::new(File::create(path).map_err(|e| format!("{}: {e}", path.display()))?);
    f(&mut w)
        .and_then(|()| w.flush())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    eprintln!("wrote {}", path.display());
    Ok(())
}

/// Warn on standard error and keep the warning for machine-readable reports.
fn warn(cap: &mut Option<&mut RunReport>, message: String) {
    match cap.as_deref_mut() {
        Some(c) => c.warn(message),
        None => eprintln!("warning: {message}"),
    }
}

fn record_circuit_error(cap: &mut Option<&mut RunReport>, e: &slabvolt_circuit::CircuitError, code: &'static str) {
    if let Some(c) = cap.as_deref_mut() {
        let mut d = Diagnostic::circuit(e);
        d.code = code;
        c.result.errors.push(d);
    }
}

/// Run one circuit file.
pub fn run(a: &Args, mut cap: Option<&mut RunReport>) -> Result<(), String> {
    let (src, file) = read_circuit(&a.file).map_err(|e| {
        record_circuit_error(&mut cap, &e, "circuit.schema");
        e.to_string()
    })?;
    let parts = load_parts_dirs(&a.parts).map_err(|e| format!("parts library: {e} (use --parts DIR)"))?;
    let reg = registry(&a.parts, &file)?;
    let res = FsResolver::for_file(&a.file).with_rom("espressif.esp32-c3", C3_ROM);
    if a.ohms {
        run_ohms(&src, &file, &parts, &reg, &res, &mut cap)?;
        if a.out.is_none() && a.vcd.is_none() && a.fst.is_none() && a.raw.is_none() && a.log.is_none() && !a.uart {
            return Ok(());
        }
    }
    let mut b = build(&src, &file, &parts, &reg, &res).map_err(|e| {
        record_circuit_error(&mut cap, &e, "run.build");
        e.with_path(&a.file).to_string()
    })?;
    // Component stress (#143): observed at the start and after every step.
    let mut stress = slabvolt_circuit::stress::StressMonitor::new(&b.file, &parts);
    stress.observe(&mut b.session, &[]);

    let names = signals(&b.file);
    let log = match &a.log {
        Some(p) => Some((p.clone(), log_format(p)?, logged(&b.file)?)),
        None => None,
    };
    let log_len = log.as_ref().map_or(0, |(_, _, l)| l.len());
    let mut log_columns = vec![Vec::new(); log_len];
    let mut log_missing = vec![false; log_len];
    let mut log_inputs: Vec<Option<LogicInput>> = log
        .iter()
        .flat_map(|(_, _, l)| l)
        .map(|(_, s)| digital_input(&b.file, s))
        .collect();
    let wires: Vec<bool> = log_inputs.iter().map(Option::is_some).collect();
    let mut x = Vec::new();
    let mut columns = vec![Vec::new(); names.len()];
    let mut missing = vec![false; names.len()];
    let steps = (a.until / a.step).round().max(1.0) as u64;
    let mut warned: BTreeSet<(String, bool)> = BTreeSet::new();
    let mut uarts = if a.uart { uart_consoles(&b.file)? } else { Vec::new() };
    let uart_dt = uarts.iter().map(|u| u.tick).fold(f64::INFINITY, f64::min);
    for k in 0..=steps {
        let t = (k as f64 * a.step).min(a.until);
        if k > 0 {
            if uarts.is_empty() {
                run_to(&mut b, t, &mut stress, &mut warned, &mut cap)?;
            } else {
                // Step at an eighth of the fastest bit time so every bit
                // centre is seen, as the console's receiver samples it.
                let mut tt = b.session.now().as_secs_f64();
                while tt < t {
                    tt = (tt + uart_dt).min(t);
                    run_to(&mut b, tt, &mut stress, &mut warned, &mut cap)?;
                    let now = b.session.now().as_secs_f64();
                    for u in &mut uarts {
                        u.sample(&mut b.session, now)?;
                    }
                }
            }
        }
        x.push(b.session.now().as_secs_f64());
        for (i, n) in names.iter().enumerate() {
            // Current probes go through `sample` (terminal currents), so
            // `--out`'s `i(R1)` is the reported current, the same value
            // `--log` writes. Net voltages stay the solver's node values.
            let v = n
                .parse::<Signal>()
                .ok()
                .and_then(|sig| match &sig {
                    Signal::NetVolts(_) | Signal::DiffVolts(_, _) => b.session.value(n),
                    _ => b.session.sample(&sig).ok(),
                })
                .or_else(|| b.session.value(n))
                .or_else(|| resistor_current(&mut b, n));
            if v.is_none() && !missing[i] {
                warn(&mut cap, format!("no signal '{n}' in {}", a.file.display()));
                missing[i] = true;
            }
            columns[i].push(v.unwrap_or(f64::NAN));
        }
        for (i, (name, sig)) in log.iter().flat_map(|(_, _, l)| l).enumerate() {
            let v = match (sig, log_inputs[i].as_mut()) {
                (Signal::Digital { refdes, pin }, Some(input)) => b
                    .session
                    .pin_volts(refdes, pin)
                    .map(|v| if input.feed(v) { 1.0 } else { 0.0 }),
                _ => b.session.sample(sig),
            };
            if let Err(e) = &v
                && !log_missing[i]
            {
                warn(&mut cap, format!("'{name}': {e}"));
                log_missing[i] = true;
            }
            log_columns[i].push(v.unwrap_or(f64::NAN));
        }
    }
    eprintln!(
        "{}: {} samples to {:.6} s",
        b.file.circuit.name,
        x.len(),
        b.session.now().as_secs_f64()
    );
    eprint!("{}", stress.summary());
    for e in stress.events() {
        eprintln!("stress: {}", e.message);
    }
    let waves = Waveforms::from_columns("time", x, names, columns);
    let json = a.format == Format::Json;
    if let Some(c) = cap.as_deref_mut() {
        c.waves("transient", &waves);
    }
    match &a.out {
        Some(p) => write(p, |w| waves.write_csv(w))?,
        None if !a.uart && !a.ohms && !json => waves.write_csv(&mut io::stdout().lock()).map_err(|e| e.to_string())?,
        None => {}
    }
    if let Some(p) = &a.vcd {
        write(p, |w| waves.write_vcd(w))?;
    }
    if let Some(p) = &a.fst {
        write(p, |w| waves.write_fst(w))?;
    }
    if let Some(p) = &a.raw {
        write(p, |w| waves.write_spice_raw(w, &b.file.circuit.name))?;
    }
    if let Some((path, format, l)) = log {
        let names = l.into_iter().map(|(n, _)| n).collect();
        let logged = Waveforms::from_columns("time", waves.x.clone(), names, log_columns);
        if let Some(c) = cap.as_deref_mut() {
            c.waves("log", &logged);
        }
        match format {
            LogFormat::Csv => write(&path, |w| logged.write_csv(w))?,
            LogFormat::Vcd => write(&path, |w| logged.write_vcd_wires(w, &wires))?,
            LogFormat::Fst => write(&path, |w| logged.write_fst_wires(w, &wires))?,
            LogFormat::Raw => write(&path, |w| logged.write_spice_raw(w, &b.file.circuit.name))?,
        }
    }
    for u in &uarts {
        let framing = u
            .events
            .iter()
            .filter(|e| matches!(e, UartEvent::FramingError(_)))
            .count();
        if framing > 0 {
            warn(
                &mut cap,
                format!("{}: {framing} framing error(s) at {} baud", u.reference, u.baud),
            );
        }
        let text = UartDecoder::text(&u.events);
        if let Some(c) = cap.as_deref_mut().filter(|c| c.json) {
            c.readings.push(Json::obj(vec![
                ("analysis", "uart".into()),
                ("instrument", u.reference.as_str().into()),
                ("signal", u.signal.as_str().into()),
                ("baud", Json::num(u.baud)),
                ("text", text.into()),
            ]));
            continue;
        }
        let mut out = io::stdout().lock();
        writeln!(out, "{} ({} at {} baud, 8N1):", u.reference, u.signal, u.baud).map_err(|e| e.to_string())?;
        write!(out, "{text}").map_err(|e| e.to_string())?;
        if !text.is_empty() && !text.ends_with('\n') {
            writeln!(out).map_err(|e| e.to_string())?;
        }
    }
    if a.uart {
        let mcus: Vec<String> = b
            .file
            .components
            .iter()
            .filter(|c| {
                parts
                    .get(c.part_id())
                    .is_some_and(|p| matches!(p.part.model.as_str(), "rust:esp32c3" | "rust:esp32"))
            })
            .map(|c| c.reference().to_owned())
            .collect();
        for r in mcus {
            let uart_text = b
                .session
                .engine_as::<Esp32c3Engine>(&r)
                .map(|cpu| cpu.soc.uart_text())
                .or_else(|| {
                    b.session
                        .engine_as::<Esp32NativeEngine>(&r)
                        .map(|cpu| cpu.soc.uart_text())
                });
            if let Some(text) = uart_text {
                if let Some(c) = cap.as_deref_mut().filter(|c| c.json) {
                    c.readings.push(Json::obj(vec![
                        ("analysis", "uart".into()),
                        ("instrument", r.into()),
                        ("signal", "UART0".into()),
                        ("baud", Json::Null),
                        ("text", text.into()),
                    ]));
                    continue;
                }
                let mut out = io::stdout().lock();
                write!(out, "{text}").map_err(|e| e.to_string())?;
                if !text.is_empty() && !text.ends_with('\n') {
                    writeln!(out).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    Ok(())
}

/// Default console baud when a `uart` instrument sets none.
const DEFAULT_BAUD: f64 = 115_200.0;

/// A `uart` instrument decoding its TX probe: an ideal digital input into an
/// 8N1 receiver at the instrument's `baud`.
struct UartConsole {
    reference: String,
    signal: String,
    refdes: String,
    pin: String,
    baud: f64,
    tick: f64,
    input: LogicInput,
    decoder: UartDecoder,
    events: Vec<UartEvent>,
}

impl UartConsole {
    fn sample<P: Probeable + ?Sized>(&mut self, src: &mut P, now: f64) -> Result<(), String> {
        let v = src
            .pin_volts(&self.refdes, &self.pin)
            .map_err(|e| format!("{}: {e}", self.reference))?;
        let level = self.input.feed(v);
        self.events.extend(self.decoder.feed(now, level));
        Ok(())
    }
}

/// The circuit's `uart` instruments; the first probe is TX (`d(REF.pin)`).
fn uart_consoles(file: &slabvolt_circuit::CircuitFile) -> Result<Vec<UartConsole>, String> {
    let mut out = Vec::new();
    for i in file.instruments.iter().filter(|i| i.kind() == "uart") {
        let Some(p) = i.probes.first() else { continue };
        let text = file.probe(p.get_ref()).map_or(p.get_ref().as_str(), |q| q.signal());
        let Ok(Signal::Digital { refdes, pin }) = text.parse::<Signal>() else {
            return Err(format!("{}: TX probe must be d(REF.pin), got {text}", i.reference()));
        };
        let baud = match i.params.get("baud") {
            Some(slabvolt_circuit::ParamValue::Number(x)) => *x,
            _ => DEFAULT_BAUD,
        };
        out.push(UartConsole {
            reference: i.reference().to_owned(),
            signal: text.to_owned(),
            refdes,
            pin,
            baud,
            tick: 1.0 / (8.0 * baud),
            input: LogicInput::ideal(),
            decoder: UartDecoder::new(baud),
            events: Vec::new(),
        });
    }
    Ok(out)
}

/// Measure every `[[instrument]]` with `kind = "multimeter"` and `mode = "ohms"`.
fn run_ohms(
    src: &str,
    file: &slabvolt_circuit::CircuitFile,
    parts: &slabvolt_circuit::library::PartsIndex,
    reg: &Registry,
    res: &dyn slabvolt_circuit::library::Resolver,
    cap: &mut Option<&mut RunReport>,
) -> Result<(), String> {
    let ground = file.circuit.ground.get_ref().as_str();
    let mut out = io::stdout().lock();
    let mut found = false;
    for i in file
        .instruments
        .iter()
        .filter(|i| i.kind() == "multimeter" && i.mode() == Some("ohms"))
    {
        found = true;
        let probe = i
            .probes
            .first()
            .ok_or_else(|| format!("{}: ohms multimeter needs a probe", i.reference()))?
            .get_ref();
        let text = file.probe(probe).map_or(probe.as_str(), |q| q.signal());
        let sig: Signal = text
            .parse()
            .map_err(|e| format!("{}: invalid probe '{text}': {e}", i.reference()))?;
        let (net_a, net_b) = match &sig {
            Signal::NetVolts(n) => (n.as_str(), ground),
            Signal::DiffVolts(a, b) => (a.as_str(), b.as_str()),
            _ => {
                return Err(format!(
                    "{}: ohms mode needs a voltage probe v(net) or v(a,b), got '{sig}'",
                    i.reference()
                ));
            }
        };
        let profile = match lookup(i.profile()) {
            Some(Profile::Dmm(d)) => Some(d),
            _ => None,
        };
        let reading =
            measure_resistance(src, file, parts, reg, res, net_a, net_b, profile).map_err(|e| e.to_string())?;
        let formatted = match reading {
            ResistanceReading::Ohms(r) => match profile {
                Some(p) => Reading::Ohms(r)
                    .on(p, AmpInput::Milli)
                    .map_or_else(|| Reading::Ohms(r).display(), |d| d.to_string()),
                None => Reading::Ohms(r).display(),
            },
            ResistanceReading::OpenCircuit => "OL".into(),
            ResistanceReading::LiveCircuit { volts } => format!("live circuit ({volts:.3} V)"),
        };
        let label = profile.map_or("ideal", |p| p.name.as_str());
        if let Some(c) = cap.as_deref_mut().filter(|c| c.json) {
            let (state, ohms) = match &reading {
                ResistanceReading::Ohms(r) => ("ohms", Json::num(*r)),
                ResistanceReading::OpenCircuit => ("open_circuit", Json::Null),
                ResistanceReading::LiveCircuit { .. } => ("live_circuit", Json::Null),
            };
            c.readings.push(Json::obj(vec![
                ("analysis", "ohms".into()),
                ("instrument", i.reference().into()),
                ("signal", sig.to_string().into()),
                ("state", state.into()),
                ("ohms", ohms),
                ("display", formatted.into()),
            ]));
            continue;
        }
        writeln!(out, "{} ({sig}, {label}): {formatted}", i.reference()).map_err(|e| e.to_string())?;
    }
    if !found {
        return Err("no [[instrument]] with kind = 'multimeter' and mode = 'ohms' in circuit".into());
    }
    Ok(())
}
