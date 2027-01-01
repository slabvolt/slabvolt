//! Native Rust classic ESP32 (Xtensa LX6) SoC and [`slabvolt_core::Engine`] adapter.
//!
//! Runs classic ESP32 firmware directly on [`slabvolt_cpu_xtensa::XtensaHart`] with
//! zero external processes and full `wasm32-unknown-unknown` support.

use slabvolt_core::{Engine, EngineError, Event, SimTime, SyncCtx};
use slabvolt_cpu_xtensa::{HartConfig, StepOutcome, XtensaHart};
use slabvolt_soc_esp32c3::UartByte;

use crate::bus::Esp32Bus;
use crate::engine::{PinLink, decode_input_code, pin_code};
use crate::firmware::Esp32Image;
use crate::gpio::{GPIO_COUNT, PinEdge, PinOut};
use crate::map::{APB_CLK_HZ, DEFAULT_CPU_CLK_HZ};
use crate::soc::Esp32Error;

const PS_PER_SEC: u128 = 1_000_000_000_000;
const TIMG_SYNC_STRIDE: u64 = 32;

/// Native Rust classic ESP32 SoC: one Xtensa LX6 hart, memory map, and peripherals.
#[derive(Debug, Clone)]
pub struct Esp32NativeSoc {
    /// Xtensa LX6 CPU core.
    pub hart: XtensaHart,
    /// Classic ESP32 memory bus and MMIO peripherals.
    pub bus: Esp32Bus,
    pins: [PinOut; GPIO_COUNT],
    edges: Vec<PinEdge>,
    uart0_tx: Vec<UartByte>,
    local_time: SimTime,
    /// Fractional picoseconds carried across cycle conversions.
    cycle_rem_num: u128,
    /// Fractional numerator carried across APB timer tick conversions.
    apb_rem_num: u128,
    /// Total CPU cycles executed.
    cycles_executed: u64,
}

impl Default for Esp32NativeSoc {
    fn default() -> Self {
        Self::new()
    }
}

impl Esp32NativeSoc {
    /// Create a fresh classic ESP32 native SoC in reset state.
    #[must_use]
    pub fn new() -> Self {
        let bus = Esp32Bus::new();
        let pins = std::array::from_fn(|p| bus.gpio.pin_out(p as u8, &bus.io_mux));
        Self {
            hart: XtensaHart::new(HartConfig::default()),
            bus,
            pins,
            edges: Vec::new(),
            uart0_tx: Vec::new(),
            local_time: SimTime::ZERO,
            cycle_rem_num: 0,
            apb_rem_num: 0,
            cycles_executed: 0,
        }
    }

    /// Load a validated classic ESP32 ELF or `0xE9` binary image and reset PC to its entry point.
    ///
    /// # Errors
    ///
    /// Returns [`Esp32Error::InvalidImage`] if any segment is malformed or unmapped.
    pub fn load_image(&mut self, image: &Esp32Image) -> Result<(), Esp32Error> {
        let segments = image.segments()?;
        for seg in segments {
            self.bus
                .load_segment(seg.addr, &seg.data, seg.mem_len)
                .map_err(|e| Esp32Error::InvalidImage(format!("segment at 0x{:08x}: {e}", seg.addr)))?;
        }
        self.hart = XtensaHart::new(HartConfig {
            reset_pc: image.entry_point(),
            ..HartConfig::default()
        });
        // Initialise stack pointer (a1) to top of DRAM for bare-metal firmware without a ROM stub.
        self.hart.state_mut().write_a(1, 0x3FFF_F000);
        Ok(())
    }

    /// Current simulated time.
    #[must_use]
    pub const fn local_time(&self) -> SimTime {
        self.local_time
    }

    /// Total CPU cycles executed so far.
    #[must_use]
    pub const fn cycles(&self) -> u64 {
        self.cycles_executed
    }

    /// Current CPU clock frequency in Hz.
    #[must_use]
    pub fn cpu_hz(&self) -> u64 {
        let hz = self.bus.dport.cpu_hz();
        if hz == 0 { DEFAULT_CPU_CLK_HZ } else { hz }
    }

    /// Advance the native SoC until simulated time `limit`.
    ///
    /// # Errors
    ///
    /// Currently infallible for well-formed runs; returns `Result` for symmetry with [`crate::Esp32Soc`].
    pub fn step_until(&mut self, limit: SimTime) -> Result<SimTime, Esp32Error> {
        if limit <= self.local_time {
            return Ok(self.local_time);
        }
        let cpu_hz = u128::from(self.cpu_hz());
        let delta_ps = u128::from(limit.0 - self.local_time.0);
        let total_num = self.cycle_rem_num + delta_ps * cpu_hz;
        let target_cycles = (total_num / PS_PER_SEC) as u64;
        self.cycle_rem_num = total_num % PS_PER_SEC;

        let start_ps = self.local_time.0;
        let mut done: u64 = 0;
        let mut pending_apb_cycles: u64 = 0;

        while done < target_cycles {
            let outcome = self.hart.step(&mut self.bus);
            let step_cycles = match outcome {
                StepOutcome::Retired { cycles } | StepOutcome::Trapped { cycles, .. } => u64::from(cycles),
                StepOutcome::Waiting { cycles } => {
                    if self.hart.state().sr.intenable == 0 {
                        let rem = target_cycles - done;
                        self.tick_timers(pending_apb_cycles + rem, cpu_hz);
                        pending_apb_cycles = 0;
                        self.cycles_executed = self.cycles_executed.saturating_add(rem);
                        break;
                    }
                    u64::from(cycles)
                }
                StepOutcome::Halted(_) => {
                    let rem = target_cycles - done;
                    self.tick_timers(pending_apb_cycles + rem, cpu_hz);
                    pending_apb_cycles = 0;
                    break;
                }
            };

            done = done.saturating_add(step_cycles);
            self.cycles_executed = self.cycles_executed.saturating_add(step_cycles);
            pending_apb_cycles = pending_apb_cycles.saturating_add(step_cycles);

            if pending_apb_cycles >= TIMG_SYNC_STRIDE {
                self.tick_timers(pending_apb_cycles, cpu_hz);
                pending_apb_cycles = 0;
            }

            if self.bus.gpio_dirty || self.bus.uart0_dirty {
                let at = SimTime(
                    start_ps
                        .saturating_add(((u128::from(done) * PS_PER_SEC) / cpu_hz) as u64)
                        .min(limit.0),
                );
                if self.bus.gpio_dirty {
                    self.bus.gpio_dirty = false;
                    self.poll_gpio_edges(at);
                }
                if self.bus.uart0_dirty {
                    self.bus.uart0_dirty = false;
                    for byte in self.bus.uart0.drain_tx() {
                        self.uart0_tx.push(UartByte { at, byte });
                    }
                }
            }
        }

        if pending_apb_cycles > 0 {
            self.tick_timers(pending_apb_cycles, cpu_hz);
        }
        self.local_time = limit;
        Ok(self.local_time)
    }

    fn tick_timers(&mut self, cpu_cycles: u64, cpu_hz: u128) {
        if cpu_cycles == 0 {
            return;
        }
        let total = self.apb_rem_num + u128::from(cpu_cycles) * u128::from(APB_CLK_HZ);
        let apb_ticks = (total / cpu_hz) as u64;
        self.apb_rem_num = total % cpu_hz;
        if apb_ticks > 0 {
            self.bus.timg0.tick(apb_ticks);
            self.bus.timg1.tick(apb_ticks);
        }
    }

    fn poll_gpio_edges(&mut self, at: SimTime) {
        for pin in 0..GPIO_COUNT {
            let next = self.bus.gpio.pin_out(pin as u8, &self.bus.io_mux);
            if next != self.pins[pin] {
                self.pins[pin] = next;
                self.edges.push(PinEdge {
                    at,
                    pin: pin as u8,
                    out: next,
                });
            }
        }
    }

    /// Deliver an external logic level on `pin` (`0..40`) at simulated time `at`.
    ///
    /// # Errors
    ///
    /// Returns [`Esp32Error::InvalidPin`] if `pin >= 40`.
    pub fn set_pin_input_at(&mut self, pin: u8, level: bool, _at: SimTime) -> Result<(), Esp32Error> {
        if usize::from(pin) >= GPIO_COUNT {
            return Err(Esp32Error::InvalidPin(pin));
        }
        self.bus.gpio.set_input(pin, level);
        Ok(())
    }

    /// Push incoming bytes into UART0 RX FIFO.
    pub fn push_uart_rx(&mut self, bytes: &[u8]) {
        self.bus.uart0.push_rx(bytes);
    }

    /// Recorded GPIO output edges.
    #[must_use]
    pub fn pin_edges(&self) -> &[PinEdge] {
        &self.edges
    }

    /// Drop the oldest `count` recorded pin edges.
    pub fn drain_pin_edges(&mut self, count: usize) {
        let n = count.min(self.edges.len());
        self.edges.drain(..n);
    }

    /// Timestamped bytes emitted on UART0.
    #[must_use]
    pub fn uart_bytes(&self) -> &[UartByte] {
        &self.uart0_tx
    }

    /// Lossy UTF-8 view of UART0 output.
    #[must_use]
    pub fn uart_text(&self) -> String {
        let raw: Vec<u8> = self.uart0_tx.iter().map(|b| b.byte).collect();
        String::from_utf8_lossy(&raw).into_owned()
    }
}

/// Classic ESP32 [`Engine`] adapter backed by the native Rust [`Esp32NativeSoc`].
#[derive(Debug)]
pub struct Esp32NativeEngine {
    name: String,
    /// Underlying native classic ESP32 SoC.
    pub soc: Esp32NativeSoc,
    links: Vec<PinLink>,
    sent: usize,
    inputs: u64,
    max_lead: Option<SimTime>,
    edge_log: Option<Vec<PinEdge>>,
}

impl Esp32NativeEngine {
    /// Wrap a native classic ESP32 SoC for kernel co-simulation.
    #[must_use]
    pub fn new(name: &str, soc: Esp32NativeSoc) -> Self {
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

    /// Accept external [`crate::input_code`] events on `pin`, starting at `level`.
    pub fn link_input(&mut self, pin: u8, level: bool) {
        if usize::from(pin) < GPIO_COUNT {
            self.inputs |= 1u64 << pin;
            let _ = self.soc.set_pin_input_at(pin, level, self.soc.local_time());
        }
    }

    /// Bound how far ahead of the slice start the CPU may step while inputs are linked.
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

impl Engine for Esp32NativeEngine {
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
