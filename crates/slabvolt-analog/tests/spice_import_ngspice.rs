// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! End-to-end SPICE import (.model, .subckt, .lib) compared against
//! external `ngspice` (invoked as a separate process, never linked).

use std::process::Command;

use slabvolt_analog::{Options, analysis, netlist};
use slabvolt_netlist::import::{ComparisonFixture, build_ngspice_comparison_deck, extract_lib_section, inspect_spice};
use slabvolt_netlist::spice;

fn run_ngspice_op(deck: &str, signal: &str) -> Option<f64> {
    let dir = std::env::temp_dir().join(format!(
        "slabvolt_ng_import_{}_{}",
        std::process::id(),
        signal.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
    ));
    let _ = std::fs::create_dir_all(&dir);
    let cir_path = dir.join("bench.cir");
    let out_path = dir.join("out.txt");
    let body = deck.trim_end().trim_end_matches(".end").trim_end();
    let ng_deck = format!(
        "{body}\n.control\nset wr_singlescale\nset wr_vecnames\nop\nwrdata {} {signal}\nquit\n.endc\n.end\n",
        out_path.display()
    );
    std::fs::write(&cir_path, ng_deck).unwrap();
    let status = Command::new("ngspice")
        .args(["-b", cir_path.to_str().unwrap()])
        .output()
        .ok()?;
    if !status.status.success() {
        panic!("ngspice failed: {}", String::from_utf8_lossy(&status.stderr));
    }
    let data = std::fs::read_to_string(&out_path).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    for line in data.lines().rev() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 2
            && let Ok(v) = cols[1].parse::<f64>()
        {
            return Some(v);
        }
    }
    panic!("no value in ngspice output:\n{data}");
}

fn compare_import_op(title: &str, lib_body: &str, fixture_cards: &str, signal: &str) {
    let deck_text = build_ngspice_comparison_deck(
        title,
        lib_body,
        &ComparisonFixture {
            fixture_cards: fixture_cards.to_owned(),
            analysis: ".op".into(),
            compare_signals: vec![signal.to_owned()],
        },
    );
    let deck = spice::parse_str(&deck_text).expect("parse deck");
    let mut built = netlist::build(&deck).expect("build circuit");
    let op = analysis::operating_point(&mut built.circuit, &Options::default()).expect("op");
    let mine = op.get(signal).unwrap_or_else(|| panic!("no {signal}"));
    if let Some(ng) = run_ngspice_op(&deck_text, signal) {
        let err_pct = 100.0 * (mine - ng).abs() / ng.abs().max(1e-9);
        assert!(
            err_pct < 1.0,
            "{title}: {signal} slabvolt={mine:.6} vs ngspice={ng:.6} ({err_pct:.3}%)"
        );
    }
}

#[test]
fn imported_model_subckt_and_lib_match_ngspice() {
    // 1) Imported .model (diode forward drop)
    let mod_bytes = b"* Public switching diode\n.model d_imp d(is=4e-9 n=1.9 rs=0.5)\n";
    let info_m = inspect_spice(mod_bytes, "d_imp.mod", None).unwrap();
    assert_eq!(info_m.models.len(), 1);
    compare_import_op(
        "imported .model diode",
        std::str::from_utf8(mod_bytes).unwrap(),
        "V1 in 0 5\nR1 in a 470\nD1 a 0 d_imp",
        "v(a)",
    );

    // 2) Imported .subckt (buffered RC attenuator)
    let sub_bytes = b"* Public attenuator\n.subckt imp_atten in out gnd params: r1=2k r2=1k\nR1 in out {r1}\nR2 out gnd {r2}\n.ends\n";
    let info_s = inspect_spice(sub_bytes, "imp_atten.sub", None).unwrap();
    assert_eq!(info_s.subckts.len(), 1);
    compare_import_op(
        "imported .subckt atten",
        std::str::from_utf8(sub_bytes).unwrap(),
        "V1 in 0 6\nX1 in out 0 imp_atten\nRload out 0 1M",
        "v(out)",
    );

    // 3) Imported .lib section
    let lib_bytes = b"* Multi-corner library\n.lib typ\n.subckt imp_div in out gnd\nR1 in out 10k\nR2 out gnd 10k\n.ends\n.endl typ\n.lib corner\n.subckt imp_div in out gnd\nR1 in out 30k\nR2 out gnd 10k\n.ends\n.endl corner\n";
    let info_l = inspect_spice(lib_bytes, "imp_div.lib", Some("corner")).unwrap();
    assert_eq!(info_l.lib_sections, ["typ", "corner"]);
    let sec_body = extract_lib_section(std::str::from_utf8(lib_bytes).unwrap(), "corner").unwrap();
    compare_import_op(
        "imported .lib corner",
        &sec_body,
        "V1 in 0 8\nX1 in out 0 imp_div",
        "v(out)",
    );
}
