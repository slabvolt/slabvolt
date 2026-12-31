//! Sweep report data types and text/CSV/JSON/JUnit formatters.

use std::fmt::Write as _;

use crate::measure::CheckOutcome;
use crate::spec::VarTarget;

/// Execution outcome of a single scenario.
#[derive(Debug, Clone, PartialEq)]
pub enum RunStatus {
    /// All checks passed.
    Pass,
    /// Simulation succeeded, but one or more checks failed.
    Fail,
    /// Build or solver failed (e.g. non-convergence).
    Error(String),
}

impl RunStatus {
    /// Short status label (`"pass"`, `"fail"`, `"error"`).
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Error(_) => "error",
        }
    }
}

/// Result of running a single scenario.
#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    /// Deterministic scenario index.
    pub index: u64,
    /// Deterministic per-scenario seed.
    pub seed: u64,
    /// Variable values applied to this scenario.
    pub values: Vec<(VarTarget, f64)>,
    /// Pass/Fail/Error status.
    pub status: RunStatus,
    /// Measured values keyed by check name.
    pub measures: Vec<(String, f64)>,
    /// Check outcomes in spec order.
    pub checks: Vec<CheckOutcome>,
}

/// Aggregate pass/fail/error counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SweepSummary {
    /// Total scenarios executed.
    pub total: usize,
    /// Scenarios where all checks passed.
    pub passed: usize,
    /// Scenarios where at least one check failed.
    pub failed: usize,
    /// Scenarios that errored during build or simulation.
    pub errored: usize,
}

/// Complete result of a sweep run.
#[derive(Debug, Clone, PartialEq)]
pub struct SweepReport {
    /// Sweep name from `[sweep].name`.
    pub name: String,
    /// Circuit path string from `[sweep].circuit`.
    pub circuit: String,
    /// Variable targets in declaration order.
    pub targets: Vec<VarTarget>,
    /// Ordered scenario results (by `index`).
    pub results: Vec<RunResult>,
}

impl SweepReport {
    /// Compute summary counts.
    #[must_use]
    pub fn summary(&self) -> SweepSummary {
        let mut passed = 0;
        let mut failed = 0;
        let mut errored = 0;
        for r in &self.results {
            match r.status {
                RunStatus::Pass => passed += 1,
                RunStatus::Fail => failed += 1,
                RunStatus::Error(_) => errored += 1,
            }
        }
        SweepSummary {
            total: self.results.len(),
            passed,
            failed,
            errored,
        }
    }

    /// True when every scenario passed with zero failures and zero errors.
    #[must_use]
    pub fn all_passed(&self) -> bool {
        let s = self.summary();
        s.failed == 0 && s.errored == 0
    }
}

fn format_bounds(min: Option<f64>, max: Option<f64>) -> String {
    match (min, max) {
        (Some(lo), Some(hi)) => format!("[{lo}, {hi}]"),
        (Some(lo), None) => format!(">= {lo}"),
        (None, Some(hi)) => format!("<= {hi}"),
        (None, None) => "unbounded".into(),
    }
}

/// Format a human-readable diagnostic report.
#[must_use]
pub fn format_text(report: &SweepReport) -> String {
    let s = report.summary();
    let mut out = String::new();
    let _ = writeln!(out, "Sweep: {} ({})", report.name, report.circuit);
    let _ = writeln!(
        out,
        "Summary: {} total, {} passed, {} failed, {} errored",
        s.total, s.passed, s.failed, s.errored
    );
    for r in &report.results {
        match &r.status {
            RunStatus::Pass => {}
            RunStatus::Error(msg) => {
                let vars = format_vars_plain(&r.values);
                let _ = writeln!(out, "  ERROR scenario #{} ({vars}): {msg}", r.index);
            }
            RunStatus::Fail => {
                let vars = format_vars_plain(&r.values);
                let _ = writeln!(out, "  FAIL  scenario #{} ({vars}):", r.index);
                for c in r.checks.iter().filter(|c| !c.passed) {
                    let _ = writeln!(
                        out,
                        "        check '{}' ({}) = {:.6e}, expected {} (margin {:.3e})",
                        c.name,
                        c.measure,
                        c.value,
                        format_bounds(c.min, c.max),
                        c.margin,
                    );
                }
            }
        }
    }
    out
}

fn format_vars_plain(values: &[(VarTarget, f64)]) -> String {
    if values.is_empty() {
        return "nominal".to_owned();
    }
    values
        .iter()
        .map(|(t, v)| format!("{t}={v}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_owned()
    }
}

/// Format a deterministic CSV table.
#[must_use]
pub fn format_csv(report: &SweepReport) -> String {
    let mut out = String::new();
    let check_names: Vec<&str> = report
        .results
        .iter()
        .find(|r| !r.checks.is_empty())
        .map(|r| r.checks.iter().map(|c| c.name.as_str()).collect())
        .unwrap_or_default();
    let mut header = vec!["index".to_owned(), "status".to_owned()];
    for t in &report.targets {
        header.push(csv_escape(&t.to_string()));
    }
    for cname in &check_names {
        header.push(csv_escape(&format!("{cname}:value")));
        header.push(csv_escape(&format!("{cname}:margin")));
        header.push(csv_escape(&format!("{cname}:pass")));
    }
    header.push("error".to_owned());
    let _ = writeln!(out, "{}", header.join(","));

    for r in &report.results {
        let mut row = vec![r.index.to_string(), r.status.label().to_owned()];
        for (_, v) in &r.values {
            row.push(format!("{v:.12e}"));
        }
        if r.checks.len() == check_names.len() {
            for c in &r.checks {
                row.push(format!("{:.12e}", c.value));
                row.push(format!("{:.12e}", c.margin));
                row.push(if c.passed { "true".into() } else { "false".into() });
            }
        } else {
            for _ in &check_names {
                row.push(String::new());
                row.push(String::new());
                row.push(String::new());
            }
        }
        match &r.status {
            RunStatus::Error(msg) => row.push(csv_escape(msg)),
            _ => row.push(String::new()),
        }
        let _ = writeln!(out, "{}", row.join(","));
    }
    out
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_f64(v: f64) -> String {
    if v.is_finite() {
        format!("{v:?}")
    } else {
        "null".to_owned()
    }
}

/// Format a deterministic JSON report.
#[must_use]
pub fn format_json(report: &SweepReport) -> String {
    let s = report.summary();
    let mut out = String::new();
    let _ = writeln!(out, "{{");
    let _ = writeln!(out, "  \"name\": {},", json_escape(&report.name));
    let _ = writeln!(out, "  \"circuit\": {},", json_escape(&report.circuit));
    let _ = writeln!(
        out,
        "  \"summary\": {{ \"total\": {}, \"passed\": {}, \"failed\": {}, \"errored\": {} }},",
        s.total, s.passed, s.failed, s.errored
    );
    let _ = writeln!(out, "  \"scenarios\": [");
    for (i, r) in report.results.iter().enumerate() {
        let comma = if i + 1 < report.results.len() { "," } else { "" };
        let _ = writeln!(out, "    {{");
        let _ = writeln!(out, "      \"index\": {},", r.index);
        let _ = writeln!(out, "      \"seed\": {},", r.seed);
        let _ = writeln!(out, "      \"status\": {},", json_escape(r.status.label()));
        if let RunStatus::Error(msg) = &r.status {
            let _ = writeln!(out, "      \"error\": {},", json_escape(msg));
        }
        let vals: Vec<String> = r
            .values
            .iter()
            .map(|(t, v)| format!("{}: {}", json_escape(&t.to_string()), json_f64(*v)))
            .collect();
        let _ = writeln!(out, "      \"values\": {{ {} }},", vals.join(", "));
        let checks: Vec<String> = r
            .checks
            .iter()
            .map(|c| {
                format!(
                    "{{ \"name\": {}, \"measure\": {}, \"value\": {}, \"min\": {}, \"max\": {}, \"passed\": {}, \"margin\": {} }}",
                    json_escape(&c.name),
                    json_escape(&c.measure),
                    json_f64(c.value),
                    c.min.map_or_else(|| "null".to_owned(), json_f64),
                    c.max.map_or_else(|| "null".to_owned(), json_f64),
                    c.passed,
                    json_f64(c.margin),
                )
            })
            .collect();
        let _ = writeln!(out, "      \"checks\": [{}]", checks.join(", "));
        let _ = writeln!(out, "    }}{comma}");
    }
    let _ = writeln!(out, "  ]");
    let _ = writeln!(out, "}}");
    out
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// Format a JUnit XML report for CI consumers.
#[must_use]
pub fn format_junit(report: &SweepReport) -> String {
    let s = report.summary();
    let mut out = String::new();
    let _ = writeln!(out, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    let _ = writeln!(
        out,
        "<testsuites tests=\"{}\" failures=\"{}\" errors=\"{}\">",
        s.total, s.failed, s.errored
    );
    let _ = writeln!(
        out,
        "  <testsuite name=\"{}\" tests=\"{}\" failures=\"{}\" errors=\"{}\">",
        xml_escape(&report.name),
        s.total,
        s.failed,
        s.errored
    );
    for r in &report.results {
        let tc_name = format!("scenario_{} ({})", r.index, format_vars_plain(&r.values));
        let _ = write!(
            out,
            "    <testcase classname=\"{}\" name=\"{}\">",
            xml_escape(&report.circuit),
            xml_escape(&tc_name)
        );
        match &r.status {
            RunStatus::Pass => {}
            RunStatus::Error(msg) => {
                let _ = write!(out, "<error message=\"{}\"/>", xml_escape(msg));
            }
            RunStatus::Fail => {
                let detail = r
                    .checks
                    .iter()
                    .filter(|c| !c.passed)
                    .map(|c| {
                        format!(
                            "{} ({}) = {:.6e}, expected {} (margin {:.3e})",
                            c.name,
                            c.measure,
                            c.value,
                            format_bounds(c.min, c.max),
                            c.margin
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                let _ = write!(out, "<failure message=\"{}\"/>", xml_escape(&detail));
            }
        }
        let _ = writeln!(out, "</testcase>");
    }
    let _ = writeln!(out, "  </testsuite>");
    let _ = writeln!(out, "</testsuites>");
    out
}
