//! [`Esp32Soc`] as a [`slabvolt_core::Engine`], mirroring `slabvolt-soc-esp32c3`.

#[cfg(not(target_arch = "wasm32"))]
use slabvolt_core::{Engine, EngineError, Event, SimTime, SyncCtx};

#[cfg(not(target_arch = "wasm32"))]
use crate::gpio::{GPIO_COUNT, PinEdge};
use crate::gpio::{PinOut, VIH_FRACTION, VIL_FRACTION};
#[cfg(not(target_arch = "wasm32"))]
use crate::soc::Esp32Soc;

/// Route changes on `pin` to engine `target` as [`pin_code`] events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinLink {
    /// Classic ESP32 GPIO number (`0..40`).
    pub pin: u8,
    /// Receiving engine's [`slabvolt_core::EngineId`] number (or [`slabvolt_core::HOST`]).
    pub target: u32,
}

/// Event code for "pin `pin` now drives `out`": bits 15:8 pin, 5 pull-down,
/// 4 pull-up, 3:2 drive strength, 1:0 level (0 low, 1 high, 2 high-impedance).
#[must_use]
pub fn pin_code(pin: u8, out: PinOut) -> u32 {
    let level = match out.level {
        Some(false) => 0,
        Some(true) => 1,
        None => 2,
    };
    (u32::from(pin) << 8)
        | (u32::from(out.pull_down) << 5)
        | (u32::from(out.pull_up) << 4)
        | (u32::from(out.strength & 3) << 2)
        | level
}

/// Inverse of [`pin_code`].
#[must_use]
pub fn decode_pin_code(code: u32) -> Option<(u8, PinOut)> {
    let level = match code & 3 {
        0 => Some(false),
        1 => Some(true),
        2 => None,
        _ => return None,
    };
    (code >> 16 == 0 && code & 0xc0 == 0).then_some(())?;
    Some((
        (code >> 8) as u8,
        PinOut {
            level,
            strength: ((code >> 2) & 3) as u8,
            pull_up: code & (1 << 4) != 0,
            pull_down: code & (1 << 5) != 0,
        },
    ))
}

/// Every event code `pin` can emit, for registering `AnalogEngine::on_code` actions.
pub fn all_pin_codes(pin: u8) -> impl Iterator<Item = (u32, PinOut)> {
    (0..16u8).flat_map(move |bits| {
        [Some(false), Some(true), None].into_iter().map(move |level| {
            let out = PinOut {
                level,
                strength: bits & 3,
                pull_up: bits & 4 != 0,
                pull_down: bits & 8 != 0,
            };
            (pin_code(pin, out), out)
        })
    })
}

/// Event code telling the chip "the pad of `pin` is now at logic `level`".
#[must_use]
pub const fn input_code(pin: u8, level: bool) -> u32 {
    0x0001_0000 | ((pin as u32) << 8) | (level as u32)
}

/// Inverse of [`input_code`].
#[must_use]
pub const fn decode_input_code(code: u32) -> Option<(u8, bool)> {
    if code & 0xffff_00fe != 0x0001_0000 {
        return None;
    }
    Some((((code >> 8) & 0xff) as u8, code & 1 != 0))
}

/// Threshold crossing descriptor for watching an analog node that drives an ESP32 input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputWatch {
    /// Threshold voltage (V).
    pub volts: f64,
    /// `true` for rising edge, `false` for falling edge.
    pub rising: bool,
    /// [`input_code`] to deliver to [`Esp32Engine`].
    pub code: u32,
}

/// Hysteretic rising/falling analog watch pair for `pin` at supply voltage `vdd`.
#[must_use]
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

/// Initial logic level of an input pad at `volts` before any edge has occurred.
#[must_use]
pub fn initial_input_level(volts: f64, vdd: f64) -> bool {
    volts >= 0.5 * vdd
}

/// Classic ESP32 [`Engine`] adapter backed by an out-of-process QEMU sidecar.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub struct Esp32Engine {
    name: String,
    /// Underlying SoC and sidecar client.
    pub soc: Esp32Soc,
    links: Vec<PinLink>,
    sent: usize,
    inputs: u64,
    max_lead: Option<SimTime>,
    edge_log: Option<Vec<PinEdge>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Esp32Engine {
    /// Wrap a classic ESP32 SoC for kernel co-simulation.
    #[must_use]
    pub fn new(name: &str, soc: Esp32Soc) -> Self {
        Self {
            name: name.to_owned(),
            soc,
            links: Vec::new(),
            sent: 0,
            inputs: 0,
            max_lead: None,
            edge_log: None,
        }
    }

    /// Forward changes on `link.pin` as [`pin_code`] events to `link.target`.
    pub fn link_pin(&mut self, link: PinLink) {
        self.links.push(link);
    }

    /// Accept external [`input_code`] events on `pin`, starting at `level`.
    pub fn link_input(&mut self, pin: u8, level: bool) {
        if usize::from(pin) < GPIO_COUNT {
            self.inputs |= 1u64 << pin;
            let _ = self.soc.set_pin_input_at(pin, level, self.soc.local_time());
        }
    }

    /// Bound how far ahead of the slice start the sidecar may step while inputs are linked.
    pub fn set_max_lead(&mut self, lead: Option<SimTime>) {
        self.max_lead = lead.map(|l| SimTime(l.0.max(1)));
    }

    /// Start retaining forwarded pin edges even after [`Self::recycle_consumed_edges`].
    pub fn start_edge_log(&mut self) {
        self.edge_log.get_or_insert_with(Vec::new);
    }

    /// All edges logged since [`Self::start_edge_log`].
    #[must_use]
    pub fn logged_edges(&self) -> Vec<PinEdge> {
        let Some(log) = &self.edge_log else {
            return Vec::new();
        };
        let mut out = log.clone();
        out.extend_from_slice(self.soc.pin_edges());
        out
    }

    /// Drop already-forwarded pin edges so long runs stay bounded in memory.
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

    fn err(&self, message: String) -> EngineError {
        EngineError {
            engine: self.name.clone(),
            at: self.soc.local_time(),
            message,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Engine for Esp32Engine {
    fn name(&self) -> &str {
        &self.name
    }

    fn local_time(&self) -> SimTime {
        self.soc.local_time()
    }

    fn is_quiescent(&self) -> bool {
        true
    }

    fn on_event(&mut self, ev: &Event, _cx: &mut SyncCtx<'_>) -> Result<(), EngineError> {
        if let Some((pin, level)) = decode_input_code(ev.code)
            && usize::from(pin) < GPIO_COUNT
            && (self.inputs >> pin) & 1 != 0
        {
            self.soc
                .set_pin_input_at(pin, level, ev.at)
                .map_err(|e| self.err(e.to_string()))?;
        }
        Ok(())
    }

    fn advance_to(&mut self, limit: SimTime, cx: &mut SyncCtx<'_>) -> Result<SimTime, EngineError> {
        let linked_inputs = self.inputs != 0;
        let effective_limit = match self.max_lead {
            Some(lead) if linked_inputs => limit.min(cx.now().saturating_add(lead)),
            _ => limit,
        };
        let reached = self
            .soc
            .step_until(effective_limit)
            .map_err(|e| self.err(e.to_string()))?;
        let edges = &self.soc.pin_edges()[self.sent..];
        self.sent = self.soc.pin_edges().len();
        let mut first: Option<SimTime> = None;
        for e in edges {
            for l in self.links.iter().filter(|l| l.pin == e.pin) {
                cx.schedule(e.at, l.target, pin_code(e.pin, e.out));
                first = Some(first.map_or(e.at, |f| f.min(e.at)));
            }
        }
        if let Some(f) = first {
            return Ok(f.max(SimTime(cx.now().0 + 1)));
        }
        Ok(reached)
    }
}
