//! Part creator C1: validation modes, encrypted-model refusal, SPICE
//! import, deck export, number parsing and formatting.

use std::path::{Path, PathBuf};

use slabvolt_parts::creator::{
    DeckAnalysis, ImportLicense, ImportRequest, ImportTarget, Mode, NewPack, PackDocument, Severity, Template,
    check_library, check_pack, default_mode, encrypted_reason, export_deck, format_part, import_spice, new_pack,
    parse_si_number, parse_spice_number, suffix_warnings,
};

fn parts() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts")
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("slabvolt-creator-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn copy_tree(src: &Path, dest: &Path) {
    std::fs::create_dir_all(dest).unwrap();
    for e in std::fs::read_dir(src).unwrap() {
        let e = e.unwrap();
        let to = dest.join(e.file_name());
        if e.path().is_dir() {
            copy_tree(&e.path(), &to);
        } else if e.path().is_file() {
            std::fs::copy(e.path(), to).unwrap();
        }
    }
}

fn copy_pack(rel: &str, dest: &Path) {
    copy_tree(&parts().join(rel), dest);
}

fn errors(r: &slabvolt_parts::creator::PackReport) -> Vec<String> {
    r.findings
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .map(|f| f.message.clone())
        .collect()
}

#[test]
fn official_library_passes_official_validation() {
    let r = check_library(&parts(), Mode::Official).unwrap();
    assert!(r.passed(), "{}", r.render());
    assert!(r.packs.len() >= 30);
    assert!(r.render().starts_with("validation mode: official\n"));
}

#[test]
fn default_mode_is_official_inside_the_repo_parts_folder() {
    assert_eq!(default_mode(&parts()), Mode::Official);
    assert_eq!(default_mode(&parts().join("timers/ne555")), Mode::Official);
    let d = temp("mode");
    assert_eq!(default_mode(&d), Mode::Personal);
}

#[test]
fn duplicate_ids_fail_and_name_both_files() {
    let d = temp("dup");
    copy_pack("timers/ne555", &d.join("a"));
    copy_pack("timers/ne555", &d.join("b"));
    let r = check_library(&d, Mode::Official).unwrap();
    assert!(!r.passed());
    let msg = &r.findings[0].message;
    assert!(
        msg.contains("ti.ne555")
            && msg.contains(&d.join("a").join("part.toml").display().to_string())
            && msg.contains(&d.join("b").join("part.toml").display().to_string()),
        "{msg}"
    );
}

#[test]
fn missing_model_file_names_the_expected_path() {
    let d = temp("missing");
    copy_pack("timers/ne555", &d);
    std::fs::remove_file(d.join("ne555.lib")).unwrap();
    for mode in [Mode::Official, Mode::Personal] {
        let e = errors(&check_pack(&d, mode));
        assert!(
            e.iter()
                .any(|m| m.contains("ne555.lib is missing") && m.contains(&d.display().to_string())),
            "{mode:?}: {e:?}"
        );
    }
}

#[test]
fn personal_licence_fails_official_mode_and_passes_personal_mode() {
    let d = temp("mit");
    copy_pack("passives/resistor", &d);
    let p = d.join("part.toml");
    let text = std::fs::read_to_string(&p).unwrap().replace("CC-BY-SA-4.0", "MIT");
    std::fs::write(&p, text).unwrap();
    let official = errors(&check_pack(&d, Mode::Official));
    assert!(
        official
            .iter()
            .any(|m| m.contains("license.data") && m.contains("official mode")),
        "{official:?}"
    );
    let personal = check_pack(&d, Mode::Personal);
    assert!(personal.passed(), "{:?}", errors(&personal));

    std::fs::write(
        &p,
        std::fs::read_to_string(&p)
            .unwrap()
            .replace("data = \"MIT\"", "data = \"\""),
    )
    .unwrap();
    let undeclared = errors(&check_pack(&d, Mode::Personal));
    assert!(
        undeclared.iter().any(|m| m.contains("license.data is empty")),
        "{undeclared:?}"
    );
}

#[test]
fn encrypted_models_are_refused_in_both_modes() {
    assert!(encrypted_reason(b"* Encrypted model\nabc\n").is_some());
    assert!(encrypted_reason(b".subckt a b\nR1 a b 1k\n\0\0").is_some());
    assert!(encrypted_reason(b".subckt a b\nR1 a b 1k\n.ends\n").is_none());
    let lib = std::fs::read(parts().join("timers/ne555/ne555.lib")).unwrap();
    assert!(encrypted_reason(&lib).is_none(), "official macromodel is plain text");

    let d = temp("enc");
    copy_pack("timers/ne555", &d);
    std::fs::write(d.join("ne555.lib"), b"* LTspice encrypted file\nXYZ\n").unwrap();
    for mode in [Mode::Official, Mode::Personal] {
        let e = errors(&check_pack(&d, mode));
        assert!(
            e.iter().any(|m| m.contains("ne555.lib") && m.contains("encrypted")),
            "{e:?}"
        );
    }
}

#[test]
fn pin_hygiene_and_vocabularies_are_checked() {
    let d = temp("pins");
    copy_pack("timers/ne555", &d);
    let p = d.join("part.toml");
    let orig = std::fs::read_to_string(&p).unwrap();

    std::fs::write(&p, orig.replacen("kind = \"input\"", "kind = \"pwr\"", 1)).unwrap();
    let e = errors(&check_pack(&d, Mode::Official));
    assert!(e.iter().any(|m| m.contains("pin 2") && m.contains("'pwr'")), "{e:?}");

    std::fs::write(&p, orig.replacen("name = \"TRIG\"", "name = \"3\"", 1)).unwrap();
    let e = errors(&check_pack(&d, Mode::Official));
    assert!(
        e.iter().any(|m| m.contains("named '3'") && m.contains("pin 3")),
        "{e:?}"
    );

    std::fs::write(
        &p,
        orig.replace("verification = \"datasheet\"", "verification = \"guess\""),
    )
    .unwrap();
    let e = errors(&check_pack(&d, Mode::Official));
    assert!(e.iter().any(|m| m.contains("verification is 'guess'")), "{e:?}");

    std::fs::write(
        &p,
        orig.replace("model = \"spice:ne555.lib\"", "model = \"spice:other.lib\""),
    )
    .unwrap();
    let e = errors(&check_pack(&d, Mode::Official));
    assert!(e.iter().any(|m| m.contains("does not match [analog] file")), "{e:?}");

    std::fs::write(
        &p,
        orig.replace(
            "pins = [\"GND\", \"TRIG\", \"OUT\", \"RESET\", \"CONT\", \"THRES\", \"DISCH\", \"VCC\"]",
            "pins = [\"GND\", \"TRIG\", \"OUT\"]",
        ),
    )
    .unwrap();
    let e = errors(&check_pack(&d, Mode::Official));
    assert!(
        e.iter().any(|m| m.contains("3 pin(s)") && m.contains("8 port(s)")),
        "{e:?}"
    );

    // `ground` is a valid kind (the ESP32-C3 uses it).
    let c3 = check_pack(&parts().join("mcu/esp32-c3"), Mode::Official);
    assert!(c3.passed(), "{:?}", errors(&c3));
}

#[test]
fn tol_written_as_percent_warns() {
    let d = temp("tol");
    copy_pack("passives/resistor", &d);
    let p = d.join("part.toml");
    let orig = std::fs::read_to_string(&p).unwrap();
    let ok = check_pack(&d, Mode::Official);
    assert!(
        !ok.findings.iter().any(|f| f.message.contains("tol = ")),
        "{:?}",
        ok.findings
    );
    std::fs::write(&p, orig.replace("tol = 0.01", "tol = 1")).unwrap();
    let r = check_pack(&d, Mode::Official);
    assert!(
        r.findings
            .iter()
            .any(|f| f.severity == Severity::Warning && f.message.contains("tol = 1 ")),
        "{:?}",
        r.findings
    );
}

fn license() -> ImportLicense {
    ImportLicense {
        url: "https://example.invalid/ne555.lib".into(),
        retrieved: "2026-12-26".into(),
        license: "CC-BY-SA-4.0".into(),
        redistributable: true,
        copyright: None,
        fetch_hint: None,
    }
}

fn request(file: &str, target: ImportTarget) -> ImportRequest {
    ImportRequest {
        file_name: file.into(),
        lib_section: None,
        target,
        part_id: "test.ne555".into(),
        part_name: "Imported NE555".into(),
        category: "ic/timer".into(),
        license: license(),
        official: true,
    }
}

#[test]
fn unencrypted_subcircuit_imports_with_ports_in_subckt_order() {
    let bytes = std::fs::read(parts().join("timers/ne555/ne555.lib")).unwrap();
    let pack = import_spice(&bytes, &[], &request("ne555.lib", ImportTarget::Subckt(None))).unwrap();
    assert_eq!(
        pack.ports,
        ["gnd", "trig", "out", "reset", "cont", "thres", "disch", "vcc"]
    );
    assert_eq!(pack.names, Some(("ne555".into(), "ne555".into())));
    let d = temp("import");
    pack.write_to(&d).unwrap();
    assert!(d.join("ne555.lib").is_file());
    let r = check_pack(&d, Mode::Official);
    let e = errors(&r);
    assert!(
        e.iter()
            .all(|m| m.contains("variant") || m.contains("datasheet") || m.contains("[[test]]")),
        "only missing variant, datasheet, and smoke bench are left: {e:?}"
    );
    assert!(pack.part_toml.contains("[model_source]"));
    assert!(pack.part_toml.contains(&pack.sha256));
    assert!(pack.write_to(&d).is_err(), "does not overwrite");
}

#[test]
fn uppercase_subckt_names_are_stored_lower_case() {
    let src = b"* t\n.SUBCKT DIV TOP BOT\nR1 TOP BOT 1k\n.ENDS\n";
    let pack = import_spice(src, &[], &request("div.lib", ImportTarget::Subckt(None))).unwrap();
    assert_eq!(pack.names, Some(("DIV".into(), "div".into())));
    assert!(pack.part_toml.contains("subckt = \"div\""));
}

#[test]
fn import_refuses_encrypted_lib_sections_b_sources_and_missing_licence() {
    let enc = import_spice(b"* encrypted\n", &[], &request("x.lib", ImportTarget::Subckt(None))).unwrap_err();
    assert!(
        enc.contains("x.lib") && enc.contains("encrypted") && enc.contains("never decrypts"),
        "{enc}"
    );

    let lib = b"* vendor\n.lib typ\n.subckt a p n\nR1 p n 1k\n.ends\n.endl\n.lib min\n.endl\n";
    let e = import_spice(lib, &[], &request("v.lib", ImportTarget::Subckt(None))).unwrap_err();
    assert!(e.contains(".lib sections (typ, min)"), "{e}");
    let mut req = request("v.lib", ImportTarget::Subckt(None));
    req.lib_section = Some("typ".into());
    let ok = import_spice(lib, &[], &req).unwrap();
    assert_eq!(ok.ports, ["p", "n"]);

    let b = b"* b\n.subckt a p n\nB1 p n V=1\n.ends\n";
    let e = import_spice(b, &[], &request("b.lib", ImportTarget::Subckt(None))).unwrap_err();
    assert!(e.contains("line") && e.contains("B sources"), "{e}");

    let mut req = request("ne555.lib", ImportTarget::Subckt(None));
    req.license.license = String::new();
    let bytes = std::fs::read(parts().join("timers/ne555/ne555.lib")).unwrap();
    let e = import_spice(&bytes, &[], &req).unwrap_err();
    assert!(e.contains("license is required"), "{e}");
}

#[test]
fn non_redistributable_subcircuit_is_not_copied() {
    let bytes = std::fs::read(parts().join("timers/ne555/ne555.lib")).unwrap();
    let mut req = request("ne555.lib", ImportTarget::Subckt(None));
    req.license.redistributable = false;
    let pack = import_spice(&bytes, &[], &req).unwrap();
    assert!(pack.files.is_empty());
    assert!(pack.part_toml.contains("redistributable = false"));
}

#[test]
fn model_card_import_writes_si_numbers() {
    let src = b"* d\n.model 1N4148 D(IS=4n N=1.9 RS=0.5)\n";
    let pack = import_spice(src, &[], &request("d.lib", ImportTarget::Model("1N4148".into()))).unwrap();
    assert!(pack.part_toml.contains("kind = \"diode\""), "{}", pack.part_toml);
    assert!(
        pack.part_toml.contains("is = 4e-9") || pack.part_toml.contains("is = 0.000000004"),
        "{}",
        pack.part_toml
    );
}

#[test]
fn exported_decks_are_self_contained_and_never_use_1m_for_mega() {
    let r = export_deck(&parts().join("passives/resistor"), Some(DeckAnalysis::Op)).unwrap();
    assert!(r.deck.contains("R1 in out 1000.0"), "{}", r.deck);
    assert!(r.deck.trim_end().ends_with(".end"));
    let n = export_deck(&parts().join("timers/ne555"), None).unwrap();
    assert!(n.deck.contains(".subckt ne555"), "library inlined");
    assert!(n.deck.contains("X1 "), "{}", n.deck);
    assert!(n.compare.contains(&"v(out)".to_string()));
    let led = export_deck(&parts().join("leds/red-0603"), None).unwrap();
    assert!(!led.replacements.is_empty(), "LED replacement is logged");
    for d in [&r.deck, &n.deck, &led.deck] {
        assert!(!d.split_whitespace().any(|t| t == "1M"), "{d}");
    }
    let e = export_deck(&parts().join("mcu/esp32-c3"), None).unwrap_err();
    assert!(e.contains("espressif.esp32-c3") && e.contains("Rust model"), "{e}");
}

#[test]
fn numbers_parse_as_documented_or_fail_with_a_hint() {
    assert_eq!(parse_spice_number("1M").unwrap(), 1e-3);
    assert_eq!(parse_spice_number("1m").unwrap(), 1e-3);
    assert_eq!(parse_spice_number("1meg").unwrap(), 1e6);
    assert_eq!(parse_spice_number("1mil").unwrap(), 25.4e-6);
    assert!((parse_spice_number("10uF").unwrap() - 10e-6).abs() < 1e-18);
    assert_eq!(parse_spice_number("4.7k").unwrap(), 4700.0);
    for bad in ["1\u{3bc}", "1\u{b5}F", "1,0", "1,000", "abc", ""] {
        assert!(parse_spice_number(bad).is_err(), "{bad:?}");
    }
    assert!(parse_spice_number("1,0").unwrap_err().reason.contains("comma"));
    assert!(
        parse_spice_number("1\u{3bc}")
            .unwrap_err()
            .reason
            .contains("micro sign")
    );
    assert_eq!(parse_si_number("10000").unwrap(), 10000.0);
    let e = parse_si_number("10k").unwrap_err();
    assert!(e.reason.contains("10000.0"), "{e}");

    let w = suffix_warnings("R1 a b 1M\nR2 b 0 1meg\nC1 a 0 1mil\n");
    assert!(
        w.iter().any(|m| m.contains("1M parses as 0.001") && m.contains("1meg")),
        "{w:?}"
    );
    assert!(w.iter().any(|m| m.contains("1mil")), "{w:?}");
    assert!(!w.iter().any(|m| m.contains("1meg parses")), "{w:?}");
}

#[test]
fn suffix_parsing_never_silently_changes_magnitude() {
    // Deterministic pseudo-random tokens: each either parses to the
    // documented scale or is refused.
    let mut x = 0x2545_f491_4f6c_dd1du64;
    let alphabet = [
        "0", "1", "4", "7", ".", "k", "M", "m", "meg", "mil", "u", "n", ",", "\u{3bc}", "e", "-", "F",
    ];
    for _ in 0..3000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let len = (x % 6 + 1) as usize;
        let mut tok = String::new();
        let mut y = x;
        for _ in 0..len {
            y = y.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            tok.push_str(alphabet[(y >> 33) as usize % alphabet.len()]);
        }
        if let Ok(v) = parse_spice_number(&tok) {
            assert!(v.is_finite(), "{tok:?}");
            assert!(
                !tok.contains(',') && !tok.contains('\u{3bc}'),
                "{tok:?} should be refused"
            );
        }
        if let Ok(v) = parse_si_number(&tok) {
            assert_eq!(tok.trim().parse::<f64>().unwrap(), v, "{tok:?}");
        }
    }
}

#[test]
fn fmt_keeps_official_packs_byte_identical_and_is_idempotent() {
    for rel in ["timers/ne555", "passives/resistor", "regulators/ams1117"] {
        let src = std::fs::read_to_string(parts().join(rel).join("part.toml")).unwrap();
        let once = format_part(&src).unwrap();
        assert_eq!(once, src, "{rel}");
        assert_eq!(format_part(&once).unwrap(), once);
    }
    assert!(format_part("format = 1\r\n").unwrap_err().contains("invalid"));
}

#[test]
fn new_pack_templates_parse() {
    for t in [Template::Resistor, Template::Capacitor, Template::Led, Template::Ic] {
        let text = new_pack(&NewPack {
            id: "test.part".into(),
            name: None,
            category: None,
            template: t,
            license: "CC-BY-SA-4.0".into(),
        });
        let p = slabvolt_parts::parse_part(&text).unwrap_or_else(|e| panic!("{t:?}: {e}\n{text}"));
        assert!(p.check().is_empty(), "{t:?}: {:?}", p.check());
    }
}

#[test]
fn document_edits_keep_comments_and_round_trip() {
    let src = std::fs::read_to_string(parts().join("timers/ne555/part.toml")).unwrap();
    let mut doc = PackDocument::from_text(Path::new("."), src.clone());
    doc.set_str(&["part", "name"], "NE555 timer").unwrap();
    assert!(doc.text().contains("# NE555 precision timer."));
    assert_eq!(doc.get_str(&["part", "name"]).as_deref(), Some("NE555 timer"));
    doc.undo();
    assert_eq!(doc.text(), src);
    doc.set_rating("vcc", "{ min = 4.5, max = 16.0, unit = \"V\" }")
        .unwrap();
    assert!(doc.text().contains("# A box takes its pins"));
    let e = doc.set_rating("vcc", "{ min = ").unwrap_err();
    assert!(e.contains("[electrical] vcc"), "{e}");
}

#[test]
fn regulator_fixture_loads_the_output_instead_of_driving_it() {
    for rel in ["regulators/ams1117", "regulators/torex-xc6206"] {
        let d = export_deck(&parts().join(rel), None).unwrap();
        let cards: Vec<&str> = d.deck.lines().filter(|l| !l.starts_with('*')).collect();
        assert!(cards.contains(&"V1 vin 0 DC 5"), "{rel}: {cards:?}");
        assert!(cards.contains(&"RLOAD1 vout 0 1meg"), "{rel}: {cards:?}");
        assert!(
            !cards
                .iter()
                .any(|l| l.starts_with('V') && l.split_whitespace().nth(1) == Some("vout")),
            "{rel}: the output must not be held by a voltage source: {cards:?}"
        );
    }
}

#[test]
fn export_inlines_nested_includes_and_stops_include_cycles() {
    let d = temp("nested-include");
    copy_pack("timers/ne555", &d);
    let lib = std::fs::read_to_string(d.join("ne555.lib")).unwrap();
    std::fs::write(d.join("ne555.lib"), format!("{lib}\n.include models/extra.lib\n")).unwrap();
    std::fs::create_dir_all(d.join("models")).unwrap();
    std::fs::write(
        d.join("models/extra.lib"),
        "* extra\n.include deep.lib\nREXTRA 1 2 1k\n",
    )
    .unwrap();
    std::fs::write(d.join("models/deep.lib"), "* deep\nRDEEP 1 2 2k\n").unwrap();
    let deck = export_deck(&d, None).unwrap().deck;
    assert!(
        deck.contains("REXTRA 1 2 1k") && deck.contains("RDEEP 1 2 2k"),
        "{deck}"
    );

    std::fs::write(d.join("models/deep.lib"), "* deep\n.include extra.lib\n").unwrap();
    let e = export_deck(&d, None).unwrap_err();
    assert!(e.contains("nested too deeply"), "{e}");
}
