// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Tests for public SPICE `.model`/`.subckt`/`.lib` import and encrypted refusal.

use slabvolt_netlist::import::{
    ComparisonFixture, ImportError, build_ngspice_comparison_deck, check_not_encrypted, inspect_spice, sha256_hex,
};
use slabvolt_netlist::spice;

#[test]
fn sha256_matches_fips_vector() {
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn refuses_encrypted_models_across_all_detectors() {
    let cases: &[(&str, &[u8])] = &[
        (
            "keyword.lib",
            b"* Vendor model (Encrypted)\n.subckt foo a b\nR1 a b 1k\n.ends\n",
        ),
        ("protect.lib", b"* Vendor\n.protect\nR1 a b 1k\n.unprotect\n"),
        ("cadence.lib", b"* PSpice\n$CDNENCSTART\nAABBCCDDEEFF\n$CDNENCFINISH\n"),
        ("binary.lib", b"\x00\x01\x02\x03encrypted binary payload\x00\xff"),
        ("utf16.lib", b"\xff\xfe.\x00s\x00u\x00b\x00c\x00k\x00t\x00"),
    ];
    for (name, bytes) in cases {
        let err = check_not_encrypted(bytes, name).expect_err(name);
        assert!(
            matches!(err, ImportError::Encrypted { .. }),
            "{name}: expected Encrypted, got {err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains(name), "{name}: error should name file: {msg}");
    }

    let mut blob = String::from("* Vendor library\n");
    for i in 0..24 {
        blob.push_str(&format!(
            "QwErTyUiOpAsDfGhJkLzXcVbNm1234567890+/{i:02}aBcDeFgHiJkLmNoPqRsTuVwXyZ==\n"
        ));
    }
    let err = check_not_encrypted(blob.as_bytes(), "cipher.lib").unwrap_err();
    assert!(matches!(err, ImportError::Encrypted { .. }), "{err:?}");
}

#[test]
fn inspects_public_model_file() {
    let src = b"* Public diode model\n.model D_TEST D(IS=2.5n N=1.8 RS=0.6 BV=75 IBV=10u)\n";
    let info = inspect_spice(src, "d_test.mod", None).unwrap();
    assert_eq!(info.sha256, sha256_hex(src));
    assert_eq!(info.models.len(), 1);
    assert_eq!(info.models[0].name, "d_test");
    assert_eq!(info.models[0].kind, "d");
    assert!((info.models[0].params["is"] - 2.5e-9).abs() < 1e-15);
    assert!((info.models[0].params["bv"] - 75.0).abs() < 1e-12);
}

#[test]
fn inspects_public_subckt_file() {
    let src = b"* Public resistive divider\n.subckt MyDiv IN OUT GND params: rtop=10k rbot=10k\nR1 IN OUT {rtop}\nR2 OUT GND {rbot}\n.ends MyDiv\n";
    let info = inspect_spice(src, "mydiv.sub", None).unwrap();
    assert_eq!(info.subckts.len(), 1);
    assert_eq!(info.subckts[0].name, "mydiv");
    assert_eq!(info.subckts[0].original_name, "MyDiv");
    assert_eq!(info.subckts[0].ports, ["in", "out", "gnd"]);
    assert!((info.subckts[0].params["rtop"] - 10e3).abs() < 1e-9);
    assert!((info.subckts[0].params["rbot"] - 10e3).abs() < 1e-9);
}

#[test]
fn inspects_and_parses_lib_file_sections() {
    let lib = b"* Multi-corner library\n.lib typ\n.subckt Atten IN OUT GND\nR1 IN OUT 1k\nR2 OUT GND 1k\n.ends\n.endl typ\n.lib low\n.subckt Atten IN OUT GND\nR1 IN OUT 3k\nR2 OUT GND 1k\n.ends\n.endl low\n";
    let info = inspect_spice(lib, "atten.lib", Some("typ")).unwrap();
    assert_eq!(info.lib_sections, ["typ", "low"]);
    assert_eq!(info.subckts.len(), 1);
    assert_eq!(info.subckts[0].name, "atten");

    let dir = std::env::temp_dir().join(format!("slabvolt_lib_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lib_path = dir.join("atten.lib");
    let cir_path = dir.join("bench.cir");
    std::fs::write(&lib_path, lib).unwrap();
    std::fs::write(
        &cir_path,
        "lib bench\n.lib atten.lib low\nV1 in 0 4\nX1 in out 0 Atten\n.op\n.end\n",
    )
    .unwrap();
    let deck = spice::parse_file(&cir_path).unwrap();
    assert!(deck.elements.len() >= 3);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn refuses_behavioural_b_source_with_line_number() {
    let src = b"* Unsupported behavioural source\n.subckt Bad IN OUT GND\nB1 OUT GND V=V(IN)*2\n.ends\n";
    let err = inspect_spice(src, "bad.lib", None).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("bad.lib"), "{msg}");
    assert!(msg.contains("line ") && msg.contains("unsupported element"), "{msg}");
}

#[test]
fn generates_ngspice_comparison_deck() {
    let lib = ".subckt mydiv in out gnd\nR1 in out 10k\nR2 out gnd 10k\n.ends\n";
    let deck = build_ngspice_comparison_deck(
        "mydiv comparison",
        lib,
        &ComparisonFixture {
            fixture_cards: "V1 in 0 5\nX1 in out 0 mydiv\nRload out 0 1M".into(),
            analysis: ".op".into(),
            compare_signals: vec!["v(out)".into()],
        },
    );
    assert!(deck.contains("* compare: v(out)"));
    assert!(deck.contains(".subckt mydiv in out gnd"));
    assert!(deck.contains("1meg") && !deck.contains(" 1M"));
    assert!(deck.contains(".end"));
}
