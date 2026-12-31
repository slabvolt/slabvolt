//! Motorola MC6850 / Hitachi HD63B50P ACIA (`rust:mc6850`).
//!
//! Implements control/status/TX/RX registers, baud divider (`/1`, `/16`, `/64`),
//! open-drain `/IRQ`, 1.5 MHz maximum data-clock check (`ACIA_MAX_CLOCK_HZ`),
//! floating `RXDATA` rejection (no fake idle-high), and `R/W` hold checks
//! against `E` falling (`t_ah = 10 ns`).

use slabvolt_core::SimTime;
use slabvolt_digital::{DigitalCtx, DigitalDevice, DriverId, Logic, NetChange, NetId};

/// Maximum rated RXCLK / TXCLK frequency for the HD63B50 / MC68B50 ACIA (1.5 MHz).
pub const ACIA_MAX_CLOCK_HZ: f64 = 1_500_000.0;

/// Minimum `R/W` and address hold time after `E` falls (HD63B50 datasheet `t_AH`).
pub const ACIA_RW_HOLD_TIME: SimTime = SimTime::from_ns(10);

/// Pin bundle for [`Mc6850Acia`].
#[derive(Debug, Clone, Copy)]
pub struct Mc6850Pins {
    /// Enable clock (`E`, active high).
    pub e: NetId,
    /// Chip select 0 (`CS0`, active high).
    pub cs0: NetId,
    /// Chip select 1 (`CS1`, active high).
    pub cs1: NetId,
    /// Chip select 2 (`/CS2`, active low).
    pub cs2: NetId,
    /// Register select (`RS`: Low = Control/Status, High = Data).
    pub rs: NetId,
    /// Read/Write (`R/W`: High = Read, Low = Write).
    pub rw: NetId,
    /// Bidirectional data bus nets D0..D7 (LSB first).
    pub d: [NetId; 8],
    /// Bidirectional data bus drivers D0..D7 (LSB first).
    pub d_drv: [DriverId; 8],
    /// Transmit clock (`TXCLK`).
    pub txclk: NetId,
    /// Receive clock (`RXCLK`).
    pub rxclk: NetId,
    /// Serial transmit output driver (`TXDATA`).
    pub txdata_drv: DriverId,
    /// Serial receive input net (`RXDATA`).
    pub rxdata: NetId,
    /// Open-drain interrupt request output driver (`/IRQ`).
    pub irq_drv: DriverId,
    /// Clear to send (`/CTS`, active low).
    pub cts: NetId,
    /// Data carrier detect (`/DCD`, active low).
    pub dcd: NetId,
}

/// Hitachi HD63B50P / Motorola MC6850 Asynchronous Communications Interface Adapter.
pub struct Mc6850Acia {
    name: String,
    pins: Mc6850Pins,
    control: u8,
    master_reset: bool,
    // Bus cycle state
    selected_on_e: bool,
    e_rose_at: Option<SimTime>,
    e_fell_at: Option<SimTime>,
    latched_write: bool,
    latched_rs: bool,
    latched_data: Option<u8>,
    rw_changed_while_e_high: bool,
    // TX state
    tx_buffer: Option<u8>,
    tx_shift: Option<(u16, u8)>, // (bits_lsb_first, remaining_bits)
    tx_div_count: u32,
    last_txclk_rise: Option<SimTime>,
    // RX state
    rx_buffer: Option<u8>,
    rx_overrun: bool,
    rx_framing_err: bool,
    rx_active: bool,
    rx_countdown: u32,
    rx_bit_index: u8,
    rx_shift: u8,
    rx_prev_logic: Logic,
    last_rxclk_rise: Option<SimTime>,
    // Warning deduplication flags
    warned_clock: bool,
    warned_rw_hold: bool,
    warned_floating_rx: bool,
}

impl Mc6850Acia {
    /// Create a new 6850 ACIA instance.
    #[must_use]
    pub fn new(name: impl Into<String>, pins: Mc6850Pins) -> Self {
        Self {
            name: name.into(),
            pins,
            control: 0x03,
            master_reset: true,
            selected_on_e: false,
            e_rose_at: None,
            e_fell_at: None,
            latched_write: false,
            latched_rs: false,
            latched_data: None,
            rw_changed_while_e_high: false,
            tx_buffer: None,
            tx_shift: None,
            tx_div_count: 0,
            last_txclk_rise: None,
            rx_buffer: None,
            rx_overrun: false,
            rx_framing_err: false,
            rx_active: false,
            rx_countdown: 0,
            rx_bit_index: 0,
            rx_shift: 0,
            rx_prev_logic: Logic::Unknown,
            last_rxclk_rise: None,
            warned_clock: false,
            warned_rw_hold: false,
            warned_floating_rx: false,
        }
    }

    fn divider(&self) -> u32 {
        match self.control & 0x03 {
            0b00 => 1,
            0b01 => 16,
            0b10 => 64,
            _ => 16,
        }
    }

    fn is_selected(&self, ctx: &DigitalCtx<'_>) -> bool {
        ctx.read(self.pins.cs0).is_high() && ctx.read(self.pins.cs1).is_high() && ctx.read(self.pins.cs2).is_low()
    }

    fn status_byte(&self, ctx: &DigitalCtx<'_>) -> u8 {
        let rdrf = u8::from(self.rx_buffer.is_some());
        let cts_high = !ctx.read(self.pins.cts).is_low();
        let dcd_high = !ctx.read(self.pins.dcd).is_low();
        let tdre = u8::from(self.tx_buffer.is_none() && !cts_high);
        let fe = u8::from(self.rx_framing_err);
        let ovrn = u8::from(self.rx_overrun);
        let rx_ie = (self.control & 0x80) != 0;
        let tx_ie = ((self.control >> 5) & 0x03) == 0b01;
        let irq = u8::from((rx_ie && rdrf != 0) || (tx_ie && tdre != 0));
        rdrf | (tdre << 1)
            | (u8::from(dcd_high) << 2)
            | (u8::from(cts_high) << 3)
            | (fe << 4)
            | (ovrn << 5)
            | (irq << 7)
    }

    fn update_irq(&self, ctx: &mut DigitalCtx<'_>) {
        let irq_active = (self.status_byte(ctx) & 0x80) != 0;
        // Open-drain /IRQ: pull low when active, HighZ when inactive.
        ctx.drive(self.pins.irq_drv, if irq_active { Logic::Low } else { Logic::HighZ });
    }

    fn check_clock_rate(warned_clock: &mut bool, ctx: &mut DigitalCtx<'_>, last: &mut Option<SimTime>, pin_name: &str) {
        let now = ctx.now();
        if let Some(prev) = *last {
            let dt_ps = now.0.saturating_sub(prev.0);
            if dt_ps > 0 {
                let freq_hz = 1e12 / (dt_ps as f64);
                if freq_hz > ACIA_MAX_CLOCK_HZ && !*warned_clock {
                    *warned_clock = true;
                    ctx.warn(format!(
                        "{pin_name} frequency {:.3} MHz exceeds 1.5 MHz rated maximum (HD63B50/MC6850 fc)",
                        freq_hz / 1e6
                    ));
                }
            }
        }
        *last = Some(now);
    }

    fn step_txclk(&mut self, ctx: &mut DigitalCtx<'_>) {
        Self::check_clock_rate(&mut self.warned_clock, ctx, &mut self.last_txclk_rise, "TXCLK");
        if self.master_reset {
            ctx.drive(self.pins.txdata_drv, Logic::High);
            return;
        }
        let div = self.divider();
        self.tx_div_count += 1;
        if self.tx_div_count < div {
            return;
        }
        self.tx_div_count = 0;

        if let Some((mut frame, mut rem)) = self.tx_shift {
            let bit = (frame & 1) != 0;
            ctx.drive(self.pins.txdata_drv, Logic::from_bool(bit));
            frame >>= 1;
            rem -= 1;
            self.tx_shift = if rem > 0 { Some((frame, rem)) } else { None };
        } else if let Some(byte) = self.tx_buffer.take() {
            // 8N1 frame: start(0), D0..D7, stop(1).
            let frame: u16 = ((byte as u16) << 1) | (1 << 9);
            // Emit start bit immediately on this baud tick, 9 bits remain.
            ctx.drive(self.pins.txdata_drv, Logic::Low);
            self.tx_shift = Some((frame >> 1, 9));
            self.update_irq(ctx);
        } else {
            ctx.drive(self.pins.txdata_drv, Logic::High);
        }
    }

    fn step_rxclk(&mut self, ctx: &mut DigitalCtx<'_>) {
        Self::check_clock_rate(&mut self.warned_clock, ctx, &mut self.last_rxclk_rise, "RXCLK");
        let rx = ctx.read(self.pins.rxdata);
        if matches!(rx, Logic::HighZ | Logic::Unknown) {
            if !self.warned_floating_rx {
                self.warned_floating_rx = true;
                ctx.warn("RXDATA is floating (HighZ/Unknown); add a pull-up or drive idle-high");
            }
            self.rx_prev_logic = rx;
            return;
        }
        if self.master_reset {
            self.rx_prev_logic = rx;
            return;
        }
        let div = self.divider();
        if !self.rx_active {
            // Detect valid High -> Low start-bit edge (never from floating HighZ!).
            if self.rx_prev_logic.is_high() && rx.is_low() {
                self.rx_active = true;
                self.rx_countdown = (div / 2).max(1);
                self.rx_bit_index = 0;
                self.rx_shift = 0;
            }
            self.rx_prev_logic = rx;
            return;
        }
        self.rx_prev_logic = rx;
        self.rx_countdown = self.rx_countdown.saturating_sub(1);
        if self.rx_countdown > 0 {
            return;
        }
        match self.rx_bit_index {
            0 => {
                // Center of start bit: confirm still low.
                if rx.is_low() {
                    self.rx_bit_index = 1;
                    self.rx_countdown = div;
                } else {
                    self.rx_active = false;
                }
            }
            1..=8 => {
                if rx.is_high() {
                    self.rx_shift |= 1 << (self.rx_bit_index - 1);
                }
                self.rx_bit_index += 1;
                self.rx_countdown = div;
            }
            _ => {
                // Stop bit.
                self.rx_active = false;
                if rx.is_high() {
                    if self.rx_buffer.is_some() {
                        self.rx_overrun = true;
                    }
                    self.rx_buffer = Some(self.rx_shift);
                    self.rx_framing_err = false;
                    self.update_irq(ctx);
                } else {
                    self.rx_framing_err = true;
                }
            }
        }
    }

    fn commit_write(&mut self, ctx: &mut DigitalCtx<'_>, rs_high: bool, val: u8) {
        if !rs_high {
            self.control = val;
            if (val & 0x03) == 0b11 {
                self.master_reset = true;
                self.tx_buffer = None;
                self.tx_shift = None;
                self.rx_buffer = None;
                self.rx_overrun = false;
                self.rx_framing_err = false;
                self.rx_active = false;
                ctx.drive(self.pins.txdata_drv, Logic::High);
            } else {
                self.master_reset = false;
            }
            self.update_irq(ctx);
        } else if !self.master_reset {
            self.tx_buffer = Some(val);
            self.update_irq(ctx);
        }
    }
}

impl DigitalDevice for Mc6850Acia {
    fn name(&self) -> &str {
        &self.name
    }

    fn init(&mut self, ctx: &mut DigitalCtx<'_>) {
        ctx.drive(self.pins.txdata_drv, Logic::High);
        ctx.drive(self.pins.irq_drv, Logic::HighZ);
        ctx.tristate_bus_after(&self.pins.d_drv, SimTime::ZERO);
        self.rx_prev_logic = ctx.read(self.pins.rxdata);
    }

    fn on_net_change(&mut self, ctx: &mut DigitalCtx<'_>, change: NetChange) {
        if change.net == self.pins.txclk && change.is_rising() {
            self.step_txclk(ctx);
        }
        if change.net == self.pins.rxclk && change.is_rising() {
            self.step_rxclk(ctx);
        }
        if change.net == self.pins.rw {
            if self.selected_on_e && ctx.read(self.pins.e).is_high() {
                self.rw_changed_while_e_high = true;
            } else if let Some(fell) = self.e_fell_at {
                let dt = SimTime(ctx.now().0.saturating_sub(fell.0));
                if dt < ACIA_RW_HOLD_TIME && !self.warned_rw_hold {
                    self.warned_rw_hold = true;
                    ctx.warn(format!(
                        "R/W changed {} ns after E fell (datasheet t_AH min {} ns)",
                        dt.0 / 1_000,
                        ACIA_RW_HOLD_TIME.0 / 1_000
                    ));
                }
            }
        }
        if change.net == self.pins.e {
            if change.is_rising() {
                self.selected_on_e = self.is_selected(ctx);
                self.e_rose_at = Some(ctx.now());
                self.rw_changed_while_e_high = false;
                if self.selected_on_e {
                    let rw_read = ctx.read(self.pins.rw).is_high();
                    let rs_high = ctx.read(self.pins.rs).is_high();
                    self.latched_write = !rw_read;
                    self.latched_rs = rs_high;
                    if rw_read {
                        let byte = if !rs_high {
                            self.status_byte(ctx)
                        } else {
                            let b = self.rx_buffer.take().unwrap_or(0x00);
                            self.rx_overrun = false;
                            self.update_irq(ctx);
                            b
                        };
                        ctx.drive_byte_after(&self.pins.d_drv, byte, SimTime::from_ns(40));
                    } else {
                        self.latched_data = ctx.read_byte(&self.pins.d);
                    }
                }
            } else if change.is_falling() {
                if self.selected_on_e {
                    self.e_fell_at = Some(ctx.now());
                    if self.rw_changed_while_e_high && !self.warned_rw_hold {
                        self.warned_rw_hold = true;
                        ctx.warn("R/W changed before E fell (t_AH hold violated by inverter delay)");
                    }
                    if self.latched_write {
                        let data = ctx.read_byte(&self.pins.d).or(self.latched_data);
                        if let Some(val) = data {
                            self.commit_write(ctx, self.latched_rs, val);
                        }
                    }
                    ctx.tristate_bus_after(&self.pins.d_drv, SimTime::from_ns(20));
                }
                self.selected_on_e = false;
                self.latched_write = false;
                self.latched_data = None;
            }
        }
    }
}
