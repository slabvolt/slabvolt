# Waveform export

Slabvolt writes simulation results as CSV, VCD, FST, and SPICE raw files. SPICE raw files open directly in ngspice and SPICE3 viewers. VCD and FST files open in GTKWave and Surfer, and FST stores the same signals in a compact compressed binary layout.

## From the command line

For a SPICE netlist, `--vcd FILE.vcd`, `--fst [FILE.fst]`, and `--raw FILE.raw` write the transient or DC sweep result (and `--raw` also writes AC frequency sweeps):

```sh
slabvolt run rc.cir --out rc.csv --vcd rc.vcd --fst rc.fst --raw rc.raw
slabvolt run rc.cir --fst
```

When `--fst` is given without a file name, Slabvolt writes `<netlist-stem>.fst` next to the input file.

For a circuit file, `--vcd`, `--fst [FILE.fst]`, and `--raw` write the same nets and probes as `--out`. `--log` selects the format from the file extension (`.csv`, `.vcd`, `.fst`, or `.raw`) and writes the circuit's logged probes and instrument signals:

```sh
slabvolt run circuits/demos/blink.circuit.toml --until 3ms --fst blink.fst --raw blink.raw
slabvolt run circuits/demos/ne555-astable.circuit.toml --log scope.fst
```

When a netlist has more than one analysis of the same kind, the second and later results go to numbered files (`rc.2.fst`, `rc.2.raw`, and so on), as CSV and VCD do. An operating point has no waveform, so it prints to the terminal only. AC frequency sweeps have no VCD or FST output.

## From the desktop scope and logic analyser

The scope panel in the desktop app has `EXPORT RAW`, `EXPORT VCD`, and `EXPORT FST` buttons under the traces, alongside an `ALL` / `WINDOW` selector. `ALL` saves the full capture buffer, including a held trace when Hold is on; `WINDOW` slices the export to the currently visible zoomed time range. The LED current scope is drawn in milliamps and saved in amps. A circuit file's own scope traces keep the unit of the probed signal, volts or amps.

Each logic analyser panel has `EXPORT VCD` and `EXPORT FST` buttons with the same `ALL` / `WINDOW` selector. Slicing to `WINDOW` keeps each channel's initial state at the start of the visible window and includes all edges inside the window.

On Windows and Linux the Save dialog runs in the background, so the window keeps drawing while it is open. On macOS the dialog runs on the main thread. If the file cannot be written, the reason appears next to the buttons and the simulation carries on. Instrument export is available in the desktop app only.

![NE555 astable LED flasher running in Slabvolt™ with current flow and an oscilloscope trace](img/01-live-sim-scope.gif)

*The NE555 astable circuit flashes an LED while the oscilloscope plots the timing capacitor voltage and dots on the wires show current flow. The status sentence reports whether the LED is on or off. `Space` pauses or resumes the simulation, and `.` steps a paused simulation forward.*

## The file formats

### FST

Slabvolt writes standard FST binary files (header, zlib-compressed dynamic-alias-2 value-change data, geometry, and gzip-compressed hierarchy) using pure Rust. An FST export carries the same signal names, module scope (`circuit` for solver runs and scope captures, `logic` for logic analyser captures), analog `real` and 1-bit `wire` types, and timescale (1 fs for solver and scope runs, 1 ps for logic analysers) as the matching VCD export.

### SPICE raw

Slabvolt writes the ASCII form of the raw format. Each plot starts with a text header:

```text
Title: RC low-pass, pulse train
Command: slabvolt 0.0.1
Plotname: Transient Analysis
Flags: real
No. Variables: 4
No. Points: 855
Variables:
	0	time	time
	1	v(in)	voltage
	2	v(out)	voltage
Values:
 0	0.00000000000000000e0
	0.00000000000000000e0
	0.00000000000000000e0
```

- The first variable is the scale: `time` in seconds for transients and scope traces, the swept source for DC sweeps, and `frequency` in hertz for AC.
- Each variable lists a unit taken from its name: `voltage` for `v(...)`, `current` for `i(...)`.
- Values are written with full double precision, so a raw file and the CSV log of the same run agree to the digits the CSV prints (12 significant digits).
- AC plots use `Flags: complex`, and each value is a real and imaginary part separated by a comma.
- When scope channels were sampled at different times, they share one time axis made from all their sample times. Between its own samples a channel is interpolated in a straight line, as the scope draws it. Outside the span of its samples the value is `nan`.

To check a raw file with ngspice, load it from a control block:

```text
* load
.control
load rc.raw
plot v(out)
.endc
.end
```
