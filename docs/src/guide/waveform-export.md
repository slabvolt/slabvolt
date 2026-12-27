# Waveform export

Slabvolt writes simulation results as CSV and VCD, and as SPICE raw files. A raw file is the plot format that ngspice and SPICE3 write, so viewers that already open ngspice output can open a Slabvolt run directly.

## From the command line

For a SPICE netlist, `--raw FILE.raw` writes the transient, DC sweep or AC result:

```sh
slabvolt run rc.cir --out rc.csv --raw rc.raw
```

For a circuit file, `--raw FILE.raw` writes the same nets and probes as `--out`, and `--log FILE.raw` writes the logged probes and instrument signals that `--log FILE.csv` would write:

```sh
slabvolt run circuits/demos/blink.circuit.toml --until 3ms --raw blink.raw
slabvolt run circuits/demos/ne555-astable.circuit.toml --log scope.raw
```

When a netlist has more than one analysis of the same kind, the second and later results go to numbered files (`rc.2.raw`, and so on), as CSV and VCD do. An operating point has no waveform, so it prints to the terminal only.

## From the scope

The scope panel in the desktop app has an Export .raw button under the traces. It saves the traces as they are drawn, including a held trace when Hold is on. The LED current scope is drawn in milliamps and saved in amps. A circuit file's own scope traces keep the unit of the probed signal, volts or amps.

On Windows and Linux the Save dialog runs in the background, so the window keeps drawing while it is open. On macOS the dialog runs on the main thread. If the file cannot be written, the reason appears next to the button and the simulation carries on. Scope export is available in the desktop app only.

## The file format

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

To check a file with ngspice, load it from a control block:

```text
* load
.control
load rc.raw
plot v(out)
.endc
.end
```
