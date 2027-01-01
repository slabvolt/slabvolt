# Authoring a part

The part creator writes a complete part pack (`part.toml`, pins, symbol, model
binding, cited ratings, MPNs and licence records). The command-line tool (C1)
and the desktop window (C2) are on `main` (#196). The design is in
[`docs/design/part-creator.md`](https://github.com/slabvolt/slabvolt/blob/main/docs/design/part-creator.md)
(index and detailed sub-notes, including pitfalls and open decisions).

## Create a part pack

```bash
slabvolt part new my-parts/my-resistor --id local.my-resistor --name "My resistor" --template resistor
slabvolt part check my-parts/my-resistor --personal
slabvolt part fmt my-parts/my-resistor
```

Templates are `resistor` (the default), `capacitor`, `led` and `ic`.
The default licence is `CC-BY-SA-4.0`; change it with `--license`.
`slabvolt part check` validates one pack or a folder of parts.
Add `--model` to run a testbench in Slabvolt and compare it with external
ngspice when ngspice is installed. `slabvolt part fmt --check` reports files
that are not canonically formatted without changing them.

```bash
cargo run -p slabvolt-part-creator -- my-parts/my-resistor
```

This starts the standalone desktop part creator. You can edit the identity,
pins, ratings, variants, licence and a basic symbol, with undo/redo and
autosave. **Check model** runs the same model comparison as
`slabvolt part check --model`.

`slabvolt part schema` prints the JSON Schema for `part.toml` (#277), and
`slabvolt part schema --check [FILE]` checks that a saved schema matches the
loader types. You can still write a pack by hand and check the whole library
with `slabvolt validate-parts parts/`; see [Contributing](../contributing.md)
and [`CONTRIBUTING.md`](https://github.com/slabvolt/slabvolt/blob/main/CONTRIBUTING.md#adding-a-part).

Encrypted model files are refused. Models whose terms forbid redistribution
are referenced (URL and checksum) and fetched onto your machine, never copied
into the official tree.

## Import and export

```text
slabvolt part import-spice <file> --out <dir> --id ID --license L --url URL --retrieved DATE [--name NAME] [--category CAT] [--subckt NAME|--model NAME] [--section NAME] [--personal]
slabvolt part export-spice <pack> [--out FILE.cir] [--op|--tran]
```

Import starts from an unencrypted SPICE library and records its source and
licence. Export writes a testbench that you can run in your own ngspice.
KiCad symbol import and export, and datasheet-assisted fill, are planned for P4.
Exporting a whole *circuit* to KiCad
stays on the [KiCad export](https://github.com/slabvolt/slabvolt/blob/main/docs/design/kicad-export.md)
path.

## Circuits and firmware

Build circuits in the schematic editor and write firmware in your own editor
([Editor integration](editor-integration.md)).

A later standalone build (P6) is meant to be usable even if you never run an
ESP32 simulation.
