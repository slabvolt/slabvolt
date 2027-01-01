//! ESP32-C3 as an engine [`Component`] (RFC 0001 / design §3c).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use slabvolt_analog::devices::{Diode, Resistor, SourceValue, VoltageSource};
use slabvolt_analog::{AnalogEngine, Edge};
use slabvolt_component_api::{
    AttachCtx, Component, ComponentInfo, ElabCtx, ElabError, Health, PinKind, PinSpec, SolutionView,
};
use slabvolt_core::{Engine, SimTime};
use slabvolt_engine::{ComponentSpec, Firmware, Registry};
use slabvolt_firmware::ElfImage;

use crate::engine::{
    Esp32c3Engine, MAX_ENGINE_ID, PinLink, adc_request_code_for, adc_value_code, initial_input_level, input_code,
};
use crate::gpio::{GPIO_COUNT, PinOut, VIH_FRACTION, VIL_FRACTION};
use crate::pad::{
    LATCH_UP_TEST_A, VIH_MAX_ABOVE_VDD, VIL_MIN, add_pin_clamps, add_pin_drivers, clamp_names, hook_pin_for,
};
use crate::rom::{RomImage, boot_from_rom};
use crate::soc::Esp32c3;

/// Register `rust:esp32c3` ([`Esp32c3Component::from_spec`]).
pub fn register(reg: &mut Registry) {
    reg.register(
        "rust:esp32c3",
        Box::new(|spec: ComponentSpec<'_>| Ok(Box::new(Esp32c3Component::from_spec(spec)?) as Box<dyn Component>)),
    );
}

/// Register every built-in model: [`slabvolt_components::register_builtin`] over
/// `lib` at `corner` and `env`, then `rust:esp32c3`. The CLI and the desktop
/// share it, so a circuit file builds with the same models in both.
pub fn register_all(
    reg: &mut Registry,
    lib: std::sync::Arc<slabvolt_components::analog::Library>,
    corner: slabvolt_components::Corner,
    env: slabvolt_components::analog::Env,
) {
    slabvolt_components::register_builtin(reg, lib, corner, env);
    register(reg);
}

/// Supply current drawn from 3V3 (A) with the CPU running at 160 MHz:
/// ESP32-C3 Series Datasheet v2.5, Table 5-8 (Modem-sleep, Wi-Fi clock gated,
/// typical at 3.3 V and 25 °C), 23 mA with the peripheral clocks disabled and
/// 28 mA with all of them enabled. Firmware clocks only the peripherals it
/// uses, so the default is the 23 mA figure.
pub const QUIESCENT_A: f64 = 23e-3;

/// Supply current with the CPU idle (`wfi`) at 160 MHz: datasheet v2.5,
/// Table 5-8, 16 mA (peripheral clocks disabled; 21 mA with all enabled).
/// For firmware that sleeps in `wfi` between interrupts.
pub const QUIESCENT_WFI_A: f64 = 16e-3;

/// A pin over its input range warns again at most this often (simulated
/// time), so an I²C line pulled to 5 V does not warn on every bit.
pub const CLAMP_WARN_INTERVAL: SimTime = SimTime::from_ms(1000);

/// Port name for UART0 (TX/RX) that a UART console instrument can attach to.
pub const UART0_PORT: &str = "uart0";

/// How the component gets a running chip. The image is loaded (or the ROM
/// boot is run) when the component is built, so the pads start in the state
/// the firmware left them in.
pub enum BootImage {
    /// Direct ELF load ([`Esp32c3::load_elf`]).
    Elf(Vec<u8>),
    /// Mask ROM, espflash's second-stage bootloader, then the app from flash
    /// ([`crate::rom::boot_from_rom`]), until UART0 shows `ready_text`.
    Rom {
        /// Application image (`.bin`).
        app: Vec<u8>,
        /// Partition table.
        partitions: Vec<u8>,
        /// Mask ROM ELF bytes.
        rom: Vec<u8>,
        /// Second-stage bootloader ELF bytes.
        bootloader: Vec<u8>,
        /// UART text that marks the end of boot.
        ready_text: String,
    },
    /// An already booted chip (for example the desktop pre-boot cache). The
    /// circuit connects at the chip's current time ([`Self::origin`] of the
    /// session).
    Booted(Box<Esp32c3>),
}

impl std::fmt::Debug for BootImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Elf(b) => write!(f, "Elf({} bytes)", b.len()),
            Self::Rom { ready_text, .. } => write!(f, "Rom {{ ready_text: {ready_text:?} }}"),
            Self::Booted(_) => f.write_str("Booted(..)"),
        }
    }
}

impl BootImage {
    fn into_soc(self) -> Result<Esp32c3, ElabError> {
        match self {
            Self::Elf(bytes) => {
                let img = ElfImage::parse(&bytes).map_err(|e| ElabError::msg(e.to_string()))?;
                let mut soc = Esp32c3::new();
                soc.load_elf(&img).map_err(|e| ElabError::msg(e.to_string()))?;
                Ok(soc)
            }
            Self::Rom {
                app,
                partitions,
                rom,
                bootloader,
                ready_text,
            } => {
                let elf = ElfImage::parse(&rom).map_err(|e| ElabError::msg(format!("ROM ELF did not parse: {e}")))?;
                let rom = RomImage::from_elf(&elf).map_err(|e| ElabError::msg(format!("ROM image: {e}")))?;
                boot_from_rom(&rom, &bootloader, &app, &partitions, &ready_text).map_err(ElabError::msg)
            }
            Self::Booted(soc) => Ok(*soc),
        }
    }
}

/// ESP32-C3 chip component: supply pins, selected GPIOs, and an active CPU engine.
pub struct Esp32c3Component {
    info: ComponentInfo,
    /// The loaded or booted chip until [`Component::take_engine`] moves it
    /// into the CPU engine.
    soc: Option<Esp32c3>,
    /// GPIO numbers elaborated (from connected `GPIOn` pins).
    gpios: Vec<u8>,
    /// Pads that should take their level from the analog circuit (inputs).
    input_pins: Vec<u8>,
    /// Initial levels of the input pads, from the operating point (attach).
    input_levels: BTreeMap<u8, bool>,
    /// ADC pads among connected GPIOs (0–5).
    adc_pads: Vec<u8>,
    /// Kernel event target for pin/ADC events (set before [`Self::take_engine`]).
    analog_target: u32,
    /// This CPU's own kernel engine ID (set in [`Component::attach`], defaults to 0).
    cpu_engine_id: u32,
    /// Net name for 3V3 after elaborate.
    vdd_net: Option<String>,
    /// Net name for GND after elaborate.
    gnd_net: Option<String>,
    /// GPIO number → circuit net name, for ADC `sample_on` and input watches.
    gpio_nets: BTreeMap<u8, String>,
    /// Supply current drawn while running (A); 0 adds no load device.
    quiescent_a: f64,
    /// Per GPIO: when it last warned of an input outside its range, and
    /// whether the latch-up note was given.
    clamp_warned: BTreeMap<u8, (SimTime, bool)>,
    /// Unmodelled peripheral blocks firmware accessed, shared with the bus
    /// that runs in the CPU engine.
    unmodelled_blocks: Arc<Mutex<BTreeSet<u32>>>,
    /// Blocks already named in a [`Health::Warning`].
    unmodelled_reported: BTreeSet<u32>,
    /// Board this placement is, which decides header aliases and on-board parts.
    board: Board,
}

/// ESP32-C3 development boards that run on [`Esp32c3Component`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Board {
    /// Bare chip or module (`espressif.esp32-c3`).
    Chip,
    /// 16-pin ESP32-C3 SuperMini; blue LED on GPIO8, active low, through 5.1 kΩ.
    SuperMini,
    /// 30-pin Espressif ESP32-C3-DevKitM-1; header `TX`/`RX` are GPIO21/GPIO20.
    DevKitM1,
}

impl Board {
    fn of(part_id: &str) -> Self {
        match part_id {
            SUPERMINI_PART => Self::SuperMini,
            DEVKITM1_PART => Self::DevKitM1,
            _ => Self::Chip,
        }
    }

    fn is_board(self) -> bool {
        self != Self::Chip
    }
}

/// Part id of the ESP32-C3 SuperMini board.
pub const SUPERMINI_PART: &str = "generic.esp32-c3-supermini";
/// Part id of the Espressif ESP32-C3-DevKitM-1 board.
pub const DEVKITM1_PART: &str = "espressif.esp32-c3-devkitm-1";

/// Series resistor of the SuperMini's blue LED on GPIO8 (Ω), from the
/// board maker's schematic (LED through 5.1 kΩ to 3V3, lit when GPIO8 is low).
const SUPERMINI_LED_R: f64 = 5.1e3;

/// Output resistance of the boards' 3.3 V LDO model (Ω).
const LDO_ROUT: f64 = 1.0;
/// Regulated 3.3 V rail of the boards' LDO (V).
const LDO_VOUT: f64 = 3.3;

/// Chip pin name for a board header pin, or `None` for a pin the chip model
/// does not drive (the DevKitM-1 `RST` / CHIP_PU pin).
fn board_pin(board: Board, name: &str) -> Option<&str> {
    if !board.is_board() {
        return Some(name);
    }
    match name {
        "TX" => Some("GPIO21"),
        "RX" => Some("GPIO20"),
        "RST" | "EN" => None,
        other => Some(supply_base(other).unwrap_or(other)),
    }
}

/// `GND_3`, `3V3_2` and `5V_2` (repeated supply pins on a board header, which
/// must have unique names) name the same rail as `GND`, `3V3` and `5V`.
fn supply_base(name: &str) -> Option<&'static str> {
    let (base, n) = name.rsplit_once('_')?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match base {
        "GND" => Some("GND"),
        "3V3" => Some("3V3"),
        "5V" => Some("5V"),
        _ => None,
    }
}

fn pin_specs(refdes: &str, board: Board, pins: &[&str]) -> Result<Vec<PinSpec>, ElabError> {
    let mut specs = Vec::new();
    let mut saw_vdd = false;
    let mut saw_gnd = false;
    let mut saw_5v = false;
    for &raw in pins {
        let Some(name) = board_pin(board, raw) else {
            continue;
        };
        if specs.iter().any(|p: &PinSpec| p.name == name) {
            // Boards repeat GND, 3V3 and 5V on several header pins.
            saw_vdd |= name == "3V3";
            continue;
        }
        match name {
            "5V" if board.is_board() => {
                saw_5v = true;
                specs.push(PinSpec {
                    name: "5V".into(),
                    kind: PinKind::Power,
                });
            }
            "3V3" => {
                saw_vdd = true;
                specs.push(PinSpec {
                    name: "3V3".into(),
                    kind: PinKind::Power,
                });
            }
            "GND" => {
                saw_gnd = true;
                specs.push(PinSpec {
                    name: "GND".into(),
                    kind: PinKind::Ground,
                });
            }
            other => {
                let n = parse_gpio(other).ok_or_else(|| ElabError::msg(format!("{refdes}: unknown pin '{other}'")))?;
                if usize::from(n) >= GPIO_COUNT {
                    return Err(ElabError::msg(format!("{refdes}: GPIO{n} out of range")));
                }
                specs.push(PinSpec {
                    name: format!("GPIO{n}"),
                    kind: PinKind::Bidir,
                });
            }
        }
    }
    if !(saw_vdd || saw_5v) || !saw_gnd {
        return Err(ElabError::msg(format!(
            "{refdes}: Esp32c3Component needs 3V3 and GND pins"
        )));
    }
    // Supply pins first so `terminal_currents` can rely on the order.
    specs.sort_by_key(|p| match p.kind {
        PinKind::Power => 0,
        PinKind::Ground => 1,
        _ => 2,
    });
    Ok(specs)
}

impl Esp32c3Component {
    /// Place the chip as `refdes` with a direct-ELF image and the listed pins.
    ///
    /// `pins` must include `3V3` and `GND`, plus each `GPIOn` that is wired
    /// (only connected pins are declared — design §3c).
    pub fn with_elf(refdes: &str, elf: &[u8], pins: &[&str]) -> Result<Self, ElabError> {
        Self::with_boot(refdes, BootImage::Elf(elf.to_vec()), pins)
    }

    /// Place the chip as `refdes`, loading or booting `boot` now.
    pub fn with_boot(refdes: &str, boot: BootImage, pins: &[&str]) -> Result<Self, ElabError> {
        Self::with_board(refdes, boot, pins, Board::Chip)
    }

    fn with_board(refdes: &str, boot: BootImage, pins: &[&str], board: Board) -> Result<Self, ElabError> {
        let specs = pin_specs(refdes, board, pins)?;
        let mut soc = boot.into_soc().map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?;
        let unmodelled_blocks = Arc::new(Mutex::new(BTreeSet::new()));
        soc.bus.share_unmodelled_blocks(&unmodelled_blocks);
        Ok(Self {
            info: ComponentInfo {
                part_id: "espressif.esp32-c3".into(),
                refdes: refdes.to_owned(),
                pins: specs,
            },
            soc: Some(soc),
            gpios: Vec::new(),
            input_pins: Vec::new(),
            input_levels: BTreeMap::new(),
            adc_pads: Vec::new(),
            analog_target: 1,
            cpu_engine_id: 0,
            vdd_net: None,
            gnd_net: None,
            gpio_nets: BTreeMap::new(),
            quiescent_a: QUIESCENT_A,
            clamp_warned: BTreeMap::new(),
            unmodelled_blocks,
            unmodelled_reported: BTreeSet::new(),
            board,
        })
    }

    /// Build from a registry spec (model `rust:esp32c3`, E4b).
    ///
    /// Params: `quiescent_a` (A, default [`QUIESCENT_A`]; 0 adds no load),
    /// `inputs` (a list such as `["GPIO9"]`; each must be a connected pin) and
    /// `cpu_mhz` (reserved; must be 160).
    pub fn from_spec(mut spec: ComponentSpec<'_>) -> Result<Self, ElabError> {
        let refdes = spec.refdes;
        let boot = match spec.firmware.take() {
            None => return Err(ElabError::msg(format!("{refdes}: no firmware for the ESP32-C3"))),
            Some(Firmware::Elf(bytes)) => BootImage::Elf(bytes),
            Some(Firmware::Image(_)) => {
                return Err(ElabError::msg(format!(
                    "{refdes}: raw binary image boot is not supported on the ESP32-C3 (use direct or rom)"
                )));
            }
            Some(Firmware::Rom {
                app,
                partitions,
                rom,
                bootloader,
                ready_text,
            }) => BootImage::Rom {
                app,
                partitions,
                rom,
                bootloader,
                ready_text: ready_text
                    .ok_or_else(|| ElabError::msg(format!("{refdes}: a ROM boot needs a ready text")))?,
            },
            Some(Firmware::Booted(any)) => BootImage::Booted(
                any.downcast::<Esp32c3>()
                    .map_err(|_| ElabError::msg(format!("{refdes}: pre-booted firmware is not an ESP32-C3")))?,
            ),
        };
        if let Some(v) = spec.param("cpu_mhz") {
            let mhz = v
                .as_f64()
                .ok_or_else(|| ElabError::msg(format!("{refdes}: cpu_mhz must be a number")))?;
            if mhz != 160.0 {
                return Err(ElabError::msg(format!(
                    "{refdes}: cpu_mhz = {mhz} is not supported (only 160)"
                )));
            }
        }
        let quiescent_a = match spec.param("quiescent_a") {
            None => QUIESCENT_A,
            Some(v) => v
                .as_f64()
                .filter(|a| a.is_finite() && *a >= 0.0)
                .ok_or_else(|| ElabError::msg(format!("{refdes}: quiescent_a must be a number >= 0")))?,
        };
        let inputs: Vec<String> = match spec.param("inputs") {
            None => Vec::new(),
            Some(v) => v
                .as_str_list()
                .ok_or_else(|| ElabError::msg(format!("{refdes}: inputs must be a list of pin names")))?
                .into_iter()
                .map(str::to_owned)
                .collect(),
        };
        let pins: Vec<&str> = spec.pins.iter().map(String::as_str).collect();
        let mut chip = Self::with_board(refdes, boot, &pins, Board::of(spec.part_id))?;
        chip.info.part_id = spec.part_id.to_owned();
        chip.quiescent_a = quiescent_a;
        for name in &inputs {
            let n = parse_gpio(name)
                .filter(|n| chip.info.pins.iter().any(|p| parse_gpio(&p.name) == Some(*n)))
                .ok_or_else(|| ElabError::msg(format!("{refdes}: input '{name}' is not a connected GPIO pin")))?;
            chip.enable_input(n);
        }
        Ok(chip)
    }

    /// Supply current drawn while running (A).
    pub fn quiescent_a(&self) -> f64 {
        self.quiescent_a
    }

    /// Set the supply current drawn while running (A); 0 adds no load device.
    pub fn set_quiescent_a(&mut self, amps: f64) {
        self.quiescent_a = amps.max(0.0);
    }

    /// The chip before it moves into its engine (UART, pins, time).
    pub fn soc(&self) -> Option<&Esp32c3> {
        self.soc.as_ref()
    }

    /// Kernel id of the analog engine that receives pin/ADC events (default 1).
    pub fn set_analog_target(&mut self, target: u32) {
        self.analog_target = target;
    }

    /// Treat `pin` as a circuit-driven input (V_IH/V_IL watches + [`Esp32c3Engine::link_input`]).
    pub fn enable_input(&mut self, pin: u8) {
        if !self.input_pins.contains(&pin) {
            self.input_pins.push(pin);
        }
    }

    /// GPIO numbers that were connected at elaboration.
    pub fn connected_gpios(&self) -> &[u8] {
        &self.gpios
    }

    /// Net name for the chip's `3V3` pin after elaboration.
    pub fn vdd_net(&self) -> Option<&str> {
        self.vdd_net.as_deref()
    }

    /// Circuit net for a connected GPIO, after elaboration.
    pub fn gpio_net(&self, pin: u8) -> Option<&str> {
        self.gpio_nets.get(&pin).map(String::as_str)
    }

    /// UART0 port name for a serial console instrument.
    pub fn uart0_port(&self) -> &'static str {
        UART0_PORT
    }

    /// Wire GPIO pad codes into `analog` for every connected GPIO, namespaced by `cpu_target`.
    pub fn hook_gpio_outputs(&self, analog: &mut AnalogEngine, cpu_target: u32) {
        for &pin in &self.gpios {
            hook_pin_for(analog, cpu_target, &self.info.refdes, pin);
        }
    }

    /// Register V_IH / V_IL watches relative to this chip's `3V3` for enabled inputs.
    pub fn hook_gpio_inputs(&self, analog: &mut AnalogEngine, cpu_target: u32) -> Result<(), String> {
        let vdd = self
            .vdd_net
            .as_deref()
            .ok_or_else(|| "Esp32c3Component: not elaborated".to_owned())?;
        let vdd_sig = format!("v({vdd})");
        for &pin in &self.input_pins {
            let net = self
                .gpio_nets
                .get(&pin)
                .ok_or_else(|| format!("Esp32c3Component: GPIO{pin} not connected"))?;
            let sig = format!("v({net})");
            analog
                .watch_relative(
                    &sig,
                    &vdd_sig,
                    VIH_FRACTION,
                    Edge::Rising,
                    cpu_target,
                    input_code(pin, true),
                )
                .map_err(|e| e.to_string())?;
            analog
                .watch_relative(
                    &sig,
                    &vdd_sig,
                    VIL_FRACTION,
                    Edge::Falling,
                    cpu_target,
                    input_code(pin, false),
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Register ADC sample points for connected ADC pads (GPIO0–4 / pad 0–4, GPIO5 = ADC2),
    /// routing sample replies back to `cpu_target`.
    pub fn hook_adc(&self, analog: &mut AnalogEngine, cpu_target: u32) -> Result<(), String> {
        if cpu_target > MAX_ENGINE_ID {
            return Err(format!(
                "{}: CPU engine id {cpu_target} exceeds maximum {MAX_ENGINE_ID}",
                self.info.refdes
            ));
        }
        for &pad in &self.adc_pads {
            let Some(net) = self.gpio_nets.get(&pad) else {
                continue;
            };
            analog
                .sample_on(
                    adc_request_code_for(cpu_target, pad),
                    &format!("v({net})"),
                    cpu_target,
                    adc_value_code(pad),
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// One line per unmodelled peripheral block firmware accessed and not
    /// yet reported (each block is reported once).
    fn take_unmodelled_notes(&mut self) -> Vec<String> {
        let blocks: Vec<u32> = self
            .unmodelled_blocks
            .lock()
            .expect("unmodelled block set")
            .difference(&self.unmodelled_reported)
            .copied()
            .collect();
        let mut notes = Vec::new();
        for block in blocks {
            self.unmodelled_reported.insert(block);
            if let Some(name) = crate::bus::unmodelled_block_name(block) {
                notes.push(format!(
                    "{}: firmware accessed the {name} peripheral ({block:#010x}), which is not modelled; firmware waiting on it may hang",
                    self.info.refdes
                ));
            }
        }
        notes
    }

    /// Build the CPU engine with pin/ADC/input links aimed at [`Self::analog_target`].
    ///
    /// Thin wrapper kept for one release: [`Component::attach`] then
    /// [`Component::take_engine`] does the same through `Session`.
    pub fn build_engine(&mut self, analog: &AnalogEngine) -> Result<Esp32c3Engine, ElabError> {
        self.record_input_levels(|name| analog.value(name));
        self.make_engine()
            .ok_or_else(|| ElabError::msg("Esp32c3Component: firmware already consumed"))
    }

    fn record_input_levels(&mut self, value: impl Fn(&str) -> Option<f64>) {
        let Some(vdd_net) = &self.vdd_net else {
            return;
        };
        let vdd = value(&format!("v({vdd_net})")).unwrap_or(3.3);
        for &pin in &self.input_pins {
            let net = self.gpio_nets.get(&pin).map(String::as_str).unwrap_or("gnd");
            let v = value(&format!("v({net})")).unwrap_or(0.0);
            self.input_levels.insert(pin, initial_input_level(v, vdd.max(0.1)));
        }
    }

    fn make_engine(&mut self) -> Option<Esp32c3Engine> {
        let soc = self.soc.take()?;
        let mut eng = Esp32c3Engine::new(&self.info.refdes, soc);
        eng.set_engine_id(self.cpu_engine_id);
        for &pin in &self.gpios {
            eng.link_pin(PinLink {
                pin,
                target: self.analog_target,
            });
        }
        for &pad in &self.adc_pads {
            eng.link_adc(pad, self.analog_target);
        }
        for &pin in &self.input_pins {
            eng.link_input(pin, self.input_levels.get(&pin).copied().unwrap_or(false));
        }
        Some(eng)
    }
}

fn parse_gpio(name: &str) -> Option<u8> {
    name.strip_prefix("GPIO")
        .or_else(|| name.strip_prefix("gpio"))
        .and_then(|s| s.parse().ok())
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

impl Component for Esp32c3Component {
    fn info(&self) -> &ComponentInfo {
        &self.info
    }

    fn elaborate(&mut self, cx: &mut dyn ElabCtx) -> Result<(), ElabError> {
        let gnd = cx.pin_node("GND")?;
        let has_3v3 = self.info.pins.iter().any(|p| p.name == "3V3");
        let has_5v = self.info.pins.iter().any(|p| p.name == "5V");
        // A board powered only through its 5V pin runs from the on-board
        // 3.3 V LDO, whose output is an internal node.
        let vdd = if has_3v3 {
            cx.pin_node("3V3")?
        } else {
            cx.internal_node("3v3_ldo")
        };
        if has_5v {
            let vin = cx.pin_node("5V")?;
            let reg = cx.internal_node("ldo_out");
            let base = self.info.refdes.to_ascii_lowercase();
            cx.add_device(Box::new(VoltageSource::new(
                &format!("{base}_ldo"),
                reg,
                gnd,
                SourceValue::dc(LDO_VOUT),
            )))?;
            cx.add_device(Box::new(Resistor::new(&format!("{base}_ldo_rout"), reg, vdd, LDO_ROUT)))?;
            // The ideal source does not draw from 5V, so the board's load
            // is not reflected on the 5V pin.
            let _ = vin;
        }
        self.vdd_net = Some(net_of(cx.circuit_mut(), vdd));
        self.gnd_net = (gnd != 0).then(|| net_of(cx.circuit_mut(), gnd));
        self.gpios.clear();
        self.adc_pads.clear();
        self.gpio_nets.clear();

        let gpio_pins: Vec<(u8, String)> = self
            .info
            .pins
            .iter()
            .filter_map(|p| parse_gpio(&p.name).map(|n| (n, p.name.clone())))
            .collect();

        for (num, name) in gpio_pins {
            let gpio = cx.pin_node(&name)?;
            let net = net_of(cx.circuit_mut(), gpio);
            let initial = self.soc.as_ref().map_or(PinOut::HIZ, |soc| soc.pin(usize::from(num)));
            add_pin_drivers(cx.circuit_mut(), &self.info.refdes, num, gpio, vdd, gnd, initial)
                .map_err(ElabError::msg)?;
            add_pin_clamps(cx.circuit_mut(), &self.info.refdes, num, gpio, vdd, gnd).map_err(ElabError::msg)?;
            self.gpios.push(num);
            self.gpio_nets.insert(num, net);
            if num <= 5 {
                self.adc_pads.push(num);
            }
        }

        if self.board == Board::SuperMini {
            let gpio8 = if self.gpios.contains(&8) {
                cx.pin_node("GPIO8")?
            } else {
                let node = cx.internal_node("gpio8");
                let initial = self.soc.as_ref().map_or(PinOut::HIZ, |soc| soc.pin(8));
                add_pin_drivers(cx.circuit_mut(), &self.info.refdes, 8, node, vdd, gnd, initial)
                    .map_err(ElabError::msg)?;
                add_pin_clamps(cx.circuit_mut(), &self.info.refdes, 8, node, vdd, gnd).map_err(ElabError::msg)?;
                self.gpios.push(8);
                node
            };
            // Active-low blue LED: 3V3 -> 5.1 kΩ -> LED -> GPIO8.
            let anode = cx.internal_node("led_a");
            let base = self.info.refdes.to_ascii_lowercase();
            cx.add_device(Box::new(Resistor::new(
                &format!("{base}_led_r"),
                vdd,
                anode,
                SUPERMINI_LED_R,
            )))?;
            let led = crate::pad::clamp_model();
            cx.circuit_mut()
                .add(Diode::new(&format!("{base}_led"), anode, gpio8, led, 1.0, false))
                .map_err(|e| ElabError::msg(e.to_string()))?;
        }

        if self.quiescent_a > 0.0 {
            let r_iq = 3.3 / self.quiescent_a;
            let iq = format!("{}_iq", self.info.refdes.to_ascii_lowercase());
            cx.add_device(Box::new(Resistor::new(&iq, vdd, gnd, r_iq)))?;
        }
        Ok(())
    }

    fn attach(&mut self, cx: &mut dyn AttachCtx) -> Result<(), ElabError> {
        self.analog_target = cx.analog_id();
        let cpu = cx
            .own_engine_id()
            .ok_or_else(|| ElabError::msg(format!("{}: no engine id for the CPU", self.info.refdes)))?;
        if cpu > MAX_ENGINE_ID {
            return Err(ElabError::msg(format!(
                "{}: CPU engine id {cpu} exceeds maximum {MAX_ENGINE_ID}",
                self.info.refdes
            )));
        }
        self.cpu_engine_id = cpu;
        self.hook_gpio_outputs(cx.analog(), cpu);
        self.hook_gpio_inputs(cx.analog(), cpu).map_err(ElabError::msg)?;
        self.hook_adc(cx.analog(), cpu).map_err(ElabError::msg)?;
        self.record_input_levels(|name| cx.op_value(name));
        if let Some(soc) = &self.soc {
            let t = soc.hart.local_time();
            if t > SimTime::ZERO {
                cx.set_origin(t);
            }
        }
        Ok(())
    }

    fn has_engine(&self) -> bool {
        self.soc.is_some()
    }

    fn terminal_currents(&self, view: &dyn SolutionView, out: &mut [f64]) {
        out.fill(0.0);
        if out.len() < 2 {
            return;
        }
        let Some(vdd) = &self.vdd_net else {
            return;
        };
        let v_vdd = view.value(&format!("v({vdd})")).unwrap_or(0.0);
        let v_gnd = self
            .gnd_net
            .as_ref()
            .and_then(|n| view.value(&format!("v({n})")))
            .unwrap_or(0.0);
        let i_q = (v_vdd - v_gnd) * self.quiescent_a / 3.3;
        // Each GPIO pad is a high-side leg from 3V3 and a low-side leg to
        // GND (`pad::add_pin_drivers`); a driver's probe `i(name)` is the
        // current out of its first terminal, so the leg currents are
        // `-i(hs)` (3V3 into the pad) and `-i(ls)` (the pad into GND).
        // A pad sourcing an LED draws that current through 3V3, and a pad
        // sinking one returns it through GND.
        // The ESD clamps (`pad::add_pin_clamps`) carry current from the
        // pin out of 3V3 (above the rail) and from GND out of the pin
        // (below ground); `i(name)` is anode to cathode.
        let mut from_vdd = i_q;
        let mut to_gnd = i_q;
        // Pin order follows `info.pins`: 3V3 first, then GND, then GPIOs.
        for (k, pin) in self.info.pins.iter().enumerate().skip(2) {
            let Some(num) = parse_gpio(&pin.name) else { continue };
            let (hs, ls) = crate::pad::pin_driver_names(&self.info.refdes, num);
            let (esd_vdd, esd_gnd) = clamp_names(&self.info.refdes, num);
            let leg = |name: &str| view.value(&format!("i({name})")).map_or(0.0, |i| -i);
            let (up, down) = (leg(&hs), leg(&ls));
            let (c_up, c_down) = (-leg(&esd_vdd), -leg(&esd_gnd));
            from_vdd += up - c_up;
            to_gnd += down - c_down;
            if let Some(slot) = out.get_mut(k) {
                // Into the pin from the wire: what the pad sinks less what it
                // sources, plus what the clamps take.
                *slot = down - up + c_up - c_down;
            }
        }
        out[0] = from_vdd;
        out[1] = -to_gnd;
    }

    /// An input outside VIL min to VIH max (datasheet v2.5, Table 5-4) is a
    /// warning naming the pin, its voltage and the clamp current (one line
    /// per pin); again at
    /// most every [`CLAMP_WARN_INTERVAL`] per pin, and once more if the
    /// current passes the ±200 mA latch-up test current. Never an error.
    ///
    /// Also reports, once per block, each unmodelled peripheral block
    /// firmware accessed (see [`crate::bus::unmodelled_block_name`]).
    fn commit(&mut self, view: &dyn SolutionView, t: SimTime) -> Health {
        let mut notes = self.take_unmodelled_notes();
        let Some(vdd_net) = &self.vdd_net else {
            return health(notes);
        };
        let Some(vdd) = view.value(&format!("v({vdd_net})")) else {
            return health(notes);
        };
        let gnd = self
            .gnd_net
            .as_ref()
            .and_then(|n| view.value(&format!("v({n})")))
            .unwrap_or(0.0);
        for &num in &self.gpios {
            let Some(net) = self.gpio_nets.get(&num) else { continue };
            let Some(v) = view.value(&format!("v({net})")) else {
                continue;
            };
            let (esd_vdd, esd_gnd) = clamp_names(&self.info.refdes, num);
            let (hi, lo) = (vdd + VIH_MAX_ABOVE_VDD, gnd + VIL_MIN);
            let (i, side) = if v > hi {
                let i = view.value(&format!("i({esd_vdd})")).unwrap_or(0.0);
                (
                    i,
                    format!("exceeds the ESP32-C3's maximum input of VDD + {VIH_MAX_ABOVE_VDD} V = {hi:.2} V"),
                )
            } else if v < lo {
                let i = view.value(&format!("i({esd_gnd})")).unwrap_or(0.0);
                (i, format!("is below the ESP32-C3's minimum input of {VIL_MIN} V"))
            } else {
                continue;
            };
            let refdes = &self.info.refdes;
            let into = if v > hi {
                "into the clamp to 3V3"
            } else {
                "out through the clamp from GND"
            };
            let (last, latch_noted) = self
                .clamp_warned
                .get(&num)
                .copied()
                .map_or((None, false), |(at, l)| (Some(at), l));
            let due = last.is_none_or(|at| t.0.saturating_sub(at.0) >= CLAMP_WARN_INTERVAL.0);
            let latch = i.abs() > LATCH_UP_TEST_A && !latch_noted;
            if due || latch {
                notes.push(format!(
                    "{refdes} GPIO{num}: {v:.2} V {side} (datasheet Table 5-4); {} {into}",
                    format_current(i.abs())
                ));
                if i.abs() > LATCH_UP_TEST_A {
                    notes.push(format!(
                        "{refdes} GPIO{num}: the clamp current is above the 200 mA latch-up test current (datasheet Table 5-11)"
                    ));
                }
                let at = if due { t } else { last.unwrap_or(t) };
                self.clamp_warned
                    .insert(num, (at, latch_noted || i.abs() > LATCH_UP_TEST_A));
            }
        }
        health(notes)
    }

    fn take_engine(&mut self) -> Option<Box<dyn Engine>> {
        // Input levels come from `attach` (or `build_engine`); without them
        // inputs start low.
        self.make_engine().map(|e| Box::new(e) as Box<dyn Engine>)
    }
}

fn health(notes: Vec<String>) -> Health {
    if notes.is_empty() {
        Health::Ok
    } else {
        Health::Warning(notes.join("\n"))
    }
}

/// A current for a warning: µA below 1 mA, else mA.
fn format_current(i: f64) -> String {
    if i < 1e-3 {
        format!("{:.0} µA", i * 1e6)
    } else {
        format!("{:.2} mA", i * 1e3)
    }
}
