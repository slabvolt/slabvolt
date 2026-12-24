# Component packs

Status: phase A (pack format 1) and part of phase B (MOSFET and photodiode kinds) implemented on `feat/component-packs`. SVG artwork, out-of-tree packs and WASM behaviour are still to do.
Date: 2026-12-02.
Related: [`engine-components.md`](engine-components.md) (RFC 0001, the Component API); [`part-creator.md`](part-creator.md); [`parts/README.md`](../../parts/README.md); [`parts/LICENSE.md`](../../parts/LICENSE.md).

A **pack** is one `part.toml`, plus any model files beside it, that describes a part completely: pins, parameters, a tiered model, the schematic symbol, BOM data and benches. The core loads every pack through the same path (`slabvolt_parts::parse_part`, `slabvolt_components::LibraryComponent` on the engine API), so a new part should not need a special case in Rust. All 17 parts in `parts/` are format-1 packs. `slabvolt validate-parts` and `slabvolt_parts::PartFile::check_official` hold them to that.

## Pack format 1

On top of the existing `[part]`, `[[pin]]`, `[electrical]`, `[analog]`, `[[variant]]` and `[license]` tables, a pack has:

| Field | Meaning |
|---|---|
| `format = 1` (top level) | The schema generation, at the top level as in circuit files. `parse_part` refuses a newer format with `PartError::Format`, which names the format. A missing format means the file predates packs. Official parts must set it. |
| `[part] api = 1` | The Component API generation the pack targets (`slabvolt_parts::API`). |
| `[part] capabilities` | The engine features the pack needs, from `slabvolt_parts::CAPABILITIES`. `check_pack` rejects unknown names and requires every capability the pack actually uses (`needed_capabilities`). `analog.subckt` is for subcircuits, `analog.mosfet` for `nmos`/`pmos`, `analog.primitive` for the other analog kinds, `rust.model` for a `rust:` model with no `[analog]`, `symbol.schematic` for `[symbol]` and `tests.datasheet` for `[[test]]`. |
| `[part] bom = false` | The part is bench equipment and never goes on the BOM (the PSU). The BOM uses `PartFile::in_bom()`, not the category. |
| `[analog.curves.<name>]` | A table read off a datasheet figure: `x`, `y` (equal lengths, at least two points, `x` strictly rising, all finite; `check_pack` reports a bad table), optional `x_unit` and `source`. `slabvolt_parts::Curve::at` interpolates linearly and holds the end values. The `photodiode` kind reads `spectral` and `angular`. |
| `[symbol]` | The schematic symbol, as shape data (below). |
| `[[test]]` | Pack-local benches (`name`, `circuit`, `[[test.expect]]` with a signal, value, tolerance and citation). The schema is checked, and `slabvolt validate-parts <dir> --run` runs them: `dc` reads the operating point, `tran` reads at `at` seconds, and the reading must meet `min`, `max` and `typ` within the relative `tol`. Datasheet checks stay in `crates/*/tests/*_datasheet.rs`. |

When a circuit places a part whose capabilities this build cannot run (`SUPPORTED_CAPABILITIES`), `slabvolt_circuit::library::check_parts` reports it as a named error at the component's `part` span: `U1 (vendor.part): needs digital.logic, which this build cannot simulate`. The UI is not blocked.

## Symbols

A symbol is TOML shape data drawn by one shared painter (`slabvolt-ui` `pack_symbol`), not SVG. This keeps the Classic look pixel-identical with no new dependency. Before and after this change, a shape dump of every demo painter in both themes, at several brightness, supply and switch states, was identical (160 frames).

- `class` is one of `slabvolt_parts::SYMBOL_CLASSES`. The class controls only behaviour that is not artwork: a box's pin labels and title, the switch press target, the pot wiper and the live readout on the PSU face.
- `frame` sets where symbol coordinates go on the placement:
  - `body`: along the longer side of the body;
  - `body-y`: always top to bottom;
  - `pins`: from the first `axis` pin to the second.
- A point is `[u, v]` about the centre, or `[u, v, -1 | 1]` about the start or far end of the axis, so leads reach stretched pins. `u` runs along the axis and `v = (dir.y, -dir.x)`.
- A coordinate can also be a chain `[a, b]`, added in order (`[[8, -2.4], -4, -1, 0]`); `[u, v, eu, ev]` takes `u` from end `eu` and `v` from end `ev` of a `box` frame (0 = centre). Chains reproduce the hand-written sums float for float.
- Shape kinds: `line`, `segment`, `polygon`, `circle`, `zigzag`, `rect` (two corner points; `radius` rounds the corners, `outside = true` strokes outside the rectangle), `text` (`text`, `centre`, `size`, `align` such as `right-center`) and `slot` (a `name` the caller paints into, like the PSU's live `readout`). A `line` with `join = true` is not painted; it gives the points a caller splices into its own wire (the resistor zigzag in the GPIO wire).
- Paint roles: `wire`, `lit`, `led`, `muted`, `text`. Each takes an optional `width` and an `alpha = [a, b]`, which means a + b × brightness. A `lit` paint applies when the brightness is above `LED_ON`. The `led` role is the LED's own colour, from the pack's `[analog] params` `wavelength` (`theme::led_colour`: the theme red from 610 nm, else the spectral colour lifted to the same pastel); an `led` symbol without a `wavelength` fails `check_pack`. On a circuit-file board each LED glows by its own averaged current (`Snapshot::led_glow`).
- `when` conditions: `lit`, `unlit`, `closed`, `open`, `vertical`, `horizontal`. A shape with `lead = true` is drawn only when the frame has pin ends.
- `[[symbol.anchor]]` gives each pin's position and direction on the body.
- `frame = "box"` maps `-1`/`1` ends to the two corners of the body, for boards and faces (the PSU).
- `[symbol.view.inline]` is a second shape list with its own `frame` and `axis`, for the compact board style of the ESP32 demos (the resistor, the push-button, the ESP32-C3 and the pot track). `when` also takes `mirrored` and `unmirrored` (the PSU face with its terminals on the left).
- Symbols that are not parts live in `parts/symbols/<name>/symbol.toml` (`format`, `[symbol]`, `[license]`; `slabvolt_parts::parse_symbol`). The first is `ground`, with the NE555 file style as its default view and the ESP32 demo style as `inline`.

The blink, button and adc_pwm schematics, `draw_switch`, the R1 zigzag, the PSU face and the ground mark draw from this data. `slabvolt-ui`'s test-only `shape_dump` module paints every demo in the picker, in both themes, at several brightness, supply, pot and switch states and in both PSU orientations (486 cases, 4 frames each), and compares an FNV-1a digest of the shapes (points, strokes, fills and text galleys) with `crates/slabvolt-ui/src/shape_dump/baseline.txt`. The baseline was recorded on the hand-drawn code and the migration left it unchanged. `SLABVOLT_SHAPE_DUMP=<dir>` writes the full text dumps for a diff; `SLABVOLT_SHAPE_DUMP_RECORD=1` rewrites (the old `OHMFORGE_` names still work) the baseline, which a change to the artwork should state in its pull request.

## Model kinds added in phase B

- **`nmos` / `pmos`** (`analog.mosfet`): slabvolt-analog's level 1 or 3 MOSFET, with pins `[D, G, S]` and the bulk tied to the source. W and L default to 100 µm, so `kp` is the whole-device transconductance. A vertical power MOSFET adds a body diode `<ref>.bd` (`bd_*` diode parameters) and a gate-drain depletion capacitor `<ref>.cgd` (`cgd_cj0`, `cgd_vj`, `cgd_m`), since level 3 has only constant overlap capacitances. First part: `onsemi.2n7002`.
- **`photodiode`**: a diode, plus a current source `<ref>.ph` from cathode to anode carrying `sensitivity × irradiance`. Irradiance is in W/m² and is a placement and host parameter, so `set_param("D1", "irradiance", 10.0)` changes the light while the circuit runs. The pack's `[analog.curves.spectral]` (relative sensitivity against nm) and `[analog.curves.angular]` (against degrees) scale it at the `wavelength` and `angle` parameters (defaults `sensitivity_nm`, 950 nm, and 0°), and `tk_iph` gives its temperature coefficient. First part: `vishay.bpw34`.

- **`npn` / `pnp` symbols**: the existing `npn` / `pnp` kinds (slabvolt-analog's SPICE3 Gummel-Poon BJT, pins `[C, B, E]`, every parameter including `xtf`/`itf`/`vtf`, `tr` and `eg`/`xti`/`xtb` from the pack) gain the symbol classes `npn` / `pnp`, drawn from collector to emitter. First datasheet parts: `onsemi.2n3904`, `onsemi.p2n2222a`, `onsemi.bc547b`.
- **`motor`** (`analog.motor`): slabvolt-analog's `DcMotor`, a brushed permanent-magnet DC motor between pins `[+, -]`. The armature is a branch `i(<ref>)` with `V = R·i + L·di/dt + Vb·s(i) + Ke·ω`, and the shaft an internal node `<ref>#w` whose value is the speed in rad/s, with `J·dω/dt = Kt·i − Tc·s(ω) − B·ω − T_load` (Kt = Ke in SI units; `s` is a smooth sign, rounded over 10 mA and 1 rad/s, so the brush drop and dry friction reverse with direction). Probes `w(<ref>)`, `rpm(<ref>)` and `torque(<ref>)`. `load` (N·m, opposing forward rotation) and `j_load` (kg·m², extra inertia) are placement and host parameters. First part: `mabuchi.fa-130ra-2270`.
- **`half_h`** (`analog.driver`): a quad half-H driver in the L293D / SN754410 pinout (16 pins in datasheet order). Each channel is a slabvolt-analog `HalfH` (`<ref>.ch1` to `.ch4`): a TTL input comparator, three internal state nodes for the propagation delay (`td_up`/`td_dn`), the output edge (`tt`) and the enable, and a push-pull follower output whose source is two junctions (`is_h`) and whose sink is one junction plus `rl`, both capped at the drive limit `ipk`. The followers leave a dead band, so a channel cannot shoot through. Clamp diodes `<ref>.chN.dh`/`.dl` use the pack's `clamp_*` diode parameters, and the ground pins are tied by 1 mΩ. Quiescent ICC1/ICC2 depend on each channel's state. Pins that share a net report their current once. First part: `ti.l293dne`.
- **`hc_gates`** (`analog.logic`): a 14-pin 74HC package (GND 7, VCC 14, pins in datasheet order) of six inverters (`inputs` = 1; `schmitt` = 1 for the 74HC14) or four two-input NANDs (`inputs` = 2). Each gate is a slabvolt-analog `CmosGate` (`<ref>.g1`, `<ref>.g2`, ...): an input comparator at `vm·VCC` (a Schmitt input switches at VT+ or VT−, quadratics in VCC); internal delay and edge nodes whose time constants follow the supply; and a square-law PMOS/NMOS output stage with mobility degradation. Each input has its capacitance `ci`, every pin has clamp diodes to both rails, and each gate's internal switching charge (`cpd`) is drawn from VCC. First parts: `ti.sn74hc04n`, `ti.sn74hc00n` and `ti.sn74hc14n`.

All of them report terminal currents that sum to zero (`slabvolt-engine/tests/pack_parts.rs`).

## Fit record: 2N7002 and BPW34

How the two packs were fitted, so a later pass can redo it. Curves were read off 300 dpi renders of the datasheet figures (column and row run detection on the plot lines, log axes calibrated from the gridlines, the polar plot traced by angle), about ±2 % reading error. The fitting scripts were throw-away (a scipy `least_squares` loop around a scratch operating-point evaluator built on `slabvolt-analog`) and are not kept; the fitted parameters live in the two `part.toml` files and the figures below are checked by `crates/slabvolt-components/tests/n7002_datasheet.rs` and `bpw34_datasheet.rs`.

**onsemi 2N7002 (NDS7002A/D, level 3).** Fitted jointly: `vto`, `kp`, `theta`, `vmax`, `nfs`, `rd` = `rs` to RDS(on) at 10 V / 500 mA, 5 V / 50 mA and 4.5 V / 75 mA, the VGS(th) of 2.1 V at 250 µA, Figure 1 (output) and gFS. A low `nfs` fits badly: about 9.7e11 (a subthreshold slope factor near 5.5) is what gives 250 µA at 2.1 V and 76 mA at 3 V together. `cgso` (13.45 pF at W = 100 µm) plus the Meyer oxide capacitance (3.45 pF) make Cgs 16.9 pF. The gate-drain `JunctionCapacitor` (`cgd_cj0` 39.5 pF, `cgd_vj` 0.433 V, `cgd_m` 0.563) and the body diode (`bd_cjo` 21.6 pF, `bd_vj` 2.3 V, `bd_m` 0.442, `bd_is` 3.2e-16 A, `bd_rs` 0.166 Ω, `bd_xti` 9) fit Ciss, Coss and Crss against VDS (Figure 9) and VSD against current and temperature (Figure 8).

| Figure | Datasheet | Model | Test tolerance |
|---|---|---|---|
| VGS(th), 250 µA | 1.0 / 2.1 / 2.5 V | 2.104 V | ±0.02 V |
| Vth(125 °C) / Vth(25 °C), Figure 6 | 0.875 | 0.896 | ±0.03 |
| RDS(on) 10 V, 500 mA | 1.2 Ω | 1.205 Ω | ±5 % |
| RDS(on) 5 V, 50 mA | 1.7 Ω | 1.664 Ω | ±5 % |
| RDS(on) 4.5 V, 75 mA, Figure 2 | 1.86 Ω | 1.872 Ω | ±7 % |
| RDS(on) 10 V at 100 °C | 1.7 Ω | 1.636 Ω | ±10 % |
| Figure 1 output curves | read points | worst 7.3 % | ±12 % |
| Figure 5 transfer curves | 0.1 / 0.33 / 1.0 / 1.5 A at 3.22 / 4.02 / 5.78 / 7.06 V | 0.129 / 0.387 / 1.13 / 1.74 A | ±30 % |
| gFS, 200 mA | 320 mS | 305 mS | ±10 % |
| VSD, 115 mA | 0.88 V | 0.880 V | ±0.02 V |
| VSD 1 → 10 mA / 0.1 → 1 A, Figure 8 | 56 / 209 mV | 61 / 209 mV | ±10 / ±25 mV |
| VSD shift at 125 °C / −55 °C | −193 / +148 mV | −194 / +137 mV | ±20 mV |
| Ciss / Coss / Crss at 25 V | 20 / 11 / 4 pF | 20.9 / 11.2 / 3.99 pF | ±6 % |

Figure 9 readings used (Ciss / Coss / Crss in pF): 1.1 V 36.3 / 37.6 / 19.4; 3 V 29.2 / 27.2 / 12.3; 5 V 26.4 / 22.5 / 9.5; 10 V 23.5 / 16.9 / 6.6; 20 V 21.4 / 12.4 / 4.5; 48 V 19.7 / 8.3 / 2.8 (tested within ±8 %). Known disagreements inside the datasheet: Figures 1 and 5 differ by about 30 % near threshold (the model follows Figure 1), the VSD table (0.88 V at 115 mA) and Figure 8 (about 0.77 V) differ (the model follows the table, with Figure 8's slopes and tempco), and Figure 10 (gate charge) belongs to a larger die and is not tested. `vto` is extrapolated (the model's VGS(th) at 250 µA sits 0.28 V below it) and the breakdown figure `bd_bv` of 65 V typ is an assumption.

**Vishay BPW34 (document 81521, Rev. 2.1).** `sensitivity` = Ik / Ee = 4.7 µA per W/m² at 950 nm; `is` = 2 nA (the dark current at 10 V) and `n` = 1.3535 give Voc = 350 mV at 47 µA; `cjo` 70.62 pF, `vj` 0.306 V, `m` 0.430 least-squares fit Figure 6; `eg` 1.05 eV with `xti` 0 least-squares fit Figure 1 (a straight line on its log axis, 1.94 nA at 25.2 °C to 772 nA at 93.6 °C, which the Arrhenius form follows within 27 %); `tk_iph` 0.001 per K is TKIk (Figure 2 reads 0.975 at 0 °C and 1.07 at 100 °C). The spectral table is Figure 7 and the angular table Figure 8 (normalised to 1.0 on axis; 65° reads 0.509, matching ±65°).

| Figure | Datasheet | Model | Test tolerance |
|---|---|---|---|
| Dark current, 10 V, 25 °C | 2 nA typ, 30 max | 2.01 nA | ±5 % |
| Dark current vs T, Figure 1 | line | +20 % at 40 °C, +17 % at 60 °C, −6 % at 80 °C, −27 % at 94 °C | ±30 % |
| Ik, 1 mW/cm², 950 nm | 47 µA | 47.0 µA | ±1 % |
| Ik at 0 °C / 100 °C, Figure 2 | 0.975 / 1.07 | 0.975 / 1.075 | ±0.01 / ±0.015 |
| Voc | 350 mV | 350.0 mV | ±5 mV |
| TKVo | −2.6 mV/K | −2.31 mV/K | ±0.3 mV/K |
| Ira, 5 V | 40 min, 50 typ µA; Figure 5 reads 48.7 | 48.9 µA | ±3 % of typ, ±1 % of Figure 5 |
| Ira vs VR, Figure 5 (0.1 to 50 V, relative to 0 V) | +1.6 % at 1 V, +4.0 % at 5 V, +5.9 % at 10 V, +8.7 % at 20 V, +13.1 % at 43 V | 96 traced points within 0.7 %; +4.1 % at 5 V, +13.6 % at 50 V | ±0.007 |
| CD at 0 V / 3 V | 70 / 25 pF | 70.6 / 25.4 pF | ±3 % |
| CD vs VR, Figure 6 (0.2 to 50 V) | read points | within 7 % | ±10 % |
| Spectral response, Figure 7 | read points | within 0.01 | ±0.03 |
| Angle of half sensitivity | ±65° | 0.509 at ±65° | ±0.02 |

**Bias rise (Figure 5).** Reverse bias widens the depletion region, which collects more of the light. Its width grows as (1 + VR/vj)^m, the law the capacitance fit already gives (Cj ∝ 1/width), so the photocurrent is Iph · (1 + `bias_a` · ((1 + VR/vj)^m − 1)), with vj 0.306 and m 0.430 from Figure 6 and a single new parameter. The 1 mW/cm² curve, traced from the PDF at 600 dpi (96 points, 0.1 to 52 V), gives `bias_a` = 0.01703 by least squares, within 0.7 % everywhere (a free `k ln(1 + VR/v0)` fits no better: 0.6 %). The curve extrapolates to 46.85 µA at 0 V, the table's Ik of 47 µA. It reads +4 % at 5 V, so the table's typical Ira of 50 µA sits 2 % above Figure 5; the model follows the figure. The device is `slabvolt_analog::devices::BiasedCurrentSource`, flat in forward bias with a 10 mV smooth knee. Exported SPICE keeps the zero-bias current, because Slabvolt's SPICE reader has no B source, and gives the ngspice B-source form in a comment.

Gaps: the spectral ends at 350 and 1150 nm and the angular end at 90° are assumed zeros, and there is no noise or speed beyond the junction capacitance.

## Fit record: 2N3904, P2N2222A and BC547B

Sources (onsemi): 2N3904/D Rev. 3 (Oct 2024, the Fairchild lineage), P2N2222A/D Rev. 7 (Jan 2013) and BC546/D Rev. 8 (Aug 2021). Curves were traced from the PDFs at 600 dpi with the axes read from the tick labels. The parameters are a least-squares fit of a Python copy of the SPICE3 Gummel-Poon DC, AC and charge equations, checked against `slabvolt run` on the fitted decks. The pinouts come from the marking diagrams: the 2N3904 is 1 E, 2 B, 3 C; the P2N2222A and BC547B (TO-92 case 29, style 17) are 1 C, 2 B, 3 E. Checks: `slabvolt-components/tests/bjt_datasheet.rs`.

**2N3904** (VCE 5 V unless noted)

| Quantity | Datasheet | Model | Tolerance |
|---|---|---|---|
| hFE at 0.1 / 1 / 10 / 50 / 90 mA (Fig 1) | 231 / 229 / 223 / 194 / 168 | 230 / 230 / 222 / 192 / 168 | ±4 % |
| hFE at 10 mA, −40 / 125 °C | 144 / 377 | 147 / 362 | ±12 % |
| VBE(on) at 0.1 / 1 / 10 / 90 mA (Fig 4) | 0.607 / 0.667 / 0.726 / 0.792 V | 0.606 / 0.667 / 0.730 / 0.804 V | ±15 mV |
| VCE(sat) / VBE(sat) at 10 mA, IC/IB 10 (Figs 2, 3) | 46.6 mV / 0.759 V | 48.5 mV / 0.749 V | ±8 mV / ±20 mV |
| fT at 10 mA, 40 V (Fig 9) | 600 MHz | 595 MHz | ±10 % |
| Cibo at 0.5 V / Cobo at 5 V (Fig 6) | 4.0 / 2.0 pF | 3.98 / 2.03 pF | ±5 % / ±10 % |
| ts at 10 mA, IB1 = IB2 = 1 mA (Fig 13) | 116 ns | within 10 % | ±10 % |

The parameters: IS 1.0688e-14, NF 1.0292, BF 226, IKF 0.229, ISE 9.06e-18, NE 1.133, VAF 105, BR 4 (held, as no reverse data is given), NR 1.034, ISC 2.23e-10, NC 1.97, RB 9.31, RE 0.05, RC 0.843, CJE 4.45 pF, VJE 0.952, MJE 0.262, CJC 3.70 pF, VJC 0.473, MJC 0.245, TF 246 ps, TR 58.3 ns, EG 1.106, XTI 3 and XTB 1.66.

**P2N2222A** (VCE 10 V unless noted)

| Quantity | Datasheet | Model | Tolerance |
|---|---|---|---|
| hFE at 0.1 / 1 / 10 / 150 mA (Fig 3) | 108 / 159 / 222 / 255 | 107 / 159 / 227 / 251 | ±5 % (1 V curve too) |
| hFE at −55 and 125 °C, 1 to 100 mA | Fig 3 | | ±25 % |
| VBE(on) at 1 / 10 / 50 / 150 mA (Fig 11, mean of 1 and 10 V) | 0.606 / 0.672 / 0.727 / 0.781 V | 0.633 / 0.696 / 0.744 / 0.787 V | ±30 mV |
| VCE(sat) / VBE(sat) at 150 mA, IC/IB 10 (Fig 11) | 97.9 mV / 0.860 V | 89.5 mV / 0.836 V | ±10 mV / ±35 mV |
| fT at 10 / 20 / 50 mA, 20 V (Fig 10) | 291 / 322 / 298 MHz | 289 / 322 / 294 MHz | ±5 % |
| Cib at 0.5 V / Cob at 10 V (Fig 9) | 20.1 / 3.8 pF | 20.1 / 3.92 pF | ±5 % / ±10 % |
| ts at 150 mA, IB1 = IB2 = 15 mA (Fig 6) | 131 ns | 131 ns | ±10 % |
| θVB at 1 mA (Fig 12) | −2.0 mV/K | | ±0.15 mV/K |

The parameters: IS 3.79e-14, NF 1.03 (bound), BF 1000 (bound), IKF 0.295, ISE 2.55e-14, NE 1.282, BR 4, NR 1.049, ISC 3.19e-9, NC 4 (bound), VAF 65.5, RB 2.46, RE 0.0596, RC 0.309, CJE 25.7 pF, VJE 0.400, MJE 0.308, CJC 11.4 pF, VJC 0.2 (bound), MJC 0.272, TF 379 ps, XTF 3.08, ITF 0.0887, VTF 14.3, TR 47.0 ns, EG 1.140 and XTB 1.29.

**BC547B** (VCE 5 V unless noted)

| Quantity | Datasheet | Model | Tolerance |
|---|---|---|---|
| hFE at 10 µA / 2 mA / 100 mA (table typ) | 150 / 290 / 180 | 145 / 295 / 197 | ±10 / 5 / 12 % |
| hFE shape against 2 mA (Fig 1, 10 V) | 0.2 to 50 mA | | ±6 % (±15 % at 50 mA) |
| VBE(on) at 0.1 / 1 / 10 / 50 mA (Fig 2, 10 V) | 0.576 / 0.626 / 0.730 / 0.868 V | 0.583 / 0.646 / 0.725 / 0.841 V | ±30 mV |
| VCE(sat) / VBE(sat), IC/IB 10, to 20 mA (Fig 2) | | | ±8 mV / ±35 mV |
| fT at 1 / 5 / 10 / 20 mA, 10 V (Fig 6) | 116 / 209 / 232 / 215 MHz | 120 / 204 / 222 / 217 MHz | ±6 % |
| Cib at 0.5 V / Cob at 10 V (Fig 5) | 5.85 / 1.75 pF | 6.31 / 1.77 pF | ±10 % |
| θVB at 1 mA (Fig 4) | −2.2 mV/K | | ±0.15 mV/K |

The parameters: IS 2.37e-14, NF 1.03, BF 2000 (bound), IKF 0.0423, ISE 7.21e-15, NE 1.263, BR 4, NR 1.002, ISC 1e-8 (bound), NC 3.78, VAF 63 (assumed), RB 24.1, RE 1.40, RC 0.02, CJE 8.89 pF, VJE 0.3, MJE 0.350, CJC 3.82 pF, VJC 1.5, MJC 0.378, TF 616 ps, XTF 21.2, ITF 0.541, VTF 24.4, EG 1.187 and XTB 1.5 (assumed). No TR is set, because BC546/D gives no switching times.

Datasheet conflicts, and how the fit treats each:
- 2N3904: the older Motorola-lineage 2N3903/D gives hfe 70 at 0.1 mA, which conflicts with the Fairchild Figure 1 (a flat 230). The fit follows 2N3904/D. The Figure 13 legend looks swapped; the fit uses the solid curve.
- P2N2222A: the 1 V and 10 V VBE(on) curves are 16 mV apart, more than the Early effect gives, so the fit uses their mean. Figure 11's VBE slope implies n = 1.17. NF is held at 1.03 or below, because the SPICE IS temperature law then gives Figure 12's tempco. Some parameters sit at their bounds (BF, NC, VJC) and BR is held at 4. The PN2222A (Fairchild) is EBC; this part is CBE.
- BC547B: the table and the figures disagree on VBE(sat) and VCE(sat) at 100 mA, on Cibo (10 pF typ against 6.3 pF) and on fT (300 MHz typ against 232 MHz). The fit follows the figures and stays inside every table limit. The curve page is watermarked OBSOLETE. VAF and XTB are assumed.

Gaps: no PNP part yet (the `pnp` kind and symbol class are in place), no quasi-saturation, and no breakdown or noise.

## Fit record: Mabuchi FA-130RA-2270

Source: Mabuchi's FA-130RA sheet (2005), performance table row FA-130RA-2270 at 1.5 V; the same numbers are on product.mabuchi-motor.com. The table is the whole datasheet: one straight speed-torque line. The model is solved exactly from the no-load and stall points: `ke` = Ts / (Is − I0) = 1.275 mV·s/rad, `tc` = ke · I0 = 0.255 mN·m, `r` = ke · ω0 / (Is − I0) = 0.6075 Ω and `vb` = V − Is · r = 0.163 V. The slope's `ke` is 12 % below what the no-load speed alone gives, so the no-load speed needs a drop that does not grow with current; `vb` is that drop (brushes, commutator and losses the table cannot separate). `b` is 0: viscous and dry friction cannot be separated from one line. The maximum-efficiency row is the independent check. `j` (1.3e-7 kg·m², from a 12.5 mm three-pole armature of about 6.7 g, τm = J·R/K² = 49 ms) and `l` (0.2 mH, τe = 0.33 ms) are not on the datasheet and are estimates, marked as such in the pack. Pins from the end-cap drawing: 1 is (+), 2 is (−). Benches: `slabvolt-components/tests/fa130_datasheet.rs`, `slabvolt-engine/tests/motor_parts.rs`.

| Datasheet (1.5 V) | Datasheet | Model | Tolerance |
| --- | --- | --- | --- |
| No load | 9100 r/min, 0.20 A | 9100 r/min, 0.200 A | ±1 %, ±2 % |
| Maximum efficiency, 0.59 mN·m | 6990 r/min, 0.66 A, 0.43 W | 6995 r/min, 0.663 A, 0.432 W | ±1 %, ±1 %, ±2 % |
| Peak efficiency | 0.43 / (1.5 × 0.66) = 43.4 % at 0.59 mN·m | 43.5 % at 0.591 mN·m | ±2 %, load ±10 % |
| Stall (speed-torque line extrapolated to 0) | 2.55 mN·m | 2.550 mN·m | ±1 % |
| Locked-rotor current | 2.20 A | 2.200 A | ±1 % |
| Reversed supply | (symmetric) | −9100 r/min, −0.200 A | 1e-6 |
| τe, τm (estimates) | not given | 0.33 ms, 49 ms | ±10 % of the model |

The exported SPICE deck is the linear part (R, L, E for the back-EMF, F for the torque, C for J, I for the load); the brush drop and dry friction need ngspice B sources, given in a comment.

## Fit record: TI L293DNE

Source: TI SLRS008D (revised January 2016), sections 5 (pins), 6.3, 6.5 and 6.6 (L293DNE column: VCC1 5 V, VCC2 24 V, CL 30 pF). The datasheet gives single typical points and no V-I curves. The output-stage shapes are therefore physical assumptions: a pseudo-Darlington source of two junctions and a Darlington sink of one junction plus series resistance. Each fit solves one typical. ST's L293D sheet gives the same saturation figures and slightly faster timing, and has no curves either. Benches: `slabvolt-components/tests/l293d_datasheet.rs` and `slabvolt-engine/tests/motor_parts.rs`.

| Datasheet | Datasheet | Model | Tolerance |
| --- | --- | --- | --- |
| VCC2 − VOH, IOH = −0.6 A | 1.4 V typ (1.8 max) | 1.400 V (`is_h` 2.114e-12 A behind the 1.2 A limit) | ±2 % |
| VOL, IOL = 0.6 A | 1.2 V typ (1.8 max) | 1.200 V (`is_l` 1e-12 A assumed, `rl` 0.801 Ω) | ±2 % |
| VOKH − VCC2, VOKL, 0.6 A | 1.3 V | 1.300 V (`clamp_is` 1e-12 A assumed, `clamp_rs` 0.998 Ω) | ±2 % |
| VIL max / VIH min | 1.5 V low / 2.3 V high | low / high (threshold 1.9 V assumed, 50 mV wide) | limits |
| IIL (A, EN), IIH | −3, −2 µA; 0.2 µA | −3.00, −2.00 µA; 0.200 µA | ±2 % |
| ICC1 high / low / Z | 13 / 35 / 8 mA | 13.0 / 35.0 / 8.0 mA | ±2 % |
| ICC2 high / low / Z | 14 / 2 / 2 mA | 14.0 / 2.0 / 2.0 mA | ±2 % |
| tPLH / tPHL | 800 / 400 ns | 798 / 395 ns | ±10 % |
| tTLH / tTHL | 300 / 300 ns | 321 / 281 ns | ±10 % |
| Function table | A H/L → Y H/L; EN L → Z | same (Z leaks under 1 µA) | exact |

Not on the datasheet, so assumed: the input threshold, the enable timing (it follows with `tt`), the sink's junction `is_l`, the clamp `is`, and the drive limit (the 1.2 A peak rating). The datasheet gives no dead time. The follower's dead band prevents shoot-through within a channel, and across an H-bridge tPHL is about 400 ns shorter than tPLH. An H-bridge of channels 1 and 2 on the FA-130 at VCC2 = 4.5 V runs both ways symmetrically, brakes and coasts. Disabling it under 0.44 A clamps the kick to −1.10 V and VCC2 + 1.10 V. The behavioural channel has no SPICE equivalent, so `to_spice` writes it as a comment.

## Fit record: SN74HC04, SN74HC00 and SN74HC14

Sources (TI): SN74HC04 SCLS078H (April 2021), SN74HC00 SCLS181H (August 2021) and SN74HC14 SCLS085L (February 2025), all with 74-column typicals at 25 °C and switching measured with CL = 50 pF (Figure 7-1). The three datasheets share the output table. Only the HC04 has output curves (Figures 6-1, 6-2), so its output fit serves all three. Benches: `slabvolt-components/tests/hc_logic_datasheet.rs` and `slabvolt-engine/tests/motor_parts.rs` (an HC04 chain, pin currents balance).

Output transistors, least squares on six traced points per figure at 2, 4.5 and 6 V (`fit/hc/fitout.py` in the working notes): NMOS `kn` 14.28 mA/V², `thetan` 0.140 /V, `vton` 0.725 V (within 1 %); PMOS `kp` 7.41 mA/V², `thetap` 0, `vtop` 1.161 V (within 4 %).

| Quantity | Datasheet | Model | Tolerance |
| --- | --- | --- | --- |
| VCC − VOH at 1.5 mA (2 V) / 4 mA (4.5 V) / 5.5 mA (6 V), Fig 6-1 | 0.28 / 0.17 / 0.15 V | within 5 % / 0.166 / 0.156 V (mid-current points too) | ±5 % |
| VOL at the same currents, Fig 6-2 | 0.100 / 0.115 / 0.128 V | within 5 % / 0.115 / 0.128 V | ±5 % |
| VOH, VOL at 20 µA; at 4 mA (4.5 V) and 5.2 mA (6 V) | ≥ VCC − 0.1, ≤ 0.1; ≥ 3.98 / 5.48, ≤ 0.26 V | inside | limits |
| VIL max / VIH min at 2, 4.5, 6 V | 0.5 / 1.5, 1.35 / 3.15, 1.8 / 4.2 V | low / high | limits |
| HC14 VT+ at 2 / 4.5 / 6 V | 1.2 / 2.5 / 3.3 V | within 5 % / 2.48 / 3.27 V (quadratic through the typicals) | ±5 % |
| HC14 VT− | 0.6 / 1.6 / 2.0 V | within 5 % / 1.62 / 2.03 V | ±5 % |
| HC04, HC00 tpd at 2 / 4.5 / 6 V | 45 / 9 / 8 ns | 43.8 / 10.0 / 7.3 ns | ±15 % |
| tt (all three) | 38 / 8 / 6 ns | 38.6 / 8.2 / 5.8 ns | ±15 % |
| HC14 tpd | 55 / 12 / 11 ns | 48.8 / 12.7 / 9.8 ns | ±15 % |
| Supply charge per unloaded cycle, 5 V | Cpd 20 pF × VCC | 19.9 pF × VCC | ±5 % |

The timing law is `τ = a·VCC/(VCC − vti)^al + c`, one law each for the delay and the edge (`vti` 0.768 V, `al` 1.60). It is fitted by simulating the Figure 7-1 load (`fit/hc/fit3.py`). The typicals are whole nanoseconds, and the table's 9 ns at 4.5 V and 8 ns at 6 V are closer together than such a law allows while it also gives 45 ns at 2 V. Hence the ±15 %. Conflicts: the table's typical VOL (0.17 V at 4 mA, 4.5 V) is above Figure 6-2 (0.115 V), and Figure 6-4 (tpd against VCC: about 33 / 13 ns at 2 / 4.5 V) disagrees with the switching table. The fit follows the figure for the outputs and the table for timing, and stays inside every limit. Assumed: the switching point VCC/2 and its 2 % width, the clamp diodes (`is` 1e-14 A, `rs` 5 Ω; only the ±20 mA rating is given: they hold an input at about −0.8 V or VCC + 0.8 V at IIK = 20 mA and −0.5 V at 10 µA, `input_clamp_diodes_hold_the_iik_rating`), and static ICC 0 (only a 2 µA maximum is given). Cpd: the output's crowbar current already draws about 7.7 pF × VCC per cycle (5 V, 6 ns input edges), so the internal `cpd` is 12.3 pF. The behavioural gates have no SPICE equivalent; `to_spice` writes them as comments.

## Mixed-signal boundary (74HC595 and other sequential logic)

`slabvolt-digital` is still only a four-state `Logic` enum, so there is no event-driven digital engine to hand sequential parts to. The boundary, as built for the 74HC595 (`ti.sn74hc595n`, `slabvolt_components::Hc595`, model `rust:hc595`):

- **Combinational logic stays analog** (`hc_gates`, `CmosGate`): a gate is cheap, its output edge depends on its load and supply as the datasheet says it should, and it needs no events. Its internal state nodes are solver unknowns, so the transient's error control places the time points.
- **Sequential parts are components with a kernel engine**, the boundary the ESP32-C3 GPIO already uses. The 595's 8-bit shift register and storage register are Rust state in that engine:
  - **Inputs** (SER, SRCLK, RCLK, /SRCLR, /OE) are pairs of `AnalogEngine::watch_relative` crossings at VCC/2 (rising and falling), sent to the engine. A crossing is located inside the analog step to the engine's resolution, so a slow or noisy clock edge behaves as on the bench. Every watch that crosses in a step fires, so two parts on one clock net (a cascade) both see the edge.
  - **State changes** run on the edge: SRCLK↑ shifts SER in, RCLK↑ copies the shift register, /SRCLR low clears it, /OE high turns QA to QH off (Table 8-1). The 6.6 set-up times (SER, /SRCLR and SRCLK before RCLK) and pulse widths are checked against the last edge of the input they protect, at the supply seen when the circuit was connected; violations are kept with the refdes and reported by `commit` as a `Health::Warning`. Within the SRCLK-to-RCLK set-up the storage register takes the shift register as it was before that clock; tied clocks (the same instant) are allowed and leave it one pulse behind (6.6 note 1).
  - **Outputs** (QA to QH tri-state, QH′ always on) are slabvolt-analog `CmosOutput` stages: the `CmosGate` output path with the comparator replaced by a run-time `level` and a tri-state `enable`, set by `on_code` actions at the crossing instant. The stages' delay and edge nodes carry the datasheet's tpd, ten, tdis and tt, so the output edge still depends on its load and supply; a separate set of falling-edge constants (`tdf_a`, `trf_a`, `vtif`, `alf`) keeps the outputs balanced (8.3).
  - **Supply current**: the output stages' crowbar plus a clock-tree stage `<ref>.clk` that follows SRCLK and charges `cpd_clk` per rising edge.
- **When `slabvolt-digital` grows an engine**, a digital net between two digital parts can skip the analog solve entirely. Analog-to-digital is then a threshold watch, and digital-to-analog a driver update. The component API above already separates the two sides, so the 595 would not change.

### SN74HC595N fit (SCLS041J, 25 °C typicals; `slabvolt-components/tests/hc595_datasheet.rs`)

| Quantity (2 / 4.5 / 6 V) | Datasheet | Model | Tolerance |
|---|---|---|---|
| SRCLK→QH′ tpd, 50 pF | 50 / 17 / 14 ns | 47.7 / 17.3 / 14.4 | ±10 % |
| RCLK→QA tPLH, 50 pF | 50 / 17 / 14 ns | 48.7 / 17.4 / 14.0 | ±10 % |
| RCLK→QA tPHL, 50 pF | 50 / 17 / 14 ns | 54.5 / 16.9 / 12.9 | ±10 % |
| /SRCLR→QH′ tPHL, 50 pF | 51 / 18 / 15 ns | 54.1 / 17.0 / 13.3 | ±15 % |
| QA tt rising, 50 pF | 28 / 8 / 6 ns | 29.7 / 7.8 / 6.1 | ±10 % |
| QA tt falling, 50 pF | 28 / 8 / 6 ns | 22.8 / 8.3 / 6.6 | ±25 % at 2 V, ±12 % |
| ten (slower of tPZH, tPZL), 50 pF, 1 kΩ | 40 / 15 / 13 ns | 37.6 / 15.6 / 13.1 | ±10 % |
| tdis (slower of tPHZ, tPLZ), 50 pF, 1 kΩ | 42 / 23 / 20 ns | 35.7 / 25.0 / 21.9 | ±20 % |
| RCLK→QA tpd, 150 pF | 60 / 22 / 19 ns | 76.3 / 22.8 / 17.7 | max at 2 V, ±12 % |
| QA tt, 150 pF | 45 / 17 / 13 ns | 72.8 / 16.4 / 11.7 | max at 2 V, ±12 % |
| ten, 150 pF | 70 / 23 / 19 ns | 47.7 / 16.5 / 13.7 | max only |
| VOH, QA 6 mA / QH′ 4 mA, 4.5 V | 4.3 V (min 3.98) | within 5 % | ±5 %, limits |
| VOL, same loads | 0.17 V (max 0.26) | about 0.12 V | limit |
| IOZ, 6 V | ±0.01 µA (max ±0.5) | below 0.01 µA | typ |
| Cpd, no load | 400 pF | 403.8 pF | ±5 % |
| tsu SER, th, tsu SRCLK→RCLK, tsu /SRCLR, tw | 6.6 table | checked as given | exact |

The output stages are the SN74HC04's transistors (QA to QH at 1.5 times the k: the table's VOH/VOL typicals hold at 6 mA against 4 mA for QH′), so VOL follows that part's Figure 6-2 rather than the table's 0.17 V typical, as for the gates. The timing law `τ = a·VCC/(VCC − vti)^al + c` is fitted per output class and per edge (`fit/hc595/fit595.py`, `fitfall.py`, an Euler model of the stage that agrees with the solver to about 1 %). At 2 V with 150 pF the stage is slower than the table (76 against 60 ns tpd), and the enable path does not slow with load as the table's ten does (23 ns at 150 pF against 15 ns at 50 pF, 4.5 V): those are held to the table's maximums and are open fit questions. Cpd is read as the supply charge per clock cycle with SRCLK and RCLK tied and SER toggling every clock (every output switches) over VCC; the clock tree carries 300 pF and the outputs' crowbar the rest. The measurement moves by about 1 % with the step pattern. Assumed: the VCC/2 switching point, the clamp diodes, static ICC 0 (8 µA maximum), and cleared registers at power-up (a real part's are undefined). An input tied straight to VCC (/SRCLR usually is; the TB6612's STBY too) is high whenever the part is powered and is not watched: it never crosses VCC/2, so from a `uic` cold start it used to stay low and hold the register clear (`srclr_tied_to_vcc_shifts_from_a_cold_start`). Under `uic` the set-up and pulse-width checks use the 2 V column, since VCC reads 0 V when the part is attached.

### TB6612FNG fit (Toshiba, 2012-11-01, Ta = 25 °C; `slabvolt-components/tests/tb6612_datasheet.rs`)

The TB6612FNG (`toshiba.tb6612fng`, `slabvolt_components::Tb6612`, model `rust:tb6612`) uses the same boundary as the 595: the H-SW control logic (page 4: CW, CCW, short brake, stop, standby) is a kernel engine clocked by VCC/2 crossings of the inputs, and each of the four outputs is a half bridge of two level-1 N-channel DMOS in slabvolt-analog with a gate stage, a body diode and a gate resistance. The engine turns the conducting switch off at once and the other on after `on_delay_hl` or `on_delay_lh`, so the dead time is the span with both gates below vto (the gate discharge through `rg_off` is part of it). A gate drive is referred to its own source (5 V, assumed), so a lower switch carrying the winding current back (source below PGND) is driven harder by the drop itself.

| Quantity | Datasheet | Model | Tolerance |
|---|---|---|---|
| Vsat(U+L), 1 A, VCC = VM = 5 V | 0.5 V typ (0.7 max) | 0.5001 V | ±5 % |
| Vsat(U+L), 0.3 A | 0.15 V typ | 0.1462 V | ±5 % |
| VF regenerative diodes, 1 A, upper and lower | 1.0 V typ (1.1 max) | 1.0005 / 1.0005 V | ±3 % |
| IL output leakage, VM = 15 V | 1 µA max | 3.2e-11 A | limit |
| ICC(STB), IM(STB), STBY = 0 | 1 µA max | 0 / 6.6e-11 A | limit |
| ICC, 3 V / 5.5 V | 1.1 / 1.5 mA typ | 1.100 / 1.500 mA | ±2 % |
| IIH, VIN = 3 V; IIL | 15 µA typ; 0 | 15.0 µA; 0 | ±2 %; limit |
| tf, 10 Ω to GND, VM = 5 V (design target) | 41 ns | 41.0 ns | ±3 % |
| tr, same | 24 ns | 24.0 ns | ±3 % |
| Dead time, output H to L (design target) | 50 ns | 49.9 ns | ±3 % |
| Dead time, output L to H (design target) | 230 ns | 230.0 ns | ±3 % |
| H-SW function, all rows incl. standby and STBY low | page 4 | all rows | exact |

The FA-130 test drives `mabuchi.fa-130ra-2270` between AO1 and AO2 at VM = 3 V, through CW, CCW, short brake, CW and standby: CW and CCW reach 2051.8 and −2050.4 rad/s against 2053.2 from the pack arithmetic (within 0.1 %, tolerance 1 %); a 10 ms short brake loses 812.5 rad/s against 804.0 expected (tolerance 3 %); coasting in standby loses the dry-friction amount (84.6 against 85.0 rad/s, tolerance 3 %), and standby draws no supply current. The motor's armature inertia is overridden to 3e-8 kg·m² in that test (the pack's 1.3e-7 gives a 90 ms settling time here, which would need seconds of simulated time per mode). A second test cuts PWMA with the motor at 1.7 A: during the dead time AO1 sits at −VF of the lower diode (within 30 mV of the pack's diode law), then at the reversed-channel drop (within 10 mV). Assumed (not on the datasheet): vto 1.5 V and the 5 V gate drive, `cgs` 200 pF and `cgd` 50 pF, the diode's n = 1 and rs 0.3 Ω, and 200 kΩ input pull-downs. Not modelled: thermal shutdown (175 °C) and the low-voltage detect's run-time trip (it holds the outputs off only when VCC is below the recovery level at start).

## Terminal currents and the integration method

Under the default trapezoidal rule, a capacitor's current flips sign every step once its charge stops moving (i(n) = −i(n−1) + 2·dq/h): it never decays when the step is much longer than the circuit's time constant. Node voltages are right, but the current of a part with capacitance (a MOSFET gate, a photodiode's junction) rings, by about ±3 µA on the 2N7002 gate in the light-sensor test. Terminal and device currents (wire flow, probes, `Session::terminal_currents`) are therefore reported as a combination of the last three accepted steps with weights `(1+k)/2, 1/2, −k/2` (`k = h(n) / (h(n) + h(n−1))`; 0.75, 0.5, −0.25 for equal steps). The mean of two steps, (i(n) + i(n−1)) / 2, is exact for the rule (the flip cancels) but is the current half a step ago; the third point extrapolates it back to the end of the step, so a flipping residue `r, −r, r` gets weight zero and a steady or linearly changing current is reproduced with no lag. This changes only what is read out, not the solution, history or step control, and applies to every device: `AnalogEngine::device_currents` re-evaluates each device at the two earlier points and combines, and the values a part's `terminal_currents` reads through `SolutionView::value` (node voltages, branch currents, `i(name)` probes) get the same weights (`AnalogEngine::value_averaged`), so KCL still holds between parts. Other readers of the view (`readings`) still see the plain solution. The trailing history needs four held points and a second-order trapezoidal last step; otherwise (the first steps after a breakpoint or a parameter change, any Gear-2 run) the plain current is reported. The cost is three device evaluations per read. `[sim] method = "gear2"` damps the ringing in the solution itself and reports the plain current (`slabvolt_analog::analysis::tran::Stepper::device_currents`).

## Still to do

- The ESP32 demo wires and labels are still per-demo code (the parts they connect draw from packs).
- Optional SVG artwork, for packs whose symbols the shape language cannot express.
- Out-of-tree pack directories, and `wasm.behaviour` packs through `slabvolt-plugin-wasm` (P6).
