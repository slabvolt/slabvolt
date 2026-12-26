// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Public, unencrypted SPICE `.model`, `.subckt` and `.lib` inspection,
//! encrypted-model refusal, SHA-256 hashing and ngspice comparison deck
//! generation.
//!
//! Design: `docs/design/part-creator/spice-import.md`.

use std::collections::BTreeMap;
use std::fmt;

use crate::expr;
use crate::spice::{self, ParseError};

/// Errors produced when inspecting or importing a SPICE file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    /// The file looks encrypted, binary, or wrapped in a commercial container.
    Encrypted {
        /// Source file name or path.
        source: String,
        /// Which detector rule matched.
        rule: &'static str,
    },
    /// The file is not valid UTF-8 text.
    InvalidEncoding {
        /// Source file name or path.
        source: String,
        /// Reason the encoding was rejected.
        reason: String,
    },
    /// A requested `.lib` section was not found, or a multi-section `.lib`
    /// file was inspected without naming a section.
    LibSection {
        /// Source file name or path.
        source: String,
        /// Detail message.
        message: String,
    },
    /// The SPICE parser rejected the file (unsupported element, syntax, etc.).
    Parse {
        /// Source file name or path.
        source: String,
        /// Underlying parser error (carries line number).
        error: ParseError,
    },
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Encrypted { source, rule } => write!(
                f,
                "{source}: refused encrypted or binary SPICE model ({rule}); use a public unencrypted model or record a URL, checksum and licence for a user-side fetch"
            ),
            Self::InvalidEncoding { source, reason } => {
                write!(f, "{source}: invalid text encoding: {reason}")
            }
            Self::LibSection { source, message } => write!(f, "{source}: {message}"),
            Self::Parse { source, error } => write!(f, "{source}: {error}"),
        }
    }
}

impl std::error::Error for ImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Parse { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// A `.model` card discovered in an imported SPICE file.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedModel {
    /// Stored lower-case model name.
    pub name: String,
    /// Stored lower-case device kind (`d`, `npn`, `pnp`, `nmos`, `pmos`, ...).
    pub kind: String,
    /// Parsed model parameters.
    pub params: BTreeMap<String, f64>,
}

/// A `.subckt` definition discovered in an imported SPICE file.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedSubckt {
    /// Stored lower-case subcircuit name (used by `[analog].subckt`).
    pub name: String,
    /// Original spelling from the `.subckt` header.
    pub original_name: String,
    /// Port names in declaration order (lower-case).
    pub ports: Vec<String>,
    /// Default `params:` values on the `.subckt` header.
    pub params: BTreeMap<String, f64>,
}

/// Result of inspecting a public, unencrypted SPICE file.
#[derive(Debug, Clone, PartialEq)]
pub struct InspectedSpice {
    /// Lower-case hex SHA-256 of the exact input bytes.
    pub sha256: String,
    /// `.lib <section>` names found in the file, in declaration order.
    pub lib_sections: Vec<String>,
    /// `.model` cards parsed from the file (or chosen `.lib` section).
    pub models: Vec<ImportedModel>,
    /// `.subckt` definitions parsed from the file (or chosen `.lib` section).
    pub subckts: Vec<ImportedSubckt>,
    /// Parser warnings (unsupported optional analyses, etc.).
    pub warnings: Vec<String>,
}

/// Test fixture used to build a self-contained ngspice-runnable comparison deck.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComparisonFixture {
    /// SPICE stimulus and instance cards (without `.end`).
    pub fixture_cards: String,
    /// Analysis directive(s), for example `.op` or `.dc VIN 0 5 0.1`.
    pub analysis: String,
    /// Signal names to compare, e.g. `v(out)`.
    pub compare_signals: Vec<String>,
}

/// Known commercial SPICE encryption wrapper markers (lower-case).
const ENCRYPTION_MARKERS: &[(&str, &str)] = &[
    (".protect", "HSPICE/ngspice .protect encryption wrapper"),
    (".prot", "HSPICE .prot encryption wrapper"),
    ("$cdnencstart", "Cadence/PSpice $CDNENCSTART encrypted block"),
    ("begin_encrypted", "BEGIN_ENCRYPTED block marker"),
    ("ltspice_encrypted", "LTspice encrypted model marker"),
    ("pspice_encrypted", "PSpice encrypted model marker"),
    ("*encrypted", "encrypted header marker"),
];

/// Compute the lower-case hexadecimal SHA-256 digest of `bytes` (FIPS 180-4).
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
        0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
        0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
        0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];

    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(bytes.len() + 72);
    msg.extend_from_slice(bytes);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in msg.as_chunks::<64>().0 {
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use fmt::Write as _;
        let _ = write!(out, "{word:08x}");
    }
    out
}

/// Refuse encrypted, binary, or UTF-16 SPICE payloads before parsing.
///
/// # Errors
/// Returns [`ImportError::Encrypted`] naming `source` and the matched rule.
pub fn check_not_encrypted(bytes: &[u8], source: &str) -> Result<(), ImportError> {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return Err(ImportError::Encrypted {
            source: source.to_owned(),
            rule: "UTF-16 BOM / non-UTF-8 binary payload",
        });
    }
    if bytes.contains(&0) {
        return Err(ImportError::Encrypted {
            source: source.to_owned(),
            rule: "contains NUL bytes (binary payload)",
        });
    }
    let non_text = bytes
        .iter()
        .filter(|&&b| b < 0x20 && !matches!(b, b'\n' | b'\r' | b'\t' | 0x0C))
        .count();
    if !bytes.is_empty() && non_text * 20 > bytes.len() {
        return Err(ImportError::Encrypted {
            source: source.to_owned(),
            rule: "high fraction of non-text bytes",
        });
    }

    let head_len = bytes.len().min(8192);
    let head = String::from_utf8_lossy(&bytes[..head_len]).to_ascii_lowercase();
    if head.contains("encrypted") {
        return Err(ImportError::Encrypted {
            source: source.to_owned(),
            rule: "header contains 'encrypted'",
        });
    }
    for (marker, rule) in ENCRYPTION_MARKERS {
        if head.lines().any(|l| {
            let t = l.trim();
            t == *marker || t.starts_with(marker)
        }) {
            return Err(ImportError::Encrypted {
                source: source.to_owned(),
                rule,
            });
        }
    }

    if let Ok(text) = std::str::from_utf8(bytes) {
        let mut has_spice_def = false;
        let mut cipher_run = 0usize;
        for line in text.lines() {
            let t = line.trim();
            let low = t.to_ascii_lowercase();
            if low.starts_with(".model") || low.starts_with(".subckt") {
                has_spice_def = true;
            }
            if t.is_empty() || t.starts_with('*') {
                continue;
            }
            let is_single_token = !t.contains(char::is_whitespace);
            let is_b64_like = t.len() >= 40
                && is_single_token
                && t.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_'));
            if is_b64_like {
                cipher_run += 1;
                if cipher_run >= 16 && !has_spice_def {
                    return Err(ImportError::Encrypted {
                        source: source.to_owned(),
                        rule: "long run of high-entropy ciphertext without SPICE definitions",
                    });
                }
            } else {
                cipher_run = 0;
            }
        }
    }

    Ok(())
}

/// List all `.lib <section>` blocks defined inside a library text.
#[must_use]
pub fn list_lib_sections(text: &str) -> Vec<String> {
    let mut sections = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        let parts: Vec<&str> = t.split_whitespace().collect();
        if parts.len() == 2 && parts[0].eq_ignore_ascii_case(".lib") {
            let sec = parts[1].trim_matches(|c| c == '"' || c == '\'').to_ascii_lowercase();
            if !sections.contains(&sec) {
                sections.push(sec);
            }
        }
    }
    sections
}

/// Extract the body of `.lib <section> ... .endl` from a SPICE library file.
///
/// # Errors
/// Returns an error message when the requested section is not present.
pub fn extract_lib_section(text: &str, section: &str) -> Result<String, String> {
    let want = section.trim().to_ascii_lowercase();
    let mut inside = false;
    let mut found = false;
    let mut out = String::new();
    for line in text.lines() {
        let t = line.trim();
        let parts: Vec<&str> = t.split_whitespace().collect();
        if let Some(head) = parts.first() {
            if head.eq_ignore_ascii_case(".lib") && parts.len() == 2 {
                let sec = parts[1].trim_matches(|c| c == '"' || c == '\'').to_ascii_lowercase();
                if sec == want {
                    inside = true;
                    found = true;
                }
                continue;
            }
            if head.eq_ignore_ascii_case(".endl") {
                if inside {
                    inside = false;
                }
                continue;
            }
        }
        if inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    if !found {
        let avail = list_lib_sections(text);
        return Err(format!(
            "section '{section}' not found (available: {})",
            if avail.is_empty() {
                "none".to_owned()
            } else {
                avail.join(", ")
            }
        ));
    }
    Ok(out)
}

/// Inspect a public, unencrypted SPICE `.model`, `.subckt`, or `.lib` file.
///
/// Runs the encrypted-model detector first, validates UTF-8, extracts the
/// requested `.lib` section if applicable, and parses every definition with
/// Slabvolt's own SPICE parser.
///
/// # Errors
/// Returns [`ImportError`] if the file is encrypted, invalid UTF-8, missing
/// the requested `.lib` section, or rejected by the SPICE parser.
pub fn inspect_spice(bytes: &[u8], source: &str, lib_section: Option<&str>) -> Result<InspectedSpice, ImportError> {
    check_not_encrypted(bytes, source)?;
    let sha256 = sha256_hex(bytes);
    let raw_text = std::str::from_utf8(bytes).map_err(|e| ImportError::InvalidEncoding {
        source: source.to_owned(),
        reason: e.to_string(),
    })?;
    let text = raw_text.strip_prefix('\u{feff}').unwrap_or(raw_text);

    let lib_sections = list_lib_sections(text);
    let active_text = if let Some(sec) = lib_section {
        extract_lib_section(text, sec).map_err(|message| ImportError::LibSection {
            source: source.to_owned(),
            message,
        })?
    } else if !lib_sections.is_empty() {
        return Err(ImportError::LibSection {
            source: source.to_owned(),
            message: format!(
                "file defines .lib sections ({}); pass a section name to import",
                lib_sections.join(", ")
            ),
        });
    } else {
        text.to_owned()
    };

    let subckts = collect_subckts(&active_text);

    let mut probe = String::from("* slabvolt spice import check\n");
    probe.push_str(&active_text);
    if !probe.ends_with('\n') {
        probe.push('\n');
    }
    for (idx, sc) in subckts.iter().enumerate() {
        use fmt::Write as _;
        let _ = write!(probe, "X_import_{idx}");
        for p_idx in 0..sc.ports.len() {
            let _ = write!(probe, " n_{idx}_{p_idx}");
        }
        let _ = writeln!(probe, " {}", sc.name);
    }
    probe.push_str(".op\n.end\n");

    let deck = spice::parse_str(&probe).map_err(|mut error| {
        if error.line > 1 {
            error.line -= 1;
        }
        ImportError::Parse {
            source: source.to_owned(),
            error,
        }
    })?;

    let mut models = Vec::new();
    for (name, m) in &deck.models {
        models.push(ImportedModel {
            name: name.clone(),
            kind: m.kind.clone(),
            params: m.params.clone(),
        });
    }

    Ok(InspectedSpice {
        sha256,
        lib_sections,
        models,
        subckts,
        warnings: deck.warnings,
    })
}

fn collect_subckts(text: &str) -> Vec<ImportedSubckt> {
    let mut logical = Vec::new();
    for raw in text.lines() {
        let stripped = raw.split(';').next().unwrap_or(raw).trim();
        if stripped.is_empty() || stripped.starts_with('*') {
            continue;
        }
        if let Some(rest) = stripped.strip_prefix('+') {
            if let Some(last) = logical.last_mut() {
                let s: &mut String = last;
                s.push(' ');
                s.push_str(rest.trim());
            }
        } else {
            logical.push(stripped.to_owned());
        }
    }

    let mut out = Vec::new();
    for line in logical {
        let toks: Vec<&str> = line.split_whitespace().collect();
        if toks.len() < 2 || !toks[0].eq_ignore_ascii_case(".subckt") {
            continue;
        }
        let original_name = toks[1].to_owned();
        let name = original_name.to_ascii_lowercase();
        let mut ports = Vec::new();
        let mut params = BTreeMap::new();
        let mut in_params = false;
        for &tok in &toks[2..] {
            if tok.eq_ignore_ascii_case("params:") {
                in_params = true;
                continue;
            }
            if let Some((k, v)) = tok.split_once('=') {
                in_params = true;
                if let Ok(val) = expr::eval(v, &params) {
                    params.insert(k.to_ascii_lowercase(), val);
                }
            } else if !in_params {
                ports.push(tok.to_ascii_lowercase());
            }
        }
        out.push(ImportedSubckt {
            name,
            original_name,
            ports,
            params,
        });
    }
    out
}

/// Build a self-contained ngspice-runnable comparison deck from an imported
/// SPICE library and a test fixture, normalizing `1M` resistor suffixes to `1meg`.
#[must_use]
pub fn build_ngspice_comparison_deck(title: &str, library_body: &str, fixture: &ComparisonFixture) -> String {
    let mut out = String::new();
    out.push_str(title);
    out.push('\n');
    if !fixture.compare_signals.is_empty() {
        out.push_str("* compare: ");
        out.push_str(&fixture.compare_signals.join(" "));
        out.push('\n');
    }
    out.push_str(library_body.trim_end());
    out.push_str("\n\n");
    for line in fixture.fixture_cards.lines() {
        out.push_str(&normalize_meg_suffix(line));
        out.push('\n');
    }
    out.push_str(fixture.analysis.trim());
    out.push_str("\n.end\n");
    out
}

fn normalize_meg_suffix(line: &str) -> String {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('*') || trimmed.starts_with('.') {
        return line.to_owned();
    }
    let is_resistor = trimmed.bytes().next().is_some_and(|b| b.eq_ignore_ascii_case(&b'r'));
    if !is_resistor {
        return line.to_owned();
    }
    let parts: Vec<String> = line
        .split_whitespace()
        .map(|tok| {
            if let Some(prefix) = tok.strip_suffix('M')
                && !prefix.is_empty()
                && prefix.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            {
                format!("{prefix}meg")
            } else {
                tok.to_owned()
            }
        })
        .collect();
    parts.join(" ")
}
