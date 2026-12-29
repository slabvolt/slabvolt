// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Integration tests for XLSX and interactive offline HTML BOM exports (#139).

use std::collections::BTreeMap;
use std::io::Read;

use flate2::read::DeflateDecoder;
use slabvolt_bom::{Bom, BomPlacement, HtmlPin, HtmlSchematic, HtmlSymbol, HtmlWire, load_parts_map};

fn parts() -> BTreeMap<String, slabvolt_parts::PartFile> {
    load_parts_map(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts")).expect("parts")
}

fn sample_bom() -> Bom {
    let placements = [
        BomPlacement::new("R1", "generic.resistor").with_param("resistance", 10e3),
        BomPlacement::new("R2", "generic.resistor").with_param("resistance", 10e3),
        BomPlacement::new("R3", "generic.resistor").with_param("resistance", 330.0),
        BomPlacement::new("C1", "generic.capacitor-mlcc").with_param("capacitance", 1e-7),
    ];
    Bom::from_placements(&parts(), &placements)
        .expect("sample bom")
        .with_title("Sample & <Test> \"Board\"")
}

/// Minimal PKZIP reader for test verification: extracts all entries by filename.
fn unzip_entries(bytes: &[u8]) -> BTreeMap<String, String> {
    assert!(bytes.len() >= 22, "ZIP too short");
    assert_eq!(&bytes[0..4], b"PK\x03\x04", "missing local file header");
    // Locate EOCD
    let eocd_pos = (0..=bytes.len() - 22)
        .rev()
        .find(|&i| &bytes[i..i + 4] == b"PK\x05\x06")
        .expect("missing EOCD");
    let cd_count = u16::from_le_bytes([bytes[eocd_pos + 10], bytes[eocd_pos + 11]]) as usize;
    let cd_offset = u32::from_le_bytes([
        bytes[eocd_pos + 16],
        bytes[eocd_pos + 17],
        bytes[eocd_pos + 18],
        bytes[eocd_pos + 19],
    ]) as usize;

    let mut entries = BTreeMap::new();
    let mut pos = cd_offset;
    for _ in 0..cd_count {
        assert_eq!(&bytes[pos..pos + 4], b"PK\x01\x02", "missing central directory header");
        let method = u16::from_le_bytes([bytes[pos + 10], bytes[pos + 11]]);
        let comp_len =
            u32::from_le_bytes([bytes[pos + 20], bytes[pos + 21], bytes[pos + 22], bytes[pos + 23]]) as usize;
        let name_len = u16::from_le_bytes([bytes[pos + 28], bytes[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[pos + 30], bytes[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[pos + 32], bytes[pos + 33]]) as usize;
        let local_offset =
            u32::from_le_bytes([bytes[pos + 42], bytes[pos + 43], bytes[pos + 44], bytes[pos + 45]]) as usize;
        let name = String::from_utf8(bytes[pos + 46..pos + 46 + name_len].to_vec()).unwrap();
        pos += 46 + name_len + extra_len + comment_len;

        assert_eq!(&bytes[local_offset..local_offset + 4], b"PK\x03\x04");
        let l_name_len = u16::from_le_bytes([bytes[local_offset + 26], bytes[local_offset + 27]]) as usize;
        let l_extra_len = u16::from_le_bytes([bytes[local_offset + 28], bytes[local_offset + 29]]) as usize;
        let data_start = local_offset + 30 + l_name_len + l_extra_len;
        let compressed = &bytes[data_start..data_start + comp_len];
        let raw = match method {
            0 => compressed.to_vec(),
            8 => {
                let mut dec = DeflateDecoder::new(compressed);
                let mut out = Vec::new();
                dec.read_to_end(&mut out).expect("valid deflate stream");
                out
            }
            m => panic!("unexpected zip method {m}"),
        };
        entries.insert(name, String::from_utf8(raw).expect("valid utf8 xml"));
    }
    entries
}

#[test]
fn xlsx_export_is_valid_ooxml_with_headers_rows_and_totals() {
    let bom = sample_bom();
    let bytes = bom.to_xlsx();
    assert_eq!(bytes, bom.to_xlsx(), "xlsx output must be deterministic");

    let entries = unzip_entries(&bytes);
    for required in [
        "[Content_Types].xml",
        "_rels/.rels",
        "xl/workbook.xml",
        "xl/_rels/workbook.xml.rels",
        "xl/styles.xml",
        "xl/worksheets/sheet1.xml",
    ] {
        assert!(entries.contains_key(required), "missing OOXML part {required}");
    }

    let sheet = &entries["xl/worksheets/sheet1.xml"];
    for header in [
        "Designators",
        "Part ID",
        "Value",
        "Footprint",
        "Manufacturer",
        "MPN",
        "LCSC",
        "Qty",
        "Unit Cost (ZAR)",
        "Line Cost (ZAR)",
    ] {
        assert!(sheet.contains(header), "missing column header {header}");
    }
    assert!(sheet.contains("R1, R2"), "merged refs missing: {sheet}");
    assert!(sheet.contains("RC0603FR-0710KL"), "10k MPN missing");
    assert!(sheet.contains("CL10B104KA8NNNC"), "100nF MPN missing");
    assert!(sheet.contains("SUM("), "totals formula missing");
}

#[test]
fn html_export_is_offline_branded_interactive_and_escapes_script_breakout() {
    let bom = sample_bom().with_title("Demo </script><img onerror=alert(1)>");
    let schematic = HtmlSchematic {
        width: 200.0,
        height: 120.0,
        symbols: vec![HtmlSymbol {
            refdes: "R1".into(),
            label: "10k".into(),
            x: 20.0,
            y: 20.0,
            w: 24.0,
            h: 48.0,
            pins: vec![
                HtmlPin {
                    name: "1".into(),
                    x: 32.0,
                    y: 20.0,
                },
                HtmlPin {
                    name: "2".into(),
                    x: 32.0,
                    y: 68.0,
                },
            ],
        }],
        wires: vec![HtmlWire {
            net: "vcc".into(),
            points: vec![[32.0, 20.0], [100.0, 20.0]],
        }],
    };
    let html = bom.to_html_with_schematic(Some(&schematic));

    assert!(html.starts_with("<!DOCTYPE html>"));
    // Strictly offline: zero external URLs or CDN references.
    assert!(!html.contains("http://"), "must not contain http:// URLs");
    assert!(!html.contains("https://"), "must not contain https:// URLs");
    assert!(!html.contains("<script src="), "must not load external scripts");
    assert!(!html.contains("<link "), "must not load external stylesheets");

    // Slabvolt brand tokens.
    for token in [
        "#060608",
        "#4e4e54",
        "#26262a",
        "#ff5a14",
        "@media print",
        "localStorage",
    ] {
        assert!(html.contains(token), "missing brand/feature token {token}");
    }
    assert!(!html.contains("linear-gradient"), "no gradients in Slabvolt brand");
    assert!(!html.contains("box-shadow"), "no shadows in Slabvolt brand");

    // Interactive schematic SVG & part data present.
    assert!(html.contains("<svg"), "inline SVG schematic missing");
    assert!(html.contains("data-ref=\"R1\""), "interactive ref marker missing");
    assert!(html.contains("RC0603FR-0710KL"), "part MPN missing");

    // Safe escaping against script tag breakout.
    assert!(!html.contains("</script><img"), "unescaped </script> breakout!");
}
