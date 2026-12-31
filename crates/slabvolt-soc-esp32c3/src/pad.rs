//! GPIO pad half-bridge for the analog solver (high-side to 3V3, low-side to GND),
//! and the pad's input protection.
//!
//! Moved out of `slabvolt-ui` for E3 so the ESP32-C3 component owns the return path
//! through its own supply pins (design §3c).
//!
//! Input protection: the ESP32-C3's GPIOs are not 5 V tolerant. The
//! datasheet (ESP32-C3 Series Datasheet v2.5) allows an input up to
//! VIH max = VDD + 0.3 V and down to VIL min = -0.3 V (Table 5-4, VDD being
//! the pin's power domain), and power pins up to 3.6 V (Table 5-1). Above
//! VDD the pad's ESD diode to its supply conducts; below GND the one from
//! GND. Each pad has both as junction diodes in the solver, so a 5 V
//! pull-up through 10 kΩ drives real current into 3V3 and the pin settles
//! about one diode drop above the rail, as on a real chip. Espressif
//! publishes no curve for these diodes and no injection-current limit, so
//! the diode is a generic silicon junction ([`clamp_model`]); the datasheet's
//! only current figure is the JESD78 latch-up qualification, a ±200 mA
//! trigger current (Table 5-11). The current lands on the 3V3 net: a
//! supply that can source but not sink (an LDO) is back-powered when the
//! clamps inject more than the rail's loads draw, and its voltage rises.

use slabvolt_analog::devices::{Diode, DiodeModel, PinDriver};
use slabvolt_analog::{AnalogEngine, Circuit, CircuitError, SetParam, Var};

use crate::engine::all_pin_codes_for;
use crate::gpio::{PinOut, R_PULL};

/// A pad doing nothing is this many ohms to ground, so the net stays defined.
const R_FLOAT: f64 = 1e9;

/// Output resistance of the pad driver at `FUN_DRV` (about 120, 60, 30, 15 Ω).
fn r_drive(strength: u8) -> f64 {
    120.0 / f64::from(1u32 << strength.min(3))
}

/// High-side (pad to VDD) and low-side (pad to ground) resistances for `out`.
pub fn pin_legs(out: PinOut) -> (f64, f64) {
    let mut g_hs = 0.0;
    let mut g_ls = 0.0;
    if let Some(level) = out.level {
        let g = 1.0 / r_drive(out.strength);
        if level {
            g_hs += g;
        } else {
            g_ls += g;
        }
    }
    if out.pull_up {
        g_hs += 1.0 / R_PULL;
    }
    if out.pull_down {
        g_ls += 1.0 / R_PULL;
    }
    let hs = if g_hs > 0.0 { 1.0 / g_hs } else { PinDriver::HI_Z };
    let ls = if g_ls > 0.0 {
        1.0 / g_ls
    } else if g_hs > 0.0 {
        PinDriver::HI_Z
    } else {
        R_FLOAT
    };
    (hs, ls)
}

/// Maximum input above the pin's supply: VIH max = VDD + 0.3 V
/// (datasheet v2.5, Table 5-4).
pub const VIH_MAX_ABOVE_VDD: f64 = 0.3;
/// Minimum input: VIL min = -0.3 V (Table 5-4).
pub const VIL_MIN: f64 = -0.3;
/// The JESD78 latch-up trigger current the part is qualified to, ±200 mA
/// (Table 5-11). Not a rating for continuous injection, which Espressif
/// does not give.
pub const LATCH_UP_TEST_A: f64 = 0.2;

/// The ESD clamp diodes' model: a generic silicon junction (IS 1e-14 A,
/// N 1, RS 10 Ω), about 0.60 V at 0.1 mA and 0.67 V at 1 mA. Espressif
/// publishes no curve; this is an assumption, not a fit.
pub fn clamp_model() -> DiodeModel {
    DiodeModel {
        is: 1e-14,
        n: 1.0,
        rs: 10.0,
        ..DiodeModel::default()
    }
}

/// Names of the clamp diodes for `pin` on `refdes`: pad to 3V3, GND to pad.
pub fn clamp_names(refdes: &str, pin: u8) -> (String, String) {
    let base = refdes.to_ascii_lowercase();
    (format!("{base}_gpio{pin}_esd_vdd"), format!("{base}_gpio{pin}_esd_gnd"))
}

/// The pad's ESD diodes: anode at the pad, cathode at `vdd`; anode at
/// `gnd`, cathode at the pad.
pub fn add_pin_clamps(
    circuit: &mut Circuit,
    refdes: &str,
    pin: u8,
    gpio: Var,
    vdd: Var,
    gnd: Var,
) -> Result<(), CircuitError> {
    let (up, down) = clamp_names(refdes, pin);
    circuit.add(Diode::new(&up, gpio, vdd, clamp_model(), 1.0, false))?;
    circuit.add(Diode::new(&down, gnd, gpio, clamp_model(), 1.0, false))?;
    Ok(())
}

/// Names of the high-side and low-side pin drivers for `pin` on `refdes`.
pub fn pin_driver_names(refdes: &str, pin: u8) -> (String, String) {
    let base = refdes.to_ascii_lowercase();
    (format!("{base}_gpio{pin}_hs"), format!("{base}_gpio{pin}_ls"))
}

/// Two zero-volt pin drivers: a resistor to `vdd` and a resistor to `gnd`.
pub fn add_pin_drivers(
    circuit: &mut Circuit,
    refdes: &str,
    pin: u8,
    gpio: Var,
    vdd: Var,
    gnd: Var,
    initial: PinOut,
) -> Result<(), CircuitError> {
    let (hs, ls) = pin_legs(initial);
    let (hn, ln) = pin_driver_names(refdes, pin);
    circuit.add(PinDriver::new(&hn, vdd, gpio, 0.0, hs))?;
    circuit.add(PinDriver::new(&ln, gpio, gnd, 0.0, ls))?;
    Ok(())
}

/// Analog actions that apply `out` to the high-side and low-side drivers.
pub fn pin_actions(refdes: &str, pin: u8, out: PinOut) -> Vec<SetParam> {
    let (hs, ls) = pin_legs(out);
    let (hn, ln) = pin_driver_names(refdes, pin);
    vec![
        SetParam {
            device: hn,
            param: "r".into(),
            value: hs,
        },
        SetParam {
            device: ln,
            param: "r".into(),
            value: ls,
        },
    ]
}

/// Register every GPIO event code for `pin` on `engine_id` as a high/low-side
/// resistance change.
pub fn hook_pin_for(analog: &mut AnalogEngine, engine_id: u32, refdes: &str, pin: u8) {
    for (code, out) in all_pin_codes_for(engine_id, pin) {
        analog.on_code(code, pin_actions(refdes, pin, out));
    }
}

/// Register every GPIO event code for `pin` on engine `0` as a high/low-side
/// resistance change.
pub fn hook_pin(analog: &mut AnalogEngine, refdes: &str, pin: u8) {
    hook_pin_for(analog, 0, refdes, pin);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpio::PinOut;

    #[test]
    fn legs_match_the_pad_model() {
        let hi = PinOut::driven(true, 2);
        assert_eq!(pin_legs(hi), (30.0, PinDriver::HI_Z));
        let lo = PinOut::driven(false, 0);
        assert_eq!(pin_legs(lo), (PinDriver::HI_Z, 120.0));
        let hiz = PinOut::HIZ;
        assert_eq!(pin_legs(hiz), (PinDriver::HI_Z, R_FLOAT));
        let up = PinOut {
            pull_up: true,
            ..PinOut::HIZ
        };
        assert_eq!(pin_legs(up), (R_PULL, PinDriver::HI_Z));
        let both = PinOut {
            pull_up: true,
            pull_down: true,
            ..PinOut::HIZ
        };
        let (hs, ls) = pin_legs(both);
        assert!((hs - R_PULL).abs() < 1e-9 && (ls - R_PULL).abs() < 1e-9);
    }

    /// The ESP32-C3 datasheet (v2.5, Table 5-4) allows at most 50 nA of
    /// input current at 3.3 V; a reverse-biased clamp is one diode's
    /// saturation current plus the solver's 1 pS gmin across the junction,
    /// a few picoamps. Driven high, driven low or floating, at normal pin
    /// levels the clamps must stay far below the datasheet's limit.
    #[test]
    fn reverse_biased_clamps_leak_only_picoamps() {
        use slabvolt_analog::analysis::operating_point;
        use slabvolt_analog::devices::{SourceValue, VoltageSource};
        use slabvolt_analog::{GROUND, Options};
        for out in [PinOut::driven(true, 2), PinOut::driven(false, 2), PinOut::HIZ] {
            let mut c = Circuit::new();
            let vdd = c.node("vdd");
            let pad = c.node("pad");
            c.add(VoltageSource::new("vsup", vdd, GROUND, SourceValue::dc(3.3)))
                .unwrap();
            add_pin_drivers(&mut c, "U1", 4, pad, vdd, GROUND, out).unwrap();
            add_pin_clamps(&mut c, "U1", 4, pad, vdd, GROUND).unwrap();
            let op = operating_point(&mut c, &Options::default()).unwrap();
            let v = op.get("v(pad)").unwrap();
            let (up, down) = clamp_names("U1", 4);
            for name in [up, down] {
                let i = op
                    .get(&format!("i({name})"))
                    .unwrap_or_else(|| panic!("no i({name}) in {:?}", op.names));
                assert!(i.abs() < 10e-12, "{out:?}: pad at {v} V, {name} carries {i:e} A");
            }
        }
    }
}
