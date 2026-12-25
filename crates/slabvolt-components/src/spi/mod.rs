//! SPI at both simulation levels (roadmap B3, RFC 0002, `docs/design/buses.md` §4b).
//!
//! - [`SpiBus`] is the transaction-level router: hands whole bytes to an
//!   [`SpiTarget`] and records [`SpiEvent`]s.
//! - [`SpiSlavePhy`] is the bit-level shift-register front end (modes 0–3,
//!   MSB/LSB first, active-low/high CS) feeding the same [`SpiTarget`].
//! - [`sd_card::SdCardCore`] models an SD/SDHC card in SPI mode.
//! - [`st7735::St7735Core`] models an ST7735 TFT display with a live RGB framebuffer.

pub mod sd_card;
pub mod st7735;

use slabvolt_component_api::bus::spi::{CsPolarity, SpiBitOrder, SpiEvent, SpiMode, SpiTarget};

/// Transaction-level SPI router recording [`SpiEvent`]s.
#[derive(Debug)]
pub struct SpiBus<T: SpiTarget> {
    target: T,
    selected: bool,
    events: Vec<SpiEvent>,
}

impl<T: SpiTarget> SpiBus<T> {
    /// Wrap a target on a transaction-level SPI bus.
    #[must_use]
    pub fn new(target: T) -> Self {
        Self {
            target,
            selected: false,
            events: Vec::new(),
        }
    }

    /// Assert chip select.
    pub fn select(&mut self) {
        if !self.selected {
            self.selected = true;
            self.target.select();
            self.events.push(SpiEvent::Select);
        }
    }

    /// Full-duplex byte transfer while selected (returns MISO bytes).
    pub fn transfer(&mut self, mosi: &[u8]) -> Vec<u8> {
        let mut rx = Vec::with_capacity(mosi.len());
        for &b in mosi {
            let miso = if self.selected { self.target.transfer(b) } else { 0xFF };
            self.events.push(SpiEvent::Transfer {
                mosi: Some(b),
                miso: Some(miso),
            });
            rx.push(miso);
        }
        rx
    }

    /// Deassert chip select.
    pub fn deselect(&mut self) {
        if self.selected {
            self.selected = false;
            self.target.deselect();
            self.events.push(SpiEvent::Deselect);
        }
    }

    /// Recorded bus events.
    #[must_use]
    pub fn events(&self) -> &[SpiEvent] {
        &self.events
    }

    /// Access the underlying target.
    #[must_use]
    pub fn target(&self) -> &T {
        &self.target
    }

    /// Mutably access the underlying target.
    pub fn target_mut(&mut self) -> &mut T {
        &mut self.target
    }
}

/// Bit-level SPI peripheral shift-register front end (modes 0–3, MSB/LSB first).
#[derive(Debug, Clone)]
pub struct SpiSlavePhy {
    mode: SpiMode,
    order: SpiBitOrder,
    cs_polarity: CsPolarity,
    sck: bool,
    mosi: bool,
    miso: bool,
    selected: bool,
    rx_shift: u8,
    tx_shift: u8,
    bit_count: u8,
}

impl SpiSlavePhy {
    /// Create a new bit-level SPI peripheral front end.
    #[must_use]
    pub fn new(mode: SpiMode, order: SpiBitOrder, cs_polarity: CsPolarity) -> Self {
        let cpol = matches!(mode, SpiMode::Mode2 | SpiMode::Mode3);
        Self {
            mode,
            order,
            cs_polarity,
            sck: cpol,
            mosi: false,
            miso: true,
            selected: false,
            rx_shift: 0,
            tx_shift: 0xFF,
            bit_count: 0,
        }
    }

    /// Current MISO output level.
    #[must_use]
    pub const fn miso(&self) -> bool {
        self.miso
    }

    /// Update the MOSI input level.
    pub fn set_mosi(&mut self, high: bool) {
        self.mosi = high;
    }

    /// Update the CS input level.
    pub fn set_cs<T: SpiTarget + ?Sized>(&mut self, high: bool, target: &mut T) {
        let now_sel = self.cs_polarity.is_selected(high);
        if now_sel == self.selected {
            return;
        }
        self.selected = now_sel;
        self.rx_shift = 0;
        self.bit_count = 0;
        if now_sel {
            self.tx_shift = 0xFF;
            self.miso = self.next_tx_bit();
            target.select();
        } else {
            self.miso = true;
            target.deselect();
        }
    }

    /// Update the SCK input level; shifts MOSI/MISO on the configured mode's edges.
    pub fn set_sck<T: SpiTarget + ?Sized>(&mut self, high: bool, target: &mut T) {
        if self.sck == high {
            return;
        }
        self.sck = high;
        if !self.selected {
            return;
        }
        let sample_edge = high == self.mode.samples_on_rising();
        if sample_edge {
            // Present the current MISO bit while sampling MOSI.
            self.miso = self.next_tx_bit();
            match self.order {
                SpiBitOrder::MsbFirst => {
                    self.rx_shift = (self.rx_shift << 1) | u8::from(self.mosi);
                }
                SpiBitOrder::LsbFirst => {
                    self.rx_shift |= u8::from(self.mosi) << self.bit_count;
                }
            }
            self.bit_count += 1;
            if self.bit_count == 8 {
                let rx = self.rx_shift;
                self.rx_shift = 0;
                self.bit_count = 0;
                self.tx_shift = target.transfer(rx);
            }
        } else {
            // Drive edge: present next outgoing MISO bit.
            self.miso = self.next_tx_bit();
        }
    }

    fn next_tx_bit(&self) -> bool {
        let shift = match self.order {
            SpiBitOrder::MsbFirst => 7 - self.bit_count,
            SpiBitOrder::LsbFirst => self.bit_count,
        };
        (self.tx_shift >> shift) & 1 != 0
    }
}
