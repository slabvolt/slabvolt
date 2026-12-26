//! The part creator window: identity, pins, ratings, variants, licence
//! and a basic symbol, with undo/redo, autosave and validation.

use std::path::PathBuf;
use std::time::Instant;

use eframe::egui;
use slabvolt_parts::creator::{Mode, PIN_KINDS};

use crate::model_check::model_check;
use crate::session::{AUTOSAVE_INTERVAL, Session, VALIDATE_DEBOUNCE};

/// Editor panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pane {
    Identity,
    Pins,
    Ratings,
    Variants,
    Licence,
    Symbol,
    Source,
}

impl Pane {
    fn label(self) -> &'static str {
        match self {
            Self::Identity => "Identity",
            Self::Pins => "Pins",
            Self::Ratings => "Ratings",
            Self::Variants => "Variants",
            Self::Licence => "Licence",
            Self::Symbol => "Symbol",
            Self::Source => "part.toml",
        }
    }
}

/// The window state.
pub struct CreatorApp {
    session: Option<Session>,
    open_path: String,
    status: String,
    pane: Pane,
    last_edit: Option<Instant>,
    last_autosave: Instant,
    pending_open: Option<PathBuf>,
    source_edit: String,
    new_rating_key: String,
}

impl CreatorApp {
    /// Opens `path` if given.
    pub fn new(path: Option<PathBuf>) -> Self {
        let mut app = Self {
            session: None,
            open_path: path.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            status: "Open a pack folder to start.".into(),
            pane: Pane::Identity,
            last_edit: None,
            last_autosave: Instant::now(),
            pending_open: None,
            source_edit: String::new(),
            new_rating_key: String::new(),
        };
        if let Some(p) = path {
            app.open(&p);
        }
        app
    }

    fn open(&mut self, path: &std::path::Path) {
        match Session::open(path) {
            Ok(s) => {
                self.source_edit = s.doc.text().to_owned();
                self.status = format!("Opened {} ({} mode)", s.dir().display(), s.mode.name());
                self.session = Some(s);
            }
            Err(e) => self.status = format!("Cannot open {}: {e}", path.display()),
        }
    }

    fn request_open(&mut self, path: PathBuf) {
        if self.session.as_ref().is_some_and(|s| s.doc.is_dirty()) {
            self.pending_open = Some(path);
        } else {
            self.open(&path);
        }
    }
}

fn text_field(ui: &mut egui::Ui, label: &str, value: &mut String) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.text_edit_singleline(value).changed()
    })
    .inner
}

impl eframe::App for CreatorApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Keyboard: undo / redo / save.
        let (undo, redo, save) = ctx.input(|i| {
            let cmd = i.modifiers.command;
            (
                cmd && i.key_pressed(egui::Key::Z) && !i.modifiers.shift,
                cmd && (i.key_pressed(egui::Key::Y) || (i.key_pressed(egui::Key::Z) && i.modifiers.shift)),
                cmd && i.key_pressed(egui::Key::S),
            )
        });

        // Debounced validation and periodic autosave.
        if let Some(t) = self.last_edit
            && t.elapsed() >= VALIDATE_DEBOUNCE
        {
            if let Some(s) = &mut self.session {
                s.edited();
            }
            self.last_edit = None;
        }
        if self.last_autosave.elapsed() >= AUTOSAVE_INTERVAL {
            self.last_autosave = Instant::now();
            if let Some(s) = &mut self.session
                && let Err(e) = s.autosave()
            {
                self.status = format!("Autosave failed: {e}");
            }
        }
        ctx.request_repaint_after(AUTOSAVE_INTERVAL);

        if let Some(s) = &mut self.session {
            if undo && s.doc.undo() {
                s.edited();
                self.source_edit = s.doc.text().to_owned();
            }
            if redo && s.doc.redo() {
                s.edited();
                self.source_edit = s.doc.text().to_owned();
            }
            if save {
                self.status = match s.save() {
                    Ok(p) => format!("Saved {}", p.display()),
                    Err(e) => format!("Save refused: {}", e.join("; ")),
                };
            }
        }

        egui::Panel::top("pc-top").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Pack");
                let r = ui.text_edit_singleline(&mut self.open_path);
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Open").clicked() || enter {
                    self.request_open(PathBuf::from(self.open_path.clone()));
                }
                if let Some(s) = &mut self.session {
                    if ui.add_enabled(s.doc.can_undo(), egui::Button::new("Undo")).clicked() && s.doc.undo() {
                        s.edited();
                        self.source_edit = s.doc.text().to_owned();
                    }
                    if ui.add_enabled(s.doc.can_redo(), egui::Button::new("Redo")).clicked() && s.doc.redo() {
                        s.edited();
                        self.source_edit = s.doc.text().to_owned();
                    }
                    if ui.button("Save").clicked() {
                        self.status = match s.save() {
                            Ok(p) => format!("Saved {}", p.display()),
                            Err(e) => format!("Save refused: {}", e.join("; ")),
                        };
                    }
                    if ui.button("Check model").clicked() {
                        s.revalidate();
                        let mut lines = Vec::new();
                        model_check(s.dir(), &mut lines);
                        s.model_report = lines;
                    }
                    ui.separator();
                    let mut official = s.mode == Mode::Official;
                    if ui.checkbox(&mut official, "Official rules").changed() {
                        s.mode = if official { Mode::Official } else { Mode::Personal };
                        s.revalidate();
                    }
                    if s.doc.is_dirty() {
                        ui.label("unsaved changes");
                    }
                }
            });
            if let Some(s) = &self.session
                && s.official_library
            {
                ui.label("You are editing the official library. For experiments, copy it to a personal pack first.");
            }
            if let Some(p) = self.pending_open.clone() {
                ui.horizontal(|ui| {
                    ui.label("Unsaved changes. Open another pack anyway?");
                    if ui.button("Discard and open").clicked() {
                        self.pending_open = None;
                        self.open(&p);
                    }
                    if ui.button("Cancel").clicked() {
                        self.pending_open = None;
                    }
                });
            }
            if let Some(s) = &mut self.session
                && s.offered_autosave.is_some()
            {
                ui.horizontal(|ui| {
                    ui.label("An autosave newer than part.toml was found.");
                    if ui.button("Restore autosave").clicked() {
                        s.restore_autosave();
                        self.source_edit = s.doc.text().to_owned();
                    }
                    if ui.button("Discard autosave").clicked() {
                        s.discard_autosave();
                    }
                });
            }
        });

        egui::Panel::bottom("pc-status").show(ui, |ui| {
            ui.label(&self.status);
        });

        egui::Panel::right("pc-report").default_size(360.0).show(ui, |ui| {
            ui.heading("VALIDATION");
            if let Some(s) = &self.session {
                ui.label(format!("Mode: {}", s.mode.name()));
                if s.findings.is_empty() {
                    ui.label("No problems.");
                }
                egui::ScrollArea::vertical()
                    .id_salt("findings")
                    .max_height(260.0)
                    .show(ui, |ui| {
                        for f in &s.findings {
                            let tag = match f.severity {
                                slabvolt_parts::creator::Severity::Error => "error",
                                slabvolt_parts::creator::Severity::Warning => "warning",
                            };
                            ui.label(format!("{tag}: {}", f.message));
                        }
                    });
                ui.separator();
                ui.heading("CHECK MODEL");
                if s.model_report.is_empty() {
                    ui.label("Press Check model to run the C1 report.");
                }
                for l in &s.model_report {
                    ui.label(l);
                }
            }
        });

        egui::CentralPanel::default().show(ui, |ui| {
            let Some(s) = &mut self.session else {
                ui.label("No pack open.");
                return;
            };
            ui.horizontal(|ui| {
                for p in [
                    Pane::Identity,
                    Pane::Pins,
                    Pane::Ratings,
                    Pane::Variants,
                    Pane::Licence,
                    Pane::Symbol,
                    Pane::Source,
                ] {
                    ui.selectable_value(&mut self.pane, p, p.label());
                }
            });
            ui.separator();
            let mut changed = false;
            egui::ScrollArea::vertical().show(ui, |ui| match self.pane {
                Pane::Identity => {
                    for (label, key) in [
                        ("id", "id"),
                        ("name", "name"),
                        ("category", "category"),
                        ("datasheet", "datasheet"),
                        ("model", "model"),
                        ("verification", "verification"),
                    ] {
                        let mut v = s.doc.get_str(&["part", key]).unwrap_or_default();
                        if text_field(ui, label, &mut v) {
                            changed |= s.doc.set_str(&["part", key], &v).is_ok();
                        }
                    }
                }
                Pane::Pins => {
                    let pins = s.doc.pins();
                    egui::Grid::new("pins").striped(true).show(ui, |ui| {
                        ui.label("number");
                        ui.label("name");
                        ui.label("kind");
                        ui.label("");
                        ui.end_row();
                        for (i, (number, name, kind)) in pins.iter().enumerate() {
                            let mut n = number.clone();
                            if ui.text_edit_singleline(&mut n).changed() {
                                changed |= s.doc.set_pin(i, "number", &n).is_ok();
                            }
                            let mut nm = name.clone();
                            if ui.text_edit_singleline(&mut nm).changed() {
                                changed |= s.doc.set_pin(i, "name", &nm).is_ok();
                            }
                            let mut k = kind.clone();
                            egui::ComboBox::from_id_salt(("kind", i))
                                .selected_text(if k.is_empty() { "(none)".to_owned() } else { k.clone() })
                                .show_ui(ui, |ui| {
                                    for opt in PIN_KINDS {
                                        if ui.selectable_value(&mut k, opt.to_owned(), opt).changed() {
                                            changed |= s.doc.set_pin(i, "kind", &k).is_ok();
                                        }
                                    }
                                });
                            ui.horizontal(|ui| {
                                if ui.button("Up").clicked() {
                                    changed |= s.doc.move_pin(i, -1).is_ok();
                                }
                                if ui.button("Down").clicked() {
                                    changed |= s.doc.move_pin(i, 1).is_ok();
                                }
                                if ui.button("Remove").clicked() {
                                    changed |= s.doc.remove_pin(i).is_ok();
                                }
                            });
                            ui.end_row();
                        }
                    });
                    if ui.button("Add pin").clicked() {
                        let n = (pins.len() + 1).to_string();
                        changed |= s.doc.add_pin(&n, &format!("P{n}")).is_ok();
                    }
                    for f in &s.findings {
                        if f.message.starts_with("pin") || f.message.contains("[analog] pins") {
                            ui.label(format!("error: {}", f.message));
                        }
                    }
                }
                Pane::Ratings => {
                    ui.label("Values are raw SI numbers; write 10000.0, not 10k.");
                    for (key, value) in s.doc.ratings() {
                        let mut v = value.clone();
                        if text_field(ui, &key, &mut v) {
                            match s.doc.set_rating(&key, &v) {
                                Ok(()) => changed = true,
                                Err(e) => self.status = e,
                            }
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.label("new key");
                        ui.text_edit_singleline(&mut self.new_rating_key);
                        if ui.button("Add rating").clicked() && !self.new_rating_key.trim().is_empty() {
                            let key = self.new_rating_key.trim().to_owned();
                            match s.doc.set_rating(&key, "{ unit = \"V\" }") {
                                Ok(()) => changed = true,
                                Err(e) => self.status = e,
                            }
                            self.new_rating_key.clear();
                        }
                    });
                }
                Pane::Variants => {
                    let variants = s.doc.variants();
                    if variants.len() > 1 {
                        ui.label("More than one variant: a BOM buys the first unless the values differ.");
                    }
                    for (i, (label, mpn, manufacturer, footprint)) in variants.iter().enumerate() {
                        ui.group(|ui| {
                            for (field, value) in [
                                ("label", label),
                                ("mpn", mpn),
                                ("manufacturer", manufacturer),
                                ("footprint", footprint),
                            ] {
                                let mut v = value.clone();
                                if text_field(ui, field, &mut v) {
                                    changed |= s.doc.set_variant(i, field, &v).is_ok();
                                }
                            }
                        });
                    }
                }
                Pane::Licence => {
                    for key in ["data", "artwork"] {
                        let mut v = s.doc.get_str(&["license", key]).unwrap_or_default();
                        if text_field(ui, key, &mut v) {
                            changed |= s.doc.set_str(&["license", key], &v).is_ok();
                        }
                    }
                    ui.label(format!("Checked in {} mode.", s.mode.name()));
                    for key in ["url", "retrieved", "license", "sha256"] {
                        if let Some(v) = s.doc.get_str(&["model_source", key]) {
                            ui.label(format!("model_source.{key} = {v}"));
                        }
                    }
                    for f in &s.findings {
                        if f.message.starts_with("license") || f.message.starts_with("model_source") {
                            ui.label(format!("error: {}", f.message));
                        }
                    }
                }
                Pane::Symbol => {
                    for key in ["class", "title"] {
                        let mut v = s.doc.get_str(&["symbol", key]).unwrap_or_default();
                        if text_field(ui, key, &mut v) {
                            changed |= s.doc.set_str(&["symbol", key], &v).is_ok();
                        }
                    }
                    ui.label("Shapes stay as written in part.toml; edit them on the part.toml pane.");
                }
                Pane::Source => {
                    if ui.text_edit_multiline(&mut self.source_edit).changed() {
                        s.doc.replace_text(self.source_edit.clone());
                        changed = true;
                    }
                }
            });
            if changed {
                if self.pane != Pane::Source {
                    self.source_edit = s.doc.text().to_owned();
                }
                self.last_edit = Some(Instant::now());
            }
        });
    }
}
