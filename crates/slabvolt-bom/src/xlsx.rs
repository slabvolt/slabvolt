// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Standards-compliant OOXML (`.xlsx`) bill-of-materials workbook writer.
//!
//! Emits a minimal, deterministic PKZIP archive containing ECMA-376
//! SpreadsheetML parts using `inlineStr` cells and pure-Rust raw deflate
//! (`flate2`), with no external dependencies beyond `flate2`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;

use flate2::Compression;
use flate2::write::DeflateEncoder;

use crate::Bom;

const SIG_LOCAL: u32 = 0x0403_4b50;
const SIG_CENTRAL: u32 = 0x0201_4b50;
const SIG_EOCD: u32 = 0x0605_4b50;
const METHOD_STORED: u16 = 0;
const METHOD_DEFLATED: u16 = 8;
const FIXED_DOS_TIME: u16 = 0;
const FIXED_DOS_DATE: u16 = ((2026 - 1980) << 9) | (1 << 5) | 1;
const FLAG_UTF8: u16 = 0x0800;

/// Encode `bom` as a deterministic, standards-compliant `.xlsx` workbook.
#[must_use]
pub fn encode_xlsx(bom: &Bom) -> Vec<u8> {
    let mut entries: BTreeMap<&'static str, Vec<u8>> = BTreeMap::new();
    entries.insert("[Content_Types].xml", CONTENT_TYPES_XML.as_bytes().to_vec());
    entries.insert("_rels/.rels", ROOT_RELS_XML.as_bytes().to_vec());
    entries.insert("xl/workbook.xml", WORKBOOK_XML.as_bytes().to_vec());
    entries.insert("xl/_rels/workbook.xml.rels", WORKBOOK_RELS_XML.as_bytes().to_vec());
    entries.insert("xl/styles.xml", STYLES_XML.as_bytes().to_vec());
    entries.insert("xl/worksheets/sheet1.xml", build_sheet_xml(bom).into_bytes());
    write_zip(&entries)
}

const CONTENT_TYPES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
</Types>
"#;

const ROOT_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>
"#;

const WORKBOOK_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="BOM" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>
"#;

const WORKBOOK_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>
"#;

// Style indices:
// 0: default text
// 1: bold header with subtle fill and bottom border
// 2: integer quantity (0)
// 3: currency ZAR (#,##0.00)
// 4: totals label (bold + top border)
// 5: totals integer (bold + top border + 0)
// 6: totals currency (bold + top border + #,##0.00)
const STYLES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <fonts count="2">
    <font><sz val="10"/><name val="Consolas"/></font>
    <font><b/><sz val="10"/><name val="Consolas"/></font>
  </fonts>
  <fills count="3">
    <fill><patternFill patternType="none"/></fill>
    <fill><patternFill patternType="gray125"/></fill>
    <fill><patternFill patternType="solid"><fgColor rgb="FFEAEAEF"/><bgColor indexed="64"/></patternFill></fill>
  </fills>
  <borders count="3">
    <border><left/><right/><top/><bottom/><diagonal/></border>
    <border><left/><right/><top/><bottom style="thin"><color rgb="FF4E4E54"/></bottom><diagonal/></border>
    <border><left/><right/><top style="thin"><color rgb="FF4E4E54"/></top><bottom style="double"><color rgb="FF4E4E54"/></bottom><diagonal/></border>
  </borders>
  <cellStyleXfs count="1">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>
  </cellStyleXfs>
  <cellXfs count="7">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="0" fontId="1" fillId="2" borderId="1" xfId="0" applyFont="1" applyFill="1" applyBorder="1"/>
    <xf numFmtId="1" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
    <xf numFmtId="4" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
    <xf numFmtId="0" fontId="1" fillId="0" borderId="2" xfId="0" applyFont="1" applyBorder="1"/>
    <xf numFmtId="1" fontId="1" fillId="0" borderId="2" xfId="0" applyFont="1" applyBorder="1" applyNumberFormat="1"/>
    <xf numFmtId="4" fontId="1" fillId="0" borderId="2" xfId="0" applyFont="1" applyBorder="1" applyNumberFormat="1"/>
  </cellXfs>
</styleSheet>
"#;

const HEADERS: [&str; 12] = [
    "Designators",
    "Part ID",
    "Value",
    "Footprint",
    "Manufacturer",
    "MPN",
    "LCSC",
    "Supplier",
    "SKU",
    "Qty",
    "Unit Cost (ZAR)",
    "Line Cost (ZAR)",
];

const COL_WIDTHS: [f64; 12] = [18.0, 26.0, 18.0, 28.0, 18.0, 24.0, 12.0, 14.0, 18.0, 8.0, 16.0, 16.0];
const COL_LETTERS: [char; 12] = ['A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L'];

fn build_sheet_xml(bom: &Bom) -> String {
    let mut xml = String::with_capacity(4096);
    xml.push_str(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews>
  <cols>
"#,
    );
    for (idx, w) in COL_WIDTHS.iter().enumerate() {
        let col = idx + 1;
        let _ = writeln!(
            xml,
            r#"    <col min="{col}" max="{col}" width="{w:.1}" customWidth="1"/>"#
        );
    }
    xml.push_str(
        "  </cols>
  <sheetData>
",
    );

    // Row 1: header
    xml.push_str(r#"    <row r="1">"#);
    for (idx, label) in HEADERS.iter().enumerate() {
        write_inline_str(&mut xml, COL_LETTERS[idx], 1, 1, label);
    }
    xml.push_str(
        "</row>
",
    );

    let mut total_qty: u64 = 0;
    for (i, line) in bom.lines.iter().enumerate() {
        let row = i + 2;
        total_qty += u64::from(line.quantity);
        let _ = write!(xml, r#"    <row r="{row}">"#);
        write_inline_str(&mut xml, 'A', row, 0, &line.references.join(", "));
        write_inline_str(&mut xml, 'B', row, 0, &line.part_id);
        write_inline_str(&mut xml, 'C', row, 0, &line.value);
        write_inline_str(&mut xml, 'D', row, 0, line.footprint.as_deref().unwrap_or(""));
        write_inline_str(&mut xml, 'E', row, 0, &line.manufacturer);
        write_inline_str(&mut xml, 'F', row, 0, &line.mpn);
        write_inline_str(&mut xml, 'G', row, 0, line.lcsc.as_deref().unwrap_or(""));
        write_inline_str(&mut xml, 'H', row, 0, line.supplier.as_deref().unwrap_or(""));
        write_inline_str(&mut xml, 'I', row, 0, line.sku.as_deref().unwrap_or(""));
        let _ = write!(xml, r#"<c r="J{row}" s="2"><v>{}</v></c>"#, line.quantity);
        if let Some(cents) = line.unit_price_zar_cents {
            let unit = cents as f64 / 100.0;
            let total = (cents * u64::from(line.quantity)) as f64 / 100.0;
            let _ = write!(xml, r#"<c r="K{row}" s="3"><v>{unit:.2}</v></c>"#);
            let _ = write!(xml, r#"<c r="L{row}" s="3"><f>J{row}*K{row}</f><v>{total:.2}</v></c>"#);
        }
        xml.push_str(
            "</row>
",
        );
    }

    // Totals row
    let totals_row = bom.lines.len() + 2;
    let last_data = bom.lines.len() + 1;
    let _ = write!(xml, r#"    <row r="{totals_row}">"#);
    write_inline_str(&mut xml, 'A', totals_row, 4, "Total");
    for col in ['B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'K'] {
        let _ = write!(xml, r#"<c r="{col}{totals_row}" s="4"/>"#);
    }
    if bom.lines.is_empty() {
        let _ = write!(xml, r#"<c r="J{totals_row}" s="5"><v>0</v></c>"#);
        let _ = write!(xml, r#"<c r="L{totals_row}" s="6"><v>0.00</v></c>"#);
    } else {
        let total_zar = bom.total_zar_cents() as f64 / 100.0;
        let _ = write!(
            xml,
            r#"<c r="J{totals_row}" s="5"><f>SUM(J2:J{last_data})</f><v>{total_qty}</v></c>"#
        );
        let _ = write!(
            xml,
            r#"<c r="L{totals_row}" s="6"><f>SUM(L2:L{last_data})</f><v>{total_zar:.2}</v></c>"#
        );
    }
    xml.push_str(
        "</row>
",
    );

    xml.push_str(
        "  </sheetData>
</worksheet>
",
    );
    xml
}

fn write_inline_str(xml: &mut String, col: char, row: usize, style: u8, text: &str) {
    let _ = write!(xml, r#"<c r="{col}{row}" s="{style}" t="inlineStr"><is><t>"#);
    escape_xml(xml, text);
    xml.push_str("</t></is></c>");
}

fn escape_xml(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Strip illegal XML 1.0 control characters except tab, LF, CR.
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
}

fn write_zip(entries: &BTreeMap<&'static str, Vec<u8>>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let count = u16::try_from(entries.len()).expect("xlsx entry count fits u16");

    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let name_len = u16::try_from(name_bytes.len()).expect("xlsx path fits u16");
        let raw_len = u32::try_from(data.len()).expect("xlsx entry fits u32");
        let crc = ieee_crc32(data);

        let deflated = {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            if enc.write_all(data).is_ok() {
                enc.finish().ok()
            } else {
                None
            }
        };
        let (method, payload): (u16, &[u8]) = match &deflated {
            Some(buf) if buf.len() < data.len() => (METHOD_DEFLATED, buf.as_slice()),
            _ => (METHOD_STORED, data.as_slice()),
        };
        let comp_len = u32::try_from(payload.len()).expect("xlsx compressed entry fits u32");
        let local_offset = u32::try_from(out.len()).expect("xlsx offset fits u32");

        // Local file header
        out.extend_from_slice(&SIG_LOCAL.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&FLAG_UTF8.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&FIXED_DOS_TIME.to_le_bytes());
        out.extend_from_slice(&FIXED_DOS_DATE.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp_len.to_le_bytes());
        out.extend_from_slice(&raw_len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(payload);

        // Central directory header
        central.extend_from_slice(&SIG_CENTRAL.to_le_bytes());
        central.extend_from_slice(&((3u16 << 8) | 20u16).to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&FLAG_UTF8.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&FIXED_DOS_TIME.to_le_bytes());
        central.extend_from_slice(&FIXED_DOS_DATE.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&comp_len.to_le_bytes());
        central.extend_from_slice(&raw_len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&(0o100_644u32 << 16).to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = u32::try_from(out.len()).expect("xlsx cd offset fits u32");
    let cd_size = u32::try_from(central.len()).expect("xlsx cd size fits u32");
    out.extend_from_slice(&central);

    // End of central directory record
    out.extend_from_slice(&SIG_EOCD.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn ieee_crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}
