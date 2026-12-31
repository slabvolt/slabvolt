// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! The shipped parts library through the pure BOM API: a placement's value
//! picks the variant (circuit files go through `slabvolt_circuit::bom`).

use slabvolt_bom::{Bom, BomError, BomPlacement, load_parts_map};

fn parts() -> std::collections::BTreeMap<String, slabvolt_parts::PartFile> {
    load_parts_map(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts")).expect("parts")
}

#[test]
fn resistor_values_pick_their_variants() {
    let r = |refdes: &str, ohms| BomPlacement::new(refdes, "generic.resistor").with_param("resistance", ohms);
    let bom = Bom::from_placements(&parts(), &[r("R1", 10e3), r("R2", 330.0)]).unwrap();
    let mpns: Vec<&str> = bom.lines.iter().map(|l| l.mpn.as_str()).collect();
    assert_eq!(mpns, ["RC0603FR-0710KL", "RC0603FR-07330RL"]);
    let one_k = Bom::from_placements(&parts(), &[r("R5", 1e3)]).unwrap();
    assert_eq!(one_k.lines[0].mpn, "RC0603FR-071KL");
    let four_k7 = Bom::from_placements(&parts(), &[r("R6", 4.7e3)]).unwrap();
    assert_eq!(four_k7.lines[0].mpn, "RC0603FR-074K7L");
    assert!(matches!(
        Bom::from_placements(&parts(), &[r("R7", 47.5e3)]),
        Err(BomError::NoMatchingVariant { refdes, .. }) if refdes == "R7"
    ));
}

#[test]
fn the_pot_and_capacitors_match_their_stated_values() {
    let bom = Bom::from_placements(
        &parts(),
        &[
            BomPlacement::new("RV1", "bourns.ptv09a-b103").with_param("position", 0.5),
            BomPlacement::new("C1", "generic.capacitor-mlcc").with_param("capacitance", 1e-7),
            BomPlacement::new("C2", "generic.capacitor-tantalum").with_param("capacitance", 2.2e-5),
        ],
    )
    .unwrap();
    let mpns: Vec<&str> = bom.lines.iter().map(|l| l.mpn.as_str()).collect();
    assert_eq!(mpns, ["PTV09A-4020F-B103", "CL10B104KA8NNNC", "TAJB226K016RNJ"]);
}
