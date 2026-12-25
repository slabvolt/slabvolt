//! Headless Electrical Rule Checks (ERC) for schematic documents (Editor E5, #168, #136).
//!
//! Pure Rust, synchronous, non-blocking, and shared between the desktop Checks
//! panel and future CLI / review consumers.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use slabvolt_circuit::{CircuitFile, ComponentEntry, NetEntry, NetKind, ParamValue};
use slabvolt_parts::{PartFile, parse_part};

const ESP32C3_PART_TOML: &str = include_str!("../../../../parts/mcu/esp32-c3/part.toml");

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
    pub fn badge(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warning => "WARN",
            Self::Error => "ERR",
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
    pub fn primary_target(&self) -> Option<&str> {
        self.components
            .first()
            .or_else(|| self.nets.first())
            .map(String::as_str)
    }
}

/// Cached embedded parts map (all palette parts plus MCU parts used in demos).
pub fn embedded_parts_map() -> &'static BTreeMap<String, PartFile> {
    static MAP: OnceLock<BTreeMap<String, PartFile>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = crate::editor::catalog().parts().clone();
        if let Ok(esp) = parse_part(ESP32C3_PART_TOML) {
            map.insert(esp.part.id.clone(), esp);
        }
        map
    })
}

/// Run first-slice ERC rules against `file` using the embedded parts library.
pub fn run_checks(file: &CircuitFile, supply_volts_override: Option<f64>) -> Vec<CheckFinding> {
    run_checks_with_parts(file, embedded_parts_map(), supply_volts_override)
}

/// Run first-slice ERC rules against `file` using an explicit part-id map.
pub fn run_checks_with_parts(
    file: &CircuitFile,
    parts: &BTreeMap<String, PartFile>,
    supply_volts_override: Option<f64>,
) -> Vec<CheckFinding> {
    let mut findings = Vec::new();
    if file.components.is_empty() && file.symbols.is_empty() {
        return findings;
    }

    check_no_ground(file, &mut findings);
    check_floating_pins(file, parts, &mut findings);
    check_shorted_supplies(file, parts, &mut findings);
    check_invalid_params(file, parts, &mut findings);
    check_led_no_resistor(file, parts, &mut findings);
    check_supply_too_high(file, parts, supply_volts_override, &mut findings);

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
pub fn format_solver_error(raw: &str, file: &CircuitFile) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Simulation failed".to_owned();
    }
    // If the message already mentions a component reference, keep it intact.
    for c in &file.components {
        if trimmed.contains(c.reference()) {
            return trimmed.to_owned();
        }
    }
    // If the message mentions a net name, list the components connected to that net.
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

fn split_pin(pin: &str) -> Option<(&str, &str)> {
    pin.split_once('.')
}

fn ground_net_name(file: &CircuitFile) -> &str {
    let g = file.circuit.ground.get_ref().as_str();
    if g.is_empty() { "gnd" } else { g }
}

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

fn check_floating_pins(file: &CircuitFile, parts: &BTreeMap<String, PartFile>, out: &mut Vec<CheckFinding>) {
    for comp in &file.components {
        let cref = comp.reference();
        let part = parts.get(comp.part_id());
        let is_mcu = part.is_some_and(|p| p.part.model == "rust:esp32c3");

        // Build list of (pin_number, pin_name, display_label) to inspect.
        let mut pins_to_check: Vec<(String, String, String)> = Vec::new();
        if let Some(p) = part {
            for pin in &p.pins {
                if is_mcu {
                    // For multi-GPIO MCUs, only power pins are mandatory; spare GPIOs
                    // are checked only if explicitly placed on a single-pin net.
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
                    // Prefer pin number for passives (e.g. R1.2) and name for named pins (D1.A).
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

fn is_bench_psu(comp: &ComponentEntry, parts: &BTreeMap<String, PartFile>) -> bool {
    parts
        .get(comp.part_id())
        .is_some_and(|p| p.part.model == "rust:bench-psu")
        || comp.part_id() == "bench.psu"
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

/// Describe a low-impedance voltage source or logic output driving `net`, if any.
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
                if part.part.model == "rust:esp32c3" {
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
    // Power symbol (non-ground) also acts as a low-impedance rail.
    for sym in &file.symbols {
        if sym.kind.get_ref() == "power" && sym.net.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(net.name())) {
            return Some((sym.reference().to_owned(), net.name().to_owned()));
        }
    }
    None
}

fn is_ground_net(file: &CircuitFile, net: &NetEntry) -> bool {
    net.name().eq_ignore_ascii_case(ground_net_name(file)) || net.kind == NetKind::Ground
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

fn extract_supply_rating(part: &PartFile, pin_id: &str) -> Option<(f64, Option<f64>, String)> {
    // Prefer a key matching the pin name (e.g. vcc1/vcc2), then general vdd/vcc/supply.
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
    supply_volts_override: Option<f64>,
    out: &mut Vec<CheckFinding>,
) {
    // Collect nominal supply voltages per net from bench PSUs.
    let mut rail_volts: BTreeMap<String, (f64, String)> = BTreeMap::new();
    for comp in &file.components {
        if !is_bench_psu(comp, parts) {
            continue;
        }
        let Some(volts) = psu_voltage(comp, supply_volts_override) else {
            continue;
        };
        let plus = format!("{}.+", comp.reference());
        for net in &file.nets {
            if net.pins.iter().any(|p| p.get_ref().eq_ignore_ascii_case(&plus)) {
                rail_volts.insert(net.name().to_ascii_lowercase(), (volts, comp.reference().to_owned()));
            }
        }
    }
    if rail_volts.is_empty() {
        return;
    }

    let mut checked: BTreeSet<(String, String)> = BTreeSet::new();
    for net in &file.nets {
        let Some((volts, psu_ref)) = rail_volts.get(&net.name().to_ascii_lowercase()) else {
            continue;
        };
        for p in &net.pins {
            let Some((r, pin_id)) = split_pin(p.get_ref()) else {
                continue;
            };
            if r.eq_ignore_ascii_case(psu_ref) {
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
            let Some((rec_max, abs_max, citation)) = extract_supply_rating(part, pin_id) else {
                continue;
            };
            if let Some(abs) = abs_max
                && *volts > abs + 1e-6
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
            } else if *volts > rec_max + 1e-6 {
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

#[cfg(test)]
mod tests {
    use super::*;
    use slabvolt_parts::parse_part;

    const BLINK_TOML: &str = include_str!("../../../../circuits/demos/blink.circuit.toml");

    fn parse_blink() -> CircuitFile {
        slabvolt_circuit::parse(BLINK_TOML).expect("parse blink")
    }

    #[test]
    fn blink_demo_is_clean() {
        let file = parse_blink();
        let findings = run_checks(&file, None);
        assert!(findings.is_empty(), "expected clean blink demo, got: {findings:#?}");
    }

    #[test]
    fn missing_ground_triggers_erc_no_ground() {
        let src = r#"
format = 1
[circuit]
name = "No ground"
ground = "gnd"

[[component]]
ref = "R1"
part = "generic.resistor"
[component.params]
resistance = 1000.0

[[net]]
name = "gnd"
kind = "ground"
pins = []

[[net]]
name = "a"
pins = ["R1.1", "R1.2"]
"#;
        let file = slabvolt_circuit::parse(src).expect("parse");
        let findings = run_checks(&file, None);
        let f = findings
            .iter()
            .find(|f| f.id == "erc.no_ground")
            .expect("expected erc.no_ground");
        assert_eq!(f.severity, CheckSeverity::Error);
        assert!(
            f.message.contains("gnd"),
            "message should name ground net: {}",
            f.message
        );
    }

    #[test]
    fn unconnected_and_single_pin_nets_trigger_floating_pin_respecting_nc() {
        let src = r#"
format = 1
[circuit]
name = "Floating pins"
ground = "gnd"

[[component]]
ref = "R1"
part = "generic.resistor"
[component.params]
resistance = 1000.0

[[component]]
ref = "R2"
part = "generic.resistor"
nc = ["2"]
[component.params]
resistance = 1000.0

[[net]]
name = "gnd"
kind = "ground"
pins = ["R1.1", "R2.1"]

[[net]]
name = "__unwired_1"
pins = ["R1.2"]
"#;
        let file = slabvolt_circuit::parse(src).expect("parse");
        let findings = run_checks(&file, None);
        let floating: Vec<&CheckFinding> = findings.iter().filter(|f| f.id == "erc.floating_pin").collect();
        assert_eq!(floating.len(), 1, "expected only R1.2 floating, got: {floating:#?}");
        assert_eq!(floating[0].severity, CheckSeverity::Warning);
        assert_eq!(floating[0].components, vec!["R1"]);
        assert!(
            floating[0].message.contains("R1.2"),
            "expected R1.2 in message: {}",
            floating[0].message
        );
    }

    #[test]
    fn removing_blink_resistor_triggers_led_no_resistor() {
        let mut file = parse_blink();
        file.components.retain(|c| c.reference() != "R1");
        let mut led_a_pin = None;
        for net in &mut file.nets {
            net.pins.retain(|p| !p.get_ref().starts_with("R1."));
            if let Some(pos) = net.pins.iter().position(|p| p.get_ref().eq_ignore_ascii_case("D1.A")) {
                led_a_pin = Some(net.pins.remove(pos));
            }
        }
        let gpio_net = file
            .nets
            .iter_mut()
            .find(|n| n.pins.iter().any(|p| p.get_ref().eq_ignore_ascii_case("U1.GPIO8")))
            .expect("gpio8 net");
        gpio_net.pins.push(led_a_pin.expect("D1.A pin"));
        file.nets.retain(|n| !n.pins.is_empty());

        let findings = run_checks(&file, None);
        let f = findings
            .iter()
            .find(|f| f.id == "erc.led_no_resistor")
            .expect("expected erc.led_no_resistor");
        assert_eq!(f.severity, CheckSeverity::Warning);
        assert!(f.components.iter().any(|c| c == "D1"));
        assert!(f.message.contains("D1"), "message should name D1: {}", f.message);
    }

    #[test]
    fn supply_too_high_warns_with_citation_and_skips_pending_ratings() {
        let file = parse_blink();
        let findings = run_checks(&file, Some(5.0));
        let f = findings
            .iter()
            .find(|f| f.id == "erc.supply_too_high")
            .expect("expected erc.supply_too_high");
        assert_eq!(f.severity, CheckSeverity::Warning);
        assert!(f.components.iter().any(|c| c == "U1"));
        assert!(f.message.contains("U1"), "message should name U1: {}", f.message);
        assert!(f.citation.is_some(), "rating-backed finding must include citation");

        let pending_part = parse_part(
            r#"
[part]
id = "test.pending"
name = "Pending IC"
category = "test"
model = "rust:load"
verification = "community"
[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"
[[pin]]
number = "1"
name = "VDD"
kind = "power"
[[pin]]
number = "2"
name = "GND"
kind = "power"
[electrical]
vdd = { min = 2.0, max = 3.3, unit = "V", pending = true }
"#,
        )
        .expect("parse pending part");
        let abs_part = parse_part(
            r#"
[part]
id = "test.abs"
name = "AbsMax IC"
category = "test"
model = "rust:load"
verification = "datasheet"
[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"
[[pin]]
number = "1"
name = "VDD"
kind = "power"
[[pin]]
number = "2"
name = "GND"
kind = "power"
[electrical]
vdd = { min = 2.0, max = 3.6, abs_max = 4.0, unit = "V", note = "Test DS Table 3" }
"#,
        )
        .expect("parse abs part");

        let mut parts = crate::editor::catalog().parts().clone();
        parts.insert(pending_part.part.id.clone(), pending_part);
        parts.insert(abs_part.part.id.clone(), abs_part);

        let src = r#"
format = 1
[circuit]
name = "Supply ratings"
ground = "gnd"

[[component]]
ref = "PSU"
part = "bench.psu"
[component.params]
volts = 5.0

[[component]]
ref = "U_PEND"
part = "test.pending"

[[component]]
ref = "U_ABS"
part = "test.abs"

[[net]]
name = "vcc"
pins = ["PSU.+", "U_PEND.VDD", "U_ABS.VDD"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "U_PEND.GND", "U_ABS.GND"]
"#;
        let f2 = slabvolt_circuit::parse(src).expect("parse");
        let out = run_checks_with_parts(&f2, &parts, None);
        assert!(
            !out.iter().any(|x| x.components.iter().any(|c| c == "U_PEND")),
            "pending rating must not produce a finding: {out:#?}"
        );
        let abs_finding = out
            .iter()
            .find(|x| x.id == "erc.supply_too_high" && x.components.iter().any(|c| c == "U_ABS"))
            .expect("expected abs_max finding for U_ABS");
        assert_eq!(abs_finding.severity, CheckSeverity::Error);
        assert!(
            abs_finding
                .citation
                .as_deref()
                .unwrap_or("")
                .contains("Test DS Table 3"),
            "expected citation: {:?}",
            abs_finding.citation
        );
    }

    #[test]
    fn shorted_supply_and_invalid_param_are_flagged_and_sorted() {
        let src = r#"
format = 1
[circuit]
name = "Bad params"
ground = "gnd"

[[component]]
ref = "PSU"
part = "bench.psu"
[component.params]
volts = 3.3

[[component]]
ref = "R1"
part = "generic.resistor"
[component.params]
resistance = 0.0

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.+", "PSU.-", "R1.1"]
"#;
        let file = slabvolt_circuit::parse(src).expect("parse");
        let findings = run_checks(&file, None);
        assert!(
            findings
                .iter()
                .any(|f| f.id == "erc.shorted_supply" && f.message.contains("PSU")),
            "expected shorted supply finding: {findings:#?}"
        );
        assert!(
            findings
                .iter()
                .any(|f| f.id == "erc.invalid_param" && f.message.contains("R1")),
            "expected invalid param finding: {findings:#?}"
        );
        for pair in findings.windows(2) {
            assert!(pair[0].severity >= pair[1].severity, "findings not sorted by severity");
        }
    }
}
