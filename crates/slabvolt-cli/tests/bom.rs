//! End-to-end tests of `slabvolt bom` (E6, #50): any circuit file or demo
//! name, variants picked by value, repeatable `--parts`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn bom(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slabvolt"))
        .current_dir(repo())
        .arg("bom")
        .args(args)
        .output()
        .unwrap()
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("slabvolt-bom-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A copy of the blink demo (firmware paths are not read) with R1 set to `ohms`.
fn blink_with_r1(dir: &Path, ohms: &str) -> PathBuf {
    let src = std::fs::read_to_string(repo().join("circuits/demos/blink.circuit.toml")).unwrap();
    let changed = src.replacen(
        "params = { resistance = 330 }",
        &format!("params = {{ resistance = {ohms} }}"),
        1,
    );
    assert_ne!(src, changed, "blink has a 330 ohm R1");
    let path = dir.join("blink-r1.circuit.toml");
    std::fs::write(&path, changed).unwrap();
    path
}

#[test]
fn the_dimmer_demo_lists_u1_rv1_r2_d1_and_writes_a_checklist() {
    let dir = temp_dir("dimmer");
    let md = dir.join("dimmer.md");
    let out = bom(&["dimmer", "--checklist", md.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let csv = String::from_utf8(out.stdout).unwrap();
    for r in ["\"U1\"", "\"RV1\"", "\"R2\"", "\"D1\""] {
        assert!(csv.contains(r), "{r}: {csv}");
    }
    assert!(!csv.contains("PSU") && !csv.contains("XMM1"), "{csv}");
    let check = std::fs::read_to_string(&md).unwrap();
    assert!(check.contains("Supply PSU set to 3.3 V on VDD"), "{check}");
    // The same file by path.
    let by_path = bom(&["circuits/demos/dimmer.circuit.toml"]);
    assert!(by_path.status.success());
    assert_eq!(String::from_utf8(by_path.stdout).unwrap(), csv);
}

#[test]
fn a_10k_resistor_buys_the_10k_variant() {
    let dir = temp_dir("10k");
    let file = blink_with_r1(&dir, "10000");
    let out = bom(&[file.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let csv = String::from_utf8(out.stdout).unwrap();
    assert!(csv.contains("RC0603FR-0710KL"), "{csv}");
    assert!(!csv.contains("RC0603FR-07330RL"), "{csv}");
}

#[test]
fn a_value_with_no_variant_fails_naming_the_reference() {
    let dir = temp_dir("470k");
    let file = blink_with_r1(&dir, "470000");
    let out = bom(&[file.to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty(), "no partial CSV on stdout");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("R1: no generic.resistor variant has resistance = 470k"),
        "{err}"
    );
}

#[test]
fn unknown_names_list_the_demos() {
    let out = bom(&["nope"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("'nope' is neither a circuit file nor a demo") && err.contains("dimmer"),
        "{err}"
    );
}

#[test]
fn parts_folders_merge_and_a_repeated_id_fails() {
    let dir = temp_dir("parts");
    let extra = dir.join("extra/resistor");
    std::fs::create_dir_all(&extra).unwrap();
    std::fs::copy(
        repo().join("parts/passives/resistor/part.toml"),
        extra.join("part.toml"),
    )
    .unwrap();
    let out = bom(&[
        "dimmer",
        "--parts",
        "parts",
        "--parts",
        dir.join("extra").to_str().unwrap(),
    ]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("part id 'generic.resistor' is declared twice"), "{err}");

    // The library split across folders: merged.
    let a = bom(&[
        "dimmer",
        "--parts",
        "parts/mcu",
        "--parts",
        "parts/passives",
        "--parts",
        "parts/leds",
        "--parts",
        "parts/bench",
    ]);
    assert!(a.status.success(), "{}", String::from_utf8_lossy(&a.stderr));
}

#[test]
fn bom_xlsx_and_html_flags_and_format_option_work() {
    let dir = temp_dir("xlsx-html");
    let xlsx = dir.join("blink.xlsx");
    let html = dir.join("blink.html");
    let out = bom(&[
        "blink",
        "--xlsx",
        xlsx.to_str().unwrap(),
        "--html",
        html.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(
        out.stdout.is_empty(),
        "should not dump CSV when only --xlsx/--html given"
    );

    let xlsx_bytes = std::fs::read(&xlsx).expect("read xlsx");
    assert!(xlsx_bytes.starts_with(b"PK\x03\x04"), "xlsx must be a ZIP archive");

    let html_text = std::fs::read_to_string(&html).expect("read html");
    assert!(html_text.starts_with("<!DOCTYPE html>"));
    assert!(html_text.contains("#060608") && html_text.contains("#ff5a14"));
    assert!(html_text.contains("<svg"), "CLI html bom should embed schematic SVG");
    assert!(!html_text.contains("http://") && !html_text.contains("https://"));

    // --format xlsx --out FILE
    let fmt_xlsx = dir.join("dimmer.xlsx");
    let out2 = bom(&["dimmer", "--format", "xlsx", "--out", fmt_xlsx.to_str().unwrap()]);
    assert!(out2.status.success(), "{}", String::from_utf8_lossy(&out2.stderr));
    assert!(std::fs::read(&fmt_xlsx).unwrap().starts_with(b"PK\x03\x04"));

    // --format xlsx without --out fails cleanly
    let bad = bom(&["dimmer", "--format", "xlsx"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("--out"));
}

#[test]
fn every_official_demo_generates_offline_html_and_xlsx_bom() {
    let dir = temp_dir("all-demos");
    for demo in ["blink", "button", "button-irq", "dimmer", "fade"] {
        let html = dir.join(format!("{demo}.html"));
        let xlsx = dir.join(format!("{demo}.xlsx"));
        let out = bom(&[demo, "--html", html.to_str().unwrap(), "--xlsx", xlsx.to_str().unwrap()]);
        assert!(
            out.status.success(),
            "demo {demo} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = std::fs::read_to_string(&html).unwrap();
        assert!(text.starts_with("<!DOCTYPE html>"), "{demo}");
        assert!(text.contains("<svg"), "{demo}");
        assert!(!text.contains("http://") && !text.contains("https://"), "{demo}");
        assert!(std::fs::read(&xlsx).unwrap().starts_with(b"PK\x03\x04"), "{demo}");
    }
}

#[test]
fn every_bundled_demo_file_has_a_complete_bom() {
    let mut demos: Vec<PathBuf> = std::fs::read_dir(repo().join("circuits/demos"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.to_string_lossy().ends_with(".circuit.toml"))
        .collect();
    demos.sort();
    assert_eq!(demos.len(), 9, "bundled demos: {demos:?}");
    for demo in &demos {
        let out = bom(&[demo.to_str().unwrap()]);
        assert!(
            out.status.success(),
            "{} failed: {}",
            demo.display(),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
