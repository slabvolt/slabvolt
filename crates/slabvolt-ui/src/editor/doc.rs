//! Editable circuit document (`CircuitDocument`), typed commands
//! (`EditCommand`), bounded undo/redo history, and atomic canonical save.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};

use slabvolt_circuit::{
    BreadboardJumper, BreadboardKind, BreadboardSettings, CircuitFile, CircuitMeta, ComponentBreadboard,
    ComponentEntry, Dir, FORMAT_VERSION, LabelEntry, LabelKind, NetEntry, NetKind, ParamValue, SchematicSettings,
    SimSettings, SymbolEntry, is_valid_hole_coord, parse, save, spanned, validate,
};

/// Default maximum number of undo entries kept in memory.
pub const DEFAULT_HISTORY_LIMIT: usize = 100;

/// Schematic grid pitch (matches `wiring::GRID`).
pub const GRID: f32 = 4.0;

/// Snap a scalar coordinate to the nearest multiple of [`GRID`].
pub fn snap(v: f32) -> f32 {
    if !v.is_finite() {
        return 0.0;
    }
    (v / GRID).round() * GRID
}

/// Snap a 2D point to the nearest [`GRID`] intersection.
pub fn snap_pt(pt: [f32; 2]) -> [f32; 2] {
    [snap(pt[0]), snap(pt[1])]
}

/// Errors produced by document commands or file I/O.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocError {
    /// Save was requested on an unsaved document with no backing path.
    NoPath,
    /// A component, symbol, or net referenced by a command was not found.
    NotFound(String),
    /// A command argument is invalid (e.g. duplicate ref, non-90° rotation).
    Invalid(String),
    /// Reading, parsing, or writing a circuit file failed.
    Io(String),
}

impl fmt::Display for DocError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DocError::NoPath => f.write_str("document has no file path yet (use Save As)"),
            DocError::NotFound(msg) => f.write_str(msg),
            DocError::Invalid(msg) => f.write_str(msg),
            DocError::Io(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for DocError {}

/// A `REF.PIN` terminal reference.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PinRef {
    /// Component or symbol reference designator (e.g. `"R1"`).
    pub reference: String,
    /// Pin name (e.g. `"1"`, `"A"`).
    pub pin: String,
}

impl PinRef {
    /// Construct a `REF.PIN` terminal reference.
    pub fn new(reference: impl Into<String>, pin: impl Into<String>) -> Self {
        Self {
            reference: reference.into(),
            pin: pin.into(),
        }
    }

    /// Parse `"REF.PIN"` into a [`PinRef`].
    pub fn parse(s: &str) -> Option<Self> {
        let (r, p) = validate::split_pin(s)?;
        Some(Self::new(r, p))
    }

    /// Format as `"REF.PIN"`.
    pub fn to_terminal(&self) -> String {
        format!("{}.{}", self.reference, self.pin)
    }

    fn eq_ignore_case(&self, other: &str) -> bool {
        validate::split_pin(other)
            .is_some_and(|(r, p)| r.eq_ignore_ascii_case(&self.reference) && p.eq_ignore_ascii_case(&self.pin))
    }
}

impl fmt::Display for PinRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.reference, self.pin)
    }
}

/// Active canvas selection (view state; never saved to disk).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    /// Selected component and symbol reference designators.
    pub refs: Vec<String>,
    /// Selected net names.
    pub nets: Vec<String>,
    /// Selected `[[label]]` indices.
    pub labels: Vec<usize>,
}

impl Selection {
    /// True when nothing is selected.
    pub fn is_empty(&self) -> bool {
        self.refs.is_empty() && self.nets.is_empty() && self.labels.is_empty()
    }

    /// Clear all selected items.
    pub fn clear(&mut self) {
        self.refs.clear();
        self.nets.clear();
        self.labels.clear();
    }
}

/// Coalescing key for continuous gestures (drags, sliders, typing).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MergeKey {
    /// Continuous move drag over a selection hash.
    Move(u64),
    /// Continuous edit of one parameter on a component.
    EditParam(String, String),
    /// Continuous rename of a component.
    RenameComponent(String),
    /// Continuous waypoint drag on a net.
    EditWaypoints(String),
    /// Continuous group list edit over a selection hash.
    SetGroups(u64),
    /// Continuous breadboard hole-to-hole move drag.
    MoveBreadboard(u64),
}

/// Typed, deterministic schematic edit commands.
#[derive(Debug, Clone, PartialEq)]
pub enum EditCommand {
    /// Place a new component (allocating a ref if empty and adding hidden
    /// one-pin nets for unwired drawn pins).
    PlaceComponent {
        /// Component entry to append.
        entry: Box<ComponentEntry>,
    },
    /// Delete selected components, symbols, nets, and/or labels.
    DeleteSelection {
        /// Component, symbol, or instrument references to remove.
        refs: Vec<String>,
        /// Net names to remove (the ground net is cleared rather than removed).
        nets: Vec<String>,
        /// Indices into `CircuitFile.labels` to remove.
        labels: Vec<usize>,
    },
    /// Translate components, symbols, and/or labels on the grid, optionally
    /// updating affected net waypoints.
    MoveItems {
        /// `(refdes, new_at)` pairs for components or symbols.
        moves: Vec<(String, [f32; 2])>,
        /// `(label_index, new_at)` pairs for placed net labels.
        label_moves: Vec<(usize, [f32; 2])>,
        /// `(net_name, new_waypoints)` updates for affected nets.
        affected_waypoints: Vec<(String, Vec<[f32; 2]>)>,
    },
    /// Rotate components, symbols, and/or labels by a multiple of 90° clockwise,
    /// keeping `rot` and inline schematic geometry synced.
    RotateItems {
        /// Component or symbol references to rotate.
        refs: Vec<String>,
        /// Label indices to rotate.
        label_indices: Vec<usize>,
        /// Clockwise delta in degrees (must be a multiple of 90).
        delta_deg: i16,
    },
    /// Set or remove a single component parameter.
    SetParam {
        /// Target component reference.
        refdes: String,
        /// Parameter key.
        key: String,
        /// New value, or `None` to remove the key.
        value: Option<ParamValue>,
    },
    /// Set or clear a firmware part's `[component.firmware]` reference (#171).
    SetFirmware {
        /// Target component reference.
        refdes: String,
        /// New firmware reference, or `None` to clear it.
        firmware: Option<slabvolt_circuit::FirmwareRef>,
    },
    /// Apply a chosen `part.toml` variant's parameter map to a component.
    SetVariant {
        /// Target component reference.
        refdes: String,
        /// Replacement parameters.
        variant_params: BTreeMap<String, ParamValue>,
    },
    /// Rename a component or symbol and rewrite all `REF.PIN` and probe references.
    RenameComponent {
        /// Existing reference designator.
        old: String,
        /// New reference designator.
        new: String,
    },
    /// Connect two pins, creating, extending, or merging nets as needed.
    ConnectPins {
        /// Starting terminal.
        from: PinRef,
        /// Ending terminal.
        to: PinRef,
        /// Optional initial waypoints for the net.
        waypoints: Vec<[f32; 2]>,
    },
    /// Detach a pin from a net (restoring a hidden single-pin net if needed).
    DisconnectPin {
        /// Net containing the pin.
        net: String,
        /// Terminal to detach.
        pin: PinRef,
    },
    /// Rename a net (merging if `name` matches another net), set its display
    /// label, or change its kind.
    SetNetName {
        /// Existing net name.
        net: String,
        /// New net name.
        name: String,
        /// Optional replacement display label (`Some(None)` clears it; `None` leaves it unchanged).
        label: Option<Option<String>>,
        /// Optional replacement net kind.
        kind: Option<NetKind>,
    },
    /// Place a new `[[label]]` and hide the net's default inline text.
    PlaceLabel {
        /// Label entry to append.
        entry: LabelEntry,
    },
    /// Update an existing `[[label]]`'s target net and/or kind.
    SetLabel {
        /// Index into `CircuitFile.labels`.
        index: usize,
        /// Target net name.
        net: String,
        /// Optional replacement label kind.
        kind: Option<LabelKind>,
    },
    /// Set the visual group list on one or more components or symbols.
    SetGroups {
        /// Component or symbol references.
        refs: Vec<String>,
        /// New group list (empty clears groups).
        groups: Vec<String>,
    },
    /// Replace a net's waypoint list (empty returns the net to pure autorouting).
    EditWaypoints {
        /// Target net name.
        net: String,
        /// Replacement grid-snapped waypoints.
        waypoints: Vec<[f32; 2]>,
    },
    /// Place a `ground` or `power` symbol and bind its pin to its target net.
    PlaceSymbol {
        /// Symbol entry to append.
        entry: Box<SymbolEntry>,
        /// Optional explicit net name to bind the symbol's pin to.
        net: Option<String>,
    },
    /// Change a `power` symbol's target net name and rebind its pin.
    SetSymbolNet {
        /// Target power symbol reference.
        refdes: String,
        /// New power net name (e.g. `"+3V3"`, `"+5V"`, `"VCC"`).
        net: String,
    },
    /// Update `[circuit]` metadata (name and/or description).
    SetCircuitMeta {
        /// Optional new display name.
        name: Option<String>,
        /// Optional new description (`Some(None)` clears it).
        description: Option<Option<String>>,
    },
    /// Replace the entire circuit file as a single undoable step (e.g. restoring a history revision).
    ReplaceFile {
        /// Label shown in undo/redo menus.
        label: String,
        /// Replacement circuit file.
        file: Box<CircuitFile>,
    },
    /// Switch the breadboard type (830-point or 400-point) on `[breadboard]`.
    SetBreadboardKind {
        /// Target solderless breadboard size.
        kind: BreadboardKind,
    },
    /// Place, move, or rotate an existing component on the breadboard (`[component.breadboard]`).
    PlaceOnBreadboard {
        /// Component reference designator (e.g. `"R1"`).
        refdes: String,
        /// Anchor hole coordinate (e.g. `"E12"`).
        hole: String,
        /// Clockwise rotation in 90° steps (`0`, `90`, `180`, `270`).
        rot: u16,
        /// Optional explicit per-pin hole overrides.
        pin_holes: BTreeMap<String, String>,
    },
    /// Remove a component's breadboard placement while keeping it in the schematic.
    UnplaceFromBreadboard {
        /// Component reference designator.
        refdes: String,
    },
    /// Append an explicit hole-to-hole jumper wire (`[[breadboard.jumper]]`).
    AddBreadboardJumper {
        /// Starting hole coordinate (e.g. `"J12"`).
        from: String,
        /// Ending hole coordinate (e.g. `"A12"`).
        to: String,
        /// Optional wire insulation colour name.
        color: Option<String>,
        /// Optional schematic net hint.
        net: Option<String>,
        /// Optional free-text note.
        note: Option<String>,
    },
    /// Remove one `[[breadboard.jumper]]` by index.
    RemoveBreadboardJumper {
        /// Zero-based index into `breadboard.jumpers`.
        index: usize,
    },
    /// Compound edit applied and undone as a single history step.
    Batch {
        /// Human-readable label shown in Undo/Redo tooltips.
        label: String,
        /// Commands executed in order.
        cmds: Vec<EditCommand>,
    },
}

impl EditCommand {
    /// Human-readable label for Undo/Redo menus and tooltips.
    pub fn label(&self) -> String {
        match self {
            EditCommand::PlaceComponent { entry } => format!("Place {}", entry.reference()),
            EditCommand::DeleteSelection { refs, nets, labels } => {
                if refs.len() == 1 && nets.is_empty() && labels.is_empty() {
                    format!("Delete {}", refs[0])
                } else if refs.is_empty() && nets.len() == 1 && labels.is_empty() {
                    format!("Delete net {}", nets[0])
                } else {
                    "Delete selection".to_owned()
                }
            }
            EditCommand::MoveItems { moves, label_moves, .. } => {
                if moves.len() == 1 && label_moves.is_empty() {
                    format!("Move {}", moves[0].0)
                } else {
                    "Move items".to_owned()
                }
            }
            EditCommand::RotateItems {
                refs, label_indices, ..
            } => {
                if refs.len() == 1 && label_indices.is_empty() {
                    format!("Rotate {}", refs[0])
                } else {
                    "Rotate items".to_owned()
                }
            }
            EditCommand::SetParam { refdes, key, value } => match value {
                Some(_) => format!("Set {refdes} {key}"),
                None => format!("Clear {refdes} {key}"),
            },
            EditCommand::SetFirmware { refdes, firmware } => {
                if firmware.is_some() {
                    format!("Set {refdes} firmware")
                } else {
                    format!("Clear {refdes} firmware")
                }
            }
            EditCommand::SetVariant { refdes, .. } => format!("Set {refdes} variant"),
            EditCommand::RenameComponent { old, new } => format!("Rename {old} to {new}"),
            EditCommand::ConnectPins { from, to, .. } => format!("Wire {from} to {to}"),
            EditCommand::DisconnectPin { pin, .. } => format!("Disconnect {pin}"),
            EditCommand::SetNetName { net, name, .. } => {
                if net == name {
                    format!("Edit net {net}")
                } else {
                    format!("Rename net {net} to {name}")
                }
            }
            EditCommand::PlaceLabel { entry } => format!("Place label {}", entry.net()),
            EditCommand::SetLabel { net, .. } => format!("Edit label {net}"),
            EditCommand::SetGroups { refs, .. } => {
                if refs.len() == 1 {
                    format!("Set groups for {}", refs[0])
                } else {
                    "Set groups".to_owned()
                }
            }
            EditCommand::EditWaypoints { net, waypoints } => {
                if waypoints.is_empty() {
                    format!("Autoroute {net}")
                } else {
                    format!("Edit wire {net}")
                }
            }
            EditCommand::PlaceSymbol { entry, .. } => format!("Place {}", entry.reference()),
            EditCommand::SetSymbolNet { refdes, net } => format!("Set {refdes} net to {net}"),
            EditCommand::SetCircuitMeta { .. } => "Edit circuit info".to_owned(),
            EditCommand::ReplaceFile { label, .. } => label.clone(),
            EditCommand::SetBreadboardKind { kind } => {
                format!("Set board {}", kind.as_str().trim_start_matches("generic."))
            }
            EditCommand::PlaceOnBreadboard { refdes, hole, .. } => format!("Place {refdes} at {hole}"),
            EditCommand::UnplaceFromBreadboard { refdes } => format!("Unplace {refdes} from breadboard"),
            EditCommand::AddBreadboardJumper { from, to, .. } => format!("Jumper {from} to {to}"),
            EditCommand::RemoveBreadboardJumper { .. } => "Remove jumper".to_owned(),
            EditCommand::Batch { label, .. } => label.clone(),
        }
    }
}

/// One undo/redo step storing the typed command and exact before/after snapshots.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    /// Human-readable label shown in tooltips and menus.
    pub label: String,
    /// The command that produced this transition.
    pub command: EditCommand,
    /// Canonical document state immediately before the command.
    pub before: CircuitFile,
    /// Canonical document state immediately after the command.
    pub after: CircuitFile,
    /// Optional coalescing key for continuous gestures.
    pub merge_key: Option<MergeKey>,
    position_before: u64,
    position_after: u64,
}

/// Bounded undo/redo stack.
#[derive(Debug, Clone, PartialEq)]
pub struct History {
    undo: VecDeque<HistoryEntry>,
    redo: Vec<HistoryEntry>,
    limit: usize,
}

impl Default for History {
    fn default() -> Self {
        Self::with_limit(DEFAULT_HISTORY_LIMIT)
    }
}

impl History {
    /// Create a history stack with at most `limit` undo entries (minimum 1).
    pub fn with_limit(limit: usize) -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            limit: limit.max(1),
        }
    }

    /// Maximum number of undo entries retained.
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Number of entries currently on the undo stack.
    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    /// Number of entries currently on the redo stack.
    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    /// Clear both undo and redo stacks.
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    /// Label of the next command that `undo` would revert.
    pub fn undo_label(&self) -> Option<&str> {
        self.undo.back().map(|e| e.label.as_str())
    }

    /// Label of the next command that `redo` would re-apply.
    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|e| e.label.as_str())
    }
}

/// Single source of truth for an editable schematic circuit.
#[derive(Debug, Clone)]
pub struct CircuitDocument {
    /// Canonical editable circuit data (RFC 0003 format 1).
    pub file: CircuitFile,
    /// Backing file path on native desktop; `None` for an unsaved "New" circuit.
    pub path: Option<PathBuf>,
    /// Monotonic counter bumped on every applied, undone, or redone command.
    pub revision: u64,
    /// History position: 0 for a fresh document, updated on apply/undo/redo.
    pub position: u64,
    next_position: u64,
    /// `position` at the last successful Save / Open / New; `None` once that
    /// position has been discarded or when forked from a built-in demo.
    pub saved_position: Option<u64>,
    /// Bounded undo/redo history.
    pub history: History,
    /// Active canvas selection (not saved to disk).
    pub selection: Selection,
    /// True while viewing a shipped read-only demo before its first edit.
    is_demo: bool,
}

impl CircuitDocument {
    /// Create a fresh empty circuit from the M0 New circuit template.
    pub fn new_empty() -> Self {
        let file = CircuitFile {
            format: spanned(FORMAT_VERSION),
            circuit: CircuitMeta {
                name: "Untitled".to_owned(),
                ground: spanned(slabvolt_circuit::DEFAULT_GROUND.to_owned()),
                description: None,
            },
            sim: SimSettings::default(),
            components: Vec::new(),
            symbols: Vec::new(),
            nets: vec![NetEntry {
                name: spanned(slabvolt_circuit::DEFAULT_GROUND.to_owned()),
                label: None,
                label_hidden: false,
                kind: NetKind::Ground,
                pins: Vec::new(),
                waypoints: Vec::new(),
            }],
            labels: Vec::new(),
            schematic: SchematicSettings::default(),
            probes: Vec::new(),
            instruments: Vec::new(),
            buses: Vec::new(),
            interconnect: slabvolt_circuit::InterconnectSettings::default(),
            wires: Vec::new(),
            traces: Vec::new(),
            breadboard: None,
        };
        Self::from_file(file, None)
    }

    /// Wrap an already-parsed `CircuitFile` and optional backing path.
    pub fn from_file(file: CircuitFile, path: Option<PathBuf>) -> Self {
        Self {
            file,
            path,
            revision: 0,
            position: 0,
            next_position: 1,
            saved_position: Some(0),
            history: History::default(),
            selection: Selection::default(),
            is_demo: false,
        }
    }

    /// Wrap a built-in demo as a read-only view that forks into an unsaved copy
    /// on the first edit (or via [`Self::fork_demo_copy`]).
    pub fn from_demo(file: CircuitFile) -> Self {
        let mut doc = Self::from_file(file, None);
        doc.is_demo = true;
        doc
    }

    /// Open and validate a circuit file from disk.
    pub fn open_from_path(path: &Path) -> Result<Self, DocError> {
        let src = std::fs::read_to_string(path).map_err(|e| DocError::Io(format!("{}: {e}", path.display())))?;
        let file = parse(&src).map_err(|e| DocError::Io(format!("{}", e.with_path(path))))?;
        Ok(Self::from_file(file, Some(path.to_owned())))
    }

    /// Configure the undo stack cap (minimum 1).
    pub fn set_history_limit(&mut self, limit: usize) {
        self.history.limit = limit.max(1);
        while self.history.undo.len() > self.history.limit {
            if let Some(dropped) = self.history.undo.pop_front()
                && self.saved_position == Some(dropped.position_before)
            {
                self.saved_position = None;
            }
        }
    }

    /// True while viewing a shipped demo that has not been forked for editing.
    pub fn is_demo(&self) -> bool {
        self.is_demo
    }

    /// Fork a built-in demo into an editable unsaved copy (`path = None`,
    /// `Save` will prompt **Save As**). Returns `true` if a fork occurred.
    pub fn fork_demo_copy(&mut self) -> bool {
        if !self.is_demo {
            return false;
        }
        self.is_demo = false;
        self.path = None;
        self.saved_position = None;
        self.revision += 1;
        true
    }

    /// True when the document has unsaved edits relative to the last Save/Open/New.
    pub fn is_dirty(&self) -> bool {
        self.saved_position != Some(self.position)
    }

    /// Short document title (file name when backed by disk, else `[circuit] name`).
    pub fn title(&self) -> String {
        if let Some(p) = &self.path
            && let Some(name) = p.file_name()
        {
            return name.to_string_lossy().into_owned();
        }
        if self.file.circuit.name.trim().is_empty() {
            "Untitled".to_owned()
        } else {
            self.file.circuit.name.clone()
        }
    }

    /// Suggested default filename for **Save As** (`<sanitised-name>.circuit.toml`).
    pub fn suggested_filename(&self) -> String {
        if let Some(p) = &self.path
            && let Some(name) = p.file_name()
        {
            return name.to_string_lossy().into_owned();
        }
        let stem: String = self
            .file
            .circuit
            .name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let stem = stem.trim_matches('-');
        let stem = if stem.is_empty() { "untitled" } else { stem };
        format!("{stem}.circuit.toml")
    }

    /// True when at least one command can be undone.
    pub fn can_undo(&self) -> bool {
        !self.history.undo.is_empty()
    }

    /// True when at least one command can be redone.
    pub fn can_redo(&self) -> bool {
        !self.history.redo.is_empty()
    }

    /// Label of the next undoable command, if any.
    pub fn undo_label(&self) -> Option<&str> {
        self.history.undo_label()
    }

    /// Label of the next redoable command, if any.
    pub fn redo_label(&self) -> Option<&str> {
        self.history.redo_label()
    }

    /// Serialise the document in canonical `slabvolt-circuit-format` form.
    pub fn save_canonical(&self) -> String {
        save(&self.file)
    }

    /// Write the document canonically to `path` using an atomic temp-file +
    /// rename, then update `path` and clear the dirty flag.
    pub fn save_to_path(&mut self, path: &Path) -> Result<(), DocError> {
        // Firmware picked while the circuit was unsaved is held by absolute
        // path; the file format only allows paths relative to the circuit.
        let rebased = crate::firmware_picker::rebase_firmware_paths(&self.file, path);
        if let Some(file) = rebased {
            self.file = file;
        }
        let text = self.save_canonical();
        atomic_write(path, text.as_bytes())?;
        self.path = Some(path.to_owned());
        self.is_demo = false;
        self.saved_position = Some(self.position);
        Ok(())
    }

    /// Save to the document's existing path, or return [`DocError::NoPath`].
    pub fn save(&mut self) -> Result<(), DocError> {
        let Some(path) = self.path.clone() else {
            return Err(DocError::NoPath);
        };
        self.save_to_path(&path)
    }

    /// Mark the current history position as saved (for callers that performed
    /// normalization and disk I/O directly).
    pub fn mark_saved(&mut self, path: PathBuf) {
        self.path = Some(path);
        self.is_demo = false;
        self.saved_position = Some(self.position);
    }

    /// Apply a command as a distinct undo step.
    pub fn apply(&mut self, cmd: EditCommand) -> Result<(), DocError> {
        self.apply_coalesced(cmd, None)
    }

    /// Apply a command, optionally coalescing with the top undo entry when
    /// `merge_key` matches and no Save boundary sits between them.
    pub fn apply_coalesced(&mut self, cmd: EditCommand, merge_key: Option<MergeKey>) -> Result<(), DocError> {
        let mut next_file = self.file.clone();
        execute_command(&mut next_file, &cmd)?;

        // Fork a built-in demo into an unsaved copy on its first edit.
        if self.is_demo {
            self.is_demo = false;
            self.path = None;
            self.saved_position = None;
        }

        let label = cmd.label();
        let can_coalesce = merge_key.is_some()
            && self.history.redo.is_empty()
            && self
                .history
                .undo
                .back()
                .is_some_and(|top| top.merge_key == merge_key && self.saved_position != Some(top.position_after));

        if can_coalesce {
            if let Some(top) = self.history.undo.back_mut() {
                top.after = next_file.clone();
                top.command = cmd;
                top.label = label;
            }
            self.file = next_file;
            self.revision += 1;
            return Ok(());
        }

        // Dropping the redo stack invalidates saved_position if it lived there.
        if !self.history.redo.is_empty() {
            if let Some(saved) = self.saved_position
                && self.history.redo.iter().any(|e| e.position_after == saved)
            {
                self.saved_position = None;
            }
            self.history.redo.clear();
        }

        let pos_before = self.position;
        let pos_after = self.next_position;
        self.next_position += 1;

        let entry = HistoryEntry {
            label,
            command: cmd,
            before: std::mem::replace(&mut self.file, next_file),
            after: self.file.clone(),
            merge_key,
            position_before: pos_before,
            position_after: pos_after,
        };
        self.history.undo.push_back(entry);
        while self.history.undo.len() > self.history.limit {
            if let Some(dropped) = self.history.undo.pop_front()
                && self.saved_position == Some(dropped.position_before)
            {
                self.saved_position = None;
            }
        }
        self.position = pos_after;
        self.revision += 1;
        Ok(())
    }

    /// Revert the most recent command, returning `true` if an entry was undone.
    pub fn undo(&mut self) -> bool {
        let Some(entry) = self.history.undo.pop_back() else {
            return false;
        };
        self.file = entry.before.clone();
        self.position = entry.position_before;
        self.revision += 1;
        self.history.redo.push(entry);
        true
    }

    /// Re-apply the most recently undone command, returning `true` if an entry
    /// was redone.
    pub fn redo(&mut self) -> bool {
        let Some(entry) = self.history.redo.pop() else {
            return false;
        };
        self.file = entry.after.clone();
        self.position = entry.position_after;
        self.revision += 1;
        self.history.undo.push_back(entry);
        true
    }

    /// Pick the lowest unused positive integer ref for `prefix` (case-insensitive).
    pub fn allocate_ref(&self, prefix: &str) -> String {
        allocate_ref_in(&self.file, prefix)
    }

    /// Pick the lowest unused positive integer net name for `prefix` (case-insensitive).
    pub fn allocate_net(&self, prefix: &str) -> String {
        allocate_net_in(&self.file, prefix)
    }
}

/// Write `bytes` atomically via a sibling `.tmp` file in the same directory
/// followed by a rename.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), DocError> {
    use std::io::Write as _;

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .map_or_else(|| "circuit".to_owned(), |n| n.to_string_lossy().into_owned());
    let pid = std::process::id();
    let tmp_path = parent.join(format!(".{file_name}.{pid}.tmp"));

    let write_res = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(DocError::Io(format!("{}: {e}", path.display())));
    }

    if let Err(e) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(DocError::Io(format!("{}: {e}", path.display())));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Command execution helpers
// ---------------------------------------------------------------------------

fn allocate_ref_in(file: &CircuitFile, prefix: &str) -> String {
    let prefix = if prefix.is_empty() { "U" } else { prefix };
    let used: BTreeSet<String> = file
        .components
        .iter()
        .map(|c| c.reference().to_lowercase())
        .chain(file.symbols.iter().map(|s| s.reference().to_lowercase()))
        .chain(file.instruments.iter().map(|i| i.reference().to_lowercase()))
        .collect();
    let mut n = 1usize;
    loop {
        let candidate = format!("{prefix}{n}");
        if !used.contains(&candidate.to_lowercase()) {
            return candidate;
        }
        n += 1;
    }
}

fn allocate_net_in(file: &CircuitFile, prefix: &str) -> String {
    let prefix = if prefix.is_empty() { "net" } else { prefix };
    let used: BTreeSet<String> = file.nets.iter().map(|n| n.name().to_lowercase()).collect();
    let mut n = 1usize;
    loop {
        let candidate = format!("{prefix}{n}");
        if !used.contains(&candidate.to_lowercase()) {
            return candidate;
        }
        n += 1;
    }
}

fn ref_exists(file: &CircuitFile, r: &str) -> bool {
    file.components.iter().any(|c| c.reference().eq_ignore_ascii_case(r))
        || file.symbols.iter().any(|s| s.reference().eq_ignore_ascii_case(r))
        || file.instruments.iter().any(|i| i.reference().eq_ignore_ascii_case(r))
}

fn valid_ref_name(r: &str) -> bool {
    !r.is_empty() && r.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn ensure_unwired_pins_have_nets(file: &mut CircuitFile, refdes: &str) {
    let mut pins_needed: Vec<String> = Vec::new();
    if let Some(c) = file
        .components
        .iter()
        .find(|c| c.reference().eq_ignore_ascii_case(refdes))
        && let Some(sch) = &c.schematic
    {
        for sp in &sch.pins {
            let p = sp.pin.get_ref();
            let is_nc = c.nc.iter().any(|n| n.get_ref().eq_ignore_ascii_case(p));
            if !sp.stub && !is_nc {
                pins_needed.push(format!("{}.{}", c.reference(), p));
            }
        }
    } else if let Some(y) = file.symbols.iter().find(|s| s.reference().eq_ignore_ascii_case(refdes)) {
        for sp in &y.pins {
            if !sp.stub {
                pins_needed.push(format!("{}.{}", y.reference(), sp.pin.get_ref()));
            }
        }
    }

    for terminal in pins_needed {
        let already_on_net = file
            .nets
            .iter()
            .any(|n| n.pins.iter().any(|p| p.get_ref().eq_ignore_ascii_case(&terminal)));
        if !already_on_net {
            let name = allocate_net_in(file, "net");
            file.nets.push(NetEntry {
                name: spanned(name),
                label: None,
                label_hidden: true,
                kind: NetKind::Signal,
                pins: vec![spanned(terminal)],
                waypoints: Vec::new(),
            });
        }
    }
}

fn rotate_dir_cw_steps(dir: Dir, steps: u16) -> Dir {
    let mut d = dir;
    for _ in 0..(steps % 4) {
        d = match d {
            Dir::N => Dir::E,
            Dir::E => Dir::S,
            Dir::S => Dir::W,
            Dir::W => Dir::N,
        };
    }
    d
}

fn rotate_pt_around(pt: [f32; 2], centre: [f32; 2], steps: u16) -> [f32; 2] {
    let (mut dx, mut dy) = (pt[0] - centre[0], pt[1] - centre[1]);
    for _ in 0..(steps % 4) {
        // 90° clockwise in screen coordinates (+X right, +Y down): (dx, dy) -> (-dy, dx)
        let next = (-dy, dx);
        dx = next.0;
        dy = next.1;
    }
    snap_pt([centre[0] + dx, centre[1] + dy])
}

pub(crate) fn rotate_geometry(body: &mut [f32; 4], pins: &mut [slabvolt_circuit::SchematicPin], steps: u16) {
    let steps = steps % 4;
    if steps == 0 {
        return;
    }
    let cx = (body[0] + body[2]) * 0.5;
    let cy = (body[1] + body[3]) * 0.5;
    let corners = [
        rotate_pt_around([body[0], body[1]], [cx, cy], steps),
        rotate_pt_around([body[2], body[1]], [cx, cy], steps),
        rotate_pt_around([body[2], body[3]], [cx, cy], steps),
        rotate_pt_around([body[0], body[3]], [cx, cy], steps),
    ];
    let min_x = corners.iter().map(|c| c[0]).fold(f32::INFINITY, f32::min);
    let min_y = corners.iter().map(|c| c[1]).fold(f32::INFINITY, f32::min);
    let max_x = corners.iter().map(|c| c[0]).fold(f32::NEG_INFINITY, f32::max);
    let max_y = corners.iter().map(|c| c[1]).fold(f32::NEG_INFINITY, f32::max);
    *body = [snap(min_x), snap(min_y), snap(max_x), snap(max_y)];

    for p in pins {
        p.at = rotate_pt_around(p.at, [cx, cy], steps);
        p.dir = rotate_dir_cw_steps(p.dir, steps);
        if let Some(slide) = &mut p.slide {
            slide.to = rotate_pt_around(slide.to, [cx, cy], steps);
        }
    }
}

fn execute_command(file: &mut CircuitFile, cmd: &EditCommand) -> Result<(), DocError> {
    match cmd {
        EditCommand::PlaceComponent { entry } => {
            let mut entry = (**entry).clone();
            if entry.reference().is_empty() {
                let r = allocate_ref_in(file, "U");
                entry.reference = spanned(r);
            }
            if !valid_ref_name(entry.reference()) {
                return Err(DocError::Invalid(format!(
                    "ref '{}' must be letters, digits, '_' or '-'",
                    entry.reference()
                )));
            }
            if ref_exists(file, entry.reference()) {
                return Err(DocError::Invalid(format!("duplicate ref '{}'", entry.reference())));
            }
            if !slabvolt_circuit::valid_rot(entry.rot) {
                return Err(DocError::Invalid(format!(
                    "{}: rot must be 0, 90, 180 or 270 (got {})",
                    entry.reference(),
                    entry.rot
                )));
            }
            if let Some(at) = &mut entry.at {
                *at = snap_pt(*at);
            }
            let refdes = entry.reference().to_owned();
            file.components.push(entry);
            ensure_unwired_pins_have_nets(file, &refdes);
            Ok(())
        }
        EditCommand::DeleteSelection { refs, nets, labels } => {
            // Remove labels in descending order so indices stay valid.
            let mut sorted_labels = labels.clone();
            sorted_labels.sort_unstable();
            sorted_labels.dedup();
            for &idx in sorted_labels.iter().rev() {
                if idx < file.labels.len() {
                    file.labels.remove(idx);
                }
            }

            let ref_set: BTreeSet<String> = refs.iter().map(|r| r.to_lowercase()).collect();
            if !ref_set.is_empty() {
                file.components
                    .retain(|c| !ref_set.contains(&c.reference().to_lowercase()));
                file.symbols
                    .retain(|s| !ref_set.contains(&s.reference().to_lowercase()));
                file.instruments
                    .retain(|i| !ref_set.contains(&i.reference().to_lowercase()));
                for net in &mut file.nets {
                    net.pins.retain(|p| {
                        validate::split_pin(p.get_ref()).is_none_or(|(r, _)| !ref_set.contains(&r.to_lowercase()))
                    });
                }
            }

            let ground = file.circuit.ground.get_ref().to_lowercase();
            let net_set: BTreeSet<String> = nets.iter().map(|n| n.to_lowercase()).collect();
            let mut detached_refs: BTreeSet<String> = BTreeSet::new();
            for net in &mut file.nets {
                if net_set.contains(&net.name().to_lowercase()) {
                    for p in &net.pins {
                        if let Some((r, _)) = validate::split_pin(p.get_ref()) {
                            detached_refs.insert(r.to_owned());
                        }
                    }
                    net.pins.clear();
                    net.waypoints.clear();
                }
            }

            // Drop empty non-ground nets.
            file.nets
                .retain(|n| n.name().to_lowercase() == ground || !n.pins.is_empty());

            // Drop labels whose net was removed.
            let remaining_nets: BTreeSet<String> = file.nets.iter().map(|n| n.name().to_lowercase()).collect();
            file.labels.retain(|l| remaining_nets.contains(&l.net().to_lowercase()));

            // Restore hidden single-pin nets for any surviving drawn pins whose net was deleted.
            for r in detached_refs {
                if ref_exists(file, &r) {
                    ensure_unwired_pins_have_nets(file, &r);
                }
            }
            Ok(())
        }
        EditCommand::MoveItems {
            moves,
            label_moves,
            affected_waypoints,
        } => {
            for (r, pos) in moves {
                let snapped = snap_pt(*pos);
                if let Some(c) = file
                    .components
                    .iter_mut()
                    .find(|c| c.reference().eq_ignore_ascii_case(r))
                {
                    c.at = Some(snapped);
                } else if let Some(y) = file.symbols.iter_mut().find(|s| s.reference().eq_ignore_ascii_case(r)) {
                    y.at = snapped;
                } else {
                    return Err(DocError::NotFound(format!("unknown ref '{r}'")));
                }
            }
            for &(idx, pos) in label_moves {
                let Some(l) = file.labels.get_mut(idx) else {
                    return Err(DocError::NotFound(format!("unknown label index {idx}")));
                };
                l.at = snap_pt(pos);
            }
            for (net_name, wps) in affected_waypoints {
                let Some(n) = file.nets.iter_mut().find(|n| n.name().eq_ignore_ascii_case(net_name)) else {
                    return Err(DocError::NotFound(format!("unknown net '{net_name}'")));
                };
                n.waypoints = wps.iter().map(|&p| snap_pt(p)).collect();
            }
            Ok(())
        }
        EditCommand::RotateItems {
            refs,
            label_indices,
            delta_deg,
        } => {
            if delta_deg % 90 != 0 {
                return Err(DocError::Invalid(format!(
                    "rotation delta must be a multiple of 90 degrees (got {delta_deg})"
                )));
            }
            let steps = (((*delta_deg / 90) % 4) + 4) as u16 % 4;
            let deg_add = steps * 90;
            for r in refs {
                if let Some(c) = file
                    .components
                    .iter_mut()
                    .find(|c| c.reference().eq_ignore_ascii_case(r))
                {
                    c.rot = (c.rot + deg_add) % 360;
                    if let Some(sch) = &mut c.schematic {
                        rotate_geometry(&mut sch.body, &mut sch.pins, steps);
                    }
                } else if let Some(y) = file.symbols.iter_mut().find(|s| s.reference().eq_ignore_ascii_case(r)) {
                    y.rot = (y.rot + deg_add) % 360;
                    rotate_geometry(&mut y.body, &mut y.pins, steps);
                } else {
                    return Err(DocError::NotFound(format!("unknown ref '{r}'")));
                }
            }
            for &idx in label_indices {
                let Some(l) = file.labels.get_mut(idx) else {
                    return Err(DocError::NotFound(format!("unknown label index {idx}")));
                };
                l.rot = (l.rot + deg_add) % 360;
            }
            Ok(())
        }
        EditCommand::SetFirmware { refdes, firmware } => {
            let Some(c) = file
                .components
                .iter_mut()
                .find(|c| c.reference().eq_ignore_ascii_case(refdes))
            else {
                return Err(DocError::NotFound(format!("component '{refdes}' not found")));
            };
            c.firmware = firmware.clone();
            Ok(())
        }
        EditCommand::SetParam { refdes, key, value } => {
            let Some(c) = file
                .components
                .iter_mut()
                .find(|c| c.reference().eq_ignore_ascii_case(refdes))
            else {
                return Err(DocError::NotFound(format!("unknown component '{refdes}'")));
            };
            match value {
                Some(v) => {
                    c.params.insert(key.clone(), v.clone());
                }
                None => {
                    c.params.remove(key);
                }
            }
            Ok(())
        }
        EditCommand::SetVariant { refdes, variant_params } => {
            let Some(c) = file
                .components
                .iter_mut()
                .find(|c| c.reference().eq_ignore_ascii_case(refdes))
            else {
                return Err(DocError::NotFound(format!("unknown component '{refdes}'")));
            };
            c.params = variant_params.clone();
            Ok(())
        }
        EditCommand::RenameComponent { old, new } => {
            if !valid_ref_name(new) {
                return Err(DocError::Invalid(format!(
                    "ref '{new}' must be letters, digits, '_' or '-'"
                )));
            }
            if !old.eq_ignore_ascii_case(new) && ref_exists(file, new) {
                return Err(DocError::Invalid(format!("duplicate ref '{new}'")));
            }
            let mut found = false;
            for c in &mut file.components {
                if c.reference().eq_ignore_ascii_case(old) {
                    c.reference = spanned(new.clone());
                    found = true;
                }
            }
            for y in &mut file.symbols {
                if y.reference().eq_ignore_ascii_case(old) {
                    y.reference = spanned(new.clone());
                    found = true;
                }
            }
            if !found {
                return Err(DocError::NotFound(format!("unknown ref '{old}'")));
            }
            for net in &mut file.nets {
                for pin in &mut net.pins {
                    if let Some((r, p)) = validate::split_pin(pin.get_ref())
                        && r.eq_ignore_ascii_case(old)
                    {
                        *pin = spanned(format!("{new}.{p}"));
                    }
                }
            }
            for probe in &mut file.probes {
                let rewritten = rewrite_signal_ref(probe.signal(), old, new);
                if rewritten != probe.signal() {
                    probe.signal = spanned(rewritten);
                }
            }
            for inst in &mut file.instruments {
                for p in &mut inst.probes {
                    if validate::is_inline_signal(p.get_ref()) {
                        let rewritten = rewrite_signal_ref(p.get_ref(), old, new);
                        if rewritten != *p.get_ref() {
                            *p = spanned(rewritten);
                        }
                    }
                }
            }
            Ok(())
        }
        EditCommand::ConnectPins { from, to, waypoints } => {
            if from.reference.eq_ignore_ascii_case(&to.reference) && from.pin.eq_ignore_ascii_case(&to.pin) {
                return Err(DocError::Invalid(format!("cannot connect {from} to itself")));
            }
            let from_idx = file
                .nets
                .iter()
                .position(|n| n.pins.iter().any(|p| from.eq_ignore_case(p.get_ref())));
            let to_idx = file
                .nets
                .iter()
                .position(|n| n.pins.iter().any(|p| to.eq_ignore_case(p.get_ref())));

            let snapped_wps: Vec<[f32; 2]> = waypoints.iter().map(|&p| snap_pt(p)).collect();

            match (from_idx, to_idx) {
                (Some(a), Some(b)) if a == b => {
                    if !snapped_wps.is_empty() {
                        file.nets[a].waypoints = snapped_wps;
                    }
                }
                (Some(a), Some(b)) => {
                    let (keep, drop) = pick_merge_winner(&file.nets[a], a, &file.nets[b], b);
                    let dropped = file.nets.remove(drop);
                    let keep_adj = if drop < keep { keep - 1 } else { keep };
                    let keep_name = file.nets[keep_adj].name().to_owned();
                    let dropped_name = dropped.name().to_owned();
                    for p in dropped.pins {
                        if !file.nets[keep_adj]
                            .pins
                            .iter()
                            .any(|e| e.get_ref().eq_ignore_ascii_case(p.get_ref()))
                        {
                            file.nets[keep_adj].pins.push(p);
                        }
                    }
                    // If the kept net was a hidden single-pin draft net, unhide it unless labels exist.
                    let has_label = file.labels.iter().any(|l| {
                        l.net().eq_ignore_ascii_case(&keep_name) || l.net().eq_ignore_ascii_case(&dropped_name)
                    });
                    if file.nets[keep_adj].pins.len() > 1 && !has_label {
                        file.nets[keep_adj].label_hidden = false;
                    }
                    if !snapped_wps.is_empty() {
                        file.nets[keep_adj].waypoints = snapped_wps;
                    }
                    rewrite_net_references(file, &dropped_name, &keep_name);
                }
                (Some(a), None) => {
                    file.nets[a].pins.push(spanned(to.to_terminal()));
                    if file.nets[a].pins.len() > 1
                        && !file
                            .labels
                            .iter()
                            .any(|l| l.net().eq_ignore_ascii_case(file.nets[a].name()))
                    {
                        file.nets[a].label_hidden = false;
                    }
                    if !snapped_wps.is_empty() {
                        file.nets[a].waypoints = snapped_wps;
                    }
                }
                (None, Some(b)) => {
                    file.nets[b].pins.push(spanned(from.to_terminal()));
                    if file.nets[b].pins.len() > 1
                        && !file
                            .labels
                            .iter()
                            .any(|l| l.net().eq_ignore_ascii_case(file.nets[b].name()))
                    {
                        file.nets[b].label_hidden = false;
                    }
                    if !snapped_wps.is_empty() {
                        file.nets[b].waypoints = snapped_wps;
                    }
                }
                (None, None) => {
                    let name = allocate_net_in(file, "net");
                    file.nets.push(NetEntry {
                        name: spanned(name),
                        label: None,
                        label_hidden: false,
                        kind: NetKind::Signal,
                        pins: vec![spanned(from.to_terminal()), spanned(to.to_terminal())],
                        waypoints: snapped_wps,
                    });
                }
            }
            Ok(())
        }
        EditCommand::DisconnectPin { net, pin } => {
            let Some(idx) = file.nets.iter().position(|n| n.name().eq_ignore_ascii_case(net)) else {
                return Err(DocError::NotFound(format!("unknown net '{net}'")));
            };
            let before_len = file.nets[idx].pins.len();
            file.nets[idx].pins.retain(|p| !pin.eq_ignore_case(p.get_ref()));
            if file.nets[idx].pins.len() == before_len {
                return Err(DocError::NotFound(format!("pin {pin} is not on net '{net}'")));
            }
            let ground = file.circuit.ground.get_ref().to_lowercase();
            let net_name = file.nets[idx].name().to_owned();
            if file.nets[idx].pins.is_empty() && net_name.to_lowercase() != ground {
                file.nets.remove(idx);
                file.labels.retain(|l| !l.net().eq_ignore_ascii_case(&net_name));
            }
            if ref_exists(file, &pin.reference) {
                ensure_unwired_pins_have_nets(file, &pin.reference);
            }
            Ok(())
        }
        EditCommand::SetNetName { net, name, label, kind } => {
            if name.trim().is_empty() {
                return Err(DocError::Invalid("net name must not be empty".to_owned()));
            }
            let Some(src_idx) = file.nets.iter().position(|n| n.name().eq_ignore_ascii_case(net)) else {
                return Err(DocError::NotFound(format!("unknown net '{net}'")));
            };
            let old_name = file.nets[src_idx].name().to_owned();
            let existing_idx = file.nets.iter().position(|n| n.name().eq_ignore_ascii_case(name));

            if let Some(dst_idx) = existing_idx
                && dst_idx != src_idx
            {
                // Merge src_idx into dst_idx.
                let removed = file.nets.remove(src_idx);
                let dst_adj = if src_idx < dst_idx { dst_idx - 1 } else { dst_idx };
                let dst_name = file.nets[dst_adj].name().to_owned();
                for p in removed.pins {
                    if !file.nets[dst_adj]
                        .pins
                        .iter()
                        .any(|e| e.get_ref().eq_ignore_ascii_case(p.get_ref()))
                    {
                        file.nets[dst_adj].pins.push(p);
                    }
                }
                if let Some(lbl) = label {
                    file.nets[dst_adj].label = lbl.clone();
                }
                if let Some(k) = kind {
                    file.nets[dst_adj].kind = *k;
                }
                rewrite_net_references(file, &old_name, &dst_name);
            } else {
                file.nets[src_idx].name = spanned(name.clone());
                if let Some(lbl) = label {
                    file.nets[src_idx].label = lbl.clone();
                }
                if let Some(k) = kind {
                    file.nets[src_idx].kind = *k;
                }
                if !old_name.eq_ignore_ascii_case(name) {
                    rewrite_net_references(file, &old_name, name);
                }
            }
            Ok(())
        }
        EditCommand::PlaceLabel { entry } => {
            let mut entry = entry.clone();
            entry.at = snap_pt(entry.at);
            if !slabvolt_circuit::valid_rot(entry.rot) {
                return Err(DocError::Invalid(format!(
                    "label '{}': rot must be 0, 90, 180 or 270 (got {})",
                    entry.net(),
                    entry.rot
                )));
            }
            let Some(net) = file
                .nets
                .iter_mut()
                .find(|n| n.name().eq_ignore_ascii_case(entry.net()))
            else {
                return Err(DocError::NotFound(format!("unknown net '{}'", entry.net())));
            };
            net.label_hidden = true;
            file.labels.push(entry);
            Ok(())
        }
        EditCommand::SetLabel { index, net, kind } => {
            if *index >= file.labels.len() {
                return Err(DocError::NotFound(format!("unknown label index {index}")));
            }
            let Some(target) = file.nets.iter_mut().find(|n| n.name().eq_ignore_ascii_case(net)) else {
                return Err(DocError::NotFound(format!("unknown net '{net}'")));
            };
            target.label_hidden = true;
            let l = &mut file.labels[*index];
            l.net = spanned(net.clone());
            if let Some(k) = kind {
                l.kind = *k;
            }
            Ok(())
        }
        EditCommand::SetGroups { refs, groups } => {
            let mut cleaned: Vec<String> = Vec::new();
            for g in groups {
                let t = g.trim();
                if t.is_empty() {
                    return Err(DocError::Invalid("group name must not be empty".to_owned()));
                }
                if !cleaned.iter().any(|e| e == t) {
                    cleaned.push(t.to_owned());
                }
            }
            for r in refs {
                if let Some(c) = file
                    .components
                    .iter_mut()
                    .find(|c| c.reference().eq_ignore_ascii_case(r))
                {
                    let Some(sch) = &mut c.schematic else {
                        return Err(DocError::Invalid(format!(
                            "{}: cannot set groups without a [component.schematic] block",
                            c.reference()
                        )));
                    };
                    sch.groups = cleaned.clone();
                } else if let Some(y) = file.symbols.iter_mut().find(|s| s.reference().eq_ignore_ascii_case(r)) {
                    y.groups = cleaned.clone();
                } else {
                    return Err(DocError::NotFound(format!("unknown ref '{r}'")));
                }
            }
            Ok(())
        }
        EditCommand::EditWaypoints { net, waypoints } => {
            let Some(n) = file.nets.iter_mut().find(|n| n.name().eq_ignore_ascii_case(net)) else {
                return Err(DocError::NotFound(format!("unknown net '{net}'")));
            };
            n.waypoints = waypoints.iter().map(|&p| snap_pt(p)).collect();
            Ok(())
        }
        EditCommand::PlaceSymbol { entry, net } => {
            let mut entry = (**entry).clone();
            if entry.reference().is_empty() {
                let prefix = if entry.kind.get_ref().as_str() == "power" {
                    "PWR"
                } else {
                    "GND"
                };
                let r = allocate_ref_in(file, prefix);
                entry.reference = spanned(r);
            }
            if !valid_ref_name(entry.reference()) {
                return Err(DocError::Invalid(format!(
                    "ref '{}' must be letters, digits, '_' or '-'",
                    entry.reference()
                )));
            }
            if ref_exists(file, entry.reference()) {
                return Err(DocError::Invalid(format!("duplicate ref '{}'", entry.reference())));
            }
            if !slabvolt_circuit::SYMBOL_KINDS.contains(&entry.kind.get_ref().as_str()) {
                return Err(DocError::Invalid(format!(
                    "unknown symbol kind '{}'",
                    entry.kind.get_ref()
                )));
            }
            if !slabvolt_circuit::valid_rot(entry.rot) {
                return Err(DocError::Invalid(format!(
                    "{}: rot must be 0, 90, 180 or 270 (got {})",
                    entry.reference(),
                    entry.rot
                )));
            }
            entry.at = snap_pt(entry.at);
            let target_net = if entry.kind.get_ref().as_str() == "ground" {
                Some((file.circuit.ground.get_ref().clone(), NetKind::Ground))
            } else if entry.kind.get_ref().as_str() == "power" {
                let chosen = net.clone().or_else(|| entry.net.clone());
                if let Some(n) = chosen {
                    entry.net = Some(n.clone());
                    Some((n, NetKind::Power))
                } else {
                    None
                }
            } else {
                net.clone().map(|n| (n, NetKind::Signal))
            };

            let refdes = entry.reference().to_owned();
            let first_pin = entry.pins.first().map(|p| p.pin.get_ref().clone());
            file.symbols.push(entry);

            if let (Some((net_name, net_kind)), Some(pin_name)) = (target_net, first_pin) {
                let terminal = format!("{refdes}.{pin_name}");
                if let Some(existing) = file.nets.iter_mut().find(|n| n.name().eq_ignore_ascii_case(&net_name)) {
                    existing.pins.push(spanned(terminal));
                } else {
                    file.nets.push(NetEntry {
                        name: spanned(net_name),
                        label: None,
                        label_hidden: false,
                        kind: net_kind,
                        pins: vec![spanned(terminal)],
                        waypoints: Vec::new(),
                    });
                }
            }
            ensure_unwired_pins_have_nets(file, &refdes);
            Ok(())
        }
        EditCommand::SetSymbolNet { refdes, net } => {
            let trimmed = net.trim();
            if trimmed.is_empty() {
                return Err(DocError::Invalid(format!("{refdes}: power net name must not be empty")));
            }
            let Some(sym) = file
                .symbols
                .iter_mut()
                .find(|s| s.reference().eq_ignore_ascii_case(refdes))
            else {
                return Err(DocError::NotFound(format!("unknown symbol '{refdes}'")));
            };
            if sym.kind.get_ref().as_str() != "power" {
                return Err(DocError::Invalid(format!(
                    "{}: only power symbols can change their target net",
                    sym.reference()
                )));
            }
            let sym_ref = sym.reference().to_owned();
            let first_pin = sym.pins.first().map(|p| p.pin.get_ref().clone());
            sym.net = Some(trimmed.to_owned());

            if let Some(pin_name) = first_pin {
                let terminal = format!("{sym_ref}.{pin_name}");
                let ground_name = file.circuit.ground.get_ref().clone();
                // Detach from any previous net (pruning empty non-ground nets)
                for n in &mut file.nets {
                    n.pins.retain(|p| !p.get_ref().eq_ignore_ascii_case(&terminal));
                }
                file.nets
                    .retain(|n| !n.pins.is_empty() || n.name().eq_ignore_ascii_case(&ground_name));
                // Attach to target net, creating it as a Power net if absent
                if let Some(existing) = file.nets.iter_mut().find(|n| n.name().eq_ignore_ascii_case(trimmed)) {
                    if !existing
                        .pins
                        .iter()
                        .any(|p| p.get_ref().eq_ignore_ascii_case(&terminal))
                    {
                        existing.pins.push(spanned(terminal));
                    }
                } else {
                    file.nets.push(NetEntry {
                        name: spanned(trimmed.to_owned()),
                        label: None,
                        label_hidden: false,
                        kind: NetKind::Power,
                        pins: vec![spanned(terminal)],
                        waypoints: Vec::new(),
                    });
                }
            }
            Ok(())
        }
        EditCommand::SetCircuitMeta { name, description } => {
            if let Some(n) = name {
                file.circuit.name = n.clone();
            }
            if let Some(d) = description {
                file.circuit.description = d.clone();
            }
            Ok(())
        }
        EditCommand::ReplaceFile { file: replacement, .. } => {
            *file = (**replacement).clone();
            Ok(())
        }
        EditCommand::SetBreadboardKind { kind } => {
            let bb = file.breadboard.get_or_insert_with(BreadboardSettings::default);
            bb.board = *kind;
            Ok(())
        }
        EditCommand::PlaceOnBreadboard {
            refdes,
            hole,
            rot,
            pin_holes,
        } => {
            if !slabvolt_circuit::valid_rot(*rot) {
                return Err(DocError::Invalid(format!(
                    "{refdes}: breadboard rot must be 0, 90, 180 or 270 (got {rot})"
                )));
            }
            let board_kind = file.breadboard.as_ref().map_or(BreadboardKind::Board830, |b| b.board);
            let norm_hole = hole.trim().to_ascii_uppercase();
            if !is_valid_hole_coord(&norm_hole, board_kind) {
                return Err(DocError::Invalid(format!(
                    "{refdes}: invalid breadboard hole '{hole}' for {}",
                    board_kind.as_str()
                )));
            }
            let mut norm_pins = BTreeMap::new();
            for (pin, coord) in pin_holes {
                let norm = coord.trim().to_ascii_uppercase();
                if !is_valid_hole_coord(&norm, board_kind) {
                    return Err(DocError::Invalid(format!(
                        "{refdes}.{pin}: invalid breadboard hole '{coord}' for {}",
                        board_kind.as_str()
                    )));
                }
                norm_pins.insert(pin.clone(), norm);
            }
            let Some(comp) = file
                .components
                .iter_mut()
                .find(|c| c.reference().eq_ignore_ascii_case(refdes))
            else {
                return Err(DocError::NotFound(format!("unknown component '{refdes}'")));
            };
            let existing_board = comp.breadboard.as_ref().and_then(|b| b.board.clone());
            comp.breadboard = Some(ComponentBreadboard {
                board: existing_board,
                hole: spanned(norm_hole),
                rot: *rot % 360,
                pin_holes: norm_pins,
            });
            file.breadboard.get_or_insert_with(BreadboardSettings::default);
            Ok(())
        }
        EditCommand::UnplaceFromBreadboard { refdes } => {
            let Some(comp) = file
                .components
                .iter_mut()
                .find(|c| c.reference().eq_ignore_ascii_case(refdes))
            else {
                return Err(DocError::NotFound(format!("unknown component '{refdes}'")));
            };
            comp.breadboard = None;
            Ok(())
        }
        EditCommand::AddBreadboardJumper {
            from,
            to,
            color,
            net,
            note,
        } => {
            let board_kind = file.breadboard.as_ref().map_or(BreadboardKind::Board830, |b| b.board);
            let norm_from = from.trim().to_ascii_uppercase();
            let norm_to = to.trim().to_ascii_uppercase();
            if !is_valid_hole_coord(&norm_from, board_kind) {
                return Err(DocError::Invalid(format!(
                    "invalid jumper start hole '{from}' for {}",
                    board_kind.as_str()
                )));
            }
            if !is_valid_hole_coord(&norm_to, board_kind) {
                return Err(DocError::Invalid(format!(
                    "invalid jumper end hole '{to}' for {}",
                    board_kind.as_str()
                )));
            }
            if norm_from == norm_to {
                return Err(DocError::Invalid(format!(
                    "jumper endpoints must differ (both '{norm_from}')"
                )));
            }
            let bb = file.breadboard.get_or_insert_with(BreadboardSettings::default);
            bb.jumpers.push(BreadboardJumper {
                from: spanned(norm_from),
                to: spanned(norm_to),
                color: color.clone(),
                net: net.clone(),
                note: note.clone(),
            });
            Ok(())
        }
        EditCommand::RemoveBreadboardJumper { index } => {
            let Some(bb) = file.breadboard.as_mut() else {
                return Err(DocError::NotFound(format!("unknown jumper index {index}")));
            };
            if *index >= bb.jumpers.len() {
                return Err(DocError::NotFound(format!("unknown jumper index {index}")));
            }
            bb.jumpers.remove(*index);
            Ok(())
        }
        EditCommand::Batch { cmds, .. } => {
            for c in cmds {
                execute_command(file, c)?;
            }
            Ok(())
        }
    }
}

fn net_priority(n: &NetEntry) -> u8 {
    match n.kind {
        NetKind::Ground => 3,
        NetKind::Power => 2,
        NetKind::Signal => {
            if n.label_hidden && n.pins.len() <= 1 {
                0
            } else {
                1
            }
        }
    }
}

fn pick_merge_winner(a: &NetEntry, idx_a: usize, b: &NetEntry, idx_b: usize) -> (usize, usize) {
    let pa = net_priority(a);
    let pb = net_priority(b);
    if pa > pb || (pa == pb && idx_a < idx_b) {
        (idx_a, idx_b)
    } else {
        (idx_b, idx_a)
    }
}

fn rewrite_net_references(file: &mut CircuitFile, old_name: &str, new_name: &str) {
    if file.circuit.ground.get_ref().eq_ignore_ascii_case(old_name) {
        file.circuit.ground = spanned(new_name.to_owned());
    }
    for l in &mut file.labels {
        if l.net().eq_ignore_ascii_case(old_name) {
            l.net = spanned(new_name.to_owned());
        }
    }
    for y in &mut file.symbols {
        if y.net.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(old_name)) {
            y.net = Some(new_name.to_owned());
        }
    }
    if let Some(val) = file.sim.ic.remove(old_name) {
        file.sim.ic.insert(new_name.to_owned(), val);
    }
}

fn rewrite_signal_ref(signal: &str, old: &str, new: &str) -> String {
    // Rewrites `i(OLD)`, `v(OLD.PIN)`, etc. when the token inside `(...)` matches `old`.
    let Some(open) = signal.find('(') else {
        return signal.to_owned();
    };
    let Some(close) = signal[open + 1..].find(')') else {
        return signal.to_owned();
    };
    let inner = &signal[open + 1..open + 1 + close];
    let replaced = if inner.eq_ignore_ascii_case(old) {
        new.to_owned()
    } else if let Some((r, p)) = validate::split_pin(inner)
        && r.eq_ignore_ascii_case(old)
    {
        format!("{new}.{p}")
    } else {
        return signal.to_owned();
    };
    format!("{}{replaced}{}", &signal[..=open], &signal[open + 1 + close..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use slabvolt_circuit::{ComponentSchematic, SchematicPin};

    fn sample_resistor(refdes: &str, at: [f32; 2]) -> ComponentEntry {
        ComponentEntry {
            reference: spanned(refdes.to_owned()),
            part: spanned("passive.resistor".to_owned()),
            at: Some(at),
            rot: 0,
            params: [("resistance".to_owned(), ParamValue::Number(330.0))].into(),
            seed: None,
            firmware: None,
            nc: Vec::new(),
            breadboard: None,
            schematic: Some(ComponentSchematic {
                id: None,
                label: None,
                groups: Vec::new(),
                body: [-12.0, -4.0, 12.0, 4.0],
                pins: vec![
                    SchematicPin {
                        pin: spanned("1".to_owned()),
                        id: None,
                        name: None,
                        at: [-16.0, 0.0],
                        dir: Dir::W,
                        stub: false,
                        slide: None,
                    },
                    SchematicPin {
                        pin: spanned("2".to_owned()),
                        id: None,
                        name: None,
                        at: [16.0, 0.0],
                        dir: Dir::E,
                        stub: false,
                        slide: None,
                    },
                ],
            }),
        }
    }

    #[test]
    fn new_empty_is_valid_and_clean() {
        let doc = CircuitDocument::new_empty();
        assert!(!doc.is_dirty());
        assert_eq!(doc.title(), "Untitled");
        assert_eq!(doc.suggested_filename(), "untitled.circuit.toml");
        let saved = doc.save_canonical();
        let parsed = parse(&saved).expect("new empty template must validate");
        assert!(slabvolt_circuit::same_content(&doc.file, &parsed));
    }

    #[test]
    fn place_component_creates_hidden_single_pin_nets_and_validates() {
        let mut doc = CircuitDocument::new_empty();
        doc.apply(EditCommand::PlaceComponent {
            entry: Box::new(sample_resistor("R1", [42.0, 19.0])),
        })
        .unwrap();

        assert!(doc.is_dirty());
        assert_eq!(doc.file.components[0].at, Some([44.0, 20.0]));
        // gnd + 2 hidden single-pin nets for R1.1 and R1.2
        assert_eq!(doc.file.nets.len(), 3);
        assert!(doc.file.nets[1].label_hidden);
        assert!(doc.file.nets[2].label_hidden);

        let saved = doc.save_canonical();
        parse(&saved).expect("draft with unwired component must pass format validation");
    }

    #[test]
    fn undo_redo_clears_dirty_flag_and_discarded_save_stays_dirty() {
        let mut doc = CircuitDocument::new_empty();
        doc.apply(EditCommand::PlaceComponent {
            entry: Box::new(sample_resistor("R1", [40.0, 40.0])),
        })
        .unwrap();
        assert!(doc.is_dirty());

        // Undo back to initial clean state clears dirty flag.
        assert!(doc.undo());
        assert!(!doc.is_dirty());
        assert!(doc.file.components.is_empty());

        // Redo restores exact state.
        assert!(doc.redo());
        assert!(doc.is_dirty());
        assert_eq!(doc.file.components.len(), 1);

        // Mark saved at position 1, undo to 0, then apply a divergent edit.
        doc.mark_saved(PathBuf::from("test.circuit.toml"));
        assert!(!doc.is_dirty());
        assert!(doc.undo());
        assert!(doc.is_dirty());
        doc.apply(EditCommand::SetCircuitMeta {
            name: Some("Branch B".to_owned()),
            description: None,
        })
        .unwrap();
        assert!(doc.is_dirty());
        assert_eq!(doc.saved_position, None);
        assert!(doc.undo());
        assert!(doc.is_dirty());
    }

    #[test]
    fn coalescing_merges_drag_and_respects_save_boundary() {
        let mut doc = CircuitDocument::new_empty();
        doc.apply(EditCommand::PlaceComponent {
            entry: Box::new(sample_resistor("R1", [40.0, 40.0])),
        })
        .unwrap();

        let key = Some(MergeKey::Move(1));
        doc.apply_coalesced(
            EditCommand::MoveItems {
                moves: vec![("R1".into(), [48.0, 40.0])],
                label_moves: vec![],
                affected_waypoints: vec![],
            },
            key.clone(),
        )
        .unwrap();
        doc.apply_coalesced(
            EditCommand::MoveItems {
                moves: vec![("R1".into(), [64.0, 40.0])],
                label_moves: vec![],
                affected_waypoints: vec![],
            },
            key.clone(),
        )
        .unwrap();
        // Place + 1 coalesced Move = 2 undo entries.
        assert_eq!(doc.history.undo_len(), 2);
        assert_eq!(doc.file.components[0].at, Some([64.0, 40.0]));

        // Save here, then continue dragging with the same key: must NOT coalesce across Save.
        doc.mark_saved(PathBuf::from("drag.circuit.toml"));
        doc.apply_coalesced(
            EditCommand::MoveItems {
                moves: vec![("R1".into(), [80.0, 40.0])],
                label_moves: vec![],
                affected_waypoints: vec![],
            },
            key,
        )
        .unwrap();
        assert_eq!(doc.history.undo_len(), 3);
        assert!(doc.is_dirty());
        assert!(doc.undo());
        assert!(!doc.is_dirty());
        assert_eq!(doc.file.components[0].at, Some([64.0, 40.0]));
    }

    #[test]
    fn history_cap_enforces_100_entries() {
        let mut doc = CircuitDocument::new_empty();
        for i in 1..=120 {
            doc.apply(EditCommand::SetCircuitMeta {
                name: Some(format!("Rev {i}")),
                description: None,
            })
            .unwrap();
        }
        assert_eq!(doc.history.undo_len(), DEFAULT_HISTORY_LIMIT);
        assert_eq!(doc.file.circuit.name, "Rev 120");
    }

    #[test]
    fn atomic_save_and_open_round_trip() {
        let dir = std::env::temp_dir().join(format!("slabvolt-e1-doc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("my-circuit.circuit.toml");

        let mut doc = CircuitDocument::new_empty();
        doc.apply(EditCommand::PlaceComponent {
            entry: Box::new(sample_resistor("R1", [40.0, 40.0])),
        })
        .unwrap();
        doc.apply(EditCommand::RotateItems {
            refs: vec!["R1".into()],
            label_indices: vec![],
            delta_deg: 90,
        })
        .unwrap();
        doc.apply(EditCommand::SetGroups {
            refs: vec!["R1".into()],
            groups: vec!["power".into()],
        })
        .unwrap();

        doc.save_to_path(&target).unwrap();
        assert!(!doc.is_dirty());
        assert_eq!(doc.path.as_deref(), Some(target.as_path()));

        // Verify no stray .tmp files remain.
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["my-circuit.circuit.toml"]);

        // Re-open and compare canonical content.
        let reopened = CircuitDocument::open_from_path(&target).unwrap();
        assert!(!reopened.is_dirty());
        assert_eq!(reopened.file.components[0].rot, 90);
        assert_eq!(
            reopened.file.components[0].schematic.as_ref().unwrap().groups,
            vec!["power"]
        );
        assert_eq!(reopened.save_canonical(), doc.save_canonical());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn demo_forks_on_first_edit_into_unsaved_copy() {
        let base = CircuitDocument::new_empty().file;
        let mut doc = CircuitDocument::from_demo(base);
        assert!(doc.is_demo());
        assert!(!doc.is_dirty());

        doc.apply(EditCommand::PlaceComponent {
            entry: Box::new(sample_resistor("R1", [20.0, 20.0])),
        })
        .unwrap();
        assert!(!doc.is_demo());
        assert!(doc.is_dirty());
        assert_eq!(doc.path, None);
        assert_eq!(doc.save(), Err(DocError::NoPath));
    }

    #[test]
    fn connect_rename_label_and_power_symbol_round_trip() {
        let mut doc = CircuitDocument::new_empty();
        doc.apply(EditCommand::PlaceComponent {
            entry: Box::new(sample_resistor("R1", [40.0, 40.0])),
        })
        .unwrap();
        doc.apply(EditCommand::PlaceComponent {
            entry: Box::new(sample_resistor("R2", [100.0, 40.0])),
        })
        .unwrap();
        doc.apply(EditCommand::ConnectPins {
            from: PinRef::new("R1", "2"),
            to: PinRef::new("R2", "1"),
            waypoints: vec![[70.0, 40.0]],
        })
        .unwrap();

        let shared_net = doc
            .file
            .nets
            .iter()
            .find(|n| n.pins.len() == 2)
            .expect("merged net")
            .name()
            .to_owned();
        doc.apply(EditCommand::PlaceLabel {
            entry: LabelEntry {
                net: spanned(shared_net.clone()),
                at: [72.0, 40.0],
                rot: 0,
                kind: LabelKind::Local,
            },
        })
        .unwrap();
        doc.apply(EditCommand::PlaceSymbol {
            entry: Box::new(SymbolEntry {
                reference: spanned(String::new()),
                kind: spanned("power".to_owned()),
                net: Some("vdd".to_owned()),
                id: None,
                at: [40.0, 12.0],
                rot: 0,
                groups: vec!["power".into()],
                body: [-8.0, -8.0, 8.0, 0.0],
                pins: vec![SchematicPin {
                    pin: spanned("1".to_owned()),
                    id: None,
                    name: None,
                    at: [0.0, 0.0],
                    dir: Dir::S,
                    stub: false,
                    slide: None,
                }],
            }),
            net: None,
        })
        .unwrap();
        doc.apply(EditCommand::RenameComponent {
            old: "R1".into(),
            new: "R_LED".into(),
        })
        .unwrap();

        let saved = doc.save_canonical();
        let reparsed = parse(&saved).expect("full circuit with labels and power symbol must validate");
        assert!(reparsed.components.iter().any(|c| c.reference() == "R_LED"));
        assert_eq!(reparsed.labels.len(), 1);
        assert_eq!(reparsed.symbols.len(), 1);
        assert_eq!(reparsed.symbols[0].reference(), "PWR1");
        assert_eq!(reparsed.symbols[0].net.as_deref(), Some("vdd"));
    }

    #[test]
    fn breadboard_place_move_unplace_and_undo_round_trip() {
        let mut doc = CircuitDocument::new_empty();
        doc.apply(EditCommand::PlaceComponent {
            entry: Box::new(sample_resistor("R1", [40.0, 40.0])),
        })
        .unwrap();

        doc.apply(EditCommand::PlaceOnBreadboard {
            refdes: "R1".into(),
            hole: "E12".into(),
            rot: 0,
            pin_holes: BTreeMap::new(),
        })
        .unwrap();
        assert_eq!(
            doc.file.components[0]
                .breadboard
                .as_ref()
                .map(|b| b.hole.get_ref().as_str()),
            Some("E12")
        );

        // Coalesced drag move across two holes collapses to a single undo step.
        let mk = MergeKey::MoveBreadboard(7);
        doc.apply_coalesced(
            EditCommand::PlaceOnBreadboard {
                refdes: "R1".into(),
                hole: "E14".into(),
                rot: 0,
                pin_holes: BTreeMap::new(),
            },
            Some(mk.clone()),
        )
        .unwrap();
        doc.apply_coalesced(
            EditCommand::PlaceOnBreadboard {
                refdes: "R1".into(),
                hole: "E16".into(),
                rot: 90,
                pin_holes: BTreeMap::new(),
            },
            Some(mk),
        )
        .unwrap();
        assert_eq!(
            doc.file.components[0]
                .breadboard
                .as_ref()
                .map(|b| (b.hole.get_ref().as_str(), b.rot)),
            Some(("E16", 90))
        );

        assert!(doc.undo());
        assert_eq!(
            doc.file.components[0]
                .breadboard
                .as_ref()
                .map(|b| (b.hole.get_ref().as_str(), b.rot)),
            Some(("E12", 0))
        );
        assert!(doc.redo());
        assert_eq!(
            doc.file.components[0]
                .breadboard
                .as_ref()
                .map(|b| (b.hole.get_ref().as_str(), b.rot)),
            Some(("E16", 90))
        );

        // Unplace keeps component in schematic but clears breadboard placement.
        doc.apply(EditCommand::UnplaceFromBreadboard { refdes: "R1".into() })
            .unwrap();
        assert!(doc.file.components[0].breadboard.is_none());
        assert_eq!(doc.file.components.len(), 1);
        assert!(doc.undo());
        assert!(doc.file.components[0].breadboard.is_some());
    }

    #[test]
    fn breadboard_jumpers_board_kind_and_canonical_save() {
        let mut doc = CircuitDocument::new_empty();
        doc.apply(EditCommand::SetBreadboardKind {
            kind: BreadboardKind::Board400,
        })
        .unwrap();
        assert_eq!(
            doc.file.breadboard.as_ref().map(|b| b.board),
            Some(BreadboardKind::Board400)
        );

        // Hole A60 is invalid on a 400-point board (30 columns max).
        let err = doc.apply(EditCommand::AddBreadboardJumper {
            from: "A1".into(),
            to: "A60".into(),
            color: Some("orange".into()),
            net: None,
            note: None,
        });
        assert!(err.is_err());

        // Same hole for from and to is rejected.
        let same_err = doc.apply(EditCommand::AddBreadboardJumper {
            from: "E5".into(),
            to: "e5".into(),
            color: None,
            net: None,
            note: None,
        });
        assert!(same_err.is_err());

        doc.apply(EditCommand::AddBreadboardJumper {
            from: "E5".into(),
            to: "T+3".into(),
            color: Some("red".into()),
            net: Some("vcc".into()),
            note: None,
        })
        .unwrap();
        assert_eq!(doc.file.breadboard.as_ref().unwrap().jumpers.len(), 1);

        let saved = doc.save_canonical();
        let reparsed = parse(&saved).expect("breadboard circuit must round-trip cleanly");
        assert_eq!(reparsed.breadboard.as_ref().unwrap().board, BreadboardKind::Board400);
        assert_eq!(reparsed.breadboard.as_ref().unwrap().jumpers.len(), 1);

        doc.apply(EditCommand::RemoveBreadboardJumper { index: 0 }).unwrap();
        assert!(doc.file.breadboard.as_ref().unwrap().jumpers.is_empty());
        assert!(doc.undo());
        assert_eq!(doc.file.breadboard.as_ref().unwrap().jumpers.len(), 1);
    }
}
