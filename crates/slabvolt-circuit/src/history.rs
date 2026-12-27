//! File revision history for `*.circuit.toml` files (git + local snapshots).
//!
//! When a circuit file lives inside a git repository, [`list_revisions`] reads
//! its commit history via `git log --follow` and loads historical contents via
//! `git show`. Outside git (or between commits), [`record_snapshot`] stores
//! lightweight atomic snapshots in `.slabvolt/history/<file-key>/` beside the
//! file with a configurable retention cap.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Default maximum number of local save snapshots retained per circuit file.
pub const DEFAULT_SNAPSHOT_CAP: usize = 50;

/// Default maximum number of git commits returned when listing file history.
pub const DEFAULT_GIT_LIMIT: usize = 50;

static SNAPSHOT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Errors produced by file history lookups and local snapshot I/O.
#[derive(Debug)]
pub enum HistoryError {
    /// Filesystem I/O failed.
    Io {
        /// Context describing the failing operation.
        context: String,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// Running `git` failed or returned a non-zero status.
    Git(String),
    /// A revision identifier or path argument was invalid.
    InvalidRevision(String),
}

impl fmt::Display for HistoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HistoryError::Io { context, source } => write!(f, "{context}: {source}"),
            HistoryError::Git(msg) => write!(f, "git history error: {msg}"),
            HistoryError::InvalidRevision(msg) => write!(f, "invalid revision: {msg}"),
        }
    }
}

impl std::error::Error for HistoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            HistoryError::Io { source, .. } => Some(source),
            HistoryError::Git(_) | HistoryError::InvalidRevision(_) => None,
        }
    }
}

/// Where a historical revision came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevisionSource {
    /// A git commit from the enclosing repository.
    Git,
    /// A local snapshot recorded on save.
    LocalSnapshot,
}

impl RevisionSource {
    /// Short display label.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            RevisionSource::Git => "git",
            RevisionSource::LocalSnapshot => "snapshot",
        }
    }
}

/// One revision entry in a circuit file's timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionEntry {
    /// Full identifier (40-char git SHA or snapshot filename).
    pub id: String,
    /// Compact identifier for UI display (7-char SHA or short snapshot tag).
    pub short_id: String,
    /// Origin of this revision.
    pub source: RevisionSource,
    /// Human-readable timestamp (ISO-8601 for git, UTC formatted for snapshots).
    pub timestamp: String,
    /// Commit subject or snapshot note.
    pub summary: String,
    /// Commit author name (for git commits).
    pub author: Option<String>,
    /// Repository-relative path at that commit (handles renames from `git log --follow`).
    pub git_path: Option<String>,
}

/// True when `file_path` is inside a git working tree.
#[must_use]
pub fn is_in_git_repo(file_path: &Path) -> bool {
    git_toplevel(file_path).is_some()
}

/// Resolve the git repository root containing `file_path`, if any.
fn git_toplevel(file_path: &Path) -> Option<PathBuf> {
    let dir = file_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let output = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(dir)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let root = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!root.is_empty()).then(|| PathBuf::from(root))
}

/// List git commits touching `file_path` (newest first), following renames.
///
/// # Errors
///
/// Returns [`HistoryError::Git`] if `file_path` is not in a git repository or
/// `git log` fails.
pub fn git_history(file_path: &Path, limit: usize) -> Result<Vec<RevisionEntry>, HistoryError> {
    let root =
        git_toplevel(file_path).ok_or_else(|| HistoryError::Git("file is not inside a git repository".to_owned()))?;
    let canonical_root = fs::canonicalize(&root).unwrap_or(root.clone());
    let canonical_file = fs::canonicalize(file_path).unwrap_or_else(|_| file_path.to_path_buf());
    let rel = canonical_file
        .strip_prefix(&canonical_root)
        .or_else(|_| file_path.strip_prefix(&root))
        .map_err(|_| HistoryError::Git("could not compute repository-relative path".to_owned()))?;

    let limit_arg = format!("-n{}", limit.max(1));
    let output = Command::new("git")
        .args([
            "log",
            "--follow",
            "--name-only",
            "--format=%x1e%H%x1f%h%x1f%aI%x1f%an%x1f%s",
            &limit_arg,
            "--",
        ])
        .arg(rel)
        .current_dir(&canonical_root)
        .output()
        .map_err(|e| HistoryError::Git(format!("failed to invoke git: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(HistoryError::Git(stderr));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut entries = Vec::new();
    for record in stdout.split('\x1e') {
        let record = record.trim();
        if record.is_empty() {
            continue;
        }
        let mut lines = record.lines();
        let Some(header) = lines.next() else { continue };
        let parts: Vec<&str> = header.split('\x1f').collect();
        if parts.len() < 5 {
            continue;
        }
        let id = parts[0].trim().to_owned();
        let short_id = parts[1].trim().to_owned();
        let timestamp = parts[2].trim().to_owned();
        let author = parts[3].trim().to_owned();
        let summary = parts[4].trim().to_owned();
        let git_path = lines
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_owned)
            .or_else(|| Some(rel.to_string_lossy().replace('\\', "/")));

        entries.push(RevisionEntry {
            id,
            short_id,
            source: RevisionSource::Git,
            timestamp,
            summary,
            author: (!author.is_empty()).then_some(author),
            git_path,
        });
    }
    Ok(entries)
}

/// Load the contents of a git revision for `file_path` using `git show`.
///
/// # Errors
///
/// Returns [`HistoryError::InvalidRevision`] if `entry` is not a valid git SHA,
/// or [`HistoryError::Git`] if `git show` fails.
pub fn load_git_revision(file_path: &Path, entry: &RevisionEntry) -> Result<String, HistoryError> {
    if entry.source != RevisionSource::Git {
        return Err(HistoryError::InvalidRevision(
            "expected a git revision entry".to_owned(),
        ));
    }
    if entry.id.len() < 7 || !entry.id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(HistoryError::InvalidRevision(format!(
            "invalid git commit sha '{}'",
            entry.id
        )));
    }
    let root =
        git_toplevel(file_path).ok_or_else(|| HistoryError::Git("file is not inside a git repository".to_owned()))?;
    let canonical_root = fs::canonicalize(&root).unwrap_or(root);
    let rel_path = match &entry.git_path {
        Some(p) if !p.is_empty() => p.clone(),
        _ => {
            let canonical_file = fs::canonicalize(file_path).unwrap_or_else(|_| file_path.to_path_buf());
            canonical_file
                .strip_prefix(&canonical_root)
                .map_err(|_| HistoryError::Git("could not compute repository-relative path".to_owned()))?
                .to_string_lossy()
                .replace('\\', "/")
        }
    };
    let spec = format!("{}:{rel_path}", entry.id);
    let output = Command::new("git")
        .args(["show", &spec])
        .current_dir(&canonical_root)
        .output()
        .map_err(|e| HistoryError::Git(format!("failed to invoke git show: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(HistoryError::Git(stderr));
    }
    String::from_utf8(output.stdout).map_err(|e| HistoryError::Git(format!("revision is not valid UTF-8: {e}")))
}

/// Deterministic sidecar directory for local snapshots of `file_path`.
///
/// Stored at `<parent>/.slabvolt/history/<stem>-<fnv1a64>/` so snapshots stay
/// isolated per circuit file and never collide across similarly named files.
#[must_use]
pub fn snapshot_dir_for(file_path: &Path) -> PathBuf {
    let parent = file_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = file_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "circuit".to_owned());
    let stem: String = file_name
        .trim_end_matches(".circuit.toml")
        .trim_end_matches(".toml")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(32)
        .collect();
    let stem = if stem.is_empty() { "circuit".to_owned() } else { stem };
    let hash = fnv1a_64(file_name.as_bytes());
    parent
        .join(".slabvolt")
        .join("history")
        .join(format!("{stem}-{hash:016x}"))
}

/// Record a local save snapshot of `content` for `file_path` using an atomic
/// write, deduplicating against the most recent snapshot and enforcing `cap`.
///
/// Returns `Ok(None)` when the newest existing snapshot already matches
/// `content` byte-for-byte.
///
/// # Errors
///
/// Returns [`HistoryError::Io`] if creating the snapshot directory or writing
/// the file fails.
pub fn record_snapshot(file_path: &Path, content: &str, cap: usize) -> Result<Option<RevisionEntry>, HistoryError> {
    let dir = snapshot_dir_for(file_path);
    fs::create_dir_all(&dir).map_err(|source| HistoryError::Io {
        context: format!("create snapshot directory {}", dir.display()),
        source,
    })?;

    let existing = sorted_snapshot_files(&dir)?;
    if let Some(latest) = existing.first()
        && let Ok(latest_bytes) = fs::read_to_string(dir.join(latest))
        && latest_bytes == content
    {
        return Ok(None);
    }

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let seq = SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_id = format!("{now_ms:016}-{seq:04}.circuit.toml");
    let target = dir.join(&file_id);
    let tmp = dir.join(format!(".tmp-{}-{seq}", std::process::id()));

    fs::write(&tmp, content).map_err(|source| HistoryError::Io {
        context: format!("write temp snapshot {}", tmp.display()),
        source,
    })?;
    if let Err(source) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(HistoryError::Io {
            context: format!("commit snapshot {}", target.display()),
            source,
        });
    }

    let keep = cap.max(1);
    let updated = sorted_snapshot_files(&dir)?;
    for stale in updated.iter().skip(keep) {
        let _ = fs::remove_file(dir.join(stale));
    }

    Ok(Some(snapshot_entry_from_name(&file_id)))
}

/// List local save snapshots for `file_path` (newest first).
///
/// # Errors
///
/// Returns [`HistoryError::Io`] if the snapshot directory exists but cannot be
/// read.
pub fn list_snapshots(file_path: &Path) -> Result<Vec<RevisionEntry>, HistoryError> {
    let dir = snapshot_dir_for(file_path);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let names = sorted_snapshot_files(&dir)?;
    Ok(names.into_iter().map(|name| snapshot_entry_from_name(&name)).collect())
}

/// Load the contents of a local snapshot by its `id` (filename).
///
/// # Errors
///
/// Returns [`HistoryError::InvalidRevision`] if `id` contains path separators
/// or traversal segments, or [`HistoryError::Io`] if reading fails.
pub fn load_snapshot(file_path: &Path, id: &str) -> Result<String, HistoryError> {
    if id.is_empty() || id.contains('/') || id.contains('\\') || id.contains("..") || !id.ends_with(".circuit.toml") {
        return Err(HistoryError::InvalidRevision(format!("invalid snapshot id '{id}'")));
    }
    let path = snapshot_dir_for(file_path).join(id);
    fs::read_to_string(&path).map_err(|source| HistoryError::Io {
        context: format!("read snapshot {}", path.display()),
        source,
    })
}

/// List all available revisions for `file_path`: local snapshots plus git
/// commits when inside a git repository. Outside git, returns local snapshots.
///
/// # Errors
///
/// Returns [`HistoryError`] if reading local snapshots fails. Git lookup
/// errors fall back cleanly to local snapshots.
pub fn list_revisions(file_path: &Path, git_limit: usize) -> Result<Vec<RevisionEntry>, HistoryError> {
    let mut entries = list_snapshots(file_path)?;
    if let Ok(commits) = git_history(file_path, git_limit) {
        entries.extend(commits);
    }
    Ok(entries)
}

/// Load the raw `.circuit.toml` source of any [`RevisionEntry`].
///
/// # Errors
///
/// Returns [`HistoryError`] if loading from git or the local snapshot store fails.
pub fn load_revision(file_path: &Path, entry: &RevisionEntry) -> Result<String, HistoryError> {
    match entry.source {
        RevisionSource::Git => load_git_revision(file_path, entry),
        RevisionSource::LocalSnapshot => load_snapshot(file_path, &entry.id),
    }
}

fn sorted_snapshot_files(dir: &Path) -> Result<Vec<String>, HistoryError> {
    let mut names = Vec::new();
    let rd = fs::read_dir(dir).map_err(|source| HistoryError::Io {
        context: format!("read snapshot directory {}", dir.display()),
        source,
    })?;
    for entry in rd {
        let entry = entry.map_err(|source| HistoryError::Io {
            context: format!("read entry in {}", dir.display()),
            source,
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') && name.ends_with(".circuit.toml") {
            names.push(name);
        }
    }
    names.sort_by(|a, b| b.cmp(a));
    Ok(names)
}

fn snapshot_entry_from_name(name: &str) -> RevisionEntry {
    let prefix = name.strip_suffix(".circuit.toml").unwrap_or(name);
    let mut parts = prefix.split('-');
    let ms = parts.next().and_then(|s| s.parse::<u128>().ok()).unwrap_or(0);
    let seq = parts.next().unwrap_or("0000");
    let secs = (ms / 1000) as i64;
    let timestamp = format_utc_epoch_secs(secs);
    let short_id = format!("snap-{seq}");
    RevisionEntry {
        id: name.to_owned(),
        short_id,
        source: RevisionSource::LocalSnapshot,
        timestamp,
        summary: "Local save snapshot".to_owned(),
        author: None,
        git_path: None,
    }
}

fn format_utc_epoch_secs(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let h = sod / 3600;
    let m = (sod % 3600) / 60;
    let s = sod % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if mo <= 2 { y + 1 } else { y };
    format!("{yr:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02} UTC")
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let seq = SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("slabvolt-history-test-{tag}-{}-{seq}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn local_snapshots_record_dedup_cap_and_restore() {
        let tmp = TempDir::new("local");
        let file = tmp.0.join("demo.circuit.toml");
        fs::write(&file, "v0").expect("write");

        let e1 = record_snapshot(&file, "version 1", 3)
            .expect("record v1")
            .expect("new snapshot");
        assert!(record_snapshot(&file, "version 1", 3).expect("dedup").is_none());

        let e2 = record_snapshot(&file, "version 2", 3)
            .expect("record v2")
            .expect("new snapshot");
        let e3 = record_snapshot(&file, "version 3", 3)
            .expect("record v3")
            .expect("new snapshot");
        let e4 = record_snapshot(&file, "version 4", 3)
            .expect("record v4")
            .expect("new snapshot");

        let list = list_snapshots(&file).expect("list");
        assert_eq!(list.len(), 3, "cap=3 should prune oldest snapshot");
        assert_eq!(list[0].id, e4.id);
        assert_eq!(list[1].id, e3.id);
        assert_eq!(list[2].id, e2.id);
        assert!(load_snapshot(&file, &e1.id).is_err(), "e1 should be pruned");

        let restored = load_revision(&file, &e3).expect("load e3");
        assert_eq!(restored, "version 3");

        assert!(load_snapshot(&file, "../secret.circuit.toml").is_err());
        assert!(load_snapshot(&file, "bad.txt").is_err());
    }

    #[test]
    fn git_history_lists_commits_and_loads_revisions_across_rename() {
        let tmp = TempDir::new("git");
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&tmp.0)
                .output()
                .expect("run git");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };

        run_git(&["init"]);
        run_git(&["config", "user.email", "test@slabvolt.local"]);
        run_git(&["config", "user.name", "Test Engineer"]);

        let f1 = tmp.0.join("alpha.circuit.toml");
        fs::write(&f1, "format = 1\n[circuit]\nname = \"v1\"\n").expect("write v1");
        run_git(&["add", "alpha.circuit.toml"]);
        run_git(&["commit", "-m", "Initial circuit"]);

        fs::write(&f1, "format = 1\n[circuit]\nname = \"v2\"\n").expect("write v2");
        run_git(&["add", "alpha.circuit.toml"]);
        run_git(&["commit", "-m", "Update resistor value"]);

        run_git(&["mv", "alpha.circuit.toml", "beta.circuit.toml"]);
        run_git(&["commit", "-m", "Rename to beta"]);

        let f2 = tmp.0.join("beta.circuit.toml");
        assert!(is_in_git_repo(&f2));

        let revs = git_history(&f2, 10).expect("git history");
        assert_eq!(revs.len(), 3);
        assert_eq!(revs[0].summary, "Rename to beta");
        assert_eq!(revs[1].summary, "Update resistor value");
        assert_eq!(revs[2].summary, "Initial circuit");

        let v1_text = load_revision(&f2, &revs[2]).expect("load v1 across rename");
        assert!(v1_text.contains("v1"), "unexpected v1 text: {v1_text}");

        let v2_text = load_revision(&f2, &revs[1]).expect("load v2");
        assert!(v2_text.contains("v2"), "unexpected v2 text: {v2_text}");
    }
}
