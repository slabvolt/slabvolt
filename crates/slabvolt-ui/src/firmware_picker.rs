//! Firmware-file picker for firmware parts in the schematic editor (#171).
//!
//! A firmware part (today the ESP32-C3) takes an ELF (direct boot), an ESP
//! flash image (ROM boot, with a partition table) or a raw ROM image. The
//! choice is stored in the component's `[component.firmware]` table, so it is
//! saved, reloaded and run with the circuit. Paths are stored relative to the
//! circuit file with `/` separators, as the format requires; while the
//! circuit is unsaved an absolute path is kept in memory and rewritten to a
//! relative one on the first save.
//!
//! The format has no boot kind for raw ROM images yet (`BootKind::Image` is
//! proposed in `docs/design/z80-breadboard.md`), so a ROM image is stored with
//! `boot = "direct"` and recognised again by its bytes (not an ELF) or, when
//! the file is missing, by its extension (not `.elf`).

#[cfg_attr(not(feature = "gui"), allow(unused_imports))]
use std::path::{Component, Path, PathBuf};

#[cfg_attr(not(feature = "gui"), allow(unused_imports))]
use slabvolt_circuit::{BootKind, CircuitFile, FirmwareRef, spanned};

#[cfg_attr(not(feature = "gui"), allow(unused_imports))]
use crate::editor::{CircuitDocument, DocError, EditCommand};

/// Library part ids that run firmware.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
const FIRMWARE_PARTS: &[&str] = &[
    "espressif.esp32-c3",
    "generic.esp32-c3-supermini",
    "espressif.esp32-c3-devkitm-1",
];

/// Kind of firmware file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub(crate) enum FirmwareKind {
    /// An ELF loaded directly (`boot = "direct"`).
    Elf,
    /// An ESP flash app image booted through the mask ROM (`boot = "rom"`).
    FlashImage,
    /// A raw ROM image (for example a Z80 ROM).
    RomImage,
}

#[cfg_attr(not(feature = "gui"), allow(dead_code))]
impl FirmwareKind {
    /// Label shown in the picker.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Elf => "ELF",
            Self::FlashImage => "Flash image",
            Self::RomImage => "ROM image",
        }
    }

    /// All kinds in picker order.
    pub(crate) const ALL: [FirmwareKind; 3] = [Self::Elf, Self::FlashImage, Self::RomImage];
}

/// Whether library part `part_id` takes a firmware file.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub(crate) fn is_firmware_part(part_id: &str) -> bool {
    FIRMWARE_PARTS.iter().any(|p| p.eq_ignore_ascii_case(part_id))
}

#[cfg_attr(not(feature = "gui"), allow(dead_code))]
fn is_elf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x7fELF")
}

/// First byte of an ESP image header.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
const ESP_IMAGE_MAGIC: u8 = 0xE9;

/// The kind recorded for `fw`, using the file at `resolved` when it can be read.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub(crate) fn firmware_kind_of(fw: &FirmwareRef, resolved: Option<&Path>) -> FirmwareKind {
    if fw.boot == BootKind::Rom {
        return FirmwareKind::FlashImage;
    }
    let bytes = resolved.and_then(|p| std::fs::read(p).ok());
    match bytes {
        Some(b) if is_elf(&b) => FirmwareKind::Elf,
        Some(_) => FirmwareKind::RomImage,
        None => {
            let app = fw.app.get_ref().to_ascii_lowercase();
            if app.ends_with(".elf") {
                FirmwareKind::Elf
            } else {
                FirmwareKind::RomImage
            }
        }
    }
}

/// Resolve `input` (as typed or picked) to a file on disk.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
fn resolve_input(input: &str, doc_path: Option<&Path>) -> PathBuf {
    let p = Path::new(input);
    if p.is_absolute() {
        return p.to_owned();
    }
    match doc_path.and_then(Path::parent) {
        Some(dir) => dir.join(p),
        None => p.to_owned(),
    }
}

#[cfg_attr(not(feature = "gui"), allow(dead_code))]
fn read_firmware(refdes: &str, input: &str, full: &Path) -> Result<Vec<u8>, String> {
    if full.is_dir() {
        return Err(format!("{refdes}: firmware path '{input}' is a folder, not a file"));
    }
    std::fs::read(full).map_err(|e| format!("{refdes}: cannot read firmware '{input}': {e}"))
}

/// Lexically normalise `p` (drop `.`, resolve `..`).
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg_attr(not(feature = "gui"), allow(dead_code))]
fn absolute(p: &Path) -> PathBuf {
    normalize(&std::path::absolute(p).unwrap_or_else(|_| p.to_owned()))
}

/// `target` relative to directory `base`, with `/` separators.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
fn relative_posix(base: &Path, target: &Path) -> Option<String> {
    let base = absolute(base);
    let target = absolute(target);
    let b: Vec<_> = base.components().collect();
    let t: Vec<_> = target.components().collect();
    let common = b.iter().zip(&t).take_while(|(x, y)| x == y).count();
    if common == 0 {
        return None;
    }
    let mut parts: Vec<String> = vec!["..".to_owned(); b.len() - common];
    parts.extend(t[common..].iter().map(|c| c.as_os_str().to_string_lossy().into_owned()));
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// The path to store for `full`: relative to the saved circuit file, or the
/// absolute path (with `/`) while the circuit is unsaved.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
fn stored_path(full: &Path, doc_path: Option<&Path>) -> String {
    if let Some(dir) = doc_path.and_then(Path::parent)
        && let Some(rel) = relative_posix(dir, full)
    {
        return rel;
    }
    absolute(full).to_string_lossy().replace('\\', "/")
}

#[cfg_attr(not(feature = "gui"), allow(dead_code))]
fn sha256_hex(bytes: &[u8]) -> String {
    slabvolt_firmware::sha256(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Set `refdes`'s firmware from a path typed or picked in the editor.
///
/// `kind` forces the file kind; `None` detects it from the bytes (ELF magic,
/// ESP image magic `0xE9`, otherwise a raw ROM image). `partitions` is the
/// partition table for a flash image. Errors name the part and change nothing.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub(crate) fn set_firmware_from_path(
    doc: &mut CircuitDocument,
    refdes: &str,
    path: &str,
    kind: Option<FirmwareKind>,
    partitions: Option<&str>,
) -> Result<FirmwareKind, String> {
    let Some(comp) = doc
        .file
        .components
        .iter()
        .find(|c| c.reference().eq_ignore_ascii_case(refdes))
    else {
        return Err(format!("{refdes}: component not found"));
    };
    let refdes = comp.reference().to_owned();
    if !is_firmware_part(comp.part_id()) {
        return Err(format!("{refdes}: '{}' does not take firmware", comp.part_id()));
    }
    let input = path.trim();
    if input.is_empty() {
        return Err(format!("{refdes}: firmware path is empty"));
    }
    let doc_path = doc.path.clone();
    let full = resolve_input(input, doc_path.as_deref());
    let bytes = read_firmware(&refdes, input, &full)?;
    let kind = kind.unwrap_or_else(|| {
        if is_elf(&bytes) {
            FirmwareKind::Elf
        } else if bytes.first() == Some(&ESP_IMAGE_MAGIC) {
            FirmwareKind::FlashImage
        } else {
            FirmwareKind::RomImage
        }
    });
    match kind {
        FirmwareKind::Elf if !is_elf(&bytes) => {
            return Err(format!("{refdes}: '{input}' is not an ELF file"));
        }
        FirmwareKind::FlashImage | FirmwareKind::RomImage if is_elf(&bytes) => {
            return Err(format!(
                "{refdes}: '{input}' is an ELF file; choose ELF instead of {}",
                kind.label()
            ));
        }
        FirmwareKind::FlashImage if bytes.first() != Some(&ESP_IMAGE_MAGIC) => {
            return Err(format!(
                "{refdes}: '{input}' is not an ESP flash image (it does not start with 0xE9)"
            ));
        }
        _ => {}
    }

    let mut fw = FirmwareRef {
        app: spanned(stored_path(&full, doc_path.as_deref())),
        app_sha256: spanned(sha256_hex(&bytes)),
        boot: if kind == FirmwareKind::FlashImage {
            BootKind::Rom
        } else {
            BootKind::Direct
        },
        partitions: None,
        partitions_sha256: None,
        ready_text: comp.firmware.as_ref().and_then(|f| f.ready_text.clone()),
    };
    if kind == FirmwareKind::FlashImage {
        let Some(part_input) = partitions.map(str::trim).filter(|p| !p.is_empty()) else {
            return Err(format!(
                "{refdes}: a flash image boots through the ROM and needs a partition table (partitions.bin)"
            ));
        };
        let pfull = resolve_input(part_input, doc_path.as_deref());
        let pbytes = read_firmware(&refdes, part_input, &pfull).map_err(|e| format!("{e} (partition table)"))?;
        fw.partitions = Some(spanned(stored_path(&pfull, doc_path.as_deref())));
        fw.partitions_sha256 = Some(spanned(sha256_hex(&pbytes)));
    } else if kind == FirmwareKind::RomImage {
        fw.ready_text = None;
    }

    doc.apply(EditCommand::SetFirmware {
        refdes,
        firmware: Some(fw),
    })
    .map_err(|e: DocError| e.to_string())?;
    Ok(kind)
}

/// The stored firmware paths of `refdes`, as `(app, partitions)`.
#[cfg(feature = "gui")]
fn stored_firmware_paths(doc: &CircuitDocument, refdes: &str) -> (Option<String>, Option<String>) {
    let fw = doc
        .file
        .components
        .iter()
        .find(|c| c.reference().eq_ignore_ascii_case(refdes))
        .and_then(|c| c.firmware.as_ref());
    (
        fw.map(|f| f.app.get_ref().clone()),
        fw.and_then(|f| f.partitions.as_ref()).map(|p| p.get_ref().clone()),
    )
}

/// Clear `refdes`'s firmware.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub(crate) fn clear_firmware(doc: &mut CircuitDocument, refdes: &str) -> Result<(), String> {
    doc.apply(EditCommand::SetFirmware {
        refdes: refdes.to_owned(),
        firmware: None,
    })
    .map_err(|e| e.to_string())
}

/// Rewrite absolute firmware paths so they are relative to `circuit_path`.
/// Returns `None` when nothing changes.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub(crate) fn rebase_firmware_paths(file: &CircuitFile, circuit_path: &Path) -> Option<CircuitFile> {
    let dir = circuit_path.parent()?;
    let mut out = file.clone();
    let mut changed = false;
    let rebase = |p: &mut slabvolt_circuit::Spanned<String>| {
        let raw = p.get_ref().clone();
        if Path::new(&raw).is_absolute()
            && let Some(rel) = relative_posix(dir, Path::new(&raw))
        {
            *p = spanned(rel);
            return true;
        }
        false
    };
    for c in &mut out.components {
        if let Some(fw) = &mut c.firmware {
            changed |= rebase(&mut fw.app);
            if let Some(p) = &mut fw.partitions {
                changed |= rebase(p);
            }
        }
    }
    changed.then_some(out)
}

/// Whether `file` holds an absolute firmware path, which only an unsaved
/// circuit may do.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub(crate) fn has_absolute_firmware(file: &CircuitFile) -> bool {
    file.components.iter().filter_map(|c| c.firmware.as_ref()).any(|fw| {
        Path::new(fw.app.get_ref()).is_absolute()
            || fw
                .partitions
                .as_ref()
                .is_some_and(|p| Path::new(p.get_ref()).is_absolute())
    })
}

/// File dialog result: `(app path, partitions path)`.
#[cfg(all(feature = "gui", not(target_arch = "wasm32")))]
type Pick = (Option<PathBuf>, Option<PathBuf>);

/// Per-part picker state kept in egui memory.
#[cfg(feature = "gui")]
#[derive(Clone, Default)]
struct PickerState {
    refdes: String,
    /// Firmware paths the fields were last synced from (`app`, `partitions`).
    synced: (Option<String>, Option<String>),
    path: String,
    partitions: String,
    kind: Option<FirmwareKind>,
    error: Option<String>,
    status: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    pending: Option<std::sync::Arc<std::sync::Mutex<std::sync::mpsc::Receiver<Pick>>>>,
}

/// Open a firmware file dialog on its own thread so the UI keeps painting.
#[cfg(all(feature = "gui", not(target_arch = "wasm32")))]
fn pick_firmware_files(
    ctx: &egui::Context,
    dir: Option<PathBuf>,
    kind: Option<FirmwareKind>,
) -> std::io::Result<std::sync::mpsc::Receiver<Pick>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = ctx.clone();
    let run = move || {
        let mut dialog = rfd::FileDialog::new().set_title("Choose firmware");
        dialog = match kind {
            Some(FirmwareKind::Elf) => dialog.add_filter("ELF firmware", &["elf"]),
            Some(FirmwareKind::FlashImage) => dialog.add_filter("Flash image", &["bin"]),
            Some(FirmwareKind::RomImage) => dialog.add_filter("ROM image", &["bin", "rom"]),
            None => dialog.add_filter("Firmware (ELF, flash or ROM image)", &["elf", "bin", "rom"]),
        };
        dialog = dialog.add_filter("All files", &["*"]);
        if let Some(dir) = dir.filter(|d| d.is_dir()) {
            dialog = dialog.set_directory(dir);
        }
        let app = dialog.pick_file();
        // A flash image also needs its partition table.
        let partitions = if app.is_some() && kind == Some(FirmwareKind::FlashImage) {
            rfd::FileDialog::new()
                .set_title("Choose partition table")
                .add_filter("Partition table", &["bin"])
                .pick_file()
        } else {
            None
        };
        let _ = tx.send((app, partitions));
        ctx.request_repaint();
    };
    #[cfg(target_os = "macos")]
    run();
    #[cfg(not(target_os = "macos"))]
    std::thread::Builder::new().name("sv-pick-firmware".into()).spawn(run)?;
    Ok(rx)
}

/// Firmware section of the properties inspector for a firmware part (#171).
/// Errors are shown inline and name the part; nothing here blocks the UI.
#[cfg(feature = "gui")]
pub(crate) fn show_firmware_picker(ui: &mut egui::Ui, doc: &mut CircuitDocument, refdes: &str) {
    use egui::RichText;

    let Some(comp) = doc
        .file
        .components
        .iter()
        .find(|c| c.reference().eq_ignore_ascii_case(refdes))
    else {
        return;
    };
    if !is_firmware_part(comp.part_id()) {
        return;
    }
    let current = comp.firmware.clone();
    let pal = crate::theme::current(ui.ctx());
    let id = ui.make_persistent_id(("firmware_picker", refdes.to_ascii_lowercase()));
    let mut st: PickerState = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let stored = (
        current.as_ref().map(|f| f.app.get_ref().clone()),
        current
            .as_ref()
            .and_then(|f| f.partitions.as_ref())
            .map(|p| p.get_ref().clone()),
    );
    // Follow the document when the stored firmware changes elsewhere (undo,
    // redo, another document with the same ref) unless a dialog is open.
    #[cfg(not(target_arch = "wasm32"))]
    let dialog_open = st.pending.is_some();
    #[cfg(target_arch = "wasm32")]
    let dialog_open = false;
    if st.refdes != refdes || (st.synced != stored && !dialog_open) {
        st = PickerState {
            refdes: refdes.to_owned(),
            synced: stored.clone(),
            path: current.as_ref().map(|f| f.app.get_ref().clone()).unwrap_or_default(),
            partitions: current
                .as_ref()
                .and_then(|f| f.partitions.as_ref())
                .map(|p| p.get_ref().clone())
                .unwrap_or_default(),
            ..PickerState::default()
        };
    }

    // Collect a finished dialog pick.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(rx) = st.pending.clone() {
        let got = rx.lock().unwrap_or_else(|e| e.into_inner()).try_recv();
        match got {
            Ok((app, partitions)) => {
                st.pending = None;
                if let Some(app) = app {
                    st.path = app.display().to_string();
                    if let Some(p) = partitions {
                        st.partitions = p.display().to_string();
                    }
                    apply_pick(doc, refdes, &mut st);
                }
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => st.pending = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    ui.separator();
    ui.label(RichText::new("FIRMWARE").monospace().size(11.0).strong());
    #[cfg(not(target_arch = "wasm32"))]
    let doc_dir = doc.path.as_deref().and_then(Path::parent).map(Path::to_owned);
    match &current {
        Some(fw) => {
            let resolved = resolve_input(fw.app.get_ref(), doc.path.as_deref());
            let kind = firmware_kind_of(fw, Some(&resolved));
            ui.label(
                RichText::new(format!("{}: {}", kind.label(), fw.app.get_ref()))
                    .monospace()
                    .size(11.0),
            );
            if let Some(p) = &fw.partitions {
                ui.label(
                    RichText::new(format!("partitions: {}", p.get_ref()))
                        .monospace()
                        .size(11.0)
                        .weak(),
                );
            }
            if !resolved.is_file() {
                ui.label(
                    RichText::new(format!("{refdes}: firmware file '{}' was not found", fw.app.get_ref()))
                        .monospace()
                        .size(11.0)
                        .color(pal.warn),
                );
            }
        }
        None => {
            ui.label(
                RichText::new(format!("{refdes}: no firmware picked yet"))
                    .monospace()
                    .size(11.0)
                    .weak(),
            );
        }
    }

    ui.horizontal_wrapped(|ui| {
        for k in FirmwareKind::ALL {
            if ui.selectable_label(st.kind == Some(k), k.label()).clicked() {
                st.kind = if st.kind == Some(k) { None } else { Some(k) };
            }
        }
    });
    ui.label(
        RichText::new("Kind: pick one, or leave all off to detect it from the file")
            .monospace()
            .size(10.0)
            .weak(),
    );

    let mut apply = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new("PATH:").monospace().size(11.0));
        let resp = ui.add(
            egui::TextEdit::singleline(&mut st.path)
                .desired_width(120.0)
                .hint_text("firmware.elf"),
        );
        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            apply = true;
        }
    });
    let stored_flash = current.as_ref().is_some_and(|f| f.boot == BootKind::Rom);
    if st.kind == Some(FirmwareKind::FlashImage) || stored_flash || !st.partitions.is_empty() {
        ui.horizontal(|ui| {
            ui.label(RichText::new("PART:").monospace().size(11.0));
            let resp = ui.add(
                egui::TextEdit::singleline(&mut st.partitions)
                    .desired_width(120.0)
                    .hint_text("partitions.bin"),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                apply = true;
            }
        });
    }
    ui.horizontal_wrapped(|ui| {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let busy = st.pending.is_some();
            if ui
                .add_enabled(!busy, egui::Button::new("Browse..."))
                .on_hover_text("Pick an ELF, flash image or ROM image")
                .clicked()
            {
                match pick_firmware_files(ui.ctx(), doc_dir.clone(), st.kind) {
                    Ok(rx) => st.pending = Some(std::sync::Arc::new(std::sync::Mutex::new(rx))),
                    Err(e) => st.error = Some(format!("{refdes}: cannot open the file dialog: {e}")),
                }
            }
        }
        if ui.button("Set").clicked() {
            apply = true;
        }
        if current.is_some() && ui.button("Clear").clicked() {
            match clear_firmware(doc, refdes) {
                Ok(()) => {
                    st.error = None;
                    st.status = Some(format!("{refdes}: firmware cleared"));
                    st.path.clear();
                    st.partitions.clear();
                }
                Err(e) => st.error = Some(e),
            }
        }
    });
    if apply {
        apply_pick(doc, refdes, &mut st);
    }
    st.synced = stored_firmware_paths(doc, refdes);
    if doc.path.is_none() && has_absolute_firmware(&doc.file) {
        ui.label(
            RichText::new("Saved relative to the circuit file on the first Save")
                .monospace()
                .size(10.0)
                .weak(),
        );
    }
    if let Some(e) = &st.error {
        ui.label(RichText::new(e).monospace().size(11.0).color(pal.warn));
    } else if let Some(s) = &st.status {
        ui.label(RichText::new(s).monospace().size(11.0).weak());
    }
    ui.data_mut(|d| d.insert_temp(id, st));
}

#[cfg(feature = "gui")]
fn apply_pick(doc: &mut CircuitDocument, refdes: &str, st: &mut PickerState) {
    let partitions = Some(st.partitions.as_str()).filter(|p| !p.trim().is_empty());
    match set_firmware_from_path(doc, refdes, &st.path, st.kind, partitions) {
        Ok(kind) => {
            st.error = None;
            st.status = Some(format!("{refdes}: {} set", kind.label()));
            // Show the stored (relative) path.
            if let Some(fw) = doc
                .file
                .components
                .iter()
                .find(|c| c.reference().eq_ignore_ascii_case(refdes))
                .and_then(|c| c.firmware.as_ref())
            {
                st.path = fw.app.get_ref().clone();
                st.partitions = fw.partitions.as_ref().map(|p| p.get_ref().clone()).unwrap_or_default();
            }
        }
        Err(e) => {
            if e.contains("partition table") {
                st.kind = Some(FirmwareKind::FlashImage);
            }
            st.status = None;
            st.error = Some(e);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use slabvolt_circuit::{BootKind, parse};

    use super::*;
    use crate::editor::{CircuitDocument, EditorState, catalog};

    fn repo() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn blink_elf() -> PathBuf {
        repo().join("firmware/esp32c3-blink-1hz/blink_1hz.elf")
    }

    fn dimmer_bin() -> PathBuf {
        repo().join("firmware/esp32c3-esp-hal-adc-pwm/pot_dimmer.bin")
    }

    fn partitions_bin() -> PathBuf {
        repo().join("firmware/esp32c3-esp-hal-adc-pwm/partitions.bin")
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("sv-fw171-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("scratch dir");
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A saved, empty circuit with an ESP32-C3 placed from the palette.
    fn place(doc: &mut CircuitDocument, ed: &mut EditorState, id: &str, at: [f32; 2]) -> String {
        ed.arm_place(id);
        ed.place_at(doc, catalog(), at)
            .unwrap_or_else(|e| panic!("place {id}: {e}"))
    }

    fn doc_with_c3(dir: &Path) -> (CircuitDocument, String) {
        let mut doc = CircuitDocument::new_empty();
        doc.save_to_path(&dir.join("board.circuit.toml")).expect("save empty");
        let r = place(
            &mut doc,
            &mut EditorState::default(),
            "espressif.esp32-c3",
            [40.0, 40.0],
        );
        (doc, r)
    }

    /// The blink circuit built in the editor: ESP32-C3, 330 ohm, LED, PSU and ground.
    #[cfg(feature = "gui")]
    fn blink_in_editor(dir: &Path) -> (CircuitDocument, String) {
        use crate::editor::{EditCommand, PinRef};
        let (mut doc, u1) = doc_with_c3(dir);
        let mut ed = EditorState::default();
        let r1 = place(&mut doc, &mut ed, "generic.resistor", [240.0, 80.0]);
        let d1 = place(&mut doc, &mut ed, "generic.led-red-0603", [320.0, 80.0]);
        let psu = place(&mut doc, &mut ed, "bench.psu", [40.0, 300.0]);
        doc.apply(EditCommand::RenameComponent {
            old: psu,
            new: "PSU".to_owned(),
        })
        .expect("rename supply to PSU");
        let psu = "PSU".to_owned();
        let gnd = place(&mut doc, &mut ed, "symbol.ground", [200.0, 360.0]);
        let wire = |doc: &mut CircuitDocument, a: (&str, &str), b: (&str, &str)| {
            doc.apply(EditCommand::ConnectPins {
                from: PinRef::new(a.0, a.1),
                to: PinRef::new(b.0, b.1),
                waypoints: Vec::new(),
            })
            .unwrap_or_else(|e| panic!("wire {a:?} {b:?}: {e}"));
        };
        wire(&mut doc, (&u1, "GPIO8"), (&r1, "1"));
        wire(&mut doc, (&r1, "2"), (&d1, "A"));
        wire(&mut doc, (&u1, "3V3"), (&psu, "+"));
        wire(&mut doc, (&u1, "GND"), (&d1, "K"));
        wire(&mut doc, (&u1, "GND"), (&psu, "-"));
        wire(&mut doc, (&u1, "GND"), (&gnd, "1"));
        // Unused GPIOs are deliberately left open, as the editor records them.
        let wired = ["GPIO8", "3V3", "GND"];
        let c = doc
            .file
            .components
            .iter_mut()
            .find(|c| c.reference() == u1)
            .expect("U1");
        let open: Vec<String> = c
            .schematic
            .iter()
            .flat_map(|s| &s.pins)
            .map(|p| p.pin.get_ref().clone())
            .filter(|p| !wired.contains(&p.as_str()))
            .collect();
        c.nc = open.into_iter().map(slabvolt_circuit::spanned).collect();
        doc.file
            .nets
            .retain(|n| n.pins.len() != 1 || n.kind == slabvolt_circuit::NetKind::Ground);
        (doc, u1)
    }

    #[test]
    fn esp32_c3_is_a_placeable_firmware_part() {
        let cat = catalog();
        assert!(cat.by_id("espressif.esp32-c3").is_some(), "ESP32-C3 is in the palette");
        assert!(is_firmware_part("espressif.esp32-c3"));
        assert!(!is_firmware_part("generic.resistor"));
        let dir = Scratch::new("place");
        let (doc, r) = doc_with_c3(&dir.0);
        assert_eq!(r, "U1");
        let c = doc.file.components.iter().find(|c| c.reference() == "U1").expect("U1");
        assert!(c.firmware.is_none(), "placed without firmware until one is picked");
        // Synthesised pins use pin names, so wires and checks resolve them.
        let pins = &c.schematic.as_ref().expect("schematic").pins;
        assert!(pins.iter().any(|p| p.pin.get_ref() == "GPIO8"), "{pins:?}");
        assert!(pins.iter().any(|p| p.pin.get_ref() == "3V3"));
    }

    #[test]
    fn elf_pick_is_stored_as_direct_boot_with_hash_and_relative_path() {
        let dir = Scratch::new("elf");
        std::fs::copy(blink_elf(), dir.0.join("blink.elf")).unwrap();
        let (mut doc, r) = doc_with_c3(&dir.0);
        let kind = set_firmware_from_path(&mut doc, &r, "blink.elf", None, None).expect("set elf");
        assert_eq!(kind, FirmwareKind::Elf);
        let fw = doc.file.components[0].firmware.clone().expect("firmware");
        assert_eq!(fw.app.get_ref(), "blink.elf");
        assert_eq!(fw.boot, BootKind::Direct);
        assert_eq!(
            fw.app_sha256.get_ref(),
            "b550b317b2d64ec099d8f3de4bfbf1260c34b58d20a9667fcfeda97c6ed3c79f"
        );
        // An absolute pick is stored relative to the circuit file, with '/'.
        let abs = dir.0.join("blink.elf");
        set_firmware_from_path(&mut doc, &r, &abs.display().to_string(), None, None).expect("absolute");
        let fw = doc.file.components[0].firmware.clone().expect("firmware");
        assert_eq!(fw.app.get_ref(), "blink.elf");
        assert!(doc.undo(), "setting firmware is undoable");
    }

    #[test]
    fn flash_image_pick_is_stored_as_rom_boot_with_partitions() {
        let dir = Scratch::new("flash");
        std::fs::copy(dimmer_bin(), dir.0.join("app.bin")).unwrap();
        std::fs::copy(partitions_bin(), dir.0.join("partitions.bin")).unwrap();
        let (mut doc, r) = doc_with_c3(&dir.0);
        let kind = set_firmware_from_path(&mut doc, &r, "app.bin", None, Some("partitions.bin")).expect("set flash");
        assert_eq!(kind, FirmwareKind::FlashImage);
        let fw = doc.file.components[0].firmware.clone().expect("firmware");
        assert_eq!(fw.boot, BootKind::Rom);
        assert_eq!(
            fw.partitions.as_ref().map(|p| p.get_ref().as_str()),
            Some("partitions.bin")
        );
        assert!(fw.partitions_sha256.is_some());
        assert_eq!(
            firmware_kind_of(&fw, Some(&dir.0.join("app.bin"))),
            FirmwareKind::FlashImage
        );

        // Without a partition table the flash image is refused, naming the part.
        let e = set_firmware_from_path(&mut doc, &r, "app.bin", Some(FirmwareKind::FlashImage), None).unwrap_err();
        assert!(e.contains("U1") && e.contains("partition"), "{e}");
    }

    #[test]
    fn rom_image_pick_is_kept_as_a_rom_image() {
        let dir = Scratch::new("rom");
        std::fs::write(dir.0.join("stage2.bin"), [0x00, 0x00, 0x00, 0xc3, 0x18, 0xfe]).unwrap();
        let (mut doc, r) = doc_with_c3(&dir.0);
        let kind = set_firmware_from_path(&mut doc, &r, "stage2.bin", Some(FirmwareKind::RomImage), None)
            .expect("set rom image");
        assert_eq!(kind, FirmwareKind::RomImage);
        let fw = doc.file.components[0].firmware.clone().expect("firmware");
        assert_eq!(fw.app.get_ref(), "stage2.bin");
        assert_eq!(
            firmware_kind_of(&fw, Some(&dir.0.join("stage2.bin"))),
            FirmwareKind::RomImage
        );
        // Saved and reloaded, the kind is still a ROM image.
        doc.save().expect("save");
        let back = CircuitDocument::open_from_path(&dir.0.join("board.circuit.toml")).expect("reload");
        let fw = back.file.components[0].firmware.clone().expect("firmware");
        assert_eq!(
            firmware_kind_of(&fw, Some(&dir.0.join("stage2.bin"))),
            FirmwareKind::RomImage
        );
    }

    #[test]
    fn validation_errors_name_the_part_and_leave_the_document_unchanged() {
        let dir = Scratch::new("errors");
        let (mut doc, r) = doc_with_c3(&dir.0);
        let before = doc.save_canonical();

        let e = set_firmware_from_path(&mut doc, &r, "", None, None).unwrap_err();
        assert!(e.contains("U1") && e.contains("empty"), "{e}");

        let e = set_firmware_from_path(&mut doc, &r, "missing.elf", None, None).unwrap_err();
        assert!(e.contains("U1") && e.contains("missing.elf"), "{e}");

        std::fs::write(dir.0.join("notes.txt"), b"hello, not firmware").unwrap();
        let e = set_firmware_from_path(&mut doc, &r, "notes.txt", Some(FirmwareKind::Elf), None).unwrap_err();
        assert!(e.contains("U1") && e.contains("ELF"), "{e}");

        // A resistor takes no firmware.
        let mut ed = EditorState::default();
        ed.arm_place("generic.resistor");
        let rr = ed.place_at(&mut doc, catalog(), [200.0, 40.0]).expect("R1");
        let before = if before.is_empty() {
            before
        } else {
            doc.save_canonical()
        };
        let e = set_firmware_from_path(&mut doc, &rr, "blink.elf", None, None).unwrap_err();
        assert!(e.contains(&rr) && e.contains("firmware"), "{e}");
        assert_eq!(doc.save_canonical(), before);
    }

    #[test]
    fn unsaved_circuit_keeps_the_absolute_path_until_it_is_saved() {
        let dir = Scratch::new("unsaved");
        std::fs::copy(blink_elf(), dir.0.join("blink.elf")).unwrap();
        let mut doc = CircuitDocument::new_empty();
        let mut ed = EditorState::default();
        ed.arm_place("espressif.esp32-c3");
        let r = ed.place_at(&mut doc, catalog(), [40.0, 40.0]).expect("place");
        let abs = dir.0.join("blink.elf");
        set_firmware_from_path(&mut doc, &r, &abs.display().to_string(), None, None).expect("set");
        let fw = doc.file.components[0].firmware.clone().expect("firmware");
        assert!(Path::new(fw.app.get_ref()).is_absolute(), "{}", fw.app.get_ref());

        let target = dir.0.join("sub").join("board.circuit.toml");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        doc.save_to_path(&target).expect("save as");
        let text = std::fs::read_to_string(&target).unwrap();
        assert!(text.contains("app = \"../blink.elf\""), "{text}");
        parse(&text).expect("saved file validates");
        // The in-memory document matches what was written.
        assert_eq!(doc.save_canonical(), text);
    }

    #[cfg(feature = "gui")]
    #[test]
    fn saved_circuit_reloads_and_runs_the_picked_elf_without_esp_roms() {
        let dir = Scratch::new("run");
        std::fs::copy(blink_elf(), dir.0.join("blink.elf")).unwrap();
        let (mut doc, r) = blink_in_editor(&dir.0);
        set_firmware_from_path(&mut doc, &r, "blink.elf", None, None).expect("set elf");
        doc.save().expect("save");

        let path = dir.0.join("board.circuit.toml");
        let back = CircuitDocument::open_from_path(&path).expect("reload");
        let fw = back
            .file
            .components
            .iter()
            .find(|c| c.reference() == r)
            .and_then(|c| c.firmware.clone())
            .expect("firmware survives reload");
        assert_eq!(fw.app.get_ref(), "blink.elf");

        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::session_sim::open(&path).expect("opens the saved circuit");
        let mut sim = crate::session_sim::SessionSim::start(
            crate::kind::DemoKind::Open,
            crate::session_sim::StartOptions::default(),
        )
        .expect("builds");
        for i in 1..=20 {
            sim.advance(f64::from(i) * 0.05).expect("runs the picked firmware");
        }
    }

    #[cfg(feature = "gui")]
    #[test]
    fn unsaved_circuit_runs_firmware_picked_by_absolute_path() {
        let dir = Scratch::new("unsaved-run");
        std::fs::copy(blink_elf(), dir.0.join("blink.elf")).unwrap();
        let (doc, r) = blink_in_editor(&dir.0);
        // Make it unsaved again, as a new circuit is before its first Save.
        let mut doc = CircuitDocument::from_file(doc.file.clone(), None);
        let abs = dir.0.join("blink.elf");
        set_firmware_from_path(&mut doc, &r, &abs.display().to_string(), None, None).expect("set elf");
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::session_sim::open_document(doc.file.clone(), None).expect("opens unsaved document");
        let src = doc.save_canonical();
        let mut sim = crate::session_sim::SessionSim::start_document(
            crate::kind::DemoKind::Open,
            &doc.file,
            &src,
            None,
            crate::session_sim::StartOptions::default(),
        )
        .expect("builds the unsaved circuit with its picked firmware");
        for i in 1..=20 {
            sim.advance(f64::from(i) * 0.05).expect("runs");
        }
    }
}
