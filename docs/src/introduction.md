# Slabvolt

Slabvolt is an open-source, true-to-life ESP32 circuit simulator. It runs
unmodified ESP32 firmware against a SPICE-grade analog circuit in one
deterministic simulation.

This book links to the documentation in the repository and includes guides to
building your first schematic, opening and sharing projects, compatibility
checks, wireless fidelity, and authoring parts. The full user and
part-authoring guides are planned for phase P6.

- How it is put together today, with diagrams: [`docs/architecture.md`](https://github.com/slabvolt/slabvolt/blob/main/docs/architecture.md)
- Source of truth for the original design: [`docs/DESIGN_AND_PLAN.md`](https://github.com/slabvolt/slabvolt/blob/main/docs/DESIGN_AND_PLAN.md)
- Agent and contributor build rules: [`AGENTS.md`](https://github.com/slabvolt/slabvolt/blob/main/AGENTS.md)
- Desktop app: `cargo run -p slabvolt-app --features gui`
