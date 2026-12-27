//! Minimal, `unsafe`-free PKZIP reader and writer for `.slabvolt` / `.zip` project packs.
//!
//! Supports `STORED` (0) and `DEFLATED` (8) entries, IEEE CRC-32 verification,
//! deterministic archive layout, Unix symlink rejection, and streaming zip-bomb
//! caps enforced during decompression.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use slabvolt_circuit_format::project::{is_secret_path, validate_entry_path};

use super::{PackIoError, PackLimits};

const SIG_LOCAL: u32 = 0x0403_4b50;
const SIG_CENTRAL: u32 = 0x0201_4b50;
const SIG_EOCD: u32 = 0x0605_4b50;

const METHOD_STORED: u16 = 0;
const METHOD_DEFLATED: u16 = 8;

// Fixed DOS timestamp (2026-01-01 00:00:00) for byte-for-byte deterministic packs.
const FIXED_DOS_TIME: u16 = 0;
const FIXED_DOS_DATE: u16 = ((2026 - 1980) << 9) | (1 << 5) | 1;
// UTF-8 filename flag (General Purpose Bit 11).
const FLAG_UTF8: u16 = 0x0800;
// Unix regular file 0o100644 stored in upper 16 bits of external attributes.
const UNIX_FILE_ATTR: u32 = 0o100_644 << 16;
const UNIX_SYMLINK_MASK: u32 = 0o170_000;
const UNIX_SYMLINK_MODE: u32 = 0o120_000;

/// One decoded file entry from a ZIP archive.
#[derive(Debug, Clone)]
pub(crate) struct ZipEntry {
    pub(crate) path: String,
    pub(crate) data: Vec<u8>,
    pub(crate) compressed_bytes: u64,
}

/// Write a deterministic ZIP archive from `entries` (sorted by POSIX path).
pub(crate) fn write_zip(entries: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, PackIoError> {
    let mut out = Vec::new();
    let mut central = Vec::new();

    let count = u16::try_from(entries.len())
        .map_err(|_| PackIoError::LimitExceeded("too many entries for ZIP archive".to_owned()))?;

    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| PackIoError::InvalidArchive(format!("entry path too long for ZIP: {name}")))?;
        let raw_len = u32::try_from(data.len())
            .map_err(|_| PackIoError::LimitExceeded(format!("entry '{name}' exceeds 4 GiB ZIP limit")))?;
        let crc = ieee_crc32(data);

        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(data)
            .map_err(|e| PackIoError::Io(format!("deflate '{name}': {e}")))?;
        let deflated = encoder
            .finish()
            .map_err(|e| PackIoError::Io(format!("finish deflate '{name}': {e}")))?;

        let (method, payload): (u16, &[u8]) = if deflated.len() < data.len() {
            (METHOD_DEFLATED, &deflated)
        } else {
            (METHOD_STORED, data)
        };
        let comp_len = u32::try_from(payload.len())
            .map_err(|_| PackIoError::LimitExceeded(format!("compressed '{name}' exceeds 4 GiB ZIP limit")))?;
        let local_offset = u32::try_from(out.len())
            .map_err(|_| PackIoError::LimitExceeded("archive exceeds 4 GiB ZIP limit".to_owned()))?;

        // Local file header
        out.extend_from_slice(&SIG_LOCAL.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed: 2.0
        out.extend_from_slice(&FLAG_UTF8.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&FIXED_DOS_TIME.to_le_bytes());
        out.extend_from_slice(&FIXED_DOS_DATE.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp_len.to_le_bytes());
        out.extend_from_slice(&raw_len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(payload);

        // Central directory header
        central.extend_from_slice(&SIG_CENTRAL.to_le_bytes());
        central.extend_from_slice(&((3u16 << 8) | 20u16).to_le_bytes()); // Unix, v2.0
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&FLAG_UTF8.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&FIXED_DOS_TIME.to_le_bytes());
        central.extend_from_slice(&FIXED_DOS_DATE.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&comp_len.to_le_bytes());
        central.extend_from_slice(&raw_len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&UNIX_FILE_ATTR.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = u32::try_from(out.len())
        .map_err(|_| PackIoError::LimitExceeded("archive exceeds 4 GiB ZIP limit".to_owned()))?;
    let cd_size = u32::try_from(central.len())
        .map_err(|_| PackIoError::LimitExceeded("central directory exceeds 4 GiB".to_owned()))?;
    out.extend_from_slice(&central);

    // End of central directory record
    out.extend_from_slice(&SIG_EOCD.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len

    Ok(out)
}

/// Read and validate every entry in a ZIP archive, enforcing all security and size limits.
pub(crate) fn read_zip(bytes: &[u8], limits: &PackLimits) -> Result<Vec<ZipEntry>, PackIoError> {
    if (bytes.len() as u64) > limits.max_archive_bytes {
        return Err(PackIoError::LimitExceeded(format!(
            "archive size {} bytes exceeds limit of {} bytes",
            bytes.len(),
            limits.max_archive_bytes
        )));
    }

    let eocd_pos = find_eocd(bytes)?;
    let disk_num = read_u16(bytes, eocd_pos + 4)?;
    let cd_disk = read_u16(bytes, eocd_pos + 6)?;
    if disk_num != 0 || cd_disk != 0 {
        return Err(PackIoError::InvalidArchive(
            "multi-disk ZIP archives are not supported".to_owned(),
        ));
    }
    let entry_count = usize::from(read_u16(bytes, eocd_pos + 10)?);
    if entry_count > limits.max_entry_count {
        return Err(PackIoError::LimitExceeded(format!(
            "archive has {entry_count} entries, exceeding limit of {}",
            limits.max_entry_count
        )));
    }
    let cd_size = read_u32(bytes, eocd_pos + 12)? as usize;
    let cd_offset = read_u32(bytes, eocd_pos + 16)? as usize;
    let cd_end = cd_offset
        .checked_add(cd_size)
        .ok_or_else(|| PackIoError::InvalidArchive("central directory offset overflow".to_owned()))?;
    if cd_end > eocd_pos {
        return Err(PackIoError::InvalidArchive(
            "central directory extends past EOCD".to_owned(),
        ));
    }

    let mut entries = Vec::with_capacity(entry_count);
    let mut seen = BTreeSet::new();
    let mut total_uncompressed: u64 = 0;
    let mut pos = cd_offset;

    for _ in 0..entry_count {
        if pos + 46 > cd_end {
            return Err(PackIoError::InvalidArchive(
                "truncated central directory header".to_owned(),
            ));
        }
        if read_u32(bytes, pos)? != SIG_CENTRAL {
            return Err(PackIoError::InvalidArchive(
                "bad central directory signature".to_owned(),
            ));
        }
        let version_made_by = read_u16(bytes, pos + 4)?;
        let flags = read_u16(bytes, pos + 8)?;
        let method = read_u16(bytes, pos + 10)?;
        let expected_crc = read_u32(bytes, pos + 16)?;
        let comp_size = read_u32(bytes, pos + 20)? as usize;
        let uncomp_size = u64::from(read_u32(bytes, pos + 24)?);
        let name_len = usize::from(read_u16(bytes, pos + 28)?);
        let extra_len = usize::from(read_u16(bytes, pos + 30)?);
        let comment_len = usize::from(read_u16(bytes, pos + 32)?);
        let ext_attr = read_u32(bytes, pos + 38)?;
        let local_offset = read_u32(bytes, pos + 42)? as usize;

        let name_start = pos + 46;
        let name_end = name_start + name_len;
        let next_pos = name_end + extra_len + comment_len;
        if next_pos > cd_end {
            return Err(PackIoError::InvalidArchive(
                "central directory entry overflows".to_owned(),
            ));
        }
        pos = next_pos;

        let raw_name = std::str::from_utf8(&bytes[name_start..name_end])
            .map_err(|_| PackIoError::InvalidArchive("entry name is not valid UTF-8".to_owned()))?;

        if (flags & 0x0001) != 0 {
            return Err(PackIoError::InvalidArchive(format!(
                "encrypted ZIP entry '{raw_name}' is not supported"
            )));
        }

        // Reject Unix symlinks (version_made_by upper byte == 3 and S_IFLNK mode).
        if (version_made_by >> 8) == 3 && ((ext_attr >> 16) & UNIX_SYMLINK_MASK) == UNIX_SYMLINK_MODE {
            return Err(PackIoError::UnsafeArchive(format!(
                "symlink entry '{raw_name}' is not allowed in project packs"
            )));
        }

        // Directory entries end with '/'; validate their path prefix and skip.
        if let Some(dir_path) = raw_name.strip_suffix('/') {
            if !dir_path.is_empty() {
                validate_entry_path(dir_path).map_err(PackIoError::Format)?;
                if is_secret_path(dir_path) {
                    return Err(PackIoError::UnsafeArchive(format!(
                        "secret directory '{raw_name}' is not allowed in project packs"
                    )));
                }
            }
            if uncomp_size != 0 {
                return Err(PackIoError::InvalidArchive(format!(
                    "directory entry '{raw_name}' has non-zero payload"
                )));
            }
            continue;
        }

        let safe_path = validate_entry_path(raw_name).map_err(PackIoError::Format)?;
        if is_secret_path(&safe_path) {
            return Err(PackIoError::UnsafeArchive(format!(
                "secret file '{safe_path}' is not allowed in project packs"
            )));
        }
        if !seen.insert(safe_path.clone()) {
            return Err(PackIoError::InvalidArchive(format!(
                "duplicate archive entry '{safe_path}'"
            )));
        }

        if uncomp_size > limits.max_entry_uncompressed_bytes {
            return Err(PackIoError::LimitExceeded(format!(
                "entry '{safe_path}' declares {uncomp_size} bytes, exceeding limit of {} bytes",
                limits.max_entry_uncompressed_bytes
            )));
        }
        let remaining_total = limits.max_total_uncompressed_bytes.saturating_sub(total_uncompressed);
        if uncomp_size > remaining_total {
            return Err(PackIoError::LimitExceeded(format!(
                "total unpacked size exceeds limit of {} bytes",
                limits.max_total_uncompressed_bytes
            )));
        }

        // Parse local file header and slice compressed payload.
        if local_offset + 30 > cd_offset {
            return Err(PackIoError::InvalidArchive(
                "local file header out of bounds".to_owned(),
            ));
        }
        if read_u32(bytes, local_offset)? != SIG_LOCAL {
            return Err(PackIoError::InvalidArchive(
                "bad local file header signature".to_owned(),
            ));
        }
        let l_name_len = usize::from(read_u16(bytes, local_offset + 26)?);
        let l_extra_len = usize::from(read_u16(bytes, local_offset + 28)?);
        let data_start = local_offset + 30 + l_name_len + l_extra_len;
        let data_end = data_start
            .checked_add(comp_size)
            .ok_or_else(|| PackIoError::InvalidArchive("compressed payload overflow".to_owned()))?;
        if data_end > cd_offset {
            return Err(PackIoError::InvalidArchive(
                "compressed payload extends into central directory".to_owned(),
            ));
        }
        let comp_slice = &bytes[data_start..data_end];

        // Enforce hard byte cap during decompression so crafted deflate streams cannot zip-bomb.
        let entry_cap = limits.max_entry_uncompressed_bytes.min(remaining_total);
        let data = match method {
            METHOD_STORED => {
                if (comp_slice.len() as u64) > entry_cap {
                    return Err(PackIoError::LimitExceeded(format!(
                        "entry '{safe_path}' exceeds uncompressed byte limit"
                    )));
                }
                comp_slice.to_vec()
            }
            METHOD_DEFLATED => {
                let mut decoder = DeflateDecoder::new(comp_slice).take(entry_cap + 1);
                let mut buf = Vec::new();
                decoder
                    .read_to_end(&mut buf)
                    .map_err(|e| PackIoError::InvalidArchive(format!("failed to inflate '{safe_path}': {e}")))?;
                if (buf.len() as u64) > entry_cap {
                    return Err(PackIoError::LimitExceeded(format!(
                        "entry '{safe_path}' expands beyond uncompressed limit of {entry_cap} bytes"
                    )));
                }
                buf
            }
            other => {
                return Err(PackIoError::InvalidArchive(format!(
                    "unsupported ZIP compression method {other} for '{safe_path}'"
                )));
            }
        };

        if (data.len() as u64) != uncomp_size {
            return Err(PackIoError::InvalidArchive(format!(
                "entry '{safe_path}' size mismatch: expected {uncomp_size}, got {}",
                data.len()
            )));
        }
        let actual_crc = ieee_crc32(&data);
        if actual_crc != expected_crc {
            return Err(PackIoError::InvalidArchive(format!(
                "CRC-32 mismatch for '{safe_path}': expected {expected_crc:#010x}, got {actual_crc:#010x}"
            )));
        }

        total_uncompressed = total_uncompressed.saturating_add(data.len() as u64);
        entries.push(ZipEntry {
            path: safe_path,
            data,
            compressed_bytes: comp_size as u64,
        });
    }

    Ok(entries)
}

fn find_eocd(bytes: &[u8]) -> Result<usize, PackIoError> {
    if bytes.len() < 22 {
        return Err(PackIoError::InvalidArchive(
            "file is too small to be a ZIP archive".to_owned(),
        ));
    }
    let search_start = bytes.len().saturating_sub(22 + 65_535);
    for pos in (search_start..=bytes.len() - 22).rev() {
        if read_u32(bytes, pos)? == SIG_EOCD {
            let comment_len = usize::from(read_u16(bytes, pos + 20)?);
            if pos + 22 + comment_len == bytes.len() {
                return Ok(pos);
            }
        }
    }
    Err(PackIoError::InvalidArchive(
        "missing ZIP end-of-central-directory record".to_owned(),
    ))
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, PackIoError> {
    let slice = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| PackIoError::InvalidArchive("unexpected end of ZIP archive".to_owned()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, PackIoError> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| PackIoError::InvalidArchive("unexpected end of ZIP archive".to_owned()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn ieee_crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}
