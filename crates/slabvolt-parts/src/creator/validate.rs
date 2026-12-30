// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! The part creator's stricter validator, in official and personal modes.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use super::sha256::sha256_hex;
use super::{OFFICIAL_LICENSE, PIN_KINDS, VERIFICATION_LEVELS, pack_dir};
use crate::{PartFile, load_dir, parse_part};

/// Which rule set a pack is checked against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The in-tree `parts/` library: format-1 packs, CC-BY-SA-4.0 data
    /// and artwork, unique ids, every named file present.
    Official,
    /// A pack outside the official library: the licence must be declared,
    /// but need not be CC-BY-SA-4.0.
    Personal,
}

impl Mode {
    /// The mode's name as printed in reports.
    pub fn name(self) -> &'static str {
        match self {
            Self::Official => "official",
            Self::Personal => "personal",
        }
    }
}

/// How serious a [`Finding`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// Keeps the pack from passing.
    Error,
    /// Worth fixing, but does not fail the check.
    Warning,
}

/// One validator message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Error or warning.
    pub severity: Severity,
    /// The message; names the field, pin or file it is about.
    pub message: String,
}

/// The result of checking one pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackReport {
    /// `[part] id`, or `?` when `part.toml` did not parse.
    pub id: String,
    /// The pack's `part.toml`.
    pub path: PathBuf,
    /// Mode the pack was checked in.
    pub mode: Mode,
    /// Errors and warnings, in check order.
    pub findings: Vec<Finding>,
}

impl PackReport {
    /// Whether the pack has no errors (warnings are allowed).
    pub fn passed(&self) -> bool {
        !self.findings.iter().any(|f| f.severity == Severity::Error)
    }

    /// The report in the CLI's voice: `ok`/`FAIL id (path) [mode]`, then
    /// one `- problem` line per finding.
    pub fn render(&self) -> String {
        let mut out = String::new();
        let status = if self.passed() { "ok " } else { "FAIL" };
        let _ = writeln!(
            out,
            "{status} {} ({}) [{}]",
            self.id,
            self.path.display(),
            self.mode.name()
        );
        for f in &self.findings {
            let tag = match f.severity {
                Severity::Error => "",
                Severity::Warning => "warning: ",
            };
            let _ = writeln!(out, "  - {tag}{}", f.message);
        }
        out
    }
}

/// The result of checking a parts tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryReport {
    /// Mode the tree was checked in.
    pub mode: Mode,
    /// One report per pack, sorted by path.
    pub packs: Vec<PackReport>,
    /// Problems of the tree as a whole (duplicate ids, unreadable files).
    pub findings: Vec<Finding>,
}

impl LibraryReport {
    /// Number of packs with at least one error.
    pub fn failed(&self) -> usize {
        self.packs.iter().filter(|p| !p.passed()).count()
    }

    /// Whether every pack passed and the tree has no errors.
    pub fn passed(&self) -> bool {
        self.failed() == 0 && !self.findings.iter().any(|f| f.severity == Severity::Error)
    }

    /// Ids of packs in this report that lack a `[[test]]` smoke bench.
    pub fn missing_benches(&self) -> Vec<&str> {
        self.packs
            .iter()
            .filter(|p| {
                p.findings
                    .iter()
                    .any(|f| f.severity == Severity::Error && f.message.contains("missing [[test]]"))
            })
            .map(|p| p.id.as_str())
            .collect()
    }

    /// Ids of packs in this report that lack required provenance.
    pub fn missing_provenance(&self) -> Vec<&str> {
        self.packs
            .iter()
            .filter(|p| {
                p.findings
                    .iter()
                    .any(|f| f.severity == Severity::Error && f.message.contains("missing provenance"))
            })
            .map(|p| p.id.as_str())
            .collect()
    }

    /// The whole report as text, first line naming the mode.
    pub fn render(&self) -> String {
        let mut out = format!("validation mode: {}\n", self.mode.name());
        for f in &self.findings {
            let _ = writeln!(out, "  - {}", f.message);
        }
        for p in &self.packs {
            out.push_str(&p.render());
        }
        let no_bench = self.missing_benches();
        if !no_bench.is_empty() {
            let _ = writeln!(
                out,
                "packs missing [[test]] smoke bench ({}): {}",
                no_bench.len(),
                no_bench.join(", ")
            );
        }
        let no_prov = self.missing_provenance();
        if !no_prov.is_empty() {
            let _ = writeln!(
                out,
                "packs missing provenance ({}): {}",
                no_prov.len(),
                no_prov.join(", ")
            );
        }
        out
    }
}

pub(crate) fn error(message: impl Into<String>) -> Finding {
    Finding {
        severity: Severity::Error,
        message: message.into(),
    }
}

pub(crate) fn warning(message: impl Into<String>) -> Finding {
    Finding {
        severity: Severity::Warning,
        message: message.into(),
    }
}

/// Why `bytes` look like an encrypted, encoded or binary SPICE model, if
/// they do. Any one sign is enough to refuse the file: Slabvolt never
/// decrypts a model.
pub fn encrypted_reason(bytes: &[u8]) -> Option<String> {
    if bytes.contains(&0) {
        let zeros = bytes.iter().filter(|&&b| b == 0).count();
        return Some(format!("contains {zeros} NUL byte(s) (binary, encrypted or UTF-16)"));
    }
    let non_text = bytes
        .iter()
        .filter(|&&b| !(b == b'\n' || b == b'\r' || b == b'\t' || (0x20..0x7f).contains(&b) || b >= 0x80))
        .count();
    if !bytes.is_empty() && non_text * 20 > bytes.len() {
        return Some(format!(
            "{non_text} of {} bytes are non-text control bytes",
            bytes.len()
        ));
    }
    let text = String::from_utf8_lossy(bytes);
    let head: String = text.chars().take(4096).collect();
    let lower = head.to_ascii_lowercase();
    if lower.contains("encrypted") {
        return Some("header says the body is encrypted".into());
    }
    const MARKERS: [(&str, &str); 3] = [
        ("$encrypted", "encrypted container marker"),
        (".prot", "PSpice '.prot' protected section"),
        ("*begin protected", "protected section marker"),
    ];
    for (marker, what) in MARKERS {
        if lower.lines().any(|l| l.trim_start().starts_with(marker))
            || (marker == "$encrypted" && lower.contains(marker))
        {
            return Some(what.into());
        }
    }
    // Long runs of base64-like text with no SPICE card at all.
    let has_card = lower.lines().any(|l| {
        let l = l.trim_start();
        l.starts_with(".subckt")
            || l.starts_with(".model")
            || l.starts_with(".lib")
            || l.starts_with('*')
            || l.chars().next().is_some_and(|c| "rclvkidqmegfhswxbj".contains(c))
    });
    let blobs: Vec<&str> = lower.lines().map(str::trim).filter(|l| l.len() >= 60).collect();
    if !has_card && blobs.len() >= 3 {
        let blob = blobs.concat();
        let distinct = blob.chars().collect::<std::collections::BTreeSet<_>>().len();
        if distinct >= 40 && !blob.contains(' ') {
            return Some("long runs of encoded text with no SPICE card".into());
        }
    }
    None
}

/// Checks one pack folder (or its `part.toml`) in `mode`.
pub fn check_pack(path: &Path, mode: Mode) -> PackReport {
    let dir = pack_dir(path);
    let file = dir.join("part.toml");
    let mut report = PackReport {
        id: "?".into(),
        path: file.clone(),
        mode,
        findings: Vec::new(),
    };
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) => {
            report.findings.push(error(format!("{}: {e}", file.display())));
            return report;
        }
    };
    let part = match parse_part(&text) {
        Ok(p) => p,
        Err(e) => {
            report.findings.push(error(format!("{}: {e}", file.display())));
            return report;
        }
    };
    report.id = part.part.id.clone();
    report.findings = check_part(&part, &dir, mode);
    report
}

/// Every finding for a parsed pack in `dir`.
pub fn check_part(part: &PartFile, dir: &Path, mode: Mode) -> Vec<Finding> {
    let mut out: Vec<Finding> = Vec::new();
    let base = match mode {
        Mode::Official => part.check_official(dir),
        Mode::Personal => {
            let mut p = part.check();
            if part.license.data.trim().is_empty() {
                p.push("license.data is empty: a personal pack must declare its data licence".into());
            }
            if part.license.artwork.trim().is_empty() {
                p.push("license.artwork is empty: a personal pack must declare its artwork licence".into());
            }
            if let Some(f) = part.analog.as_ref().and_then(|a| a.file.as_ref())
                && !dir.join(f).is_file()
            {
                p.push(format!(
                    "analog.file {f} is missing (expected {})",
                    dir.join(f).display()
                ));
            }
            for t in &part.tests {
                if !dir.join(&t.circuit).is_file() {
                    p.push(format!("test '{}': bench {} is missing", t.name, t.circuit));
                }
            }
            p
        }
    };
    for m in base {
        if mode == Mode::Official && m.starts_with("license.") {
            out.push(error(format!("{m} (official mode: parts/ is {OFFICIAL_LICENSE})")));
        } else if m.starts_with("analog file ") && m.ends_with(" is missing") {
            let f = m.trim_start_matches("analog file ").trim_end_matches(" is missing");
            out.push(error(format!(
                "analog.file {f} is missing (expected {})",
                dir.join(f).display()
            )));
        } else {
            out.push(error(m));
        }
    }

    let verification = part.part.verification.as_str();
    if !VERIFICATION_LEVELS.contains(&verification) {
        out.push(error(format!(
            "[part] verification is '{verification}', not one of {}",
            VERIFICATION_LEVELS.join(", ")
        )));
    }
    let model = part.part.model.as_str();
    if !["rust:", "wasm:", "spice:"].iter().any(|p| model.starts_with(p)) {
        out.push(error(format!(
            "[part] model '{model}' has no rust:, wasm: or spice: prefix"
        )));
    }
    if let Some(a) = &part.analog
        && a.kind == "subckt"
    {
        if let Some(file) = &a.file {
            let want = format!("spice:{file}");
            if model.starts_with("spice:") && model != want {
                out.push(error(format!(
                    "[part] model '{model}' does not match [analog] file '{file}' (expected '{want}')"
                )));
            }
            if Path::new(file).is_absolute() || file.split(['/', '\\']).any(|c| c == "..") {
                out.push(error(format!(
                    "[analog] file '{file}' must be a relative path inside the pack"
                )));
            }
        }
        if let (Some(file), Some(name)) = (&a.file, &a.subckt) {
            let path = dir.join(file);
            if let Ok(bytes) = std::fs::read(&path)
                && encrypted_reason(&bytes).is_none()
            {
                let text = String::from_utf8_lossy(&bytes);
                match subckt_ports(&text, name) {
                    Some(ports) if ports.len() != a.pins.len() => out.push(error(format!(
                        "[analog] pins lists {} pin(s), but .subckt {name} in {file} has {} port(s): {}",
                        a.pins.len(),
                        ports.len(),
                        ports.join(" ")
                    ))),
                    Some(_) => {}
                    None => out.push(error(format!("{file} has no .subckt {name}"))),
                }
            }
        }
    } else if model.starts_with("spice:") {
        out.push(error(format!(
            "[part] model '{model}' names a SPICE file, but [analog] kind is not 'subckt'"
        )));
    }

    for (i, p) in part.pins.iter().enumerate() {
        if let Some(k) = p.kind.as_deref().filter(|k| !PIN_KINDS.contains(k)) {
            out.push(error(format!(
                "pin {} ({}) has unknown pin kind '{k}' (expected {})",
                p.number,
                p.name,
                PIN_KINDS.join(", ")
            )));
        }
        if p.number.trim().is_empty() || p.name.trim().is_empty() {
            out.push(error(format!("pin {} has an empty number or name", i + 1)));
        }
        for q in &part.pins[i + 1..] {
            if p.name.eq_ignore_ascii_case(&q.name) && p.number != q.number {
                out.push(error(format!(
                    "pins {} and {} share the name '{}' (names must be unique, ignoring case)",
                    p.number, q.number, p.name
                )));
            }
        }
        for q in &part.pins {
            if q.number != p.number && q.number.eq_ignore_ascii_case(&p.name) {
                out.push(error(format!(
                    "pin {} is named '{}', which is the number of pin {}; a lookup by '{}' is ambiguous",
                    p.number, p.name, q.number, p.name
                )));
            }
        }
    }

    if let Some(f) = part.analog.as_ref().and_then(|a| a.file.as_ref())
        && let Ok(bytes) = std::fs::read(dir.join(f))
        && let Some(reason) = encrypted_reason(&bytes)
    {
        out.push(error(format!(
            "analog file {f} looks encrypted or binary: {reason}. Use a public unencrypted model, or record its URL, checksum and licence for a user-side fetch"
        )));
    }

    if let Some(ms) = &part.model_source {
        for (field, value) in [("url", &ms.url), ("retrieved", &ms.retrieved), ("license", &ms.license)] {
            if value.trim().is_empty() {
                out.push(error(format!("model_source.{field} is empty")));
            }
        }
        if ms.sha256.len() != 64 || !ms.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            out.push(error(format!(
                "model_source.sha256 must be 64 hex chars, got '{}'",
                ms.sha256
            )));
        }
        if let Some(file) = part.analog.as_ref().and_then(|a| a.file.as_deref()) {
            let path = dir.join(file);
            if !ms.redistributable {
                if path.exists() {
                    out.push(error(format!(
                        "model_source.redistributable is false, so '{file}' must not be copied into the pack"
                    )));
                }
            } else if let Ok(bytes) = std::fs::read(&path) {
                let got = sha256_hex(&bytes);
                if !got.eq_ignore_ascii_case(&ms.sha256) {
                    out.push(error(format!(
                        "model_source.sha256 mismatch for '{file}': recorded {}, file is {got}",
                        ms.sha256
                    )));
                }
            }
        }
    }

    if let Some(a) = &part.analog {
        for (k, p) in &a.params {
            let s = p.spec();
            if let Some(tol) = s.tol.filter(|&t| t >= 0.5)
                && !s
                    .note
                    .as_deref()
                    .is_some_and(|n| n.contains('%') || n.to_ascii_lowercase().contains("tol"))
            {
                out.push(warning(format!(
                    "[analog] params.{k}: tol = {tol} is relative (0.01 = 1 %), so this is {} %",
                    tol * 100.0
                )));
            }
            if let (Some(min), Some(max)) = (s.min, s.max)
                && min > max
            {
                out.push(warning(format!("[analog] params.{k}: min {min} is above max {max}")));
            }
        }
    }
    if part.variants.len() > 1 && part.variants.iter().all(|v| v.params == part.variants[0].params) {
        out.push(warning(format!(
            "{} variants differ only in package or label; a BOM buys the first, {} ({})",
            part.variants.len(),
            part.variants[0].mpn,
            part.variants[0].label
        )));
    }
    out
}

/// Port names of `.subckt <name>` in `text`, lower-cased, without
/// `params:` defaults.
pub fn subckt_ports(text: &str, name: &str) -> Option<Vec<String>> {
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let mut logical = line.trim_end().to_owned();
        while let Some(next) = lines.peek()
            && next.trim_start().starts_with('+')
        {
            logical.push(' ');
            logical.push_str(next.trim_start().trim_start_matches('+'));
            lines.next();
        }
        let l = logical.trim_start().to_ascii_lowercase();
        let mut toks = l.split_whitespace();
        if toks.next() != Some(".subckt") {
            continue;
        }
        if toks.next() != Some(name.to_ascii_lowercase().as_str()) {
            continue;
        }
        let mut ports = Vec::new();
        for t in toks {
            if t == "params:" || t.starts_with("params:") || t.contains('=') {
                break;
            }
            ports.push(t.to_owned());
        }
        return Some(ports);
    }
    None
}

/// Checks every pack below `dir`. A repeated id is an error naming both
/// files, in either mode.
pub fn check_library(dir: &Path, mode: Mode) -> Result<LibraryReport, String> {
    let loaded = load_dir(dir).map_err(|e| e.to_string())?;
    if loaded.is_empty() {
        return Err(format!("no part.toml files under {}", dir.display()));
    }
    let mut report = LibraryReport {
        mode,
        packs: Vec::new(),
        findings: Vec::new(),
    };
    let mut seen: BTreeMap<String, PathBuf> = BTreeMap::new();
    for (part_dir, part) in &loaded {
        let file = part_dir.join("part.toml");
        if let Some(first) = seen.get(&part.part.id) {
            report.findings.push(error(format!(
                "part id '{}' is declared twice: {} and {}",
                part.part.id,
                first.display(),
                file.display()
            )));
        } else {
            seen.insert(part.part.id.clone(), file.clone());
        }
        report.packs.push(PackReport {
            id: part.part.id.clone(),
            path: file,
            mode,
            findings: check_part(part, part_dir, mode),
        });
    }
    Ok(report)
}
