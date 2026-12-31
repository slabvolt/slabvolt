# Compatibility and wiring checks

Slabvolt runs synchronous, non-blocking electrical rule checks (ERC) against
every schematic in the desktop editor and from the command line with
`slabvolt circuit check`. Both paths share the same rule engine
(`slabvolt_circuit::erc`) and read cited interface and rating fields from
`part.toml`. The design background is in
[`docs/design/compatibility-checks.md`](https://github.com/slabvolt/slabvolt/blob/main/docs/design/compatibility-checks.md).

## Cited ratings in `part.toml`

Official parts can declare an optional `[interface]` block with sub-tables for
`logic` (VIH/VIL/VOH/VOL ratios or voltages and input limits), `decoupling`
(power pin and minimum bypass capacitance), `limits` (`if_max`, `i_out_max`,
`p_max`, `v_rev_max`), `polarity` (polarized capacitors, LEDs and diodes) and
`i2c` (internal pull-up resistance on breakout boards and pin capacitance).

Every cited rating carries a `source` naming the document or URL and a `page`
or `clause` locator. `slabvolt validate-parts` rejects any `source` that omits
its page or clause locator. A figure marked `pending = true` is skipped by
hard-fail checks so unreviewed data never produces false errors.

## Checks in the desktop app

Open the **Checks** panel in the schematic editor. Findings list severity
(`ERR`, `WARN`, `INFO`), plain-language explanations naming the affected
components and nets, and the datasheet or standard citation when rating-backed.
Clicking a finding selects and reveals the component or net on the schematic.
The canvas also draws a grouped `ERR` or `WARN` badge beside each affected
component with a hover tooltip showing its findings and citations.

Checks never block editing or simulation. When live simulation is running, or
after the user clicks **DC op** while paused, operating-point rules (reversed
polarity, over-current and over-power) also evaluate the solved node voltages
and pin currents.

![Warning banner, stress badge and log warnings after raising the ESP32-C3 supply voltage in Slabvolt™](img/04-stress-states.gif)

*Raising the bench supply from 3.30 V to 5.00 V on the ESP32-C3 LED blink circuit displays a warning banner and marks `U1` on the schematic. The Log console records timestamped warnings about the supply voltage and LED current.*

## Running checks from the CLI

```bash
slabvolt circuit check circuits/demos/blink.circuit.toml
slabvolt circuit check --json circuits/
```

`slabvolt circuit check` validates the file structure, parts, signals and
firmware hashes, then runs the full static ERC rule set. Warnings are printed
without failing the command; any schema or ERC error exits non-zero. Pass
`--json` to emit a machine-readable JSON array of findings per file for CI.
`--format json` and `--junit FILE` are described in [Machine-readable output and CI](cli-ci.md).

## Rule set

- `erc.no_ground`: ground net has no connected pins (error).
- `erc.floating_pin`: unconnected pin or single-pin net, respecting `nc` (warning).
- `erc.shorted_supply`: bench supply `+` and `-` tied to the same net (error).
- `erc.shorted_power_rails`: two power outputs (bench supplies or regulator `VOUT` pins) tied to the same net (error).
- `erc.invalid_param`: non-positive resistance, capacitance or inductance, or negative supply voltage (error).
- `erc.led_no_resistor`: LED wired directly across a low-impedance driver or supply without a series resistor (warning).
- `erc.supply_too_high`: supply rail exceeds a part's cited recommended maximum (warning) or absolute maximum (error).
- `erc.gpio_overvoltage`: higher-voltage rail or digital output drives a digital input or MCU GPIO above its cited input limit (error when cited).
- `erc.logic_level_mismatch`: output `VOH_min < VIH_min` or `VOL_max > VIL_max` across connected logic pins when both sides are cited (warning).
- `erc.missing_decoupling`: part cites `[interface.decoupling]` and has no bypass capacitor (or an undersized one) to ground on that power rail (warning).
- `erc.i2c_pullup`: missing pull-up resistor on I2C `SDA`/`SCL` (unless a breakout declares `internal_pullup_ohms`), rise time exceeding the NXP UM10204 Rev. 7.0 Standard-mode 1000 ns limit, or pull-up below 1 kohm (warning).
- `erc.reversed_polarity`: polarized capacitor reverse-biased (error) or LED reverse-biased (warning, or error above cited `v_rev_max`) from the solved operating point.
- `erc.over_current` and `erc.over_power`: solved operating-point pin currents or total component dissipation exceeding cited `if_max`, `i_out_max` or `p_max` (error when cited).
