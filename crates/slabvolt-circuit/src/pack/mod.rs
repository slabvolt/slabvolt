//! File-based project packs (`.slabvolt` / `.zip` archives and folder packs).
//!
//! A project pack bundles `project.toml` (`format = 1`), the `*.circuit.toml`
//! file, referenced firmware or rebuild notes, optional custom `parts/`, `README.md`,
//! and user-supplied `bom.toml` without ever including secrets or credentials.

mod zip;

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use slabvolt_circuit_format::project::{
    MANIFEST_FILE, PACK_FORMAT_VERSION, PackError, ProjectFirmware, ProjectManifest, is_secret_path, parse_manifest,
    save_manifest, validate_entry_path,
};

use crate::fs::SUFFIX;

/// Default maximum archive file size (64 MiB).
pub const DEFAULT_MAX_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
/// Default maximum number of entries in a project pack.
pub const DEFAULT_MAX_ENTRY_COUNT: usize = 1024;
/// Default maximum uncompressed size of a single entry (32 MiB).
pub const DEFAULT_MAX_ENTRY_BYTES: u64 = 32 * 1024 * 1024;
/// Default maximum total uncompressed size across all entries (64 MiB).
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

/// Resource limits enforced when packing, inspecting, or unpacking a project pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackLimits {
    /// Maximum archive size in bytes.
    pub max_archive_bytes: u64,
    /// Maximum number of entries allowed in the pack.
    pub max_entry_count: usize,
    /// Maximum uncompressed bytes for any single file entry.
    pub max_entry_uncompressed_bytes: u64,
    /// Maximum total uncompressed bytes across all entries.
    pub max_total_uncompressed_bytes: u64,
}

impl Default for PackLimits {
    fn default() -> Self {
        Self {
            max_archive_bytes: DEFAULT_MAX_ARCHIVE_BYTES,
            max_entry_count: DEFAULT_MAX_ENTRY_COUNT,
            max_entry_uncompressed_bytes: DEFAULT_MAX_ENTRY_BYTES,
            max_total_uncompressed_bytes: DEFAULT_MAX_TOTAL_BYTES,
        }
    }
}

/// Options controlling [`pack_project`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackOptions {
    /// Optional project title override when synthesizing `project.toml`.
    pub name: Option<String>,
    /// Optional custom parts directory to bundle under `parts/` inside the pack.
    pub parts_dir: Option<PathBuf>,
    /// Size and entry-count limits.
    pub limits: PackLimits,
}

/// Behaviour when the destination directory of [`unpack_project`] already has files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UnpackMode {
    /// Refuse to unpack into a non-empty directory.
    #[default]
    CleanOnly,
    /// Allow unpacking into an existing non-empty directory.
    Overwrite,
}

/// Options controlling [`unpack_project`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnpackOptions {
    /// Whether existing files in the destination directory are allowed.
    pub mode: UnpackMode,
    /// Security and size limits enforced before writing any file.
    pub limits: PackLimits,
}

/// Summary returned by [`pack_project`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackSummary {
    /// Path to the written `.slabvolt` / `.zip` archive.
    pub archive: PathBuf,
    /// The manifest written into `project.toml`.
    pub manifest: ProjectManifest,
    /// Number of files stored in the archive.
    pub entry_count: usize,
    /// Total uncompressed bytes across all entries.
    pub uncompressed_bytes: u64,
    /// Final archive size on disk in bytes.
    pub compressed_bytes: u64,
    /// Relative paths of secret/credential files skipped during packing.
    pub excluded_secrets: Vec<String>,
}

/// Summary returned by [`unpack_project`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnpackSummary {
    /// Destination directory where files were written.
    pub dest: PathBuf,
    /// Parsed and validated `project.toml` manifest.
    pub manifest: ProjectManifest,
    /// Full path to the unpacked main `*.circuit.toml` file.
    pub circuit_path: PathBuf,
    /// Number of files written to `dest`.
    pub files_written: usize,
    /// Total uncompressed bytes written.
    pub total_bytes: u64,
}

/// Metadata for one entry returned by [`inspect_pack`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackEntryInfo {
    /// Safe relative POSIX path inside the pack.
    pub path: String,
    /// Uncompressed size in bytes.
    pub uncompressed_bytes: u64,
    /// Compressed size in bytes (equals uncompressed size for folder packs).
    pub compressed_bytes: u64,
}

/// Result of [`inspect_pack`] without extracting files to disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackInspection {
    /// Parsed and validated `project.toml` manifest.
    pub manifest: ProjectManifest,
    /// Validated file entries in deterministic order.
    pub entries: Vec<PackEntryInfo>,
    /// Total uncompressed bytes across all entries.
    pub total_uncompressed_bytes: u64,
}

/// Error returned by pack, unpack, and inspect operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackIoError {
    /// Underlying filesystem I/O error.
    Io(String),
    /// Manifest or path format validation error.
    Format(PackError),
    /// Source project is missing a circuit file or is invalid.
    InvalidProject(String),
    /// Archive bytes are malformed or corrupt.
    InvalidArchive(String),
    /// Archive violates a security rule (symlink, secret file, etc.).
    UnsafeArchive(String),
    /// Size or entry-count limit exceeded.
    LimitExceeded(String),
    /// Destination directory is non-empty in [`UnpackMode::CleanOnly`].
    DestinationNotEmpty(PathBuf),
}

impl fmt::Display for PackIoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "pack I/O error: {msg}"),
            Self::Format(err) => err.fmt(f),
            Self::InvalidProject(msg) => write!(f, "invalid project: {msg}"),
            Self::InvalidArchive(msg) => write!(f, "invalid pack archive: {msg}"),
            Self::UnsafeArchive(msg) => write!(f, "unsafe pack archive: {msg}"),
            Self::LimitExceeded(msg) => write!(f, "pack limit exceeded: {msg}"),
            Self::DestinationNotEmpty(path) => write!(
                f,
                "destination directory '{}' is not empty (use --force to overwrite)",
                path.display()
            ),
        }
    }
}

impl std::error::Error for PackIoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Format(err) => Some(err),
            _ => None,
        }
    }
}

/// Pack a project directory or a single `*.circuit.toml` file into a deterministic
/// `.slabvolt` / `.zip` archive.
///
/// Secrets, credentials, symlinks, and build/VCS junk are never packed.
///
/// # Errors
///
/// Returns [`PackIoError`] if the source has no valid circuit file, if `project.toml`
/// is invalid, if limits are exceeded, or if reading/writing files fails.
pub fn pack_project(source: &Path, dest_archive: &Path, opts: &PackOptions) -> Result<PackSummary, PackIoError> {
    let mut entries: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut excluded_secrets: Vec<String> = Vec::new();
    let mut total_bytes: u64 = 0;

    let meta = fs::symlink_metadata(source).map_err(|e| PackIoError::Io(format!("{}: {e}", source.display())))?;
    if meta.file_type().is_symlink() {
        return Err(PackIoError::UnsafeArchive(format!(
            "refusing to pack symlink '{}'",
            source.display()
        )));
    }

    let manifest = if meta.is_dir() {
        collect_dir_entries(
            source,
            source,
            &mut entries,
            &mut excluded_secrets,
            &mut total_bytes,
            &opts.limits,
        )?;
        if let Some(extra_parts) = &opts.parts_dir {
            collect_prefixed_dir(
                extra_parts,
                "parts",
                &mut entries,
                &mut excluded_secrets,
                &mut total_bytes,
                &opts.limits,
            )?;
        }
        resolve_or_synthesize_manifest(
            &mut entries,
            source,
            opts.name.as_deref(),
            &mut total_bytes,
            &opts.limits,
        )?
    } else if meta.is_file() {
        let file_name = source
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| PackIoError::InvalidProject("circuit file name must be valid UTF-8".to_owned()))?;
        if !file_name.ends_with(SUFFIX) {
            return Err(PackIoError::InvalidProject(format!(
                "'{}' is neither a directory nor a *{SUFFIX} file",
                source.display()
            )));
        }
        let raw = fs::read(source).map_err(|e| PackIoError::Io(format!("{}: {e}", source.display())))?;
        let circuit_text = std::str::from_utf8(&raw)
            .map_err(|_| PackIoError::InvalidProject(format!("{}: file is not UTF-8", source.display())))?;
        let parsed =
            slabvolt_circuit_format::parse(circuit_text).map_err(|e| PackIoError::InvalidProject(e.to_string()))?;
        insert_checked_entry(&mut entries, file_name, raw, &mut total_bytes, &opts.limits)?;

        // Bundle any referenced firmware files that exist relative to the circuit file.
        let base_dir = source.parent().unwrap_or_else(|| Path::new(""));
        let mut bundled_fw_path = None;
        for comp in &parsed.components {
            if let Some(fw) = &comp.firmware {
                let fw_paths = std::iter::once(fw.app.get_ref().as_str())
                    .chain(fw.partitions.as_ref().map(|p| p.get_ref().as_str()));
                for fw_rel in fw_paths {
                    if let Ok(safe_fw) = validate_entry_path(fw_rel) {
                        let disk_fw = base_dir.join(&safe_fw);
                        if disk_fw.is_file()
                            && !fs::symlink_metadata(&disk_fw)
                                .map(|m| m.file_type().is_symlink())
                                .unwrap_or(true)
                        {
                            let fw_bytes = fs::read(&disk_fw)
                                .map_err(|e| PackIoError::Io(format!("{}: {e}", disk_fw.display())))?;
                            insert_checked_entry(&mut entries, &safe_fw, fw_bytes, &mut total_bytes, &opts.limits)?;
                            if bundled_fw_path.is_none() && fw_rel == fw.app.get_ref() {
                                bundled_fw_path = Some(safe_fw);
                            }
                        }
                    }
                }
            }
        }

        if let Some(extra_parts) = &opts.parts_dir {
            collect_prefixed_dir(
                extra_parts,
                "parts",
                &mut entries,
                &mut excluded_secrets,
                &mut total_bytes,
                &opts.limits,
            )?;
        }

        let mut manifest = synthesize_manifest(file_name, &parsed, &entries, opts.name.as_deref());
        if let Some(fw_path) = bundled_fw_path {
            manifest.firmware = Some(ProjectFirmware {
                path: Some(fw_path),
                rebuild: None,
                license: None,
            });
        }
        manifest.validate().map_err(PackIoError::Format)?;
        let manifest_bytes = save_manifest(&manifest).into_bytes();
        insert_checked_entry(
            &mut entries,
            MANIFEST_FILE,
            manifest_bytes,
            &mut total_bytes,
            &opts.limits,
        )?;
        manifest
    } else {
        return Err(PackIoError::InvalidProject(format!(
            "'{}' is not a regular file or directory",
            source.display()
        )));
    };

    let archive_bytes = zip::write_zip(&entries)?;
    if (archive_bytes.len() as u64) > opts.limits.max_archive_bytes {
        return Err(PackIoError::LimitExceeded(format!(
            "archive size {} bytes exceeds limit of {} bytes",
            archive_bytes.len(),
            opts.limits.max_archive_bytes
        )));
    }

    if let Some(parent) = dest_archive.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| PackIoError::Io(format!("{}: {e}", parent.display())))?;
    }
    fs::write(dest_archive, &archive_bytes).map_err(|e| PackIoError::Io(format!("{}: {e}", dest_archive.display())))?;

    excluded_secrets.sort();
    excluded_secrets.dedup();

    Ok(PackSummary {
        archive: dest_archive.to_path_buf(),
        manifest,
        entry_count: entries.len(),
        uncompressed_bytes: total_bytes,
        compressed_bytes: archive_bytes.len() as u64,
        excluded_secrets,
    })
}

/// Inspect a `.slabvolt` / `.zip` archive or folder pack without extracting to disk.
///
/// # Errors
///
/// Returns [`PackIoError`] if the archive is corrupt, unsafe, missing `project.toml`,
/// or its referenced circuit file is missing or invalid.
pub fn inspect_pack(source: &Path, limits: &PackLimits) -> Result<PackInspection, PackIoError> {
    let (manifest, entries) = load_validated_pack(source, limits)?;
    let mut total = 0u64;
    let mut infos = Vec::with_capacity(entries.len());
    for e in entries {
        let raw_len = e.data.len() as u64;
        total = total.saturating_add(raw_len);
        infos.push(PackEntryInfo {
            path: e.path,
            uncompressed_bytes: raw_len,
            compressed_bytes: e.compressed_bytes,
        });
    }
    infos.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(PackInspection {
        manifest,
        entries: infos,
        total_uncompressed_bytes: total,
    })
}

/// Safely unpack a `.slabvolt` / `.zip` archive or folder pack into `dest_dir`.
///
/// Validates every path, CRC-32, symlink check, size cap, `project.toml`, and the
/// referenced `*.circuit.toml` BEFORE writing a single file to `dest_dir`.
///
/// # Errors
///
/// Returns [`PackIoError`] on any validation, security, limit, or I/O failure.
pub fn unpack_project(source: &Path, dest_dir: &Path, opts: &UnpackOptions) -> Result<UnpackSummary, PackIoError> {
    // Validate everything in memory before touching dest_dir.
    let (manifest, entries) = load_validated_pack(source, &opts.limits)?;

    if dest_dir.exists() {
        if !dest_dir.is_dir() {
            return Err(PackIoError::Io(format!(
                "destination '{}' exists and is not a directory",
                dest_dir.display()
            )));
        }
        let is_non_empty = fs::read_dir(dest_dir)
            .map_err(|e| PackIoError::Io(format!("{}: {e}", dest_dir.display())))?
            .next()
            .is_some();
        if is_non_empty && opts.mode == UnpackMode::CleanOnly {
            return Err(PackIoError::DestinationNotEmpty(dest_dir.to_path_buf()));
        }
    }

    fs::create_dir_all(dest_dir).map_err(|e| PackIoError::Io(format!("{}: {e}", dest_dir.display())))?;

    let mut total_bytes = 0u64;
    for entry in &entries {
        let target = dest_dir.join(&entry.path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| PackIoError::Io(format!("{}: {e}", parent.display())))?;
        }
        fs::write(&target, &entry.data).map_err(|e| PackIoError::Io(format!("{}: {e}", target.display())))?;
        total_bytes = total_bytes.saturating_add(entry.data.len() as u64);
    }

    let circuit_path = dest_dir.join(&manifest.circuit);
    Ok(UnpackSummary {
        dest: dest_dir.to_path_buf(),
        manifest,
        circuit_path,
        files_written: entries.len(),
        total_bytes,
    })
}

fn load_validated_pack(
    source: &Path,
    limits: &PackLimits,
) -> Result<(ProjectManifest, Vec<zip::ZipEntry>), PackIoError> {
    let meta = fs::symlink_metadata(source).map_err(|e| PackIoError::Io(format!("{}: {e}", source.display())))?;
    if meta.file_type().is_symlink() {
        return Err(PackIoError::UnsafeArchive(format!(
            "refusing to unpack symlink '{}'",
            source.display()
        )));
    }

    let entries = if meta.is_dir() {
        let mut map = BTreeMap::new();
        let mut skipped_secrets = Vec::new();
        let mut total = 0u64;
        collect_dir_entries(source, source, &mut map, &mut skipped_secrets, &mut total, limits)?;
        map.into_iter()
            .map(|(path, data)| {
                let len = data.len() as u64;
                zip::ZipEntry {
                    path,
                    data,
                    compressed_bytes: len,
                }
            })
            .collect()
    } else {
        if meta.len() > limits.max_archive_bytes {
            return Err(PackIoError::LimitExceeded(format!(
                "archive size {} bytes exceeds limit of {} bytes",
                meta.len(),
                limits.max_archive_bytes
            )));
        }
        let raw = fs::read(source).map_err(|e| PackIoError::Io(format!("{}: {e}", source.display())))?;
        zip::read_zip(&raw, limits)?
    };

    let manifest_entry = entries
        .iter()
        .find(|e| e.path == MANIFEST_FILE)
        .ok_or_else(|| PackIoError::InvalidArchive(format!("missing {MANIFEST_FILE} at archive root")))?;
    let manifest_text = std::str::from_utf8(&manifest_entry.data)
        .map_err(|_| PackIoError::InvalidArchive(format!("{MANIFEST_FILE} is not valid UTF-8")))?;
    let manifest = parse_manifest(manifest_text).map_err(PackIoError::Format)?;

    let circuit_entry = entries.iter().find(|e| e.path == manifest.circuit).ok_or_else(|| {
        PackIoError::InvalidArchive(format!(
            "manifest references circuit '{}', which is missing from the pack",
            manifest.circuit
        ))
    })?;
    let circuit_text = std::str::from_utf8(&circuit_entry.data)
        .map_err(|_| PackIoError::InvalidArchive(format!("circuit file '{}' is not valid UTF-8", manifest.circuit)))?;
    slabvolt_circuit_format::parse(circuit_text)
        .map_err(|e| PackIoError::InvalidArchive(format!("{}: {e}", manifest.circuit)))?;

    Ok((manifest, entries))
}

fn collect_dir_entries(
    root: &Path,
    current: &Path,
    entries: &mut BTreeMap<String, Vec<u8>>,
    excluded_secrets: &mut Vec<String>,
    total_bytes: &mut u64,
    limits: &PackLimits,
) -> Result<(), PackIoError> {
    let mut dir_entries: Vec<_> = fs::read_dir(current)
        .map_err(|e| PackIoError::Io(format!("{}: {e}", current.display())))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| PackIoError::Io(format!("{}: {e}", current.display())))?;
    dir_entries.sort_by_key(|e| e.file_name());

    for entry in dir_entries {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| PackIoError::Io(format!("{}: {e}", path.display())))?;
        if meta.file_type().is_symlink() {
            // Never follow or pack symlinks.
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|e| PackIoError::Io(format!("{}: {e}", path.display())))?;
        let rel_posix = path_to_posix(rel)?;
        if is_ignored_junk(&rel_posix) {
            continue;
        }
        if is_secret_path(&rel_posix) {
            excluded_secrets.push(rel_posix);
            continue;
        }
        if meta.is_dir() {
            collect_dir_entries(root, &path, entries, excluded_secrets, total_bytes, limits)?;
        } else if meta.is_file() {
            let safe = validate_entry_path(&rel_posix).map_err(PackIoError::Format)?;
            let data = fs::read(&path).map_err(|e| PackIoError::Io(format!("{}: {e}", path.display())))?;
            insert_checked_entry(entries, &safe, data, total_bytes, limits)?;
        }
    }
    Ok(())
}

fn collect_prefixed_dir(
    dir: &Path,
    prefix: &str,
    entries: &mut BTreeMap<String, Vec<u8>>,
    excluded_secrets: &mut Vec<String>,
    total_bytes: &mut u64,
    limits: &PackLimits,
) -> Result<(), PackIoError> {
    let mut sub = BTreeMap::new();
    let mut sub_total = 0u64;
    collect_dir_entries(dir, dir, &mut sub, excluded_secrets, &mut sub_total, limits)?;
    for (rel, data) in sub {
        let prefixed = format!("{prefix}/{rel}");
        let safe = validate_entry_path(&prefixed).map_err(PackIoError::Format)?;
        insert_checked_entry(entries, &safe, data, total_bytes, limits)?;
    }
    Ok(())
}

fn insert_checked_entry(
    entries: &mut BTreeMap<String, Vec<u8>>,
    path: &str,
    data: Vec<u8>,
    total_bytes: &mut u64,
    limits: &PackLimits,
) -> Result<(), PackIoError> {
    let size = data.len() as u64;
    if size > limits.max_entry_uncompressed_bytes {
        return Err(PackIoError::LimitExceeded(format!(
            "file '{path}' is {size} bytes, exceeding limit of {} bytes",
            limits.max_entry_uncompressed_bytes
        )));
    }
    let prev_size = entries.get(path).map_or(0, |v| v.len() as u64);
    let next_total = total_bytes.saturating_sub(prev_size).saturating_add(size);
    if next_total > limits.max_total_uncompressed_bytes {
        return Err(PackIoError::LimitExceeded(format!(
            "total project size {next_total} bytes exceeds limit of {} bytes",
            limits.max_total_uncompressed_bytes
        )));
    }
    let next_count = if entries.contains_key(path) {
        entries.len()
    } else {
        entries.len() + 1
    };
    if next_count > limits.max_entry_count {
        return Err(PackIoError::LimitExceeded(format!(
            "project has {next_count} entries, exceeding limit of {}",
            limits.max_entry_count
        )));
    }
    *total_bytes = next_total;
    entries.insert(path.to_owned(), data);
    Ok(())
}

fn resolve_or_synthesize_manifest(
    entries: &mut BTreeMap<String, Vec<u8>>,
    source_dir: &Path,
    name_override: Option<&str>,
    total_bytes: &mut u64,
    limits: &PackLimits,
) -> Result<ProjectManifest, PackIoError> {
    if let Some(raw_manifest) = entries.get(MANIFEST_FILE) {
        let text = std::str::from_utf8(raw_manifest)
            .map_err(|_| PackIoError::InvalidProject(format!("{MANIFEST_FILE} is not UTF-8")))?;
        let manifest = parse_manifest(text).map_err(PackIoError::Format)?;
        let circuit_bytes = entries.get(&manifest.circuit).ok_or_else(|| {
            PackIoError::InvalidProject(format!(
                "{MANIFEST_FILE} references circuit '{}', which was not found",
                manifest.circuit
            ))
        })?;
        let circuit_text = std::str::from_utf8(circuit_bytes)
            .map_err(|_| PackIoError::InvalidProject(format!("{}: not valid UTF-8", manifest.circuit)))?;
        slabvolt_circuit_format::parse(circuit_text)
            .map_err(|e| PackIoError::InvalidProject(format!("{}: {e}", manifest.circuit)))?;
        return Ok(manifest);
    }

    let mut circuits: Vec<String> = entries.keys().filter(|k| k.ends_with(SUFFIX)).cloned().collect();
    circuits.sort();
    let circuit_path = match circuits.len() {
        0 => {
            return Err(PackIoError::InvalidProject(format!(
                "no *{SUFFIX} file found in '{}'",
                source_dir.display()
            )));
        }
        1 => circuits.remove(0),
        n => {
            return Err(PackIoError::InvalidProject(format!(
                "found {n} *{SUFFIX} files in '{}'; add a {MANIFEST_FILE} naming the main circuit",
                source_dir.display()
            )));
        }
    };

    let circuit_text = std::str::from_utf8(&entries[&circuit_path])
        .map_err(|_| PackIoError::InvalidProject(format!("{circuit_path}: not valid UTF-8")))?;
    let parsed = slabvolt_circuit_format::parse(circuit_text)
        .map_err(|e| PackIoError::InvalidProject(format!("{circuit_path}: {e}")))?;

    let manifest = synthesize_manifest(&circuit_path, &parsed, entries, name_override);
    manifest.validate().map_err(PackIoError::Format)?;
    insert_checked_entry(
        entries,
        MANIFEST_FILE,
        save_manifest(&manifest).into_bytes(),
        total_bytes,
        limits,
    )?;
    Ok(manifest)
}

fn synthesize_manifest(
    circuit_path: &str,
    parsed: &slabvolt_circuit_format::CircuitFile,
    entries: &BTreeMap<String, Vec<u8>>,
    name_override: Option<&str>,
) -> ProjectManifest {
    let name = name_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            let n = parsed.circuit.name.trim();
            (!n.is_empty()).then(|| n.to_owned())
        })
        .unwrap_or_else(|| {
            circuit_path
                .rsplit('/')
                .next()
                .unwrap_or(circuit_path)
                .strip_suffix(SUFFIX)
                .unwrap_or(circuit_path)
                .to_owned()
        });

    let chip = parsed.components.iter().find_map(|c| {
        let part = c.part.get_ref();
        if part.contains("esp32c3") {
            Some("esp32c3".to_owned())
        } else if part.contains("esp32") {
            Some("esp32".to_owned())
        } else {
            None
        }
    });

    let firmware = parsed.components.iter().find_map(|c| {
        c.firmware.as_ref().map(|fw| ProjectFirmware {
            path: Some(fw.app.get_ref().clone()),
            rebuild: None,
            license: None,
        })
    });

    let readme = ["README.md", "readme.md"]
        .into_iter()
        .find(|p| entries.contains_key(*p))
        .map(str::to_owned);
    let bom = ["bom.toml", "bom.csv"]
        .into_iter()
        .find(|p| entries.contains_key(*p))
        .map(str::to_owned);
    let parts_dir = entries
        .keys()
        .any(|k| k.starts_with("parts/"))
        .then(|| "parts".to_owned());

    ProjectManifest {
        format: PACK_FORMAT_VERSION,
        name,
        circuit: circuit_path.to_owned(),
        description: None,
        chip,
        difficulty: None,
        license: Some("CC-BY-SA-4.0".to_owned()),
        readme,
        bom,
        parts_dir,
        firmware,
    }
}

fn path_to_posix(rel: &Path) -> Result<String, PackIoError> {
    let mut parts = Vec::new();
    for comp in rel.components() {
        let s = comp
            .as_os_str()
            .to_str()
            .ok_or_else(|| PackIoError::InvalidProject(format!("non-UTF-8 path '{}'", rel.display())))?;
        parts.push(s);
    }
    Ok(parts.join("/"))
}

fn is_ignored_junk(rel_posix: &str) -> bool {
    for seg in rel_posix.split('/') {
        if matches!(seg, ".git" | "target" | "node_modules" | ".DS_Store" | "Thumbs.db") {
            return true;
        }
    }
    false
}
