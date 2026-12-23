//! The native "Open circuit..." file dialog (desktop only). The dialog runs
//! on its own thread so the UI keeps painting; the pick comes back on a
//! channel that the app polls each frame.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;

use egui::Context;

/// The pick of an open dialog: the chosen file, or `None` when cancelled.
pub(crate) type Pick = Option<PathBuf>;

/// Show the Open dialog for `.circuit.toml` files, starting in `dir`.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn pick_circuit(ctx: &Context, dir: Option<PathBuf>) -> std::io::Result<Receiver<Pick>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = ctx.clone();
    let run = move || {
        let mut dialog = rfd::FileDialog::new()
            .set_title("Open circuit")
            .add_filter("Slabvolt circuit", &["toml"])
            .add_filter("All files", &["*"]);
        if let Some(dir) = dir.filter(|d| d.is_dir()) {
            dialog = dialog.set_directory(dir);
        }
        let _ = tx.send(dialog.pick_file());
        ctx.request_repaint();
    };
    // macOS shows dialogs from the main thread only (this blocks until it closes).
    #[cfg(target_os = "macos")]
    run();
    #[cfg(not(target_os = "macos"))]
    std::thread::Builder::new().name("of-open-circuit".into()).spawn(run)?;
    Ok(rx)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn pick_circuit(_ctx: &Context, _dir: Option<PathBuf>) -> std::io::Result<Receiver<Pick>> {
    Err(std::io::Error::other("Open circuit is desktop-only for now"))
}

/// Show the Save As dialog for `.circuit.toml` files, starting in `dir`
/// with `suggested_name`.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn save_circuit(
    ctx: &Context,
    dir: Option<PathBuf>,
    suggested_name: &str,
) -> std::io::Result<Receiver<Pick>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = ctx.clone();
    let suggested = suggested_name.to_owned();
    let run = move || {
        let mut dialog = rfd::FileDialog::new()
            .set_title("Save circuit as")
            .add_filter("Slabvolt circuit", &["toml"])
            .add_filter("All files", &["*"])
            .set_file_name(&suggested);
        if let Some(dir) = dir.filter(|d| d.is_dir()) {
            dialog = dialog.set_directory(dir);
        }
        let _ = tx.send(dialog.save_file());
        ctx.request_repaint();
    };
    #[cfg(target_os = "macos")]
    run();
    #[cfg(not(target_os = "macos"))]
    std::thread::Builder::new().name("sv-save-circuit".into()).spawn(run)?;
    Ok(rx)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn save_circuit(
    _ctx: &Context,
    _dir: Option<PathBuf>,
    _suggested_name: &str,
) -> std::io::Result<Receiver<Pick>> {
    Err(std::io::Error::other("Save circuit is desktop-only for now"))
}
#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, MutexGuard};

    use crate::kind::DemoKind;
    use crate::session_sim::{self, SessionSim, StartOptions};

    /// The opened file is process-wide, so the tests that open one take turns.
    static OPEN_LOCK: Mutex<()> = Mutex::new(());

    pub(crate) fn open_lock() -> MutexGuard<'static, ()> {
        OPEN_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn repo() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_dir(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    /// A scratch folder with a copy of the repository's `parts` in it, removed
    /// when dropped.
    pub(crate) struct Scratch(pub PathBuf);

    impl Scratch {
        pub(crate) fn new(name: &str, with_parts: bool) -> Self {
            let dir = std::env::temp_dir().join(format!("slabvolt-open-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            if with_parts {
                copy_dir(&repo().join("parts"), &dir.join("parts"));
            }
            Self(dir)
        }

        pub(crate) fn write(&self, name: &str, text: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, text).unwrap();
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn demo_text(name: &str) -> String {
        std::fs::read_to_string(repo().join("circuits/demos").join(format!("{name}.circuit.toml"))).unwrap()
    }

    /// The 555 astable with a 4.7 k timing resistor: a circuit that is not
    /// one of the bundled demos (about 14 Hz, not 6.7 Hz).
    pub(crate) fn flasher() -> String {
        let text = demo_text("ne555-astable").replace("resistance = 10000", "resistance = 4700");
        assert!(text.contains("resistance = 4700"));
        text
    }

    /// The blink demo with its firmware beside the file.
    fn blink_beside(dir: &Scratch) -> PathBuf {
        std::fs::copy(
            repo().join("firmware/esp32c3-blink-1hz/blink_1hz.elf"),
            dir.0.join("blink.elf"),
        )
        .unwrap();
        let text = demo_text("blink").replace("../../firmware/esp32c3-blink-1hz/blink_1hz.elf", "blink.elf");
        dir.write("my-blink.circuit.toml", &text)
    }

    fn led_swing(sim: &SessionSim) -> (f64, f64) {
        let t = sim.trace();
        (
            t.iter().map(|p| p.1).fold(f64::MAX, f64::min),
            t.iter().map(|p| p.1).fold(f64::MIN, f64::max),
        )
    }

    /// A circuit file that is not a demo opens through the one path, builds
    /// with the parts folder beside it, runs, and routes with no violations.
    #[test]
    fn a_non_demo_555_file_opens_runs_and_routes() {
        let _g = open_lock();
        let dir = Scratch::new("flasher", true);
        let path = dir.write("my-flasher.circuit.toml", &flasher());
        let o = session_sim::open(&path).expect("opens");
        assert_eq!(o.parts_dir.as_deref(), Some(dir.0.join("parts").as_path()));
        assert_eq!(o.mcu, None);
        assert_eq!(DemoKind::Open.title(), "my-flasher.circuit.toml");
        assert!(DemoKind::Open.file_bench() && !DemoKind::Open.has_mcu());

        let board = crate::boards::board(DemoKind::Open, None);
        assert!(!board.components.is_empty(), "the router laid the file out");
        assert!(crate::wiring::check(&board).is_empty());

        let mut sim = SessionSim::start(DemoKind::Open, StartOptions::default()).expect("builds");
        sim.advance(0.3).expect("runs");
        let (lo, hi) = led_swing(&sim);
        assert!(lo < 0.1 && hi > 1.0, "the LED flashes: {lo} to {hi} mA");
        assert!(!sim.file_scope_traces().is_empty(), "the file's scope is on the bench");
    }

    /// Without a `parts` folder above it a file builds on the built-in parts.
    #[test]
    fn a_file_with_no_parts_folder_uses_the_built_in_parts() {
        let _g = open_lock();
        let dir = Scratch::new("builtin", false);
        let path = dir.write("flasher.circuit.toml", &flasher());
        let o = session_sim::load_circuit(&path).expect("loads");
        // A checkout never keeps `parts` in the system temp folder's parents.
        if o.parts_dir.is_none() {
            assert!(o.index.get("ti.ne555").is_some());
        }
    }

    /// An MCU circuit finds its firmware beside the file and runs it.
    #[test]
    fn an_mcu_file_runs_firmware_resolved_beside_it() {
        let _g = open_lock();
        let dir = Scratch::new("mcu", true);
        let path = blink_beside(&dir);
        let o = session_sim::open(&path).expect("opens");
        assert_eq!(o.mcu.as_deref(), Some("U1"));
        assert!(DemoKind::Open.has_mcu() && !DemoKind::Open.needs_rom());
        let mut sim = SessionSim::start(DemoKind::Open, StartOptions::default()).expect("builds");
        let (mut lo, mut hi) = (f64::MAX, f64::MIN);
        for i in 1..=24 {
            sim.advance(f64::from(i) * 0.05).expect("runs");
            let ma = sim.current_ma().expect("reads");
            (lo, hi) = (lo.min(ma), hi.max(ma));
        }
        assert!(lo < 0.1 && hi > 1.0, "the firmware blinks the LED: {lo} to {hi} mA");
    }

    /// Missing firmware is a build error that names the chip and the file, and
    /// a bad file never replaces the one that is open.
    #[test]
    fn errors_name_the_component_and_keep_the_open_file() {
        let _g = open_lock();
        let dir = Scratch::new("errors", true);
        let good = dir.write("good.circuit.toml", &flasher());
        session_sim::open(&good).expect("opens");

        let not_circuit = dir.write("notes.txt", "hello");
        assert!(
            session_sim::open(&not_circuit)
                .unwrap_err()
                .contains("not a circuit file")
        );
        let garbage = dir.write("garbage.circuit.toml", "format = 1\n[[component\n");
        let e = session_sim::open(&garbage).unwrap_err();
        assert!(e.contains("garbage.circuit.toml"), "{e}");
        let missing = dir.0.join("gone.circuit.toml");
        assert!(session_sim::open(&missing).unwrap_err().contains("gone.circuit.toml"));
        let unknown = dir.write(
            "unknown.circuit.toml",
            &flasher().replacen("generic.resistor", "nope.resistor", 1),
        );
        let e = session_sim::open(&unknown).unwrap_err();
        assert!(e.contains("R1") && e.contains("nope.resistor"), "{e}");
        assert_eq!(
            session_sim::opened().map(|o| o.title.as_str()),
            Some("good.circuit.toml"),
            "the open file stays open"
        );

        // Reads fine, cannot build: the firmware is not beside it.
        let nofw = dir.write(
            "nofw.circuit.toml",
            &demo_text("blink").replace("../../firmware/esp32c3-blink-1hz/blink_1hz.elf", "missing.elf"),
        );
        session_sim::open(&nofw).expect("opens");
        let Err(e) = SessionSim::start(DemoKind::Open, StartOptions::default()) else {
            panic!("a missing firmware file must not build");
        };
        assert!(e.contains("missing.elf") && e.contains("U1"), "{e}");
    }

    /// A model that no registry knows is a build error naming the part.
    #[test]
    fn an_unregistered_model_names_the_component() {
        let _g = open_lock();
        let dir = Scratch::new("model", true);
        let pack = dir.0.join("parts/passives/resistor/part.toml");
        let text = std::fs::read_to_string(&pack).unwrap();
        assert!(
            text.contains("model = \"spice:") || text.contains("model = \"rust:"),
            "{text}"
        );
        let path = dir.write("m.circuit.toml", &flasher());
        // Rename every model line of the resistor pack to one nothing registers.
        let edited: String = text
            .lines()
            .map(|l| {
                if l.trim_start().starts_with("model = ") {
                    "model = \"rust:no-such-model\"".to_owned()
                } else {
                    l.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&pack, edited).unwrap();
        session_sim::open(&path).expect("opens");
        let Err(e) = SessionSim::start(DemoKind::Open, StartOptions::default()) else {
            panic!("an unregistered model must not build");
        };
        assert!(e.contains("R1") || e.contains("R2"), "{e}");
        assert!(e.contains("rust:no-such-model"), "{e}");
    }
}
