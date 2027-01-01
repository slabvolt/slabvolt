# Contributing to Slabvolt

Thank you for helping. This project is pre-alpha, so the best contributions right now are design feedback, part definitions and small, well-tested building blocks.

## Ground rules

- Be kind; see [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).
- Sign off every commit (Developer Certificate of Origin, https://developercertificate.org): `git commit -s`.
- Big changes (component API, file formats, the QEMU sync protocol) start as an RFC in `rfcs/`.
- Use Conventional Commits (`feat:`, `fix:`, `docs:`, `chore:`, `refactor:`, `test:`).
- Questions and open-ended ideas go to [Discussions](https://github.com/slabvolt/slabvolt/discussions) ([SUPPORT.md](SUPPORT.md)); security problems are reported privately ([SECURITY.md](SECURITY.md)).

## Trademark

The code licences do not cover the Slabvolt name or logo. Read [TRADEMARK.md](TRADEMARK.md) before you publish a fork or a build.

## Issues

Open issues with the [forms](https://github.com/slabvolt/slabvolt/issues/new/choose): **Bug report**, **Feature request** or **New part or model** (MPN, datasheet, model type, suppliers). Blank issues are turned off. Looking for something to work on? Try an issue labelled [`good first issue`](https://github.com/slabvolt/slabvolt/labels/good%20first%20issue) or [`help wanted`](https://github.com/slabvolt/slabvolt/labels/help%20wanted), and say in the issue that you are taking it.

## Licence hygiene (important)

- Code you contribute is licensed AGPL-3.0-or-later, except for the interop crates `slabvolt-netlist`, `slabvolt-parts`, `slabvolt-bom`, `slabvolt-kicad` and `slabvolt-circuit-format`, which are MIT OR Apache-2.0; part data, artwork and docs CC-BY-SA-4.0.
- Only add dependencies with licences on the `deny.toml` allow list (permissive licences plus AGPL-3.0). **Never** add a GPL-2.0-only or LGPL dependency. `cargo deny check` enforces this. Do not add an AGPL workspace crate as a dependency of `slabvolt-netlist`, `slabvolt-parts`, `slabvolt-bom`, `slabvolt-kicad` or `slabvolt-circuit-format` (including optional and dev-dependencies); `scripts/check-permissive-crates.py` (or the `.sh` / `.ps1` wrappers) enforces this.
- Do not copy or translate code from GPL projects (Falstad CircuitJS, SimulIDE, QEMU) or proprietary ones (Wokwi). Ideas and published algorithms are fine; code is not.
- QEMU integration runs QEMU as a separate process. This workspace contains the IPC client (`slabvolt-cpu-qemu-ipc`) and the classic ESP32 adapter (`slabvolt-soc-esp32`), never QEMU code.

## Before you open a pull request

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check        # if cargo-deny is installed
python3 scripts/check-permissive-crates.py   # python scripts/check-permissive-crates.py on Windows
```

UI changes also need `cargo clippy -p slabvolt-ui -p slabvolt-app --features slabvolt-ui/gui,slabvolt-app/gui --all-targets -- -D warnings` and `cargo test -p slabvolt-ui --features gui`. If you change firmware under `firmware/`, rebuild its ELF with its `build.sh` (zig 0.17.1, see [`firmware/README.md`](firmware/README.md)); CI checks the committed ELFs rebuild byte for byte.

The [pull request template](.github/pull_request_template.md) has the full checklist. In short:

- Sign off every commit and add tests for the change.
- Keep the docs current: README, `AGENTS.md`, `.grok/rules/slabvolt.md` and `docs/ROADMAP.md` where your change affects them.
- Add a line under **Unreleased** in [CHANGELOG.md](CHANGELOG.md) for any user-visible change (Keep a Changelog sections: Added, Changed, Deprecated, Removed, Fixed, Security).
- Every pull request needs the maintainer's review before it merges (`.github/CODEOWNERS`). CI on a first-time contributor's pull request starts once the maintainer approves the workflow run.

## Adding a part

1. Create `parts/<category>/<manufacturer>-<part>/part.toml` (or `parts/<category>/<part>/` for generic parts such as `parts/passives/resistor`), copying `parts/sensors/bosch-bme280/part.toml`. Parts that the analog solver should simulate also need an `[analog]` section; see `parts/passives/resistor/part.toml` and `AGENTS.md` section 3b. A planned part creator (CLI first, then a desktop window) will be the guided path; see [`docs/design/part-creator.md`](docs/design/part-creator.md) and [`docs/design/part-creator/sources.md`](docs/design/part-creator/sources.md). Until it exists, the hand-written flow below still applies. Check [`docs/COMPONENTS.md`](docs/COMPONENTS.md) and the JLCSearch-guided backlog in [`docs/design/ecosystem-integrations.md`](docs/design/ecosystem-integrations.md) §2.6 before picking a new official part. Do not add SnapEDA, Component Search Engine, or other non-redistributable symbol or footprint content to official packs.
2. Fill in pins and electrical parameters with min/typ/max from the datasheet, at least one `[[variant]]` with an MPN, and the `[license]` block.
3. Link the datasheet; do not commit it. Do not commit vendor SPICE models with restrictive terms. Encrypted model files are refused; public unencrypted models need a licence and checksum record ([`docs/design/model-and-waveform-interop.md`](docs/design/model-and-waveform-interop.md)).
4. If the part needs behaviour beyond the generic models, add a Rust model in `crates/slabvolt-components` or a WASM model. Under the engine plan ([`docs/design/engine-components.md`](docs/design/engine-components.md), phases E2 to E6, issues #46 to #50), once the engine API exists every part is a component on it: declare all pins, including supply and ground pins (no hidden connections to ground), and do not add per-demo glue in `slabvolt-ui`.
5. Add a small test circuit with expected readings (see `crates/slabvolt-components/tests/`). Bench-measured parts should include a capture.
6. Make it a format-1 pack ([`docs/design/component-packs.md`](docs/design/component-packs.md)): top-level `format = 1`, `[part] api = 1`, the `capabilities` it uses, and a `[symbol]` (copy one from a similar part).
7. Run `cargo run -p slabvolt-cli -- validate-parts parts/` and confirm your part prints `ok`.

Editors can offer completion and inline checks for `part.toml` from the JSON Schema at [`docs/schema/part.schema.json`](docs/schema/part.schema.json), which is generated from the loader types. After changing those types, refresh it with `cargo run -p slabvolt-cli -- part schema > docs/schema/part.schema.json`; `cargo run -p slabvolt-cli -- part schema --check` fails while the file is stale.

## Labels

Labels come in four groups; the maintainer sets them during triage.

- **Type:** `bug`, `enhancement`, `documentation`, `question`, `part-request`, `accuracy` (differs from ngspice, a datasheet or hardware), `performance`, `rfc`, `dependencies`.
- **Status:** `good first issue`, `help wanted`, `needs design`, `blocked`.
- **Phase:** `phase:P0` to `phase:P6`, matching [`docs/ROADMAP.md`](docs/ROADMAP.md), plus `future idea` for parked ideas. Each unfinished phase also has a [milestone](https://github.com/slabvolt/slabvolt/milestones).
- **Area:** `area:analog`, `area:cpu`, `area:soc`, `area:firmware`, `area:ui`, `area:parts`, `area:bom`, `area:ci`, `area:docs`.

Pull request labels also sort GitHub's generated release notes (`.github/release.yml`).
