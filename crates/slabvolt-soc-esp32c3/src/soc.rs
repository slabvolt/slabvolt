//! The ESP32-C3 as a whole: hart, bus and time-stamped outputs.

use slabvolt_core::SimTime;
use slabvolt_cpu_riscv::{BusError, Hart, HartConfig, HartState, RunExit, StepOutcome};
use slabvolt_firmware::{ElfImage, EspImage};
use thiserror::Error;

use crate::boot::{self, FlashBoot, FlashBootError};
use crate::bus::SocBus;
use crate::gpio::{GPIO_COUNT, PinOut};
use crate::map::{self, within};
use crate::rom::RomImage;
use crate::system::System;
use crate::watchdog::{ResetKind, WatchdogReset};

/// A pin output change, stamped with the hart time of the instruction
/// that caused it (the end of that instruction), or for a pin driven by a
/// peripheral (the LEDC), with the exact time of the peripheral's output
/// change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinEdge {
    /// When.
    pub at: SimTime,
    /// GPIO number.
    pub pin: u8,
    /// New output state.
    pub out: PinOut,
}

/// A byte written to UART0, stamped like [`PinEdge`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UartByte {
    /// When.
    pub at: SimTime,
    /// The byte.
    pub byte: u8,
}

/// Why firmware could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LoadError {
    /// A segment does not fit any ESP32-C3 memory.
    #[error("segment at {addr:#010x} ({len} bytes) is outside the ESP32-C3 memory map")]
    Unmapped {
        /// Segment address.
        addr: u32,
        /// Segment size in memory.
        len: u32,
    },
    /// A flash image built for another chip.
    #[error("image is for chip id {0}, not the ESP32-C3 (5)")]
    WrongChip(u16),
    /// Two flash-window segments need the same flash bytes. IROM and DROM
    /// share one MMU table, so offset `x` of both windows is the same flash
    /// byte under direct boot's identity layout.
    #[error("segment at {addr:#010x} overlaps another flash-window segment in flash")]
    FlashOverlap {
        /// Segment address.
        addr: u32,
    },
}

/// What direct boot loaded, kept so a watchdog reset can boot it again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BootImage {
    entry: u32,
    chunks: Vec<(u32, Vec<u8>)>,
}

/// How the chip came up, so a reset can do it again.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Boot {
    /// Direct boot of an ELF or image given by the caller.
    Image(BootImage),
    /// ROM-lite boot from the flash contents.
    Flash,
}

/// An ESP32-C3: one RV32IMC hart, its memory map and peripherals.
#[derive(Debug, Clone)]
pub struct Esp32c3 {
    /// The CPU core.
    pub hart: Hart,
    /// Memories and peripherals.
    pub bus: SocBus,
    pins: [PinOut; GPIO_COUNT],
    edges: Vec<PinEdge>,
    uart: Vec<UartByte>,
    boot: Option<Boot>,
    boot_watchdogs: bool,
    resets: Vec<WatchdogReset>,
    /// The CPU clock the hart runs at (from [`SocBus::system`]).
    cpu_hz: u64,
    /// Whether Espressif's mask ROM has been loaded via [`Self::power_on_rom`].
    rom_loaded: bool,
    /// Symbols retained from the most recently loaded ELF / ROM image.
    symbols: Vec<slabvolt_firmware::Symbol>,
}

impl Default for Esp32c3 {
    fn default() -> Self {
        Self::new()
    }
}

/// The ESP32-C3 image header's chip id.
pub const CHIP_ID: u16 = 5;

impl Esp32c3 {
    /// Power-on state. The PC is the ROM reset vector until firmware is
    /// loaded. Watchdogs are idle, as if a bootloader had dealt with them
    /// (see [`Self::arm_boot_watchdogs`]), and the CPU runs at 160 MHz from
    /// the PLL, as ESP-IDF and esp-hal apps set it up;
    /// [`Self::power_on_rom`] starts from the reset clock instead.
    pub fn new() -> Self {
        let mut bus = SocBus::new();
        bus.system = System::pll_160mhz();
        let cpu_hz = bus.system.cpu_hz();
        let pins = std::array::from_fn(|p| bus.gpio.pin_out(p));
        Self {
            hart: Hart::new(HartConfig::esp32c3()),
            bus,
            pins,
            edges: Vec::new(),
            uart: Vec::new(),
            boot: None,
            boot_watchdogs: false,
            resets: Vec::new(),
            cpu_hz,
            rom_loaded: false,
            symbols: Vec::new(),
        }
    }

    /// The CPU clock frequency the hart runs at now.
    pub fn cpu_hz(&self) -> u64 {
        self.cpu_hz
    }

    /// Retime the hart if the SYSTEM clock configuration changed.
    fn apply_cpu_clock(&mut self) {
        let hz = self.bus.system.cpu_hz();
        if hz != self.cpu_hz {
            self.cpu_hz = hz;
            self.hart.set_clock_hz(hz);
        }
    }

    /// Leave the watchdogs as the ROM does after a power-on reset into
    /// flash boot: TIMG0's MWDT (stage 0 system reset after 325 ms) and the
    /// RWDT (about 1.5 s) under flash boot protection, and the super
    /// watchdog (1 s) running. Firmware must disable or feed them, as on
    /// hardware. They are armed again after every core or system reset.
    pub fn arm_boot_watchdogs(&mut self) {
        self.boot_watchdogs = true;
        self.bus.arm_boot_watchdogs(self.hart.local_time());
    }

    /// Put the mask ROM in place and reset into it, as at power-on: the
    /// hart starts at the reset vector `0x4000_0000` and the ROM boots from
    /// whatever the flash holds (see [`crate::rom`]). Resets later run the
    /// ROM again.
    pub fn power_on_rom(&mut self, rom: &RomImage) {
        // The ROM region is exactly the image size, so this cannot fail.
        let _ = self.bus.load(map::IROM_INTERNAL.0, rom.bytes());
        self.rom_loaded = true;
        self.boot = None;
        self.hart.reset();
        // The ROM starts on the reset clock (XTAL / 2) and sets its own.
        self.bus.system = System::new();
        self.apply_cpu_clock();
        if self.bus.strapping == crate::bus::STRAP_SPI_BOOT {
            // Hardware arms the flash boot protection at reset.
            self.arm_boot_watchdogs();
        }
    }

    /// Boot what the flash holds, as the ROM and the second-stage
    /// bootloader would, without executing them ("ROM-lite", see
    /// [`crate::boot`]). Resets boot the flash again.
    pub fn boot_flash(&mut self) -> Result<FlashBoot, FlashBootError> {
        let booted = boot::boot(&mut self.bus)?;
        self.bus.system = System::pll_160mhz();
        self.apply_cpu_clock();
        self.hart.set_pc(booted.entry());
        self.bus.mark_icache_stale();
        self.boot = Some(Boot::Flash);
        Ok(booted)
    }

    /// Write `bytes` to the flash chip at `offset` (as `esptool
    /// write_flash` would; erased bytes are `0xFF`).
    pub fn write_flash(&mut self, offset: u32, bytes: &[u8]) {
        self.bus.flash.write_raw(offset, bytes);
        self.bus.mark_icache_stale();
    }

    /// Direct boot from an ELF: copy every segment into its memory (`.bss`
    /// zero-filled) and jump to the entry point, as if a bootloader had
    /// done it. Segments in the IROM/DROM cache windows are written to flash
    /// at their window offset and the MMU maps those pages one to one
    /// (enabling the cache), so code and data in both windows must not
    /// share flash bytes (the two windows share one MMU table).
    pub fn load_elf(&mut self, img: &ElfImage) -> Result<(), LoadError> {
        let chunks = img
            .segments
            .iter()
            .map(|s| {
                let mut bytes = s.data.clone();
                bytes.resize(s.mem_size as usize, 0);
                (s.vaddr, bytes)
            })
            .collect();
        self.symbols = img.symbols.clone();
        self.symbols.sort_by_key(|s| s.value);
        self.boot_from(BootImage {
            entry: img.entry,
            chunks,
        })
    }

    /// Whether the real mask ROM has been fetched and loaded via [`Self::power_on_rom`].
    #[must_use]
    pub fn rom_loaded(&self) -> bool {
        self.rom_loaded
    }

    /// Symbols retained from the loaded ELF image, sorted by address.
    #[must_use]
    pub fn symbols(&self) -> &[slabvolt_firmware::Symbol] {
        &self.symbols
    }

    /// Look up the symbol covering `addr`, returning `(name, offset_from_start)`.
    #[must_use]
    pub fn symbol_at(&self, addr: u32) -> Option<(&str, u32)> {
        let idx = self.symbols.partition_point(|s| s.value <= addr);
        let sym = self.symbols.get(idx.checked_sub(1)?)?;
        let off = addr - sym.value;
        let inside = if sym.size > 0 { off < sym.size } else { off == 0 };
        inside.then_some((sym.name.as_str(), off))
    }

    /// Direct boot from an ESP flash image (an app `.bin` as written by
    /// `esptool elf2image`): load each segment at its address and jump to
    /// the entry point. Padding segments (load address 0) are skipped.
    /// Flash-window segments are placed as in [`Self::load_elf`] (identity
    /// layout), not where the image file puts them; to boot an image the
    /// way the bootloader does, from its place in flash, use
    /// [`Self::boot_flash`].
    pub fn load_flash_image(&mut self, img: &EspImage) -> Result<(), LoadError> {
        if img.chip_id != CHIP_ID {
            return Err(LoadError::WrongChip(img.chip_id));
        }
        let chunks = img
            .segments
            .iter()
            .filter(|s| s.addr != 0)
            .map(|s| (s.addr, s.data.clone()))
            .collect();
        self.boot_from(BootImage {
            entry: img.entry,
            chunks,
        })
    }

    fn boot_from(&mut self, boot: BootImage) -> Result<(), LoadError> {
        let mut used: Vec<(u32, u32)> = Vec::new();
        for (addr, bytes) in &boot.chunks {
            let unmapped = |BusError { .. }| LoadError::Unmapped {
                addr: *addr,
                len: bytes.len() as u32,
            };
            if within(map::IROM_FLASH, *addr, bytes.len() as u32) || within(map::DROM_FLASH, *addr, bytes.len() as u32)
            {
                let (start, end) = self.bus.place_in_flash(*addr, bytes).map_err(unmapped)?;
                if used.iter().any(|&(s, e)| start < e && s < end) {
                    return Err(LoadError::FlashOverlap { addr: *addr });
                }
                used.push((start, end));
            } else {
                self.bus.load(*addr, bytes).map_err(unmapped)?;
            }
        }
        if !used.is_empty() {
            self.bus.cache.enable();
        }
        self.bus.system = System::pll_160mhz();
        self.apply_cpu_clock();
        self.hart.set_pc(boot.entry);
        self.bus.mark_icache_stale();
        self.boot = Some(Boot::Image(boot));
        Ok(())
    }

    /// Run one stretch: until `deadline`, a sync point or a stop. Timer,
    /// watchdog, PWM and ADC events up to the deadline are handled on the
    /// way (the hart stops at each one, so interrupts are raised at the
    /// right time); sync points are handled (writes applied, pin edges and
    /// UART bytes stamped) before returning. An event that changes a pin
    /// also ends the stretch, as [`RunExit::SyncRequested`].
    /// [`RunExit::WaitingForInterrupt`] means the hart sleeps in `wfi` with
    /// nothing due before `deadline`.
    pub fn run_slice(&mut self, deadline: SimTime) -> RunExit {
        loop {
            let now = self.hart.local_time();
            let event = self.bus.next_event().map(|t| t.max(now)).filter(|&t| t <= deadline);
            let stop = event.unwrap_or(deadline);
            let exit = self.hart.run_until(&mut self.bus, stop);
            match exit {
                RunExit::SyncRequested(_) => {
                    self.sync();
                    return exit;
                }
                RunExit::BudgetExhausted | RunExit::WaitingForInterrupt if event.is_some() => {
                    self.hart.idle_until(stop);
                    let edges = self.edges.len();
                    self.sync();
                    if self.edges.len() > edges {
                        return RunExit::SyncRequested(self.hart.pc());
                    }
                    if self.bus.i2c_blocked(self.hart.local_time()) {
                        // I2C0 needs line levels from beyond the input
                        // horizon: let the circuit catch up first.
                        return RunExit::Deferred(self.hart.pc());
                    }
                    if stop >= deadline {
                        return exit;
                    }
                }
                RunExit::BudgetExhausted | RunExit::Breakpoint(_) | RunExit::Halted(_) => {
                    self.sync();
                    return exit;
                }
                other => return other,
            }
        }
    }

    /// Run until `deadline` or a stop other than a sync point. A hart
    /// sleeping in `wfi` sleeps through to the deadline (returning
    /// [`RunExit::WaitingForInterrupt`]).
    pub fn run_until(&mut self, deadline: SimTime) -> RunExit {
        loop {
            match self.run_slice(deadline) {
                RunExit::SyncRequested(_) => {}
                RunExit::WaitingForInterrupt => {
                    self.hart.idle_until(deadline);
                    return RunExit::WaitingForInterrupt;
                }
                other => return other,
            }
        }
    }

    /// Bring the peripherals to the hart's time: apply pending writes, fire
    /// timers and watchdogs, update the interrupt line, stamp outputs.
    fn sync(&mut self) {
        let now = self.hart.local_time();
        if let Some(r) = self.bus.settle(now) {
            self.watchdog_reset(r);
        }
        self.apply_cpu_clock();
        for byte in self.bus.take_uart_tx() {
            if self.uart.len() >= Self::UART_LOG_CAPACITY {
                let extra = self.uart.len() + 1 - Self::UART_LOG_CAPACITY;
                self.uart.drain(..extra);
            }
            self.uart.push(UartByte { at: now, byte });
            // The same byte leaves on U0TXD, bit by bit.
            self.bus.uart0.queue_tx(now, byte, crate::uart::APB_HZ);
        }
        for byte in self.bus.take_uart1_tx() {
            self.bus.uart1.queue_tx(now, byte, crate::uart::APB_HZ);
        }
        if self.apply_output_changes() {
            self.bus.inputs_changed();
        }
        self.hart.set_interrupt_lines(self.bus.cpu_lines());
        if self.bus.take_pins_dirty() {
            self.stamp_pins(now);
        }
    }

    /// Put the PWM, UART TX and I2C output changes on their GPIO matrix
    /// signals, each at its own time, and stamp the pin edges. Returns
    /// whether there were any.
    fn apply_output_changes(&mut self) -> bool {
        // (time, GPIO matrix signal, level), or an LEDC change.
        let mut changes: Vec<(SimTime, Result<crate::ledc::SignalChange, usize>, bool)> = self
            .bus
            .take_signal_changes()
            .into_iter()
            .map(|c| (c.at, Ok(c), c.level))
            .collect();
        changes.extend(
            self.bus
                .uart0
                .take_tx_edges()
                .into_iter()
                .map(|e| (e.at, Err(crate::gpio::U0TXD_OUT), e.level)),
        );
        changes.extend(
            self.bus
                .uart0
                .take_rts_edges()
                .into_iter()
                .map(|e| (e.at, Err(crate::gpio::U0RTS_OUT), e.level)),
        );
        changes.extend(
            self.bus
                .uart1
                .take_tx_edges()
                .into_iter()
                .map(|e| (e.at, Err(crate::gpio::U1TXD_OUT), e.level)),
        );
        changes.extend(
            self.bus
                .uart1
                .take_rts_edges()
                .into_iter()
                .map(|e| (e.at, Err(crate::gpio::U1RTS_OUT), e.level)),
        );
        changes.extend(
            self.bus
                .take_i2c_changes()
                .into_iter()
                .map(|c| (c.at, Err(c.signal), c.level)),
        );
        changes.extend(
            self.bus
                .spi2
                .take_signal_changes()
                .into_iter()
                .map(|c| (c.at, Err(c.signal), c.level)),
        );
        changes.extend(
            self.bus
                .rmt
                .take_changes()
                .into_iter()
                .map(|c| (c.at, Err(c.signal), c.level)),
        );
        changes.sort_by_key(|c| c.0);
        for &(at, change, level) in &changes {
            match change {
                Ok(c) => self.bus.apply_signal(c),
                Err(signal) => self.bus.gpio.set_output_signal(signal, level),
            }
            self.bus.route_rmt_inputs(at);
            self.stamp_pins(at);
        }
        !changes.is_empty()
    }

    /// Record a [`PinEdge`] at `at` for every pin whose output changed.
    fn stamp_pins(&mut self, at: SimTime) {
        for (pin, old) in self.pins.iter_mut().enumerate() {
            let new = self.bus.gpio.pin_out(pin);
            if new != *old {
                *old = new;
                self.edges.push(PinEdge {
                    at,
                    pin: pin as u8,
                    out: new,
                });
            }
        }
    }

    /// Perform a watchdog reset and boot again (the ROM would reload the
    /// app from flash; direct boot reloads the image it was given).
    fn watchdog_reset(&mut self, r: WatchdogReset) {
        self.resets.push(r);
        self.hart.reset();
        self.bus.reset_peripherals(r.kind);
        self.apply_cpu_clock();
        self.bus.rtc_cntl.set_reset_cause(r.cause_code());
        if self.boot_watchdogs && r.kind != ResetKind::Cpu {
            self.bus.arm_boot_watchdogs(self.hart.local_time());
        }
        match self.boot.take() {
            // It loaded before, so it loads again.
            Some(Boot::Image(image)) => {
                let _ = self.boot_from(image);
            }
            Some(Boot::Flash) => {
                let _ = self.boot_flash();
            }
            // The ROM runs again from the reset vector.
            None => {}
        }
    }

    /// Execute a single instruction on the hart and synchronize peripherals.
    pub fn step_instruction(&mut self) -> StepOutcome {
        let out = self.hart.step(&mut self.bus);
        self.sync();
        out
    }

    /// Perform a clean debugger/system reset without recording a watchdog
    /// reset: resets the hart and peripherals, reloads the booted image (if
    /// any), and leaves the hart ready at its reset/entry PC.
    pub fn reset(&mut self) {
        self.hart.reset();
        self.bus.reset_peripherals(ResetKind::System);
        self.apply_cpu_clock();
        match self.boot.take() {
            Some(Boot::Image(image)) => {
                let _ = self.boot_from(image);
            }
            Some(Boot::Flash) => {
                let _ = self.boot_flash();
            }
            None => {}
        }
        self.stamp_pins(self.hart.local_time());
    }

    /// Perform an external chip reset (EN pin, power-on, or auto-reset into
    /// download mode).
    ///
    /// `ResetKind::Core` models an EN-pin reset (preserves RTC fast memory);
    /// `ResetKind::System` models a full power-on reset. When `strapping` is
    /// `Some`, `GPIO_STRAP_REG` is latched to that value before rebooting
    /// (for example [`crate::bus::STRAP_DOWNLOAD`] or [`crate::bus::STRAP_SPI_BOOT`]).
    pub fn external_reset(&mut self, kind: ResetKind, strapping: Option<u32>) {
        if let Some(strap) = strapping {
            self.bus.strapping = strap;
        }
        self.hart.reset();
        self.bus.reset_peripherals(kind);
        self.apply_cpu_clock();
        self.bus
            .rtc_cntl
            .set_reset_cause(crate::rtc_cntl::reset_cause::POWER_ON);
        if self.boot_watchdogs && kind != ResetKind::Cpu {
            self.bus.arm_boot_watchdogs(self.hart.local_time());
        }
        match self.boot.take() {
            Some(Boot::Image(image)) => {
                let _ = self.boot_from(image);
            }
            Some(Boot::Flash) => {
                let _ = self.boot_flash();
            }
            None => {}
        }
    }

    /// Watchdog resets so far, oldest first.
    pub fn resets(&self) -> &[WatchdogReset] {
        &self.resets
    }

    /// Whether the hart is sleeping in `wfi`.
    pub fn is_sleeping(&self) -> bool {
        self.hart.state() == HartState::WaitingForInterrupt
    }

    /// Set the level the outside world puts on `pin` (it must be marked
    /// external with [`crate::gpio::Gpio::set_external`] to override the
    /// pin's own loopback), at the hart's current time: `GPIO_IN`, pin
    /// interrupts and the interrupt lines update at once.
    pub fn set_pin_input(&mut self, pin: usize, level: bool) {
        self.set_pin_input_at(pin, level, self.hart.local_time());
    }

    /// Set the pad level of `pin` from outside, as of time `at` (not
    /// before the last such change). Peripherals that follow pin levels in
    /// time (I2C0) see the change at `at` even when the hart has run
    /// ahead; output changes they make in response are stamped at their
    /// own times (see [`Self::pin_edges`]).
    pub fn set_pin_input_at(&mut self, pin: usize, level: bool, at: SimTime) {
        self.bus.before_pin_input(at);
        self.bus.gpio.set_input(pin, level);
        self.bus.after_pin_input(at);
        self.bus.inputs_changed();
        if self.apply_output_changes() {
            self.bus.inputs_changed();
        }
        self.hart.set_interrupt_lines(self.bus.cpu_lines());
    }

    /// Set the voltage the SAR ADC sees on GPIO `pad` (0 to 5) when no
    /// sample comes from a linked analog engine (see
    /// [`crate::Esp32c3Engine::link_adc`]).
    pub fn set_adc_input(&mut self, pad: u8, volts: f64) {
        self.bus.saradc.set_input(pad, volts);
    }

    /// Current output state of `pin`.
    pub fn pin(&self, pin: usize) -> PinOut {
        self.pins[pin]
    }

    /// All pin edges so far.
    pub fn pin_edges(&self) -> &[PinEdge] {
        &self.edges
    }

    /// Drop the first `n` recorded edges (already forwarded by the engine).
    pub fn drain_pin_edges(&mut self, n: usize) {
        let n = n.min(self.edges.len());
        if n > 0 {
            self.edges.drain(..n);
        }
    }

    /// Remove and return the pin edges recorded so far.
    pub fn take_pin_edges(&mut self) -> Vec<PinEdge> {
        std::mem::take(&mut self.edges)
    }

    /// Maximum TX bytes retained in the SoC UART log (oldest are dropped).
    pub const UART_LOG_CAPACITY: usize = 64 * 1024;

    /// Everything written to UART0 so far (at most [`Self::UART_LOG_CAPACITY`] bytes).
    pub fn uart_bytes(&self) -> &[UartByte] {
        &self.uart
    }

    /// UART0 output as text (lossy UTF-8).
    pub fn uart_text(&self) -> String {
        String::from_utf8_lossy(&self.uart.iter().map(|b| b.byte).collect::<Vec<_>>()).into_owned()
    }

    /// Queue host (or test) bytes for UART0 RX. They land in the FIFO one
    /// frame at a time at the configured baud rate, starting from the hart's
    /// current time.
    pub fn push_uart_rx(&mut self, bytes: &[u8]) {
        self.bus
            .uart0
            .queue_rx(self.hart.local_time(), bytes, crate::uart::APB_HZ);
    }
}
