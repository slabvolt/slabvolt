//! End-to-end tests of `slabvolt fab` (#162): KiCad netlist, assembly BOM
//! and report for a circuit file or demo name.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fab(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slabvolt"))
        .current_dir(repo())
        .arg("fab")
        .args(args)
        .output()
        .unwrap()
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("slabvolt-fab-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn fab_writes_netlist_bom_and_report_for_a_demo() {
    let dir = temp_dir("blink");
    let out = fab(&["blink", "--out", dir.to_str().unwrap()]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    let net = std::fs::read_to_string(dir.join("blink.net")).unwrap();
    assert!(net.starts_with("(export (version \"E\")"), "{net}");
    assert!(net.contains("(source \"blink.circuit.toml\")"), "{net}");
    let bom = std::fs::read_to_string(dir.join("blink-bom.csv")).unwrap();
    assert!(bom.starts_with("Comment,Designator,Footprint,LCSC Part #"));
    let report = std::fs::read_to_string(dir.join("blink-fab-report.txt")).unwrap();
    assert!(report.contains("PSU"), "{report}");
    assert!(report.contains("Gerber"), "{report}");
    for f in std::fs::read_dir(&dir).unwrap() {
        let n = f.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !n.ends_with(".gbr") && !n.ends_with(".drl") && !n.contains("cpl"),
            "{n}"
        );
    }
}

#[test]
fn fab_reports_footprints_missing_from_a_library_folder() {
    if !Path::new("/usr/share/kicad/footprints").is_dir() {
        return;
    }
    let dir = temp_dir("libs");
    let out = fab(&[
        "blink",
        "--out",
        dir.to_str().unwrap(),
        "--footprints",
        "/usr/share/kicad/footprints",
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let report = std::fs::read_to_string(dir.join("blink-fab-report.txt")).unwrap();
    assert!(report.contains("U1: Module:ESP32-C3-MINI-1"), "{report}");
}

#[test]
fn fab_names_a_component_with_an_unknown_pin_and_fails() {
    let dir = temp_dir("badpin");
    let src = std::fs::read_to_string(repo().join("circuits/demos/blink.circuit.toml")).unwrap();
    let changed = src.replacen("\"R1.1\"", "\"R1.9\"", 1);
    assert_ne!(src, changed);
    let path = dir.join("bad.circuit.toml");
    std::fs::write(&path, changed).unwrap();
    let out = fab(&[path.to_str().unwrap(), "--out", dir.to_str().unwrap()]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(err.contains("R1"), "{err}");
}

#[test]
fn fab_without_a_source_prints_usage_error() {
    let out = fab(&[]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("fab needs"));
}

#[test]
fn fab_writes_kicad_schematic_and_xlsx_bom_for_a_demo() {
    let dir = temp_dir("blink-sch");
    let out = fab(&["blink", "--out", dir.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let sch = std::fs::read_to_string(dir.join("blink.kicad_sch")).expect("read blink.kicad_sch");
    assert!(sch.starts_with("(kicad_sch\n"), "{sch}");
    assert!(sch.contains("(version 20231120)"));
    assert!(sch.contains("(wire (pts (xy "));
    let xlsx = std::fs::read(dir.join("blink-bom.xlsx")).expect("read blink-bom.xlsx");
    assert!(xlsx.starts_with(b"PK\x03\x04"));
}
