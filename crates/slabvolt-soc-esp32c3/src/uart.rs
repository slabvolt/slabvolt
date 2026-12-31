//! UART0 (TRM chapter 26): transmit capture, receive FIFO, configuration
//! registers, baud-timed RX and receive interrupts.
//!
//! Bytes written to `UART_FIFO` are captured instantly: the TX FIFO never
//! fills, so `UART_STATUS.TXFIFO_CNT` reads 0, `INT_RAW.TXFIFO_EMPTY` stays
//! set and `UART_FSM_STATUS` reads idle.
//!
//! Host (or test) bytes queued with [`Uart::queue_rx`] arrive in the 128-byte
//! RX FIFO one frame at a time at the configured baud rate (start + data +
//! optional parity + stop). [`Uart::push_rx`] still deposits bytes instantly,
//! for FIFO unit tests. Overfill (a byte arriving into a full FIFO) drops the
//! new byte and sets `INT_RAW.RXFIFO_OVF`, unless `CONF1.DIS_RX_DAT_OVF` is
//! set. `STATUS.RXFIFO_CNT` is the depth.
//!
//! Receive interrupts follow the TRM raw/status/enable/clear registers:
//! `RXFIFO_FULL` (count > `CONF1.RXFIFO_FULL_THRHD`), `RXFIFO_TOUT` (FIFO
//! holds data, `CONF1.RX_TOUT_EN` is set, and no byte arrives for
//! `MEM_CONF.RX_TOUT_THRHD` bit times), and `RXFIFO_OVF`. `INT_ST` is
//! `INT_RAW & INT_ENA`. `INT_CLR` is write-1-to-clear; level conditions
//! (`RXFIFO_FULL`, `TXFIFO_EMPTY`) set themselves again while they still
//! hold.
//!
//! The configuration registers (`INT_ENA`, `CLKDIV`, `CONF0`, `CONF1`,
//! `SLEEP_CONF`, `IDLE_CONF`, `MEM_CONF`, `CLK_CONF`, `ID`) hold what is
//! written, with the TRM reset values, and [`Uart::baud`] works out the
//! configured baud rate from `CLK_CONF` and `CLKDIV`.

use std::collections::VecDeque;

use slabvolt_core::SimTime;

/// Register offsets from [`crate::map::UART0_BASE`].
pub mod reg {
    /// TX/RX FIFO.
    pub const FIFO: u32 = 0x00;
    /// Raw interrupt status.
    pub const INT_RAW: u32 = 0x04;
    /// Masked interrupt status.
    pub const INT_ST: u32 = 0x08;
    /// Interrupt enable.
    pub const INT_ENA: u32 = 0x0c;
    /// Interrupt clear (write-1-to-clear).
    pub const INT_CLR: u32 = 0x10;
    /// Baud divider: integer part bits 11:0, `FRAG` (sixteenths) bits 23:20.
    pub const CLKDIV: u32 = 0x14;
    /// Status: `RXFIFO_CNT` bits 9:0, `TXFIFO_CNT` bits 25:16.
    pub const STATUS: u32 = 0x1c;
    /// Frame format and control.
    pub const CONF0: u32 = 0x20;
    /// FIFO thresholds and `RX_TOUT_EN` (bit 21).
    pub const CONF1: u32 = 0x24;
    /// Software flow control configuration.
    pub const FLOW_CONF: u32 = 0x34;
    /// Light-sleep wake-up threshold.
    pub const SLEEP_CONF: u32 = 0x38;
    /// Software flow control XOFF threshold and character (default 0x13).
    pub const SWFC_CONF0: u32 = 0x3c;
    /// Software flow control XON threshold and character (default 0x11).
    pub const SWFC_CONF1: u32 = 0x40;
    /// RS-485 half-duplex direction control configuration.
    pub const RS485_CONF: u32 = 0x44;
    /// Idle and TX break timing.
    pub const IDLE_CONF: u32 = 0x48;
    /// FIFO memory allocation and `RX_TOUT_THRHD` (bits 25:16).
    pub const MEM_CONF: u32 = 0x60;
    /// Transmit and receive state machines (read-only).
    pub const FSM_STATUS: u32 = 0x6c;
    /// Core clock: `SCLK_DIV_B` 5:0, `SCLK_DIV_A` 11:6, `SCLK_DIV_NUM`
    /// 19:12, `SCLK_SEL` 21:20 (1 APB, 2 RC_FAST, 3 XTAL), enables.
    pub const CLK_CONF: u32 = 0x78;
    /// ID; bit 31 (`UPDATE`) syncs the configuration and self-clears.
    pub const ID: u32 = 0x80;
}

/// APB clock used when `SCLK_SEL` is APB (the model's APB is 80 MHz).
pub const APB_HZ: u64 = 80_000_000;

/// `INT_RAW.RXFIFO_FULL` (bit 0): RX FIFO count > `RXFIFO_FULL_THRHD`.
pub const RXFIFO_FULL: u32 = 1 << 0;
/// `INT_RAW.TXFIFO_EMPTY` (bit 1).
pub const TXFIFO_EMPTY: u32 = 1 << 1;
/// `INT_RAW.PARITY_ERR` (bit 2): received frame parity mismatch.
pub const PARITY_ERR: u32 = 1 << 2;
/// `INT_RAW.FRM_ERR` (bit 3): received frame stop bit was low.
pub const FRM_ERR: u32 = 1 << 3;
/// `INT_RAW.RXFIFO_OVF` (bit 4): a received byte was lost.
pub const RXFIFO_OVF: u32 = 1 << 4;
/// `INT_RAW.BRK_DET` (bit 7): break condition detected on RX.
pub const BRK_DET: u32 = 1 << 7;
/// `INT_RAW.TX_DONE` (bit 14): transmitter finished shifting the last byte.
pub const TX_DONE: u32 = 1 << 14;
/// `INT_RAW.RXFIFO_TOUT` (bit 8): RX timeout.
pub const RXFIFO_TOUT: u32 = 1 << 8;

const STATUS_IDLE: u32 = 0xe000_c000;

/// `UART_PARITY`: 0 even, 1 odd.
const CONF0_PARITY_ODD: u32 = 1 << 0;
const CONF0_PARITY_EN: u32 = 1 << 1;
const CONF0_RXFIFO_RST: u32 = 1 << 17;
const CONF0_TXFIFO_RST: u32 = 1 << 18;
const CONF1_DIS_RX_DAT_OVF: u32 = 1 << 18;
const CONF0_TX_FLOW_EN: u32 = 1 << 15;
const CONF1_RX_FLOW_EN: u32 = 1 << 20;
const CONF1_RX_TOUT_EN: u32 = 1 << 21;
const FLOW_SW_FLOW_CON_EN: u32 = 1 << 0;
const RS485_EN: u32 = 1 << 0;

/// Configured registers, by offset, with their reset values.
const CONFIG_RESET: [(u32, u32); 13] = [
    (reg::INT_ENA, 0),
    (reg::CLKDIV, 0x2b6),
    (reg::CONF0, 0x1000_001c),
    (reg::CONF1, 0xc060),
    (reg::FLOW_CONF, 0),
    (reg::SLEEP_CONF, 0xf0),
    (reg::SWFC_CONF0, 0x0013_0000),
    (reg::SWFC_CONF1, 0x0011_0000),
    (reg::RS485_CONF, 0),
    (reg::IDLE_CONF, 0x0004_0100),
    (reg::MEM_CONF, 0x000a_0012),
    (reg::CLK_CONF, 0x0370_1000),
    (reg::ID, 0x4000_0500),
];

/// Configured UART line framing parameters (for virtual serial ports and decoders).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UartLineSettings {
    /// Baud rate in bits per second.
    pub baud: f64,
    /// Data bits per frame (`5..=8`).
    pub data_bits: u8,
    /// Parity: `None`, `Some(false)` = even, `Some(true)` = odd.
    pub parity: Option<bool>,
    /// Stop bits (`1.0`, `1.5`, or `2.0`).
    pub stop_bits: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct RxPinFrame {
    start_s: f64,
    step: u32,
    data: u8,
    parity_ok: bool,
    stop_ok: bool,
}

/// UART0 configuration, interrupt state, receive FIFO and pending RX.
#[derive(Debug, Clone, PartialEq)]
pub struct Uart {
    config: [u32; CONFIG_RESET.len()],
    int_raw: u32,
    rx: VecDeque<u8>,
    pending: VecDeque<u8>,
    /// Arrival time of the next pending byte, if any.
    next_byte_at: Option<SimTime>,
    /// Time the most recent byte landed in the FIFO (for RX timeout).
    last_rx_at: Option<SimTime>,
    /// Timeout timer origin after a tout clear; `None` means `last_rx_at`.
    tout_from: Option<SimTime>,
    /// Last time [`Self::advance`] or [`Self::queue_rx`] was given.
    now: SimTime,
    /// TX line (U0TXD) level changes not yet due, in time order.
    tx_line: VecDeque<TxEdge>,
    /// TX line changes that are due, for the GPIO matrix.
    tx_due: Vec<TxEdge>,
    /// When the TX shifter is free for the next frame.
    tx_free_at: SimTime,
    /// The TX line level after the last scheduled change (idle high).
    tx_level: bool,
    /// Whether frames are shifted out on the TX line at all (see
    /// [`Self::set_tx_line`]).
    tx_line_on: bool,
    /// Buffered TX bytes waiting for CTS/XON or timed TX drain.
    tx_fifo: VecDeque<u8>,
    /// Hardware CTS input (`true` = high/deasserted = pause TX when TX_FLOW_EN).
    cts_high: bool,
    /// Software XON/XOFF pause state.
    sw_tx_paused: bool,
    /// Whether a TX frame is currently in flight on the wire (for TX_DONE).
    tx_in_flight: bool,
    /// Pin-level RX line state (idle high).
    rx_pin_level: bool,
    /// In-flight pin-level RX frame.
    rx_pin_frame: Option<RxPinFrame>,
    /// Last RTS / RS-485 DE level emitted.
    rts_last: bool,
    /// RTS / RS-485 DE transitions ready for the GPIO matrix.
    rts_edges: Vec<TxEdge>,
}

/// A change of the UART0 TX line (`U0TXD`) at an exact time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TxEdge {
    /// When the bit that sets this level starts.
    pub at: SimTime,
    /// New line level (`true` = high, the idle and stop level).
    pub level: bool,
}

impl Default for Uart {
    fn default() -> Self {
        Self::new()
    }
}

impl Uart {
    /// Hardware RX FIFO depth (bytes).
    pub const RX_CAPACITY: usize = 128;

    /// Reset state.
    pub fn new() -> Self {
        Self {
            config: CONFIG_RESET.map(|(_, v)| v),
            int_raw: TXFIFO_EMPTY,
            rx: VecDeque::new(),
            pending: VecDeque::new(),
            next_byte_at: None,
            last_rx_at: None,
            tout_from: None,
            now: SimTime::ZERO,
            tx_line: VecDeque::new(),
            tx_due: Vec::new(),
            tx_free_at: SimTime::ZERO,
            tx_level: true,
            tx_line_on: false,
            tx_fifo: VecDeque::new(),
            cts_high: false,
            sw_tx_paused: false,
            tx_in_flight: false,
            rx_pin_level: true,
            rx_pin_frame: None,
            rts_last: false,
            rts_edges: Vec::new(),
        }
    }

    /// Shift TX frames out on the line (`U0TXD`) from now on. Off by
    /// default: the line is only timed when a circuit watches the pin, so
    /// a run that does not costs no extra events.
    pub fn set_tx_line(&mut self, on: bool) {
        self.tx_line_on = on;
    }

    /// Whether TX frames are shifted out on the line.
    pub fn tx_line(&self) -> bool {
        self.tx_line_on
    }

    fn slot(off: u32) -> Option<usize> {
        CONFIG_RESET.iter().position(|&(o, _)| o == off)
    }

    fn cfg(&self, off: u32) -> u32 {
        Self::slot(off).map_or(0, |i| self.config[i])
    }

    fn status(&self) -> u32 {
        let rx_cnt = (self.rx.len() as u32) & 0x3ff;
        let tx_cnt = ((self.tx_fifo.len() as u32) & 0x3ff) << 16;
        let cts = u32::from(!self.cts_high) << 14;
        let rts = u32::from(!self.rts_high()) << 30;
        (STATUS_IDLE & !(0x3ff | (0x3ff << 16) | (1 << 14) | (1 << 30))) | rx_cnt | tx_cnt | cts | rts
    }

    fn rxfifo_full_thrhd(&self) -> usize {
        (self.cfg(reg::CONF1) & 0x1ff) as usize
    }

    fn rx_tout_en(&self) -> bool {
        self.cfg(reg::CONF1) & CONF1_RX_TOUT_EN != 0
    }

    fn rx_tout_thrhd(&self) -> u32 {
        (self.cfg(reg::MEM_CONF) >> 16) & 0x3ff
    }

    fn dis_rx_ovf(&self) -> bool {
        self.cfg(reg::CONF1) & CONF1_DIS_RX_DAT_OVF != 0
    }

    /// Bits in one UART frame: start + data + optional parity + stop.
    pub fn bits_per_frame(&self) -> f64 {
        let conf0 = self.cfg(reg::CONF0);
        let data = match (conf0 >> 2) & 3 {
            0 => 5.0,
            1 => 6.0,
            2 => 7.0,
            _ => 8.0,
        };
        let parity = if conf0 & CONF0_PARITY_EN != 0 { 1.0 } else { 0.0 };
        let stop = match (conf0 >> 4) & 3 {
            2 => 1.5,
            3 => 2.0,
            _ => 1.0,
        };
        1.0 + data + parity + stop
    }

    /// Duration of one frame at the configured baud, if the baud is valid.
    pub fn frame_time(&self, apb_hz: u64) -> Option<SimTime> {
        let baud = self.baud(apb_hz)?;
        (baud > 0.0).then(|| SimTime::from_secs_f64(self.bits_per_frame() / baud))
    }

    fn bit_time(&self, apb_hz: u64) -> Option<SimTime> {
        let baud = self.baud(apb_hz)?;
        (baud > 0.0).then(|| SimTime::from_secs_f64(1.0 / baud))
    }

    fn tout_at(&self, apb_hz: u64) -> Option<SimTime> {
        if !self.rx_tout_en() || self.rx.is_empty() {
            return None;
        }
        let bits = self.rx_tout_thrhd();
        if bits == 0 {
            return None;
        }
        let dt = self.bit_time(apb_hz)?.0.saturating_mul(u64::from(bits));
        let from = self.tout_from.or(self.last_rx_at)?;
        Some(from.saturating_add(SimTime(dt)))
    }

    fn deposit(&mut self, byte: u8, at: SimTime) {
        if self.cfg(reg::FLOW_CONF) & FLOW_SW_FLOW_CON_EN != 0 {
            let xoff = ((self.cfg(reg::SWFC_CONF0) >> 16) & 0xff) as u8;
            let xon = ((self.cfg(reg::SWFC_CONF1) >> 16) & 0xff) as u8;
            if byte == xoff {
                self.sw_tx_paused = true;
            } else if byte == xon {
                self.sw_tx_paused = false;
            }
        }
        if self.rx.len() == Self::RX_CAPACITY {
            if !self.dis_rx_ovf() {
                self.int_raw |= RXFIFO_OVF;
            }
            // The new byte is lost (TRM: RX FIFO overflow).
        } else {
            self.rx.push_back(byte);
        }
        self.last_rx_at = Some(at);
        self.tout_from = None;
        self.refresh_level_irqs();
    }

    fn refresh_level_irqs(&mut self) {
        if self.rx.len() > self.rxfifo_full_thrhd() {
            self.int_raw |= RXFIFO_FULL;
        } else {
            self.int_raw &= !RXFIFO_FULL;
        }
        if self.tx_fifo.is_empty() {
            self.int_raw |= TXFIFO_EMPTY;
        } else {
            self.int_raw &= !TXFIFO_EMPTY;
        }
        if self.rx.is_empty() {
            self.int_raw &= !RXFIFO_TOUT;
        }
    }

    /// Push host (or test) bytes into the RX FIFO instantly.
    ///
    /// Prefer [`Self::queue_rx`] when the arrival should take one frame time
    /// per byte at the configured baud.
    pub fn push_rx(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.deposit(b, self.now);
        }
    }

    /// Queue host bytes to arrive one frame at a time from `now`.
    ///
    /// If the baud divider is invalid, the bytes are deposited at once so
    /// they are not stuck in the shifter.
    pub fn queue_rx(&mut self, now: SimTime, bytes: &[u8], apb_hz: u64) {
        if bytes.is_empty() {
            return;
        }
        self.now = now.max(self.now);
        self.pending.extend(bytes.iter().copied());
        if self.next_byte_at.is_none() {
            match self.frame_time(apb_hz) {
                Some(dt) => self.next_byte_at = Some(self.now.saturating_add(dt)),
                None => {
                    while let Some(b) = self.pending.pop_front() {
                        self.deposit(b, self.now);
                    }
                }
            }
        }
    }

    /// Shift `byte` out on the TX line as one frame (start bit, the
    /// configured data bits LSB first, optional parity, stop bits) at the
    /// configured baud, starting at `now` or when the previous frame ends.
    /// The FIFO is not throttled: writes are never refused, so a burst of
    /// writes leaves the line later than it was written. Nothing is sent
    /// while the baud divider is invalid.
    /// Whether TX is currently paused by hardware CTS or software XON/XOFF.
    #[must_use]
    pub fn tx_paused(&self) -> bool {
        let hw = (self.cfg(reg::CONF0) & CONF0_TX_FLOW_EN != 0) && self.cts_high;
        let sw = (self.cfg(reg::FLOW_CONF) & FLOW_SW_FLOW_CON_EN != 0) && self.sw_tx_paused;
        hw || sw
    }

    /// Update the hardware CTS input (`true` = high/deasserted).
    pub fn set_cts(&mut self, high: bool, now: SimTime, apb_hz: u64) {
        self.cts_high = high;
        self.now = self.now.max(now);
        self.drain_tx_fifo(self.now, apb_hz);
    }

    /// Active RTS / RS-485 direction pin output (`true` = high).
    ///
    /// In RS-485 mode (`RS485_CONF.RS485_EN`), high while transmitting and
    /// low when idle; with hardware RX flow control (`CONF1.RX_FLOW_EN`),
    /// high when the RX FIFO is near full.
    #[must_use]
    pub fn rts_high(&self) -> bool {
        if self.cfg(reg::RS485_CONF) & RS485_EN != 0 {
            return self.tx_in_flight || !self.tx_fifo.is_empty() || self.now < self.tx_free_at;
        }
        if self.cfg(reg::CONF1) & CONF1_RX_FLOW_EN != 0 {
            return self.rx.len() >= 100;
        }
        false
    }

    /// Current line settings decoded from `CLKDIV`, `CLK_CONF`, and `CONF0`.
    #[must_use]
    pub fn line_settings(&self, apb_hz: u64) -> Option<UartLineSettings> {
        let baud = self.baud(apb_hz)?;
        let conf0 = self.cfg(reg::CONF0);
        let data_bits = (5 + ((conf0 >> 2) & 3)) as u8;
        let parity = if conf0 & CONF0_PARITY_EN != 0 {
            Some(conf0 & CONF0_PARITY_ODD != 0)
        } else {
            None
        };
        let stop_bits = match (conf0 >> 4) & 3 {
            2 => 1.5,
            3 => 2.0,
            _ => 1.0,
        };
        Some(UartLineSettings {
            baud,
            data_bits,
            parity,
            stop_bits,
        })
    }

    /// Queue `byte` for transmission at the configured baud (honouring CTS/XON-XOFF).
    pub fn queue_tx(&mut self, now: SimTime, byte: u8, apb_hz: u64) {
        if !self.tx_line_on {
            return;
        }
        self.now = self.now.max(now);
        if self.tx_paused() {
            if self.tx_fifo.len() < Self::RX_CAPACITY {
                self.tx_fifo.push_back(byte);
            }
            self.refresh_level_irqs();
            return;
        }
        self.emit_tx_frame(now, byte, apb_hz);
    }

    fn emit_tx_frame(&mut self, now: SimTime, byte: u8, apb_hz: u64) {
        let Some(baud) = self.baud(apb_hz).filter(|&b| b > 0.0 && self.tx_line_on) else {
            return;
        };
        let conf0 = self.cfg(reg::CONF0);
        let data = 5 + ((conf0 >> 2) & 3);
        let mut levels = vec![false];
        levels.extend((0..data).map(|i| byte >> i & 1 != 0));
        if conf0 & CONF0_PARITY_EN != 0 {
            let ones = (u32::from(byte) & ((1 << data) - 1)).count_ones();
            levels.push((ones % 2 == 1) != (conf0 & CONF0_PARITY_ODD != 0));
        }
        levels.push(true);
        let start = now.max(self.tx_free_at);
        let at = |bits: f64| start.saturating_add(SimTime::from_secs_f64(bits / baud));
        for (k, &level) in levels.iter().enumerate() {
            if level != self.tx_level {
                self.tx_line.push_back(TxEdge {
                    at: at(k as f64),
                    level,
                });
                self.tx_level = level;
            }
        }
        self.tx_free_at = at(self.bits_per_frame());
        self.tx_in_flight = true;
        self.sync_rts(start);
        self.release_tx(now);
    }

    fn sync_rts(&mut self, at: SimTime) {
        let level = self.rts_high();
        if level != self.rts_last {
            self.rts_last = level;
            self.rts_edges.push(TxEdge { at, level });
        }
    }

    /// RTS / RS-485 DE output changes due so far, in time order.
    pub fn take_rts_edges(&mut self) -> Vec<TxEdge> {
        std::mem::take(&mut self.rts_edges)
    }

    fn rx_pin_done_at(&self, apb_hz: u64) -> Option<SimTime> {
        let st = self.rx_pin_frame?;
        let ls = self.line_settings(apb_hz).filter(|s| s.baud > 0.0)?;
        let data_bits = u32::from(ls.data_bits);
        let first_stop_step = 1 + data_bits + u32::from(ls.parity.is_some());
        let stop_checks = if ls.stop_bits >= 1.9 { 2u32 } else { 1u32 };
        let last_step = first_stop_step + stop_checks - 1;
        let offset_bits = if last_step == first_stop_step && (ls.stop_bits - 1.5).abs() < 0.1 {
            f64::from(last_step) + 0.75
        } else {
            f64::from(last_step) + 0.5
        };
        // Small epsilon so floating-point centre <= now.
        Some(SimTime::from_secs_f64(st.start_s + (offset_bits + 0.01) / ls.baud))
    }

    fn drain_tx_fifo(&mut self, now: SimTime, apb_hz: u64) {
        if self.tx_paused() {
            return;
        }
        while let Some(b) = self.tx_fifo.pop_front() {
            self.emit_tx_frame(now, b, apb_hz);
        }
        self.refresh_level_irqs();
    }

    /// Feed one pin-level RX sample `(t, level)` at this UART's configured
    /// baud and framing (`CONF0`). Valid bytes land in the RX FIFO; framing,
    /// parity, and break errors raise `FRM_ERR`, `PARITY_ERR`, and `BRK_DET`.
    pub fn feed_rx_pin(&mut self, t: SimTime, level: bool, apb_hz: u64) {
        let Some(ls) = self.line_settings(apb_hz).filter(|s| s.baud > 0.0) else {
            self.rx_pin_level = level;
            return;
        };
        let t_s = t.as_secs_f64();
        let bit = 1.0 / ls.baud;
        let data_bits = u32::from(ls.data_bits);
        let has_parity = ls.parity.is_some();
        let parity_step = if has_parity { Some(1 + data_bits) } else { None };
        let first_stop_step = 1 + data_bits + u32::from(has_parity);
        let stop_checks = if ls.stop_bits >= 1.9 { 2u32 } else { 1u32 };
        let last_step = first_stop_step + stop_checks - 1;

        while let Some(mut st) = self.rx_pin_frame {
            let offset_bits = if st.step == first_stop_step && (ls.stop_bits - 1.5).abs() < 0.1 {
                f64::from(st.step) + 0.75
            } else {
                f64::from(st.step) + 0.5
            };
            let centre = st.start_s + offset_bits * bit;
            if t_s < centre {
                break;
            }
            let held = if (t_s - centre).abs() < 1e-15 {
                level
            } else {
                self.rx_pin_level
            };
            if st.step == 0 {
                if held {
                    self.rx_pin_frame = None;
                    continue;
                }
                st.step = 1;
                self.rx_pin_frame = Some(st);
            } else if st.step <= data_bits {
                if held {
                    st.data |= 1u8 << (st.step - 1);
                }
                st.step += 1;
                self.rx_pin_frame = Some(st);
            } else if Some(st.step) == parity_step {
                let ones = st.data.count_ones() + u32::from(held);
                st.parity_ok = match ls.parity {
                    None => true,
                    Some(false) => ones.is_multiple_of(2),
                    Some(true) => !ones.is_multiple_of(2),
                };
                st.step += 1;
                self.rx_pin_frame = Some(st);
            } else {
                if !held {
                    st.stop_ok = false;
                }
                if st.step < last_step {
                    st.step += 1;
                    self.rx_pin_frame = Some(st);
                } else {
                    if !st.stop_ok {
                        self.int_raw |= FRM_ERR;
                        if st.data == 0 {
                            self.int_raw |= BRK_DET;
                        }
                    } else if !st.parity_ok {
                        self.int_raw |= PARITY_ERR;
                    } else {
                        self.deposit(st.data, t);
                    }
                    self.rx_pin_frame = None;
                }
            }
        }

        if self.rx_pin_frame.is_none() && self.rx_pin_level && !level {
            self.rx_pin_frame = Some(RxPinFrame {
                start_s: t_s,
                step: 0,
                data: 0,
                parity_ok: true,
                stop_ok: true,
            });
        }
        self.rx_pin_level = level;
    }

    /// Advance any in-flight pin-level RX frame assuming the line stays at its current level.
    pub fn flush_rx_pin(&mut self, apb_hz: u64) {
        let Some(st) = self.rx_pin_frame else {
            return;
        };
        let Some(ls) = self.line_settings(apb_hz).filter(|s| s.baud > 0.0) else {
            return;
        };
        let total_bits = 1.0 + f64::from(ls.data_bits) + f64::from(u8::from(ls.parity.is_some())) + ls.stop_bits;
        let end = SimTime::from_secs_f64(st.start_s + (total_bits + 1.0) / ls.baud);
        self.feed_rx_pin(end, self.rx_pin_level, apb_hz);
    }

    fn release_tx(&mut self, now: SimTime) {
        while self.tx_line.front().is_some_and(|e| e.at <= now) {
            self.tx_due.extend(self.tx_line.pop_front());
        }
    }

    /// TX line changes due so far, in time order.
    pub fn take_tx_edges(&mut self) -> Vec<TxEdge> {
        std::mem::take(&mut self.tx_due)
    }

    /// Deliver due RX bytes and raise a timeout that has elapsed by `now`.
    pub fn advance(&mut self, now: SimTime, apb_hz: u64) {
        self.now = now.max(self.now);
        self.drain_tx_fifo(self.now, apb_hz);
        self.release_tx(self.now);
        if self.tx_in_flight && self.now >= self.tx_free_at && self.tx_fifo.is_empty() {
            self.tx_in_flight = false;
            self.int_raw |= TX_DONE;
            self.sync_rts(self.tx_free_at);
        }
        if let Some(done_at) = self.rx_pin_done_at(apb_hz)
            && self.now >= done_at
        {
            self.feed_rx_pin(done_at, self.rx_pin_level, apb_hz);
        }
        self.sync_rts(self.now);
        while let Some(at) = self.next_byte_at
            && at <= self.now
        {
            let Some(b) = self.pending.pop_front() else {
                self.next_byte_at = None;
                break;
            };
            self.deposit(b, at);
            self.next_byte_at = if self.pending.is_empty() {
                None
            } else {
                self.frame_time(apb_hz).map(|dt| at.saturating_add(dt))
            };
        }
        if let Some(at) = self.tout_at(apb_hz)
            && at <= self.now
        {
            self.int_raw |= RXFIFO_TOUT;
        }
    }

    /// Next time a queued byte arrives, a TX edge/completion is due, a
    /// pin-level RX frame finishes, or an RX timeout should fire.
    pub fn next_event(&self, apb_hz: u64) -> Option<SimTime> {
        let tout = self
            .tout_at(apb_hz)
            .filter(|&at| at > self.now && self.int_raw & RXFIFO_TOUT == 0);
        let tx = self.tx_line.front().map(|e| e.at);
        // A finished frame with bytes still queued behind CTS/XOFF must not
        // report a past completion: advance cannot clear tx_in_flight until
        // the queue drains, and a past event would spin the hart loop.
        let tx_done = self
            .tx_in_flight
            .then_some(self.tx_free_at)
            .filter(|&at| at > self.now || self.tx_fifo.is_empty() || !self.tx_paused());
        let rx_pin = self.rx_pin_done_at(apb_hz);
        [self.next_byte_at, tout, tx, tx_done, rx_pin]
            .into_iter()
            .flatten()
            .min()
    }

    /// Pop one RX byte, or `0` if the FIFO is empty.
    pub fn pop_rx(&mut self) -> u8 {
        let b = self.rx.pop_front().unwrap_or(0);
        self.refresh_level_irqs();
        self.sync_rts(self.now);
        if self.rx.is_empty() {
            self.tout_from = None;
        }
        b
    }

    /// The next RX byte a FIFO read would return, without popping it
    /// (`0` if the FIFO is empty), for debugger reads.
    pub fn peek_rx(&self) -> u8 {
        self.rx.front().copied().unwrap_or(0)
    }

    /// Masked interrupt request (any `INT_ST` bit).
    pub fn irq(&self) -> bool {
        self.int_raw & self.cfg(reg::INT_ENA) != 0
    }

    /// Read a register other than the FIFO; `None` if not modelled.
    ///
    /// FIFO reads go through [`Self::pop_rx`] from the bus.
    pub fn read(&self, off: u32) -> Option<u32> {
        match off {
            reg::FIFO => Some(0),
            reg::INT_RAW => Some(self.int_raw),
            reg::INT_ST => Some(self.int_raw & self.cfg(reg::INT_ENA)),
            reg::INT_CLR => Some(0),
            reg::STATUS => Some(self.status()),
            reg::FSM_STATUS => Some(0),
            _ => Self::slot(off).map(|i| self.config[i]),
        }
    }

    /// Write a register other than the FIFO; `None` if not modelled.
    pub fn write(&mut self, off: u32, v: u32) -> Option<()> {
        match off {
            reg::INT_CLR => {
                self.int_raw &= !v;
                if v & RXFIFO_TOUT != 0 {
                    self.tout_from = Some(self.now);
                }
                self.refresh_level_irqs();
            }
            reg::INT_RAW | reg::INT_ST | reg::STATUS | reg::FSM_STATUS => {}
            reg::ID => self.config[Self::slot(off)?] = v & !(1 << 31),
            reg::CONF0 => {
                self.config[Self::slot(off)?] = v & !(CONF0_RXFIFO_RST | CONF0_TXFIFO_RST);
                if v & CONF0_RXFIFO_RST != 0 {
                    self.rx.clear();
                    self.pending.clear();
                    self.next_byte_at = None;
                    self.last_rx_at = None;
                    self.tout_from = None;
                    self.int_raw &= !(RXFIFO_FULL | RXFIFO_TOUT);
                }
                self.refresh_level_irqs();
            }
            _ => {
                self.config[Self::slot(off)?] = v;
                self.refresh_level_irqs();
            }
        }
        Some(())
    }

    /// The configured baud rate in Hz: the core clock (`SCLK_SEL` source,
    /// with `apb_hz` for APB, divided by `SCLK_DIV_NUM + 1 + A/B`) over
    /// `CLKDIV + FRAG/16`. `None` if the divider or the source is invalid.
    pub fn baud(&self, apb_hz: u64) -> Option<f64> {
        let clk = self.cfg(reg::CLK_CONF);
        let src = match (clk >> 20) & 3 {
            1 => apb_hz as f64,
            2 => 17.5e6,
            3 => 40e6,
            _ => return None,
        };
        let (b, a, num) = (clk & 0x3f, (clk >> 6) & 0x3f, (clk >> 12) & 0xff);
        let frac = if b == 0 { 0.0 } else { f64::from(a) / f64::from(b) };
        let sclk = src / (f64::from(num) + 1.0 + frac);
        let div = self.cfg(reg::CLKDIV);
        let div = f64::from(div & 0xfff) + f64::from((div >> 20) & 0xf) / 16.0;
        (div >= 1.0).then_some(sclk / div)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uart_115200() -> Uart {
        let mut u = Uart::new();
        // XTAL / 1 core clock, divider 347 + 3/16: 115 200 baud (to 0.01 %).
        u.write(reg::CLK_CONF, 0x0370_0000).unwrap();
        u.write(reg::CLKDIV, 3 << 20 | 347).unwrap();
        u
    }

    #[test]
    fn reset_values_and_tx_status() {
        let mut u = Uart::new();
        assert_eq!(u.read(reg::CONF0), Some(0x1000_001c));
        assert_eq!(u.read(reg::CLK_CONF), Some(0x0370_1000));
        assert_eq!(u.read(reg::STATUS), Some(0xe000_c000), "empty FIFOs");
        assert_eq!(u.read(reg::INT_RAW), Some(TXFIFO_EMPTY));
        u.write(reg::INT_ENA, TXFIFO_EMPTY).unwrap();
        assert_eq!(u.read(reg::INT_ST), Some(TXFIFO_EMPTY));
        u.write(reg::INT_CLR, u32::MAX).unwrap();
        assert_eq!(u.read(reg::INT_RAW), Some(TXFIFO_EMPTY), "the FIFO is still empty");
        u.write(reg::ID, 0xc000_0500).unwrap();
        assert_eq!(u.read(reg::ID), Some(0x4000_0500), "UPDATE self-clears");
        assert_eq!(u.read(0x28), None);
    }

    #[test]
    fn tx_shifts_frames_out_on_the_line() {
        let mut u = uart_115200();
        u.set_tx_line(true);
        let baud = u.baud(APB_HZ).unwrap();
        let t0 = SimTime::from_secs_f64(1e-3);
        u.queue_tx(t0, b'A', APB_HZ); // 0x41: LSB first 1000_0010
        u.queue_tx(t0, b'A', APB_HZ);
        let bit = |k: f64| t0.saturating_add(SimTime::from_secs_f64(k / baud));
        let mut all = u.take_tx_edges();
        assert_eq!(
            all,
            vec![TxEdge { at: t0, level: false }],
            "the start bit is due at once"
        );
        assert_eq!(u.next_event(APB_HZ), Some(bit(1.0)));
        u.advance(bit(30.0), APB_HZ);
        all.extend(u.take_tx_edges());
        let want: Vec<(f64, bool)> = vec![
            (0.0, false),
            (1.0, true),
            (2.0, false),
            (7.0, true),
            (8.0, false),
            (9.0, true),
            (10.0, false),
            (11.0, true),
            (12.0, false),
            (17.0, true),
            (18.0, false),
            (19.0, true),
        ];
        let got: Vec<(SimTime, bool)> = all.iter().map(|e| (e.at, e.level)).collect();
        let want: Vec<(SimTime, bool)> = want.into_iter().map(|(k, l)| (bit(k), l)).collect();
        assert_eq!(got, want);
        assert_eq!(u.next_event(APB_HZ), None);
    }

    #[test]
    fn tx_waits_for_a_valid_baud() {
        let mut u = Uart::new();
        u.queue_tx(SimTime::ZERO, b'x', APB_HZ);
        assert!(u.take_tx_edges().is_empty(), "the line is off by default");
        u.set_tx_line(true);
        u.write(reg::CLKDIV, 0).unwrap();
        u.queue_tx(SimTime::ZERO, b'x', APB_HZ);
        assert!(u.take_tx_edges().is_empty());
    }

    #[test]
    fn baud_rate_from_clock_and_divider() {
        let u = uart_115200();
        let baud = u.baud(APB_HZ).unwrap();
        assert!((baud - 115_200.0).abs() < 12.0, "{baud}");
        let mut u = uart_115200();
        // APB core clock, divider 694 + 7/16.
        u.write(reg::CLK_CONF, 0x0310_0000).unwrap();
        u.write(reg::CLKDIV, 7 << 20 | 694).unwrap();
        assert!((u.baud(APB_HZ).unwrap() - 115_200.0).abs() < 12.0);
        u.write(reg::CLKDIV, 0).unwrap();
        assert_eq!(u.baud(APB_HZ), None);
    }

    #[test]
    fn rx_fifo_push_pop_and_status_count() {
        let mut u = Uart::new();
        u.push_rx(b"ab");
        assert_eq!(u.read(reg::STATUS).unwrap() & 0x3ff, 2, "RXFIFO_CNT");
        assert_eq!(u.pop_rx(), b'a');
        assert_eq!(u.pop_rx(), b'b');
        assert_eq!(u.pop_rx(), 0);
        assert_eq!(u.read(reg::STATUS).unwrap() & 0x3ff, 0);
    }

    #[test]
    fn rx_fifo_overflow_drops_the_new_byte_and_sets_ovf() {
        let mut u = Uart::new();
        let mut data = vec![0u8; Uart::RX_CAPACITY + 3];
        for (i, b) in data.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        u.push_rx(&data);
        assert_eq!(u.read(reg::STATUS).unwrap() & 0x3ff, Uart::RX_CAPACITY as u32);
        assert_eq!(u.read(reg::INT_RAW).unwrap() & RXFIFO_OVF, RXFIFO_OVF);
        assert_eq!(u.pop_rx(), data[0], "oldest bytes are kept");
    }

    #[test]
    fn queue_rx_arrives_one_frame_at_a_time() {
        let mut u = uart_115200();
        let frame = u.frame_time(APB_HZ).unwrap();
        assert!((frame.as_secs_f64() - 10.0 / 115_200.0).abs() < 1e-8);
        u.queue_rx(SimTime::ZERO, b"AB", APB_HZ);
        u.advance(SimTime::from_us(1), APB_HZ);
        assert_eq!(u.read(reg::STATUS).unwrap() & 0x3ff, 0, "still shifting");
        u.advance(frame, APB_HZ);
        assert_eq!(u.read(reg::STATUS).unwrap() & 0x3ff, 1);
        assert_eq!(u.pop_rx(), b'A');
        u.advance(frame.saturating_add(frame), APB_HZ);
        assert_eq!(u.pop_rx(), b'B');
        assert_eq!(u.read(reg::STATUS).unwrap() & 0x3ff, 0);
    }

    #[test]
    fn rxfifo_full_tracks_the_threshold_and_int_st() {
        let mut u = Uart::new();
        // Full interrupt when count > 1.
        u.write(reg::CONF1, 1).unwrap();
        u.write(reg::INT_ENA, RXFIFO_FULL).unwrap();
        u.push_rx(b"a");
        assert_eq!(u.read(reg::INT_RAW).unwrap() & RXFIFO_FULL, 0);
        assert!(!u.irq());
        u.push_rx(b"b");
        assert_eq!(u.read(reg::INT_ST).unwrap() & RXFIFO_FULL, RXFIFO_FULL);
        assert!(u.irq());
        u.pop_rx();
        assert_eq!(u.read(reg::INT_RAW).unwrap() & RXFIFO_FULL, 0);
        assert!(!u.irq());
    }

    #[test]
    fn rxfifo_tout_fires_after_the_configured_idle_and_clears() {
        let mut u = uart_115200();
        u.write(reg::CONF1, u.read(reg::CONF1).unwrap() | CONF1_RX_TOUT_EN)
            .unwrap();
        u.write(reg::INT_ENA, RXFIFO_TOUT).unwrap();
        // Default MEM_CONF.RX_TOUT_THRHD is 10 bit times.
        u.queue_rx(SimTime::ZERO, b"X", APB_HZ);
        let frame = u.frame_time(APB_HZ).unwrap();
        u.advance(frame, APB_HZ);
        assert_eq!(u.pop_rx(), b'X');
        // Put the byte back for a leftover FIFO (pop consumed it).
        u.push_rx(b"X");
        let bit = u.bit_time_for_test();
        let tout = SimTime(bit.0 * 10);
        u.advance(u.last_rx_at.unwrap().saturating_add(SimTime(tout.0 - 1)), APB_HZ);
        assert_eq!(u.read(reg::INT_RAW).unwrap() & RXFIFO_TOUT, 0, "not yet");
        u.advance(u.last_rx_at.unwrap().saturating_add(tout), APB_HZ);
        assert_eq!(u.read(reg::INT_ST).unwrap() & RXFIFO_TOUT, RXFIFO_TOUT);
        u.write(reg::INT_CLR, RXFIFO_TOUT).unwrap();
        assert_eq!(u.read(reg::INT_RAW).unwrap() & RXFIFO_TOUT, 0);
    }

    impl Uart {
        fn bit_time_for_test(&self) -> SimTime {
            self.bit_time(APB_HZ).unwrap()
        }
    }

    #[test]
    fn conf0_rxfifo_rst_clears_the_fifo() {
        let mut u = Uart::new();
        u.push_rx(b"xy");
        u.write(reg::CONF0, 0x1000_001c | CONF0_RXFIFO_RST).unwrap();
        assert_eq!(u.read(reg::STATUS).unwrap() & 0x3ff, 0);
        assert_eq!(u.read(reg::CONF0), Some(0x1000_001c), "RST self-clears");
    }
}
