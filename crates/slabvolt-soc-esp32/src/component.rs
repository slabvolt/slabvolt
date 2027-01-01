//! Classic ESP32 dev boards as an engine [`Component`] (model `rust:esp32`).
//!
//! Used by the 30-pin DOIT ESP32 DevKit V1 and the 38-pin Espressif
//! ESP32-DevKitC V4 packs. Only connected pins are elaborated. GPIO pads map
//! to classic ESP32 GPIO numbers 0-39; GPIO34-39 are input-only. Board pins
//! that are not GPIOs (EN, VIN, 5V) are passive, and every GND pin is tied
//! to the others.
//!
//! Firmware runs in an external `qemu-system-xtensa` sidecar. The sidecar is
//! started lazily, the first time the CPU engine advances or receives an
//! input, so a circuit can be loaded, checked, breadboarded, put on a BOM and
//! solved at DC without QEMU installed. A board without firmware never
//! starts a sidecar.

use std::collections::BTreeMap;
use std::process::Command;

use slabvolt_analog::devices::{PinDriver, Resistor};
use slabvolt_analog::{Edge, SetParam};
use slabvolt_component_api::{AttachCtx, Component, ComponentInfo, ElabCtx, ElabError, PinKind, PinSpec, SolutionView};
use slabvolt_core::{Engine, EngineError, Event, SimTime, SyncCtx};
use slabvolt_cpu_qemu_ipc::{ProcessTransport, QemuLaunchConfig, SidecarClient, find_qemu_binary};
use slabvolt_engine::{ComponentSpec, Firmware, Registry};

use crate::engine::{Esp32Engine, PinLink, all_pin_codes, initial_input_level};
use crate::firmware::Esp32Image;
use crate::gpio::{GPIO_COUNT, is_input_only};
use crate::soc::Esp32Soc;

/// Model string of the classic ESP32 dev boards.
pub const MODEL: &str = "rust:esp32";

/// Resistance (ohm) tying a board's extra GND pins to its first GND pin.
const GROUND_TIE_OHM: f64 = 1e-3;

/// Register [`MODEL`] ([`Esp32BoardComponent::from_spec`]).
pub fn register(reg: &mut Registry) {
    reg.register(
        MODEL,
        Box::new(|spec: ComponentSpec<'_>| Ok(Box::new(Esp32BoardComponent::from_spec(spec)?) as Box<dyn Component>)),
    );
}

/// Register the built-in analog models, `rust:esp32c3` and [`MODEL`].
/// The CLI, the pack bench runner and the desktop share it.
pub fn register_all(
    reg: &mut Registry,
    lib: std::sync::Arc<slabvolt_components::analog::Library>,
    corner: slabvolt_components::Corner,
    env: slabvolt_components::analog::Env,
) {
    slabvolt_soc_esp32c3::register_all(reg, lib, corner, env);
    register(reg);
}

/// A pin of a classic ESP32 dev board.
#[derive(Debug, Clone, PartialEq, Eq)]
enum BoardPin {
    /// `3V3`.
    Vdd,
    /// `GND`, `GND2`, `GND3`.
    Ground(String),
    /// `GPIOn`.
    Gpio(u8),
    /// `EN`, `VIN`, `5V`: connected but not modelled.
    Passive(String),
}

fn parse_gpio(name: &str) -> Option<u8> {
    let digits = name.strip_prefix("GPIO").or_else(|| name.strip_prefix("gpio"))?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn classify(refdes: &str, name: &str) -> Result<BoardPin, ElabError> {
    let upper = name.to_ascii_uppercase();
    if upper == "3V3" {
        return Ok(BoardPin::Vdd);
    }
    if upper == "GND" || (upper.starts_with("GND") && upper[3..].bytes().all(|b| b.is_ascii_digit())) {
        return Ok(BoardPin::Ground(name.to_owned()));
    }
    if matches!(upper.as_str(), "EN" | "VIN" | "5V") {
        return Ok(BoardPin::Passive(name.to_owned()));
    }
    match parse_gpio(name) {
        Some(n) if usize::from(n) < GPIO_COUNT => Ok(BoardPin::Gpio(n)),
        Some(n) => Err(ElabError::msg(format!(
            "{refdes}: GPIO{n} out of range for the classic ESP32 (0..{GPIO_COUNT})"
        ))),
        None => Err(ElabError::msg(format!(
            "{refdes}: unknown classic ESP32 board pin '{name}'"
        ))),
    }
}

fn driver_name(refdes: &str, pin: u8) -> String {
    format!("{refdes}_gpio{pin}").to_ascii_lowercase()
}

fn net_of(circuit: &slabvolt_analog::Circuit, node: slabvolt_analog::Var) -> String {
    circuit
        .vars()
        .get(node)
        .map(|v| {
            v.name
                .strip_prefix("v(")
                .and_then(|s| s.strip_suffix(')'))
                .unwrap_or("gnd")
                .to_owned()
        })
        .unwrap_or_else(|| "gnd".into())
}

/// Starts the sidecar process. Injectable so tests can use the loopback sidecar.
type Launcher = Box<dyn Fn() -> Result<Command, String> + Send>;

fn qemu_command() -> Result<Command, String> {
    let bin = find_qemu_binary(None).map_err(|e| e.to_string())?;
    Ok(QemuLaunchConfig::new(&bin).to_command())
}

/// Classic ESP32 dev board component.
pub struct Esp32BoardComponent {
    info: ComponentInfo,
    pins: Vec<BoardPin>,
    image: Option<Esp32Image>,
    /// Connected GPIOs whose pad follows the analog circuit.
    input_pins: Vec<u8>,
    input_levels: BTreeMap<u8, bool>,
    gpio_nets: BTreeMap<u8, String>,
    vdd_net: Option<String>,
    /// Supply voltage at `3V3` from the operating point (V), for pad drive levels.
    vdd: f64,
    analog_target: u32,
    engine_taken: bool,
    launcher: Launcher,
}

impl std::fmt::Debug for Esp32BoardComponent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Esp32BoardComponent")
            .field("info", &self.info)
            .field("pins", &self.pins)
            .field("input_pins", &self.input_pins)
            .finish_non_exhaustive()
    }
}

impl Esp32BoardComponent {
    /// Build from a registry spec (model [`MODEL`]).
    ///
    /// Firmware is optional: without it every pad stays high-impedance.
    /// `inputs` (a list such as `["GPIO4"]`) names connected GPIOs that take
    /// their level from the circuit.
    ///
    /// # Errors
    ///
    /// Unknown pins, a missing `3V3` or GND pin, firmware that is not a
    /// classic ESP32 image, or an `inputs` entry that is not a connected GPIO.
    pub fn from_spec(mut spec: ComponentSpec<'_>) -> Result<Self, ElabError> {
        let refdes = spec.refdes;
        let image = match spec.firmware.take() {
            None => None,
            Some(Firmware::Elf(bytes) | Firmware::Image(bytes)) => {
                Some(Esp32Image::parse(&bytes).map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?)
            }
            Some(Firmware::Rom { app, .. }) => {
                Some(Esp32Image::parse(&app).map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?)
            }
            Some(Firmware::Booted(_)) => {
                return Err(ElabError::msg(format!(
                    "{refdes}: pre-booted firmware is not supported on classic ESP32 boards"
                )));
            }
        };
        let mut pins = Vec::with_capacity(spec.pins.len());
        for name in spec.pins {
            pins.push(classify(refdes, name)?);
        }
        if !pins.contains(&BoardPin::Vdd) {
            return Err(ElabError::msg(format!(
                "{refdes}: the classic ESP32 board needs its 3V3 pin connected"
            )));
        }
        if !pins.iter().any(|p| matches!(p, BoardPin::Ground(_))) {
            return Err(ElabError::msg(format!(
                "{refdes}: the classic ESP32 board needs a GND pin connected"
            )));
        }
        let specs = pins
            .iter()
            .map(|p| match p {
                BoardPin::Vdd => PinSpec {
                    name: "3V3".into(),
                    kind: PinKind::Power,
                },
                BoardPin::Ground(n) => PinSpec {
                    name: n.clone(),
                    kind: PinKind::Ground,
                },
                BoardPin::Gpio(n) => PinSpec {
                    name: format!("GPIO{n}"),
                    kind: if is_input_only(*n) {
                        PinKind::Input
                    } else {
                        PinKind::Bidir
                    },
                },
                BoardPin::Passive(n) => PinSpec {
                    name: n.clone(),
                    kind: PinKind::Passive,
                },
            })
            .collect();
        let mut board = Self {
            info: ComponentInfo {
                part_id: spec.part_id.to_owned(),
                refdes: refdes.to_owned(),
                pins: specs,
            },
            pins,
            image,
            input_pins: Vec::new(),
            input_levels: BTreeMap::new(),
            gpio_nets: BTreeMap::new(),
            vdd_net: None,
            vdd: 3.3,
            analog_target: 1,
            engine_taken: false,
            launcher: Box::new(qemu_command),
        };
        if let Some(v) = spec.param("inputs") {
            let list = v
                .as_str_list()
                .ok_or_else(|| ElabError::msg(format!("{refdes}: inputs must be a list of pin names")))?;
            for name in list {
                let n = parse_gpio(name)
                    .filter(|n| board.pins.contains(&BoardPin::Gpio(*n)))
                    .ok_or_else(|| ElabError::msg(format!("{refdes}: input '{name}' is not a connected GPIO pin")))?;
                if !board.input_pins.contains(&n) {
                    board.input_pins.push(n);
                }
            }
        }
        Ok(board)
    }

    /// GPIO numbers elaborated, in pin order.
    #[must_use]
    pub fn connected_gpios(&self) -> Vec<u8> {
        self.pins
            .iter()
            .filter_map(|p| match p {
                BoardPin::Gpio(n) => Some(*n),
                _ => None,
            })
            .collect()
    }

    /// Whether the board carries firmware.
    #[must_use]
    pub const fn has_firmware(&self) -> bool {
        self.image.is_some()
    }

    fn ground_pins(&self) -> Vec<&str> {
        self.pins
            .iter()
            .filter_map(|p| match p {
                BoardPin::Ground(n) => Some(n.as_str()),
                _ => None,
            })
            .collect()
    }
}

impl Component for Esp32BoardComponent {
    fn info(&self) -> &ComponentInfo {
        &self.info
    }

    fn elaborate(&mut self, cx: &mut dyn ElabCtx) -> Result<(), ElabError> {
        let refdes = self.info.refdes.clone();
        let vdd = cx.pin_node("3V3")?;
        self.vdd_net = Some(net_of(cx.circuit_mut(), vdd));
        let grounds = self.ground_pins().iter().map(|g| (*g).to_owned()).collect::<Vec<_>>();
        let mut gnd_nodes = Vec::with_capacity(grounds.len());
        for g in &grounds {
            gnd_nodes.push(cx.pin_node(g)?);
        }
        let gnd = gnd_nodes[0];
        for (k, &node) in gnd_nodes.iter().enumerate().skip(1) {
            if node != gnd {
                let name = format!("{}_gndtie{k}", refdes.to_ascii_lowercase());
                cx.add_device(Box::new(Resistor::new(&name, gnd, node, GROUND_TIE_OHM)))?;
            }
        }
        self.gpio_nets.clear();
        for &pin in &self.connected_gpios() {
            let node = cx.pin_node(&format!("GPIO{pin}"))?;
            let net = net_of(cx.circuit_mut(), node);
            self.gpio_nets.insert(pin, net);
            if !is_input_only(pin) {
                let name = driver_name(&refdes, pin);
                cx.add_device(Box::new(PinDriver::new(&name, node, gnd, 0.0, PinDriver::HI_Z)))?;
            }
        }
        Ok(())
    }

    fn attach(&mut self, cx: &mut dyn AttachCtx) -> Result<(), ElabError> {
        self.analog_target = cx.analog_id();
        if let Some(v) = self.vdd_net.as_deref().and_then(|n| cx.op_value(&format!("v({n})")))
            && v > 0.1
        {
            self.vdd = v;
        }
        let Some(cpu) = cx.own_engine_id() else {
            return Ok(());
        };
        let refdes = self.info.refdes.clone();
        for &pin in &self.connected_gpios() {
            if is_input_only(pin) {
                continue;
            }
            let device = driver_name(&refdes, pin);
            for (code, out) in all_pin_codes(pin) {
                let (v, r) = out.thevenin(self.vdd);
                cx.analog().on_code(
                    code,
                    vec![
                        SetParam {
                            device: device.clone(),
                            param: "v".into(),
                            value: v,
                        },
                        SetParam {
                            device: device.clone(),
                            param: "r".into(),
                            value: r,
                        },
                    ],
                );
            }
        }
        if !self.input_pins.is_empty() {
            let vdd_net = self.vdd_net.clone().unwrap_or_else(|| "gnd".into());
            let vdd_sig = format!("v({vdd_net})");
            let vdd = cx.op_value(&vdd_sig).unwrap_or(3.3).max(0.1);
            for &pin in &self.input_pins {
                let net = self.gpio_nets.get(&pin).cloned().unwrap_or_else(|| "gnd".into());
                let sig = format!("v({net})");
                for w in crate::engine::input_watches(pin, vdd) {
                    cx.analog()
                        .watch_relative(
                            &sig,
                            &vdd_sig,
                            w.volts / vdd,
                            if w.rising { Edge::Rising } else { Edge::Falling },
                            cpu,
                            w.code,
                        )
                        .map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?;
                }
                let level = initial_input_level(cx.op_value(&sig).unwrap_or(0.0), vdd);
                self.input_levels.insert(pin, level);
            }
        }
        Ok(())
    }

    fn terminal_currents(&self, _view: &dyn SolutionView, out: &mut [f64]) {
        out.fill(0.0);
    }

    fn has_engine(&self) -> bool {
        self.image.is_some() && !self.engine_taken
    }

    fn take_engine(&mut self) -> Option<Box<dyn Engine>> {
        if !self.has_engine() {
            return None;
        }
        self.engine_taken = true;
        let image = self.image.clone()?;
        let engine = LazyEsp32Engine {
            name: self.info.refdes.clone(),
            image: Some(image),
            inner: None,
            links: self
                .connected_gpios()
                .into_iter()
                .filter(|&p| !is_input_only(p))
                .map(|pin| PinLink {
                    pin,
                    target: self.analog_target,
                })
                .collect(),
            inputs: self
                .input_pins
                .iter()
                .map(|&p| (p, self.input_levels.get(&p).copied().unwrap_or(false)))
                .collect(),
            launcher: std::mem::replace(&mut self.launcher, Box::new(qemu_command)),
        };
        Some(Box::new(engine))
    }
}

/// CPU engine that starts the QEMU sidecar on first use.
struct LazyEsp32Engine {
    name: String,
    image: Option<Esp32Image>,
    inner: Option<Esp32Engine>,
    links: Vec<PinLink>,
    inputs: Vec<(u8, bool)>,
    launcher: Launcher,
}

impl LazyEsp32Engine {
    fn err(&self, message: String) -> EngineError {
        EngineError {
            engine: self.name.clone(),
            at: self.inner.as_ref().map_or(SimTime::ZERO, Engine::local_time),
            message,
        }
    }

    fn start(&mut self) -> Result<(), EngineError> {
        if self.inner.is_some() {
            return Ok(());
        }
        let refdes = self.name.clone();
        let fail = |why: String| EngineError {
            engine: refdes.clone(),
            at: SimTime::ZERO,
            message: format!("{refdes}: cannot run classic ESP32 firmware: {why}"),
        };
        let cmd = (self.launcher)().map_err(fail)?;
        let transport = ProcessTransport::spawn(cmd).map_err(|e| fail(e.to_string()))?;
        let client = SidecarClient::connect(transport, "esp32", None).map_err(|e| fail(e.to_string()))?;
        let mut soc = Esp32Soc::new(client);
        if let Some(image) = self.image.take() {
            soc.load_image(image).map_err(|e| fail(e.to_string()))?;
        }
        let mut eng = Esp32Engine::new(&refdes, soc);
        for &link in &self.links {
            eng.link_pin(link);
        }
        for &(pin, level) in &self.inputs {
            eng.link_input(pin, level);
        }
        self.inner = Some(eng);
        Ok(())
    }
}

impl Engine for LazyEsp32Engine {
    fn name(&self) -> &str {
        &self.name
    }

    fn local_time(&self) -> SimTime {
        self.inner.as_ref().map_or(SimTime::ZERO, Engine::local_time)
    }

    fn is_quiescent(&self) -> bool {
        true
    }

    fn on_event(&mut self, ev: &Event, cx: &mut SyncCtx<'_>) -> Result<(), EngineError> {
        self.start()?;
        match &mut self.inner {
            Some(inner) => inner.on_event(ev, cx),
            None => Err(self.err(format!("{}: sidecar did not start", self.name))),
        }
    }

    fn advance_to(&mut self, limit: SimTime, cx: &mut SyncCtx<'_>) -> Result<SimTime, EngineError> {
        self.start()?;
        match &mut self.inner {
            Some(inner) => inner.advance_to(limit, cx),
            None => Err(self.err(format!("{}: sidecar did not start", self.name))),
        }
    }
}
