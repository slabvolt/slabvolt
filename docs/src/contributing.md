# Contributing

See the repository [`CONTRIBUTING.md`](https://github.com/slabvolt/slabvolt/blob/main/CONTRIBUTING.md)
for DCO sign-off, Conventional Commits, licence rules and the pull-request
checklist.

Validate every `part.toml` under `parts/` and run all smoke benches with:

```sh
cargo run -p slabvolt-cli -- validate-parts parts --official --run
```

Official packs in `parts/` must:

- keep unique pin numbers and map every symbol anchor and `[analog]` pin to a declared `[[pin]]`
- set a KiCad `footprint` on every `[[variant]]` when the part is on the BOM (`bom = false` exempts bench gear)
- cite a `[part] datasheet` URL for BOM parts, and include a `[model_source]` record (with SHA-256) for any bound model file (`[analog] file`)
- include at least one `[[test]]` smoke bench with cited expected values (and list `"tests.datasheet"` in `[part] capabilities`)
