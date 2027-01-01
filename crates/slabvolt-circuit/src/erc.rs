//! Headless Electrical Rule Checks (ERC) shared between the desktop Checks
//! panel and `slabvolt circuit check` (#136, #168).
//!
//! Pure Rust, synchronous, non-blocking, and wasm32-safe.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use slabvolt_parts::PartFile;

use crate::{CircuitFile, ComponentEntry, NetEntry, NetKind, ParamValue};

/// Severity of an electrical rule check finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CheckSeverity {
    /// Informational note.
    Info,
    /// Non-fatal wiring or rating warning.
    Warning,
    /// Hard electrical error (e.g. missing ground, shorted rail, abs-max exceeded).
    Error,
}

impl CheckSeverity {
    /// Short uppercase badge text for the Checks UI.
    #[must_use]
    pub fn badge(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warning => "WARN",
            Self::Error => "ERR",
        }
    }

    /// Lowercase severity label for CLI and JSON output.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

/// One structured ERC finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckFinding {
    /// Stable rule id, e.g. `"erc.floating_pin"`, `"erc.led_no_resistor"`.
    pub id: &'static str,
    /// Finding severity.
    pub severity: CheckSeverity,
    /// Reference designators of the offending component(s), e.g. `["D1"]`.
    pub components: Vec<String>,
    /// Net names involved, e.g. `["gpio8"]`.
    pub nets: Vec<String>,
    /// Plain human-readable message that always names the component(s)/net(s).
    pub message: String,
    /// Datasheet source / clause when rating-backed.
    pub citation: Option<String>,
}

impl CheckFinding {
    /// First component ref or net name to highlight when the user clicks this finding.
    #[must_use]
    pub fn primary_target(&self) -> Option<&str> {
        self.components
            .first()
            .or_else(|| self.nets.first())
            .map(String::as_str)
    }
}

/// Solved circuit operating point (from live simulation or paused DC preview).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OperatingPoint {
    /// Net voltages in volts, keyed by lowercase net name.
    pub nodes: BTreeMap<String, f64>,
    /// Currents into each pin in amperes, keyed by lowercase component refdes, in `PartFile::pins` order.
    pub pin_currents: BTreeMap<String, Vec<f64>>,
}

impl OperatingPoint {
    /// Build an operating point from `(net, volts)` and `(refdes, pin_currents)` slices.
    #[must_use]
    pub fn from_slices(nodes: &[(String, f64)], pin_currents: &[(String, Vec<f64>)]) -> Self {
        Self {
            nodes: nodes.iter().map(|(n, v)| (n.to_ascii_lowercase(), *v)).collect(),
            pin_currents: pin_currents
                .iter()
                .map(|(r, c)| (r.to_ascii_lowercase(), c.clone()))
                .collect(),
        }
    }

    /// True when neither node voltages nor pin currents are populated.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.pin_currents.is_empty()
    }
}

/// Run static and cited-rating ERC rules against `file` using an explicit part-id map.
#[must_use]
pub fn run_checks_with_parts(
    file: &CircuitFile,
    parts: &BTreeMap<String, PartFile>,
    supply_volts_override: Option<f64>,
) -> Vec<CheckFinding> {
    run_checks_with_op(file, parts, supply_volts_override, None)
}

/// Run all ERC rules against `file`, including operating-point checks when `op` is present.
#[must_use]
pub fn run_checks_with_op(
    file: &CircuitFile,
    parts: &BTreeMap<String, PartFile>,
    supply_volts_override: Option<f64>,
    op: Option<&OperatingPoint>,
) -> Vec<CheckFinding> {
    let mut findings = Vec::new();
    if file.components.is_empty() && file.symbols.is_empty() {
        return findings;
    }

    let rail_sources = collect_rail_sources(file, parts, supply_volts_override);

    check_no_ground(file, &mut findings);
    check_floating_pins(file, parts, &mut findings);
    check_shorted_supplies(file, parts, &mut findings);
    check_shorted_power_rails(file, &rail_sources, &mut findings);
    check_invalid_params(file, parts, &mut findings);
    check_led_no_resistor(file, parts, &mut findings);
    check_supply_too_high(file, parts, &rail_sources, &mut findings);
    check_gpio_overvoltage(file, parts, &rail_sources, op, &mut findings);
    check_logic_level_mismatch(file, parts, &rail_sources, &mut findings);
    check_missing_decoupling(file, parts, &mut findings);
    check_i2c_pullup(file, parts, &rail_sources, &mut findings);
    if let Some(op) = op
        && !op.is_empty()
    {
        check_reversed_polarity(file, parts, op, &mut findings);
        check_over_current_and_power(file, parts, op, &mut findings);
    }

    // Deterministic order: Error -> Warning -> Info, then rule id, then components.
    findings.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then_with(|| a.id.cmp(b.id))
            .then_with(|| a.components.cmp(&b.components))
            .then_with(|| a.message.cmp(&b.message))
    });
    findings
}

/// Enrich a raw solver or netlist build error with component names when available.
#[must_use]
pub fn format_solver_error(raw: &str, file: &CircuitFile) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Simulation failed".to_owned();
    }
    for c in &file.components {
        if trimmed.contains(c.reference()) {
            return trimmed.to_owned();
        }
    }
    for n in &file.nets {
        let name = n.name();
        if !name.is_empty() && trimmed.to_ascii_lowercase().contains(&name.to_ascii_lowercase()) {
            let mut refs: Vec<String> = Vec::new();
            for p in &n.pins {
                if let Some((r, _)) = split_pin(p.get_ref())
                    && !refs.iter().any(|x| x.eq_ignore_ascii_case(r))
                {
                    refs.push(r.to_owned());
                }
            }
            if !refs.is_empty() {
                return format!("{trimmed} (net '{name}': {})", refs.join(", "));
            }
        }
    }
    trimmed.to_owned()
}

/// Format one or more files' ERC findings as RFC-8259 JSON for CI tools.
#[must_use]
pub fn format_json_report(entries: &[(&str, &[CheckFinding])]) -> String {
    let mut out = String::from("[\n");
    for (fi, (path, findings)) in entries.iter().enumerate() {
        if fi > 0 {
            out.push_str(",\n");
        }
        let _ = write!(out, "  {{\n    \"file\": {},\n    \"findings\": [", json_str(path));
        for (i, f) in findings.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("\n      {");
            let _ = write!(out, "\"id\": {}, ", json_str(f.id));
            let _ = write!(out, "\"severity\": {}, ", json_str(f.severity.as_str()));
            out.push_str("\"components\": [");
            for (ci, c) in f.components.iter().enumerate() {
                if ci > 0 {
                    out.push_str(", ");
                }
                out.push_str(&json_str(c));
            }
            out.push_str("], \"nets\": [");
            for (ni, n) in f.nets.iter().enumerate() {
                if ni > 0 {
                    out.push_str(", ");
                }
                out.push_str(&json_str(n));
            }
            let _ = write!(out, "], \"message\": {}", json_str(&f.message));
            match &f.citation {
                Some(c) => {
                    let _ = write!(out, ", \"citation\": {}", json_str(c));
                }
                None => out.push_str(", \"citation\": null"),
            }
            out.push('}');
        }
        if !findings.is_empty() {
            out.push_str("\n    ");
        }
        out.push_str("]\n  }");
    }
    out.push_str("\n]\n");
    out
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ── Helpers ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct RailSource {
    refdes: String,
    pin: String,
    volts: f64,
}

fn split_pin(pin: &str) -> Option<(&str, &str)> {
    pin.split_once('.')
}

fn ground_net_name(file: &CircuitFile) -> &str {
    let g = file.circuit.ground.get_ref().as_str();
    if g.is_empty() { "gnd" } else { g }
}

fn is_ground_net(file: &CircuitFile, net: &NetEntry) -> bool {
    net.name().eq_ignore_ascii_case(ground_net_name(file)) || net.kind == NetKind::Ground
}

fn pin_matches(pin_ref: &str, comp_ref: &str, pin_num: &str, pin_name: &str) -> bool {
    let Some((r, p)) = split_pin(pin_ref) else {
        return false;
    };
    r.eq_ignore_ascii_case(comp_ref)
        && (p.eq_ignore_ascii_case(pin_num) || (!pin_name.is_empty() && p.eq_ignore_ascii_case(pin_name)))
}

fn is_pin_nc(comp: &ComponentEntry, pin_num: &str, pin_name: &str) -> bool {
    comp.nc.iter().any(|n| {
        let s = n.get_ref();
        s.eq_ignore_ascii_case(pin_num) || (!pin_name.is_empty() && s.eq_ignore_ascii_case(pin_name))
    })
}

fn net_has_symbol(file: &CircuitFile, net: &NetEntry) -> bool {
    let sym_refs: BTreeSet<String> = file
        .symbols
        .iter()
        .map(|s| s.reference().to_ascii_lowercase())
        .collect();
    net.pins
        .iter()
        .any(|p| split_pin(p.get_ref()).is_some_and(|(r, _)| sym_refs.contains(&r.to_ascii_lowercase())))
}

fn is_bench_psu(comp: &ComponentEntry, parts: &BTreeMap<String, PartFile>) -> bool {
    comp.part_id() == "bench.psu"
        || parts
            .get(comp.part_id())
            .is_some_and(|p| p.part.model == "rust:bench-psu")
}

fn psu_voltage(comp: &ComponentEntry, override_v: Option<f64>) -> Option<f64> {
    if let Some(ParamValue::Bool(false)) = comp.params.get("on") {
        return None;
    }
    if let Some(v) = override_v {
        return Some(v);
    }
    match comp.params.get("volts") {
        Some(ParamValue::Number(v)) if v.is_finite() => Some(*v),
        _ => Some(3.3),
    }
}

fn regulator_vout_voltage(comp: &ComponentEntry, part: &PartFile) -> Option<f64> {
    if !part.part.category.starts_with("power/regulator") {
        return None;
    }
    part.pin("VOUT")?;
    if let Some(ParamValue::Number(v)) = comp.params.get("vout")
        && v.is_finite()
    {
        return Some(*v);
    }
    if let Some(v) = part.analog_default("vout") {
        return Some(v);
    }
    part.electrical
        .get("vout")
        .and_then(|val| val.as_table().and_then(|t| t.get("typ").and_then(|v| v.as_float())))
}

fn collect_rail_sources(
    file: &CircuitFile,
    parts: &BTreeMap<String, PartFile>,
    supply_volts_override: Option<f64>,
) -> BTreeMap<String, Vec<RailSource>> {
    let psu_count = file.components.iter().filter(|c| is_bench_psu(c, parts)).count();
    let effective_override = if psu_count <= 1 { supply_volts_override } else { None };
    let mut map: BTreeMap<String, Vec<RailSource>> = BTreeMap::new();
    for comp in &file.components {
        if is_bench_psu(comp, parts) {
            let Some(volts) = psu_voltage(comp, effective_override) else {
                continue;
            };
            let plus = format!("{}.+", comp.reference());
            for net in &file.nets {
                if net.pins.iter().any(|p| p.get_ref().eq_ignore_ascii_case(&plus)) {
                    map.entry(net.name().to_ascii_lowercase())
                        .or_default()
                        .push(RailSource {
                            refdes: comp.reference().to_owned(),
                            pin: "+".to_owned(),
                            volts,
                        });
                }
            }
        } else if let Some(part) = parts.get(comp.part_id())
            && let Some(vout) = regulator_vout_voltage(comp, part)
            && let Some(vout_pin) = part.pin("VOUT")
        {
            for net in &file.nets {
                if net
                    .pins
                    .iter()
                    .any(|p| pin_matches(p.get_ref(), comp.reference(), &vout_pin.number, &vout_pin.name))
                {
                    map.entry(net.name().to_ascii_lowercase())
                        .or_default()
                        .push(RailSource {
                            refdes: comp.reference().to_owned(),
                            pin: "VOUT".to_owned(),
                            volts: vout,
                        });
                }
            }
        }
    }
    map
}

fn rail_voltage_for_net(net_name: &str, rail_sources: &BTreeMap<String, Vec<RailSource>>) -> Option<f64> {
    rail_sources
        .get(&net_name.to_ascii_lowercase())
        .and_then(|v| v.iter().map(|s| s.volts).reduce(f64::max))
}

fn component_rail_voltage(
    file: &CircuitFile,
    comp: &ComponentEntry,
    part: &PartFile,
    rail_sources: &BTreeMap<String, Vec<RailSource>>,
) -> Option<f64> {
    for pin in &part.pins {
        if pin.kind.as_deref() != Some("power") {
            continue;
        }
        let uname = pin.name.to_ascii_uppercase();
        if matches!(uname.as_str(), "GND" | "VSS" | "VEE" | "AGND" | "DGND") {
            continue;
        }
        for net in &file.nets {
            if net
                .pins
                .iter()
                .any(|p| pin_matches(p.get_ref(), comp.reference(), &pin.number, &pin.name))
                && let Some(v) = rail_voltage_for_net(net.name(), rail_sources)
            {
                return Some(v);
            }
        }
    }
    None
}

fn find_net_for_pin<'a>(file: &'a CircuitFile, comp_ref: &str, part: &PartFile, pin_key: &str) -> Option<&'a NetEntry> {
    let pin = part.pin(pin_key)?;
    file.nets.iter().find(|n| {
        n.pins
            .iter()
            .any(|p| pin_matches(p.get_ref(), comp_ref, &pin.number, &pin.name))
    })
}

fn is_i2c_net(file: &CircuitFile, net: &NetEntry, parts: &BTreeMap<String, PartFile>) -> bool {
    for bus in &file.buses {
        if bus.kind().eq_ignore_ascii_case("i2c")
            && bus.nets.values().any(|n| n.get_ref().eq_ignore_ascii_case(net.name()))
        {
            return true;
        }
    }
    net.pins.iter().any(|p| {
        let Some((r, pin_id)) = split_pin(p.get_ref()) else {
            return false;
        };
        let Some(comp) = file.components.iter().find(|c| c.reference().eq_ignore_ascii_case(r)) else {
            return false;
        };
        let Some(part) = parts.get(comp.part_id()) else {
            return false;
        };
        part.pin(pin_id)
            .is_some_and(|pp| pp.name.eq_ignore_ascii_case("SDA") || pp.name.eq_ignore_ascii_case("SCL"))
    })
}

// ── Rules 1-6 (E5 baseline) ────────────────────────────────────────────────

fn check_no_ground(file: &CircuitFile, out: &mut Vec<CheckFinding>) {
    let gnd = ground_net_name(file);
    let has_ground_pins = file
        .nets
        .iter()
        .any(|n| (n.name().eq_ignore_ascii_case(gnd) || n.kind == NetKind::Ground) && !n.pins.is_empty());
    if !has_ground_pins {
        out.push(CheckFinding {
            id: "erc.no_ground",
            severity: CheckSeverity::Error,
            components: Vec::new(),
            nets: vec![gnd.to_owned()],
            message: format!("Ground net '{gnd}' has no connected pins; add a ground reference"),
            citation: None,
        });
    }
}

fn check_floating_pins(file: &CircuitFile, parts: &BTreeMap<String, PartFile>, out: &mut Vec<CheckFinding>) {
    for comp in &file.components {
        let cref = comp.reference();
        let part = parts.get(comp.part_id());
        let is_mcu = part.is_some_and(|p| matches!(p.part.model.as_str(), "rust:esp32c3" | "rust:esp32"));

        let mut pins_to_check: Vec<(String, String, String)> = Vec::new();
        if let Some(p) = part {
            for pin in &p.pins {
                if is_mcu {
                    let is_power = pin.kind.as_deref() == Some("power");
                    let on_single_pin_net = file.nets.iter().any(|n| {
                        n.pins.len() == 1
                            && n.pins
                                .iter()
                                .any(|np| pin_matches(np.get_ref(), cref, &pin.number, &pin.name))
                    });
                    if !is_power && !on_single_pin_net {
                        continue;
                    }
                }
                let label = if pin.name.is_empty() {
                    pin.number.clone()
                } else if pin.number.chars().all(|c| c.is_ascii_digit()) && !is_mcu {
                    let is_passive = p
                        .analog
                        .as_ref()
                        .is_some_and(|a| matches!(a.kind.as_str(), "resistor" | "capacitor" | "inductor"));
                    if pin.name.eq_ignore_ascii_case("1")
                        || pin.name.eq_ignore_ascii_case("2")
                        || pin.name == pin.number
                        || is_passive
                    {
                        pin.number.clone()
                    } else {
                        pin.name.clone()
                    }
                } else {
                    pin.name.clone()
                };
                pins_to_check.push((pin.number.clone(), pin.name.clone(), label));
            }
        } else if let Some(sch) = &comp.schematic {
            for pin in &sch.pins {
                if let Some(id) = &pin.id {
                    pins_to_check.push((id.clone(), id.clone(), id.clone()));
                }
            }
        }

        for (pin_num, pin_name, label) in pins_to_check {
            if is_pin_nc(comp, &pin_num, &pin_name) {
                continue;
            }
            let matching_nets: Vec<&NetEntry> = file
                .nets
                .iter()
                .filter(|n| {
                    n.pins
                        .iter()
                        .any(|np| pin_matches(np.get_ref(), cref, &pin_num, &pin_name))
                })
                .collect();

            if matching_nets.is_empty() {
                out.push(CheckFinding {
                    id: "erc.floating_pin",
                    severity: CheckSeverity::Warning,
                    components: vec![cref.to_owned()],
                    nets: Vec::new(),
                    message: format!("{cref}.{label} is unconnected"),
                    citation: None,
                });
            } else if matching_nets.len() == 1 {
                let net = matching_nets[0];
                let is_single = net.pins.len() <= 1 && !net_has_symbol(file, net);
                if is_single {
                    let nets = if net.label_hidden || net.name().starts_with("__") {
                        Vec::new()
                    } else {
                        vec![net.name().to_owned()]
                    };
                    out.push(CheckFinding {
                        id: "erc.floating_pin",
                        severity: CheckSeverity::Warning,
                        components: vec![cref.to_owned()],
                        nets,
                        message: format!("{cref}.{label} is unconnected"),
                        citation: None,
                    });
                }
            }
        }
    }
}

fn check_shorted_supplies(file: &CircuitFile, parts: &BTreeMap<String, PartFile>, out: &mut Vec<CheckFinding>) {
    for comp in &file.components {
        if !is_bench_psu(comp, parts) {
            continue;
        }
        let cref = comp.reference();
        let plus = format!("{cref}.+");
        let minus = format!("{cref}.-");
        for net in &file.nets {
            let has_plus = net.pins.iter().any(|p| p.get_ref().eq_ignore_ascii_case(&plus));
            let has_minus = net.pins.iter().any(|p| p.get_ref().eq_ignore_ascii_case(&minus));
            if has_plus && has_minus {
                out.push(CheckFinding {
                    id: "erc.shorted_supply",
                    severity: CheckSeverity::Error,
                    components: vec![cref.to_owned()],
                    nets: vec![net.name().to_owned()],
                    message: format!("{cref}.+ and {cref}.- are shorted together on net '{}'", net.name()),
                    citation: None,
                });
            }
        }
    }
}

fn check_shorted_power_rails(
    file: &CircuitFile,
    rail_sources: &BTreeMap<String, Vec<RailSource>>,
    out: &mut Vec<CheckFinding>,
) {
    for net in &file.nets {
        let Some(sources) = rail_sources.get(&net.name().to_ascii_lowercase()) else {
            continue;
        };
        let mut distinct: Vec<&RailSource> = Vec::new();
        for s in sources {
            if !distinct.iter().any(|d| d.refdes.eq_ignore_ascii_case(&s.refdes)) {
                distinct.push(s);
            }
        }
        if distinct.len() >= 2 {
            let components: Vec<String> = distinct.iter().map(|s| s.refdes.clone()).collect();
            let labels: Vec<String> = distinct
                .iter()
                .map(|s| format!("{}.{} ({:.2} V)", s.refdes, s.pin, s.volts))
                .collect();
            out.push(CheckFinding {
                id: "erc.shorted_power_rails",
                severity: CheckSeverity::Error,
                components,
                nets: vec![net.name().to_owned()],
                message: format!(
                    "Multiple power outputs tied together on net '{}': {}",
                    net.name(),
                    labels.join(", ")
                ),
                citation: None,
            });
        }
    }
}

fn check_invalid_params(file: &CircuitFile, parts: &BTreeMap<String, PartFile>, out: &mut Vec<CheckFinding>) {
    for comp in &file.components {
        let cref = comp.reference();
        let positive_keys: &[&str] = match parts
            .get(comp.part_id())
            .and_then(|p| p.analog.as_ref())
            .map(|a| a.kind.as_str())
        {
            Some("resistor" | "potentiometer") => &["resistance"],
            Some("capacitor") => &["capacitance"],
            Some("inductor") => &["inductance"],
            _ => &[],
        };
        for &key in positive_keys {
            if let Some(ParamValue::Number(v)) = comp.params.get(key)
                && (!v.is_finite() || *v <= 0.0)
            {
                out.push(CheckFinding {
                    id: "erc.invalid_param",
                    severity: CheckSeverity::Error,
                    components: vec![cref.to_owned()],
                    nets: Vec::new(),
                    message: format!("{cref} {key} must be positive (got {v})"),
                    citation: None,
                });
            }
        }
        if is_bench_psu(comp, parts)
            && let Some(ParamValue::Number(v)) = comp.params.get("volts")
            && (!v.is_finite() || *v < 0.0)
        {
            out.push(CheckFinding {
                id: "erc.invalid_param",
                severity: CheckSeverity::Error,
                components: vec![cref.to_owned()],
                nets: Vec::new(),
                message: format!("{cref} supply voltage must be non-negative (got {v} V)"),
                citation: None,
            });
        }
    }
}

fn is_led_component(comp: &ComponentEntry, parts: &BTreeMap<String, PartFile>) -> bool {
    parts.get(comp.part_id()).is_some_and(|p| {
        p.analog.as_ref().is_some_and(|a| a.kind == "led") || p.symbol.as_ref().is_some_and(|s| s.class == "led")
    })
}

fn direct_driver_on_net(
    file: &CircuitFile,
    net: &NetEntry,
    skip_ref: &str,
    parts: &BTreeMap<String, PartFile>,
) -> Option<(String, String)> {
    for p in &net.pins {
        let Some((r, pin_id)) = split_pin(p.get_ref()) else {
            continue;
        };
        if r.eq_ignore_ascii_case(skip_ref) {
            continue;
        }
        if let Some(c) = file.components.iter().find(|c| c.reference().eq_ignore_ascii_case(r)) {
            if is_bench_psu(c, parts) && pin_id == "+" {
                return Some((c.reference().to_owned(), c.reference().to_owned()));
            }
            if let Some(part) = parts.get(c.part_id()) {
                if matches!(part.part.model.as_str(), "rust:esp32c3" | "rust:esp32") {
                    let is_pwr = part.pin(pin_id).is_some_and(|pp| pp.kind.as_deref() == Some("power"));
                    if !is_pwr {
                        return Some((c.reference().to_owned(), format!("{}.{pin_id}", c.reference())));
                    }
                } else if let Some(pp) = part.pin(pin_id)
                    && matches!(pp.kind.as_deref(), Some("output"))
                {
                    return Some((c.reference().to_owned(), format!("{}.{pin_id}", c.reference())));
                }
            }
        }
    }
    for sym in &file.symbols {
        if sym.kind.get_ref() == "power" && sym.net.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(net.name())) {
            return Some((sym.reference().to_owned(), net.name().to_owned()));
        }
    }
    None
}

fn check_led_no_resistor(file: &CircuitFile, parts: &BTreeMap<String, PartFile>, out: &mut Vec<CheckFinding>) {
    for comp in &file.components {
        if !is_led_component(comp, parts) {
            continue;
        }
        let cref = comp.reference();
        let mut led_nets: Vec<&NetEntry> = Vec::new();
        for net in &file.nets {
            if net
                .pins
                .iter()
                .any(|p| split_pin(p.get_ref()).is_some_and(|(r, _)| r.eq_ignore_ascii_case(cref)))
            {
                led_nets.push(net);
            }
        }
        if led_nets.len() < 2 {
            continue;
        }
        let n0 = led_nets[0];
        let n1 = led_nets[1];
        let d0 = direct_driver_on_net(file, n0, cref, parts);
        let d1 = direct_driver_on_net(file, n1, cref, parts);
        let g0 = is_ground_net(file, n0);
        let g1 = is_ground_net(file, n1);

        let driver = if let Some(d) = d0.filter(|_| g1 || d1.is_some()) {
            Some(d)
        } else {
            d1.filter(|_| g0)
        };

        if let Some((driver_ref, driver_label)) = driver {
            let mut components = vec![cref.to_owned()];
            if !components.iter().any(|x| x.eq_ignore_ascii_case(&driver_ref)) {
                components.push(driver_ref);
            }
            out.push(CheckFinding {
                id: "erc.led_no_resistor",
                severity: CheckSeverity::Warning,
                components,
                nets: vec![n0.name().to_owned(), n1.name().to_owned()],
                message: format!("{cref} has no series current-limiting resistor to {driver_label}"),
                citation: None,
            });
        }
    }
}

fn extract_supply_rating(part: &PartFile, pin_id: &str) -> Option<(f64, Option<f64>, String)> {
    let pin_lower = pin_id.to_ascii_lowercase();
    let candidate_keys: Vec<&str> = if part.electrical.contains_key(&pin_lower) {
        vec![pin_lower.as_str()]
    } else {
        vec!["vdd", "vcc", "vcc1", "vcc2", "supply"]
    };
    for key in candidate_keys {
        let Some(val) = part.electrical.get(key) else {
            continue;
        };
        let Some(tbl) = val.as_table() else {
            continue;
        };
        if tbl.get("pending").and_then(|v| v.as_bool()) == Some(true) {
            return None;
        }
        let rec_max = tbl.get("max").and_then(|v| v.as_float());
        let abs_max = tbl.get("abs_max").and_then(|v| v.as_float());
        let Some(max_v) = rec_max.or(abs_max) else {
            continue;
        };
        let citation = match (tbl.get("note").and_then(|v| v.as_str()), part.part.datasheet.as_deref()) {
            (Some(note), Some(ds)) => format!("{note} ({ds})"),
            (Some(note), None) => note.to_owned(),
            (None, Some(ds)) => format!("{} [electrical].{key} ({ds})", part.part.id),
            (None, None) => format!("{} [electrical].{key}", part.part.id),
        };
        return Some((max_v, abs_max, citation));
    }
    None
}

fn check_supply_too_high(
    file: &CircuitFile,
    parts: &BTreeMap<String, PartFile>,
    rail_sources: &BTreeMap<String, Vec<RailSource>>,
    out: &mut Vec<CheckFinding>,
) {
    if rail_sources.is_empty() {
        return;
    }
    let mut checked: BTreeSet<(String, String)> = BTreeSet::new();
    for net in &file.nets {
        let Some(sources) = rail_sources.get(&net.name().to_ascii_lowercase()) else {
            continue;
        };
        let Some(volts) = sources.iter().map(|s| s.volts).reduce(f64::max) else {
            continue;
        };
        for p in &net.pins {
            let Some((r, pin_id)) = split_pin(p.get_ref()) else {
                continue;
            };
            if sources.iter().any(|s| s.refdes.eq_ignore_ascii_case(r)) {
                continue;
            }
            let key = (r.to_ascii_lowercase(), net.name().to_ascii_lowercase());
            if !checked.insert(key) {
                continue;
            }
            let Some(comp) = file.components.iter().find(|c| c.reference().eq_ignore_ascii_case(r)) else {
                continue;
            };
            let Some(part) = parts.get(comp.part_id()) else {
                continue;
            };
            // Only apply supply-rating check to power pins (or parts whose pin is not a digital signal pin).
            if let Some(pp) = part.pin(pin_id)
                && matches!(pp.kind.as_deref(), Some("input" | "output" | "io"))
            {
                continue;
            }
            let Some((rec_max, abs_max, citation)) = extract_supply_rating(part, pin_id) else {
                continue;
            };
            if let Some(abs) = abs_max
                && volts > abs + 1e-6
            {
                out.push(CheckFinding {
                    id: "erc.supply_too_high",
                    severity: CheckSeverity::Error,
                    components: vec![comp.reference().to_owned()],
                    nets: vec![net.name().to_owned()],
                    message: format!(
                        "{} supply {:.2} V on net '{}' exceeds absolute maximum {:.2} V",
                        comp.reference(),
                        volts,
                        net.name(),
                        abs
                    ),
                    citation: Some(citation),
                });
            } else if volts > rec_max + 1e-6 {
                out.push(CheckFinding {
                    id: "erc.supply_too_high",
                    severity: CheckSeverity::Warning,
                    components: vec![comp.reference().to_owned()],
                    nets: vec![net.name().to_owned()],
                    message: format!(
                        "{} supply {:.2} V on net '{}' exceeds recommended maximum {:.2} V",
                        comp.reference(),
                        volts,
                        net.name(),
                        rec_max
                    ),
                    citation: Some(citation),
                });
            }
        }
    }
}

// ── Rules 7-13 (#136 first-slice & follow-ons) ─────────────────────────────

fn check_gpio_overvoltage(
    file: &CircuitFile,
    parts: &BTreeMap<String, PartFile>,
    rail_sources: &BTreeMap<String, Vec<RailSource>>,
    op: Option<&OperatingPoint>,
    out: &mut Vec<CheckFinding>,
) {
    for net in &file.nets {
        if is_ground_net(file, net) {
            continue;
        }
        // Collect highest driving voltage on this net (rail, push-pull output, or solved op voltage).
        let mut drivers: Vec<(f64, Option<String>, String)> = Vec::new();
        if let Some(sources) = rail_sources.get(&net.name().to_ascii_lowercase()) {
            for s in sources {
                drivers.push((s.volts, Some(s.refdes.clone()), format!("rail '{}'", net.name())));
            }
        }
        for p in &net.pins {
            let Some((r, pin_id)) = split_pin(p.get_ref()) else {
                continue;
            };
            let Some(comp) = file.components.iter().find(|c| c.reference().eq_ignore_ascii_case(r)) else {
                continue;
            };
            let Some(part) = parts.get(comp.part_id()) else {
                continue;
            };
            let Some(pp) = part.pin(pin_id) else {
                continue;
            };
            let is_driver = pp.kind.as_deref() == Some("output")
                || (matches!(part.part.model.as_str(), "rust:esp32c3" | "rust:esp32")
                    && pp.kind.as_deref() == Some("io"));
            if is_driver && let Some(v) = component_rail_voltage(file, comp, part, rail_sources) {
                drivers.push((
                    v,
                    Some(comp.reference().to_owned()),
                    format!("{}.{}", comp.reference(), pp.name),
                ));
            }
        }
        if let Some(op) = op
            && let Some(&v) = op.nodes.get(&net.name().to_ascii_lowercase())
            && v.is_finite()
        {
            drivers.push((v, None, format!("net '{}'", net.name())));
        }
        if drivers.is_empty() {
            continue;
        }

        for p in &net.pins {
            let Some((r, pin_id)) = split_pin(p.get_ref()) else {
                continue;
            };
            let Some(comp) = file.components.iter().find(|c| c.reference().eq_ignore_ascii_case(r)) else {
                continue;
            };
            let Some(part) = parts.get(comp.part_id()) else {
                continue;
            };
            let Some(pp) = part.pin(pin_id) else {
                continue;
            };
            if !matches!(pp.kind.as_deref(), Some("input" | "io")) {
                continue;
            }
            let Some(logic) = part.interface.as_ref().and_then(|i| i.logic.as_ref()) else {
                continue;
            };
            let comp_rail = component_rail_voltage(file, comp, part, rail_sources);
            let Some((limit_v, is_cited, citation)) = logic.resolve_v_in_max(comp_rail, part.part.datasheet.as_deref())
            else {
                continue;
            };
            // Find worst driving source that is not this component itself.
            let worst = drivers
                .iter()
                .filter(|(_, dref, _)| {
                    !dref
                        .as_deref()
                        .is_some_and(|d| d.eq_ignore_ascii_case(comp.reference()))
                })
                .max_by(|a, b| a.0.total_cmp(&b.0));
            let Some((drive_v, driver_ref, driver_label)) = worst else {
                continue;
            };
            if *drive_v > limit_v + 0.05 {
                let mut components = vec![comp.reference().to_owned()];
                if let Some(dr) = driver_ref
                    && !components.iter().any(|c| c.eq_ignore_ascii_case(dr))
                {
                    components.push(dr.clone());
                }
                out.push(CheckFinding {
                    id: "erc.gpio_overvoltage",
                    severity: if is_cited {
                        CheckSeverity::Error
                    } else {
                        CheckSeverity::Warning
                    },
                    components,
                    nets: vec![net.name().to_owned()],
                    message: format!(
                        "{}.{} receives {:.2} V from {} on net '{}', exceeding input limit {:.2} V",
                        comp.reference(),
                        pp.name,
                        drive_v,
                        driver_label,
                        net.name(),
                        limit_v
                    ),
                    citation: (!citation.is_empty()).then_some(citation),
                });
            }
        }
    }
}

fn check_logic_level_mismatch(
    file: &CircuitFile,
    parts: &BTreeMap<String, PartFile>,
    rail_sources: &BTreeMap<String, Vec<RailSource>>,
    out: &mut Vec<CheckFinding>,
) {
    for net in &file.nets {
        if is_ground_net(file, net) || net.kind == NetKind::Power || is_i2c_net(file, net, parts) {
            continue;
        }
        struct PinSide<'a> {
            comp: &'a ComponentEntry,
            part: &'a PartFile,
            pin_name: &'a str,
            rail_v: f64,
            is_output: bool,
            is_input: bool,
        }
        let mut sides: Vec<PinSide<'_>> = Vec::new();
        for p in &net.pins {
            let Some((r, pin_id)) = split_pin(p.get_ref()) else {
                continue;
            };
            let Some(comp) = file.components.iter().find(|c| c.reference().eq_ignore_ascii_case(r)) else {
                continue;
            };
            let Some(part) = parts.get(comp.part_id()) else {
                continue;
            };
            let Some(pp) = part.pin(pin_id) else {
                continue;
            };
            if part.interface.as_ref().and_then(|i| i.logic.as_ref()).is_none() {
                continue;
            }
            let Some(rail_v) = component_rail_voltage(file, comp, part, rail_sources) else {
                continue;
            };
            let kind = pp.kind.as_deref().unwrap_or("");
            let is_output = kind == "output" || kind == "io";
            let is_input = kind == "input" || kind == "io";
            if is_output || is_input {
                sides.push(PinSide {
                    comp,
                    part,
                    pin_name: &pp.name,
                    rail_v,
                    is_output,
                    is_input,
                });
            }
        }

        let mut seen: BTreeSet<(String, String, &str)> = BTreeSet::new();
        for drv in sides.iter().filter(|s| s.is_output) {
            let Some(d_logic) = drv.part.interface.as_ref().and_then(|i| i.logic.as_ref()) else {
                continue;
            };
            for rcv in sides.iter().filter(|s| s.is_input) {
                if drv.comp.reference().eq_ignore_ascii_case(rcv.comp.reference()) {
                    continue;
                }
                let Some(r_logic) = rcv.part.interface.as_ref().and_then(|i| i.logic.as_ref()) else {
                    continue;
                };
                if let Some((voh, d_cite)) = d_logic.resolve_voh_min(drv.rail_v, drv.part.part.datasheet.as_deref())
                    && let Some((vih, r_cite)) = r_logic.resolve_vih_min(rcv.rail_v, rcv.part.part.datasheet.as_deref())
                    && voh + 1e-6 < vih
                    && seen.insert((
                        drv.comp.reference().to_ascii_lowercase(),
                        rcv.comp.reference().to_ascii_lowercase(),
                        "high",
                    ))
                {
                    out.push(CheckFinding {
                        id: "erc.logic_level_mismatch",
                        severity: CheckSeverity::Warning,
                        components: vec![drv.comp.reference().to_owned(), rcv.comp.reference().to_owned()],
                        nets: vec![net.name().to_owned()],
                        message: format!(
                            "{}.{} VOH min ({voh:.2} V at {:.2} V) is below {}.{} VIH min ({vih:.2} V at {:.2} V) on net '{}'",
                            drv.comp.reference(),
                            drv.pin_name,
                            drv.rail_v,
                            rcv.comp.reference(),
                            rcv.pin_name,
                            rcv.rail_v,
                            net.name()
                        ),
                        citation: Some(format!("{d_cite}; {r_cite}")),
                    });
                }
                if let Some((vol, d_cite)) = d_logic.resolve_vol_max(drv.rail_v, drv.part.part.datasheet.as_deref())
                    && let Some((vil, r_cite)) = r_logic.resolve_vil_max(rcv.rail_v, rcv.part.part.datasheet.as_deref())
                    && vol > vil + 1e-6
                    && seen.insert((
                        drv.comp.reference().to_ascii_lowercase(),
                        rcv.comp.reference().to_ascii_lowercase(),
                        "low",
                    ))
                {
                    out.push(CheckFinding {
                        id: "erc.logic_level_mismatch",
                        severity: CheckSeverity::Warning,
                        components: vec![drv.comp.reference().to_owned(), rcv.comp.reference().to_owned()],
                        nets: vec![net.name().to_owned()],
                        message: format!(
                            "{}.{} VOL max ({vol:.2} V at {:.2} V) exceeds {}.{} VIL max ({vil:.2} V at {:.2} V) on net '{}'",
                            drv.comp.reference(),
                            drv.pin_name,
                            drv.rail_v,
                            rcv.comp.reference(),
                            rcv.pin_name,
                            rcv.rail_v,
                            net.name()
                        ),
                        citation: Some(format!("{d_cite}; {r_cite}")),
                    });
                }
            }
        }
    }
}

fn check_missing_decoupling(file: &CircuitFile, parts: &BTreeMap<String, PartFile>, out: &mut Vec<CheckFinding>) {
    for comp in &file.components {
        let Some(part) = parts.get(comp.part_id()) else {
            continue;
        };
        let Some(dec) = part.interface.as_ref().and_then(|i| i.decoupling.as_ref()) else {
            continue;
        };
        if dec.min_capacitance.as_ref().is_some_and(|c| c.pending) {
            continue;
        }
        let Some(pwr_net) = find_net_for_pin(file, comp.reference(), part, &dec.pin) else {
            continue;
        };
        if is_ground_net(file, pwr_net) {
            continue;
        }

        // Collect capacitors bridging pwr_net to any ground net.
        let mut caps: Vec<(&ComponentEntry, f64)> = Vec::new();
        for cap in &file.components {
            let Some(cpart) = parts.get(cap.part_id()) else {
                continue;
            };
            if cpart.analog.as_ref().is_none_or(|a| a.kind != "capacitor") {
                continue;
            }
            let on_pwr = pwr_net
                .pins
                .iter()
                .any(|p| split_pin(p.get_ref()).is_some_and(|(r, _)| r.eq_ignore_ascii_case(cap.reference())));
            if !on_pwr {
                continue;
            }
            let on_gnd = file.nets.iter().any(|n| {
                is_ground_net(file, n)
                    && n.pins
                        .iter()
                        .any(|p| split_pin(p.get_ref()).is_some_and(|(r, _)| r.eq_ignore_ascii_case(cap.reference())))
            });
            if on_gnd {
                let c_val = match cap.params.get("capacitance") {
                    Some(ParamValue::Number(v)) if v.is_finite() && *v > 0.0 => *v,
                    _ => cpart.analog_default("capacitance").unwrap_or(0.0),
                };
                caps.push((cap, c_val));
            }
        }

        let citation = dec
            .min_capacitance
            .as_ref()
            .and_then(|c| c.format_citation(part.part.datasheet.as_deref()));
        let min_c = dec.min_capacitance.as_ref().and_then(|c| c.effective_value());

        if caps.is_empty() {
            let req_str = min_c
                .map(|c| format!(" (recommended >= {})", format_cap(c)))
                .unwrap_or_default();
            out.push(CheckFinding {
                id: "erc.missing_decoupling",
                severity: CheckSeverity::Warning,
                components: vec![comp.reference().to_owned()],
                nets: vec![pwr_net.name().to_owned()],
                message: format!(
                    "{}.{} on net '{}' has no decoupling capacitor to ground{req_str}",
                    comp.reference(),
                    dec.pin,
                    pwr_net.name()
                ),
                citation,
            });
        } else if let Some(min_val) = min_c {
            let total_c: f64 = caps.iter().map(|(_, c)| *c).sum();
            if total_c > 0.0 && total_c < min_val * 0.9 {
                let mut components = vec![comp.reference().to_owned()];
                for (cap, _) in &caps {
                    components.push(cap.reference().to_owned());
                }
                out.push(CheckFinding {
                    id: "erc.missing_decoupling",
                    severity: CheckSeverity::Warning,
                    components,
                    nets: vec![pwr_net.name().to_owned()],
                    message: format!(
                        "{}.{} decoupling on net '{}' is {}, below recommended {}",
                        comp.reference(),
                        dec.pin,
                        pwr_net.name(),
                        format_cap(total_c),
                        format_cap(min_val)
                    ),
                    citation,
                });
            }
        }
    }
}

fn format_cap(f: f64) -> String {
    if f >= 1e-6 {
        format!(
            "{} uF",
            format!("{:.3}", f * 1e6).trim_end_matches('0').trim_end_matches('.')
        )
    } else if f >= 1e-9 {
        format!("{:.0} nF", f * 1e9)
    } else {
        format!("{:.0} pF", f * 1e12)
    }
}

fn check_i2c_pullup(
    file: &CircuitFile,
    parts: &BTreeMap<String, PartFile>,
    rail_sources: &BTreeMap<String, Vec<RailSource>>,
    out: &mut Vec<CheckFinding>,
) {
    let mut i2c_nets: BTreeMap<String, String> = BTreeMap::new();
    for bus in &file.buses {
        if bus.kind().eq_ignore_ascii_case("i2c") {
            for role in ["sda", "scl"] {
                if let Some(n) = bus.nets.get(role) {
                    i2c_nets.insert(n.get_ref().to_ascii_lowercase(), role.to_ascii_uppercase());
                }
            }
        }
    }
    for net in &file.nets {
        for p in &net.pins {
            let Some((r, pin_id)) = split_pin(p.get_ref()) else {
                continue;
            };
            let Some(comp) = file.components.iter().find(|c| c.reference().eq_ignore_ascii_case(r)) else {
                continue;
            };
            let Some(part) = parts.get(comp.part_id()) else {
                continue;
            };
            if let Some(pp) = part.pin(pin_id)
                && (pp.name.eq_ignore_ascii_case("SDA") || pp.name.eq_ignore_ascii_case("SCL"))
            {
                i2c_nets
                    .entry(net.name().to_ascii_lowercase())
                    .or_insert_with(|| pp.name.to_ascii_uppercase());
            }
        }
    }

    const UM10204_PULLUP_CITE: &str =
        "NXP UM10204 Rev. 7.0, Section 7.1 & Table 10 (I2C-bus pull-up resistors; Standard-mode tr <= 1000 ns)";

    for (net_lower, role) in i2c_nets {
        let Some(net) = file.nets.iter().find(|n| n.name().eq_ignore_ascii_case(&net_lower)) else {
            continue;
        };
        let mut bus_devices: Vec<String> = Vec::new();
        let mut pullup_resistors: Vec<String> = Vec::new();
        let mut g_total = 0.0_f64;
        let mut c_bus_pf = 10.0_f64;

        for p in &net.pins {
            let Some((r, _)) = split_pin(p.get_ref()) else {
                continue;
            };
            let Some(comp) = file.components.iter().find(|c| c.reference().eq_ignore_ascii_case(r)) else {
                continue;
            };
            let Some(part) = parts.get(comp.part_id()) else {
                continue;
            };
            if part.analog.as_ref().is_some_and(|a| a.kind == "resistor") {
                let to_power = file.nets.iter().any(|other| {
                    !other.name().eq_ignore_ascii_case(net.name())
                        && !is_ground_net(file, other)
                        && (other.kind == NetKind::Power
                            || rail_sources.contains_key(&other.name().to_ascii_lowercase()))
                        && other.pins.iter().any(|op| {
                            split_pin(op.get_ref()).is_some_and(|(or, _)| or.eq_ignore_ascii_case(comp.reference()))
                        })
                });
                if to_power {
                    let r_val = match comp.params.get("resistance") {
                        Some(ParamValue::Number(v)) if v.is_finite() && *v > 0.0 => *v,
                        _ => part.analog_default("resistance").unwrap_or(0.0),
                    };
                    if r_val > 0.0 {
                        g_total += 1.0 / r_val;
                        if !pullup_resistors
                            .iter()
                            .any(|x| x.eq_ignore_ascii_case(comp.reference()))
                        {
                            pullup_resistors.push(comp.reference().to_owned());
                        }
                    }
                }
            } else if !bus_devices.iter().any(|x| x.eq_ignore_ascii_case(comp.reference())) {
                bus_devices.push(comp.reference().to_owned());
                let pin_c = part
                    .interface
                    .as_ref()
                    .and_then(|i| i.i2c.as_ref())
                    .and_then(|i| i.pin_capacitance_pf)
                    .unwrap_or(10.0);
                c_bus_pf += pin_c;
                if let Some(r_int) = part
                    .interface
                    .as_ref()
                    .and_then(|i| i.i2c.as_ref())
                    .and_then(|i| i.internal_pullup_ohms)
                    && r_int > 0.0
                {
                    g_total += 1.0 / r_int;
                }
            }
        }

        if g_total <= 0.0 {
            out.push(CheckFinding {
                id: "erc.i2c_pullup",
                severity: CheckSeverity::Warning,
                components: bus_devices,
                nets: vec![net.name().to_owned()],
                message: format!(
                    "I2C {role} net '{}' has no pull-up resistor to a power rail",
                    net.name()
                ),
                citation: Some(UM10204_PULLUP_CITE.to_owned()),
            });
        } else {
            let r_p = 1.0 / g_total;
            let t_r_ns = 0.8473 * r_p * (c_bus_pf * 1e-12) * 1e9;
            let components = if pullup_resistors.is_empty() {
                bus_devices
            } else {
                pullup_resistors
            };
            if t_r_ns > 1000.0 {
                out.push(CheckFinding {
                    id: "erc.i2c_pullup",
                    severity: CheckSeverity::Warning,
                    components,
                    nets: vec![net.name().to_owned()],
                    message: format!(
                        "I2C {role} net '{}' estimated rise time {t_r_ns:.0} ns (Rp = {:.0} ohm, Cb = {c_bus_pf:.0} pF) exceeds 1000 ns Standard-mode limit",
                        net.name(),
                        r_p
                    ),
                    citation: Some(UM10204_PULLUP_CITE.to_owned()),
                });
            } else if r_p < 1000.0 {
                out.push(CheckFinding {
                    id: "erc.i2c_pullup",
                    severity: CheckSeverity::Warning,
                    components,
                    nets: vec![net.name().to_owned()],
                    message: format!(
                        "I2C {role} net '{}' effective pull-up {r_p:.0} ohm is below 1 kohm (risks exceeding 3 mA IOL)",
                        net.name()
                    ),
                    citation: Some(UM10204_PULLUP_CITE.to_owned()),
                });
            }
        }
    }
}

fn net_voltage_from_op(file: &CircuitFile, net: &NetEntry, op: &OperatingPoint) -> Option<f64> {
    if let Some(&v) = op.nodes.get(&net.name().to_ascii_lowercase())
        && v.is_finite()
    {
        return Some(v);
    }
    if is_ground_net(file, net) {
        return Some(0.0);
    }
    None
}

fn check_reversed_polarity(
    file: &CircuitFile,
    parts: &BTreeMap<String, PartFile>,
    op: &OperatingPoint,
    out: &mut Vec<CheckFinding>,
) {
    for comp in &file.components {
        let Some(part) = parts.get(comp.part_id()) else {
            continue;
        };
        let Some(pol) = part.interface.as_ref().and_then(|i| i.polarity.as_ref()) else {
            continue;
        };
        let Some(pos_net) = find_net_for_pin(file, comp.reference(), part, &pol.positive) else {
            continue;
        };
        let Some(neg_net) = find_net_for_pin(file, comp.reference(), part, &pol.negative) else {
            continue;
        };
        let Some(v_pos) = net_voltage_from_op(file, pos_net, op) else {
            continue;
        };
        let Some(v_neg) = net_voltage_from_op(file, neg_net, op) else {
            continue;
        };
        let v_diff = v_pos - v_neg;
        let v_rev_limit = part
            .interface
            .as_ref()
            .and_then(|i| i.limits.as_ref())
            .and_then(|l| l.v_rev_max.as_ref())
            .and_then(|cv| {
                let v = cv.effective_value()?;
                Some((v, cv.is_cited(), cv.format_citation(part.part.datasheet.as_deref())))
            });

        match pol.kind.as_str() {
            "polarized_capacitor" if v_diff < -0.1 => {
                out.push(CheckFinding {
                    id: "erc.reversed_polarity",
                    severity: CheckSeverity::Error,
                    components: vec![comp.reference().to_owned()],
                    nets: vec![pos_net.name().to_owned(), neg_net.name().to_owned()],
                    message: format!(
                        "{} polarized capacitor is reverse-biased at {:.2} V ({}.{} = {:.2} V, {}.{} = {:.2} V)",
                        comp.reference(),
                        v_diff,
                        comp.reference(),
                        pol.positive,
                        v_pos,
                        comp.reference(),
                        pol.negative,
                        v_neg
                    ),
                    citation: None,
                });
            }
            "led" if v_diff < -0.5 => {
                let (severity, citation, extra) = if let Some((vr, cited, cite)) = v_rev_limit
                    && -v_diff > vr + 1e-6
                {
                    (
                        if cited {
                            CheckSeverity::Error
                        } else {
                            CheckSeverity::Warning
                        },
                        cite,
                        format!(", exceeding VR max {vr:.2} V"),
                    )
                } else {
                    (CheckSeverity::Warning, None, String::new())
                };
                out.push(CheckFinding {
                    id: "erc.reversed_polarity",
                    severity,
                    components: vec![comp.reference().to_owned()],
                    nets: vec![pos_net.name().to_owned(), neg_net.name().to_owned()],
                    message: format!("{} LED is reverse-biased at {:.2} V{extra}", comp.reference(), v_diff),
                    citation,
                });
            }
            "diode" if v_diff < -0.5 => {
                if let Some((vr, cited, cite)) = v_rev_limit
                    && -v_diff > vr + 1e-6
                {
                    out.push(CheckFinding {
                        id: "erc.reversed_polarity",
                        severity: if cited {
                            CheckSeverity::Error
                        } else {
                            CheckSeverity::Warning
                        },
                        components: vec![comp.reference().to_owned()],
                        nets: vec![pos_net.name().to_owned(), neg_net.name().to_owned()],
                        message: format!(
                            "{} reverse voltage {:.2} V exceeds VR max {vr:.2} V",
                            comp.reference(),
                            -v_diff
                        ),
                        citation: cite,
                    });
                }
            }
            _ => {}
        }
    }
}

fn check_over_current_and_power(
    file: &CircuitFile,
    parts: &BTreeMap<String, PartFile>,
    op: &OperatingPoint,
    out: &mut Vec<CheckFinding>,
) {
    for comp in &file.components {
        let Some(currents) = op.pin_currents.get(&comp.reference().to_ascii_lowercase()) else {
            continue;
        };
        let Some(part) = parts.get(comp.part_id()) else {
            continue;
        };
        let limits = part.interface.as_ref().and_then(|i| i.limits.as_ref());

        if let Some(if_cv) = limits.and_then(|l| l.if_max.as_ref())
            && let Some(if_max) = if_cv.effective_value()
        {
            let anode_idx = part
                .pins
                .iter()
                .position(|p| p.name.eq_ignore_ascii_case("A"))
                .unwrap_or(0);
            if let Some(&i_a) = currents.get(anode_idx)
                && i_a.is_finite()
                && i_a > if_max * 1.001
            {
                out.push(CheckFinding {
                    id: "erc.over_current",
                    severity: if if_cv.is_cited() {
                        CheckSeverity::Error
                    } else {
                        CheckSeverity::Warning
                    },
                    components: vec![comp.reference().to_owned()],
                    nets: Vec::new(),
                    message: format!(
                        "{} forward current {:.1} mA exceeds maximum {:.1} mA",
                        comp.reference(),
                        i_a * 1e3,
                        if_max * 1e3
                    ),
                    citation: if_cv.format_citation(part.part.datasheet.as_deref()),
                });
            }
        }

        if let Some(io_cv) = limits.and_then(|l| l.i_out_max.as_ref())
            && let Some(i_max) = io_cv.effective_value()
        {
            for (idx, pin) in part.pins.iter().enumerate() {
                let is_out_pin =
                    matches!(pin.kind.as_deref(), Some("output" | "io")) || pin.name.eq_ignore_ascii_case("VOUT");
                if !is_out_pin {
                    continue;
                }
                if let Some(&i_pin) = currents.get(idx)
                    && i_pin.is_finite()
                    && i_pin.abs() > i_max * 1.001
                {
                    out.push(CheckFinding {
                        id: "erc.over_current",
                        severity: if io_cv.is_cited() {
                            CheckSeverity::Error
                        } else {
                            CheckSeverity::Warning
                        },
                        components: vec![comp.reference().to_owned()],
                        nets: Vec::new(),
                        message: format!(
                            "{}.{} current {:.1} mA exceeds maximum {:.1} mA",
                            comp.reference(),
                            pin.name,
                            i_pin.abs() * 1e3,
                            i_max * 1e3
                        ),
                        citation: io_cv.format_citation(part.part.datasheet.as_deref()),
                    });
                }
            }
        }

        if let Some(p_cv) = limits.and_then(|l| l.p_max.as_ref())
            && let Some(p_max) = p_cv.effective_value()
            && currents.len() == part.pins.len()
        {
            let mut total_w = 0.0_f64;
            let mut all_known = true;
            for (idx, pin) in part.pins.iter().enumerate() {
                let Some(net) = find_net_for_pin(file, comp.reference(), part, &pin.number) else {
                    continue;
                };
                let Some(v) = net_voltage_from_op(file, net, op) else {
                    all_known = false;
                    break;
                };
                let i = currents[idx];
                if !i.is_finite() {
                    all_known = false;
                    break;
                }
                total_w += v * i;
            }
            if all_known && total_w > p_max * 1.001 {
                out.push(CheckFinding {
                    id: "erc.over_power",
                    severity: if p_cv.is_cited() {
                        CheckSeverity::Error
                    } else {
                        CheckSeverity::Warning
                    },
                    components: vec![comp.reference().to_owned()],
                    nets: Vec::new(),
                    message: format!(
                        "{} power dissipation {:.2} W exceeds maximum {:.2} W",
                        comp.reference(),
                        total_w,
                        p_max
                    ),
                    citation: p_cv.format_citation(part.part.datasheet.as_deref()),
                });
            }
        }
    }
}
