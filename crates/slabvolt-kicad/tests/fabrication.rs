//! Fabrication handoff (#162): KiCad netlist, assembly BOM and report.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use slabvolt_circuit_format::{CircuitFile, parse};
use slabvolt_kicad::{FabOptions, export_fabrication};
use slabvolt_parts::PartFile;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn parts() -> BTreeMap<String, PartFile> {
    slabvolt_parts::load_dirs(&[repo().join("parts")])
        .unwrap()
        .into_iter()
        .map(|(_, p)| (p.part.id.clone(), p))
        .collect()
}

fn demo(name: &str) -> CircuitFile {
    let src = std::fs::read_to_string(repo().join("circuits/demos").join(format!("{name}.circuit.toml"))).unwrap();
    parse(&src).unwrap()
}

fn blink() -> slabvolt_kicad::FabExport {
    export_fabrication(&demo("blink"), &parts(), &FabOptions::default()).unwrap()
}

#[test]
fn blink_netlist_is_a_kicad_s_expression_netlist() {
    let out = blink();
    assert!(
        out.netlist.starts_with("(export (version \"E\")"),
        "{}",
        &out.netlist[..40.min(out.netlist.len())]
    );
    assert!(out.netlist.contains("(comp (ref \"R1\")"));
    assert!(out.netlist.contains("(footprint \"Resistor_SMD:R_0603_1608Metric\")"));
    assert!(out.netlist.contains("(field (name \"MPN\") \"RC0603FR-07330RL\")"));
}

#[test]
fn net_nodes_use_package_pin_numbers() {
    let out = blink();
    // U1.GPIO8 is package pin 11; D1.A is pad 2 and D1.K is pad 1.
    let gpio8 = net_block(&out.netlist, "gpio8");
    assert!(gpio8.contains("(node (ref \"U1\") (pin \"11\")"), "{gpio8}");
    assert!(gpio8.contains("(node (ref \"R1\") (pin \"1\")"), "{gpio8}");
    let led_a = net_block(&out.netlist, "led_a");
    assert!(led_a.contains("(node (ref \"D1\") (pin \"2\")"), "{led_a}");
}

fn net_block<'a>(netlist: &'a str, name: &str) -> &'a str {
    let start = netlist
        .find(&format!("(name \"{name}\")"))
        .unwrap_or_else(|| panic!("net {name} missing"));
    let rest = &netlist[start..];
    let end = rest[1..].find("(net (code").map_or(rest.len(), |e| e + 1);
    &rest[..end]
}

#[test]
fn bench_gear_is_left_off_and_named_in_the_report() {
    let out = blink();
    assert!(!out.netlist.contains("(ref \"PSU\")"), "bench PSU is not a board part");
    assert!(
        out.report.excluded.iter().any(|e| e.refdes == "PSU"),
        "{:?}",
        out.report.excluded
    );
    assert!(!out.netlist.contains("GND.1"));
}

#[test]
fn assembly_bom_has_the_jlcpcb_columns_and_lcsc_numbers_from_the_pack() {
    let out = blink();
    let mut lines = out.bom_csv.lines();
    assert_eq!(
        lines.next(),
        Some("Comment,Designator,Footprint,LCSC Part #,Quantity,MPN,Manufacturer")
    );
    let r1 = lines.clone().find(|l| l.contains("RC0603FR-07330RL")).expect("R1 line");
    assert!(r1.contains("\"R1\"") || r1.contains(",R1,"), "{r1}");
    assert!(r1.contains("Resistor_SMD:R_0603_1608Metric"), "{r1}");
    assert!(r1.contains("C22805"), "{r1}");
    assert!(!out.bom_csv.contains("PSU"));
}

#[test]
fn export_is_deterministic_and_has_no_timestamp() {
    let a = blink();
    let b = blink();
    assert_eq!(a.netlist, b.netlist);
    assert_eq!(a.bom_csv, b.bom_csv);
}

#[test]
fn a_part_without_a_footprint_is_listed_not_invented() {
    let mut lib = parts();
    for v in &mut lib.get_mut("generic.led-red-0603").unwrap().variants {
        v.footprint = None;
    }
    let out = export_fabrication(&demo("blink"), &lib, &FabOptions::default()).unwrap();
    assert!(
        out.report.missing_footprints.iter().any(|m| m.refdes == "D1"),
        "{:?}",
        out.report.missing_footprints
    );
    assert!(out.netlist.contains("(comp (ref \"D1\")"));
}

#[test]
fn footprints_absent_from_a_given_library_are_reported() {
    let opts = FabOptions {
        footprint_libs: Some(PathBuf::from("/usr/share/kicad/footprints")),
        ..FabOptions::default()
    };
    if !Path::new("/usr/share/kicad/footprints").is_dir() {
        return;
    }
    let out = export_fabrication(&demo("blink"), &parts(), &opts).unwrap();
    assert!(
        out.report
            .unresolved_footprints
            .iter()
            .any(|u| u.footprint == "Module:ESP32-C3-MINI-1" && u.refdes == "U1"),
        "{:?}",
        out.report.unresolved_footprints
    );
    assert!(!out.report.unresolved_footprints.iter().any(|u| u.refdes == "R1"));
}

#[test]
fn an_unknown_pin_is_an_error_naming_the_component() {
    let mut file = demo("blink");
    file.nets[0].pins[1] = slabvolt_circuit_format::spanned("R1.9".to_owned());
    let err = export_fabrication(&file, &parts(), &FabOptions::default()).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("R1") && msg.contains("9"), "{msg}");
}

#[test]
fn every_demo_exports() {
    let lib = parts();
    for entry in std::fs::read_dir(repo().join("circuits/demos")).unwrap() {
        let path = entry.unwrap().path();
        if !path.to_string_lossy().ends_with(".circuit.toml") {
            continue;
        }
        let file = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let out = export_fabrication(&file, &lib, &FabOptions::default())
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert!(out.netlist.trim_end().ends_with(')'), "{}", path.display());
    }
}
