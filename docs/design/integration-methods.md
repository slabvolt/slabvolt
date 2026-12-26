# Integration methods: trapezoidal, Gear-2 and TR-BDF2

Status: implemented on `main` via #121. TR-BDF2 is the default for sessions, circuit files and the desktop demos; trapezoidal and Gear-2 stay selectable.
Date: 2026-12-04.
Licence: CC-BY-SA-4.0, like the other docs.
Related: [`DESIGN_AND_PLAN.md`](../DESIGN_AND_PLAN.md) §4 (analog engine, companion models and step control); [`engine-components.md`](engine-components.md) (sessions and circuit files); [`AGENTS.md`](../../AGENTS.md) ("Transient", the solver summary); code in `crates/slabvolt-analog/src/integrate.rs` (`Method`, `Integrator`) and `crates/slabvolt-analog/src/analysis/tran.rs` (`Stepper`).

![The integration method is the solver's guess between steps: why a guess is needed, trapezoidal, Gear-2 and TR-BDF2](img/integration-methods.png)

The diagram (source: [`img/integration-methods.html`](img/integration-methods.html)) was drawn before TR-BDF2 was measured; its fourth panel says "not measured here". Section 5 has the measured results.

## 1. Why an integration method is needed

The transient solver does not follow time continuously. It jumps from one solved point to the next, up to 5 µs at a time in the blink demo, and at each jump it has to say how much charge every capacitor (and flux every inductor) gained in between. It cannot see inside the step, so it uses a rule that turns `i = dq/dt` into an algebraic relation between the start and the end of the step: the integration method. Each method becomes a companion model (a conductance and a history current source per capacitor) that the Newton solve uses, and each has an error term that the step control (the SPICE3 `CKTterr` charge-based estimate, `trtol` 7) keeps within tolerance.

The method matters most for stiff parts of a circuit: parts that settle much faster than the step. The blink demo's LED has about 20 pF of junction capacitance behind roughly 37 Ω, a time constant of about 0.75 ns, so a 5 µs step is about 6700 time constants (h/τ ≈ 6700). The voltage across it is settled long before the end of every step; what the method does with that mode decides whether the readings are clean.

## 2. Trapezoidal

**What it does.** It averages the slope at both ends of the step: `q(n+1) = q(n) + h/2 · (i(n) + i(n+1))`. It is second order, has the smallest error constant (1/12) an A-stable linear multistep method can have, and is the SPICE default.

**What it solves.** Slow changes and real fast edges stay accurate, because errors of opposite sign mostly cancel. On the 74HC595 switching test it lands closer to the converged reference than Gear-2 at default tolerances (2 V tPHL 54.52 ns against 54.70 ns).

**What it costs.** It is A-stable but not L-stable: a mode with h/τ = z is multiplied by `(1 − z/2) / (1 + z/2)` each step. At z ≈ 6700 that is −0.9994, so a stiff mode does not decay, it flips sign every step and barely shrinks. In the blink demo the LED capacitance current alternates at about ±55 µA while the real current is about zero. The node voltages are right; the currents read from the step are not:

- The supply then reads 1.27 to 1.79 µA more than the LED draws, a KCL gap that cannot exist (supply minus LED in the blink circuit should be only the pads' picoamp leakage).
- The size of that fake current depends on the exact step history. Adding a real 3.3 pA ESD-clamp leakage to the ESP32-C3 pads (#121) changed the step sequence slightly, and the recorded supply readings in the golden traces moved by about 50 nA, roughly 15 000 times the change actually made.

The terminal-current read-back already hides the flip with a ringing-free combination of the last three steps (weights 0.75, 0.5, −0.25 for equal steps), but the solution itself still rings, and anything sensitive to the history (step control, averaged readings, goldens) inherits it.

## 3. Gear-2 (BDF2)

**What it does.** It leans on the end of the step and the point before it: the second-order backward differentiation formula, with variable-step coefficients.

**What it solves.** It is L-stable: a stiff mode is damped to zero at once. In the blink demo supply minus LED becomes a flat 6.49 pA, the real pad leakage, and the fake microamp gap is gone.

**What it costs.** Its error constant is 2/9, about 2.7 times the trapezoidal one, and its errors on real edges all have the same sign, so edges come out late. On `hc595_datasheet::switching_characteristics_at_50_pf`:

| quantity | trapezoidal | Gear-2 | converged reference | limit |
|---|---|---|---|---|
| 2 V RCLK→QA tPHL | 54.52 ns | 55.16 ns | 54.70 ns | ≤ 55.0 ns |
| 6 V QA tf | 6.65 ns | 6.77 ns | about 6.55 ns | ≤ 6.72 ns |

The reference is trtol 0.1, reltol 1e-5 and a 0.1 ns maximum step, where the methods agree. Tightening Gear-2 to trtol 1 fixes both edges (54.66 ns, 6.61 ns) but breaks the NE555 demos: at trtol 1 three of them fail with "time step too small at t = 6.91 µs (Newton did not converge)", at trtol 2 one still fails and the suite takes 171 s, and at trtol 3 it ran for more than 12 minutes before it was stopped. Gear-2 was therefore not made the default.

## 4. TR-BDF2

**What it does.** Bank et al. (1985): every second-order step of size h is split in two. A trapezoidal stage goes from t to t + γh, then a BDF2 stage goes from t + γh to t + h, using the start and the stage point as its history. With γ = 2 − √2 (about 0.586) both stages use the same Jacobian scale, and the composite step is second order and L-stable. The trapezoidal stage keeps the edge accuracy; the BDF2 stage damps what the trapezoidal stage leaves ringing.

**Step control.** The local truncation error uses Bank's estimate from the derivatives at t, t + γh and t + h, `f0/γ − fγ/(γ(1 − γ)) + f1/(1 − γ) ≈ h² q‴ / 2`, with the error constant `(−3γ² + 4γ − 2) / (12 (2 − γ))` ≈ −0.0404, mapped onto the SPICE `CKTterr` scale so that `reltol` and `chgtol` mean the same for every method. The default `trtol` is 1 for TR-BDF2 and 7 for trapezoidal and Gear-2 (section 5.2 has the measurements behind it; `.options trtol=` overrides it for any method). The first step, and the step after every breakpoint, are backward Euler as before.

**Implementation notes.**

- `Method::TrBdf2` in `slabvolt-analog` (`integrate.rs`): `GAMMA`, `TRBDF2_ERROR`; `Integrator::new` gives the BDF2-stage coefficients (variable-step BDF2 with h2 = (1 − γ)h after γh).
- `Stepper::step` (`tran.rs`) runs the trapezoidal stage to t + γh, then the BDF2 stage. If the stage's Newton fails the step is cut by 8 and retried at first order.
- Switches decide whether they flipped by comparing the step start with the end, so the step start is put back in the history while switches are checked; a step whose switch flipped is cut by the switch handling, not by the truncation estimate. (Without this the 555 demos shrank the step to femtoseconds.)
![Reusing the Jacobian so TR-BDF2 does not pay twice](img/jacobian-reuse.png)

The diagram (source: [`img/jacobian-reuse.html`](img/jacobian-reuse.html)) is the shared-factorisation path: one LU for both stages when the step size is unchanged, and a fresh factorisation when convergence slows.

- **One factorisation for both stages (modified Newton).** With γ = 2 − √2 the trapezoidal stage's `ag0 = 2/(γh)` equals the BDF2 stage's `(2 − γ)/((1 − γ)h)`, so the two stages (and the next step's trapezoidal stage, if h is unchanged) have the same companion conductances; only the nonlinear devices' operating points move. `Matrix` tags its last LU with `ag0`, and a stage whose `ag0` matches solves `x + A₀⁻¹(b − A x)` with that LU instead of factoring again. Each such iteration measures its contraction rate ρ (the ratio of successive Newton updates): it factors afresh from the next iteration once ρ exceeds 0.5 or after four stale iterations in a row, accepts a stale iterate only when the remainder it implies, ρ/(1 − ρ) of the update, is a thousandth of the tolerance, and retries the whole solve with plain Newton if a stale solve fails. The thousandth matters: accepting a remainder of a tenth of the tolerance per step left a diode rectifier 0.77 mV off a reltol 1e-7 reference, against 0.22 mV for plain Newton; at a thousandth it is 0.20 mV with 29 factorisations for 1815 iterations where plain Newton factors 1248 times for 1610 (`trbdf2_reuses_its_factorisation`). The BDF2 stage also starts from a linear extrapolation through the step start and the stage point, which is closer than the usual predictor.
- The Gear-2 history fix is reused: `q_before_prev2` keeps the charge two points back so that `device_currents` re-evaluates each device with exactly the history its step was solved with. Device currents read back after a step are therefore KCL-consistent; there is no trapezoidal flip to average away, so they are reported directly.

## 5. Measured results (TR-BDF2, defaults: `trtol` 1, shared factorisation)

### 5.1 Runtime

Release build, the box's test runner's "finished in", two runs each:

| suite | trapezoidal | TR-BDF2, first version (two factorisations per step, `trtol` 7) | TR-BDF2 now | ratio to trapezoidal |
|---|---|---|---|---|
| `demos_555` (6 NE555 demos) | 0.79 / 0.87 s | 1.45 s | 0.76 / 0.78 s | 0.93x |
| `i2c_gy_bme280` | 5.36 / 5.62 s | 9.90 s | 7.42 / 7.31 s | 1.34x |
| `esp_hal_bme280` | 14.74 / 14.57 s | about 23.9 s | 17.71 / 17.46 s | 1.20x |

The target was 1.5x. The step count is set by the maximum step on these circuits, so the cost is per step: the first version solved twice per step, each with its own sparse LU. Sharing the factorisation removes almost all the extra factorisations; what is left is the second stage's extra iterations and the tighter `trtol` (section 5.2) on the I²C tests. In a debug build the ratios are larger, because faer's generic triangular solves are compiled without optimisation there and every stale iteration still solves: the 555 suite takes 33.1 s against 20.8 s for trapezoidal (1.6x; the first version was 1.7x, and the long I²C tests 1.8 to 1.9x). Release is what users run.

### 5.2 Truncation tolerance

SPICE's `trtol` 7 compensates for divided differences overestimating the truncation error; Bank's estimate is asymptotically exact, so 7 lets TR-BDF2's real error run about seven times past `reltol`. Measured (release, `hc595_datasheet` and the suites above; reference: trtol 0.1, reltol 1e-5, 0.1 ns maximum step, where all three methods agree):

| `trtol` | 2 V tPHL (ref. 54.70 ns, limit 55.0) | 6 V QA tf (ref. 6.54 to 6.56 ns, limit 6.72) | 2 V QA tr (ref. 29.5 to 29.6) | 4.5 V QA tf (ref. 8.01 to 8.14) | 555 demos | `demos_555` / `i2c_gy_bme280` / `esp_hal_bme280` | fade: least supply − LED |
|---|---|---|---|---|---|---|---|
| 7 | 54.67 ns | 6.672 ns | 29.69 | 8.24 | 6 of 6 | 0.91 / 6.44 / 17.05 s | −90 pA |
| 3 | 54.67 ns | 6.647 ns | 29.69 | 8.20 | 6 of 6 | 0.97 / 7.26 / 18.55 s | 2.75 pA |
| 2 | 54.61 ns | 6.619 ns | 29.64 | 8.17 | 6 of 6 | 0.89 / 6.89 / 18.57 s | 2.93 pA |
| 1 | 54.55 ns | 6.610 ns | 29.66 | 8.13 | 6 of 6 | 0.96 / 8.11 / 20.02 s | 6.49 pA |
| trapezoidal, 7 | 54.52 ns | 6.645 ns | 29.73 | 8.29 | 6 of 6 | 0.85 / 5.50 / 15.36 s | (rings) |

(The sweep was timed in one batch before the last Newton change; section 5.1 has the final times.) The golden deltas are the same at every `trtol`: 104 / 498 / 118 / 0 / 489 values beyond the golden tolerance and one button-irq edge, because they come from removing the trapezoidal ringing, not from the step size.

`trtol` 1 is the default: it is the only setting at which every edge is within about 1 % of the converged reference and closer to it than trapezoidal at its default, and at which the fade demo's supply minus LED equals the pads' 6.49 pA leakage at every sample (at 7 the step error leaves it at −90 pA, a supply drawing less than its load; at 2 and 3 it is still a few picoamps short). It costs up to 1.3x on the long I²C tests, which stays within the target. No test sets its own tolerance: the default is the same for every circuit, and unlike Gear-2 at trtol 1 (section 3) the 555 demos converge at every value tried.

### 5.3 74HC595 Cpd

TI SN74HC595 (SCLS041J, §6.8): Cpd 400 pF typical, no load, 25 °C, for the package. TI's Cpd procedure (SCAA035B, "CMOS Power Consumption and Cpd Calculation", June 1997) measures the dynamic supply current with no load and takes Cpd = ICC / (VCC · fI), at 1 MHz (10 MHz for parts with 3-state outputs, such as this one); for a part whose outputs switch from one clock or input, all outputs switch. `supply_charge_matches_cpd` does that (clocks tied, SER toggling every clock so every output toggles, no load) at 1 MHz, which gives the same charge per cycle because the model draws no static supply current, and integrates the supply current over 16 cycles with a current-controlled source into a capacitor.

That capacitor was 1 F, so the 16 cycles left about 30 nV on it, below the solver's 1 µV node tolerance (`vntol`): the reading was whatever the Newton and step errors left on a node the solver does not resolve, and it moved with every tolerance and method (TR-BDF2 455 / 618 / 432 / 463 pF at trtol 7 / 3 / 2 / 1; with tolerances tightened towards the reference, trapezoidal 245 pF and TR-BDF2 977 pF). With a 1 nF integrator (about 30 V at the end) the same measurement converges: 410.6 to 410.8 pF for every method and tolerance, of which the nine output stages (crowbar current and their own nodes, with the clock-tree charge set to zero) are 109.2 pF. The clock-tree charge `cpd_clk` was 300 pF, set as Cpd less the output crowbar alone; it is now 289 pF, Cpd less the output stages' 109 pF, so the package draws 400 pF in total as the datasheet says. Converged it reads 399.8 pF for all three methods; at the defaults trapezoidal 401.1, TR-BDF2 398.8 and Gear-2 399.6 pF.

### 5.4 Other results

- **No ringing.** Blink supply minus LED is a flat 6.49 to 6.50 pA (pad leakage) at every sample; the committed goldens have 1.27 to 1.79 µA there. Unit tests: `trbdf2_is_second_order_and_does_not_ring` (an RC step with τ = 1 ms: the error falls by 3.5 to 4.5x per halving of h at 40, 20 and 10 µs, with at most one sign change; a stiff τ = 1 µs RC at 20 µs steps leaves under 1e-9 where trapezoidal leaves over 1e-3), `l_stable_device_currents_keep_kcl_on_a_charging_capacitor` (Gear-2 and TR-BDF2) and `trbdf2_reuses_its_factorisation`.
- **74HC595** (`hc595_datasheet`, 11 of 11): 2 V RCLK→QA tPHL 54.56 ns, QA tr 29.68, tf 22.71; 4.5 V 16.98 / 7.74 / 8.13; 6 V 12.91 / 6.04 / 6.62 ns; Cpd 398.8 pF.
- **NE555 demos** converge (6 of 6).
- **B2 I²C results** stay within 0.3 ns of trapezoidal: bus rise and fall times, the BME280 readings and SCL timing are unchanged; the 24LC02B TOF at 2.2 kΩ / 400 pF moves from 76.9 to 77.1 ns. The 5 V GY-BME280 breakout still drives SDA and SCL to 3.8991 V with 110.07 µA into each ESP32-C3 clamp, as under trapezoidal; the XC6206 datasheet tests pass unchanged.
- **Golden traces** moved as with Gear-2, because both remove the same trapezoidal ringing. Against the trapezoidal recordings: blink 104 values beyond the golden tolerance (supply 3.962556 → 3.960758 mA), dimmer 498, fade 118, button 0, button-irq 489 plus one edge 12.5 ns earlier; the UART text and edge counts are unchanged. The recorded meter and supply-face readings: 83 of 192 outside their 1 nA / 1 ppm tolerance, 12 displayed strings change in the last digit (for example the dimmer's LED-to-VDD 2.079 → 2.080 V). The five parity goldens, the idle-draw golden and the recorded meter and supply-face values (`RECORDED` and `FACES` in `session_sim.rs`) were re-recorded under TR-BDF2 with the defaults above (`OF_BLESS=1` on Linux for the traces; the meter and face constants from the same run), after the tables above were reviewed. The comparison against the earlier recordings is the table in this section.

## 6. Selecting a method

In a circuit file, under `[sim]`:

```toml
[sim]
method = "trbdf2"        # the default; not written when it is the default
# method = "trapezoidal" # SPICE's default; rings on stiff parts
# method = "gear2"       # L-stable, edges late at default tolerances
```

In a SPICE deck: `.options method=trbdf2` (or `tr-bdf2`), `method=gear` or `method=trap`; without the option `slabvolt run` stays trapezoidal, as in SPICE. In code: `SessionConfig::method` (`slabvolt_analog::integrate::Method::{TrBdf2, Gear2, Trapezoidal}`), `TrBdf2` by default.

Choose trapezoidal to compare against SPICE point by point, Gear-2 when only damping matters, and TR-BDF2 otherwise.

## 7. Open questions

- Gear-2 still fails the 2 V tPHL limit at its default tolerance (55.2 ns against 55.0); it is not the default and is kept for comparison.
