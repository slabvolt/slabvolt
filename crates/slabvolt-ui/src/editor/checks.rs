//! Headless Electrical Rule Checks (ERC) for schematic documents (Editor E5, #168, #136).
//!
//! Delegates to the shared [`slabvolt_circuit::erc`] engine so the desktop Checks
//! panel and `slabvolt circuit check` run the exact same rule set with zero drift.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use slabvolt_circuit::CircuitFile;
pub use slabvolt_circuit::erc::{
    CheckFinding, CheckSeverity, OperatingPoint, format_solver_error, run_checks_with_parts,
};
use slabvolt_parts::{PartFile, parse_part};

const ESP32C3_PART_TOML: &str = include_str!("../../../../parts/mcu/esp32-c3/part.toml");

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

/// Run static and cited-rating ERC rules against `file` using the embedded parts library.
pub fn run_checks(file: &CircuitFile, supply_volts_override: Option<f64>) -> Vec<CheckFinding> {
    run_checks_with_parts(file, embedded_parts_map(), supply_volts_override)
}

/// Run all ERC rules against `file` using the embedded parts library and an optional operating point.
pub fn run_checks_with_op(
    file: &CircuitFile,
    supply_volts_override: Option<f64>,
    op: Option<&OperatingPoint>,
) -> Vec<CheckFinding> {
    slabvolt_circuit::erc::run_checks_with_op(file, embedded_parts_map(), supply_volts_override, op)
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
