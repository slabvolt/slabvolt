//! Passive 1x3 UART header (`rust:connector`, J1) with optional host serial endpoint.
//!
//! When no host byte is being transmitted and `drive_idle` is false, `RXD` is left
//! [`Logic::HighZ`] so the circuit's own pull-up resistor is required (no fake idle-high).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use slabvolt_core::SimTime;
use slabvolt_digital::{DigitalCtx, DigitalDevice, DriverId, Logic, NetChange, NetId};

const RX_SAMPLE_TIMER: u32 = 1;
const HOST_TX_TIMER: u32 = 2;

/// Shared host-side UART queues for observing board TX and injecting board RX.
#[derive(Debug, Clone, Default)]
pub struct UartHost {
    inner: Arc<Mutex<UartHostInner>>,
}

#[derive(Debug, Default)]
struct UartHostInner {
    /// Bytes received from the board's TXD pin.
    received: Vec<u8>,
    /// Bytes queued by the host to transmit into the board's RXD pin.
    to_send: VecDeque<u8>,
}

impl UartHost {
    /// Create a new host endpoint.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Bytes decoded from the board's `TXD` line so far.
    #[must_use]
    pub fn received_bytes(&self) -> Vec<u8> {
        self.inner.lock().expect("uart host lock poisoned").received.clone()
    }

    /// Decoded `TXD` bytes as lossy UTF-8 text.
    #[must_use]
    pub fn received_text(&self) -> String {
        String::from_utf8_lossy(&self.received_bytes()).into_owned()
    }

    /// Queue a byte to transmit into the board's `RXD` pin.
    pub fn queue_rx_byte(&self, byte: u8) {
        self.inner
            .lock()
            .expect("uart host lock poisoned")
            .to_send
            .push_back(byte);
    }
}

/// Pin bundle for [`UartHeader`] (`J1`).
#[derive(Debug, Clone, Copy)]
pub struct UartHeaderPins {
    /// Board transmit output net (`TXD`).
    pub txd: NetId,
    /// Driver onto the board receive input net (`RXD`).
    pub rxd_drv: DriverId,
}

/// 8N1 UART header monitor and optional host transmitter.
pub struct UartHeader {
    name: String,
    pins: UartHeaderPins,
    bit_time: SimTime,
    host: UartHost,
    // Decoding board TXD
    rx_active: bool,
    rx_bit: u8,
    rx_byte: u8,
    // Driving board RXD from host queue
    tx_frame: Option<(u16, u8)>,
}

impl UartHeader {
    /// Create a UART header operating at `baud` bits/sec (8N1).
    ///
    /// # Panics
    /// Panics if `baud == 0`.
    #[must_use]
    pub fn new(name: impl Into<String>, pins: UartHeaderPins, baud: u32, host: UartHost) -> Self {
        assert!(baud > 0, "UART baud rate must be positive");
        let bit_ps = (1e12 / f64::from(baud)).round() as u64;
        Self {
            name: name.into(),
            pins,
            bit_time: SimTime(bit_ps),
            host,
            rx_active: false,
            rx_bit: 0,
            rx_byte: 0,
            tx_frame: None,
        }
    }
}

impl DigitalDevice for UartHeader {
    fn name(&self) -> &str {
        &self.name
    }

    fn init(&mut self, ctx: &mut DigitalCtx<'_>) {
        // Never fake idle-high: leave RXD HighZ when no host frame is active.
        ctx.drive(self.pins.rxd_drv, Logic::HighZ);
        ctx.schedule_after(self.bit_time, HOST_TX_TIMER);
    }

    fn on_net_change(&mut self, ctx: &mut DigitalCtx<'_>, change: NetChange) {
        if change.net == self.pins.txd && change.is_falling() && !self.rx_active {
            self.rx_active = true;
            self.rx_bit = 0;
            self.rx_byte = 0;
            // Sample center of start bit first.
            ctx.schedule_after(SimTime(self.bit_time.0 / 2), RX_SAMPLE_TIMER);
        }
    }

    fn on_timer(&mut self, ctx: &mut DigitalCtx<'_>, code: u32) {
        match code {
            RX_SAMPLE_TIMER => {
                let v = ctx.read(self.pins.txd);
                match self.rx_bit {
                    0 => {
                        if v.is_low() {
                            self.rx_bit = 1;
                            ctx.schedule_after(self.bit_time, RX_SAMPLE_TIMER);
                        } else {
                            self.rx_active = false;
                        }
                    }
                    1..=8 => {
                        if v.is_high() {
                            self.rx_byte |= 1 << (self.rx_bit - 1);
                        }
                        self.rx_bit += 1;
                        ctx.schedule_after(self.bit_time, RX_SAMPLE_TIMER);
                    }
                    _ => {
                        self.rx_active = false;
                        if v.is_high() {
                            self.host
                                .inner
                                .lock()
                                .expect("uart host lock poisoned")
                                .received
                                .push(self.rx_byte);
                        }
                    }
                }
            }
            HOST_TX_TIMER => {
                if let Some((mut frame, mut rem)) = self.tx_frame {
                    let bit = (frame & 1) != 0;
                    ctx.drive(self.pins.rxd_drv, Logic::from_bool(bit));
                    frame >>= 1;
                    rem -= 1;
                    self.tx_frame = if rem > 0 { Some((frame, rem)) } else { None };
                } else {
                    let next = self
                        .host
                        .inner
                        .lock()
                        .expect("uart host lock poisoned")
                        .to_send
                        .pop_front();
                    if let Some(byte) = next {
                        let frame: u16 = ((byte as u16) << 1) | (1 << 9);
                        ctx.drive(self.pins.rxd_drv, Logic::Low);
                        self.tx_frame = Some((frame >> 1, 9));
                    } else {
                        // Release RXD to HighZ when idle so circuit pull-up owns the idle level.
                        ctx.drive(self.pins.rxd_drv, Logic::HighZ);
                    }
                }
                ctx.schedule_after(self.bit_time, HOST_TX_TIMER);
            }
            _ => {}
        }
    }
}
