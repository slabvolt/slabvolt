//! [`Esp32c3`] as an [`slabvolt_core::Engine`].
//!
//! Outputs: the hart runs ahead freely until a peripheral access (a sync
//! point). Pin changes on linked pins become kernel events at the hart time
//! of the instruction, and the engine returns early there so every other
//! engine sees the change at exactly that time. Register it before the
//! analog engine.
//!
//! Inputs: pins linked with [`Esp32c3Engine::link_input`] take their pad
//! level from [`input_code`] events (for example analog threshold watches
//! from [`input_watches`]). Input reads are exact in time:
//!
//! * a load from `GPIO_IN` or the GPIO interrupt status registers made
//!   later than the start of the current slice (the last time inputs are
//!   known) is deferred: the engine stops before the instruction, the other
//!   engines catch up and deliver their events, and the load runs in the
//!   next slice;
//! * a hart sleeping in `wfi` only claims the slice; an input event wakes
//!   it at the event's exact time.
//!
//! A hart that is busy (not reading inputs, not sleeping) may be ahead of
//! an input event by up to one slice, so a pin interrupt can be taken that
//! much late; [`Esp32c3Engine::set_max_lead`] bounds it.
//!
//! PWM: a pin the LEDC drives changes at the exact time of the PWM edge
//! (the counter tick), not when the hart notices; the engine sends the
//! event with that time and returns there. Every edge is one event, so
//! the cost of a PWM run grows with its frequency (and the analog engine
//! restarts its integration at each edge).
//!
//! ADC: pads linked with [`Esp32c3Engine::link_adc`] are sampled when a
//! conversion starts: the engine sends [`adc_request_code`] at that time
//! to the analog engine and returns there; the analog engine answers at
//! once with the voltage in an [`adc_value_code`] event (see
//! `slabvolt_analog::AnalogEngine::sample_on`), which the conversion uses.

use slabvolt_core::{Engine, EngineError, Event, SimTime, SyncCtx, ValueCode};
use slabvolt_cpu_riscv::{HaltReason, RunExit};

use crate::gpio::{PinOut, VIH_FRACTION, VIL_FRACTION};
use crate::soc::{Esp32c3, PinEdge};

/// Send changes on `pin` to engine `target` as [`pin_code`] events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinLink {
    /// GPIO number.
    pub pin: u8,
    /// Receiving engine (its [`slabvolt_core::EngineId`] number).
    pub target: u32,
}

/// Maximum CPU engine ID that fits in the 12-bit namespace (bits 29:18) of
/// [`pin_code_for`] and [`adc_request_code_for`].
///
/// Bits 31 and 30 remain clear so ESP32-C3 codes never collide with
/// [`adc_value_code`] (bit 31) or `slabvolt-components` analog event codes
/// (bit 30).
pub const MAX_ENGINE_ID: u32 = 0x0fff;

/// Event code for "engine `engine`'s pin `pin` now does `out`":
/// bits 29:18 engine ID (0..=[`MAX_ENGINE_ID`]), bits 17:16 = 0,
/// bits 15:8 pin, bit 5 pull-down, bit 4 pull-up, bits 3:2 drive strength,
/// bits 1:0 level (0 low, 1 high, 2 high-impedance).
pub fn pin_code_for(engine: u32, pin: u8, out: PinOut) -> u32 {
    debug_assert!(
        engine <= MAX_ENGINE_ID,
        "engine id {engine} exceeds MAX_ENGINE_ID ({MAX_ENGINE_ID})"
    );
    let level = match out.level {
        Some(false) => 0,
        Some(true) => 1,
        None => 2,
    };
    ((engine & MAX_ENGINE_ID) << 18)
        | (u32::from(pin) << 8)
        | (u32::from(out.pull_down) << 5)
        | (u32::from(out.pull_up) << 4)
        | (u32::from(out.strength & 3) << 2)
        | level
}

/// Event code for "pin `pin` now does `out`" on engine `0`.
pub fn pin_code(pin: u8, out: PinOut) -> u32 {
    pin_code_for(0, pin, out)
}

/// Inverse of [`pin_code_for`].
pub fn decode_pin_code_with_engine(code: u32) -> Option<(u32, u8, PinOut)> {
    let level = match code & 3 {
        0 => Some(false),
        1 => Some(true),
        2 => None,
        _ => return None,
    };
    (code >> 30 == 0 && ((code >> 16) & 3) == 0 && code & 0xc0 == 0).then_some(())?;
    Some((
        (code >> 18) & MAX_ENGINE_ID,
        ((code >> 8) & 0xff) as u8,
        PinOut {
            level,
            strength: ((code >> 2) & 3) as u8,
            pull_up: code & (1 << 4) != 0,
            pull_down: code & (1 << 5) != 0,
        },
    ))
}

/// Inverse of [`pin_code`] (engine `0`).
pub fn decode_pin_code(code: u32) -> Option<(u8, PinOut)> {
    let (engine, pin, out) = decode_pin_code_with_engine(code)?;
    (engine == 0).then_some((pin, out))
}

/// Every event code a pin on `engine` can produce, for registering analog actions.
pub fn all_pin_codes_for(engine: u32, pin: u8) -> impl Iterator<Item = (u32, PinOut)> {
    (0..16u8).flat_map(move |bits| {
        [Some(false), Some(true), None].into_iter().map(move |level| {
            let out = PinOut {
                level,
                strength: bits & 3,
                pull_up: bits & 4 != 0,
                pull_down: bits & 8 != 0,
            };
            (pin_code_for(engine, pin, out), out)
        })
    })
}

/// Every event code a pin on engine `0` can produce, for registering analog actions.
pub fn all_pin_codes(pin: u8) -> impl Iterator<Item = (u32, PinOut)> {
    all_pin_codes_for(0, pin)
}

/// Event code telling the chip "the pad of `pin` is now at logic
/// `level`": bit 16 set, bits 15:8 pin, bit 0 level.
pub fn input_code(pin: u8, level: bool) -> u32 {
    (1 << 16) | (u32::from(pin) << 8) | u32::from(level)
}

/// Inverse of [`input_code`].
pub fn decode_input_code(code: u32) -> Option<(u8, bool)> {
    (code >> 16 == 1 && code & 0xfe == 0).then_some(((code >> 8) as u8, code & 1 != 0))
}

/// Event code asking for the voltage on ADC pad `pad` (GPIO0 to GPIO5)
/// for `engine`: bits 29:18 engine ID (0..=[`MAX_ENGINE_ID`]),
/// bits 17:16 = 2, bits 15:8 pad.
pub fn adc_request_code_for(engine: u32, pad: u8) -> u32 {
    debug_assert!(
        engine <= MAX_ENGINE_ID,
        "engine id {engine} exceeds MAX_ENGINE_ID ({MAX_ENGINE_ID})"
    );
    ((engine & MAX_ENGINE_ID) << 18) | (2 << 16) | (u32::from(pad) << 8)
}

/// Event code asking for the voltage on ADC pad `pad` (GPIO0 to GPIO5)
/// for engine `0`.
pub fn adc_request_code(pad: u8) -> u32 {
    adc_request_code_for(0, pad)
}

/// Inverse of [`adc_request_code_for`].
pub fn decode_adc_request_with_engine(code: u32) -> Option<(u32, u8)> {
    (code >> 30 == 0 && ((code >> 16) & 3) == 2 && code & 0xff == 0)
        .then_some(((code >> 18) & MAX_ENGINE_ID, ((code >> 8) & 0xff) as u8))
}

/// Inverse of [`adc_request_code`] (engine `0`).
pub fn decode_adc_request(code: u32) -> Option<u8> {
    let (engine, pad) = decode_adc_request_with_engine(code)?;
    (engine == 0).then_some(pad)
}

/// The event codes that answer [`adc_request_code`] for `pad`: bit 31
/// set, bits 30:24 the pad, bits 23:0 the voltage in microvolts (0 to
/// 16.777 V; below 0 reads 0).
pub fn adc_value_code(pad: u8) -> ValueCode {
    ValueCode {
        base: (1 << 31) | (u32::from(pad & 0x7f) << 24),
        mask: 0x00ff_ffff,
        lsb: 1e-6,
    }
}

/// A threshold watch that turns a pad voltage into a logic level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputWatch {
    /// Threshold (V).
    pub volts: f64,
    /// `true` for an upward crossing, `false` for a downward one.
    pub rising: bool,
    /// The [`input_code`] to send at the crossing.
    pub code: u32,
}

/// The two watches for an input pin with supply `vdd`: rising through
/// `V_IH` (0.75 VDD) reads high, falling through `V_IL` (0.25 VDD) reads
/// low. These are the datasheet's guaranteed limits; between them the
/// level holds, like a Schmitt trigger. (A real pad switches somewhere in
/// between, typically near half VDD.)
pub fn input_watches(pin: u8, vdd: f64) -> [InputWatch; 2] {
    [
        InputWatch {
            volts: VIH_FRACTION * vdd,
            rising: true,
            code: input_code(pin, true),
        },
        InputWatch {
            volts: VIL_FRACTION * vdd,
            rising: false,
            code: input_code(pin, false),
        },
    ]
}

/// The logic level of a pad at `volts` with nothing known before (the
/// start of a run): high at or above half VDD.
pub fn initial_input_level(volts: f64, vdd: f64) -> bool {
    volts >= 0.5 * vdd
}

/// Reason [`Esp32c3Engine`] asked the kernel to stop for an attached debugger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugStop {
    /// The hart stopped before executing a software breakpoint at `pc`.
    Breakpoint(u32),
    /// The hart executed `ebreak` at `pc`.
    Ebreak(u32),
    /// The hart was explicitly halted.
    Halted,
}

/// The ESP32-C3 engine.
#[derive(Debug)]
pub struct Esp32c3Engine {
    name: String,
    /// Engine ID used to namespace outgoing analog event codes.
    engine_id: u32,
    /// The chip.
    pub soc: Esp32c3,
    links: Vec<PinLink>,
    /// ADC pads sampled from the analog engine: (pad, target).
    adc_links: Vec<(u8, u32)>,
    sent: usize,
    /// Pins whose level comes from [`input_code`] events.
    inputs: u32,
    /// Time claimed by a hart sleeping in `wfi` that has not idled there
    /// yet (so an input event can wake it earlier).
    idle_claim: Option<SimTime>,
    max_lead: Option<SimTime>,
    /// Forwarded pin edges kept for traces and parity tests (off by default).
    edge_log: Option<Vec<PinEdge>>,
    /// Most recent debugger stop reason, consumed via [`Self::take_debug_stop`].
    last_debug_stop: Option<DebugStop>,
}

impl Esp32c3Engine {
    /// Wrap a chip (firmware already loaded).
    pub fn new(name: &str, soc: Esp32c3) -> Self {
        Self {
            name: name.to_owned(),
            engine_id: 0,
            soc,
            links: Vec::new(),
            adc_links: Vec::new(),
            sent: 0,
            inputs: 0,
            idle_claim: None,
            max_lead: None,
            edge_log: None,
            last_debug_stop: None,
        }
    }

    /// Set the engine ID used to namespace outgoing [`pin_code_for`] and
    /// [`adc_request_code_for`] events on the shared analog engine.
    pub fn set_engine_id(&mut self, engine_id: u32) {
        debug_assert!(
            engine_id <= MAX_ENGINE_ID,
            "engine id {engine_id} exceeds MAX_ENGINE_ID ({MAX_ENGINE_ID})"
        );
        self.engine_id = engine_id;
    }

    /// Start keeping every pin edge from now on (forwarded or still pending).
    ///
    /// Edges already recycled are not recovered. Off by default so the live
    /// demos do not grow a log.
    pub fn start_edge_log(&mut self) {
        self.edge_log.get_or_insert_with(Vec::new);
    }

    /// Edges seen since [`Self::start_edge_log`]: recycled ones first, then the
    /// ones the chip still holds. Empty when logging is off.
    pub fn logged_edges(&self) -> Vec<PinEdge> {
        let Some(log) = &self.edge_log else {
            return Vec::new();
        };
        let mut out = log.clone();
        out.extend_from_slice(self.soc.pin_edges());
        out
    }

    /// Forward changes of `link.pin` as events to `link.target`.
    pub fn link_pin(&mut self, link: PinLink) {
        // Time UART0's frames once U0TXD reaches a watched pad: GPIO21
        // (its IO MUX pin), or any watched pad it is routed to through
        // the GPIO matrix (checked again when the routing changes).
        self.soc.bus.note_linked_pin(link.pin);
        self.links.push(link);
    }

    /// Sample ADC pad `pad` (GPIO0 to GPIO5) from engine `target`: each
    /// conversion on it sends [`adc_request_code`] there when it starts
    /// and uses the voltage in the [`adc_value_code`] answer.
    pub fn link_adc(&mut self, pad: u8, target: u32) {
        self.adc_links.retain(|&(p, _)| p != pad);
        self.adc_links.push((pad, target));
    }

    /// Take the pad level of `pin` from [`input_code`] events from now on,
    /// starting at `level` (for example [`initial_input_level`] of the
    /// circuit's operating point).
    pub fn link_input(&mut self, pin: u8, level: bool) {
        self.inputs |= 1 << pin;
        self.soc.bus.gpio.set_external(usize::from(pin), true);
        self.soc.set_pin_input(usize::from(pin), level);
    }

    /// Run at most `lead` ahead of the slice start while inputs are linked,
    /// bounding how late a busy hart can see an input interrupt (at the
    /// cost of more slices). `None` (the default) lets it run to the slice
    /// limit.
    pub fn set_max_lead(&mut self, lead: Option<SimTime>) {
        self.max_lead = lead.map(|l| SimTime(l.0.max(1)));
    }

    /// Drop pin-edge records the engine has already forwarded, so a long
    /// live run does not accumulate an unbounded log.
    pub fn recycle_consumed_edges(&mut self) {
        if self.sent == 0 {
            return;
        }
        if let Some(log) = &mut self.edge_log {
            let n = self.sent.min(self.soc.pin_edges().len());
            log.extend_from_slice(&self.soc.pin_edges()[..n]);
        }
        self.soc.drain_pin_edges(self.sent);
        self.sent = 0;
    }

    /// Take the most recent debugger stop reason recorded during `advance_to`.
    pub fn take_debug_stop(&mut self) -> Option<DebugStop> {
        self.last_debug_stop.take()
    }

    /// Collect any unsent pin-edge or ADC-request events produced outside
    /// `advance_to` (for example after a debugger single-step).
    pub fn take_unsent_events(&mut self) -> Vec<(SimTime, u32, u32)> {
        let mut out = Vec::new();
        let edges = &self.soc.pin_edges()[self.sent..];
        self.sent = self.soc.pin_edges().len();
        for e in edges {
            for l in self.links.iter().filter(|l| l.pin == e.pin) {
                out.push((e.at, l.target, pin_code_for(self.engine_id, e.pin, e.out)));
            }
        }
        for r in self.soc.bus.saradc.take_requests() {
            for &(_, target) in self.adc_links.iter().filter(|&&(p, _)| p == r.pad) {
                out.push((r.at, target, adc_request_code_for(self.engine_id, r.pad)));
            }
        }
        out
    }

    /// Let a lazily sleeping hart idle up to `t` (at most its claim).
    fn idle_to(&mut self, t: SimTime) {
        if let Some(claim) = self.idle_claim.take() {
            self.soc.hart.idle_until(t.min(claim));
        }
    }
}

impl Engine for Esp32c3Engine {
    fn name(&self) -> &str {
        &self.name
    }

    fn local_time(&self) -> SimTime {
        let t = self.soc.hart.local_time();
        self.idle_claim.map_or(t, |c| c.max(t))
    }

    fn is_quiescent(&self) -> bool {
        // Pin and UART side-effects are posted as kernel events; they do not
        // by themselves move watched input pads. The analog engine's own
        // quiescence gate decides whether GPIO polls may batch.
        true
    }

    fn on_event(&mut self, ev: &Event, cx: &mut SyncCtx<'_>) -> Result<(), EngineError> {
        if ev.code >> 31 == 1 {
            let pad = ((ev.code >> 24) & 0x7f) as u8;
            if let Some(volts) = adc_value_code(pad).decode(ev.code) {
                self.soc.bus.saradc.set_sample(pad, volts);
            }
            return Ok(());
        }
        if let Some((pin, level)) = decode_input_code(ev.code)
            && self.inputs >> pin & 1 != 0
        {
            self.idle_to(ev.at);
            self.soc.set_pin_input_at(usize::from(pin), level, ev.at);
            // A peripheral that follows the pin (I2C0) may answer at once.
            let edges = &self.soc.pin_edges()[self.sent..];
            self.sent = self.soc.pin_edges().len();
            for e in edges {
                for l in self.links.iter().filter(|l| l.pin == e.pin) {
                    cx.schedule(e.at, l.target, pin_code_for(self.engine_id, e.pin, e.out));
                }
            }
        }
        Ok(())
    }

    fn advance_to(&mut self, limit: SimTime, cx: &mut SyncCtx<'_>) -> Result<SimTime, EngineError> {
        self.idle_to(cx.now());
        let linked = self.inputs != 0;
        // Exact-time GPIO reads only matter when a later engine (the analog
        // solver) might still move a watched node. On a settled DC network
        // the pad level cannot change before the next stimulus event, so
        // the hart may batch instruction stepping through the whole slice.
        let horizon = if linked && !cx.peers_quiescent() {
            Some(cx.now())
        } else {
            None
        };
        self.soc.bus.set_input_horizon(horizon);
        let limit = match self.max_lead {
            Some(lead) if linked => limit.min(cx.now().saturating_add(lead)),
            _ => limit,
        };
        loop {
            let exit = self.soc.run_slice(limit);
            let edges = &self.soc.pin_edges()[self.sent..];
            self.sent = self.soc.pin_edges().len();
            // The earliest event sent: the engine returns there, so the
            // other engines see it at exactly that time.
            let mut first: Option<SimTime> = None;
            let mut sent = |cx: &mut SyncCtx<'_>, at: SimTime, target: u32, code: u32| {
                cx.schedule(at, target, code);
                first = Some(first.map_or(at, |f| f.min(at)));
            };
            for e in edges {
                for l in self.links.iter().filter(|l| l.pin == e.pin) {
                    sent(cx, e.at, l.target, pin_code_for(self.engine_id, e.pin, e.out));
                }
            }
            for r in self.soc.bus.saradc.take_requests() {
                for &(_, target) in self.adc_links.iter().filter(|&&(p, _)| p == r.pad) {
                    sent(cx, r.at, target, adc_request_code_for(self.engine_id, r.pad));
                }
            }
            let t = self.soc.hart.local_time();
            match exit {
                RunExit::Breakpoint(pc) => {
                    self.last_debug_stop = Some(DebugStop::Breakpoint(pc));
                    cx.request_stop();
                    return Ok(t.max(cx.now()));
                }
                RunExit::Halted(HaltReason::Ebreak { pc }) => {
                    self.last_debug_stop = Some(DebugStop::Ebreak(pc));
                    cx.request_stop();
                    return Ok(t.max(cx.now()));
                }
                RunExit::Halted(HaltReason::Requested) => {
                    self.last_debug_stop = Some(DebugStop::Halted);
                    cx.request_stop();
                    return Ok(t.max(cx.now()));
                }
                _ => {}
            }
            if let Some(f) = first {
                return Ok(f.max(SimTime(cx.now().0 + 1)));
            }
            match exit {
                RunExit::SyncRequested(_) if t < limit => {}
                RunExit::SyncRequested(_) | RunExit::BudgetExhausted => return Ok(t.max(limit)),
                // Only loads after the horizon (`cx.now()`) defer, so this
                // is progress.
                RunExit::Deferred(_) => return Ok(t),
                RunExit::WaitingForInterrupt if linked => {
                    self.idle_claim = Some(limit);
                    return Ok(limit);
                }
                RunExit::WaitingForInterrupt => {
                    self.soc.hart.idle_until(limit);
                    return Ok(limit);
                }
                RunExit::Halted(_) | RunExit::Breakpoint(_) => unreachable!("handled above"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_codes_round_trip_and_are_distinct() {
        let mut seen = std::collections::BTreeSet::new();
        for pin in 0..22 {
            for (code, out) in all_pin_codes(pin) {
                assert_eq!(decode_pin_code(code), Some((pin, out)));
                assert!(seen.insert(code));
            }
        }
        assert_eq!(seen.len(), 22 * 48);
        assert_eq!(decode_pin_code(3), None);
        assert_eq!(decode_pin_code(input_code(2, true)), None);
    }

    #[test]
    fn input_codes_round_trip_and_differ_from_pin_codes() {
        for pin in 0..22 {
            for level in [false, true] {
                let code = input_code(pin, level);
                assert_eq!(decode_input_code(code), Some((pin, level)));
                assert!(all_pin_codes(pin).all(|(c, _)| c != code));
            }
        }
        assert_eq!(decode_input_code(pin_code(3, PinOut::HIZ)), None);
        for pad in 0..6 {
            let req = adc_request_code(pad);
            assert_eq!(decode_adc_request(req), Some(pad));
            assert_eq!(decode_input_code(req), None);
            assert_eq!(decode_pin_code(req), None);
            let vc = adc_value_code(pad);
            let code = vc.encode(2.5);
            assert_eq!(vc.decode(code), Some(2.5));
            assert_eq!(decode_adc_request(code), None);
            assert_eq!(adc_value_code(pad ^ 1).decode(code), None);
        }
        let [hi, lo] = input_watches(4, 3.3);
        assert!((hi.volts - 2.475).abs() < 1e-12 && hi.rising && hi.code == input_code(4, true));
        assert!((lo.volts - 0.825).abs() < 1e-12 && !lo.rising && lo.code == input_code(4, false));
        assert!(initial_input_level(1.7, 3.3) && !initial_input_level(1.6, 3.3));
    }

    #[test]
    fn namespaced_codes_are_disjoint_across_engines_and_other_components() {
        let mut seen = std::collections::BTreeSet::new();
        for engine in [0, 1, 2, 7, MAX_ENGINE_ID] {
            for pin in [0u8, 4, 21] {
                for (code, out) in all_pin_codes_for(engine, pin) {
                    assert_eq!(code >> 30, 0, "must stay clear of bit 30/31 component/value spaces");
                    assert_eq!(decode_pin_code_with_engine(code), Some((engine, pin, out)));
                    assert_eq!(decode_adc_request_with_engine(code), None);
                    assert_eq!(decode_input_code(code), None);
                    assert!(seen.insert(code));
                }
            }
            for pad in 0..6u8 {
                let req = adc_request_code_for(engine, pad);
                assert_eq!(req >> 30, 0, "must stay clear of bit 30/31 component/value spaces");
                assert_eq!(decode_adc_request_with_engine(req), Some((engine, pad)));
                assert_eq!(decode_pin_code_with_engine(req), None);
                assert_eq!(decode_input_code(req), None);
                assert!(seen.insert(req));
            }
        }
        // Engine 0 helpers remain identical to the un-namespaced defaults.
        assert_eq!(pin_code_for(0, 4, PinOut::HIZ), pin_code(4, PinOut::HIZ));
        assert_eq!(adc_request_code_for(0, 2), adc_request_code(2));
        // Engine > 0 does not decode through engine-0-only decoders.
        assert_eq!(decode_pin_code(pin_code_for(1, 4, PinOut::HIZ)), None);
        assert_eq!(decode_adc_request(adc_request_code_for(1, 2)), None);
    }
}
