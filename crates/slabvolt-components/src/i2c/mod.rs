//! I²C at both simulation levels (roadmap B1, RFC 0002,
//! `docs/design/buses.md` §4a), against NXP UM10204 Rev. 7.0.
//!
//! - [`I2cBus`] is the transaction-level router: scripted [`I2cOp`]s go
//!   straight to the targets' [`I2cTarget`] models.
//! - At the pin level the same models sit behind [`phy::TargetPhy`], and a
//!   script runs on [`phy::ControllerCore`]. Their pads are real open-drain
//!   stages in the analog solver ([`OpenDrainPad`]): a switch to ground and
//!   the pin capacitance, released to a high impedance. The pull-ups and the
//!   bus wiring capacitance are ordinary parts on the nets, so wired-AND,
//!   the RC rise time, slow edges and clock stretching come from the
//!   solver, and every input decides its level with the Table 10 thresholds
//!   (high above 0.7 VDD, low below 0.3 VDD, held in between).
//! - [`I2cMonitor`] watches both lines at 0.3 VDD and 0.7 VDD: it records
//!   the edges (for the decoder in `slabvolt-instruments`) and measures every
//!   rise and fall time against the Table 11 limits.
//!
//! The scripted controller and [`I2cRegisterFile`] are test devices that
//! just meet UM10204 (VOL = 0.4 V at 3 mA, Ci = 10 pF); they model no
//! particular datasheet part.

pub mod bme280;
pub mod eeprom;
pub mod gy_bme280;
pub mod mpu6050;
pub mod phy;

use std::sync::{Arc, Mutex};

use slabvolt_analog::AnalogEngine;
use slabvolt_analog::devices::{Capacitor, PinDriver};
use slabvolt_analog::engine::{Edge, SetParam};
use slabvolt_component_api::bus::BusPort;
use slabvolt_component_api::bus::i2c::{
    CI_MAX, I2cEvent, I2cLine, I2cMode, I2cOp, I2cTarget, VIH_FRACTION, VIL_FRACTION, VOL_MAX,
};
use slabvolt_component_api::{
    AttachCtx, Component, ComponentInfo, ElabCtx, ElabError, Health, PinKind, PinSpec, SolutionView,
};
use slabvolt_core::{Engine, EngineError, Event, SimTime, SyncCtx};

use phy::{ControllerCore, ControllerTiming, TargetPhy, Wake};

// ---------------------------------------------------------------------------
// Transaction level
// ---------------------------------------------------------------------------

/// The transaction-level router: runs [`I2cOp`]s against its targets with
/// the same bus semantics as the pin level. Every target whose address
/// matches is selected, and the open-drain bus ANDs what they send (a 0
/// from any of them wins), as two parts on one address would on a real bus.
#[derive(Default)]
pub struct I2cBus {
    targets: Vec<Box<dyn I2cTarget>>,
}

impl I2cBus {
    /// An empty bus.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a target.
    pub fn add(&mut self, target: Box<dyn I2cTarget>) {
        self.targets.push(target);
    }

    /// Set the bus time on every target ([`I2cTarget::at`]): the router
    /// itself has no clock, so a time-dependent model (an EEPROM write
    /// cycle) sees time pass only through this.
    pub fn at(&mut self, now: SimTime) {
        for t in &mut self.targets {
            t.at(now);
        }
    }

    /// The targets, in the order added.
    pub fn targets(&self) -> &[Box<dyn I2cTarget>] {
        &self.targets
    }

    fn address(&mut self, addr: u8, read: bool, sel: &mut Vec<usize>) -> bool {
        sel.clear();
        let mut ack = false;
        for (i, t) in self.targets.iter_mut().enumerate() {
            if t.responds_to(addr) {
                sel.push(i);
                ack |= t.addressed(read);
            }
        }
        ack
    }

    /// Run `ops` in order and return the traffic, as the pin-level
    /// controller would log it (a NACK ends the transaction with STOP).
    pub fn run(&mut self, ops: &[I2cOp]) -> Vec<I2cEvent> {
        let mut out = Vec::new();
        let mut sel = Vec::new();
        for op in ops {
            let (addr, data, len): (u8, &[u8], Option<usize>) = match op {
                I2cOp::Write { addr, data } => (*addr, data, None),
                I2cOp::Read { addr, len } => (*addr, &[], Some(*len)),
                I2cOp::WriteRead { addr, data, len } => (*addr, data, Some(*len)),
            };
            out.push(I2cEvent::Start { repeated: false });
            let read_only = matches!(op, I2cOp::Read { .. });
            'txn: {
                if !read_only {
                    let ack = self.address(addr, false, &mut sel);
                    out.push(I2cEvent::Address { addr, read: false, ack });
                    if !ack {
                        break 'txn;
                    }
                    for &byte in data {
                        let mut ack = false;
                        for &i in &sel {
                            ack |= self.targets[i].write(byte);
                        }
                        out.push(I2cEvent::Data { byte, ack });
                        if !ack {
                            break 'txn;
                        }
                    }
                }
                if let Some(len) = len {
                    if !read_only {
                        out.push(I2cEvent::Start { repeated: true });
                    }
                    let ack = self.address(addr, true, &mut sel);
                    out.push(I2cEvent::Address { addr, read: true, ack });
                    if !ack {
                        break 'txn;
                    }
                    for k in 0..len {
                        let mut byte = 0xff;
                        for &i in &sel {
                            byte &= self.targets[i].read();
                        }
                        let ack = k + 1 < len;
                        for &i in &sel {
                            self.targets[i].read_acked(ack);
                        }
                        out.push(I2cEvent::Data { byte, ack });
                    }
                }
            }
            for &i in &sel {
                self.targets[i].stop();
            }
            sel.clear();
            out.push(I2cEvent::Stop);
        }
        out
    }
}

/// A generic register-file target for tests: the first byte written after
/// the address sets the register pointer, later bytes are stored, reads
/// return the pointed register, and the pointer increments (wrapping) after
/// each data byte. A common pattern (EEPROMs, many sensors); this is not a
/// fit to any one datasheet part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct I2cRegisterFile {
    addr: u8,
    regs: Vec<u8>,
    ptr: usize,
    expect_pointer: bool,
}

impl I2cRegisterFile {
    /// `size` registers (at least one), all zero, at 7-bit `addr`.
    pub fn new(addr: u8, size: usize) -> Self {
        Self {
            addr,
            regs: vec![0; size.max(1)],
            ptr: 0,
            expect_pointer: false,
        }
    }

    /// The registers.
    pub fn regs(&self) -> &[u8] {
        &self.regs
    }

    /// The 7-bit address.
    pub fn addr(&self) -> u8 {
        self.addr
    }

    fn step(&mut self) {
        self.ptr = (self.ptr + 1) % self.regs.len();
    }
}

impl I2cTarget for I2cRegisterFile {
    fn responds_to(&self, addr: u8) -> bool {
        addr == self.addr
    }
    fn addressed(&mut self, read: bool) -> bool {
        self.expect_pointer = !read;
        true
    }
    fn write(&mut self, byte: u8) -> bool {
        if self.expect_pointer {
            self.ptr = usize::from(byte) % self.regs.len();
            self.expect_pointer = false;
        } else {
            self.regs[self.ptr] = byte;
            self.step();
        }
        true
    }
    fn read(&mut self) -> u8 {
        let b = self.regs[self.ptr];
        self.step();
        b
    }
}

// ---------------------------------------------------------------------------
// Pin level: shared pad and pin plumbing
// ---------------------------------------------------------------------------

/// An open-drain I/O pad (UM10204 §3.1.1): an n-channel switch to ground
/// with on-resistance `r_on`, released to [`PinDriver::HI_Z`], and the pin
/// capacitance `c_pin`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpenDrainPad {
    /// On-resistance (Ω) when sinking.
    pub r_on: f64,
    /// Pin capacitance to ground (F).
    pub c_pin: f64,
}

impl OpenDrainPad {
    /// A pad that just meets Table 10 in `mode`: VOL(max) 0.4 V at IOL
    /// (133 Ω at 3 mA, 20 Ω at 20 mA for Fast-mode Plus) and Ci(max) 10 pF.
    pub fn um10204_limit(mode: I2cMode) -> Self {
        Self {
            r_on: VOL_MAX / mode.iol(),
            c_pin: CI_MAX,
        }
    }
}

const LINES: [I2cLine; 2] = [I2cLine::Sda, I2cLine::Scl];

fn pins(sda_scl_kind: PinKind) -> Vec<PinSpec> {
    [
        ("SDA", sda_scl_kind),
        ("SCL", sda_scl_kind),
        ("VDD", PinKind::Power),
        ("GND", PinKind::Ground),
    ]
    .into_iter()
    .map(|(name, kind)| PinSpec {
        name: name.into(),
        kind,
    })
    .collect()
}

fn info(part_id: &str, refdes: &str, kind: PinKind) -> ComponentInfo {
    ComponentInfo {
        part_id: part_id.into(),
        refdes: refdes.to_owned(),
        pins: pins(kind),
    }
}

/// Net names of SDA, SCL and VDD, read at elaboration.
#[derive(Debug, Clone, Default)]
struct Nets {
    line: [String; 2],
    vdd: String,
}

impl Nets {
    fn read(cx: &mut dyn ElabCtx) -> Result<Self, ElabError> {
        Self::read_with(cx, "VDD")
    }

    /// As [`Self::read`] with the supply on pin `vdd` (a datasheet name such
    /// as `VCC`).
    fn read_with(cx: &mut dyn ElabCtx, vdd: &str) -> Result<Self, ElabError> {
        Self::read_pins(cx, "SDA", "SCL", vdd)
    }

    /// As [`Self::read`] with the datasheet's pin names for data, clock and
    /// the interface supply (such as `SDI`, `SCK` and `VDDIO`).
    fn read_pins(cx: &mut dyn ElabCtx, sda: &str, scl: &str, vdd: &str) -> Result<Self, ElabError> {
        let mut n = Self::default();
        for (k, pin) in [sda, scl].into_iter().enumerate() {
            let v = cx.pin_node(pin)?;
            n.line[k] = crate::net_name(cx.circuit_mut(), v);
        }
        let v = cx.pin_node(vdd)?;
        n.vdd = crate::net_name(cx.circuit_mut(), v);
        Ok(n)
    }

    fn signal(&self, line: I2cLine) -> String {
        format!("v({})", self.line[line as usize])
    }
}

fn is_ground(net: &str) -> bool {
    net == "gnd" || net == "0"
}

/// Add the open-drain stage and pin capacitance on SDA and SCL.
fn add_pads(cx: &mut dyn ElabCtx, name: &str, pad: OpenDrainPad, lines: &[I2cLine]) -> Result<(), ElabError> {
    let gnd = cx.pin_node("GND")?;
    for &line in lines {
        let node = cx.pin_node(line.as_str())?;
        let tag = line.as_str().to_ascii_lowercase();
        cx.add_device(Box::new(PinDriver::new(
            &format!("{name}.{tag}_od"),
            node,
            gnd,
            0.0,
            PinDriver::HI_Z,
        )))?;
        cx.add_device(Box::new(Capacitor::new(
            &format!("{name}.{tag}_ci"),
            node,
            gnd,
            pad.c_pin,
            None,
        )))?;
    }
    Ok(())
}

/// Analog action code: bit 30 (clear of the ESP32-C3 pad codes, bits 0 to
/// 17 and 31), the engine id in bits 23:16, bit 12 for "I²C pad", the line
/// in bit 1 and sink in bit 0.
fn pad_code(engine: u32, line: I2cLine, sink: bool) -> u32 {
    (1 << 30) | ((engine & 0xff) << 16) | (1 << 12) | ((line as u32) << 1) | u32::from(sink)
}

/// Watch codes for the input buffers: `(line << 1) | high`.
fn level_code(line: I2cLine, high: bool) -> u32 {
    ((line as u32) << 1) | u32::from(high)
}

fn decode_level(code: u32) -> Option<(I2cLine, bool)> {
    let line = match code >> 1 {
        0 => I2cLine::Sda,
        1 => I2cLine::Scl,
        _ => return None,
    };
    Some((line, code & 1 != 0))
}

/// Timer codes: bit 29, then the epoch.
const TIMER: u32 = 1 << 29;
/// Stuck-bus timeout codes: bit 28, then the epoch.
const TIMEOUT: u32 = 1 << 28;
const GEN_MASK: u32 = 0xffff;

/// Map the pad codes to `r` changes, watch both lines with the Table 10
/// thresholds against VDD, and return the initial (SCL, SDA) levels.
fn attach_pads(
    cx: &mut dyn AttachCtx,
    refdes: &str,
    name: &str,
    nets: &Nets,
    pad: OpenDrainPad,
    drives: bool,
) -> Result<(u32, u32, bool, bool), ElabError> {
    attach_pads_at(cx, refdes, name, nets, pad, drives, (VIL_FRACTION, VIH_FRACTION))
}

/// As [`attach_pads`] with the part's own input thresholds as fractions of
/// its supply, `(VIL, VIH)`.
fn attach_pads_at(
    cx: &mut dyn AttachCtx,
    refdes: &str,
    name: &str,
    nets: &Nets,
    pad: OpenDrainPad,
    drives: bool,
    (vil, vih): (f64, f64),
) -> Result<(u32, u32, bool, bool), ElabError> {
    let id = cx
        .own_engine_id()
        .ok_or_else(|| ElabError::msg(format!("{refdes}: no engine id for the I²C front end")))?;
    let analog_id = cx.analog_id();
    if is_ground(&nets.vdd) {
        return Err(ElabError::msg(format!(
            "{refdes}: VDD is on ground; I²C needs a supply for its input thresholds"
        )));
    }
    let vdd = cx.op_value(&format!("v({})", nets.vdd)).unwrap_or(0.0);
    let mut level = [true; 2];
    for line in LINES {
        let v = cx.op_value(&nets.signal(line)).unwrap_or(0.0);
        level[line as usize] = v > 0.5 * vdd;
    }
    let reference = format!("v({})", nets.vdd);
    let analog: &mut AnalogEngine = cx.analog();
    for line in LINES {
        let signal = nets.signal(line);
        for (edge, fraction, high) in [(Edge::Rising, vih, true), (Edge::Falling, vil, false)] {
            analog
                .watch_relative(&signal, &reference, fraction, edge, id, level_code(line, high))
                .map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?;
        }
        if drives {
            let tag = line.as_str().to_ascii_lowercase();
            for sink in [false, true] {
                analog.on_code(
                    pad_code(id, line, sink),
                    vec![SetParam {
                        device: format!("{name}.{tag}_od"),
                        param: "r".into(),
                        value: if sink { pad.r_on } else { PinDriver::HI_Z },
                    }],
                );
            }
        }
    }
    Ok((
        id,
        analog_id,
        level[I2cLine::Scl as usize],
        level[I2cLine::Sda as usize],
    ))
}

fn secs(t: SimTime) -> f64 {
    t.as_secs_f64()
}

// ---------------------------------------------------------------------------
// Scripted controller
// ---------------------------------------------------------------------------

/// What a [`I2cScriptedController`] did, shared with its engine.
#[derive(Debug, Clone, Default)]
pub struct ControllerLog {
    /// Traffic as the controller saw it.
    pub events: Vec<I2cEvent>,
    /// Faults, each naming the part.
    pub errors: Vec<String>,
    /// Whether the script has finished (or aborted).
    pub done: bool,
}

struct ControllerEngine {
    name: String,
    time: SimTime,
    id: u32,
    analog: u32,
    start: SimTime,
    started: bool,
    epoch: u32,
    core: ControllerCore,
    log: Arc<Mutex<ControllerLog>>,
}

impl ControllerEngine {
    fn apply(&mut self, at: SimTime, step: phy::Step, cx: &mut SyncCtx<'_>) {
        for (line, sink) in step.drives {
            cx.schedule(at, self.analog, pad_code(self.id, line, sink));
        }
        self.epoch = (self.epoch + 1) & GEN_MASK;
        match step.wake {
            Wake::At(t) => cx.schedule(SimTime::from_secs_f64(t).max(at), self.id, TIMER | self.epoch),
            Wake::Line { deadline, .. } => {
                cx.schedule(SimTime::from_secs_f64(deadline).max(at), self.id, TIMEOUT | self.epoch)
            }
            Wake::Done => {}
        }
        let mut log = self.log.lock().expect("i2c controller log");
        log.events.clone_from(&self.core.events);
        log.errors.clone_from(&self.core.errors);
        log.done = !self.core.busy();
    }
}

impl Engine for ControllerEngine {
    fn name(&self) -> &str {
        &self.name
    }
    fn local_time(&self) -> SimTime {
        self.time
    }
    fn advance_to(&mut self, limit: SimTime, cx: &mut SyncCtx<'_>) -> Result<SimTime, EngineError> {
        if !self.started {
            self.started = true;
            let at = self.start.max(cx.now());
            cx.schedule(at, self.id, TIMER | self.epoch);
        }
        self.time = self.time.max(limit);
        Ok(limit)
    }
    fn is_quiescent(&self) -> bool {
        true
    }
    fn on_event(&mut self, ev: &Event, cx: &mut SyncCtx<'_>) -> Result<(), EngineError> {
        let now = secs(ev.at);
        if ev.code & TIMER != 0 {
            if ev.code & GEN_MASK == self.epoch {
                let step = self.core.run(now);
                self.apply(ev.at, step, cx);
            }
        } else if ev.code & TIMEOUT != 0 {
            if ev.code & GEN_MASK == self.epoch {
                let step = self.core.timeout(now);
                self.apply(ev.at, step, cx);
            }
        } else if let Some((line, high)) = decode_level(ev.code)
            && self.core.line(line, high)
        {
            let step = self.core.run(now);
            self.apply(ev.at, step, cx);
        }
        Ok(())
    }
}

/// A scripted I²C controller on real open-drain pads: it runs its
/// [`I2cOp`]s once, from `start`, at `clock_hz` (never faster than the
/// mode's Table 11 minimums), waiting for SCL to be seen high before timing
/// the high period (UM10204 §3.1.7, so slow rises and clock stretching
/// lengthen the bit as on a real bus).
pub struct I2cScriptedController {
    info: ComponentInfo,
    pad: OpenDrainPad,
    timing: ControllerTiming,
    ops: Vec<I2cOp>,
    start: SimTime,
    stuck_timeout: f64,
    nets: Nets,
    log: Arc<Mutex<ControllerLog>>,
    engine: Option<ControllerEngine>,
    reported: usize,
}

impl I2cScriptedController {
    /// Controller `refdes` in `mode` at `clock_hz` with a UM10204-limit pad.
    pub fn new(refdes: &str, mode: I2cMode, clock_hz: f64, ops: Vec<I2cOp>) -> Self {
        Self {
            info: info("test.i2c-controller", refdes, PinKind::Bidir),
            pad: OpenDrainPad::um10204_limit(mode),
            timing: ControllerTiming::new(mode, clock_hz, 300e-9),
            ops,
            start: SimTime::from_us(10),
            stuck_timeout: 1e-3,
            nets: Nets::default(),
            log: Arc::new(Mutex::new(ControllerLog::default())),
            engine: None,
            reported: 0,
        }
    }

    /// Use `pad` instead of the UM10204-limit pad.
    pub fn with_pad(mut self, pad: OpenDrainPad) -> Self {
        self.pad = pad;
        self
    }

    /// Start the script at `t` (default 10 µs).
    pub fn with_start(mut self, t: SimTime) -> Self {
        self.start = t;
        self
    }

    /// The log (shared with the running engine).
    pub fn log(&self) -> Arc<Mutex<ControllerLog>> {
        Arc::clone(&self.log)
    }
}

impl Component for I2cScriptedController {
    fn info(&self) -> &ComponentInfo {
        &self.info
    }
    fn bus_ports(&self) -> Vec<BusPort> {
        vec![BusPort::i2c("i2c", "SDA", "SCL")]
    }
    fn elaborate(&mut self, cx: &mut dyn ElabCtx) -> Result<(), ElabError> {
        self.nets = Nets::read(cx)?;
        let name = self.info.refdes.to_ascii_lowercase();
        add_pads(cx, &name, self.pad, &LINES)
    }
    fn attach(&mut self, cx: &mut dyn AttachCtx) -> Result<(), ElabError> {
        let refdes = self.info.refdes.clone();
        let name = refdes.to_ascii_lowercase();
        let (id, analog, scl, sda) = attach_pads(cx, &refdes, &name, &self.nets, self.pad, true)?;
        let mut core = ControllerCore::new(&refdes, self.timing, self.stuck_timeout);
        core.set_levels(scl, sda);
        for op in &self.ops {
            core.push(op);
        }
        self.engine = Some(ControllerEngine {
            name: format!("{refdes} I2C controller"),
            time: SimTime::ZERO,
            id,
            analog,
            start: self.start,
            started: false,
            epoch: 0,
            core,
            log: Arc::clone(&self.log),
        });
        Ok(())
    }
    fn has_engine(&self) -> bool {
        true
    }
    fn take_engine(&mut self) -> Option<Box<dyn Engine>> {
        self.engine.take().map(|e| Box::new(e) as Box<dyn Engine>)
    }
    fn commit(&mut self, _view: &dyn SolutionView, _t: SimTime) -> Health {
        let log = self.log.lock().expect("i2c controller log");
        if log.errors.len() > self.reported {
            self.reported = log.errors.len();
            return Health::Warning(log.errors.last().cloned().unwrap_or_default());
        }
        Health::Ok
    }
    fn terminal_currents(&self, _view: &dyn SolutionView, out: &mut [f64]) {
        out.fill(0.0);
    }
    fn reports_terminal_currents(&self) -> bool {
        false
    }
    fn readings(&self, _view: &dyn SolutionView, out: &mut Vec<(String, f64)>) {
        let log = self.log.lock().expect("i2c controller log");
        out.push(("events".into(), log.events.len() as f64));
        out.push(("errors".into(), log.errors.len() as f64));
    }
}

// ---------------------------------------------------------------------------
// Target front end
// ---------------------------------------------------------------------------

struct TargetEngine {
    name: String,
    time: SimTime,
    id: u32,
    analog: u32,
    t_vd: SimTime,
    phy: TargetPhy,
    device: Arc<Mutex<Box<dyn I2cTarget>>>,
}

impl Engine for TargetEngine {
    fn name(&self) -> &str {
        &self.name
    }
    fn local_time(&self) -> SimTime {
        self.time
    }
    fn advance_to(&mut self, limit: SimTime, _cx: &mut SyncCtx<'_>) -> Result<SimTime, EngineError> {
        self.time = self.time.max(limit);
        Ok(limit)
    }
    fn is_quiescent(&self) -> bool {
        true
    }
    fn on_event(&mut self, ev: &Event, cx: &mut SyncCtx<'_>) -> Result<(), EngineError> {
        if let Some((line, high)) = decode_level(ev.code) {
            let mut dev = self.device.lock().expect("i2c target");
            dev.at(ev.at);
            if let Some(sink) = self.phy.line(line, high, dev.as_mut()) {
                // SDA changes tVD after SCL low (the output stage's delay).
                cx.schedule(
                    ev.at.saturating_add(self.t_vd),
                    self.analog,
                    pad_code(self.id, I2cLine::Sda, sink),
                );
            }
        }
        Ok(())
    }
}

/// A pin-level I²C target: a [`TargetPhy`] in front of any [`I2cTarget`]
/// model, on an open-drain SDA pad and an input-only SCL (the pin
/// capacitance is on both; this front end never stretches the clock).
pub struct I2cPinTarget {
    info: ComponentInfo,
    pad: OpenDrainPad,
    t_vd: SimTime,
    nets: Nets,
    device: Arc<Mutex<Box<dyn I2cTarget>>>,
    engine: Option<TargetEngine>,
}

impl I2cPinTarget {
    /// Target `refdes` running `device`, with a UM10204-limit pad in `mode`
    /// and SDA valid 100 ns after SCL falls below VIL.
    pub fn new(refdes: &str, mode: I2cMode, device: Box<dyn I2cTarget>) -> Self {
        Self {
            info: info("test.i2c-target", refdes, PinKind::Bidir),
            pad: OpenDrainPad::um10204_limit(mode),
            t_vd: SimTime::from_ns(100),
            nets: Nets::default(),
            device: Arc::new(Mutex::new(device)),
            engine: None,
        }
    }

    /// The protocol model (shared with the running engine).
    pub fn device(&self) -> Arc<Mutex<Box<dyn I2cTarget>>> {
        Arc::clone(&self.device)
    }
}

impl Component for I2cPinTarget {
    fn info(&self) -> &ComponentInfo {
        &self.info
    }
    fn bus_ports(&self) -> Vec<BusPort> {
        vec![BusPort::i2c("i2c", "SDA", "SCL")]
    }
    fn elaborate(&mut self, cx: &mut dyn ElabCtx) -> Result<(), ElabError> {
        self.nets = Nets::read(cx)?;
        let name = self.info.refdes.to_ascii_lowercase();
        add_pads(cx, &name, self.pad, &[I2cLine::Sda])?;
        // SCL is an input here: its pin capacitance only.
        let gnd = cx.pin_node("GND")?;
        let scl = cx.pin_node("SCL")?;
        cx.add_device(Box::new(Capacitor::new(
            &format!("{name}.scl_ci"),
            scl,
            gnd,
            self.pad.c_pin,
            None,
        )))?;
        Ok(())
    }
    fn attach(&mut self, cx: &mut dyn AttachCtx) -> Result<(), ElabError> {
        let refdes = self.info.refdes.clone();
        let name = refdes.to_ascii_lowercase();
        let (id, analog, scl, sda) = attach_pads(cx, &refdes, &name, &self.nets, self.pad, false)?;
        let analog_engine: &mut AnalogEngine = cx.analog();
        for sink in [false, true] {
            analog_engine.on_code(
                pad_code(id, I2cLine::Sda, sink),
                vec![SetParam {
                    device: format!("{name}.sda_od"),
                    param: "r".into(),
                    value: if sink { self.pad.r_on } else { PinDriver::HI_Z },
                }],
            );
        }
        self.engine = Some(TargetEngine {
            name: format!("{refdes} I2C target"),
            time: SimTime::ZERO,
            id,
            analog,
            t_vd: self.t_vd,
            phy: TargetPhy::new(scl, sda),
            device: Arc::clone(&self.device),
        });
        Ok(())
    }
    fn has_engine(&self) -> bool {
        true
    }
    fn take_engine(&mut self) -> Option<Box<dyn Engine>> {
        self.engine.take().map(|e| Box::new(e) as Box<dyn Engine>)
    }
    fn terminal_currents(&self, _view: &dyn SolutionView, out: &mut [f64]) {
        out.fill(0.0);
    }
    fn reports_terminal_currents(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// Bus monitor
// ---------------------------------------------------------------------------

/// A line crossing a Table 10 threshold, as a logic level change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineEdge {
    /// When (s).
    pub at: f64,
    /// Which line.
    pub line: I2cLine,
    /// New level (high: rose through 0.7 VDD; low: fell through 0.3 VDD).
    pub high: bool,
}

/// What an [`I2cMonitor`] measured.
#[derive(Debug, Clone, Default)]
pub struct MonitorLog {
    /// Level changes in time order.
    pub edges: Vec<LineEdge>,
    /// Every rise time (0.3 to 0.7 VDD), per line (SDA, SCL), in seconds.
    pub rise: [Vec<f64>; 2],
    /// Every fall time (0.7 to 0.3 VDD), per line, in seconds.
    pub fall: [Vec<f64>; 2],
    /// Limit violations, each naming the monitor and the line.
    pub violations: Vec<String>,
}

struct MonitorEngine {
    name: String,
    refdes: String,
    time: SimTime,
    mode: I2cMode,
    /// Last 0.3 VDD rising and 0.7 VDD falling crossing, per line.
    rise_start: [Option<f64>; 2],
    fall_start: [Option<f64>; 2],
    flagged: [[bool; 2]; 2],
    log: Arc<Mutex<MonitorLog>>,
}

/// Monitor watch codes: `(line << 2) | (vih << 1) | rising`.
fn monitor_code(line: I2cLine, vih: bool, rising: bool) -> u32 {
    ((line as u32) << 2) | (u32::from(vih) << 1) | u32::from(rising)
}

impl Engine for MonitorEngine {
    fn name(&self) -> &str {
        &self.name
    }
    fn local_time(&self) -> SimTime {
        self.time
    }
    fn advance_to(&mut self, limit: SimTime, _cx: &mut SyncCtx<'_>) -> Result<SimTime, EngineError> {
        self.time = self.time.max(limit);
        Ok(limit)
    }
    fn is_quiescent(&self) -> bool {
        true
    }
    fn on_event(&mut self, ev: &Event, _cx: &mut SyncCtx<'_>) -> Result<(), EngineError> {
        let line = if ev.code >> 2 == 0 { I2cLine::Sda } else { I2cLine::Scl };
        let k = line as usize;
        let vih = ev.code & 2 != 0;
        let rising = ev.code & 1 != 0;
        let now = secs(ev.at);
        let limits = self.mode.timing();
        let mut log = self.log.lock().expect("i2c monitor log");
        match (vih, rising) {
            (false, true) => self.rise_start[k] = Some(now),
            (true, false) => self.fall_start[k] = Some(now),
            (true, true) => {
                // Back above VIH: a fall that started is void (a runt).
                self.fall_start[k] = None;
                log.edges.push(LineEdge {
                    at: now,
                    line,
                    high: true,
                });
                if let Some(t0) = self.rise_start[k].take() {
                    let tr = now - t0;
                    log.rise[k].push(tr);
                    if tr > limits.t_r_max && !self.flagged[k][0] {
                        self.flagged[k][0] = true;
                        log.violations.push(format!(
                            "{}: {} rise time {:.0} ns exceeds the {} limit of {:.0} ns (UM10204 Table 11); \
                             use a smaller pull-up or less bus capacitance",
                            self.refdes,
                            line.as_str(),
                            tr * 1e9,
                            self.mode.as_str(),
                            limits.t_r_max * 1e9
                        ));
                    }
                }
            }
            (false, false) => {
                // Back below VIL: a rise that started is void.
                self.rise_start[k] = None;
                log.edges.push(LineEdge {
                    at: now,
                    line,
                    high: false,
                });
                if let Some(t0) = self.fall_start[k].take() {
                    let tf = now - t0;
                    log.fall[k].push(tf);
                    if tf > limits.t_f_max && !self.flagged[k][1] {
                        self.flagged[k][1] = true;
                        log.violations.push(format!(
                            "{}: {} fall time {:.0} ns exceeds the {} limit of {:.0} ns (UM10204 Table 11)",
                            self.refdes,
                            line.as_str(),
                            tf * 1e9,
                            self.mode.as_str(),
                            limits.t_f_max * 1e9
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}

/// A passive I²C bus monitor (an analyser probe: no load on the bus). It
/// records the lines' level changes at the Table 10 thresholds and checks
/// every rise and fall time against the mode's Table 11 limits, warning
/// once per line and limit.
pub struct I2cMonitor {
    info: ComponentInfo,
    mode: I2cMode,
    nets: Nets,
    log: Arc<Mutex<MonitorLog>>,
    engine: Option<MonitorEngine>,
    reported: usize,
}

impl I2cMonitor {
    /// Monitor `refdes`, checking against `mode`.
    pub fn new(refdes: &str, mode: I2cMode) -> Self {
        Self {
            info: info("test.i2c-monitor", refdes, PinKind::Input),
            mode,
            nets: Nets::default(),
            log: Arc::new(Mutex::new(MonitorLog::default())),
            engine: None,
            reported: 0,
        }
    }

    /// The log (shared with the running engine).
    pub fn log(&self) -> Arc<Mutex<MonitorLog>> {
        Arc::clone(&self.log)
    }
}

impl Component for I2cMonitor {
    fn info(&self) -> &ComponentInfo {
        &self.info
    }
    fn bus_ports(&self) -> Vec<BusPort> {
        vec![BusPort::i2c("i2c", "SDA", "SCL")]
    }
    fn elaborate(&mut self, cx: &mut dyn ElabCtx) -> Result<(), ElabError> {
        self.nets = Nets::read(cx)?;
        cx.pin_node("GND")?;
        Ok(())
    }
    fn attach(&mut self, cx: &mut dyn AttachCtx) -> Result<(), ElabError> {
        let refdes = self.info.refdes.clone();
        let id = cx
            .own_engine_id()
            .ok_or_else(|| ElabError::msg(format!("{refdes}: no engine id for the I²C monitor")))?;
        if is_ground(&self.nets.vdd) {
            return Err(ElabError::msg(format!(
                "{refdes}: VDD is on ground; the monitor needs the bus supply"
            )));
        }
        let reference = format!("v({})", self.nets.vdd);
        let analog: &mut AnalogEngine = cx.analog();
        for line in LINES {
            let signal = self.nets.signal(line);
            // In the order a clean edge crosses them: crossings that land in
            // one solver step arrive together, in registration order, so a
            // fall faster than the step resolution still sees VIH before VIL.
            for (vih, rising) in [(false, true), (true, true), (true, false), (false, false)] {
                let fraction = if vih { VIH_FRACTION } else { VIL_FRACTION };
                let edge = if rising { Edge::Rising } else { Edge::Falling };
                analog
                    .watch_relative(&signal, &reference, fraction, edge, id, monitor_code(line, vih, rising))
                    .map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?;
            }
        }
        self.engine = Some(MonitorEngine {
            name: format!("{refdes} I2C monitor"),
            refdes,
            time: SimTime::ZERO,
            mode: self.mode,
            rise_start: [None; 2],
            fall_start: [None; 2],
            flagged: [[false; 2]; 2],
            log: Arc::clone(&self.log),
        });
        Ok(())
    }
    fn has_engine(&self) -> bool {
        true
    }
    fn take_engine(&mut self) -> Option<Box<dyn Engine>> {
        self.engine.take().map(|e| Box::new(e) as Box<dyn Engine>)
    }
    fn commit(&mut self, _view: &dyn SolutionView, _t: SimTime) -> Health {
        let log = self.log.lock().expect("i2c monitor log");
        if log.violations.len() > self.reported {
            self.reported = log.violations.len();
            return Health::Warning(log.violations.last().cloned().unwrap_or_default());
        }
        Health::Ok
    }
    fn terminal_currents(&self, _view: &dyn SolutionView, out: &mut [f64]) {
        out.fill(0.0);
    }
    fn reports_terminal_currents(&self) -> bool {
        false
    }
    fn readings(&self, _view: &dyn SolutionView, out: &mut Vec<(String, f64)>) {
        let log = self.log.lock().expect("i2c monitor log");
        for line in LINES {
            let k = line as usize;
            let name = line.as_str().to_ascii_lowercase();
            if let Some(tr) = log.rise[k].iter().copied().reduce(f64::max) {
                out.push((format!("{name}_tr_max"), tr));
            }
            if let Some(tf) = log.fall[k].iter().copied().reduce(f64::max) {
                out.push((format!("{name}_tf_max"), tf));
            }
        }
        out.push(("violations".into(), log.violations.len() as f64));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_distinct_and_clear_of_the_pad_codes() {
        let mut seen = std::collections::BTreeSet::new();
        for engine in [0, 1, 200] {
            for line in LINES {
                for sink in [false, true] {
                    let c = pad_code(engine, line, sink);
                    assert!(seen.insert(c));
                    assert_eq!(c >> 30, 1);
                }
            }
        }
        for line in LINES {
            for high in [false, true] {
                assert_eq!(decode_level(level_code(line, high)), Some((line, high)));
            }
        }
        assert_eq!(decode_level(TIMER | 3), None);
    }

    #[test]
    fn limit_pad_meets_vol_at_iol() {
        let p = OpenDrainPad::um10204_limit(I2cMode::Fast);
        assert!((p.r_on * 3e-3 - 0.4).abs() < 1e-12);
        assert!((OpenDrainPad::um10204_limit(I2cMode::FastPlus).r_on - 20.0).abs() < 1e-12);
    }

    #[test]
    fn router_ands_two_targets_on_one_address() {
        let mut a = I2cRegisterFile::new(0x50, 4);
        let mut b = I2cRegisterFile::new(0x50, 4);
        a.regs = vec![0xF0, 0, 0, 0];
        b.regs = vec![0x3C, 0, 0, 0];
        let mut bus = I2cBus::new();
        bus.add(Box::new(a));
        bus.add(Box::new(b));
        let ev = bus.run(&[I2cOp::Read { addr: 0x50, len: 1 }]);
        assert_eq!(ev[2], I2cEvent::Data { byte: 0x30, ack: false });
    }
}
