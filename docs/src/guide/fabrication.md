# From a circuit to a fabrication service

Slabvolt simulates circuits. It has no board layout, so it does not write
Gerber, drill or pick-and-place (CPL) files. Those files describe copper,
holes and part positions on a board that has been laid out. What Slabvolt
can hand over is the starting point for that layout: a KiCad schematic and
netlist with the footprints and MPNs from the part packs, plus CSV, XLSX
and offline HTML bills of materials.

## Export the handoff

```text
slabvolt fab blink --out fab/
slabvolt fab circuits/demos/dimmer.circuit.toml --out fab/ --footprints /usr/share/kicad/footprints
```

The first argument is a circuit file, or the name of a shipped demo in
`circuits/demos`. `--parts DIR` adds a parts folder, as it does for
`slabvolt bom`. The command writes five files, named after the circuit:

- `blink.kicad_sch` is a KiCad 8/9 s-expression schematic containing placed
  board symbols, embedded `lib_symbols`, power and ground symbols,
  orthogonal routed wires, junctions, net labels, no-connect markers, and
  footprint, MPN, manufacturer and LCSC properties.
- `blink.net` is a KiCad s-expression netlist. Each component carries the
  footprint, MPN, manufacturer and LCSC number recorded for the variant the
  BOM would buy. Net nodes use package pin numbers, so `U1.GPIO8` becomes
  pin 11.
- `blink-bom.csv` is the assembly BOM. Its first columns are the ones
  JLCPCB reads (`Comment`, `Designator`, `Footprint`, `LCSC Part #`),
  followed by `Quantity`, `MPN` and `Manufacturer`.
- `blink-bom.xlsx` is an Excel workbook (`.xlsx`) with designators, part
  IDs, values, footprints, manufacturers, MPNs, LCSC numbers, supplier SKUs,
  quantities, ZAR unit and line costs, and `SUM` totals.
- `blink-fab-report.txt` lists what was left off or could not be resolved.

Bench gear, such as the bench supply (`bom = false`), is not a board part.
It is left out of the schematic and netlist and named in the report. A power
net that only reached the bench supply then has fewer nodes, and the board
needs its own power connector.

## XLSX and offline interactive HTML BOMs

`slabvolt bom` can write CSV, XLSX and single-file offline HTML BOMs
directly from any circuit file or demo name:

```text
slabvolt bom blink --xlsx blink-bom.xlsx --html blink-bom.html
slabvolt bom dimmer --format xlsx --out dimmer-bom.xlsx
slabvolt bom dimmer --format html --out dimmer-bom.html
```

The HTML BOM is a single offline file with no external URLs, scripts or
stylesheets, so the user can open it from `file://` at the bench. It
includes search filtering, clickable column sorting, grouped and per-reference
views, assembly checkboxes saved in `localStorage` per circuit hash, an
inline SVG schematic map that highlights parts when clicked, and a print
stylesheet.

## What the report tells the user

- A component whose variant records no footprint stays in the schematic and
  netlist with an empty footprint. The report names it.
- A component whose value matches no orderable variant stays in the schematic
  and netlist without an MPN or footprint. The report names it and the values
  that do have variants. Nothing is swapped for a different part.
- With `--footprints DIR`, the report also names footprints that the KiCad
  library folder `DIR` does not contain. On KiCad 9.0.2, for example,
  `Module:ESP32-C3-MINI-1` and `Module:GY-BME280` are not in the official
  library, so the user has to supply or draw those footprints.

The export stops only when a component names an unknown part, or a net names
a pin the part does not have. The error names the component.

## Lay out the board in KiCad

1. In KiCad, create a project and open either `blink.kicad_sch` in the
   schematic editor or the PCB editor directly.
2. Update the PCB from the schematic, or use Import Netlist to load
   `blink.net`, then place the footprints.
3. Assign a footprint to any component the report listed as missing one.
4. Draw the board outline, route the board and run DRC.
5. Plot the Gerber and drill files, and export the component placement
   file for assembly, from the Fabrication Outputs entries in the File menu. Check the column names and units against the service the user
   orders from, such as JLCPCB, PCBWay or OSH Park.

The assembly BOM from `slabvolt fab` can go to the assembly service once the
footprints in it match the laid-out board.
