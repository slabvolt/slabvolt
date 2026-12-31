# KiCad and fabrication export

Status: fabrication handoff implemented (#232, #162): `slabvolt fab` writes a KiCad s-expression netlist and an assembly BOM in the JLCPCB column layout. Gerber, drill and CPL files are left to KiCad after layout, by design. KiCad schematic export and XLSX BOM export landed in #235 (#139). The roadmap already has P3 "KiCad schematic/netlist export (`slabvolt-kicad`) and XLSX BOM export" and an item to explore Gerber, drill, BOM and pick-and-place via that export.
Date: 2026-11-25.
Related: [`DESIGN_AND_PLAN.md`](../DESIGN_AND_PLAN.md) §9 and §11; [`wire-routing.md`](wire-routing.md); [`engine-components.md`](engine-components.md) E6; [`parts-availability.md`](parts-availability.md); [`interconnects.md`](interconnects.md) (copper weight in the PCB export); [`part-creator.md`](part-creator.md) (import and export of a *part* symbol, C3; this note remains the *circuit* export); [`ecosystem-integrations.md`](ecosystem-integrations.md) (pinned official KiCad libraries, KiBot CI, KiCanvas companion).

Slabvolt is not a PCB layout tool. Once a circuit is a real, orderable design, the user should be able to take it into KiCad as a schematic and netlist, with footprints and MPNs preserved, and from there to a fabricator. This note describes that export path and the limits of the "explore fabrication" item.

## 1. Current state

BOM v1 can write a CSV and a build checklist for the bundled demo boards. There is no `slabvolt-kicad` behaviour yet, and no Gerber path. Symbol and footprint fields in `part.toml` are only as far as the parts library has taken them.

## 2. Goals and non-goals

Goals:

- Export a KiCad schematic and netlist from an E4 circuit file, including symbols, reference designators, values, MPNs, and footprints when `part.toml` has them.
- Export an XLSX BOM (and keep the CSV) that a human can send to a supplier, with the same rows as the in-app BOM.
- Document a fabrication path: the user opens the export in KiCad, lays out the board there, and produces Gerber, drill, BOM and pick-and-place (CPL) with KiCad. Slabvolt may later write a starter `.kicad_pcb` with footprints unrouted if that stays small and lawful; it is not required for 0.2.
- Keep licensing clean: we generate KiCad's documented file formats; we do not copy KiCad source, and we do not link GPL code into the Slabvolt workspace. Official symbol and footprint libraries stay user-local (or in a CI image) and are referenced by name; they are not vendored into `parts/`.
- After the exporter exists, KiBot may be run **out of process** in CI as a round-trip check. KiCanvas may be an optional MIT companion for viewing the export in a browser (P4). Neither is linked into the workspace as a copyleft dependency.

Non-goals:

- A full PCB editor, autorouter, or 3D enclosure tool inside Slabvolt.
- Promising that every official example is fabricable without a layout pass.
- Supporting every historical KiCad format. Pin a current, documented format and record it in the exporter.

## 3. User-facing behaviour

File → Export → KiCad writes a folder with the schematic, the netlist, and the BOM (CSV and XLSX). The official blink or dimmer example, after E6, exports and opens in the pinned KiCad version with symbols and refs intact. A short guide (P3 illustrated guide, then the P6 user guide) shows "Export, open in KiCad, assign any missing footprints, lay out, plot Gerbers". If a part has no footprint yet, the export lists it as missing rather than inventing one.

## 4. Technical approach

- `slabvolt-kicad` is a Rust crate in the workspace (MIT OR Apache-2.0) that emits text files from the circuit and from `part.toml`. Mapping tables (symbol name, pin numbers, footprint library id) live with the part data (CC-BY-SA-4.0).
- Schematic wire geometry may use the same routed paths as the schematic view, as the roadmap already says. If a path cannot be represented, fall back to a clean but unrouted schematic rather than a corrupt file.
- Tests: golden exports for official examples, opened or parsed in CI (a syntax check is the minimum; opening in KiCad in CI is better if a licence-compatible, reproducible install can be pinned).
- Fabrication outputs, if generated at all from Slabvolt, go through this path or through a clearly labelled experimental exporter; default docs tell people to plot from KiCad.

## 5. Phasing

- **P3b / 0.3:** schematic + netlist + XLSX/CSV BOM for official examples; documented KiCad version; missing-footprint reporting. Needs E4, E6, and the schematic router if exported wires follow those paths.
- **P3 (explore) / later:** a written decision on starter `.kicad_pcb` and on whether Slabvolt ever emits Gerber itself. Copper weight and clearance (W2, W3) belong in that later slice, as already planned.

## 6. Acceptance criteria

- The official blink (or dimmer) circuit exports and the schematic opens in the pinned KiCad version with the expected number of parts and nets.
- A part without a footprint is listed, and does not fail the whole export silently.
- CI checks the exporter against goldens.
- No KiCad source is vendored, and `deny.toml` stays free of GPL/LGPL dependencies.

## 7. Open questions

- The pinned KiCad format version **and the official library revision**, and whether to emit a `fp-lib-table` / symbol library or only reference standard libraries plus a small Slabvolt library we maintain. The part creator (C3) should use the same version and mapping tables ([`ecosystem-integrations.md`](ecosystem-integrations.md) §2.1, open decision there).
- Whether a starter unrouted PCB is in 0.2 or is explicitly deferred.

## 8. Decision on fabrication outputs (#162)

Decided 2026-12-27. Slabvolt does not write Gerber, drill or pick-and-place
(CPL) files, and it does not write a starter `.kicad_pcb`. A circuit file
holds a schematic, with no board outline, copper or board placement, so any
such file would have to invent geometry.

Fabrication compatibility goes through KiCad. `slabvolt fab` (in
`slabvolt-kicad`) writes a KiCad s-expression netlist, an assembly BOM with
the JLCPCB columns, and a report. Footprints, MPNs and LCSC numbers come
from the part packs only. Components with no footprint, or with no
orderable variant for their value, stay in the netlist and are named in the
report. With `--footprints DIR`, footprints missing from a KiCad library
folder are named too. The user imports the netlist in KiCad, lays out the
board, and plots Gerber, drill and CPL there. See
[`docs/src/guide/fabrication.md`](../src/guide/fabrication.md).

The schematic export (`.kicad_sch`) in section 5 landed in #235 (#139).
`slabvolt fab` also writes the netlist for the layout handoff.
