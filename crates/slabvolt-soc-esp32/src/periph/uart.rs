//! Classic ESP32 UART peripheral (UART0 `0x3FF4_0000`, UART1 `0x3FF5_0000`, UART2 `0x3FF6_E000`, TRM Ch. 13).

use std::collections::VecDeque;

const RX_FIFO_CAP: usize = 128;
const INT_RXFIFO_FULL: u32 = 1 << 0;
const INT_TXFIFO_EMPTY: u32 = 1 << 1;
const INT_TX_DONE: u32 = 1 << 14;

/// Classic ESP32 UART controller.
#[derive(Debug, Clone)]
pub struct Uart {
    rx_fifo: VecDeque<u8>,
    tx_pending: Vec<u8>,
    int_raw: u32,
    int_ena: u32,
    clkdiv: u32,
    conf0: u32,
    conf1: u32,
}

impl Default for Uart {
    fn default() -> Self {
        Self::new()
    }
}

impl Uart {
    /// Create a reset-state UART configured for 115,200 baud at 80 MHz APB.
    #[must_use]
    pub fn new() -> Self {
        Self {
            rx_fifo: VecDeque::new(),
            tx_pending: Vec::new(),
            int_raw: INT_TXFIFO_EMPTY | INT_TX_DONE,
            int_ena: 0,
            clkdiv: 694,
            conf0: 0x0000_001C,
            conf1: 0x0000_6060,
        }
    }

    /// Push incoming bytes into the RX FIFO.
    pub fn push_rx(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.rx_fifo.len() < RX_FIFO_CAP {
                self.rx_fifo.push_back(b);
            }
        }
        if !self.rx_fifo.is_empty() {
            self.int_raw |= INT_RXFIFO_FULL;
        }
    }

    /// Drain all bytes written to the TX FIFO since the last drain.
    pub fn drain_tx(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.tx_pending)
    }

    /// Configured baud rate given `apb_hz`, or `None` if divider is zero.
    #[must_use]
    pub fn baud(&self, apb_hz: u64) -> Option<f64> {
        let int_div = self.clkdiv & 0x000F_FFFF;
        let frac = (self.clkdiv >> 20) & 0xF;
        let denom = f64::from(int_div) + (f64::from(frac) / 16.0);
        (denom > 0.0).then_some(apb_hz as f64 / denom)
    }

    /// Read a 32-bit UART register at byte `offset`.
    pub fn read(&mut self, offset: u32) -> u32 {
        match offset {
            0x0000 => {
                let b = self.rx_fifo.pop_front().unwrap_or(0);
                if self.rx_fifo.is_empty() {
                    self.int_raw &= !INT_RXFIFO_FULL;
                }
                u32::from(b)
            }
            0x0004 => self.int_raw,
            0x0008 => self.int_raw & self.int_ena,
            0x000C => self.int_ena,
            0x0014 => self.clkdiv,
            0x001C => (self.rx_fifo.len().min(0xFF) as u32) & 0xFF,
            0x0020 => self.conf0,
            0x0024 => self.conf1,
            _ => 0,
        }
    }

    /// Write a 32-bit UART register at byte `offset`.
    pub fn write(&mut self, offset: u32, value: u32) {
        match offset {
            0x0000 => {
                self.tx_pending.push((value & 0xFF) as u8);
                self.int_raw |= INT_TXFIFO_EMPTY | INT_TX_DONE;
            }
            0x000C => self.int_ena = value,
            0x0010 => self.int_raw &= !value,
            0x0014 => self.clkdiv = value & 0x00FF_FFFF,
            0x0020 => self.conf0 = value,
            0x0024 => self.conf1 = value,
            _ => {}
        }
    }
}
