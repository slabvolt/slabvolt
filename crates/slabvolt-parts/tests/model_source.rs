// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Tests for `[model_source]` licence/SHA-256 records and SPICE pack import.

use slabvolt_netlist::import::sha256_hex;
use slabvolt_parts::spice_import::{ImportLicense, ImportTarget, import_spice_to_toml};
use slabvolt_parts::{ModelSource, parse_part};

#[test]
fn model_source_validates_sha256_and_redistributable_rules() {
    let dir = std::env::temp_dir().join(format!("slabvolt_ms_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lib_bytes = b".subckt tiny a b\nR1 a b 1k\n.ends\n";
    std::fs::write(dir.join("tiny.lib"), lib_bytes).unwrap();
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(
        dir.join("tests/smoke.circuit.toml"),
        "format = 1\n[circuit]\nname = \"smoke\"\nground = \"gnd\"\n",
    )
    .unwrap();
    let good_hash = sha256_hex(lib_bytes);

    let toml_ok = format!(
        r#"
format = 1
[part]
id = "vendor.tiny"
name = "Tiny subckt"
category = "passive/resistor"
datasheet = "https://example.invalid/tiny.pdf"
model = "spice:tiny.lib"
verification = "community"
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
[model_source]
url = "https://example.invalid/tiny.lib"
retrieved = "2026-12-25"
sha256 = "{good_hash}"
license = "MIT"
redistributable = true
copyright = "Copyright Example Corp"
[[variant]]
label = "DIP"
mpn = "TINY-1"
manufacturer = "Example"
footprint = "Resistor_SMD:R_0603_1608Metric"
[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"
[symbol]
class = "box"
body = [0.0, 0.0, 40.0, 24.0]
[[test]]
name = "smoke"
kind = "dc"
circuit = "tests/smoke.circuit.toml"
expect = {{ signal = "v(out)", typ = 1.0 }}
"#
    );

    let mut p = parse_part(&toml_ok).unwrap();
    assert!(p.model_source.is_some());
    assert!(p.check_official(&dir).is_empty(), "{:?}", p.check_official(&dir));

    // Silent edit of tiny.lib must fail check_official.
    std::fs::write(dir.join("tiny.lib"), b".subckt tiny a b\nR1 a b 2k\n.ends\n").unwrap();
    let problems = p.check_official(&dir);
    assert!(problems.iter().any(|m| m.contains("sha256")), "{problems:?}");

    // Non-redistributable file copied into pack dir must fail check_official.
    p.model_source = Some(ModelSource {
        redistributable: false,
        ..p.model_source.unwrap()
    });
    let problems = p.check_official(&dir);
    assert!(problems.iter().any(|m| m.contains("redistributable")), "{problems:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn imports_public_subckt_model_and_lib_and_refuses_encrypted() {
    let lic = ImportLicense {
        url: "https://example.invalid/models.lib".into(),
        retrieved: "2026-12-25".into(),
        license: "BSD-3-Clause".into(),
        redistributable: true,
        copyright: Some("Copyright Open Models".into()),
        fetch_hint: None,
    };

    // 1) .subckt import
    let sub = b".subckt BufAmp IN OUT GND params: gain=1\nE1 OUT GND IN GND {gain}\n.ends\n";
    let out = import_spice_to_toml(
        sub,
        "bufamp.lib",
        None,
        &ImportTarget::Subckt("bufamp".into()),
        "open.bufamp",
        "Open buffer amp",
        "ic/opamp",
        &lic,
    )
    .unwrap();
    let parsed = parse_part(&out.part_toml).unwrap();
    assert!(parsed.check().is_empty(), "{:?}", parsed.check());
    assert_eq!(parsed.analog.as_ref().unwrap().subckt.as_deref(), Some("bufamp"));
    assert_eq!(parsed.model_source.as_ref().unwrap().sha256, sha256_hex(sub));

    // 2) .model import (diode)
    let mod_src = b".model D_FAST D(IS=5n N=1.7 RS=0.4 BV=100)\n";
    let out_m = import_spice_to_toml(
        mod_src,
        "d_fast.mod",
        None,
        &ImportTarget::Model("d_fast".into()),
        "open.dfast",
        "Open fast diode",
        "discrete/diode",
        &lic,
    )
    .unwrap();
    let parsed_m = parse_part(&out_m.part_toml).unwrap();
    assert!(parsed_m.check().is_empty(), "{:?}", parsed_m.check());
    assert_eq!(parsed_m.analog.as_ref().unwrap().kind, "diode");

    // 3) Encrypted refusal
    let enc = b"* Encrypted vendor model\n.protect\nR1 a b 1k\n.unprotect\n";
    let err = import_spice_to_toml(
        enc,
        "secret.lib",
        None,
        &ImportTarget::Subckt("secret".into()),
        "vendor.secret",
        "Secret",
        "ic/opamp",
        &lic,
    )
    .unwrap_err();
    assert!(err.to_string().contains("secret.lib"), "{err}");
}

#[test]
fn missing_redistributable_model_file_fails_official_check() {
    let dir = std::env::temp_dir().join(format!("slabvolt_ms_missing_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let toml_ok = r#"
format = 1
[part]
id = "vendor.tiny"
name = "Tiny subckt"
category = "passive/resistor"
model = "spice:tiny.lib"
verification = "community"
api = 1
capabilities = ["analog.subckt", "symbol.schematic"]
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
[model_source]
url = "https://example.invalid/tiny.lib"
retrieved = "2026-12-25"
sha256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
license = "MIT"
redistributable = true
[[variant]]
label = "DIP"
mpn = "TINY-1"
manufacturer = "Example"
[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"
[symbol]
class = "box"
body = [0.0, 0.0, 40.0, 24.0]
"#;
    let p = parse_part(toml_ok).unwrap();
    let problems = p.check_official(&dir);
    assert!(
        problems.iter().any(|m| m.contains("tiny.lib") && m.contains("missing")),
        "{problems:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn non_redistributable_model_import_does_not_inline_parameters() {
    let lic = ImportLicense {
        url: "https://example.invalid/models.lib".into(),
        retrieved: "2026-12-25".into(),
        license: "proprietary".into(),
        redistributable: false,
        copyright: None,
        fetch_hint: Some("fetch from the vendor".into()),
    };
    let mod_src = b".model D_FAST D(IS=5n N=1.7 RS=0.4 BV=100)\n";
    let err = import_spice_to_toml(
        mod_src,
        "d_fast.mod",
        None,
        &ImportTarget::Model("d_fast".into()),
        "vendor.dfast",
        "Vendor fast diode",
        "discrete/diode",
        &lic,
    )
    .expect_err("non-redistributable .model must not be inlined");
    assert!(err.to_string().contains("redistributable"), "{err}");
}
