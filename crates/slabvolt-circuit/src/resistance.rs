//! Unpowered resistance measurement (engine E5f, RFC 0004).
//!
//! Turns off any bench supplies (`bench.psu` → high-Z `Off`), connects a 1 TΩ
//! probe bleed so single-pin test points elaborate cleanly, checks that no live
//! voltage remains across the probed nets, and runs a DC operating point with
//! the meter's real test currents (Fluke 87V Table 17 or an ideal autoranging
//! test source).

use slabvolt_engine::{Registry, ResistanceOutcome};
use slabvolt_instruments::profile::DmmProfile;
use toml::Spanned;

use crate::build::build_engine;
use crate::library::{PartsIndex, Resolver};
use crate::{CircuitError, CircuitFile, ComponentEntry, ParamValue};

/// Ideal ohmmeter autoranging test steps: `(full_scale_ohms, test_current_amps)`.
const IDEAL_TEST_PLAN: &[(f64, f64)] = &[(1e4, 1e-3), (1e7, 1e-6), (1e9, 1e-8)];
/// Ideal ohmmeter open-circuit compliance limit (V).
const IDEAL_OPEN_CIRCUIT_VOLTS: f64 = 100.0;
/// Probe bleed resistance (Ω) so isolated single-pin test nets are not rejected as floating.
const PROBE_BLEED_OHMS: f64 = 1e12;

/// Outcome of measuring resistance between two nets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ResistanceReading {
    /// Measured resistance (Ω).
    Ohms(f64),
    /// Open circuit or above the meter's top range (`OL`).
    OpenCircuit,
    /// Circuit still carries a live voltage across the probed nets.
    LiveCircuit {
        /// Open-circuit voltage seen before injecting test current (V).
        volts: f64,
    },
}

/// Measure resistance between `net_a` and `net_b` on `file` with all bench
/// supplies turned off.
#[allow(clippy::too_many_arguments)]
pub fn measure_resistance(
    src: &str,
    file: &CircuitFile,
    parts: &PartsIndex,
    reg: &Registry,
    res: &dyn Resolver,
    net_a: &str,
    net_b: &str,
    profile: Option<&DmmProfile>,
) -> Result<ResistanceReading, CircuitError> {
    let mut unpowered = file.clone();
    // Disconnect other instruments so their input shunts do not distort the reading.
    unpowered.instruments.clear();
    // Turn off every bench supply (high-Z output).
    for c in &mut unpowered.components {
        if c.part_id() == "bench.psu" {
            c.params.insert("on".into(), ParamValue::Bool(false));
        }
    }
    // Add a 1 TΩ probe bleed across any single-pin test nets so EngineBuilder
    // accepts unattached resistor legs while changing < 0.004% even at 40 MΩ.
    let ground = unpowered.circuit.ground.get_ref().clone();
    let single_nets: Vec<String> = unpowered
        .nets
        .iter()
        .filter(|n| n.pins.len() == 1 && !n.name().eq_ignore_ascii_case(&ground))
        .map(|n| n.name().to_owned())
        .collect();
    for (idx, net_name) in single_nets.iter().enumerate() {
        let refdes = format!("__OHM_BLEED_{idx}");
        let mut params = std::collections::BTreeMap::new();
        params.insert("resistance".into(), ParamValue::Number(PROBE_BLEED_OHMS));
        unpowered.components.push(ComponentEntry {
            reference: Spanned::new(0..0, refdes.clone()),
            part: Spanned::new(0..0, "generic.resistor".into()),
            params,
            firmware: None,
            nc: Vec::new(),
            at: None,
            rot: 0,
            seed: None,
            schematic: None,
            breadboard: None,
        });
        for net in &mut unpowered.nets {
            if net.name().eq_ignore_ascii_case(net_name) {
                net.pins.push(Spanned::new(0..0, format!("{refdes}.1")));
            } else if net.name().eq_ignore_ascii_case(&ground) {
                net.pins.push(Spanned::new(0..0, format!("{refdes}.2")));
            }
        }
    }

    let mut engine = build_engine(src, &unpowered, parts, reg, res)?;
    let (plan, v_oc): (Vec<(f64, f64)>, f64) = match profile {
        Some(p) => (
            p.ohms_test_plan().map(|(r, i)| (r.full_scale, i)).collect(),
            p.ohms_open_circuit_volts(),
        ),
        None => (IDEAL_TEST_PLAN.to_vec(), IDEAL_OPEN_CIRCUIT_VOLTS),
    };
    let outcome = engine
        .measure_resistance(net_a, net_b, &plan, v_oc)
        .map_err(|e| CircuitError::general(format!("resistance measurement: {e}")))?;
    Ok(match outcome {
        ResistanceOutcome::Ohms(r) => ResistanceReading::Ohms(r),
        ResistanceOutcome::OpenCircuit => ResistanceReading::OpenCircuit,
        ResistanceOutcome::LiveCircuit { volts } => ResistanceReading::LiveCircuit { volts },
    })
}
