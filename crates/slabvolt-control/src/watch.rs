//! Debounced firmware build watcher for hot reload (I4).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crate::session::SimHost;

/// Fingerprint of a watched firmware file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    path: PathBuf,
    len: u64,
    mtime: Option<SystemTime>,
    hash: u64,
}

/// Background debounced watcher that reloads updated `.elf` / `.bin` firmware into [`SimHost`].
#[derive(Debug)]
pub struct FirmwareWatcher {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FirmwareWatcher {
    /// Start watching `path` (either a single firmware file or a build directory).
    ///
    /// Changes are debounced by `debounce` before triggering [`SimHost::load_firmware_path`],
    /// preserving analog circuit state while resetting the MCU cleanly.
    #[must_use]
    pub fn start(path: PathBuf, host: SimHost, debounce: Duration, poll_interval: Duration) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let watch_path = path.clone();
        host.set_watch_path(Some(path.clone()));
        let thread = thread::spawn(move || {
            let mut last_loaded = sample_target(&watch_path);
            let mut pending: Option<(FileStamp, Instant)> = None;
            while !stop_bg.load(Ordering::Relaxed) {
                thread::sleep(poll_interval);
                let current = sample_target(&watch_path);
                if let Some(cur) = current {
                    let changed_from_loaded = last_loaded.as_ref() != Some(&cur);
                    if changed_from_loaded {
                        match &pending {
                            Some((prev, since)) if prev == &cur => {
                                if since.elapsed() >= debounce {
                                    if host.load_firmware_path(&cur.path).is_ok() {
                                        last_loaded = Some(cur);
                                    }
                                    pending = None;
                                }
                            }
                            _ => {
                                pending = Some((cur, Instant::now()));
                            }
                        }
                    } else {
                        pending = None;
                    }
                }
            }
        });
        Self {
            path,
            stop,
            thread: Some(thread),
        }
    }

    /// Path being watched.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stop the watcher thread and wait for it to exit.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for FirmwareWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn sample_target(path: &Path) -> Option<FileStamp> {
    let candidate = if path.is_dir() {
        newest_firmware_in_dir(path)?
    } else {
        path.to_path_buf()
    };
    let meta = std::fs::metadata(&candidate).ok()?;
    if !meta.is_file() || meta.len() == 0 {
        return None;
    }
    let bytes = std::fs::read(&candidate).ok()?;
    Some(FileStamp {
        path: candidate,
        len: meta.len(),
        mtime: meta.modified().ok(),
        hash: fnv1a_64(&bytes),
    })
}

fn newest_firmware_in_dir(dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let p = entry.path();
        let is_fw = p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("elf") || e.eq_ignore_ascii_case("bin"));
        if !is_fw {
            continue;
        }
        if let Ok(meta) = entry.metadata()
            && meta.is_file()
            && let Ok(mtime) = meta.modified()
            && best.as_ref().is_none_or(|(t, _)| mtime > *t)
        {
            best = Some((mtime, p));
        }
    }
    best.map(|(_, p)| p)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}
