//! Circuit file to a runnable engine (feature `engine`, RFC 0003 "Building").
//!
//! [`build_engine`] checks the file against the parts library and its
//! firmware hashes, resolves firmware through a [`Resolver`], builds every
//! component through the model [`Registry`] in file order and elaborates the
//! analog circuit. [`build`] then starts an [`slabvolt_engine::Session`] with the
//! file's `[sim]` quantum and step. Instruments with a real-world profile add
//! their inputs first ([`crate::loads`]), so adding one rebuilds the session.
//!
//! The registry decides the corner and temperature of library parts (see
//! [`corner`]); the circuit only names parts, params, nets and firmware.

use std::collections::BTreeMap;

use slabvolt_component_api::ParamValue as ApiParam;
use slabvolt_core::SimTime;
use slabvolt_engine::{BuiltEngine, ComponentSpec, EngineBuilder, Firmware, Method, Registry, Session, SessionConfig};
use toml::Spanned;

use crate::library::{PartsIndex, Resolver, check_firmware, check_parts, pin_named};
use crate::validate::{RefTarget, ref_table, split_pin};
use crate::{BootKind, CircuitError, CircuitFile, ComponentEntry, FirmwareRef, ParamValue, SimCorner, SimMethod};

/// Resolved simulation fidelity level for a `[[bus]]` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusLevel {
    /// Transaction-level bus routing (default when `level` is omitted).
    Transaction,
    /// Pin-level analog/digital bus routing.
    Pin,
}

/// One validated `[[bus]]` entry resolved against the circuit's nets and components.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedBus {
    /// Unique bus name from `[[bus]]`.
    pub name: String,
    /// Bus kind (`i2c`, `spi`, `uart`, `can`).
    pub kind: String,
    /// Simulation fidelity level (`Transaction` or `Pin`).
    pub level: BusLevel,
    /// Role-to-net mapping.
    pub nets: BTreeMap<String, String>,
    /// Deduplicated component reference designators connected to this bus.
    pub components: Vec<String>,
}

/// Allowed net role names for a `[[bus]]` kind.
fn allowed_bus_roles(kind: &str) -> &'static [&'static str] {
    match kind {
        "i2c" => &["sda", "scl"],
        "spi" => &["sck", "mosi", "miso", "cs", "cs0", "cs1", "cs2", "dc", "rst"],
        "uart" => &["tx", "rx", "rts", "cts", "de"],
        "can" => &["tx", "rx", "canh", "canl"],
        _ => &[],
    }
}

/// Roles whose nets require digital input watches on an MCU when `level = "pin"`.
fn is_mcu_input_role(kind: &str, role: &str) -> bool {
    match kind {
        "i2c" => matches!(role, "sda" | "scl"),
        "spi" => role == "miso",
        "uart" => matches!(role, "rx" | "cts"),
        "can" => matches!(role, "rx" | "canh" | "canl"),
        _ => false,
    }
}

/// Validate and resolve every `[[bus]]` entry in `file` against its component pins.
pub fn resolve_buses(
    src: &str,
    file: &CircuitFile,
    pins: &[Vec<(String, String)>],
) -> Result<Vec<ResolvedBus>, CircuitError> {
    let mut out = Vec::with_capacity(file.buses.len());
    for b in &file.buses {
        let name = b.name();
        let kind = b.kind();
        let level = match b.level() {
            "transaction" => BusLevel::Transaction,
            "pin" => BusLevel::Pin,
            other => {
                let span = b.level.as_ref().map_or_else(|| b.name.span(), |l| l.span());
                return Err(CircuitError::at(
                    src,
                    span,
                    format!("bus '{name}': unknown bus level '{other}' (expected 'transaction' or 'pin')"),
                ));
            }
        };
        let allowed = allowed_bus_roles(kind);
        let mut nets = BTreeMap::new();
        let mut bus_components: Vec<String> = Vec::new();
        for (role, net) in &b.nets {
            if !allowed.is_empty() && !allowed.contains(&role.as_str()) {
                return Err(CircuitError::at(
                    src,
                    net.span(),
                    format!(
                        "bus '{name}': unknown {kind} role '{role}' (expected one of {})",
                        allowed.join(", ")
                    ),
                ));
            }
            let net_name = net.get_ref().as_str();
            let mut connected: Vec<&str> = Vec::new();
            for (c, c_pins) in file.components.iter().zip(pins.iter()) {
                if c_pins.iter().any(|(_, n)| n == net_name) {
                    connected.push(c.reference());
                }
            }
            if connected.is_empty() {
                return Err(CircuitError::at(
                    src,
                    net.span(),
                    format!("bus '{name}': role '{role}' net '{net_name}' is not connected to any component"),
                ));
            }
            if level == BusLevel::Pin && connected.len() < 2 {
                return Err(CircuitError::at(
                    src,
                    net.span(),
                    format!(
                        "bus '{name}': pin-level role '{role}' net '{net_name}' connects only to {} (needs at least 2 components)",
                        connected[0]
                    ),
                ));
            }
            for r in connected {
                if !bus_components.iter().any(|x| x == r) {
                    bus_components.push(r.to_owned());
                }
            }
            nets.insert(role.clone(), net_name.to_owned());
        }
        out.push(ResolvedBus {
            name: name.to_owned(),
            kind: kind.to_owned(),
            level,
            nets,
            components: bus_components,
        });
    }
    Ok(out)
}

/// A runnable circuit: the session, resolved buses, and the file it came from.
pub struct Built {
    /// The running circuit.
    pub session: Session,
    /// Resolved `[[bus]]` entries.
    pub buses: Vec<ResolvedBus>,
    /// The circuit file.
    pub file: CircuitFile,
}

/// The parts-library corner for a `[sim] corner`.
pub fn corner(c: SimCorner) -> slabvolt_parts::Corner {
    match c {
        SimCorner::Typ => slabvolt_parts::Corner::Typical,
        SimCorner::Min => slabvolt_parts::Corner::Min,
        SimCorner::Max => slabvolt_parts::Corner::Max,
    }
}

/// The session settings of a `[sim]` table.
pub fn session_config(file: &CircuitFile) -> SessionConfig {
    SessionConfig {
        quantum: SimTime::from_us(file.sim.quantum_us),
        max_step: file.sim.max_step,
        uic: file.sim.uic,
        ic: file.sim.ic.clone(),
        method: match file.sim.method {
            SimMethod::Trapezoidal => Method::Trapezoidal,
            SimMethod::Gear2 => Method::Gear2,
            SimMethod::TrBdf2 => Method::TrBdf2,
        },
        start_time: SimTime::ZERO,
    }
}

/// Re-elaborate `file` mid-run with `extra_loads` (such as a newly attached
/// real-profile voltmeter or ammeter), preserving simulation time and node voltages
/// from `from`.
///
/// Only the analog solution is carried over: components, CPU engines and pending
/// component timers are rebuilt from the file, so digital state is not preserved.
pub fn re_elaborate_with_loads(
    src: &str,
    file: &CircuitFile,
    extra_loads: &[crate::loads::InstrumentLoad],
    parts: &PartsIndex,
    reg: &Registry,
    res: &dyn Resolver,
    from: &Session,
) -> Result<Built, CircuitError> {
    let (now, voltages) = from.snapshot_analog_state();
    let loaded = crate::loads::with_loads(file, extra_loads).map_err(CircuitError::general)?;
    let (engine, buses) = build_engine_with_buses(src, &loaded, parts, reg, res)?;
    let mut cfg = session_config(file);
    cfg.start_time = now;
    cfg.uic = true;
    cfg.ic = voltages;
    let session = engine
        .into_session(cfg)
        .map_err(|e| CircuitError::general(format!("cannot resume the circuit after re-elaboration: {e}")))?;
    Ok(Built {
        session,
        buses,
        file: loaded,
    })
}

/// Build and start `file` (parsed from `src`, which error positions refer to).
pub fn build(
    src: &str,
    file: &CircuitFile,
    parts: &PartsIndex,
    reg: &Registry,
    res: &dyn Resolver,
) -> Result<Built, CircuitError> {
    let (engine, buses) = build_engine_with_buses(src, file, parts, reg, res)?;
    let session = engine
        .into_session(session_config(file))
        .map_err(|e| CircuitError::general(format!("cannot start the circuit: {e}")))?;
    Ok(Built {
        session,
        buses,
        file: file.clone(),
    })
}

/// Check, resolve and elaborate `file` without starting it.
///
/// Errors carry the line and column of the offending entry: an unknown part
/// or pin, a firmware file that cannot be read or whose SHA-256 does not
/// match (the message shows the actual hash), a model that is not
/// registered, or a component that rejects its params.
pub fn build_engine(
    src: &str,
    file: &CircuitFile,
    parts: &PartsIndex,
    reg: &Registry,
    res: &dyn Resolver,
) -> Result<BuiltEngine, CircuitError> {
    build_engine_with_buses(src, file, parts, reg, res).map(|(eng, _)| eng)
}

fn build_engine_with_buses(
    src: &str,
    file: &CircuitFile,
    parts: &PartsIndex,
    reg: &Registry,
    res: &dyn Resolver,
) -> Result<(BuiltEngine, Vec<ResolvedBus>), CircuitError> {
    // Real-world instruments re-elaborate the circuit with their inputs (E5f).
    let loaded =
        crate::loads::with_loads(file, &crate::loads::instrument_loads(file, parts)).map_err(CircuitError::general)?;
    let file = &loaded;
    if let Some(e) = check_parts(src, file, parts).into_iter().next() {
        return Err(e);
    }
    if let Some(e) = check_firmware(src, file, res).into_iter().next() {
        return Err(e);
    }
    let ground = &file.circuit.ground;
    if !matches!(ground.get_ref().to_ascii_lowercase().as_str(), "gnd" | "0") {
        return Err(CircuitError::at(
            src,
            ground.span(),
            format!(
                "ground net '{}': the engine needs the ground net to be named 'gnd' for now",
                ground.get_ref()
            ),
        ));
    }

    // Electrical pins of each component, in net order then pin order.
    let refs = ref_table(file);
    let mut pins: Vec<Vec<(String, String)>> = vec![Vec::new(); file.components.len()];
    for net in &file.nets {
        for p in &net.pins {
            let Some((r, pin)) = split_pin(p.get_ref()) else {
                continue;
            };
            let Some(&(RefTarget::Component(i), _)) = refs.get(&r.to_lowercase()) else {
                continue;
            };
            let part = parts.get(file.components[i].part_id()).expect("checked by check_parts");
            let name = pin_named(part, pin).unwrap_or(pin);
            pins[i].push((name.to_owned(), net.name().to_owned()));
        }
    }

    let mut eng = EngineBuilder::new(ground.get_ref());
    for net in &file.nets {
        eng.net(net.name());
    }
    // No-connect pins: each on its own open net (`REF.PIN~nc`).
    for (i, c) in file.components.iter().enumerate() {
        let part = parts.get(c.part_id()).expect("checked by check_parts");
        for p in &c.nc {
            let name = pin_named(part, p.get_ref()).unwrap_or(p.get_ref());
            let net = nc_net(c.reference(), name);
            eng.no_connect(&net);
            pins[i].push((name.to_owned(), net));
        }
    }
    let buses = resolve_buses(src, file, &pins)?;
    for (c, pins) in file.components.iter().zip(pins) {
        add_component(src, file, c, &pins, &buses, parts, reg, res, &mut eng)?;
    }
    let built = eng
        .elaborate()
        .map_err(|e| CircuitError::general(format!("the circuit does not elaborate: {e}")))?;
    Ok((built, buses))
}

/// The solver node of no-connect pin `pin` of `reference`.
pub fn nc_net(reference: &str, pin: &str) -> String {
    format!("{reference}.{pin}~nc").to_ascii_lowercase()
}

#[allow(clippy::too_many_arguments)]
fn add_component(
    src: &str,
    file: &CircuitFile,
    c: &ComponentEntry,
    pins: &[(String, String)],
    buses: &[ResolvedBus],
    parts: &PartsIndex,
    reg: &Registry,
    res: &dyn Resolver,
    eng: &mut EngineBuilder,
) -> Result<(), CircuitError> {
    let r = c.reference();
    let at_ref = |msg: String| CircuitError::at(src, c.reference.span(), msg);
    let part = parts.get(c.part_id()).expect("checked by check_parts");
    let model = part.part.model.as_str();
    if !reg.contains(model) {
        return Err(CircuitError::at(
            src,
            c.part.span(),
            format!(
                "{r}: part '{}' uses model '{model}', which is not registered",
                c.part_id()
            ),
        ));
    }
    let firmware = match &c.firmware {
        Some(fw) => Some(resolve_firmware(src, c, fw, res)?),
        None => None,
    };
    let mut params: BTreeMap<String, ApiParam> = c.params.iter().map(|(k, v)| (k.clone(), api_param(v))).collect();
    if model == "rust:esp32c3" {
        let mut pin_inputs: Vec<String> = match params.get("inputs") {
            Some(ApiParam::List(list)) => list.clone(),
            _ => Vec::new(),
        };
        for bus in buses.iter().filter(|b| b.level == BusLevel::Pin) {
            for (role, net_name) in &bus.nets {
                if !is_mcu_input_role(&bus.kind, role) {
                    continue;
                }
                for (pin_name, p_net) in pins {
                    if p_net == net_name
                        && (pin_name.starts_with("GPIO") || pin_name.starts_with("gpio"))
                        && !pin_inputs.iter().any(|x| x.eq_ignore_ascii_case(pin_name))
                    {
                        pin_inputs.push(pin_name.clone());
                    }
                }
            }
        }
        if !pin_inputs.is_empty() {
            params.insert("inputs".into(), ApiParam::List(pin_inputs));
        }
    }
    if model == "rust:bench-psu" {
        // A cold start has no solved rail at t = 0 for the supply to
        // regulate against (see `BenchPsu`).
        if file.sim.uic {
            params.insert("cold_start".into(), api_param(&ParamValue::Number(1.0)));
        }
        // A supply warns outside the range every part on its + rail is
        // rated for (their `[electrical]` `vdd`/`vcc` min and max).
        if let Some((lo, hi)) = rail_rating(file, c, pins, parts) {
            params
                .entry("rated_min".into())
                .or_insert_with(|| api_param(&ParamValue::Number(lo)));
            params
                .entry("rated_max".into())
                .or_insert_with(|| api_param(&ParamValue::Number(hi)));
        }
    }
    let pin_names: Vec<String> = pins.iter().map(|(p, _)| p.clone()).collect();
    let seed = c.seed.unwrap_or(file.sim.seed);
    let spec = ComponentSpec {
        refdes: r,
        part_id: c.part_id(),
        params: &params,
        firmware,
        pins: &pin_names,
        seed,
    };
    let numeric = spec.numeric_params();
    let component = reg.build(model, spec).map_err(|e| at_ref(e.to_string()))?;
    let pin_nets: Vec<(&str, &str)> = pins.iter().map(|(p, n)| (p.as_str(), n.as_str())).collect();
    let num: Vec<(&str, f64)> = numeric.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    eng.add(component, &pin_nets, &num, seed)
        .map_err(|e| at_ref(e.to_string()))?;
    Ok(())
}

fn api_param(v: &ParamValue) -> ApiParam {
    match v {
        ParamValue::Number(x) => ApiParam::Number(*x),
        ParamValue::Bool(b) => ApiParam::Bool(*b),
        ParamValue::Text(t) => ApiParam::Text(t.clone()),
        ParamValue::List(l) => ApiParam::List(l.clone()),
    }
}

fn resolve_firmware(
    src: &str,
    c: &ComponentEntry,
    fw: &FirmwareRef,
    res: &dyn Resolver,
) -> Result<Firmware, CircuitError> {
    let r = c.reference();
    let read = |p: &Spanned<String>| {
        res.read(p.get_ref())
            .map_err(|e| CircuitError::at(src, p.span(), format!("{r}: cannot read firmware: {e}")))
    };
    let at_ref = |msg: String| CircuitError::at(src, c.reference.span(), format!("{r}: {msg}"));
    match fw.boot {
        BootKind::Direct => Ok(Firmware::Elf(read(&fw.app)?)),
        BootKind::Image => Ok(Firmware::Image(read(&fw.app)?)),
        BootKind::Rom => {
            if let Some(ready) = &fw.ready_text
                && let Some(booted) = res
                    .booted(c.part_id(), fw.app_sha256.get_ref(), ready)
                    .map_err(at_ref)?
            {
                return Ok(booted);
            }
            let app = read(&fw.app)?;
            let Some(p) = &fw.partitions else {
                return Err(CircuitError::at(
                    src,
                    fw.app.span(),
                    format!("{r}: boot = \"rom\" needs a partition table (`partitions`)"),
                ));
            };
            let partitions = read(p)?;
            let rom = res.rom(c.part_id()).map_err(at_ref)?;
            Ok(Firmware::Rom {
                app,
                partitions,
                rom: rom.rom,
                bootloader: rom.bootloader,
                ready_text: fw.ready_text.clone(),
            })
        }
    }
}

/// The supply range shared by every part on `psu`'s + net: the highest
/// `vdd`/`vcc` minimum and the lowest maximum; `None` when no part there
/// states one.
fn rail_rating(
    file: &CircuitFile,
    psu: &ComponentEntry,
    pins: &[(String, String)],
    parts: &PartsIndex,
) -> Option<(f64, f64)> {
    let plus = pins.iter().find(|(p, _)| p == "+").map(|(_, n)| n.as_str())?;
    crate::library::rail_parts(file, plus, psu.reference(), parts)
        .iter()
        .fold(None, |range, p| {
            Some(match range {
                Some((a, b)) => (p.min.max(a), p.max.min(b)),
                None => (p.min, p.max),
            })
        })
}

#[cfg(test)]
mod tests {
    use super::rail_rating;
    use crate::library::PartsIndex;

    /// A PSU on `vcc` with `extra` (`[[component]]` blocks and their pins on
    /// `vcc`); returns the rating the builder would give the PSU.
    fn rating(extra: &str, rail_pins: &str) -> Option<(f64, f64)> {
        let src = format!(
            "format = 1\n\n[circuit]\nname = \"r\"\nground = \"gnd\"\n\n[[component]]\nref = \"PSU\"\npart = \"bench.psu\"\n\n{extra}\n[[net]]\nname = \"vcc\"\npins = [\"PSU.+\"{rail_pins}]\n\n[[net]]\nname = \"gnd\"\nkind = \"ground\"\npins = [\"PSU.-\"]\n"
        );
        let file = crate::parse(&src).unwrap();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
        let parts = PartsIndex::new(slabvolt_parts::load_dir(&dir).unwrap().into_iter().map(|(_, p)| p));
        let psu = file.components.iter().find(|c| c.reference() == "PSU").unwrap();
        rail_rating(
            &file,
            psu,
            &[("+".into(), "vcc".into()), ("-".into(), "gnd".into())],
            &parts,
        )
    }

    #[test]
    fn supply_rating_comes_from_the_parts_on_its_rail() {
        let c3 = "[[component]]\nref = \"U1\"\npart = \"espressif.esp32-c3\"\n";
        let ne555 = "[[component]]\nref = \"U2\"\npart = \"ti.ne555\"\n";
        let r = "[[component]]\nref = \"R1\"\npart = \"generic.resistor\"\n";
        // ESP32-C3 vdd, NE555 vcc (SLFS022K 5.3).
        assert_eq!(rating(c3, ", \"U1.3V3\""), Some((3.0, 3.6)));
        assert_eq!(rating(ne555, ", \"U2.VCC\""), Some((4.5, 16.0)));
        // A resistor states no supply range: no rating, so no warning.
        assert_eq!(rating(r, ", \"R1.1\""), None);
        assert_eq!(rating(r, ""), None);
        // Both on one rail: the range they share (none here, so lo > hi and
        // every set point warns).
        let both = format!("{c3}\n{ne555}");
        assert_eq!(rating(&both, ", \"U1.3V3\", \"U2.VCC\""), Some((4.5, 3.6)));
        // ... which `circuit check` names.
        let src = format!(
            "format = 1\n\n[circuit]\nname = \"r\"\nground = \"gnd\"\n\n[[component]]\nref = \"PSU\"\npart = \"bench.psu\"\n\n{both}\n[[net]]\nname = \"vcc\"\npins = [\"PSU.+\", \"U1.3V3\", \"U2.VCC\"]\n\n[[net]]\nname = \"gnd\"\nkind = \"ground\"\npins = [\"PSU.-\"]\n"
        );
        let file = crate::parse(&src).unwrap();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
        let parts = PartsIndex::new(slabvolt_parts::load_dir(&dir).unwrap().into_iter().map(|(_, p)| p));
        assert_eq!(
            crate::library::rail_warnings(&file, &parts),
            vec![
                "PSU: parts on this rail have no common supply range (U1 espressif.esp32-c3 3.0–3.6 V, U2 ti.ne555 4.5–16.0 V)"
                    .to_owned()
            ]
        );
    }
}
