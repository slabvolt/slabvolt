//! Structural checks that need no parts library (RFC 0003, "Validation").

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use toml::Spanned;

use crate::{
    BUS_KINDS, BUS_LEVELS, CircuitError, CircuitFile, IDEAL_PROFILE, INSTRUMENT_KINDS, InstrumentEntry,
    MULTIMETER_INPUTS, MULTIMETER_MODES, NetKind, ParamValue, SCOPE_PARAMS, SCOPE_TRIGGERS, SYMBOL_KINDS, SchematicPin,
    valid_rot,
};

/// What a ref names.
#[derive(Clone, Copy)]
pub enum RefTarget {
    /// Index into `components`.
    Component(usize),
    /// Index into `symbols`.
    Symbol(usize),
}

/// Refs by lower-case name: (target, ref as written).
pub fn ref_table(file: &CircuitFile) -> BTreeMap<String, (RefTarget, &str)> {
    let mut refs = BTreeMap::new();
    for (i, c) in file.components.iter().enumerate() {
        refs.entry(c.reference().to_lowercase())
            .or_insert((RefTarget::Component(i), c.reference()));
    }
    for (i, s) in file.symbols.iter().enumerate() {
        refs.entry(s.reference().to_lowercase())
            .or_insert((RefTarget::Symbol(i), s.reference()));
    }
    refs
}

/// Split `REF.PIN` at the first dot; `None` unless both halves are non-empty.
pub fn split_pin(s: &str) -> Option<(&str, &str)> {
    s.split_once('.').filter(|(r, p)| !r.is_empty() && !p.is_empty())
}

/// Byte offset of a `[name]` table header line, or 0.
pub(crate) fn header_offset(src: &str, header: &str) -> usize {
    let mut offset = 0;
    for line in src.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with(header) {
            return offset + (line.len() - trimmed.len());
        }
        offset += line.len();
    }
    0
}

/// Span of a value, or of a table header when the value was defaulted.
fn span_or_header(src: &str, v: &Spanned<String>, header: &str) -> Range<usize> {
    let s = v.span();
    if s == (0..0) {
        let at = header_offset(src, header);
        at..at
    } else {
        s
    }
}

fn valid_ref(r: &str) -> bool {
    !r.is_empty() && r.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// A profile id: `ideal` or `<vendor>.<model>`, each half letters, digits, `_` or `-`.
fn valid_profile(p: &str) -> bool {
    p == IDEAL_PROFILE || p.split_once('.').is_some_and(|(v, m)| valid_ref(v) && valid_ref(m))
}

/// Seconds in a time such as `1ms`, `250us`, `10ns`, `2s` or `1e-3`; `None`
/// unless it is a positive finite time.
pub(crate) fn parse_time(s: &str) -> Option<f64> {
    let t = s.trim();
    let (num, scale) = [("ns", 1e-9), ("us", 1e-6), ("\u{b5}s", 1e-6), ("ms", 1e-3), ("s", 1.0)]
        .iter()
        .find_map(|(suffix, k)| t.strip_suffix(suffix).map(|n| (n, *k)))
        .unwrap_or((t, 1.0));
    let v: f64 = num.trim().parse().ok()?;
    (v.is_finite() && v > 0.0).then_some(v * scale)
}

/// True when an instrument probe entry is an inline signal rather than a probe name.
pub fn is_inline_signal(s: &str) -> bool {
    s.contains('(')
}

fn valid_sha(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Problem with a firmware path, if any.
fn path_problem(p: &str) -> Option<&'static str> {
    if p.is_empty() {
        Some("firmware path is empty")
    } else if p.contains('\\') {
        Some("firmware paths use '/' as the separator")
    } else if p.starts_with('/') || p.contains(':') {
        Some("firmware paths must be relative to the circuit file")
    } else {
        None
    }
}

struct Sink<'a> {
    src: &'a str,
    out: Vec<CircuitError>,
}

impl Sink<'_> {
    fn err(&mut self, span: Range<usize>, msg: impl Into<String>) {
        self.out.push(CircuitError::at(self.src, span, msg));
    }
}

/// Every structural problem in `file`, sorted by position (file order).
///
/// Checks: unique refs across components and symbols (case-insensitive, letters,
/// digits, `_` and `-` only); net pins are `REF.PIN` with a known ref (and a
/// symbol's own pin for symbols); a `REF.PIN` sits on at most one net, once;
/// unique net names (case-insensitive); exactly one net named `[circuit] ground`,
/// and it alone has `kind = "ground"`; every routed schematic pin is on a net and
/// drawn once; slide parameters are numeric when set; known symbol kinds;
/// firmware paths are relative with `/` separators and hashes are 64 lower-case
/// hex characters; partitions come with their hash; positive `[sim]` steps;
/// unique, non-empty probe names; instruments (RFC 0004) with a unique ref, a
/// known kind, a mode only on (and always on) a multimeter, a profile id of the
/// right shape, probes that name a `[[probe]]` or are inline signals (a
/// multimeter takes exactly one) and known, well-typed `params`.
///
/// Signal grammar and resolution need the parts library:
/// `library::check_signals` (feature `engine`).
pub fn diagnostics(src: &str, file: &CircuitFile) -> Vec<CircuitError> {
    let mut s = Sink { src, out: Vec::new() };

    // Sim settings.
    let sim = &file.sim;
    let sim_at = header_offset(src, "[sim]");
    if sim.quantum_us == 0 {
        s.err(sim_at..sim_at, "[sim] quantum_us must be at least 1");
    }
    if !(sim.max_step.is_finite() && sim.max_step > 0.0) {
        s.err(sim_at..sim_at, "[sim] max_step must be a positive number of seconds");
    }
    if sim.temperature_c.is_some_and(|t| !t.is_finite()) {
        s.err(sim_at..sim_at, "[sim] temperature_c must be finite");
    }
    if !sim.ic.is_empty() && !sim.uic {
        s.err(sim_at..sim_at, "[sim] ic needs uic = true");
    }
    for (net, v) in &sim.ic {
        if !v.is_finite() {
            s.err(sim_at..sim_at, format!("[sim] ic.{net} must be finite"));
        }
        if !file.nets.iter().any(|n| n.name.get_ref() == net) {
            s.err(sim_at..sim_at, format!("[sim] ic names unknown net '{net}'"));
        }
    }

    // Refs.
    let mut seen: BTreeMap<String, &str> = BTreeMap::new();
    let all_refs = file
        .components
        .iter()
        .map(|c| &c.reference)
        .chain(file.symbols.iter().map(|y| &y.reference))
        .chain(file.instruments.iter().map(|i| &i.reference));
    for r in all_refs {
        let name = r.get_ref();
        if !valid_ref(name) {
            s.err(r.span(), format!("ref '{name}' must be letters, digits, '_' or '-'"));
        }
        if let Some(first) = seen.get(&name.to_lowercase()) {
            s.err(r.span(), format!("duplicate ref '{name}' (already used by '{first}')"));
        } else {
            seen.insert(name.to_lowercase(), name);
        }
    }
    let refs = ref_table(file);

    // Component rotation and groups.
    for c in &file.components {
        if !valid_rot(c.rot) {
            s.err(
                c.reference.span(),
                format!("{}: rot must be 0, 90, 180 or 270 (got {})", c.reference(), c.rot),
            );
        }
        if let Some(sch) = &c.schematic {
            for g in &sch.groups {
                if g.trim().is_empty() {
                    s.err(
                        c.reference.span(),
                        format!("{}: group name must not be empty", c.reference()),
                    );
                }
            }
        }
    }

    // Symbols.
    for y in &file.symbols {
        if !SYMBOL_KINDS.contains(&y.kind.get_ref().as_str()) {
            s.err(
                y.kind.span(),
                format!(
                    "unknown symbol kind '{}' (expected {})",
                    y.kind.get_ref(),
                    SYMBOL_KINDS.join(", ")
                ),
            );
        }
        if !valid_rot(y.rot) {
            s.err(
                y.reference.span(),
                format!("{}: rot must be 0, 90, 180 or 270 (got {})", y.reference(), y.rot),
            );
        }
        if y.net.is_some() && y.kind.get_ref().as_str() != "power" {
            s.err(
                y.reference.span(),
                format!(
                    "{}: net is only valid on power symbols (got kind '{}')",
                    y.reference(),
                    y.kind.get_ref()
                ),
            );
        }
        for g in &y.groups {
            if g.trim().is_empty() {
                s.err(
                    y.reference.span(),
                    format!("{}: group name must not be empty", y.reference()),
                );
            }
        }
    }

    // Nets and their pins.
    let mut net_names: BTreeMap<String, &str> = BTreeMap::new();
    let mut on_net: BTreeMap<(String, String), &str> = BTreeMap::new();
    for net in &file.nets {
        let name = net.name();
        if name.is_empty() {
            s.err(net.name.span(), "net name is empty");
        }
        if net_names.insert(name.to_lowercase(), name).is_some() {
            s.err(net.name.span(), format!("duplicate net name '{name}'"));
        }
        for pin in &net.pins {
            let text = pin.get_ref();
            let Some((r, p)) = split_pin(text) else {
                s.err(pin.span(), format!("expected REF.PIN, got '{text}'"));
                continue;
            };
            let Some(&(target, _)) = refs.get(&r.to_lowercase()) else {
                s.err(pin.span(), format!("'{text}': unknown ref '{r}'"));
                continue;
            };
            if let RefTarget::Symbol(i) = target {
                let y = &file.symbols[i];
                if !y.pins.iter().any(|sp| sp.pin.get_ref().eq_ignore_ascii_case(p)) {
                    s.err(
                        pin.span(),
                        format!("'{text}': symbol '{}' has no pin '{p}'", y.reference()),
                    );
                    continue;
                }
            }
            let key = (r.to_lowercase(), p.to_lowercase());
            match on_net.get(&key) {
                Some(&other) if other == name => {
                    s.err(pin.span(), format!("'{text}' is listed twice on net '{name}'"));
                }
                Some(&other) => {
                    s.err(pin.span(), format!("'{text}' is already on net '{other}'"));
                }
                None => {
                    on_net.insert(key, name);
                }
            }
        }
    }

    // Power symbol net bindings.
    for y in &file.symbols {
        if y.kind.get_ref().as_str() == "power"
            && let Some(net_name) = &y.net
        {
            if net_name.is_empty() {
                s.err(
                    y.reference.span(),
                    format!("{}: power symbol net is empty", y.reference()),
                );
            } else if !net_names.contains_key(&net_name.to_lowercase()) {
                s.err(
                    y.reference.span(),
                    format!("{}: power symbol names unknown net '{net_name}'", y.reference()),
                );
            }
        }
    }

    // Placed net labels.
    for l in &file.labels {
        let name = l.net();
        if name.is_empty() {
            s.err(l.net.span(), "label net name is empty");
        } else if !net_names.contains_key(&name.to_lowercase()) {
            s.err(l.net.span(), format!("label names unknown net '{name}'"));
        }
        if !l.at[0].is_finite() || !l.at[1].is_finite() {
            s.err(l.net.span(), format!("label '{name}': at coordinates must be finite"));
        }
        if !valid_rot(l.rot) {
            s.err(
                l.net.span(),
                format!("label '{name}': rot must be 0, 90, 180 or 270 (got {})", l.rot),
            );
        }
    }

    // No-connect pins: each pin once, and not also wired.
    for c in &file.components {
        let r = c.reference();
        let mut seen = BTreeSet::new();
        for pin in &c.nc {
            let p = pin.get_ref();
            if !seen.insert(p.to_lowercase()) {
                s.err(pin.span(), format!("{r}: no-connect pin '{p}' is listed twice"));
            } else if let Some(net) = on_net.get(&(r.to_lowercase(), p.to_lowercase())) {
                s.err(
                    pin.span(),
                    format!("{r}.{p} is marked no-connect but is on net '{net}'"),
                );
            }
        }
    }

    // Ground.
    let ground = file.circuit.ground.get_ref();
    let ground_span = span_or_header(src, &file.circuit.ground, "[circuit]");
    match file.nets.iter().find(|n| n.name().eq_ignore_ascii_case(ground)) {
        None => s.err(
            ground_span,
            format!("ground net '{ground}' has no [[net]] (declare it with kind = \"ground\")"),
        ),
        Some(n) if n.kind != NetKind::Ground => s.err(
            n.name.span(),
            format!("net '{}' is the ground net and needs kind = \"ground\"", n.name()),
        ),
        Some(_) => {}
    }
    for n in &file.nets {
        if n.kind == NetKind::Ground && !n.name().eq_ignore_ascii_case(ground) {
            s.err(
                n.name.span(),
                format!(
                    "only the ground net '{ground}' may have kind = \"ground\" (set [circuit] ground to change it)"
                ),
            );
        }
    }

    // Schematic pins.
    let check_pins = |s: &mut Sink<'_>, r: &str, pins: &[SchematicPin]| {
        let mut drawn = BTreeSet::new();
        for sp in pins {
            let p = sp.pin.get_ref();
            if !drawn.insert(p.to_lowercase()) {
                s.err(sp.pin.span(), format!("{r}: pin '{p}' is drawn twice"));
                continue;
            }
            let nc = file
                .components
                .iter()
                .find(|c| c.reference().eq_ignore_ascii_case(r))
                .is_some_and(|c| c.nc.iter().any(|n| n.get_ref().eq_ignore_ascii_case(p)));
            if !sp.stub && !nc && !on_net.contains_key(&(r.to_lowercase(), p.to_lowercase())) {
                s.err(
                    sp.pin.span(),
                    format!("{r}.{p} is drawn but not on any net (connect it or set stub = true)"),
                );
            }
        }
    };
    for c in &file.components {
        let Some(sch) = &c.schematic else { continue };
        check_pins(&mut s, c.reference(), &sch.pins);
        for sp in &sch.pins {
            let Some(slide) = &sp.slide else { continue };
            let param = slide.param.get_ref();
            if c.params.get(param).is_some_and(|v| v.as_number().is_none()) {
                s.err(
                    slide.param.span(),
                    format!("{}: slide parameter '{param}' is not a number", c.reference()),
                );
            }
        }
    }
    for y in &file.symbols {
        check_pins(&mut s, y.reference(), &y.pins);
        for sp in &y.pins {
            if let Some(slide) = &sp.slide {
                s.err(
                    slide.param.span(),
                    format!("{}: symbol pins cannot slide", y.reference()),
                );
            }
        }
    }

    // Firmware references.
    for c in &file.components {
        let Some(fw) = &c.firmware else { continue };
        let paths = std::iter::once((&fw.app, Some(&fw.app_sha256), "app_sha256")).chain(
            fw.partitions
                .iter()
                .map(|p| (p, fw.partitions_sha256.as_ref(), "partitions_sha256")),
        );
        for (path, sha, sha_key) in paths {
            if let Some(problem) = path_problem(path.get_ref()) {
                s.err(path.span(), format!("{}: {problem}", c.reference()));
            }
            match sha {
                None => s.err(
                    path.span(),
                    format!("{}: partitions needs a {sha_key} next to it", c.reference()),
                ),
                Some(h) if !valid_sha(h.get_ref()) => s.err(
                    h.span(),
                    format!(
                        "{}: {sha_key} must be 64 lower-case hex characters (SHA-256)",
                        c.reference()
                    ),
                ),
                Some(_) => {}
            }
        }
        if let (None, Some(h)) = (&fw.partitions, &fw.partitions_sha256) {
            s.err(
                h.span(),
                format!("{}: partitions_sha256 without partitions", c.reference()),
            );
        }
    }

    // Probes and instruments.
    let mut probe_names = BTreeSet::new();
    for p in &file.probes {
        let name = p.name();
        if name.trim().is_empty() {
            s.err(p.name.span(), "probe name is empty");
        } else if !probe_names.insert(name) {
            s.err(p.name.span(), format!("duplicate probe name '{name}'"));
        }
    }
    for i in &file.instruments {
        check_instrument(&mut s, i, &probe_names);
    }

    // Named buses (RFC 0002 / B2).
    let declared_nets: BTreeSet<&str> = file
        .nets
        .iter()
        .map(|n| n.name.get_ref().as_str())
        .chain(std::iter::once(file.circuit.ground.get_ref().as_str()))
        .collect();
    let mut bus_names = BTreeSet::new();
    for b in &file.buses {
        let name = b.name();
        if name.trim().is_empty() {
            s.err(b.name.span(), "bus name cannot be empty");
        } else if !bus_names.insert(name) {
            s.err(b.name.span(), format!("duplicate bus name '{name}'"));
        }
        if !BUS_KINDS.contains(&b.kind()) {
            s.err(
                b.kind.span(),
                format!(
                    "bus '{name}': unknown bus kind '{}' (expected one of {})",
                    b.kind(),
                    BUS_KINDS.join(", ")
                ),
            );
        }
        if let Some(lvl) = &b.level
            && !BUS_LEVELS.contains(&lvl.get_ref().as_str())
        {
            s.err(
                lvl.span(),
                format!(
                    "bus '{name}': unknown bus level '{}' (expected one of {})",
                    lvl.get_ref(),
                    BUS_LEVELS.join(", ")
                ),
            );
        }
        for (role, net) in &b.nets {
            if !declared_nets.contains(net.get_ref().as_str()) {
                s.err(
                    net.span(),
                    format!("bus '{name}': role '{role}' references unknown net '{}'", net.get_ref()),
                );
            }
        }
    }

    // Interconnect settings, [[wire]], and [[trace]] (W1, #142).
    check_interconnects(&mut s, src, file);

    // Breadboard settings, component placements, and jumpers (#134).
    check_breadboard(&mut s, file);

    let mut out = s.out;
    out.sort_by_key(|e| (e.line, e.column));
    out
}

fn check_instrument(s: &mut Sink<'_>, i: &InstrumentEntry, probe_names: &BTreeSet<&str>) {
    let r = i.reference();
    let kind = i.kind();
    if !INSTRUMENT_KINDS.contains(&kind) {
        s.err(
            i.kind.span(),
            format!(
                "{r}: unknown instrument kind '{kind}' (expected {})",
                INSTRUMENT_KINDS.join(", ")
            ),
        );
    }
    match (&i.mode, kind == "multimeter") {
        (None, true) => s.err(
            i.kind.span(),
            format!("{r}: a multimeter needs a mode ({})", MULTIMETER_MODES.join(", ")),
        ),
        (Some(m), true) if !MULTIMETER_MODES.contains(&m.get_ref().as_str()) => s.err(
            m.span(),
            format!(
                "{r}: unknown multimeter mode '{}' (expected {})",
                m.get_ref(),
                MULTIMETER_MODES.join(", ")
            ),
        ),
        (Some(m), false) => s.err(m.span(), format!("{r}: only a multimeter has a mode")),
        _ => {}
    }
    if let Some(p) = &i.profile
        && !valid_profile(p.get_ref())
    {
        s.err(
            p.span(),
            format!(
                "{r}: profile '{}' must be \"{IDEAL_PROFILE}\" or <vendor>.<model>",
                p.get_ref()
            ),
        );
    }
    if i.probes.is_empty() {
        s.err(i.reference.span(), format!("{r}: probes is empty"));
    }
    if kind == "multimeter" && i.probes.len() > 1 {
        s.err(
            i.probes[1].span(),
            format!("{r}: a multimeter reads one signal (use v(a,b) for a voltage between two nets)"),
        );
    }
    if kind == "uart" && i.probes.len() > 2 {
        s.err(
            i.probes[2].span(),
            format!("{r}: a UART console reads TX and optionally RX, e.g. [\"d(U1.TX)\", \"d(U1.RX)\"]"),
        );
    }
    for p in &i.probes {
        let text = p.get_ref();
        if !is_inline_signal(text) && !probe_names.contains(text.as_str()) {
            s.err(
                p.span(),
                format!("{r}: no [[probe]] named '{text}' (inline signals look like v(net) or i(R1))"),
            );
        }
    }
    for (k, v) in &i.params {
        let problem = match (kind, k.as_str(), v) {
            ("scope", "time_div", ParamValue::Text(t)) if parse_time(t).is_some() => None,
            ("scope", "time_div", _) => Some("time_div must be a time such as \"1ms\"".to_owned()),
            ("scope", "trigger", ParamValue::Text(t)) if SCOPE_TRIGGERS.contains(&t.as_str()) => None,
            ("scope", "trigger", _) => Some(format!("trigger must be one of {}", SCOPE_TRIGGERS.join(", "))),
            ("scope", "level", ParamValue::Number(x)) if x.is_finite() => None,
            ("scope", "level", _) => Some("level must be a number (volts or amps of the first channel)".into()),
            ("multimeter", "input", ParamValue::Text(t)) if MULTIMETER_INPUTS.contains(&t.as_str()) => None,
            ("multimeter", "input", _) => Some(format!("input must be one of {}", MULTIMETER_INPUTS.join(", "))),
            ("uart", "baud", ParamValue::Number(x)) if x.is_finite() && *x > 0.0 => None,
            ("uart", "baud", _) => Some("baud must be a positive number, e.g. 115200".into()),
            ("logic", "sample_rate", ParamValue::Number(x)) if x.is_finite() && *x > 0.0 => None,
            ("logic", "sample_rate", _) => Some("sample_rate must be a positive number in Hz, e.g. 25e6".into()),
            ("scope", other, _) => Some(format!(
                "unknown scope param '{other}' (expected {})",
                SCOPE_PARAMS.join(", ")
            )),
            (_, other, _) => Some(format!("unknown {kind} param '{other}'")),
        };
        if let Some(problem) = problem {
            s.err(i.reference.span(), format!("{r}: {problem}"));
        }
    }
}

/// The first structural problem, if any.
pub(crate) fn validate(src: &str, file: &CircuitFile) -> Result<(), CircuitError> {
    match diagnostics(src, file).into_iter().next() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

fn check_interconnects(s: &mut Sink<'_>, src: &str, file: &CircuitFile) {
    let ic = &file.interconnect;
    let ic_at = header_offset(src, "[interconnect]");
    if ic.ambient_c.is_some_and(|t| !t.is_finite()) {
        s.err(ic_at..ic_at, "[interconnect] ambient_c must be finite");
    }
    if !(ic.drop_warn.is_finite() && ic.drop_warn > 0.0 && ic.drop_warn <= 1.0) {
        s.err(ic_at..ic_at, "[interconnect] drop_warn must be in (0, 1]");
    }
    let wd = &ic.defaults.wire;
    if !(wd.size_mm2.is_finite() && wd.size_mm2 > 0.0) {
        s.err(ic_at..ic_at, "[interconnect.defaults.wire] size_mm2 must be positive");
    }
    if !(wd.length_mm.is_finite() && wd.length_mm > 0.0) {
        s.err(ic_at..ic_at, "[interconnect.defaults.wire] length_mm must be positive");
    }
    if !(wd.insulation.rated_c.is_finite() && wd.insulation.rated_c > -273.15) {
        s.err(
            ic_at..ic_at,
            "[interconnect.defaults.wire] insulation.rated_c must be finite and > -273.15",
        );
    }
    let td = &ic.defaults.trace;
    if !(td.width_mm.is_finite() && td.width_mm > 0.0) {
        s.err(ic_at..ic_at, "[interconnect.defaults.trace] width_mm must be positive");
    }
    if !(td.copper_um.is_finite() && td.copper_um > 0.0) {
        s.err(ic_at..ic_at, "[interconnect.defaults.trace] copper_um must be positive");
    }
    if !(td.length_mm.is_finite() && td.length_mm > 0.0) {
        s.err(ic_at..ic_at, "[interconnect.defaults.trace] length_mm must be positive");
    }
    if !(td.max_temp_rise_c.is_finite() && td.max_temp_rise_c > 0.0) {
        s.err(
            ic_at..ic_at,
            "[interconnect.defaults.trace] max_temp_rise_c must be positive",
        );
    }

    // Map lower-case net name -> set of lower-case pins on that net.
    let mut net_pins: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for n in &file.nets {
        let pins = n.pins.iter().map(|p| p.get_ref().to_ascii_lowercase()).collect();
        net_pins.insert(n.name().to_ascii_lowercase(), pins);
    }

    let check_endpoints =
        |s: &mut Sink<'_>, label: &str, net: &Spanned<String>, from: &Spanned<String>, to: &Spanned<String>| {
            let net_lc = net.get_ref().to_ascii_lowercase();
            let Some(pins) = net_pins.get(&net_lc) else {
                s.err(net.span(), format!("{label}: unknown net '{}'", net.get_ref()));
                return;
            };
            if split_pin(from.get_ref()).is_none() {
                s.err(
                    from.span(),
                    format!("{label}: from '{}' must be REF.PIN", from.get_ref()),
                );
            } else if !pins.contains(&from.get_ref().to_ascii_lowercase()) {
                s.err(
                    from.span(),
                    format!("{label}: pin '{}' is not on net '{}'", from.get_ref(), net.get_ref()),
                );
            }
            if split_pin(to.get_ref()).is_none() {
                s.err(to.span(), format!("{label}: to '{}' must be REF.PIN", to.get_ref()));
            } else if !pins.contains(&to.get_ref().to_ascii_lowercase()) {
                s.err(
                    to.span(),
                    format!("{label}: pin '{}' is not on net '{}'", to.get_ref(), net.get_ref()),
                );
            }
            if from.get_ref().eq_ignore_ascii_case(to.get_ref()) {
                s.err(
                    to.span(),
                    format!("{label}: from and to cannot be the same pin '{}'", to.get_ref()),
                );
            }
        };

    for (idx, w) in file.wires.iter().enumerate() {
        let label = format!("wire '{}'", w.display_name(idx));
        check_endpoints(s, &label, &w.net, &w.from, &w.to);
        if w.size_mm2.is_some() && w.awg.is_some() {
            s.err(
                w.net.span(),
                format!("{label}: specify either size_mm2 or awg, not both"),
            );
        }
        if let Some(a) = w.size_mm2
            && !(a.is_finite() && a > 0.0)
        {
            s.err(w.net.span(), format!("{label}: size_mm2 must be positive"));
        }
        if let Some(awg) = w.awg
            && !(awg.is_finite() && (-3.0..=50.0).contains(&awg))
        {
            s.err(w.net.span(), format!("{label}: awg must be between -3 (4/0) and 50"));
        }
        if let Some(l) = w.length_mm
            && !(l.is_finite() && l > 0.0)
        {
            s.err(w.net.span(), format!("{label}: length_mm must be positive"));
        }
        if let Some(ins) = &w.insulation {
            if !(ins.rated_c.is_finite() && ins.rated_c > -273.15) {
                s.err(
                    w.net.span(),
                    format!("{label}: insulation.rated_c must be finite and > -273.15"),
                );
            }
            if let Some(v) = ins.rated_v
                && !(v.is_finite() && v > 0.0)
            {
                s.err(w.net.span(), format!("{label}: insulation.rated_v must be positive"));
            }
        }
        if let Some(a) = w.ampacity_a
            && !(a.is_finite() && a > 0.0)
        {
            s.err(w.net.span(), format!("{label}: ampacity_a must be positive"));
        }
    }

    for (idx, t) in file.traces.iter().enumerate() {
        let label = format!("trace '{}'", t.display_name(idx));
        check_endpoints(s, &label, &t.net, &t.from, &t.to);
        if t.copper_um.is_some() && t.copper_oz.is_some() {
            s.err(
                t.net.span(),
                format!("{label}: specify either copper_um or copper_oz, not both"),
            );
        }
        if let Some(w_mm) = t.width_mm
            && !(w_mm.is_finite() && w_mm > 0.0)
        {
            s.err(t.net.span(), format!("{label}: width_mm must be positive"));
        }
        if let Some(um) = t.copper_um
            && !(um.is_finite() && um > 0.0)
        {
            s.err(t.net.span(), format!("{label}: copper_um must be positive"));
        }
        if let Some(oz) = t.copper_oz
            && !(oz.is_finite() && oz > 0.0)
        {
            s.err(t.net.span(), format!("{label}: copper_oz must be positive"));
        }
        if let Some(l) = t.length_mm
            && !(l.is_finite() && l > 0.0)
        {
            s.err(t.net.span(), format!("{label}: length_mm must be positive"));
        }
        if let Some(dt) = t.max_temp_rise_c
            && !(dt.is_finite() && dt > 0.0)
        {
            s.err(t.net.span(), format!("{label}: max_temp_rise_c must be positive"));
        }
        if let Some(vias) = &t.vias {
            if !(vias.drill_mm.is_finite() && vias.drill_mm > 0.0) {
                s.err(t.net.span(), format!("{label}: vias.drill_mm must be positive"));
            }
            if !(vias.plating_um.is_finite() && vias.plating_um > 0.0) {
                s.err(t.net.span(), format!("{label}: vias.plating_um must be positive"));
            }
            if let Some(b) = vias.board_mm
                && !(b.is_finite() && b > 0.0)
            {
                s.err(t.net.span(), format!("{label}: vias.board_mm must be positive"));
            }
        }
        if let Some(a) = t.ampacity_a
            && !(a.is_finite() && a > 0.0)
        {
            s.err(t.net.span(), format!("{label}: ampacity_a must be positive"));
        }
    }
}

fn check_breadboard(s: &mut Sink<'_>, file: &CircuitFile) {
    let kind = file
        .breadboard
        .as_ref()
        .map_or(crate::BreadboardKind::Board830, |b| b.board);
    for c in &file.components {
        let Some(bb) = &c.breadboard else { continue };
        let r = c.reference();
        if !valid_rot(bb.rot) {
            s.err(
                bb.hole.span(),
                format!("{r}: breadboard rot must be 0, 90, 180 or 270 (got {})", bb.rot),
            );
        }
        if !crate::is_valid_hole_coord(bb.hole.get_ref(), kind) {
            s.err(
                bb.hole.span(),
                format!(
                    "{r}: invalid breadboard hole '{}' for {}",
                    bb.hole.get_ref(),
                    kind.as_str()
                ),
            );
        }
        for (pin, hole) in &bb.pin_holes {
            if !crate::is_valid_hole_coord(hole, kind) {
                s.err(
                    bb.hole.span(),
                    format!("{r}.{pin}: invalid breadboard hole '{hole}' for {}", kind.as_str()),
                );
            }
        }
    }
    if let Some(bb) = &file.breadboard {
        for (idx, j) in bb.jumpers.iter().enumerate() {
            if !crate::is_valid_hole_coord(j.from.get_ref(), kind) {
                s.err(
                    j.from.span(),
                    format!(
                        "breadboard jumper #{}: invalid breadboard hole '{}' for {}",
                        idx + 1,
                        j.from.get_ref(),
                        kind.as_str()
                    ),
                );
            }
            if !crate::is_valid_hole_coord(j.to.get_ref(), kind) {
                s.err(
                    j.to.span(),
                    format!(
                        "breadboard jumper #{}: invalid breadboard hole '{}' for {}",
                        idx + 1,
                        j.to.get_ref(),
                        kind.as_str()
                    ),
                );
            }
            if j.from.get_ref().eq_ignore_ascii_case(j.to.get_ref()) {
                s.err(
                    j.to.span(),
                    format!(
                        "breadboard jumper #{}: 'from' and 'to' are the same breadboard hole '{}'",
                        idx + 1,
                        j.to.get_ref()
                    ),
                );
            }
        }
    }
}
