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

// ---------------------------------------------------------------------------
// Pin-level SPI pad plumbing (shared by SdCard and St7735)
// ---------------------------------------------------------------------------

use slabvolt_analog::devices::{Capacitor, PinDriver};
use slabvolt_analog::{AnalogEngine, Edge, SetParam};
use slabvolt_component_api::{AttachCtx, ElabCtx, ElabError};

/// Typical CMOS SPI pin capacitance (5 pF).
pub(crate) const SPI_PIN_CAP_F: f64 = 5e-12;
/// Typical CMOS push-pull MISO output on-resistance (50 Ω).
pub(crate) const SPI_MISO_R_ON: f64 = 50.0;
/// Input high threshold fraction of VDD (0.7 VDD).
const VIH_FRACTION: f64 = 0.7;
/// Input low threshold fraction of VDD (0.3 VDD).
const VIL_FRACTION: f64 = 0.3;

/// Tri-state drive mode for an SPI MISO push-pull pad.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MisoDrive {
    HiZ,
    Low,
    High,
}

/// Encode a pin-level input crossing event `(pin_idx, high)`.
pub(crate) fn encode_pin_event(pin_idx: u8, high: bool) -> u32 {
    0x5300_0000 | (u32::from(pin_idx) << 1) | u32::from(high)
}

/// Decode a pin-level input crossing event.
pub(crate) const fn decode_pin_event(code: u32) -> Option<(u8, bool)> {
    if (code & 0xFFFF_0000) == 0x5300_0000 {
        Some((((code >> 1) & 0xFF) as u8, (code & 1) != 0))
    } else {
        None
    }
}

/// Encode an analog SetParam code for MISO drive state on component engine `id`.
pub(crate) const fn miso_pad_code(engine_id: u32, drive: MisoDrive) -> u32 {
    let bits = match drive {
        MisoDrive::HiZ => 0u32,
        MisoDrive::Low => 1u32,
        MisoDrive::High => 2u32,
    };
    0x5400_0000 | ((engine_id & 0x3FFF) << 2) | bits
}

/// Net name of an elaborated analog variable.
pub(crate) fn net_of(cx: &mut dyn ElabCtx, node: slabvolt_analog::Var) -> String {
    cx.circuit_mut()
        .vars()
        .get(node)
        .map(|v| {
            v.name
                .strip_prefix("v(")
                .and_then(|s| s.strip_suffix(')'))
                .unwrap_or("gnd")
                .to_owned()
        })
        .unwrap_or_else(|| "gnd".into())
}

/// Add a 5 pF input capacitor from `pin` to `gnd`.
pub(crate) fn add_input_cap(
    cx: &mut dyn ElabCtx,
    dev_name: &str,
    pin: slabvolt_analog::Var,
    gnd: slabvolt_analog::Var,
) -> Result<(), ElabError> {
    cx.add_device(Box::new(Capacitor::new(dev_name, pin, gnd, SPI_PIN_CAP_F, None)))?;
    Ok(())
}

/// Add a tri-state push-pull MISO driver (`hs` from `vdd` to `miso`, `ls` from `miso` to `gnd`)
/// plus input capacitance, starting Hi-Z.
pub(crate) fn add_miso_driver(
    cx: &mut dyn ElabCtx,
    prefix: &str,
    vdd: slabvolt_analog::Var,
    miso: slabvolt_analog::Var,
    gnd: slabvolt_analog::Var,
) -> Result<(), ElabError> {
    cx.add_device(Box::new(PinDriver::new(
        &format!("{prefix}.miso_hs"),
        vdd,
        miso,
        0.0,
        PinDriver::HI_Z,
    )))?;
    cx.add_device(Box::new(PinDriver::new(
        &format!("{prefix}.miso_ls"),
        miso,
        gnd,
        0.0,
        PinDriver::HI_Z,
    )))?;
    add_input_cap(cx, &format!("{prefix}.miso_ci"), miso, gnd)?;
    Ok(())
}

/// Register relative V_IH/V_IL watches for one input pin and return its initial level.
pub(crate) fn watch_spi_input(
    cx: &mut dyn AttachCtx,
    refdes: &str,
    vdd_net: &str,
    pin_net: &str,
    pin_idx: u8,
    engine_id: u32,
) -> Result<bool, ElabError> {
    let vdd_sig = format!("v({vdd_net})");
    let sig = format!("v({pin_net})");
    let vdd = cx.op_value(&vdd_sig).unwrap_or(3.3).max(0.1);
    let v = cx.op_value(&sig).unwrap_or(0.0);
    let init_high = v >= 0.5 * vdd;
    let analog: &mut AnalogEngine = cx.analog();
    analog
        .watch_relative(
            &sig,
            &vdd_sig,
            VIH_FRACTION,
            Edge::Rising,
            engine_id,
            encode_pin_event(pin_idx, true),
        )
        .map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?;
    analog
        .watch_relative(
            &sig,
            &vdd_sig,
            VIL_FRACTION,
            Edge::Falling,
            engine_id,
            encode_pin_event(pin_idx, false),
        )
        .map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?;
    Ok(init_high)
}

/// Register the three MISO pad SetParam handlers (HiZ, Low, High) on the analog engine.
pub(crate) fn hook_miso_driver(analog: &mut AnalogEngine, prefix: &str, engine_id: u32) {
    let hs = format!("{prefix}.miso_hs");
    let ls = format!("{prefix}.miso_ls");
    for (drive, r_hs, r_ls) in [
        (MisoDrive::HiZ, PinDriver::HI_Z, PinDriver::HI_Z),
        (MisoDrive::Low, PinDriver::HI_Z, SPI_MISO_R_ON),
        (MisoDrive::High, SPI_MISO_R_ON, PinDriver::HI_Z),
    ] {
        analog.on_code(
            miso_pad_code(engine_id, drive),
            vec![
                SetParam {
                    device: hs.clone(),
                    param: "r".into(),
                    value: r_hs,
                },
                SetParam {
                    device: ls.clone(),
                    param: "r".into(),
                    value: r_ls,
                },
            ],
        );
    }
}
