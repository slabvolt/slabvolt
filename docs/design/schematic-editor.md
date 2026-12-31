# Schematic editor (P3 / 0.2)

Status: M0 (this document, #174) and Editor E1 to E5 are on `main` (#175, #176, #178, #179 and #180): the editable document with New, Save and Save As, the parts palette and placement, click-to-wire with waypoints and net labels, the properties Inspector, and live re-simulation with the Checks panel. Editor E6 (starter parts, PR #223) and Editor E7 (onboarding) are not on `main` yet. Phases M0 and E1 to E7 are planned in P3 / 0.2 (section 9).
Date: 2026-12-23.
Related: [`DESIGN_AND_PLAN.md`](../DESIGN_AND_PLAN.md) §9 (user interface and instruments), §13.1 (licensing); [`ROADMAP.md`](../ROADMAP.md) (P3 Editor 0.2); [`wire-routing.md`](wire-routing.md) (orthogonal router, hops, rip-up, waypoints, re-edit); [`component-packs.md`](component-packs.md) (format-1 packs and data-only `[symbol]`); [`compatibility-checks.md`](compatibility-checks.md) (cited ratings and first-slice ERC); [`model-and-waveform-interop.md`](model-and-waveform-interop.md) §3.1 (always-on simulation); [`UX-Research/Screens/schematic-editor-canvas.md`](../UX-Research/Screens/schematic-editor-canvas.md) (pointer gestures); [`rfcs/0003-circuit-file.md`](../../rfcs/0003-circuit-file.md) (`*.circuit.toml` format 1).

**Goal (0.2 exit criteria):** in the desktop app, the user creates a circuit from scratch on the schematic: places analog and logic parts from the palette, wires them, sets values and references, saves and loads a canonical `*.circuit.toml` file, runs the simulation continuously (with an explicit pause), reads live solver values on the canvas and instruments, sees electrical-rule and solver errors that name the component, and inspects the live BOM.

**Scope for 0.2 (schematic only):** placing ESP32 and Z80 firmware parts (and the firmware-file picker they need) and the breadboard editor are deferred to P3b (0.3). The Classic look stays the default and pixel-identical for existing demos; readings always come from the solver (never faked); golden re-records require explicit approval.

---

## 1. Current state

What exists on `main` today, and what the editor builds directly on:

| Piece | Where it lives today | Role in the editor |
|---|---|---|
| Circuit file format 1 (`CircuitFile`, `ComponentEntry`, `SymbolEntry`, `NetEntry`, `SchematicPin`, `save`, `parse`, `diagnostics`) | `slabvolt-circuit-format` (MIT OR Apache-2.0, `wasm32`-safe) | On-disk canonical format; `NetEntry.waypoints` already exists; `save(parse(text)) == text` |
| Parts-aware circuit checks, normalization, builder, BOM, file I/O (`PartsIndex`, `check_parts`, `check_signals`, `normalize`, `build`, `bom::bom_lenient`, `rail_warnings`) | `slabvolt-circuit` (AGPL) | Elaborates a `CircuitFile` into a `Session`, builds BOM, normalises ref/pin case |
| Format-1 component packs and data-only `[symbol]` (`PartFile`, `Variant`, `Symbol`, `SYMBOL_CLASSES`, `parse_part`) | `slabvolt-parts` (MIT OR Apache-2.0) | Palette catalogue, pin definitions, value-selected BOM variants, symbol geometry |
| Orthogonal wire router, invariants, hops, current-flow overlay (`Schematic`, `Component`, `Net`, `Route`, `GRID = 4.0`, `from_circuit`, `route`, `check`, `poly_with_hops`) | `slabvolt-ui::wiring` (pure Rust, compiles without `gui`) | Deterministic routing, T-junctions, hop arcs, clearance checks, current-flow segments |
| Data-only symbol painter (`pack_symbol::paint`, `Frame`, `State`, `Style`) | `slabvolt-ui::pack_symbol` | Paints component symbols from `part.toml` `[symbol]` with no per-part Rust drawing |
| Live simulation worker (`LiveSession`, `Command`, `Snapshot`, `SessionSim`) | `slabvolt-ui::live`, `slabvolt-ui::session_sim` | Runs the kernel off the UI thread; publishes immutable `Snapshot`s; recovers from failed steps |
| Desktop shell, theme tokens, non-blocking status strip, Open dialog (`SlabvoltDemo`, `Theme`, `open::pick_circuit`) | `slabvolt-ui::demo`, `theme`, `status`, `open`, `slabvolt-app` | Hosts the canvas, transport, Classic default theme, Cyber-brutalist option, `rfd` file dialogs |

Key gaps this design addresses:
1. `SlabvoltDemo` currently opens read-only demos or external files (`DemoKind::Open`) via a global `OpenedCircuit` slot; there is no mutable in-memory document, undo stack, dirty flag, or New/Save/Save As flow.
2. `slabvolt-circuit-format` has `ComponentEntry.at` and `ComponentSchematic`, but no component orientation (`rot`), no `power` symbol kind (`SYMBOL_KINDS` is currently `&["ground"]`), and `validate::diagnostics` requires every non-`stub`, non-`nc` schematic pin to be on a net (RFC 0003 rule 6: *"R1.2 is drawn but not on any net"*). That conflicts with a newly placed, unwired part.
3. `wiring::from_circuit` draws only components that carry an inline `[component.schematic]` block; it does not yet take default geometry from the pack `[symbol]`.
4. `wiring::from_circuit` copies `NetEntry.waypoints` into `Net.waypoints`, but `wiring::router::route` does not yet route through them, and there is no interactive trace re-edit.
5. `LiveSession` plays a `DemoKind` (a built-in demo or the one opened file, `DemoKind::Open`) through its `Command` channel (`SetKind`, `SetPlaying`, `SetSpeed`, `SetPot`, `SetButton`, `SetSupply`, `SetMeters`, …). There is no command to re-elaborate from an edited in-memory `CircuitFile`, and no labelled preview fallback.

---

## 2. Crate boundaries and licensing

Slabvolt™ splits permissive interop crates (MIT OR Apache-2.0, `scripts/check-permissive-crates.py`) from AGPL application crates. The editor keeps that boundary clean and stays `wasm32`-compatible for P4:

| Crate | Licence | Editor responsibility |
|---|---|---|
| `slabvolt-circuit-format` | MIT OR Apache-2.0 | Additive format-1 schema fields: optional `rot` on `ComponentEntry` and `SymbolEntry`; `SYMBOL_KINDS` extended with `"power"`; optional `SymbolEntry.net`; the `[[label]]` table (`LabelEntry`); optional `groups` on `ComponentSchematic` and `SymbolEntry`; optional `label_hidden` on `NetEntry` (section 3.5). Canonical `save` gains these fields and a fixed position for `[[label]]`. Structural validation gains checks for the new fields; the one-pin-net drafts (section 3.2) need no validation change |
| `slabvolt-parts` | MIT OR Apache-2.0 | Format-1 packs (`[symbol]` defaults for every placeable analog/logic part, optional `ref_prefix` or derived prefix, cited ratings for E5 checks, `Variant.params` for E4 BOM matching) |
| `slabvolt-circuit` | AGPL-3.0-or-later | Elaborating an in-memory `CircuitFile` (`build`), ERC/compatibility rule engine (data-only `CheckFinding`s shared by UI and CLI), `bom_lenient` |
| `slabvolt-ui` (non-`gui` modules) | AGPL-3.0-or-later | **`editor::doc`** (mutable `CircuitDocument`, `EditCommand`, undo/redo history, dirty tracking, ref allocation), **`wiring`** (waypoint-aware router, segment hit-testing, trace re-edit invariants). Pure Rust, unit-tested without a window |
| `slabvolt-ui` (`gui` modules) | AGPL-3.0-or-later | **`editor::canvas`** (Classic-look interactive canvas, pan/zoom/snap, tool state machine, ghost previews), **`editor::palette`** (parts drawer), **`editor::inspector`** (properties panel), **`editor::checks`** (non-blocking ERC panel), **`live`** (in-memory re-elaboration command) |
| `slabvolt-app` | AGPL-3.0-or-later | Unchanged thin native host (`eframe`, window title `"Slabvolt"`, close-with-unsaved-changes prompt via `ViewportCommand::CancelClose`) |

No new crate is required for 0.2. If P3b breadboard editing or `slabvolt-kicad` later needs `CircuitDocument` or `wiring` without `egui`, `editor::doc` and `wiring` are already isolated behind `#[cfg(not(feature = "gui"))]`-safe pure-Rust modules and can be extracted into a dedicated crate with no API rewrite.

---

## 3. Document model (`CircuitDocument`)

### 3.1 Single source of truth

The authoritative editable state is an owned `slabvolt_circuit_format::CircuitFile` wrapped in `CircuitDocument`. There is **no parallel shadow graph** that can drift from the saved TOML:

- Every user edit mutates the `CircuitFile` exclusively through an `EditCommand` (section 4).
- Derived views—the routed `wiring::Schematic`, the `Bom`, ERC `CheckFinding`s, and the running `Session`—are pure functions of `(CircuitFile, PartsIndex)`, invalidated by a monotonic `revision: u64` counter.
- Canonical `save(&doc.file)` is the sole serialiser. Saving does not invent a second file format or lose user waypoints, probes, instruments, or `[sim]` settings.

```rust
pub struct CircuitDocument {
    /// Canonical editable circuit data (RFC 0003 format 1).
    pub file: CircuitFile,
    /// Backing file path on native desktop; `None` for an unsaved "New" circuit.
    pub path: Option<PathBuf>,
    /// Monotonic counter bumped on every applied, undone, or redone command; used
    /// only to invalidate derived views and to drop stale worker results.
    pub revision: u64,
    /// History position: 0 for a fresh document, +1 per applied command, -1 per undo.
    pub position: u64,
    next_position: u64,
    /// `position` at the last successful Save / Open / New; `None` once that
    /// position has been discarded (a new edit after undo dropped the redo stack).
    pub saved_position: Option<u64>,
    /// Bounded undo/redo history (section 4).
    pub history: History,
    /// Active selection (refs, net names, segment/waypoint handles); not saved to disk.
    pub selection: Selection,
}
```

**Dirty flag:** `doc.is_dirty()` is `doc.saved_position != Some(doc.position)`. Undoing or redoing back to the saved position clears the dirty flag. If the user saves, undoes, then makes a different edit, the saved position is gone from the history, so `saved_position` becomes `None` and the document stays dirty.

### 3.2 Incomplete (draft) circuits vs. runnable circuits

When the user clicks **New**, places a resistor `R1` and has not wired it yet, the circuit is a valid **draft** even though it cannot yet elaborate cleanly:

- **New circuit template:** `format = 1`, `circuit.name = "Untitled"`, `circuit.ground = "gnd"` and one empty `[[net]] name = "gnd" kind = "ground" pins = []`. Checked on `main`: `slabvolt circuit check` accepts this file, and `slabvolt run` simulates it.
- **Unwired pins in a draft:** RFC 0003 rule 6 requires every drawn pin that is not a `stub` and not in `nc` to be on a net, so a file with a freshly placed `R1` is rejected today. Marking those pins `nc` is not a fix: an `nc` pin is tied to ground through 1 TΩ (`slabvolt_engine::NC_TIE_OHMS`), which would change the circuit.
- **Decided: one-pin nets, hidden in the UI.** The editor gives every unwired drawn pin its own single-pin net (`net1`, `net2`, …). Checked on `main`: a file with `R1` and two single-pin nets passes `slabvolt circuit check`, so **no format or validation change is needed to save drafts**. `slabvolt run` on that file stops with `the circuit does not elaborate: invariant: ground net 'gnd' has no pins: nothing returns to ground`; the editor shows that as the E5 finding *"no ground"* and keeps the schematic drawn.
- **Hidden in the UI:** a single-pin net is drawn as nothing but the pin itself (no stub, no net name), and the hidden-label rule of section 3.5 keeps its auto name off the canvas. The loose pin looks unwired, as the user expects.
- **ERC view:** E5 reports each single-pin net that is not a deliberate `nc` as `erc.floating_pin`, naming `REF.PIN`. When the user wires that pin, its single-pin net is absorbed into the target net.
- **Save:** drafts save as they are, and reopening them restores every part and wire.

### 3.3 Coordinates, grid discipline, and rotation

- **Grid pitch:** `wiring::GRID = 4.0` schematic units (the existing router grid). All placed component origins, pin anchors, waypoints, and symbol origins snap to multiples of `GRID` (4.0) on placement and drag.
- **Additive format-1 fields** (keeping `format = 1`, backwards-compatible with all existing demos):
  - `ComponentEntry.rot: u16` (`#[serde(default)]`, values `0 | 90 | 180 | 270` clockwise in degrees; omitted in canonical `save` when `0`).
  - `SymbolEntry.rot: u16` (same convention; omitted when `0`).
  - **Decided: `rot` plus synced rotated coordinates.** `rot` records the orientation. Every rotate also rewrites the item's `[component.schematic]` (or `[[symbol]]`) body, pin `at` positions and pin `dir` values to the rotated geometry, in the same `RotateItems` command. The stored coordinates are therefore always the geometry as drawn, so the router, `wiring::from_circuit`, probes and any reader that ignores `rot` see the right pin positions. `rot` is never applied on top of stored coordinates again. When a component has no inline block (geometry taken from `part.toml` `[symbol]`), the rotate writes a `[component.schematic]` block holding the rotated copy, so the two always agree.
  - **Consistency check:** on load, the editor compares stored coordinates with the unrotated geometry turned by `rot`. If they disagree (for example after a hand edit), the stored coordinates win and the editor sets `rot` to match, with a non-blocking note in the console.
  - `SYMBOL_KINDS`: extend from `&["ground"]` to `&["ground", "power"]`. A `power` symbol carries an optional `net: Option<String>` (e.g. `"vdd"`, `"3v3"`, `"5v"`); its printed text is the symbol's `ref`, as for `ground` symbols today. Placing a power flag binds its pin to that named power net with `kind = "power"`.
  - **Default geometry from `part.toml`:** today, `wiring::from_circuit` skips components that lack an inline `[component.schematic]` block. In E2, when `ComponentEntry.schematic` is `None`, `from_circuit` synthesises the body and pins directly from `part.toml`'s `[symbol]` (`body` + `[[symbol.anchor]]`), transformed by `at` and `rot`. This is the `[symbol]`-defaults step that RFC 0003 already allows inside format 1 (`[component.schematic]` becomes an override). Inline `[component.schematic]` blocks stay as they are in existing demos. The synthesised block is written into the file on the first rotate or group assignment, holding the current (possibly rotated) geometry.
  - **Rotation semantics:** rotating a component by 90° clockwise turns pin offsets around the body centre, rotates each pin's `Dir` (`N -> E -> S -> W -> N`), swaps body width and height, and snaps the result back to `GRID`. Text labels (refdes, value) always render upright, outside the body rect.
  - **Forward compatibility:** RFC 0003 allows new optional keys inside format 1, but every table uses `deny_unknown_fields`, so an older build refuses a file that carries `rot`, a `power` symbol, a `[[label]]`, `groups` or `label_hidden`. The 0.2 release notes say so.

### 3.4 Reference designators and net naming

- **Auto-annotation on place:** when placing a part, pick the lowest unused positive integer for its prefix:
  - Taken from an optional `[part] ref_prefix` when the pack sets one, otherwise derived from `[symbol] class`: `R` (resistor/potentiometer), `C` (capacitor), `D` (diode/LED/photodiode), `Q` (npn/pnp/nmos/pmos), `U` (box/logic/timer/regulator/op-amp), `SW` (switch), `M` (motor), `PSU` (supply), `GND` / `PWR` (symbols).
  - Case-insensitive uniqueness across `components` and `symbols` (matching `validate::ref_table`).
- **Auto-named nets:** clicking pin to pin creates `net1`, `net2`, … (lowest unused) with `kind = "signal"`, unless either endpoint is already on a named net (in which case it joins that net) or is a `ground` / `power` symbol (in which case it joins `[circuit] ground` or the power symbol's net).
- **Safe rename (E4):** renaming a component ref (`R1 -> R_LED`) or a net (`net1 -> led_anode`) is a single atomic `EditCommand` that updates all references in `nets[*].pins`, `probes[*].signal`, `instruments[*].probes`, `labels[*].net`, power symbols' `net`, and `circuit.ground` (if the ground net is renamed), then runs `slabvolt_circuit::library::normalize`.

### 3.5 Net labels: the `[[label]]` table (decided)

A net label is its own placed object, so the user can put a label at an exact point, move and rotate it on its own, and join parts of a busy sheet by name without drawing long wires.

```toml
[[label]]
net = "vdd"        # the net this label names; must name a [[net]]
at = [120, 48]     # anchor on the grid, where the label touches its wire, pin stub or pin
rot = 0            # optional, 0 | 90 | 180 | 270; omitted when 0
kind = "local"     # optional, reserved for local / global / off-sheet later; omitted in 0.2
```

- **Format:** `CircuitFile.labels: Vec<LabelEntry>`, additive inside `format = 1`. Canonical `save` writes labels after the nets, in file order, and omits `rot = 0` and the default `kind`.
- **Attachment:** a label's `at` must lie on a wire, pin stub or pin of the net it names (a keepout for the router, like other label boxes). Validation reports a label whose `net` is unknown, or whose `at` is not on that net, with its line and column.
- **Connect by name:** every label names a net. Placing a label with the name of another net on a wire joins the wire's net into that net (one `PlaceLabel` inside a `Batch`), so connectivity always stays explicit in `[[net]].pins`. The preview shows *"Joins net VDD"* before the click. Deleting a label never disconnects anything; it only removes the drawing.
- **Default net names:** each `[[net]]` keeps its own optional `label` text, which existing demos draw. To avoid drawing both, nets get an optional `label_hidden: bool` (default `false`, omitted when false). The editor sets it on a net once the user places a `[[label]]` for that net, and on the hidden one-pin nets of section 3.2. Existing files are unchanged.

### 3.6 Component groups and visual layers (decided)

Components can belong to named groups (subsystems), for example `power`, `mcu` or `display`. The user can show, dim or hide a group on the canvas as a purely visual filter.

- **Format:** optional `groups = ["power"]` on `[component.schematic]` and on `[[symbol]]` (`Vec<String>`, default empty, omitted when empty). A component may be in several groups. Group names are free text; the editor lists the distinct names in use.
- **Model:** the field is part of the E1 document and format work, with canonical save and round-trip tests, so E4 only adds the control.
- **Filter state is view state:** each group's display mode (show, dim, hide) lives in the UI session, like the selection. It is not saved in the circuit file and not undoable.
- **No effect on the circuit:** hiding or dimming never changes `CircuitFile` nets, the elaborated netlist, the live simulation, readings, ERC or the BOM. A hidden component's wires are hidden with it; wires that continue to visible components are drawn up to the hidden part.
- **Hidden items:** cannot be selected or hit-tested while hidden. A click on a Checks finding that names a hidden component switches its group back to show, then highlights it.
- **Edits still work:** deleting, moving or wiring hidden parts is not possible by pointer, but undo/redo and file operations act on the whole document as usual.

---

## 4. Command and undo/redo model

### 4.1 Design choice: reversible typed commands with snapshot fallback

Every mutation goes through `EditCommand`. Commands are small, serialisable-friendly, deterministic structs executed by `CircuitDocument::apply(cmd)`:

| Command | Effect | Inverse / Undo |
|---|---|---|
| `PlaceComponent { entry }` | Appends component, allocates ref | Removes component by ref |
| `DeleteSelection { refs, nets }` | Removes selected components, symbols, labels, wires or waypoints, and now-empty non-ground nets | Restores exact removed entries, pin order, probes, and waypoints |
| `MoveItems { moves: Vec<(String, [f32; 2])>, affected_waypoints }` | Translates selected components, symbols or labels on grid; clears or shifts attached waypoints; a moved label must stay on its net | Restores prior `at` positions and waypoints |
| `RotateItems { refs, delta_deg }` | Rotates selected components, symbols or labels by ±90°; updates `rot` and rewrites the stored rotated body and pin geometry (section 3.3) | Applies `-delta_deg` and restores the prior geometry |
| `SetParam { refdes, key, value }` | Sets or removes a parameter in `ComponentEntry.params` (e.g. `resistance`) | Restores prior `Option<ParamValue>` |
| `SetVariant { refdes, variant_params }` | Applies a chosen `part.toml` variant's `params` map | Restores prior `params` map |
| `RenameComponent { old, new }` | Renames refdes and rewrites all `REF.PIN` and probe signal refs | Swaps `new -> old` |
| `ConnectPins { from: PinRef, to: PinRef, waypoints }` | Creates a net, extends an existing net, or merges two nets | Restores prior `Vec<NetEntry>` slice |
| `DisconnectPin { net, pin }` | Detaches one pin (or deletes a 2-pin wire) and cleans up orphan nets | Restores prior net(s) |
| `SetNetName { net, name, label, kind }` | Renames a net / sets its display text / changes its kind (merging if the name matches an existing net); rewrites `labels[*].net` | Restores prior net(s) and labels |
| `PlaceLabel { entry }` | Adds a `[[label]]`; when its name joins nets, wrapped in a `Batch` with the merge | Removes the label |
| `SetLabel { index, net, kind }` | Changes which net a label names, or its reserved `kind` | Restores prior values |
| `SetGroups { refs, groups }` | Sets the group list of selected components or symbols (section 3.6) | Restores prior lists |
| `EditWaypoints { net, waypoints }` | Replaces a net's waypoint list (segment drag, bend add/move/delete, or Clear/Autoroute) | Restores prior `Vec<[f32; 2]>` |
| `PlaceSymbol { entry, net }` | Places a `ground` or `power` symbol and optionally binds it to a net | Removes symbol and restores net |
| `Batch { label, cmds: Vec<EditCommand> }` | Groups compound edits (e.g. paste, duplicate, place+auto-connect) into one undo step | Undoes in reverse order |

**How undo works.** Each history entry keeps the typed command plus the `CircuitFile` as it was before and after the command:
`HistoryEntry { label: String, command: EditCommand, before: CircuitFile, after: CircuitFile, merge_key: Option<MergeKey> }`.
A `CircuitFile` for a 100-part schematic is a few kilobytes in memory, so storing both states is cheap. The typed command stays as the record of what happened (labels, tests, a later macro or scripting hook). This gives:
- **No inverse bugs:** undo restores `before` and redo restores `after`, exactly, even for net merges, probe rewrites and multi-item deletes (matching the UX-Research canvas spec §7: *"operate on immutable snapshots for undo/ECO so no topology is ever lost silently"*).
- **Command coalescing:** continuous drags (moving a part across 20 frames, scrubbing a resistance slider, typing a reference name) share a `MergeKey` (e.g. `Move(selection_hash)` or `EditParam(refdes, key)`) within a short gesture window so pressing `Ctrl+Z` undoes the whole drag or value edit in one step, not one pixel or keystroke at a time.
- **Bounded memory:** ring/vec cap of **100 undo entries** (configurable); applying a new command clears the redo stack.
- **Status / menu labels:** every entry carries a human label (`"Move R1"`, `"Wire R1.2 to D1.A"`, `"Set R1 resistance = 470 Ω"`) shown in tooltips and the Edit menu.

### 4.2 File lifecycle: New, Open, Save, Save As

- **New (`Ctrl+N`):** if `doc.is_dirty()`, shows an inline non-blocking confirmation bar in the top strip (*"Unsaved changes in <name> — [Save] [Discard] [Cancel]"*, never a jarring modal dialog if avoidable, with native close guard on window exit). Resets to the empty template (`path = None`), clears history, and switches the sim worker to the new document.
- **Open (`Ctrl+O`):** reuses `open::pick_circuit` (background `rfd` thread). Loads via `slabvolt_circuit_format::parse` and sets `doc.path = Some(path)`, `saved_position = Some(position)`. Opening a broken file reports the error with line/column in the status strip and console and keeps the current document untouched.
- **Save (`Ctrl+S`):** if `doc.path` is `Some(p)`, runs `normalize`, serialises via `slabvolt_circuit_format::save(&doc.file)`, writes atomically (write to `.tmp` sibling then rename, so a crash never truncates a circuit file), and sets `saved_position = Some(position)`. If `doc.path` is `None`, triggers **Save As**.
- **Save As (`Ctrl+Shift+S`):** opens a background `rfd` save dialog with the same `Slabvolt circuit` filter as `open::pick_circuit` (defaulting to `<sanitised-circuit-name>.circuit.toml`), writes atomically, updates `doc.path` and `open_prefs`, and updates `saved_position`.
- **Editing a shipped demo:** opening a built-in demo (`blink`, `ne555-astable`, etc.) starts it as a read-only demo view until the user makes the first edit (or clicks **Edit copy**), (decided: copy on first edit) at which point it forks into an editable `CircuitDocument` with `path = None` (`Save` prompts **Save As**) so built-in demos are never overwritten.

---

## 5. Wire, waypoint, and trace re-edit model (E3)

This extends `docs/design/wire-routing.md` phases 6 and 7 onto `slabvolt-ui::wiring`.

### 5.1 Connectivity vs. geometry

- **Connectivity is primary:** `NetEntry.pins` defines which pins are electrically connected. Moving a component never disconnects a wire; the router recomputes segments to keep pins attached.
- **Waypoints are hints, not raw freehand lines:** `NetEntry.waypoints: Vec<[f32; 2]>` stores grid-snapped bend/via-points that constrain the A* router for that net.
- **Invariants stay non-negotiable:** every auto-routed and user-edited trace is checked by `wiring::check`:
  - orthogonal segments on `GRID = 4.0`;
  - perpendicular pin stubs ≥ 1 grid step;
  - no component body or keepout intersection (with `CLEARANCE = GRID`);
  - no foreign-net colinear/coincident overlap;
  - degree-3 T-junctions only (never 4-way dots);
  - crossings drawn as semicircular hops (`wiring::poly_with_hops`), never dots.

### 5.2 Routing with waypoints

When `net.waypoints` is non-empty:
1. Snap each waypoint to `GRID`; reject any waypoint inside a component body + clearance (during drag, clamp the preview to the nearest valid grid cell and show a subtle muted outline rather than crossing a body).
2. Route the net's terminals and waypoints in deterministic order using the existing A* maze router, treating each waypoint as a mandatory intermediate target on the net's Steiner/trunk tree.
3. If a user drags a **horizontal or vertical segment** perpendicular to itself, insert/update two corner waypoints flanking that segment so the rest of the net stays stable while the dragged span moves smoothly.
4. **Re-autoroute net:** right-click a net → **Autoroute net** (`R` stays rotate) clears `net.waypoints` via `EditWaypoints { net, waypoints: vec![] }`, returning the net to pure automatic routing (undoable).

### 5.3 Net labels, ground, and power symbols

- **Ground symbol (`kind = "ground"`):** connects its single pin to `[circuit] ground`. Every `GND` symbol is a terminal of that one ground net, as in the demos today (the blink file lists `GND.1` on `gnd`). The router draws each symbol's short stub and routes the ground net with its existing power-and-ground-first order.
- **Power symbol (`kind = "power"`):** e.g. `+3V3`, `+5V`, `VCC`. Connects its single pin to the named power net (`kind = "power"`). Any two power symbols (or net labels) with the same net name are electrically joined.
- **Net label (decided):** a placed `[[label]]` (section 3.5) with its own `at` and `rot`. Place it with `L` or from the palette's Power/Sym group, click the wire, pin stub or pin it belongs to, and type the net name. A name that matches another net joins the two nets, with the preview *"Joins net VDD"*. `R` rotates the selected label, dragging moves it along or onto its net, and deleting it removes only the drawing. Labels with the same name, and power symbols naming that net, are electrically joined because the nets are merged in `[[net]]`.

---

## 6. Classic-look interaction specification

All colours, strokes, radii, and typography come from `slabvolt_ui::theme::Theme` (never hard-coded in painters). **Classic** is the default and must remain pixel-identical for existing demos; the optional **Cyber-brutalist** theme uses the exact same interaction model and `Theme` tokens (no gradients, shadows, easing, or modal errors; colour only for data).

### 6.1 Workspace layout (Classic default)

```
┌──────────────────────────────────────────────────────────────────────────────┐
│ Top bar: [New] [Open] [Save] [Save As] | [Undo] [Redo] | Demo picker |       │
│          [▶ Run / ⏸ Pause] [Reset] [Speed] | [☐ Voltage] [☐ Current flow]   │
├──────────────┬───────────────────────────────────────────┬───────────────────┤
│ Parts        │                                           │ Inspector (E4)    │
│ Palette (E2) │         Interactive Schematic Canvas      │ - Ref, Part, MPN  │
│              │         (pan, zoom, grid, select, wire,   │ - Value / Params  │
│ [Search...]  │          probe, live readings overlay)    │ - Variant (BOM)   │
│ ▾ Passives   │                                           │ - Pin list        │
│ ▾ Diodes/LED │                                           ├───────────────────┤
│ ▾ Transistors│                                           │ Checks / ERC (E5) │
│ ▾ Logic 74HC │                                           │ ⚠ R1.2 floating   │
│ ▾ Analog ICs │                                           │ ⚠ D1: no series R │
│ ▾ Power/Sym  │                                           │ (click -> focus)  │
├──────────────┴───────────────────────────────────────────┴───────────────────┤
│ Bottom dock: [Instruments: Multimeter / Scope / Logic] [BOM] [Console]       │
├──────────────────────────────────────────────────────────────────────────────┤
│ Status strip (non-blocking): Dirty/Saved | Sim state (Live / Paused /        │
│ Preview / Error naming component) | Cursor grid coords | Active tool hint    │
└──────────────────────────────────────────────────────────────────────────────┘
```

- **Zero clutter in viewer/demo mode:** when viewing a built-in demo without editing, the palette and inspector can stay collapsed (or toggled with a single **Edit** button) so the existing Classic demo layout stays untouched.
- **No modal error popups:** parse errors, solver divergence, and ERC warnings appear in the status strip, Checks panel, and console, and highlight the offending component/pin on the canvas.

### 6.2 Canvas tool state machine

```mermaid
stateDiagram-v2
    [*] --> Select
    Select --> DragMove : drag selected part/symbol
    Select --> BoxSelect : drag empty canvas
    Select --> WireDraw : click pin or press W
    Select --> SegmentDrag : drag wire segment / bend
    Select --> PlaceGhost : pick part from palette
    PlaceGhost --> Select : Esc / right-click
    PlaceGhost --> PlaceGhost : click canvas (places copy; R rotates 90°)
    WireDraw --> WireDraw : click empty grid (drops a waypoint)
    WireDraw --> Select : Esc / right-click / finish on target pin or wire
    DragMove --> Select : pointer up (commits MoveItems)
    SegmentDrag --> Select : pointer up (commits EditWaypoints)
    BoxSelect --> Select : pointer up
```

### 6.3 Pointer and keyboard gestures

Grounded in `UX-Research/Screens/schematic-editor-canvas.md`:

| Action | Gesture / Shortcut | Behaviour |
|---|---|---|
| Pan | Middle-drag, or `Space` + left-drag | Smooth viewport translation; does not disturb active tool |
| Zoom | Scroll wheel (cursor-anchored), `+` / `-`, `0` (fit) | Scales canvas around pointer; grid dots fade out when zoomed far out |
| Select | Left-click part, symbol, wire, junction, or net label | Highlights item using `Theme` selection token; populates Inspector; bridges to instruments (clicking a net/part in probe mode still attaches meters) |
| Multi-select | Drag on empty canvas, or `Shift` + click | Rubber-band box selection |
| Place part | Click or drag from Palette → click canvas | Shows snapped ghost with pin markers; `R` rotates 90° before or after placement; `Esc` exits placement |
| Move | Drag selected part(s)/symbol(s) | Snaps to `GRID = 4.0`; live-reroutes attached nets on drag; commits one `MoveItems` command on pointer-up |
| Rotate | `R` (or `Shift+R` CCW) | Rotates selection 90°; commits `RotateItems` |
| Net label | `L`, then click a wire, pin stub or pin, type the name | Places a `[[label]]` (section 5.3); `R` rotates it; drag moves it |
| Delete | `Delete` / `Backspace` | Deletes selected parts, symbols, labels, wire branches, or waypoints; cleans up orphan junctions/nets |
| Duplicate | `Ctrl+D` (or `Alt`-drag) | Copies selected parts with auto-incremented refs (`R1 -> R2`), offset by `2 * GRID` |
| Click-to-wire | Click any pin (or press `W` then click pin) → move → click target pin or wire | Live orthogonal preview from router; clicking empty grid drops a waypoint; clicking a foreign wire snaps to junction or hops cleanly; clicking a pin finishes and commits `ConnectPins` |
| Branch from wire | Click an existing wire in Wire mode | Starts a new branch on that net with a degree-3 T-junction |
| Re-edit trace | Drag a wire segment or waypoint handle | Slides orthogonal segment within routing invariants; double-click segment adds a waypoint; right-click → **Autoroute net** |
| Properties | Select part (or double-click part) | Focuses Inspector value field (e.g. `330 Ω`, `10 kΩ`, `100 nF`) with SI-suffix parsing (`slabvolt_netlist::spice::parse_value`) |
| Undo / Redo | `Ctrl+Z` / `Ctrl+Y` (`Ctrl+Shift+Z`) | Steps `CircuitDocument::history` |
| Save / Pause | `Ctrl+S` / `Space` (when not dragging) or Pause button | Saves canonical TOML / toggles live simulation |
| Search palette | `Ctrl+K` (`Cmd+K` on macOS), ignored while a text field has focus | Searches components, nets, instruments, demos, recent files and commands; `Up` / `Down` move, `Enter` chooses, `Esc` closes (#207) |

### 6.4 Voltage colouring and Current flow overlays

- **Current flow** (already shipped, off by default): tints wires by net voltage and animates KCL-solved current dots (`wire_flow.rs`).
- **DC values** (#213, off by default, saved as `show_dc_values`): writes each net's voltage, each connected pin's current into the pin, and each part's power on the schematic, with engineering prefixes. A pin current the model does not report, and KCL cannot infer, reads `not modelled`, never 0 A, and so does a part's power when any of its pin currents is. A caption states whether the values are the DC operating point, a paused or pinned snapshot, or the instant of a running transient. Labels move to a free spot with a thin leader line when needed, so they do not overlap symbols, wires or other labels, and the overlay works with Current flow's voltage tinting. Turning it off restores the previous drawing exactly.
- **Voltage colouring** (0.2 toggle, off by default in Classic): tints wires and net labels by live solver node voltage (from `Snapshot`) without moving dots, using `Theme`'s voltage ramp. Both overlays read strictly from solver snapshots and show `—` / muted stroke when a net is unsimulated or paused with no valid operating point—never faked numbers.

---

## 7. Live simulation and ERC loop (E5, #158)

### 7.1 Always-on simulation architecture

```mermaid
flowchart LR
    Edit["EditCommand on UI thread"] --> Doc["CircuitDocument (rev N)"]
    Doc -->|"immediate"| Route["wiring::from_circuit + route"]
    Doc -->|"immediate"| ERC["ERC checks (topology + cited ratings)"]
    Doc -->|"debounced 150 ms (or immediate on commit)"| Worker["LiveSession worker thread"]
    Worker -->|"build + DC op / transient"| Snap["Snapshot (rev N, state, readings, error)"]
    Snap --> UI["Canvas overlays + Instruments + Status strip"]
```

1. **Non-blocking UI:** `LiveSession` (`crates/slabvolt-ui/src/live.rs`) gains a new worker command:
   `Command::LoadDocument { revision: u64, file: CircuitFile, src: String, base_dir: Option<PathBuf> }`, where `src` is `save(&file)` so build errors keep their line and column, and `base_dir` resolves firmware paths beside the saved file
   alongside existing `SetPlaying(bool)`, `Reset`, `SetSpeed`, `SetMeters`, and interactive part updates (`SetPot`, `SetButton`, `SetSupply`).
2. **Fast path vs. full re-elaboration:**
   - Interactive runtime controls (dragging a pot wiper, pressing a pushbutton, adjusting bench PSU volts) continue to mutate the live `Session` in place without re-elaborating.
   - Structural or value edits (placing/deleting a part, changing `R1` resistance, wiring a net) send `LoadDocument` to the worker. Decided: while the user is typing in the Inspector or dragging, the send is debounced by 150 ms; a committed edit (pointer-up, Enter, or leaving the field) re-simulates at once. Group filters (section 3.6) and label moves that do not change connectivity never re-simulate.
   - Rapid edits coalesce in the worker queue (if multiple `LoadDocument` commands are queued, the worker drops stale revisions and builds only the latest).
3. **Explicit Pause:** the Pause button (`SetPlaying(false)`) stops transient time advancement immediately. While paused, the user can keep editing freely; on Resume (or an optional one-shot **DC op** check), the worker elaborates the latest revision.
4. **Expensive circuit fallback ("Preview" state):** if the worker's achieved simulation speed drops below a responsiveness threshold (e.g. a single step exceeds the frame budget repeatedly) or transient convergence stalls:
   - The worker falls back to a **DC operating point preview** (or pauses transient stepping) and sets `Snapshot.sim_mode = SimMode::Preview { reason }`.
   - The status strip displays a clear, non-blocking badge (e.g. *"Preview (DC only): transient step limit reached — press Run to retry"*). The UI never drops frames silently and never invents fake readings.
5. **Solver errors that name the component:** if `slabvolt_circuit::build` or the analog solver fails (singular matrix, floating node, convergence failure after gmin/source stepping), the worker retains the last clean schematic view, halts stepping, and publishes `Snapshot.error` naming the offending component(s) or net(s). Editing the circuit to fix the issue automatically clears the error on the next revision.

### 7.2 First-slice ERC (E5, absorbing #136)

ERC runs synchronously on every `CircuitDocument` revision (microseconds for typical schematics) and produces structured, data-only `CheckFinding` values shared between the desktop Checks panel and the CLI:

```rust
pub struct CheckFinding {
    pub id: &'static str,            // e.g. "erc.floating_pin", "erc.led_no_resistor"
    pub severity: Severity,          // Info, Warning, Error
    pub components: Vec<String>,     // refdes list, e.g. ["D1"]
    pub nets: Vec<String>,           // net names, e.g. ["gpio8"]
    pub message: String,             // human-readable, always names the component
    pub citation: Option<String>,    // datasheet source + page/clause when rating-backed
}
```

**First-slice rules for 0.2:**
1. **`erc.floating_pin` (Warning):** any component pin that is on no net or on a single-pin net (section 3.2) and is not listed in `component.nc`. Names `REF.PIN` (e.g. *"R1.2 is unconnected"*).
2. **`erc.no_ground` (Error):** ground net `[circuit] ground` has zero connected pins, so the circuit has no voltage reference.
3. **`erc.led_no_resistor` (Warning):** an LED (`symbol.class == "led"`) connected directly between a voltage source/PSU or logic output and ground/another rail with no series current-limiting element. Names the LED and source (e.g. *"D1 has no series current-limiting resistor to PSU"*).
4. **`erc.supply_too_high` (Warning / Error):** a part connected to a rail whose nominal supply voltage (from a bench PSU or regulator on that net) exceeds the part's cited recommended max (Warning) or abs-max (Error) from `part.toml`. Parts with `pending` ratings never produce a hard fail; every rating-backed finding includes its citation.

Clicking a finding in the Checks panel pans/highlights the named component(s) and net(s) on the canvas.

---

## 8. Properties inspector and BOM variant selection (E4)

When one component is selected, the Inspector displays:
- **Reference designator** (editable; commits `RenameComponent` on Enter/blur with live uniqueness check).
- **Part identity** (part name, `id`, datasheet link if present).
- **Editable parameters** driven by `PartFile.params` (`ParamSpec`): formatted with SI prefixes (`330 Ω`, `10 kΩ`, `100 nF`, `3.3 V`), accepting typed SI input (e.g. `4.7k`, `100n`).
- **Variant & BOM preview:** lists matching `[[variant]]` entries from `part.toml`.
  - When the user edits a value parameter (e.g. sets `R1.resistance = 330`), `slabvolt_circuit::bom` automatically matches the variant whose `Variant.params` equals the placement's values (e.g. Yageo `RC0603FR-07330RL`, LCSC SKU, ZAR price).
  - Alternatively, picking a variant from the Inspector dropdown sets `ComponentEntry.params` to that variant's `params` via `SetVariant`.
  - If no stock variant matches a custom value (e.g. `337 Ω`), the Inspector shows *"Custom value — no exact stock variant in pack"* cleanly without blocking simulation or inventing a fake MPN.
- **Groups:** the groups the selected part belongs to, editable as a comma-separated list (`SetGroups`).

**Group filter (E4, decided):** a **Groups** control in the toolbar lists every group in use, each with a three-way choice: show, dim or hide. Dim draws the group's parts, symbols, wires and labels in the theme's muted stroke; hide removes them from the canvas. The control changes only the view (section 3.6): the netlist, live simulation, readings, ERC and BOM are unaffected.

---

## 9. Phasing and acceptance mapping (E1 to E7)

Each epic issue maps cleanly to a small, reviewable slice:

| Issue | Milestone | Deliverables | Key tests / acceptance |
|---|---|---|---|
| **#163** | **M0** | This design doc (`docs/design/schematic-editor.md`) | Covers document model, command/undo model, Classic interaction spec, crate boundaries |
| **#164** | **E1** | `CircuitDocument`, `EditCommand`, `History` (undo/redo, dirty flag), New / Open / Save / Save As via canonical `save`, draft save with hidden single-pin nets, additive format fields (`rot`, `power` + `net`, `[[label]]`, `label_hidden`, `groups`) with canonical save | Unit tests for round-trip canonical save, undo/redo clearing dirty flag, atomic write, demo fork-on-edit |
| **#165** | **E2** | Parts palette (analog + logic), drag/click to place, `GRID` snap, move, rotate (`rot` plus synced rotated `[component.schematic]`), delete, duplicate; `from_circuit` fallback to `part.toml` `[symbol]`; finish E6 symbol remainder (#50) | Pure-Rust geometry tests for rotation & snap; every placeable analog/logic part has a valid `[symbol]`; existing demo goldens unchanged |
| **#166** | **E3** | Click-to-wire pin-to-pin, wire branching (T-junction), waypoint-aware A* routing, segment/bend drag re-edit, autoroute net, placed `[[label]]` net labels, `ground` and `power` symbols | Router invariant tests (`wiring::check`) pass on waypoint & re-edit suites; no body crossings or foreign-net overlap |
| **#167** | **E4** | Properties inspector (value with SI input, variant picker, refdes rename), value-based BOM variant selection, live BOM update, group assignment and the Groups show/dim/hide filter | Rename rewrites nets & probes atomically; changing `R1` from `330` to `10k` updates BOM MPN/price |
| **#168** | **E5** | `LiveSession` `LoadDocument` re-elaboration (150 ms debounce, immediate on commit), explicit Pause, Preview fallback, voltage colouring toggle, first-slice ERC (`floating_pin`, `no_ground`, `led_no_resistor`, `supply_too_high`) | Placing/editing a part updates readings without clicking Run; Pause stops solve; removing blink's resistor triggers `erc.led_no_resistor` naming `D1` |
| **#169** | **E6** | Starter analog & logic parts checked against datasheets (MOSFET, NPN, op-amp, comparator, 74HC gates, diode, passives) with `[symbol]`, cited ratings, and `[[test]]` benches | `slabvolt validate-parts parts` passes; each new part is placeable in the palette and simulates cleanly |
| **#170** | **E7** | Illustrated first-schematic guide (replacing `docs/src/guide/first-schematic.md`) and five complete example circuits built with the editor; release **0.2** | Every example passes `slabvolt circuit check`, `fmt --check`, and headless smoke run in CI |

---

## 10. Decisions (settled)

All choices below were settled before E1 starts.

| # | Topic | Decision |
|---|---|---|
| 1 | Unwired pins | One-pin nets, hidden in the UI until the pin is wired, and flagged as floating by E5 ERC. No format change (section 3.2) |
| 2 | Component rotation | Rotation is allowed. Store optional `rot` on components and symbols, and keep the rotated coordinates in `[component.schematic]` (and `[[symbol]]`) synced, so pin positions and geometry stay consistent (section 3.3) |
| 3 | Power symbols | Add `"power"` to `SYMBOL_KINDS` with an optional `net` on `SymbolEntry` (section 3.3) |
| 4 | Net labels | A dedicated `[[label]]` table with `net`, `at`, `rot`, and an optional `kind` reserved for local / global / off-sheet later, so labels can be placed, moved and rotated on their own and connect by name (section 3.5) |
| 5 | Re-simulation debounce | 150 ms while typing or dragging; re-simulate at once on commit (section 7.1) |
| 6 | Built-in demos | Copy on first edit into an unsaved copy (section 4.2) |
| 7 | Component groups | Optional `groups` on `[component.schematic]` and `[[symbol]]`, added in E1; show/dim/hide filter control in E4; view only, never changes the netlist or simulation (section 3.6) |
