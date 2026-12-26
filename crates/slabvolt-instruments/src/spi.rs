//! SPI protocol decoder (roadmap B5, `docs/design/buses.md` §5): line level
//! changes or [`LogicChannel`] captures in, [`SpiEvent`]s out, across all four
//! SPI modes (CPOL/CPHA), MSB/LSB bit order, and optional active-low or
//! active-high chip select.

use std::io::{self, Write};

use slabvolt_component_api::bus::spi::{CsPolarity, SpiBitOrder, SpiEvent, SpiLine, SpiMode};

use crate::logic::LogicChannel;

/// Configuration for an [`SpiDecoder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SpiConfig {
    /// Clock polarity and phase (modes 0–3).
    pub mode: SpiMode,
    /// Bit transmission order within each byte.
    pub bit_order: SpiBitOrder,
    /// Active polarity of the chip-select line.
    pub cs_polarity: CsPolarity,
}

/// One decoded SPI event with its timestamp in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimedSpiEvent {
    /// Simulation time of the event (s).
    pub time: f64,
    /// The decoded SPI event.
    pub event: SpiEvent,
}

/// Streaming SPI protocol decoder.
#[derive(Debug, Clone)]
pub struct SpiDecoder {
    config: SpiConfig,
    sck: bool,
    mosi: bool,
    miso: bool,
    has_mosi: bool,
    has_miso: bool,
    selected: bool,
    shift_mosi: u8,
    shift_miso: u8,
    bit_count: u8,
}

impl SpiDecoder {
    /// Construct a decoder with the given configuration and initial line levels.
    ///
    /// Pass `None` for `mosi` or `miso` when that line is not probed, and `None`
    /// for `cs` when the bus has no chip-select line (always selected).
    #[must_use]
    pub fn new(config: SpiConfig, sck: bool, mosi: Option<bool>, miso: Option<bool>, cs: Option<bool>) -> Self {
        let selected = cs.is_none_or(|lvl| config.cs_polarity.is_selected(lvl));
        Self {
            config,
            sck,
            mosi: mosi.unwrap_or(false),
            miso: miso.unwrap_or(false),
            has_mosi: mosi.is_some(),
            has_miso: miso.is_some(),
            selected,
            shift_mosi: 0,
            shift_miso: 0,
            bit_count: 0,
        }
    }

    /// Feed one line level change; returns the [`SpiEvent`] it completes, if any.
    pub fn feed(&mut self, line: SpiLine, high: bool) -> Option<SpiEvent> {
        match line {
            SpiLine::Mosi => {
                self.mosi = high;
                None
            }
            SpiLine::Miso => {
                self.miso = high;
                None
            }
            SpiLine::Cs => {
                let now_selected = self.config.cs_polarity.is_selected(high);
                if now_selected == self.selected {
                    return None;
                }
                self.selected = now_selected;
                self.shift_mosi = 0;
                self.shift_miso = 0;
                self.bit_count = 0;
                Some(if now_selected {
                    SpiEvent::Select
                } else {
                    SpiEvent::Deselect
                })
            }
            SpiLine::Sck => {
                if self.sck == high {
                    return None;
                }
                self.sck = high;
                if !self.selected || high != self.config.mode.samples_on_rising() {
                    return None;
                }
                match self.config.bit_order {
                    SpiBitOrder::MsbFirst => {
                        self.shift_mosi = (self.shift_mosi << 1) | u8::from(self.mosi);
                        self.shift_miso = (self.shift_miso << 1) | u8::from(self.miso);
                    }
                    SpiBitOrder::LsbFirst => {
                        self.shift_mosi |= u8::from(self.mosi) << self.bit_count;
                        self.shift_miso |= u8::from(self.miso) << self.bit_count;
                    }
                }
                self.bit_count += 1;
                if self.bit_count < 8 {
                    return None;
                }
                let mosi_byte = self.has_mosi.then_some(self.shift_mosi);
                let miso_byte = self.has_miso.then_some(self.shift_miso);
                self.shift_mosi = 0;
                self.shift_miso = 0;
                self.bit_count = 0;
                Some(SpiEvent::Transfer {
                    mosi: mosi_byte,
                    miso: miso_byte,
                })
            }
        }
    }

    /// Feed one timestamped line level change.
    pub fn feed_at(&mut self, time: f64, line: SpiLine, high: bool) -> Option<TimedSpiEvent> {
        self.feed(line, high).map(|event| TimedSpiEvent { time, event })
    }
}

/// Decode SPI traffic directly from [`LogicChannel`] captures.
///
/// `mosi`, `miso`, and `cs` are optional: omit any line that was not probed.
#[must_use]
pub fn decode_spi_channels(
    config: SpiConfig,
    sck: &LogicChannel,
    mosi: Option<&LogicChannel>,
    miso: Option<&LogicChannel>,
    cs: Option<&LogicChannel>,
) -> Vec<TimedSpiEvent> {
    let sck_init = sck
        .initial
        .map_or_else(|| matches!(config.mode, SpiMode::Mode2 | SpiMode::Mode3), |(_, s)| s);
    let mosi_init = mosi.map(|c| c.initial.is_some_and(|(_, s)| s));
    let miso_init = miso.map(|c| c.initial.is_some_and(|(_, s)| s));
    let cs_init = cs.map(|c| {
        c.initial
            .map_or(matches!(config.cs_polarity, CsPolarity::ActiveLow), |(_, s)| s)
    });

    let mut edges: Vec<(f64, u8, SpiLine, bool)> = Vec::new();
    for &(t, lvl) in &sck.edges {
        edges.push((t, 2, SpiLine::Sck, lvl));
    }
    if let Some(ch) = mosi {
        for &(t, lvl) in &ch.edges {
            edges.push((t, 0, SpiLine::Mosi, lvl));
        }
    }
    if let Some(ch) = miso {
        for &(t, lvl) in &ch.edges {
            edges.push((t, 0, SpiLine::Miso, lvl));
        }
    }
    if let Some(ch) = cs {
        for &(t, lvl) in &ch.edges {
            let prio = if config.cs_polarity.is_selected(lvl) { 1 } else { 3 };
            edges.push((t, prio, SpiLine::Cs, lvl));
        }
    }

    edges.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut decoder = SpiDecoder::new(config, sck_init, mosi_init, miso_init, cs_init);
    let mut out = Vec::new();
    for (t, _, line, lvl) in edges {
        if let Some(ev) = decoder.feed_at(t, line, lvl) {
            out.push(ev);
        }
    }
    out
}

/// Write decoded SPI events as CSV (`time_s,event,mosi,miso`).
///
/// # Errors
/// Returns any I/O error from `w`.
pub fn write_spi_csv(events: &[TimedSpiEvent], w: &mut impl Write) -> io::Result<()> {
    writeln!(w, "time_s,event,mosi,miso")?;
    for ev in events {
        match ev.event {
            SpiEvent::Select => writeln!(w, "{:.9},select,,", ev.time)?,
            SpiEvent::Deselect => writeln!(w, "{:.9},deselect,,", ev.time)?,
            SpiEvent::Transfer { mosi, miso } => {
                write!(w, "{:.9},transfer,", ev.time)?;
                if let Some(b) = mosi {
                    write!(w, "0x{b:02X}")?;
                }
                write!(w, ",")?;
                if let Some(b) = miso {
                    write!(w, "0x{b:02X}")?;
                }
                writeln!(w)?;
            }
        }
    }
    Ok(())
}
