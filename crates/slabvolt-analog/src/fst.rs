//! Pure-Rust writer for the GTKWave / Surfer FST binary waveform format.
//!
//! Writes standard FST v1/v2 blocks (header, dynamic-alias-2 value-change
//! data with zlib compression, geometry, and gzip-compressed hierarchy) using
//! only permissively licensed pure-Rust dependencies (`flate2`), so it builds
//! cleanly on Linux, Windows, macOS, and `wasm32-unknown-unknown`.

use std::io::{self, Write};

use flate2::Compression;
use flate2::write::{GzEncoder, ZlibEncoder};

const BLOCK_HEADER: u8 = 0;
const BLOCK_GEOMETRY: u8 = 3;
const BLOCK_HIERARCHY: u8 = 4;
const BLOCK_VCDATA_DYN_ALIAS2: u8 = 8;

const HEADER_SECTION_LEN: u64 = 329;
const HEADER_VERSION_MAX: usize = 128;
const HEADER_DATE_MAX: usize = 119;
const FILE_TYPE_VERILOG: u8 = 0;

const HIER_VCD_SCOPE: u8 = 254;
const HIER_VCD_UPSCOPE: u8 = 255;
const SCOPE_MODULE: u8 = 0;
const VAR_REAL: u8 = 3;
const VAR_WIRE: u8 = 16;
const DIR_IMPLICIT: u8 = 0;

/// Signal type in an FST waveform file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FstVarKind {
    /// 64-bit IEEE-754 floating-point real signal (`$var real 64`).
    Real,
    /// 1-bit 4-state digital wire signal (`$var wire 1`).
    Wire,
}

/// One signal sample value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FstValue {
    /// 64-bit IEEE-754 floating-point value.
    Real(f64),
    /// 1-bit 4-state digital value (`b'0'`, `b'1'`, `b'x'`, `b'z'`).
    Bit(u8),
}

/// Metadata for the FST header block and top-level module scope.
#[derive(Debug, Clone, Copy)]
pub struct FstHeader<'a> {
    /// Top-level module scope name (for example `"circuit"` or `"logic"`).
    pub scope: &'a str,
    /// Writer version string (truncated to 127 bytes).
    pub version: &'a str,
    /// Date string (truncated to 118 bytes).
    pub date: &'a str,
    /// Base-10 timescale exponent in seconds (`-15` for 1 fs, `-12` for 1 ps).
    pub timescale_exponent: i8,
}

/// One signal's hierarchy definition and sparse value-change stream.
#[derive(Debug, Clone)]
pub struct FstSignal<'a> {
    /// Signal name inside the top-level scope.
    pub name: &'a str,
    /// Analog real or 1-bit digital wire.
    pub kind: FstVarKind,
    /// Initial value at `times[0]`.
    pub initial: FstValue,
    /// Subsequent value changes as `(time_index, value)` with strictly
    /// increasing `time_index >= 1` into `times`.
    pub changes: Vec<(usize, FstValue)>,
}

/// Write a complete FST binary waveform file to `w`.
///
/// `times` must be sorted in ascending order (in units of
/// `10^header.timescale_exponent` seconds). Each signal's `changes` list must
/// have strictly increasing indices in `1..times.len()`.
///
/// # Errors
/// Returns any I/O error from `w` or compression failure.
pub fn write_fst(
    w: &mut dyn Write,
    header: &FstHeader<'_>,
    times: &[u64],
    signals: &[FstSignal<'_>],
) -> io::Result<()> {
    if times.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "FST timestamps must be strictly ascending",
        ));
    }
    let has_vc = !times.is_empty() && !signals.is_empty();
    let start_time = times.first().copied().unwrap_or(0);
    let end_time = times.last().copied().unwrap_or(0);

    write_header_block(w, header, start_time, end_time, signals.len() as u64, u64::from(has_vc))?;
    if has_vc {
        write_vc_block(w, times, signals)?;
    }
    write_geometry_block(w, signals)?;
    write_hierarchy_block(w, header.scope, signals)?;
    Ok(())
}

fn write_header_block(
    w: &mut dyn Write,
    header: &FstHeader<'_>,
    start_time: u64,
    end_time: u64,
    num_vars: u64,
    vc_section_count: u64,
) -> io::Result<()> {
    w.write_all(&[BLOCK_HEADER])?;
    w.write_all(&HEADER_SECTION_LEN.to_be_bytes())?;
    w.write_all(&start_time.to_be_bytes())?;
    w.write_all(&end_time.to_be_bytes())?;
    // Little-endian IEEE-754 e signals that all real values in the file are LE.
    w.write_all(&std::f64::consts::E.to_le_bytes())?;
    w.write_all(&0u64.to_be_bytes())?; // writer memory use
    w.write_all(&1u64.to_be_bytes())?; // scope count
    w.write_all(&num_vars.to_be_bytes())?; // var count
    w.write_all(&num_vars.to_be_bytes())?; // max handle
    w.write_all(&vc_section_count.to_be_bytes())?;
    w.write_all(&[header.timescale_exponent as u8])?;
    write_fixed_c_str(w, header.version, HEADER_VERSION_MAX)?;
    write_fixed_c_str(w, header.date, HEADER_DATE_MAX)?;
    w.write_all(&[FILE_TYPE_VERILOG])?;
    w.write_all(&0u64.to_be_bytes())?; // time zero
    Ok(())
}

fn write_vc_block(w: &mut dyn Write, times: &[u64], signals: &[FstSignal<'_>]) -> io::Result<()> {
    let start_time = times[0];
    let end_time = *times.last().expect("times is non-empty");

    // Initial frame at start_time.
    let mut frame_raw = Vec::with_capacity(signals.len() * 8);
    for sig in signals {
        match (sig.kind, sig.initial) {
            (FstVarKind::Real, FstValue::Real(v)) => frame_raw.extend_from_slice(&v.to_le_bytes()),
            (FstVarKind::Real, FstValue::Bit(b)) => {
                let v: f64 = if b == b'1' { 1.0 } else { 0.0 };
                frame_raw.extend_from_slice(&v.to_le_bytes());
            }
            (FstVarKind::Wire, FstValue::Bit(b)) => frame_raw.push(normalize_bit(b)),
            (FstVarKind::Wire, FstValue::Real(v)) => frame_raw.push(real_to_bit(v)),
        }
    }
    let frame_body = maybe_zlib(&frame_raw)?;

    let mut payload = Vec::with_capacity(frame_body.len() + times.len() * 8 + signals.len() * 16);
    payload.extend_from_slice(&start_time.to_be_bytes());
    payload.extend_from_slice(&end_time.to_be_bytes());
    payload.extend_from_slice(&(frame_raw.len() as u64).to_be_bytes());

    write_uvarint(&mut payload, frame_raw.len() as u64);
    write_uvarint(&mut payload, frame_body.len() as u64);
    write_uvarint(&mut payload, signals.len() as u64);
    payload.extend_from_slice(&frame_body);

    // Value-change waves.
    write_uvarint(&mut payload, signals.len() as u64);
    let vc_start = payload.len();
    payload.push(b'Z'); // zlib pack type

    let mut offsets: Vec<Option<u64>> = Vec::with_capacity(signals.len());
    for sig in signals {
        let raw = encode_signal_changes(sig);
        let offset = (payload.len() - vc_start) as u64;
        offsets.push(Some(offset));

        let compressed = zlib_compress(&raw)?;
        if compressed.len() < raw.len() && raw.len() <= u32::MAX as usize {
            write_uvarint(&mut payload, raw.len() as u64);
            payload.extend_from_slice(&compressed);
        } else {
            write_uvarint(&mut payload, 0);
            payload.extend_from_slice(&raw);
        }
    }

    // Position table (DynamicAlias2).
    let chain_start = payload.len();
    let mut prev_offset: i64 = 0;
    let mut zero_run: u64 = 0;
    for off in offsets {
        match off {
            None => zero_run += 1,
            Some(o) => {
                if zero_run > 0 {
                    write_uvarint(&mut payload, zero_run << 1);
                    zero_run = 0;
                }
                let delta = (o as i64) - prev_offset;
                prev_offset = o as i64;
                write_svarint(&mut payload, (delta << 1) | 1);
            }
        }
    }
    if zero_run > 0 {
        write_uvarint(&mut payload, zero_run << 1);
    }
    let chain_len = (payload.len() - chain_start) as u64;
    payload.extend_from_slice(&chain_len.to_be_bytes());

    // Time table.
    let mut time_raw = Vec::with_capacity(times.len() * 4);
    let mut prev_t = 0u64;
    for &t in times {
        let delta = t.saturating_sub(prev_t);
        prev_t = t;
        write_uvarint(&mut time_raw, delta);
    }
    let time_body = maybe_zlib(&time_raw)?;
    payload.extend_from_slice(&time_body);
    payload.extend_from_slice(&(time_raw.len() as u64).to_be_bytes());
    payload.extend_from_slice(&(time_body.len() as u64).to_be_bytes());
    payload.extend_from_slice(&(times.len() as u64).to_be_bytes());

    let section_len = (payload.len() as u64) + 8;
    w.write_all(&[BLOCK_VCDATA_DYN_ALIAS2])?;
    w.write_all(&section_len.to_be_bytes())?;
    w.write_all(&payload)?;
    Ok(())
}

fn encode_signal_changes(sig: &FstSignal<'_>) -> Vec<u8> {
    let mut raw = Vec::with_capacity((sig.changes.len() + 1) * if sig.kind == FstVarKind::Real { 10 } else { 2 });
    let mut prev_idx: usize = 0;
    let all = std::iter::once((0usize, sig.initial)).chain(sig.changes.iter().copied());
    for (idx, val) in all {
        let delta = (idx - prev_idx) as u64;
        prev_idx = idx;
        match sig.kind {
            FstVarKind::Real => {
                let v = match val {
                    FstValue::Real(r) => r,
                    FstValue::Bit(b) => {
                        if b == b'1' {
                            1.0
                        } else {
                            0.0
                        }
                    }
                };
                write_uvarint(&mut raw, (delta << 1) | 1);
                raw.extend_from_slice(&v.to_le_bytes());
            }
            FstVarKind::Wire => {
                let b = match val {
                    FstValue::Bit(b) => normalize_bit(b),
                    FstValue::Real(r) => real_to_bit(r),
                };
                match b {
                    b'0' => write_uvarint(&mut raw, delta << 2),
                    b'1' => write_uvarint(&mut raw, (delta << 2) | 0b10),
                    b'x' => write_uvarint(&mut raw, (delta << 4) | 0b0001),
                    b'z' => write_uvarint(&mut raw, (delta << 4) | 0b0011),
                    _ => write_uvarint(&mut raw, (delta << 4) | 0b0001),
                }
            }
        }
    }
    raw
}

fn write_geometry_block(w: &mut dyn Write, signals: &[FstSignal<'_>]) -> io::Result<()> {
    let mut raw = Vec::with_capacity(signals.len());
    for sig in signals {
        match sig.kind {
            FstVarKind::Real => write_uvarint(&mut raw, 0),
            FstVarKind::Wire => write_uvarint(&mut raw, 1),
        }
    }
    let body = maybe_zlib(&raw)?;
    let section_len = (body.len() as u64) + 24;
    w.write_all(&[BLOCK_GEOMETRY])?;
    w.write_all(&section_len.to_be_bytes())?;
    w.write_all(&(raw.len() as u64).to_be_bytes())?;
    w.write_all(&(signals.len() as u64).to_be_bytes())?;
    w.write_all(&body)?;
    Ok(())
}

fn write_hierarchy_block(w: &mut dyn Write, scope: &str, signals: &[FstSignal<'_>]) -> io::Result<()> {
    let mut raw = Vec::with_capacity(scope.len() + signals.len() * 24 + 16);
    raw.push(HIER_VCD_SCOPE);
    raw.push(SCOPE_MODULE);
    write_c_str(&mut raw, scope);
    raw.push(0); // empty component name

    for sig in signals {
        let (var_type, length) = match sig.kind {
            FstVarKind::Real => (VAR_REAL, 64u64),
            FstVarKind::Wire => (VAR_WIRE, 1u64),
        };
        raw.push(var_type);
        raw.push(DIR_IMPLICIT);
        write_c_str(&mut raw, sig.name);
        write_uvarint(&mut raw, length);
        write_uvarint(&mut raw, 0); // no alias
    }
    raw.push(HIER_VCD_UPSCOPE);

    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&raw)?;
    let gz = enc.finish()?;

    let section_len = (gz.len() as u64) + 16;
    w.write_all(&[BLOCK_HIERARCHY])?;
    w.write_all(&section_len.to_be_bytes())?;
    w.write_all(&(raw.len() as u64).to_be_bytes())?;
    w.write_all(&gz)?;
    Ok(())
}

fn normalize_bit(b: u8) -> u8 {
    match b {
        b'0' => b'0',
        b'1' => b'1',
        b'z' | b'Z' => b'z',
        _ => b'x',
    }
}

/// Convert a scalar `f64` sample into a 1-bit wire state matching VCD output.
pub(crate) fn real_to_bit(v: f64) -> u8 {
    if v == 0.0 {
        b'0'
    } else if v == 1.0 {
        b'1'
    } else {
        b'x'
    }
}

fn zlib_compress(data: &[u8]) -> io::Result<Vec<u8>> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data)?;
    enc.finish()
}

fn maybe_zlib(data: &[u8]) -> io::Result<Vec<u8>> {
    let compressed = zlib_compress(data)?;
    if compressed.len() < data.len() {
        Ok(compressed)
    } else {
        Ok(data.to_vec())
    }
}

fn write_fixed_c_str(w: &mut dyn Write, s: &str, max_len: usize) -> io::Result<()> {
    let mut buf = vec![0u8; max_len];
    let limit = max_len.saturating_sub(1);
    let bytes = s.as_bytes();
    let n = bytes.len().min(limit);
    for (dst, &src) in buf[..n].iter_mut().zip(&bytes[..n]) {
        *dst = if src == 0 { b' ' } else { src };
    }
    w.write_all(&buf)
}

fn write_c_str(buf: &mut Vec<u8>, s: &str) {
    for &b in s.as_bytes() {
        buf.push(if b == 0 { b'_' } else { b });
    }
    buf.push(0);
}

fn write_uvarint(buf: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        buf.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn write_svarint(buf: &mut Vec<u8>, mut v: i64) {
    loop {
        let byte = (v & 0x7f) as u8;
        let sign = (byte & 0x40) != 0;
        v >>= 7;
        let done = (v == 0 && !sign) || (v == -1 && sign);
        buf.push(if done { byte } else { byte | 0x80 });
        if done {
            break;
        }
    }
}
