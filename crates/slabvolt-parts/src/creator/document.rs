// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pack templates, canonical formatting and a comment-preserving editing
//! document used by `slabvolt part` and the desktop part creator.

use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item};

use super::{OFFICIAL_LICENSE, pack_dir, toml_string};
use crate::parse_part;

/// What kind of part a new pack starts as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Template {
    /// A two-pin resistor.
    Resistor,
    /// A two-pin capacitor.
    Capacitor,
    /// A two-pin LED.
    Led,
    /// A generic multi-pin IC drawn as a box, with a Rust model.
    Ic,
}

impl Template {
    /// Parses `resistor`, `capacitor`, `led` or `ic`.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "resistor" => Some(Self::Resistor),
            "capacitor" => Some(Self::Capacitor),
            "led" => Some(Self::Led),
            "ic" => Some(Self::Ic),
            _ => None,
        }
    }
}

/// Options for [`new_pack`].
#[derive(Debug, Clone)]
pub struct NewPack {
    /// `[part] id`.
    pub id: String,
    /// `[part] name` (defaults to the id).
    pub name: Option<String>,
    /// `[part] category`.
    pub category: Option<String>,
    /// Starting template.
    pub template: Template,
    /// Licence written to `[license]` (CC-BY-SA-4.0 for official packs).
    pub license: String,
}

/// The `part.toml` text of a new pack.
pub fn new_pack(opts: &NewPack) -> String {
    let name = opts.name.clone().unwrap_or_else(|| opts.id.clone());
    let (category, model, caps, pins, analog, symbol) = match opts.template {
        Template::Resistor => (
            "passive/resistor",
            "rust:resistor",
            "analog.primitive",
            vec![("1", "1", "passive"), ("2", "2", "passive")],
            "kind = \"resistor\"\npins = [\"1\", \"2\"]\nparams = { resistance = { typ = 1000.0, tol = 0.01, unit = \"ohm\" } }\n",
            "class = \"resistor\"\nframe = \"body\"\nbody = [0.0, 0.0, 24.0, 48.0]\n[[symbol.anchor]]\npin = \"1\"\nat = [12.0, 0.0]\ndir = \"N\"\n[[symbol.anchor]]\npin = \"2\"\nat = [12.0, 48.0]\ndir = \"S\"\n[[symbol.shape]]\nkind = \"zigzag\"\nsegments = 6\namplitude = 6.0\nstroke = { role = \"wire\" }\n",
        ),
        Template::Capacitor => (
            "passive/capacitor",
            "rust:capacitor",
            "analog.primitive",
            vec![("1", "1", "passive"), ("2", "2", "passive")],
            "kind = \"capacitor\"\npins = [\"1\", \"2\"]\nparams = { capacitance = { typ = 100e-9, tol = 0.1, unit = \"F\" } }\n",
            "class = \"capacitor\"\nframe = \"body\"\nbody = [0.0, 0.0, 24.0, 24.0]\n[[symbol.anchor]]\npin = \"1\"\nat = [12.0, 0.0]\ndir = \"N\"\n[[symbol.anchor]]\npin = \"2\"\nat = [12.0, 24.0]\ndir = \"S\"\n",
        ),
        Template::Led => (
            "optoelectronic/led",
            "rust:led",
            "analog.primitive",
            vec![("1", "A", "passive"), ("2", "K", "passive")],
            "kind = \"led\"\npins = [\"A\", \"K\"]\nparams = { vf = 2.0, wavelength = 625e-9 }\n",
            "class = \"led\"\nframe = \"pins\"\naxis = [\"A\", \"K\"]\nbody = [0.0, 0.0, 24.0, 24.0]\n[[symbol.anchor]]\npin = \"A\"\nat = [0.0, 12.0]\ndir = \"W\"\n[[symbol.anchor]]\npin = \"K\"\nat = [24.0, 12.0]\ndir = \"E\"\n",
        ),
        Template::Ic => (
            "ic/other",
            "rust:none",
            "rust.model",
            vec![("1", "P1", "passive"), ("2", "P2", "passive")],
            "",
            "class = \"box\"\nbody = [0.0, 0.0, 80.0, 60.0]\n",
        ),
    };
    let category = opts.category.clone().unwrap_or_else(|| category.to_owned());
    let mut s = String::new();
    s.push_str("# Created by the Slabvolt part creator. Fill in the pins, cited ratings and variants.\n");
    s.push_str("format = 1\n\n[part]\n");
    s.push_str(&format!("id = {}\n", toml_string(&opts.id)));
    s.push_str(&format!("name = {}\n", toml_string(&name)));
    s.push_str(&format!("category = {}\n", toml_string(&category)));
    s.push_str(&format!("model = {}\n", toml_string(model)));
    s.push_str("verification = \"community\"\napi = 1\n");
    s.push_str(&format!("capabilities = [\"{caps}\", \"symbol.schematic\"]\n"));
    for (number, pname, kind) in pins {
        s.push_str(&format!(
            "\n[[pin]]\nnumber = \"{number}\"\nname = \"{pname}\"\nkind = \"{kind}\"\n"
        ));
    }
    if !analog.is_empty() {
        s.push_str("\n[analog]\n");
        s.push_str(analog);
    }
    s.push_str(&format!(
        "\n[license]\ndata = {}\nartwork = {}\n",
        toml_string(&opts.license),
        toml_string(&opts.license)
    ));
    s.push_str("\n[symbol]\n");
    s.push_str(symbol);
    s
}

/// Canonical text of a `part.toml`: line endings normalised to LF and a
/// single trailing newline. Comments, key order and pin order are kept,
/// so formatting an official pack never churns it.
///
/// # Errors
/// When `src` does not parse as a part.
pub fn format_part(src: &str) -> Result<String, String> {
    parse_part(src).map_err(|e| e.to_string())?;
    let mut out = src.replace("\r\n", "\n");
    while out.ends_with('\n') {
        out.pop();
    }
    out.push('\n');
    Ok(out)
}

/// One editable pack: the `part.toml` text plus undo and redo history.
/// Edits go through `toml_edit`, so comments and ordering survive.
#[derive(Debug, Clone)]
pub struct PackDocument {
    dir: PathBuf,
    text: String,
    saved: String,
    undo: Vec<String>,
    redo: Vec<String>,
}

impl PackDocument {
    /// Opens the pack in `dir` (a folder or its `part.toml`).
    ///
    /// # Errors
    /// When `part.toml` cannot be read.
    pub fn open(dir: &Path) -> Result<Self, String> {
        let dir = pack_dir(dir);
        let path = dir.join("part.toml");
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self {
            dir,
            saved: text.clone(),
            text,
            undo: Vec::new(),
            redo: Vec::new(),
        })
    }

    /// A document from text, for a pack not yet on disk.
    pub fn from_text(dir: &Path, text: String) -> Self {
        Self {
            dir: dir.to_path_buf(),
            saved: String::new(),
            text,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    /// The pack folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Current `part.toml` text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether the text differs from what was last saved or opened.
    pub fn is_dirty(&self) -> bool {
        self.text != self.saved
    }

    /// Whether an undo is available.
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Whether a redo is available.
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn commit(&mut self, new_text: String) {
        if new_text != self.text {
            self.undo.push(std::mem::replace(&mut self.text, new_text));
            self.redo.clear();
        }
    }

    /// Replaces the whole text as one undo step (for example an import).
    pub fn replace_text(&mut self, text: String) {
        self.commit(text);
    }

    /// Undoes the last edit.
    pub fn undo(&mut self) -> bool {
        match self.undo.pop() {
            Some(prev) => {
                self.redo.push(std::mem::replace(&mut self.text, prev));
                true
            }
            None => false,
        }
    }

    /// Redoes the last undone edit.
    pub fn redo(&mut self) -> bool {
        match self.redo.pop() {
            Some(next) => {
                self.undo.push(std::mem::replace(&mut self.text, next));
                true
            }
            None => false,
        }
    }

    fn doc(&self) -> Result<DocumentMut, String> {
        self.text.parse::<DocumentMut>().map_err(|e| format!("part.toml: {e}"))
    }

    /// Reads a string value at `path` (tables, then key).
    pub fn get_str(&self, path: &[&str]) -> Option<String> {
        let doc = self.doc().ok()?;
        let mut item: &Item = doc.as_item();
        for key in path {
            item = item.get(key)?;
        }
        item.as_str().map(str::to_owned)
    }

    /// Sets a string value at `path`, creating intermediate tables.
    ///
    /// # Errors
    /// When the current text is not valid TOML.
    pub fn set_str(&mut self, path: &[&str], value: &str) -> Result<(), String> {
        let mut doc = self.doc()?;
        let Some((last, parents)) = path.split_last() else {
            return Err("empty field path".into());
        };
        let mut table = doc.as_table_mut();
        for key in parents {
            let entry = table.entry(key).or_insert_with(|| Item::Table(toml_edit::Table::new()));
            table = entry
                .as_table_mut()
                .ok_or_else(|| format!("'{}' is not a table", path.join(".")))?;
        }
        match table.get_mut(last) {
            Some(Item::Value(v)) => {
                let decor = v.decor().clone();
                let mut nv = toml_edit::Value::from(value);
                *nv.decor_mut() = decor;
                *v = nv;
            }
            _ => {
                table.insert(last, toml_edit::value(value));
            }
        }
        self.commit(doc.to_string());
        Ok(())
    }

    /// The `[[pin]]` rows as `(number, name, kind)`.
    pub fn pins(&self) -> Vec<(String, String, String)> {
        let Ok(doc) = self.doc() else { return Vec::new() };
        doc.get("pin")
            .and_then(Item::as_array_of_tables)
            .map(|a| {
                a.iter()
                    .map(|t| {
                        let s = |k: &str| t.get(k).and_then(Item::as_str).unwrap_or("").to_owned();
                        (s("number"), s("name"), s("kind"))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Sets one field (`number`, `name` or `kind`) of pin `index`.
    ///
    /// # Errors
    /// When the text is not TOML or the pin does not exist.
    pub fn set_pin(&mut self, index: usize, field: &str, value: &str) -> Result<(), String> {
        let mut doc = self.doc()?;
        let pins = doc
            .get_mut("pin")
            .and_then(Item::as_array_of_tables_mut)
            .ok_or("the pack has no [[pin]]")?;
        let pin = pins
            .get_mut(index)
            .ok_or_else(|| format!("pin {} does not exist", index + 1))?;
        if value.is_empty() && field == "kind" {
            pin.remove(field);
        } else {
            pin.insert(field, toml_edit::value(value));
        }
        self.commit(doc.to_string());
        Ok(())
    }

    /// Moves pin `index` by `delta` rows (-1 up, +1 down) as one undo step.
    ///
    /// # Errors
    /// When the move would leave the table.
    pub fn move_pin(&mut self, index: usize, delta: isize) -> Result<(), String> {
        let mut doc = self.doc()?;
        let pins = doc
            .get_mut("pin")
            .and_then(Item::as_array_of_tables_mut)
            .ok_or("the pack has no [[pin]]")?;
        let target = index as isize + delta;
        if target < 0 || target as usize >= pins.len() {
            return Err(format!("pin {} cannot move further", index + 1));
        }
        let target = target as usize;
        // Swap the contents but keep each table's document position, so
        // the rows really change places in the written text.
        let mut tables: Vec<toml_edit::Table> = pins.iter().cloned().collect();
        let pos_a = tables[index].position();
        let pos_b = tables[target].position();
        tables.swap(index, target);
        tables[index].set_position(pos_a);
        tables[target].set_position(pos_b);
        let mut rebuilt = toml_edit::ArrayOfTables::new();
        for t in tables {
            rebuilt.push(t);
        }
        doc.insert("pin", Item::ArrayOfTables(rebuilt));
        self.commit(doc.to_string());
        Ok(())
    }

    /// Appends a pin.
    ///
    /// # Errors
    /// When the text is not TOML.
    pub fn add_pin(&mut self, number: &str, name: &str) -> Result<(), String> {
        let mut doc = self.doc()?;
        let pins = doc
            .entry("pin")
            .or_insert_with(|| Item::ArrayOfTables(toml_edit::ArrayOfTables::new()))
            .as_array_of_tables_mut()
            .ok_or("'pin' is not an array of tables")?;
        let mut t = toml_edit::Table::new();
        t.insert("number", toml_edit::value(number));
        t.insert("name", toml_edit::value(name));
        pins.push(t);
        self.commit(doc.to_string());
        Ok(())
    }

    /// Removes pin `index`.
    ///
    /// # Errors
    /// When the pin does not exist.
    pub fn remove_pin(&mut self, index: usize) -> Result<(), String> {
        let mut doc = self.doc()?;
        let pins = doc
            .get_mut("pin")
            .and_then(Item::as_array_of_tables_mut)
            .ok_or("the pack has no [[pin]]")?;
        if index >= pins.len() {
            return Err(format!("pin {} does not exist", index + 1));
        }
        pins.remove(index);
        self.commit(doc.to_string());
        Ok(())
    }

    /// Rows of `[[variant]]` as `(label, mpn, manufacturer, footprint)`.
    pub fn variants(&self) -> Vec<(String, String, String, String)> {
        let Ok(doc) = self.doc() else { return Vec::new() };
        doc.get("variant")
            .and_then(Item::as_array_of_tables)
            .map(|a| {
                a.iter()
                    .map(|t| {
                        let s = |k: &str| t.get(k).and_then(Item::as_str).unwrap_or("").to_owned();
                        (s("label"), s("mpn"), s("manufacturer"), s("footprint"))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Sets one string field of variant `index`.
    ///
    /// # Errors
    /// When the variant does not exist.
    pub fn set_variant(&mut self, index: usize, field: &str, value: &str) -> Result<(), String> {
        let mut doc = self.doc()?;
        let vs = doc
            .get_mut("variant")
            .and_then(Item::as_array_of_tables_mut)
            .ok_or("the pack has no [[variant]]")?;
        let v = vs
            .get_mut(index)
            .ok_or_else(|| format!("variant {} does not exist", index + 1))?;
        if value.is_empty() && field == "footprint" {
            v.remove(field);
        } else {
            v.insert(field, toml_edit::value(value));
        }
        self.commit(doc.to_string());
        Ok(())
    }

    /// `[electrical]` keys with their value rendered as TOML.
    pub fn ratings(&self) -> Vec<(String, String)> {
        let Ok(doc) = self.doc() else { return Vec::new() };
        doc.get("electrical")
            .and_then(Item::as_table_like)
            .map(|t| {
                t.iter()
                    .map(|(k, v)| (k.to_owned(), v.to_string().trim().to_owned()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Sets `[electrical] key` from TOML value text such as
    /// `{ typ = 3.3, unit = "V", note = "..." }`.
    ///
    /// # Errors
    /// When `value` is not a TOML value; the message names the key.
    pub fn set_rating(&mut self, key: &str, value: &str) -> Result<(), String> {
        let parsed: toml_edit::Value = value
            .parse()
            .map_err(|e| format!("[electrical] {key}: {value:?} is not a TOML value: {e}"))?;
        let mut doc = self.doc()?;
        let table = doc
            .entry("electrical")
            .or_insert_with(|| Item::Table(toml_edit::Table::new()))
            .as_table_like_mut()
            .ok_or("[electrical] is not a table")?;
        table.insert(key, Item::Value(parsed));
        self.commit(doc.to_string());
        Ok(())
    }

    /// The autosave sibling of `part.toml`.
    pub fn autosave_path(&self) -> PathBuf {
        self.dir.join("part.toml.autosave")
    }

    /// Writes the autosave sibling while dirty. Never writes `part.toml`.
    ///
    /// # Errors
    /// When the autosave cannot be written.
    pub fn autosave(&self) -> Result<Option<PathBuf>, String> {
        if !self.is_dirty() {
            return Ok(None);
        }
        let path = self.autosave_path();
        std::fs::write(&path, &self.text).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Some(path))
    }

    /// An autosave that differs from the file on disk, if any.
    pub fn pending_autosave(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.autosave_path()).ok()?;
        (text != self.text).then_some(text)
    }

    /// Restores the autosave as one undo step.
    pub fn restore_autosave(&mut self) -> bool {
        match self.pending_autosave() {
            Some(text) => {
                self.commit(text);
                true
            }
            None => false,
        }
    }

    /// Saves `part.toml`. The caller decides whether validation allows it.
    ///
    /// # Errors
    /// When the file cannot be written.
    pub fn save(&mut self) -> Result<PathBuf, String> {
        let path = self.dir.join("part.toml");
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        std::fs::write(&path, &self.text).map_err(|e| format!("{}: {e}", path.display()))?;
        self.saved = self.text.clone();
        let _ = std::fs::remove_file(self.autosave_path());
        Ok(path)
    }

    /// Marks the current text as saved (after an external write).
    pub fn mark_saved(&mut self) {
        self.saved = self.text.clone();
    }
}

/// The official licence string, for templates.
pub fn official_license() -> &'static str {
    OFFICIAL_LICENSE
}
