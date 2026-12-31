//! Validates the `examples/z80-breadboard/` part packs, circuit file (`BootKind::Image`),
//! ACIA clock & RXD pull-up pack fixes, HCT gate fits, and 5 V BOM generation (#148).

use std::path::Path;

use slabvolt_circuit::bom::bom;
use slabvolt_circuit::fs::load_parts_dirs;
use slabvolt_circuit::{BootKind, parse};
use slabvolt_parts::load_dir;

#[test]
fn z80_breadboard_parts_validate_and_circuit_builds_bom() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let official_parts = repo_root.join("parts");
    let z80_dir = repo_root.join("examples/z80-breadboard");
    let z80_parts_dir = z80_dir.join("parts");

    // 1. All 9 example-local part packs load and pass PartFile::check() with zero errors.
    let local_loaded = load_dir(&z80_parts_dir).expect("load z80 example parts");
    assert_eq!(local_loaded.len(), 9, "expected 9 example-local Z80 part packs");
    for (path, part) in &local_loaded {
        let issues = part.check();
        assert!(
            issues.is_empty(),
            "part {} ({}) failed check: {issues:?}",
            part.part.id,
            path.display()
        );
    }

    // 2. Check pack fixes: ACIA fc max <= 1.5 MHz, HCT vm = 0.28, J1 is a 1x3 header.
    let acia = local_loaded
        .iter()
        .find(|(_, p)| p.part.id == "hitachi.hd63b50p")
        .map(|(_, p)| p)
        .expect("hd63b50p pack");
    let fc_max = acia
        .electrical
        .get("fc")
        .and_then(|v| v.as_table())
        .and_then(|t| t.get("max"))
        .and_then(|v| v.as_float());
    assert_eq!(fc_max, Some(1.5e6));

    for id in ["ti.sn74hct04n", "ti.sn74hct32n"] {
        let p = local_loaded
            .iter()
            .find(|(_, p)| p.part.id == id)
            .map(|(_, p)| p)
            .expect("HCT pack");
        let vm = p
            .analog
            .as_ref()
            .expect("HCT analog section")
            .params
            .get("vm")
            .and_then(|v| v.spec().typ);
        assert_eq!(vm, Some(0.28), "{id} should have HCT vm = 0.28 (1.4 V at 5 V)");
    }

    let j1 = local_loaded
        .iter()
        .find(|(_, p)| p.part.id == "generic.pin-header-1x03")
        .map(|(_, p)| p)
        .expect("pin header pack");
    assert!(!j1.variants[0].label.to_ascii_lowercase().contains("ch340"));

    // 3. Circuit file parses cleanly with BootKind::Image, ACIA clock <= 1.5 MHz, and RXD pull-up.
    let circuit_src =
        std::fs::read_to_string(z80_dir.join("z80-breadboard.circuit.toml")).expect("read z80-breadboard.circuit.toml");
    let circuit = parse(&circuit_src).expect("parse z80-breadboard.circuit.toml");
    let u2 = circuit
        .components
        .iter()
        .find(|c| c.reference() == "U2")
        .expect("U2 ROM");
    assert_eq!(u2.firmware.as_ref().expect("U2 firmware").boot, BootKind::Image);

    let x2 = circuit
        .components
        .iter()
        .find(|c| c.reference() == "X2")
        .expect("X2 ACIA clock");
    let acia_hz = x2
        .params
        .get("frequency")
        .and_then(|v| v.as_number())
        .expect("X2 frequency");
    assert!(acia_hz <= 1.5e6, "X2 ACIA clock {acia_hz} Hz exceeds 1.5 MHz");

    let rxd_net = circuit.nets.iter().find(|n| n.name() == "rxd").expect("rxd net");
    assert!(
        rxd_net.pins.iter().any(|p| p.get_ref().starts_with("R11.")),
        "rxd net must have pull-up resistor R11"
    );

    // 4. Merged parts (official + example-local) build a complete BOM with a 5 V checklist.
    let merged = load_parts_dirs(&[official_parts, z80_parts_dir]).expect("merge parts dirs");
    let generated = bom(&circuit, &merged).expect("build Z80 breadboard BOM");
    assert!(
        generated.lines.len() >= 10,
        "expected >= 10 BOM lines, got {}",
        generated.lines.len()
    );
    let checklist = generated.checklist();
    assert!(
        checklist.contains("5 V") || checklist.contains("5.0 V"),
        "expected 5 V rail in checklist:\n{checklist}"
    );
    assert!(
        !checklist.contains("ESP32-C3"),
        "checklist must not hard-code ESP32-C3:\n{checklist}"
    );
}
