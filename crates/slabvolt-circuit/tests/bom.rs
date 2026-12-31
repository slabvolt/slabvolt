//! A circuit file's bill of materials (E6, #50): the shared adaptor the
//! CLI's `slabvolt bom` and the desktop use. The dimmer lists U1, RV1, R2
//! and D1 with MPNs and ZAR prices and leaves off the bench PSU and the
//! inline instruments; each resistor buys the variant of its value.

use std::path::{Path, PathBuf};

use slabvolt_bom::BomError;
use slabvolt_circuit::bom::{bom, bom_lenient, placements, supplies};
use slabvolt_circuit::fs::{load_parts, load_parts_dirs, read_circuit};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn demo(name: &str) -> slabvolt_circuit::CircuitFile {
    read_circuit(&repo().join(format!("circuits/demos/{name}.circuit.toml")))
        .unwrap()
        .1
}

#[test]
fn the_dimmer_lists_its_board_parts_and_not_the_bench_gear() {
    let lib = load_parts(&repo().join("parts")).unwrap();
    let file = demo("dimmer");
    let bom = bom(&file, &lib).expect("dimmer bom");

    let refs: Vec<&str> = bom
        .lines
        .iter()
        .flat_map(|l| l.references.iter().map(String::as_str))
        .collect();
    // File order (R2 is the series LED resistor).
    assert_eq!(refs, ["U1", "R2", "D1", "RV1"]);
    let mut sorted = refs.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, ["D1", "R2", "RV1", "U1"]);
    for forbidden in ["PSU", "XMM1", "XSC1", "GND"] {
        assert!(!refs.contains(&forbidden), "{forbidden} must not be on the BOM");
    }

    let mpn = |r: &str| {
        bom.lines
            .iter()
            .find(|l| l.references.iter().any(|x| x == r))
            .map(|l| l.mpn.as_str())
    };
    assert_eq!(mpn("U1"), Some("ESP32-C3-MINI-1-N4"));
    assert_eq!(mpn("RV1"), Some("PTV09A-4020F-B103"));
    assert_eq!(mpn("R2"), Some("RC0603FR-07330RL"));
    assert_eq!(mpn("D1"), Some("APT1608EC"));
    for line in &bom.lines {
        assert!(
            line.unit_price_zar_cents.is_some(),
            "{:?} needs a ZAR price",
            line.references
        );
        assert!(line.url.as_ref().is_some_and(|u| u.starts_with("http")));
    }
    assert!(bom.total_zar_cents() > 0);
    let csv = bom.to_csv();
    assert!(!csv.to_ascii_lowercase().contains("psu"), "{csv}");

    // The checklist's power steps come from the circuit's PSU and rail.
    let check = bom.checklist();
    assert!(check.contains("Build checklist: Pot dimmer"), "{check}");
    assert!(
        check.contains("- [ ] Supply PSU set to 3.3 V on VDD (U1 espressif.esp32-c3 rated 3–3.6 V)\n"),
        "{check}"
    );
    assert!(check.contains("- [ ] No shorts between VDD and GND\n"), "{check}");
    assert!(check.contains("- [ ] VDD rail reads about 3.3 V\n"), "{check}");
}

/// The ESP32-C3 demo boards (330 ohm series resistors) all build.
#[test]
fn the_esp32_demo_boards_build() {
    let lib = load_parts(&repo().join("parts")).unwrap();
    for name in ["blink", "dimmer", "fade", "button", "button-irq"] {
        let bom = bom(&demo(name), &lib).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            bom.lines.iter().any(|l| l.references.iter().any(|r| r == "U1")),
            "{name}"
        );
        assert!(bom.total_zar_cents() > 0, "{name}");
        assert_eq!(supplies(&demo(name), &lib).len(), 1, "{name}");
    }
}

/// A 10 kohm resistor buys the 10 kohm variant, never the 330 ohm one, and
/// a value with no variant is an error naming the reference.
#[test]
fn the_resistance_picks_the_variant() {
    let lib = load_parts(&repo().join("parts")).unwrap();
    let mut file = demo("blink");
    let r1 = file.components.iter_mut().find(|c| c.reference() == "R1").unwrap();
    r1.params
        .insert("resistance".into(), slabvolt_circuit::ParamValue::Number(10e3));
    let p = placements(&file, &lib).unwrap();
    assert_eq!(p.iter().find(|p| p.refdes == "R1").unwrap().params["resistance"], 10e3);
    let bom = bom(&file, &lib).unwrap();
    let line = bom.lines.iter().find(|l| l.references == ["R1"]).unwrap();
    assert_eq!(line.mpn, "RC0603FR-0710KL");
    assert_eq!(line.sku.as_deref(), Some("C98220"));

    let r1 = file.components.iter_mut().find(|c| c.reference() == "R1").unwrap();
    r1.params
        .insert("resistance".into(), slabvolt_circuit::ParamValue::Number(470e3));
    let err = slabvolt_circuit::bom::bom(&file, &lib).unwrap_err();
    assert!(
        matches!(&err, BomError::NoMatchingVariant { refdes, .. } if refdes == "R1"),
        "{err}"
    );
    assert!(
        err.to_string()
            .starts_with("R1: no generic.resistor variant has resistance = 470k"),
        "{err}"
    );
    // Lenient: the rest of the board is still listed.
    let (rest, errors) = bom_lenient(&file, &lib);
    assert_eq!(errors.len(), 1);
    assert!(rest.lines.iter().any(|l| l.references == ["U1"]));
}

/// `--parts` with several folders: merged, and a repeated id is an error.
#[test]
fn several_parts_folders_merge_and_refuse_duplicates() {
    let parts = repo().join("parts");
    let tmp = std::env::temp_dir().join(format!("slabvolt-circuit-bom-parts-{}", std::process::id()));
    let mine = tmp.join("mine/widget");
    std::fs::create_dir_all(&mine).unwrap();
    std::fs::write(
        mine.join("part.toml"),
        r#"[part]
id = "me.widget"
name = "Widget"
category = "passive/other"
model = "rust:resistor"
verification = "community"
[[variant]]
label = "Widget"
mpn = "W-1"
manufacturer = "Me"
[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"
"#,
    )
    .unwrap();
    let lib = load_parts_dirs(&[parts.clone(), tmp.join("mine")]).unwrap();
    assert!(lib.get("me.widget").is_some() && lib.get("generic.resistor").is_some());

    let dup = tmp.join("dup/resistor");
    std::fs::create_dir_all(&dup).unwrap();
    std::fs::copy(parts.join("passives/resistor/part.toml"), dup.join("part.toml")).unwrap();
    let err = load_parts_dirs(&[parts, tmp.join("dup")]).unwrap_err();
    assert!(err.contains("part id 'generic.resistor' is declared twice"), "{err}");
    assert!(err.contains("passives") && err.contains("dup"), "{err}");
    std::fs::remove_dir_all(&tmp).ok();
}
