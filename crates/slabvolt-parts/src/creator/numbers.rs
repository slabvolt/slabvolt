// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! The two number languages of part authoring: SPICE suffixes (decks and
//! imported models) and raw SI numbers (`part.toml`).

use slabvolt_netlist::spice::parse_value;

/// Why a number token was refused, with a hint for the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{token:?}: {reason}")]
pub struct NumberProblem {
    /// The token as typed.
    pub token: String,
    /// What is wrong and what to type instead.
    pub reason: String,
}

fn problem(token: &str, reason: impl Into<String>) -> NumberProblem {
    NumberProblem {
        token: token.to_owned(),
        reason: reason.into(),
    }
}

/// Shared checks: micro signs and locale commas are refused with a hint.
fn common_problem(token: &str) -> Option<NumberProblem> {
    let t = token.trim();
    if t.is_empty() {
        return Some(problem(token, "empty number"));
    }
    if t.contains(['\u{3bc}', '\u{b5}']) {
        return Some(problem(
            token,
            "uses a micro sign; write ASCII 'u' (for example 1u) or 1e-6",
        ));
    }
    if t.contains(',') {
        return Some(problem(
            token,
            "uses a comma; use '.' as the decimal mark and no thousands separator (for example 1.0)",
        ));
    }
    None
}

/// Parse a SPICE value (`4.7k`, `10uF`, `1meg`) to SI.
///
/// # Errors
/// Refuses micro signs, commas and anything `parse_value` does not read.
pub fn parse_spice_number(token: &str) -> Result<f64, NumberProblem> {
    if let Some(p) = common_problem(token) {
        return Err(p);
    }
    parse_value(token).ok_or_else(|| problem(token, "is not a SPICE number (for example 4.7k, 10u or 1meg)"))
}

/// Parse a `part.toml` number: raw SI, no SPICE suffix (`1000`, `4.7e3`).
///
/// # Errors
/// Refuses suffixes (`10k`), micro signs, commas and non-finite values.
pub fn parse_si_number(token: &str) -> Result<f64, NumberProblem> {
    if let Some(p) = common_problem(token) {
        return Err(p);
    }
    let t = token.trim();
    match t.parse::<f64>() {
        Ok(v) if v.is_finite() => Ok(v),
        Ok(_) => Err(problem(token, "is not a finite number")),
        Err(_) => {
            let hint = parse_value(t)
                .filter(|_| t.chars().any(|c| c.is_ascii_alphabetic() && !matches!(c, 'e' | 'E')))
                .map(|v| format!("; part.toml stores raw SI numbers, so write {}", super::toml_float(v)))
                .unwrap_or_default();
            Err(problem(token, format!("is not a plain SI number{hint}")))
        }
    }
}

/// Warnings for SPICE suffix traps in `text` (a deck, a model file or a
/// typed value): `1M` is milli, not mega, and `1mil` is 25.4 µm.
pub fn suffix_warnings(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('*') {
            continue;
        }
        for raw in trimmed.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | '=')) {
            let tok = raw.trim_matches(|c: char| matches!(c, '\'' | '"'));
            let Some(first) = tok.chars().next() else { continue };
            if !(first.is_ascii_digit() || first == '.' || first == '+' || first == '-') {
                continue;
            }
            // The suffix starts after the mantissa.
            let mantissa_end = tok
                .char_indices()
                .find(|(i, c)| !(c.is_ascii_digit() || *c == '.' || ((*c == '+' || *c == '-') && *i == 0)))
                .map_or(tok.len(), |(i, _)| i);
            let suffix = &tok[mantissa_end..];
            if mantissa_end == 0 || suffix.is_empty() {
                continue;
            }
            let Some(value) = parse_value(tok) else { continue };
            if suffix.starts_with('M')
                && !suffix.to_ascii_lowercase().starts_with("meg")
                && !suffix.to_ascii_lowercase().starts_with("mil")
            {
                out.push(format!(
                    "line {}: {tok} parses as {value} (milli, SPICE lower-cases 'M'); did you mean {}meg?",
                    n + 1,
                    &tok[..mantissa_end]
                ));
            } else if suffix.to_ascii_lowercase().starts_with("mil") {
                out.push(format!(
                    "line {}: {tok} parses as {value} (mil is a thousandth of an inch); did you mean {}meg?",
                    n + 1,
                    &tok[..mantissa_end]
                ));
            }
        }
    }
    out
}
