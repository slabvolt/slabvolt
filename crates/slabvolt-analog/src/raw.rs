//! SPICE raw plot files (the ngspice / SPICE3 rawfile format), ASCII
//! output and an ASCII + binary reader (#160).
//!
//! A raw file holds one or more plots. Each plot has a text header
//! (Title, Plotname, Flags real or complex, No. Variables, No. Points, a
//! Variables table of index, name and unit) followed by Values (ASCII) or
//! Binary (little-endian IEEE-754 doubles; two per complex value).

use std::fmt;
use std::io::{self, Write};

/// One variable of a plot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawVariable {
    /// Name as written (time, v(out), i(v1)).
    pub name: String,
    /// Unit or type (time, voltage, current, frequency, ...).
    pub unit: String,
}

/// Plot samples, one column per variable (the scale first).
#[derive(Debug, Clone, PartialEq)]
pub enum RawData {
    /// Flags: real.
    Real(Vec<Vec<f64>>),
    /// Flags: complex.
    Complex(Vec<Vec<(f64, f64)>>),
}

/// One plot read from a raw file.
#[derive(Debug, Clone, PartialEq)]
pub struct RawPlot {
    /// Title line.
    pub title: String,
    /// Plotname line.
    pub plotname: String,
    /// Variables, the independent scale first.
    pub variables: Vec<RawVariable>,
    /// Samples.
    pub data: RawData,
}

impl RawPlot {
    /// Number of points.
    #[must_use]
    pub fn points(&self) -> usize {
        match &self.data {
            RawData::Real(c) => c.first().map_or(0, Vec::len),
            RawData::Complex(c) => c.first().map_or(0, Vec::len),
        }
    }
}

/// Why a raw file could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawReadError {
    msg: String,
}

impl fmt::Display for RawReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not a readable SPICE raw file: {}", self.msg)
    }
}

impl std::error::Error for RawReadError {}

fn err<T>(msg: impl Into<String>) -> Result<T, RawReadError> {
    Err(RawReadError { msg: msg.into() })
}

/// The raw unit for a signal name: v(...) voltage, i(...) current.
#[must_use]
pub fn unit_for(name: &str) -> &'static str {
    let n = name.trim().to_ascii_lowercase();
    if n == "time" {
        "time"
    } else if n == "frequency" {
        "frequency"
    } else if n.starts_with("i(") {
        "current"
    } else if n.starts_with("v(") {
        "voltage"
    } else {
        ""
    }
}

fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c == '\t' || c == '\n' || c == '\r' { ' ' } else { c })
        .collect()
}

fn header(
    w: &mut dyn Write,
    title: &str,
    plotname: &str,
    complex: bool,
    vars: &[(String, String)],
    points: usize,
) -> io::Result<()> {
    writeln!(w, "Title: {}", clean(title))?;
    writeln!(w, "Command: slabvolt {}", env!("CARGO_PKG_VERSION"))?;
    writeln!(w, "Plotname: {plotname}")?;
    writeln!(w, "Flags: {}", if complex { "complex" } else { "real" })?;
    writeln!(w, "No. Variables: {}", vars.len())?;
    writeln!(w, "No. Points: {points}")?;
    writeln!(w, "Variables:")?;
    for (i, (n, u)) in vars.iter().enumerate() {
        writeln!(w, "\t{i}\t{}\t{u}", clean(n))?;
    }
    writeln!(w, "Values:")
}

pub(crate) fn write_real(
    w: &mut dyn Write,
    title: &str,
    plotname: &str,
    vars: &[(String, String)],
    cols: &[&[f64]],
    points: usize,
) -> io::Result<()> {
    header(w, title, plotname, false, vars, points)?;
    for k in 0..points {
        writeln!(w, " {k}\t{:.17e}", cols[0][k])?;
        for c in &cols[1..] {
            writeln!(w, "\t{:.17e}", c[k])?;
        }
        writeln!(w)?;
    }
    Ok(())
}

pub(crate) fn write_complex(
    w: &mut dyn Write,
    title: &str,
    vars: &[(String, String)],
    cols: &[Vec<(f64, f64)>],
    points: usize,
) -> io::Result<()> {
    header(w, title, "AC Analysis", true, vars, points)?;
    for k in 0..points {
        writeln!(w, " {k}\t{:.17e},{:.17e}", cols[0][k].0, cols[0][k].1)?;
        for c in &cols[1..] {
            writeln!(w, "\t{:.17e},{:.17e}", c[k].0, c[k].1)?;
        }
        writeln!(w)?;
    }
    Ok(())
}

/// Read every plot in a SPICE raw file (ASCII or binary, real or complex).
///
/// # Errors
/// Returns an error when the header is incomplete, a count is invalid, or
/// the data ends early.
pub fn read_spice_raw(bytes: &[u8]) -> Result<Vec<RawPlot>, RawReadError> {
    let mut plots = Vec::new();
    let mut pos = 0;
    while pos < bytes.len() {
        while pos < bytes.len() && matches!(bytes[pos], b'\n' | b'\r' | b' ') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let (plot, next) = read_plot(bytes, pos)?;
        plots.push(plot);
        pos = next;
    }
    if plots.is_empty() {
        return err("empty file");
    }
    Ok(plots)
}

fn line_at(bytes: &[u8], pos: usize) -> (String, usize) {
    let end = bytes[pos..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(bytes.len(), |i| pos + i);
    let next = (end + 1).min(bytes.len());
    let line = String::from_utf8_lossy(&bytes[pos..end]);
    (line.trim_end_matches('\r').to_owned(), next)
}

fn read_plot(bytes: &[u8], start: usize) -> Result<(RawPlot, usize), RawReadError> {
    let mut pos = start;
    let mut title = String::new();
    let mut plotname = String::new();
    let mut complex = None;
    let mut nvars = None;
    let mut npts = None;
    let mut vars = Vec::new();
    let mut in_vars = false;
    loop {
        if pos >= bytes.len() {
            return err("header ends before Values: or Binary:");
        }
        let (line, next) = line_at(bytes, pos);
        pos = next;
        let t = line.trim();
        if let Some(v) = t.strip_prefix("Title:") {
            title = v.trim().to_owned();
            in_vars = false;
        } else if let Some(v) = t.strip_prefix("Plotname:") {
            plotname = v.trim().to_owned();
            in_vars = false;
        } else if let Some(v) = t.strip_prefix("Flags:") {
            complex = Some(v.split_whitespace().any(|f| f == "complex"));
            in_vars = false;
        } else if let Some(v) = t.strip_prefix("No. Variables:") {
            nvars = v.trim().parse::<usize>().ok();
            in_vars = false;
        } else if let Some(v) = t.strip_prefix("No. Points:") {
            npts = v.trim().parse::<usize>().ok();
            in_vars = false;
        } else if t == "Variables:" {
            in_vars = true;
        } else if in_vars && t.starts_with(|c: char| c.is_ascii_digit()) {
            let mut it = t.split('\t').map(str::trim).filter(|s| !s.is_empty());
            let _idx = it.next();
            let name = it.next().unwrap_or("").to_owned();
            let unit = it
                .next()
                .unwrap_or("")
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_owned();
            vars.push(RawVariable { name, unit });
        } else if t == "Values:" || t == "Binary:" {
            let (Some(complex), Some(nv), Some(np)) = (complex, nvars, npts) else {
                return err("missing Flags:, No. Variables: or No. Points:");
            };
            if nv == 0 || vars.len() != nv {
                return err(format!("{} variables listed, No. Variables: {nv}", vars.len()));
            }
            let (data, next) = if t == "Binary:" {
                read_binary(bytes, pos, complex, nv, np)?
            } else {
                read_ascii(bytes, pos, complex, nv, np)?
            };
            return Ok((
                RawPlot {
                    title,
                    plotname,
                    variables: vars,
                    data,
                },
                next,
            ));
        }
    }
}

fn read_binary(
    bytes: &[u8],
    pos: usize,
    complex: bool,
    nv: usize,
    np: usize,
) -> Result<(RawData, usize), RawReadError> {
    let per = if complex { 16 } else { 8 };
    let need = nv
        .checked_mul(np)
        .and_then(|n| n.checked_mul(per))
        .ok_or_else(|| RawReadError {
            msg: "size overflow".into(),
        })?;
    if bytes.len() - pos < need {
        return err(format!(
            "binary data is truncated ({} of {need} bytes)",
            bytes.len() - pos
        ));
    }
    let f = |o: usize| {
        let mut a = [0u8; 8];
        a.copy_from_slice(&bytes[o..o + 8]);
        f64::from_le_bytes(a)
    };
    let mut real = vec![Vec::with_capacity(np); nv];
    let mut comp = vec![Vec::with_capacity(np); nv];
    for k in 0..np {
        for j in 0..nv {
            if complex {
                let o = pos + (k * nv + j) * 16;
                comp[j].push((f(o), f(o + 8)));
            } else {
                real[j].push(f(pos + (k * nv + j) * 8));
            }
        }
    }
    let data = if complex {
        RawData::Complex(comp)
    } else {
        RawData::Real(real)
    };
    Ok((data, pos + need))
}

fn read_ascii(bytes: &[u8], pos: usize, complex: bool, nv: usize, np: usize) -> Result<(RawData, usize), RawReadError> {
    let text = String::from_utf8_lossy(&bytes[pos..]);
    let want = nv.saturating_mul(np);
    let mut nums: Vec<(f64, f64)> = Vec::with_capacity(want);
    let mut consumed = 0;
    for line in text.split_inclusive('\n') {
        let t = line.trim();
        if t.starts_with("Title:") {
            break;
        }
        consumed += line.len();
        if t.is_empty() {
            continue;
        }
        // The first value of a point is prefixed by the point index.
        let body = match t.split_once(char::is_whitespace) {
            Some((first, rest))
                if !first.is_empty() && first.bytes().all(|b| b.is_ascii_digit()) && nums.len().is_multiple_of(nv) =>
            {
                rest
            }
            _ => t,
        };
        let v = if complex {
            let (re, im) = body.split_once(',').ok_or_else(|| RawReadError {
                msg: format!("complex value '{}' has no ','", body.trim()),
            })?;
            (parse_num(re)?, parse_num(im)?)
        } else {
            (parse_num(body)?, 0.0)
        };
        nums.push(v);
        if nums.len() == want {
            break;
        }
    }
    if nums.len() < want {
        return err(format!("ASCII data is truncated ({} of {want} values)", nums.len()));
    }
    let mut cols = vec![Vec::with_capacity(np); nv];
    for (i, v) in nums.into_iter().enumerate() {
        cols[i % nv].push(v);
    }
    let data = if complex {
        RawData::Complex(cols)
    } else {
        RawData::Real(cols.into_iter().map(|c| c.into_iter().map(|v| v.0).collect()).collect())
    };
    Ok((data, pos + consumed))
}

fn parse_num(s: &str) -> Result<f64, RawReadError> {
    s.trim().parse::<f64>().map_err(|_| RawReadError {
        msg: format!("'{}' is not a number", s.trim()),
    })
}
