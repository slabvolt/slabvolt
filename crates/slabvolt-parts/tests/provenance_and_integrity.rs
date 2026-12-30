// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pin/footprint integrity, provenance, and smoke-bench checks (#215).

use std::path::{Path, PathBuf};

use slabvolt_netlist::import::sha256_hex;
use slabvolt_parts::creator::{Mode, Severity, check_library, check_pack};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slabvolt-215-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_valid_official_pack(dir: &Path) {
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(
        dir.join("tests/smoke.circuit.toml"),
        "format = 1\n[circuit]\nname = \"smoke\"\nground = \"gnd\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("part.toml"),
        r#"format = 1

[part]
id = "acme.widget"
name = "Acme Widget Resistor"
category = "passive/resistor"
datasheet = "https://example.invalid/acme-widget.pdf"
model = "rust:resistor"
verification = "datasheet"
api = 1
capabilities = ["analog.primitive", "symbol.schematic", "tests.datasheet"]

[[pin]]
number = "1"
name = "A"
kind = "passive"

[[pin]]
number = "2"
name = "B"
kind = "passive"

[analog]
kind = "resistor"
pins = ["A", "B"]
params = { resistance = 1000.0 }

[[variant]]
label = "0603 1k"
mpn = "ACME-1K"
manufacturer = "Acme"
footprint = "Resistor_SMD:R_0603_1608Metric"
params = { resistance = 1000.0 }

[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"

[symbol]
class = "resistor"
body = [0.0, 0.0, 48.0, 16.0]
anchor = [
  { pin = "A", at = [0.0, 8.0], dir = "W" },
  { pin = "B", at = [48.0, 8.0], dir = "E" },
]

[[test]]
name = "dc-smoke"
kind = "dc"
circuit = "tests/smoke.circuit.toml"
expect = { signal = "v(out)", typ = 1.0, tol = 0.05, unit = "V" }
"#,
    )
    .unwrap();
}

fn error_messages(report: &slabvolt_parts::creator::PackReport) -> Vec<String> {
    report
        .findings
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .map(|f| f.message.clone())
        .collect()
}

#[test]
fn valid_official_pack_passes_all_integrity_and_provenance_checks() {
    let dir = temp_dir("valid");
    write_valid_official_pack(&dir);
    let report = check_pack(&dir, Mode::Official);
    assert!(report.passed(), "{}", report.render());
}

#[test]
fn broken_symbol_anchor_fails_and_names_part() {
    let dir = temp_dir("bad-anchor");
    write_valid_official_pack(&dir);
    let p = dir.join("part.toml");
    let text = std::fs::read_to_string(&p)
        .unwrap()
        .replace("{ pin = \"B\"", "{ pin = \"GHOST\"");
    std::fs::write(&p, text).unwrap();

    let report = check_pack(&dir, Mode::Official);
    assert!(!report.passed());
    let rendered = report.render();
    assert!(rendered.contains("acme.widget"), "{rendered}");
    assert!(rendered.contains("GHOST"), "{rendered}");
}

#[test]
fn broken_model_pin_fails_and_names_part() {
    let dir = temp_dir("bad-model-pin");
    write_valid_official_pack(&dir);
    let p = dir.join("part.toml");
    let text = std::fs::read_to_string(&p)
        .unwrap()
        .replace("pins = [\"A\", \"B\"]", "pins = [\"A\", \"NOPE\"]");
    std::fs::write(&p, text).unwrap();

    let report = check_pack(&dir, Mode::Official);
    assert!(!report.passed());
    let rendered = report.render();
    assert!(rendered.contains("acme.widget"), "{rendered}");
    assert!(rendered.contains("NOPE"), "{rendered}");
}

#[test]
fn duplicate_pin_number_fails_and_names_part() {
    let dir = temp_dir("dup-pin");
    write_valid_official_pack(&dir);
    let p = dir.join("part.toml");
    let text = std::fs::read_to_string(&p)
        .unwrap()
        .replace("number = \"2\"", "number = \"1\"");
    std::fs::write(&p, text).unwrap();

    let report = check_pack(&dir, Mode::Official);
    assert!(!report.passed());
    let rendered = report.render();
    assert!(rendered.contains("acme.widget"), "{rendered}");
    assert!(rendered.contains("pin number 1 is used twice"), "{rendered}");
}

#[test]
fn missing_bom_variant_footprint_fails_official_and_allows_non_bom() {
    let dir = temp_dir("missing-fp");
    write_valid_official_pack(&dir);
    let p = dir.join("part.toml");
    let text = std::fs::read_to_string(&p)
        .unwrap()
        .replace("footprint = \"Resistor_SMD:R_0603_1608Metric\"\n", "");
    std::fs::write(&p, text).unwrap();

    let report = check_pack(&dir, Mode::Official);
    assert!(!report.passed(), "{}", report.render());
    let rendered = report.render();
    assert!(rendered.contains("acme.widget"), "{rendered}");
    assert!(
        rendered.contains("ACME-1K") && rendered.contains("footprint"),
        "{rendered}"
    );

    // Non-BOM instrument with no variants and no datasheet passes without false positives.
    let nb = temp_dir("non-bom");
    std::fs::create_dir_all(nb.join("tests")).unwrap();
    std::fs::write(
        nb.join("tests/smoke.circuit.toml"),
        "format = 1\n[circuit]\nname = \"smoke\"\nground = \"gnd\"\n",
    )
    .unwrap();
    std::fs::write(
        nb.join("part.toml"),
        r#"format = 1

[part]
id = "bench.meter"
name = "Bench meter"
category = "instrument/meter"
model = "rust:bench-psu"
verification = "community"
api = 1
capabilities = ["rust.model", "symbol.schematic", "tests.datasheet"]
bom = false

[[pin]]
number = "1"
name = "+"
kind = "power"

[[pin]]
number = "2"
name = "-"
kind = "ground"

[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"

[symbol]
class = "box"
body = [0.0, 0.0, 48.0, 24.0]

[[test]]
name = "dc-smoke"
kind = "dc"
circuit = "tests/smoke.circuit.toml"
expect = { signal = "v(out)", typ = 1.0, tol = 0.05, unit = "V" }
"#,
    )
    .unwrap();
    let nb_report = check_pack(&nb, Mode::Official);
    assert!(nb_report.passed(), "{}", nb_report.render());
}

#[test]
fn official_pack_requires_datasheet_provenance_for_bom_parts() {
    let dir = temp_dir("missing-ds");
    write_valid_official_pack(&dir);
    let p = dir.join("part.toml");
    let text = std::fs::read_to_string(&p)
        .unwrap()
        .replace("datasheet = \"https://example.invalid/acme-widget.pdf\"\n", "");
    std::fs::write(&p, text).unwrap();

    let official = check_pack(&dir, Mode::Official);
    assert!(!official.passed(), "{}", official.render());
    let errs = error_messages(&official);
    assert!(
        errs.iter().any(|m| m.contains("provenance") && m.contains("datasheet")),
        "{errs:?}"
    );

    let personal = check_pack(&dir, Mode::Personal);
    assert!(personal.passed(), "{}", personal.render());
}

#[test]
fn official_pack_requires_model_source_for_bound_model_file() {
    let dir = temp_dir("missing-ms");
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(
        dir.join("tests/smoke.circuit.toml"),
        "format = 1\n[circuit]\nname = \"smoke\"\nground = \"gnd\"\n",
    )
    .unwrap();
    let lib_bytes = b".subckt tiny a b\nR1 a b 1k\n.ends\n";
    std::fs::write(dir.join("tiny.lib"), lib_bytes).unwrap();
    let base = r#"format = 1

[part]
id = "acme.subckt"
name = "Acme Subckt"
category = "ic/opamp"
datasheet = "https://example.invalid/tiny.pdf"
model = "spice:tiny.lib"
verification = "datasheet"
api = 1
capabilities = ["analog.subckt", "symbol.schematic", "tests.datasheet"]

[[pin]]
number = "1"
name = "A"
kind = "passive"

[[pin]]
number = "2"
name = "B"
kind = "passive"

[analog]
kind = "subckt"
pins = ["A", "B"]
file = "tiny.lib"
subckt = "tiny"

[[variant]]
label = "DIP-8"
mpn = "TINY-1"
manufacturer = "Acme"
footprint = "Package_DIP:DIP-8_W7.62mm"

[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"

[symbol]
class = "box"
body = [0.0, 0.0, 48.0, 24.0]

[[test]]
name = "dc-smoke"
kind = "dc"
circuit = "tests/smoke.circuit.toml"
expect = { signal = "v(out)", typ = 1.0, tol = 0.05, unit = "V" }
"#;
    std::fs::write(dir.join("part.toml"), base).unwrap();

    let missing = check_pack(&dir, Mode::Official);
    assert!(!missing.passed(), "{}", missing.render());
    let errs = error_messages(&missing);
    assert!(
        errs.iter()
            .any(|m| m.contains("model_source") && m.contains("tiny.lib")),
        "{errs:?}"
    );

    // Adding a valid [model_source] makes it pass.
    let hash = sha256_hex(lib_bytes);
    let with_ms = format!(
        "{base}\n[model_source]\nurl = \"https://example.invalid/tiny.pdf\"\nretrieved = \"2026-12-28\"\nsha256 = \"{hash}\"\nlicense = \"CC-BY-SA-4.0\"\nredistributable = true\n"
    );
    std::fs::write(dir.join("part.toml"), with_ms).unwrap();
    let ok = check_pack(&dir, Mode::Official);
    assert!(ok.passed(), "{}", ok.render());
}

#[test]
fn official_pack_requires_at_least_one_test_bench() {
    let dir = temp_dir("missing-bench");
    write_valid_official_pack(&dir);
    let p = dir.join("part.toml");
    let text = std::fs::read_to_string(&p).unwrap();
    let without_test = text
        .split("[[test]]")
        .next()
        .unwrap()
        .replace(", \"tests.datasheet\"", "");
    std::fs::write(&p, without_test).unwrap();

    let official = check_pack(&dir, Mode::Official);
    assert!(!official.passed(), "{}", official.render());
    let errs = error_messages(&official);
    assert!(errs.iter().any(|m| m.contains("[[test]]")), "{errs:?}");

    let personal = check_pack(&dir, Mode::Personal);
    assert!(personal.passed(), "{}", personal.render());
}

#[test]
fn library_report_lists_packs_missing_benches_or_provenance() {
    let root = temp_dir("lib-gaps");
    let a = root.join("a");
    write_valid_official_pack(&a);
    let b = root.join("b");
    write_valid_official_pack(&b);
    let bp = b.join("part.toml");
    let btext = std::fs::read_to_string(&bp)
        .unwrap()
        .replace("id = \"acme.widget\"", "id = \"acme.incomplete\"")
        .replace("datasheet = \"https://example.invalid/acme-widget.pdf\"\n", "")
        .replace(", \"tests.datasheet\"", "");
    let btext = btext.split("[[test]]").next().unwrap();
    std::fs::write(&bp, btext).unwrap();

    let report = check_library(&root, Mode::Official).unwrap();
    assert!(!report.passed());
    let rendered = report.render();
    assert!(rendered.contains("acme.incomplete"), "{rendered}");
    assert!(rendered.contains("missing [[test]]"), "{rendered}");
    assert!(rendered.contains("missing provenance"), "{rendered}");
}
