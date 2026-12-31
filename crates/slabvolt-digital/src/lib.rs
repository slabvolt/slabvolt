//! Event-driven 4-state digital logic kernel (`digital.logic`).
//!
//! Nets resolve multiple drivers with IEEE-1164-style 4-state logic
//! ([`Logic`]). Undriven nets remain [`Logic::HighZ`] unless a weak pull
//! ([`WeakPull::PullUp`] or [`WeakPull::PullDown`]) is attached — a floating
//! net never reads as a fake idle-high.
//!
//! Events are ordered strictly by `(SimTime, sequence)` so runs are
//! deterministic across platforms and builds. [`DigitalKernel`] implements
//! [`slabvolt_core::Engine`] and runs directly inside a
//! [`slabvolt_core::Kernel`].

use std::collections::BTreeMap;

use slabvolt_core::{Engine, EngineError, SimTime, SyncCtx};

/// IEEE-1164-style 4-state logic value (subset).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Logic {
    /// Driven low.
    Low,
    /// Driven high.
    High,
    /// High impedance (undriven).
    #[default]
    HighZ,
    /// Unknown or contention.
    Unknown,
}

impl Logic {
    /// Convert a boolean to [`Logic::High`] (`true`) or [`Logic::Low`] (`false`).
    #[must_use]
    pub const fn from_bool(high: bool) -> Self {
        if high { Self::High } else { Self::Low }
    }

    /// Return `Some(true)` for [`Logic::High`], `Some(false)` for
    /// [`Logic::Low`], and `None` for [`Logic::HighZ`] or [`Logic::Unknown`].
    #[must_use]
    pub const fn as_bool(self) -> Option<bool> {
        match self {
            Self::High => Some(true),
            Self::Low => Some(false),
            Self::HighZ | Self::Unknown => None,
        }
    }

    /// True if driven [`Logic::High`].
    #[must_use]
    pub const fn is_high(self) -> bool {
        matches!(self, Self::High)
    }

    /// True if driven [`Logic::Low`].
    #[must_use]
    pub const fn is_low(self) -> bool {
        matches!(self, Self::Low)
    }

    /// Resolve two drivers on the same net.
    #[must_use]
    pub const fn resolve(self, other: Self) -> Self {
        match (self, other) {
            (Self::HighZ, x) | (x, Self::HighZ) => x,
            (Self::Low, Self::Low) => Self::Low,
            (Self::High, Self::High) => Self::High,
            _ => Self::Unknown,
        }
    }

    /// 4-state logical NOT.
    #[must_use]
    pub const fn invert(self) -> Self {
        match self {
            Self::Low => Self::High,
            Self::High => Self::Low,
            Self::HighZ | Self::Unknown => Self::Unknown,
        }
    }

    /// 4-state logical OR (`High` dominates).
    #[must_use]
    pub const fn or(self, other: Self) -> Self {
        match (self, other) {
            (Self::High, _) | (_, Self::High) => Self::High,
            (Self::Low, Self::Low) => Self::Low,
            _ => Self::Unknown,
        }
    }

    /// 4-state logical AND (`Low` dominates).
    #[must_use]
    pub const fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::Low, _) | (_, Self::Low) => Self::Low,
            (Self::High, Self::High) => Self::High,
            _ => Self::Unknown,
        }
    }
}

/// Optional weak pull on a digital net when all active drivers are [`Logic::HighZ`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WeakPull {
    /// No pull resistor: an undriven net stays [`Logic::HighZ`].
    #[default]
    None,
    /// Weak pull-up resistor: resolves to [`Logic::High`] when all drivers are [`Logic::HighZ`].
    PullUp,
    /// Weak pull-down resistor: resolves to [`Logic::Low`] when all drivers are [`Logic::HighZ`].
    PullDown,
}

impl WeakPull {
    const fn idle_logic(self) -> Logic {
        match self {
            Self::None => Logic::HighZ,
            Self::PullUp => Logic::High,
            Self::PullDown => Logic::Low,
        }
    }
}

/// Identifier of a digital net inside a [`DigitalKernel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NetId(pub u32);

/// Identifier of one driver attached to a digital net.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DriverId(pub u32);

/// Identifier of a registered [`DigitalDevice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceId(pub u32);

/// A transition on a digital net delivered to watching devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetChange {
    /// Net that changed.
    pub net: NetId,
    /// Resolved logic level before the transition.
    pub prev: Logic,
    /// Resolved logic level after the transition.
    pub next: Logic,
}

impl NetChange {
    /// True for a clean `Low -> High` rising edge.
    #[must_use]
    pub const fn is_rising(self) -> bool {
        matches!((self.prev, self.next), (Logic::Low, Logic::High))
    }

    /// True for a clean `High -> Low` falling edge.
    #[must_use]
    pub const fn is_falling(self) -> bool {
        matches!((self.prev, self.next), (Logic::High, Logic::Low))
    }
}

/// Timing or electrical warning recorded during digital simulation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigitalWarning {
    /// Simulation time the warning occurred.
    pub at: SimTime,
    /// Device name that emitted the warning.
    pub device: String,
    /// Human-readable message.
    pub message: String,
}

struct NetState {
    name: String,
    pull: WeakPull,
    drivers: Vec<DriverId>,
    value: Logic,
    listeners: Vec<DeviceId>,
}

struct DriverState {
    net: NetId,
    value: Logic,
}

#[derive(Debug, Clone, Copy)]
enum ScheduledEvent {
    Drive { driver: DriverId, value: Logic },
    Timer { device: DeviceId, code: u32 },
}

/// Context passed to a [`DigitalDevice`] during initialization, net transitions, or timers.
pub struct DigitalCtx<'a> {
    now: SimTime,
    current_device: DeviceId,
    device_name: &'a str,
    nets: &'a [NetState],
    queue: &'a mut BTreeMap<(SimTime, u64), ScheduledEvent>,
    seq: &'a mut u64,
    warnings: &'a mut Vec<DigitalWarning>,
}

impl DigitalCtx<'_> {
    /// Current simulation time.
    #[must_use]
    pub const fn now(&self) -> SimTime {
        self.now
    }

    /// Read the current resolved logic level of `net`.
    #[must_use]
    pub fn read(&self, net: NetId) -> Logic {
        self.nets[net.0 as usize].value
    }

    /// Read an 8-bit LSB-first bus. Returns `None` if any bit is `HighZ` or `Unknown`.
    #[must_use]
    pub fn read_byte(&self, nets: &[NetId; 8]) -> Option<u8> {
        let mut out = 0u8;
        for (bit, &net) in nets.iter().enumerate() {
            if self.read(net).as_bool()? {
                out |= 1 << bit;
            }
        }
        Some(out)
    }

    /// Read a multi-bit LSB-first bus (up to 16 bits). Returns `None` if any bit is not `Low`/`High`.
    #[must_use]
    pub fn read_bus(&self, nets: &[NetId]) -> Option<u16> {
        let mut out = 0u16;
        for (bit, &net) in nets.iter().enumerate() {
            if self.read(net).as_bool()? {
                out |= 1 << bit;
            }
        }
        Some(out)
    }

    /// Schedule `driver` to take `value` at `now` (delta-cycle).
    pub fn drive(&mut self, driver: DriverId, value: Logic) {
        self.drive_after(driver, value, SimTime::ZERO);
    }

    /// Schedule `driver` to take `value` after `delay`.
    pub fn drive_after(&mut self, driver: DriverId, value: Logic, delay: SimTime) {
        let at = SimTime(self.now.0.saturating_add(delay.0));
        let seq = *self.seq;
        *self.seq += 1;
        self.queue.insert((at, seq), ScheduledEvent::Drive { driver, value });
    }

    /// Drive an 8-bit LSB-first bus to `byte` after `delay`.
    pub fn drive_byte_after(&mut self, drivers: &[DriverId; 8], byte: u8, delay: SimTime) {
        for (bit, &drv) in drivers.iter().enumerate() {
            self.drive_after(drv, Logic::from_bool((byte >> bit) & 1 != 0), delay);
        }
    }

    /// Drive an arbitrary-width LSB-first bus to `value` after `delay`.
    pub fn drive_bus_after(&mut self, drivers: &[DriverId], value: u16, delay: SimTime) {
        for (bit, &drv) in drivers.iter().enumerate() {
            self.drive_after(drv, Logic::from_bool((value >> bit) & 1 != 0), delay);
        }
    }

    /// Tri-state (drive [`Logic::HighZ`]) every driver in `drivers` after `delay`.
    pub fn tristate_bus_after(&mut self, drivers: &[DriverId], delay: SimTime) {
        for &drv in drivers {
            self.drive_after(drv, Logic::HighZ, delay);
        }
    }

    /// Schedule a timer callback on the current device after `delay`.
    pub fn schedule_after(&mut self, delay: SimTime, code: u32) {
        let at = SimTime(self.now.0.saturating_add(delay.0));
        let seq = *self.seq;
        *self.seq += 1;
        self.queue.insert(
            (at, seq),
            ScheduledEvent::Timer {
                device: self.current_device,
                code,
            },
        );
    }

    /// Record a timing or specification warning at the current simulation time.
    pub fn warn(&mut self, message: impl Into<String>) {
        self.warnings.push(DigitalWarning {
            at: self.now,
            device: self.device_name.to_owned(),
            message: message.into(),
        });
    }
}

/// A digital component simulated by [`DigitalKernel`].
pub trait DigitalDevice: Send {
    /// Human-readable instance name (for example `U4.g1` or `U6`).
    fn name(&self) -> &str;

    /// Called once when [`DigitalKernel::initialize`] runs at `t = 0`.
    fn init(&mut self, _ctx: &mut DigitalCtx<'_>) {}

    /// Called whenever a watched net changes its resolved logic level.
    fn on_net_change(&mut self, ctx: &mut DigitalCtx<'_>, change: NetChange);

    /// Called when a timer scheduled via [`DigitalCtx::schedule_after`] fires.
    fn on_timer(&mut self, _ctx: &mut DigitalCtx<'_>, _code: u32) {}
}

/// Deterministic event-driven 4-state digital logic kernel.
pub struct DigitalKernel {
    now: SimTime,
    nets: Vec<NetState>,
    net_names: BTreeMap<String, NetId>,
    drivers: Vec<DriverState>,
    devices: Vec<Option<Box<dyn DigitalDevice>>>,
    queue: BTreeMap<(SimTime, u64), ScheduledEvent>,
    seq: u64,
    warnings: Vec<DigitalWarning>,
    initialized: bool,
}

impl Default for DigitalKernel {
    fn default() -> Self {
        Self::new()
    }
}

impl DigitalKernel {
    /// Create an empty digital kernel at `t = 0`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            now: SimTime::ZERO,
            nets: Vec::new(),
            net_names: BTreeMap::new(),
            drivers: Vec::new(),
            devices: Vec::new(),
            queue: BTreeMap::new(),
            seq: 0,
            warnings: Vec::new(),
            initialized: false,
        }
    }

    /// Add a net with no weak pull (floats as [`Logic::HighZ`]).
    pub fn add_net(&mut self, name: &str) -> NetId {
        self.add_net_with_pull(name, WeakPull::None)
    }

    /// Add a net with an explicit [`WeakPull`].
    pub fn add_net_with_pull(&mut self, name: &str, pull: WeakPull) -> NetId {
        let key = name.to_ascii_lowercase();
        if let Some(&id) = self.net_names.get(&key) {
            return id;
        }
        let id = NetId(self.nets.len() as u32);
        self.nets.push(NetState {
            name: key.clone(),
            pull,
            drivers: Vec::new(),
            value: pull.idle_logic(),
            listeners: Vec::new(),
        });
        self.net_names.insert(key, id);
        id
    }

    /// Look up a net by name (case-insensitive).
    #[must_use]
    pub fn net_id(&self, name: &str) -> Option<NetId> {
        self.net_names.get(&name.to_ascii_lowercase()).copied()
    }

    /// Current resolved logic level of `net`.
    #[must_use]
    pub fn net_value(&self, net: NetId) -> Logic {
        self.nets[net.0 as usize].value
    }

    /// Name of `net`.
    #[must_use]
    pub fn net_name(&self, net: NetId) -> &str {
        &self.nets[net.0 as usize].name
    }

    /// Current simulation time of the digital kernel.
    #[must_use]
    pub const fn now(&self) -> SimTime {
        self.now
    }

    /// Attach a new driver (initially [`Logic::HighZ`]) to `net`.
    pub fn add_driver(&mut self, net: NetId) -> DriverId {
        let id = DriverId(self.drivers.len() as u32);
        self.drivers.push(DriverState {
            net,
            value: Logic::HighZ,
        });
        self.nets[net.0 as usize].drivers.push(id);
        id
    }

    /// Register a [`DigitalDevice`] and subscribe it to transitions on `watches`.
    pub fn add_device(&mut self, device: Box<dyn DigitalDevice>, watches: &[NetId]) -> DeviceId {
        let id = DeviceId(self.devices.len() as u32);
        self.devices.push(Some(device));
        for &net in watches {
            let listeners = &mut self.nets[net.0 as usize].listeners;
            if !listeners.contains(&id) {
                listeners.push(id);
            }
        }
        id
    }

    /// Schedule an external drive on `driver` at `at`.
    pub fn drive_at(&mut self, driver: DriverId, value: Logic, at: SimTime) {
        let seq = self.seq;
        self.seq += 1;
        self.queue.insert((at, seq), ScheduledEvent::Drive { driver, value });
    }

    /// Warnings recorded so far during simulation.
    #[must_use]
    pub fn warnings(&self) -> &[DigitalWarning] {
        &self.warnings
    }

    /// Earliest pending event time, if any.
    #[must_use]
    pub fn next_event_time(&self) -> Option<SimTime> {
        self.queue.keys().next().map(|(at, _)| *at)
    }

    /// Initialize all registered devices at `t = 0`. Idempotent.
    pub fn initialize(&mut self) {
        if self.initialized {
            return;
        }
        self.initialized = true;
        for idx in 0..self.devices.len() {
            let dev_id = DeviceId(idx as u32);
            if let Some(mut dev) = self.devices[idx].take() {
                let dev_name = dev.name().to_owned();
                let mut ctx = DigitalCtx {
                    now: self.now,
                    current_device: dev_id,
                    device_name: &dev_name,
                    nets: &self.nets,
                    queue: &mut self.queue,
                    seq: &mut self.seq,
                    warnings: &mut self.warnings,
                };
                dev.init(&mut ctx);
                self.devices[idx] = Some(dev);
            }
        }
    }

    /// Advance the digital kernel to `limit`, processing all events with `at <= limit`.
    pub fn run_until(&mut self, limit: SimTime) {
        if !self.initialized {
            self.initialize();
        }
        while let Some((&(at, _), _)) = self.queue.first_key_value() {
            if at > limit {
                break;
            }
            let (_, ev) = self.queue.pop_first().expect("first_key_value was Some");
            self.now = at;
            match ev {
                ScheduledEvent::Drive { driver, value } => self.apply_drive(driver, value),
                ScheduledEvent::Timer { device, code } => self.dispatch_timer(device, code),
            }
        }
        if limit > self.now {
            self.now = limit;
        }
    }

    fn apply_drive(&mut self, driver: DriverId, value: Logic) {
        let d = &mut self.drivers[driver.0 as usize];
        if d.value == value {
            return;
        }
        d.value = value;
        let net_id = d.net;
        let resolved = self.resolve_net(net_id);
        let prev = self.nets[net_id.0 as usize].value;
        if resolved == prev {
            return;
        }
        self.nets[net_id.0 as usize].value = resolved;
        let change = NetChange {
            net: net_id,
            prev,
            next: resolved,
        };
        let listeners = self.nets[net_id.0 as usize].listeners.clone();
        for dev_id in listeners {
            let idx = dev_id.0 as usize;
            if let Some(mut dev) = self.devices[idx].take() {
                let dev_name = dev.name().to_owned();
                let mut ctx = DigitalCtx {
                    now: self.now,
                    current_device: dev_id,
                    device_name: &dev_name,
                    nets: &self.nets,
                    queue: &mut self.queue,
                    seq: &mut self.seq,
                    warnings: &mut self.warnings,
                };
                dev.on_net_change(&mut ctx, change);
                self.devices[idx] = Some(dev);
            }
        }
    }

    fn dispatch_timer(&mut self, device: DeviceId, code: u32) {
        let idx = device.0 as usize;
        if let Some(mut dev) = self.devices[idx].take() {
            let dev_name = dev.name().to_owned();
            let mut ctx = DigitalCtx {
                now: self.now,
                current_device: device,
                device_name: &dev_name,
                nets: &self.nets,
                queue: &mut self.queue,
                seq: &mut self.seq,
                warnings: &mut self.warnings,
            };
            dev.on_timer(&mut ctx, code);
            self.devices[idx] = Some(dev);
        }
    }

    fn resolve_net(&self, net: NetId) -> Logic {
        let n = &self.nets[net.0 as usize];
        let mut acc = Logic::HighZ;
        for &drv in &n.drivers {
            acc = acc.resolve(self.drivers[drv.0 as usize].value);
        }
        if acc == Logic::HighZ { n.pull.idle_logic() } else { acc }
    }
}

impl Engine for DigitalKernel {
    fn name(&self) -> &str {
        "digital.logic"
    }

    fn local_time(&self) -> SimTime {
        self.now
    }

    fn advance_to(&mut self, limit: SimTime, _ctx: &mut SyncCtx<'_>) -> Result<SimTime, EngineError> {
        self.run_until(limit);
        Ok(self.now)
    }

    fn next_event(&self) -> Option<SimTime> {
        self.next_event_time()
    }

    fn is_quiescent(&self) -> bool {
        self.queue.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::Logic::*;

    #[test]
    fn contention_is_unknown() {
        assert_eq!(High.resolve(HighZ), High);
        assert_eq!(High.resolve(Low), Unknown);
        assert_eq!(Low.resolve(Low), Low);
        assert_eq!(HighZ.resolve(HighZ), HighZ);
    }

    #[test]
    fn four_state_gate_truth_tables() {
        assert_eq!(Low.invert(), High);
        assert_eq!(High.invert(), Low);
        assert_eq!(HighZ.invert(), Unknown);
        assert_eq!(Unknown.invert(), Unknown);

        assert_eq!(High.or(Unknown), High);
        assert_eq!(Low.or(Low), Low);
        assert_eq!(Low.or(HighZ), Unknown);

        assert_eq!(Low.and(Unknown), Low);
        assert_eq!(High.and(High), High);
        assert_eq!(High.and(HighZ), Unknown);
    }
}
