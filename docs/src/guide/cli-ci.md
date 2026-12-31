# Machine-readable output and CI

`slabvolt circuit check` and `slabvolt run` accept `--format text|json`.
The default is `text`. For `slabvolt run`, put the input file before the options.

```bash
slabvolt circuit check circuits/examples --format json > check.json
slabvolt run circuits/examples/led-resistor.circuit.toml --until 1ms --format json > run.json
slabvolt bom circuits/examples/led-resistor.circuit.toml --format json --out bom.json
slabvolt circuit check circuits/examples --junit check.xml
slabvolt run circuits/examples/led-resistor.circuit.toml --until 1ms --junit run.xml --out waves.csv
```

`slabvolt bom` accepts `--format csv|xlsx|html|json` and writes CSV by default.
Use `--out FILE` to write a BOM to a file; XLSX requires this option.

## JSON output

Every document produced by these `--format json` options has `"schema_version": 1`.
With `circuit check` and `run`, standard output contains a single JSON document for both successful and failed commands.

| Command | Fields |
| --- | --- |
| `circuit check` | `status` and `files`. Each file has `file`, `status`, `errors`, `warnings` and `info`. |
| `run` | `file`, `status`, `exit_reason`, `readings`, `errors` and `warnings`. |
| `bom` | `lines` and `totals`, with the same parts and prices as the CSV. |

`status` is `"ok"` or `"error"`. Warnings and informational findings do not fail a command.

Each diagnostic contains `line`, `column`, `code`, `rule`, `message`,
`components`, `nets` and `citation`. `code` and `rule` hold the same identifier,
such as `circuit.schema` or an electrical-rule check like `erc.floating_pin`.
Lines and columns start at 1. They are `null` when the diagnostic has no source position.
For an electrical-rule finding, the position is the first component or net it names.

`exit_reason` is `"completed"` when the run finishes, `"stopped"` when an engine
stops the simulation, and `"error"` otherwise.

Waveform, operating-point and sweep readings contain `analysis` (`op`, `dc`, `ac`,
`transient` or `log`), `columns` and `rows`. AC columns alternate between magnitude
and phase in degrees. Missing or non-finite values are `null`. `--ohms` and `--uart`
add readings whose `analysis` is `ohms` or `uart`. If a run fails partway through,
`readings` contains any results already collected. `--out`, `--vcd`, `--raw` and
`--log` still write their files.

In BOM JSON, unknown prices and supplier details are `null`. Prices appear in ZAR
and as integer cents. `totals` has `quantity`, `price_zar`, `price_zar_cents` and
`unpriced_lines`; as in CSV, the price total excludes lines without a price.

The older `slabvolt circuit check --json` flag keeps its original output, an array of
findings per file. It cannot be combined with `--format`.

## JUnit XML

`--junit FILE` on `circuit check` and `run` writes a JUnit XML report, whether the
command passes or fails. The file has a `<testsuites>` root containing a `<testsuite>`
with one `<testcase>` per file. A failed file has a `<failure>` element listing its
errors, and warnings appear in `<system-err>`. The user can combine `--junit` with
either output format. The parent directory must already exist. Slabvolt rejects a
JUnit path that names an input file or another output of the same command.
Usage errors exit before writing a report.

## Exit codes

These codes apply to `circuit check`, `run` and `bom`:

| Code | Meaning |
| --- | --- |
| 0 | The command passed. Warnings are allowed. |
| 1 | A check, simulation or BOM failed, or a file could not be read or written. |
| 2 | Invalid command-line usage, such as an unknown option or format, or a missing argument. |

## GitHub Actions

This step checks every circuit in `my-circuits`, simulates each one and writes its BOM.
Put `my-circuits` in the repository and add `slabvolt` to the PATH before this step.
The loop continues after a failure to collect reports for the remaining circuits.

```yaml
- name: Check, run and build BOMs
  shell: bash
  run: |
    set -uo pipefail
    dir=my-circuits
    mkdir -p reports
    status=0
    n=0
    slabvolt circuit check "$dir" --format json --junit reports/check.xml \
      > reports/check.json || status=1
    while IFS= read -r -d '' file; do
      n=$((n + 1))
      name=$(basename "$file" .circuit.toml)
      out="reports/$n-$name"
      slabvolt run "$file" --until 1ms --format json --junit "$out.run.xml" \
        > "$out.run.json" || status=1
      slabvolt bom "$file" --format json --out "$out.bom.json" || status=1
    done < <(find "$dir" -type f -name '*.circuit.toml' -print0)
    exit "$status"

- name: Upload circuit reports
  if: always()
  uses: actions/upload-artifact@v4
  with:
    name: circuit-reports
    path: reports/
```
