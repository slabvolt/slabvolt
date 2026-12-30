//! The part creator's editing session, independent of egui so it can be
//! tested headless: one pack at a time, undo/redo, debounced validation,
//! autosave to a sibling file, and the save rules.

use std::path::{Path, PathBuf};
use std::time::Duration;

use slabvolt_parts::creator::{Finding, Mode, PackDocument, Severity, default_mode, pack_dir, validate::check_part};

/// Seconds between autosaves while the pack is dirty.
pub const AUTOSAVE_INTERVAL: Duration = Duration::from_secs(3);

/// Debounce before validation re-runs after an edit.
pub const VALIDATE_DEBOUNCE: Duration = Duration::from_millis(300);

/// One open pack.
#[derive(Debug)]
pub struct Session {
    /// The editing document.
    pub doc: PackDocument,
    /// Validation mode.
    pub mode: Mode,
    /// Whether the pack is in the official library.
    pub official_library: bool,
    /// Latest validation findings.
    pub findings: Vec<Finding>,
    /// Latest "Check model" report lines.
    pub model_report: Vec<String>,
    /// An autosave found on open that differs from the file.
    pub offered_autosave: Option<String>,
    dirty_since_autosave: bool,
}

impl Session {
    /// Opens the pack at `path`.
    ///
    /// # Errors
    /// When `part.toml` cannot be read.
    pub fn open(path: &Path) -> Result<Self, String> {
        let doc = PackDocument::open(path)?;
        let mode = default_mode(doc.dir());
        let offered_autosave = doc.pending_autosave();
        let mut s = Self {
            doc,
            mode,
            official_library: mode == Mode::Official,
            findings: Vec::new(),
            model_report: Vec::new(),
            offered_autosave,
            dirty_since_autosave: false,
        };
        s.revalidate();
        Ok(s)
    }

    /// Re-runs validation on the current text.
    pub fn revalidate(&mut self) {
        self.findings = match slabvolt_parts::parse_part(self.doc.text()) {
            Ok(part) => check_part(&part, self.doc.dir(), self.mode),
            Err(e) => vec![Finding {
                severity: Severity::Error,
                message: format!("part.toml: {e}"),
            }],
        };
    }

    /// Records that an edit happened (autosave will pick it up).
    pub fn edited(&mut self) {
        self.dirty_since_autosave = true;
        self.revalidate();
    }

    /// Errors in the latest validation.
    pub fn errors(&self) -> Vec<&Finding> {
        self.findings.iter().filter(|f| f.severity == Severity::Error).collect()
    }

    /// Writes the autosave sibling when dirty. Never touches `part.toml`.
    ///
    /// # Errors
    /// When the autosave file cannot be written.
    pub fn autosave(&mut self) -> Result<Option<PathBuf>, String> {
        if !self.dirty_since_autosave || !self.doc.is_dirty() {
            return Ok(None);
        }
        self.dirty_since_autosave = false;
        self.doc.autosave()
    }

    /// Restores the autosave offered on open.
    pub fn restore_autosave(&mut self) {
        if self.doc.restore_autosave() {
            self.edited();
        }
        self.offered_autosave = None;
    }

    /// Discards the offered autosave.
    pub fn discard_autosave(&mut self) {
        let _ = std::fs::remove_file(self.doc.autosave_path());
        self.offered_autosave = None;
    }

    /// Saves `part.toml` if the save rules allow it.
    ///
    /// Official packs are refused while they have errors. Personal packs
    /// may be saved with warnings or errors, but never with parse errors
    /// or an encrypted model.
    ///
    /// # Errors
    /// The reasons the save was refused, or a write error.
    pub fn save(&mut self) -> Result<PathBuf, Vec<String>> {
        self.revalidate();
        let parse_failed = slabvolt_parts::parse_part(self.doc.text()).is_err();
        let errors: Vec<String> = self.errors().iter().map(|f| f.message.clone()).collect();
        match self.mode {
            Mode::Official if !errors.is_empty() => return Err(errors),
            Mode::Personal if parse_failed || errors.iter().any(|e| e.contains("encrypted")) => {
                return Err(errors);
            }
            _ => {}
        }
        let path = self.doc.save().map_err(|e| vec![e])?;
        self.dirty_since_autosave = false;
        Ok(path)
    }

    /// The pack folder.
    pub fn dir(&self) -> &Path {
        self.doc.dir()
    }
}

/// Copies the open official pack to `dest` as a personal working copy.
///
/// # Errors
/// When `dest` already has a `part.toml` or files cannot be copied.
#[allow(dead_code)]
pub fn copy_to_personal(src: &Path, dest: &Path) -> Result<(), String> {
    let src = pack_dir(src);
    if dest.join("part.toml").exists() {
        return Err(format!("{} already has a part.toml", dest.display()));
    }
    copy_pack_tree(&src, dest)
}

/// Copies every file under `src` into `dest`, including subdirectories
/// such as `tests/`, and skips `*.autosave` files.
fn copy_pack_tree(src: &Path, dest: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    for entry in std::fs::read_dir(src).map_err(|e| format!("{}: {e}", src.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        if name.to_string_lossy().ends_with(".autosave") {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            copy_pack_tree(&path, &dest.join(&name))?;
        } else if path.is_file() {
            std::fs::copy(&path, dest.join(&name)).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("slabvolt-pc-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn official(rel: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts").join(rel)
    }

    #[test]
    fn undo_of_a_pin_reorder_restores_the_original_text() {
        let d = temp("undo");
        copy_to_personal(&official("timers/ne555"), &d).unwrap();
        let mut s = Session::open(&d).unwrap();
        let before = s.doc.text().to_owned();
        s.doc.move_pin(0, 1).unwrap();
        assert_ne!(s.doc.text(), before);
        assert_eq!(s.doc.pins()[0].1, "TRIG");
        assert!(s.doc.undo());
        assert_eq!(s.doc.text(), before, "undo restores the exact text");
        assert!(s.doc.redo());
        assert_eq!(s.doc.pins()[0].1, "TRIG");
    }

    #[test]
    fn autosave_writes_a_sibling_and_never_the_clean_file() {
        let d = temp("autosave");
        copy_to_personal(&official("passives/resistor"), &d).unwrap();
        let original = std::fs::read_to_string(d.join("part.toml")).unwrap();
        let mut s = Session::open(&d).unwrap();
        assert!(s.autosave().unwrap().is_none(), "clean pack: nothing to autosave");
        s.doc.set_str(&["part", "name"], "Edited resistor").unwrap();
        s.edited();
        let path = s.autosave().unwrap().expect("dirty pack autosaves");
        assert_eq!(path.file_name().unwrap(), "part.toml.autosave");
        assert_eq!(std::fs::read_to_string(d.join("part.toml")).unwrap(), original);
        // Reopening offers the autosave.
        let mut again = Session::open(&d).unwrap();
        assert!(
            again
                .offered_autosave
                .as_deref()
                .is_some_and(|t| t.contains("Edited resistor"))
        );
        again.restore_autosave();
        assert!(again.doc.text().contains("Edited resistor"));
    }

    #[test]
    fn validation_names_the_pin_and_field_of_a_bad_pack() {
        let d = temp("bad");
        copy_to_personal(&official("timers/ne555"), &d).unwrap();
        let mut s = Session::open(&d).unwrap();
        s.doc.set_pin(2, "kind", "pwr").unwrap();
        s.edited();
        assert!(
            s.findings
                .iter()
                .any(|f| f.message.contains("pin 3") && f.message.contains("'pwr'")),
            "{:?}",
            s.findings
        );
    }

    #[test]
    fn saving_an_official_pack_unchanged_keeps_it_byte_identical() {
        for rel in ["timers/ne555", "regulators/ams1117"] {
            let d = temp(&format!("save-{}", rel.replace('/', "-")));
            copy_to_personal(&official(rel), &d).unwrap();
            let original = std::fs::read(d.join("part.toml")).unwrap();
            let mut s = Session::open(&d).unwrap();
            s.mode = Mode::Official;
            s.save().unwrap_or_else(|e| panic!("{rel}: {e:?}"));
            assert_eq!(std::fs::read(d.join("part.toml")).unwrap(), original, "{rel}");
        }
    }

    #[test]
    fn copy_to_personal_carries_bench_subdirectories_and_skips_autosaves() {
        let src = temp("copy-src");
        std::fs::create_dir_all(src.join("tests")).unwrap();
        std::fs::write(src.join("part.toml"), "id = \"x\"\n").unwrap();
        std::fs::write(src.join("part.toml.autosave"), "stale").unwrap();
        std::fs::write(src.join("tests/smoke.circuit.toml"), "name = \"smoke\"\n").unwrap();
        std::fs::write(src.join("tests/smoke.circuit.toml.autosave"), "stale").unwrap();
        let d = temp("copy-dest");
        copy_to_personal(&src, &d).unwrap();
        assert_eq!(
            std::fs::read_to_string(d.join("tests/smoke.circuit.toml")).unwrap(),
            "name = \"smoke\"\n"
        );
        assert!(!d.join("part.toml.autosave").exists());
        assert!(!d.join("tests/smoke.circuit.toml.autosave").exists());

        let ne555 = temp("copy-ne555");
        copy_to_personal(&official("timers/ne555"), &ne555).unwrap();
        assert_eq!(
            std::fs::read(ne555.join("tests/smoke.circuit.toml")).unwrap(),
            std::fs::read(official("timers/ne555").join("tests/smoke.circuit.toml")).unwrap()
        );
    }

    #[test]
    fn official_save_with_errors_is_refused_but_personal_may_save() {
        let d = temp("refuse");
        copy_to_personal(&official("timers/ne555"), &d).unwrap();
        let mut s = Session::open(&d).unwrap();
        s.doc.set_str(&["license", "data"], "MIT").unwrap();
        s.mode = Mode::Official;
        let err = s.save().unwrap_err();
        assert!(
            err.iter()
                .any(|e| e.contains("license.data") && e.contains("official mode")),
            "{err:?}"
        );
        s.mode = Mode::Personal;
        assert!(s.save().is_ok());
    }
}
