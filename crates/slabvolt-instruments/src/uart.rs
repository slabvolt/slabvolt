//! UART protocol decoder (engine E5g / roadmap B5, RFC 0004): an asynchronous
//! serial line read from a pin's logic level, configurable 5–8 data bits, LSB
//! first, optional even/odd parity, and 1 / 1.5 / 2 stop bits, idle high. Each
//! bit is read at its centre, timed from the falling edge of the start bit, as
//! a UART receiver does; a low stop bit is a framing error and a wrong parity
//! bit is a parity error.

use std::io::{self, Write};

use crate::logic::LogicChannel;

/// Number of data bits per UART frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UartDataBits {
    /// 5 data bits.
    Five,
    /// 6 data bits.
    Six,
    /// 7 data bits.
    Seven,
    /// 8 data bits (standard default).
    #[default]
    Eight,
}

impl UartDataBits {
    /// Numeric data-bit count (`5..=8`).
    #[must_use]
    pub const fn count(self) -> u32 {
        match self {
            Self::Five => 5,
            Self::Six => 6,
            Self::Seven => 7,
            Self::Eight => 8,
        }
    }
}

/// Parity mode for a UART frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UartParity {
    /// No parity bit.
    #[default]
    None,
    /// Even parity (total ones across data + parity is even).
    Even,
    /// Odd parity (total ones across data + parity is odd).
    Odd,
}

/// Stop-bit duration for a UART frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UartStopBits {
    /// 1 stop bit.
    #[default]
    One,
    /// 1.5 stop bits.
    OnePointFive,
    /// 2 stop bits.
    Two,
}

impl UartStopBits {
    /// Duration of the stop interval in bit times.
    #[must_use]
    pub const fn bit_times(self) -> f64 {
        match self {
            Self::One => 1.0,
            Self::OnePointFive => 1.5,
            Self::Two => 2.0,
        }
    }
}

/// Framing configuration for [`UartDecoder`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UartConfig {
    /// Bits per second.
    pub baud: f64,
    /// Data bits per frame (5–8).
    pub data_bits: UartDataBits,
    /// Parity mode.
    pub parity: UartParity,
    /// Stop-bit length.
    pub stop_bits: UartStopBits,
}

impl UartConfig {
    /// Standard 8N1 framing at `baud` bits per second.
    #[must_use]
    pub const fn n81(baud: f64) -> Self {
        Self {
            baud,
            data_bits: UartDataBits::Eight,
            parity: UartParity::None,
            stop_bits: UartStopBits::One,
        }
    }
}

/// A decoded byte or frame error, with the time of its start edge (s).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UartEvent {
    /// A decoded byte (masked to `data_bits`).
    Byte(f64, u8),
    /// The stop bit was low.
    FramingError(f64),
    /// The parity bit did not match the configured parity mode.
    ParityError(f64),
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct FrameState {
    start: f64,
    step: u32,
    data: u8,
    parity_ok: bool,
    stop_ok: bool,
}

/// Streaming UART decoder over `(time, level)` samples.
#[derive(Debug, Clone, PartialEq)]
pub struct UartDecoder {
    /// Bits per second.
    pub baud: f64,
    config: UartConfig,
    level: bool,
    frame: Option<FrameState>,
}

impl UartDecoder {
    /// An 8N1 decoder at `baud`, line idle (high).
    #[must_use]
    pub fn new(baud: f64) -> Self {
        Self::with_config(UartConfig::n81(baud))
    }

    /// A decoder with custom framing `config`, line idle (high).
    #[must_use]
    pub fn with_config(config: UartConfig) -> Self {
        Self {
            baud: config.baud,
            config,
            level: true,
            frame: None,
        }
    }

    /// Feed the line level `level` sampled at `t` (non-decreasing times);
    /// returns the events completed by it.
    pub fn feed(&mut self, t: f64, level: bool) -> Vec<UartEvent> {
        let mut out = Vec::new();
        let bit = 1.0 / self.baud;
        let data_bits = self.config.data_bits.count();
        let has_parity = !matches!(self.config.parity, UartParity::None);
        let parity_step = if has_parity { Some(1 + data_bits) } else { None };
        let first_stop_step = 1 + data_bits + u32::from(has_parity);
        let stop_checks = match self.config.stop_bits {
            UartStopBits::One | UartStopBits::OnePointFive => 1u32,
            UartStopBits::Two => 2u32,
        };
        let last_step = first_stop_step + stop_checks - 1;

        while let Some(mut st) = self.frame {
            let offset_bits =
                if st.step == first_stop_step && matches!(self.config.stop_bits, UartStopBits::OnePointFive) {
                    f64::from(st.step) + 0.75
                } else {
                    f64::from(st.step) + 0.5
                };
            let centre = st.start + offset_bits * bit;
            if t < centre {
                break;
            }
            let held = if t == centre { level } else { self.level };

            if st.step == 0 {
                if held {
                    self.frame = None;
                    continue;
                }
                st.step = 1;
                self.frame = Some(st);
            } else if st.step <= data_bits {
                if held {
                    st.data |= 1u8 << (st.step - 1);
                }
                st.step += 1;
                self.frame = Some(st);
            } else if Some(st.step) == parity_step {
                let ones = st.data.count_ones() + u32::from(held);
                st.parity_ok = match self.config.parity {
                    UartParity::None => true,
                    UartParity::Even => ones.is_multiple_of(2),
                    UartParity::Odd => !ones.is_multiple_of(2),
                };
                st.step += 1;
                self.frame = Some(st);
            } else {
                if !held {
                    st.stop_ok = false;
                }
                if st.step < last_step {
                    st.step += 1;
                    self.frame = Some(st);
                } else {
                    if !st.stop_ok {
                        out.push(UartEvent::FramingError(st.start));
                    } else if !st.parity_ok {
                        out.push(UartEvent::ParityError(st.start));
                    } else {
                        out.push(UartEvent::Byte(st.start, st.data));
                    }
                    self.frame = None;
                }
            }
        }

        if self.frame.is_none() && self.level && !level {
            self.frame = Some(FrameState {
                start: t,
                step: 0,
                data: 0,
                parity_ok: true,
                stop_ok: true,
            });
        }
        self.level = level;
        out
    }

    /// Advance past any in-flight frame assuming the line stays at its current
    /// level (useful at the end of a finite capture).
    pub fn flush(&mut self) -> Vec<UartEvent> {
        let Some(st) = self.frame else {
            return Vec::new();
        };
        let total_bits = 1.0
            + f64::from(self.config.data_bits.count())
            + if matches!(self.config.parity, UartParity::None) {
                0.0
            } else {
                1.0
            }
            + self.config.stop_bits.bit_times();
        let end_t = st.start + (total_bits + 1.0) / self.baud;
        self.feed(end_t, self.level)
    }

    /// Decode a UART signal directly from a [`LogicChannel`] capture.
    #[must_use]
    pub fn decode_channel(config: UartConfig, channel: &LogicChannel) -> Vec<UartEvent> {
        let mut decoder = Self::with_config(config);
        if let Some((_, init)) = channel.initial {
            decoder.level = init;
        }
        let mut out = Vec::new();
        for &(t, lvl) in &channel.edges {
            out.extend(decoder.feed(t, lvl));
        }
        out.extend(decoder.flush());
        out
    }

    /// The decoded bytes as text (non-UTF-8 bytes as U+FFFD).
    #[must_use]
    pub fn text(events: &[UartEvent]) -> String {
        let bytes: Vec<u8> = events
            .iter()
            .filter_map(|e| match e {
                UartEvent::Byte(_, b) => Some(*b),
                UartEvent::FramingError(_) | UartEvent::ParityError(_) => None,
            })
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// Write decoded UART events as CSV (`time_s,event,byte,char`).
///
/// # Errors
/// Returns any I/O error from `w`.
pub fn write_uart_csv(events: &[UartEvent], w: &mut impl Write) -> io::Result<()> {
    writeln!(w, "time_s,event,byte,char")?;
    for ev in events {
        match *ev {
            UartEvent::Byte(t, b) => {
                let ch = if (0x20..=0x7E).contains(&b) && b != b',' && b != b'"' {
                    (b as char).to_string()
                } else {
                    String::new()
                };
                writeln!(w, "{t:.9},byte,0x{b:02X},{ch}")?;
            }
            UartEvent::FramingError(t) => writeln!(w, "{t:.9},framing_error,,")?,
            UartEvent::ParityError(t) => writeln!(w, "{t:.9},parity_error,,")?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wave(bytes: &[u8], baud: f64) -> Vec<(f64, bool)> {
        let bit = 1.0 / baud;
        let mut t = 2.0 * bit;
        let mut out = vec![(0.0, true)];
        let mut put = |t: f64, l: bool| {
            if out.last().is_none_or(|&(_, prev)| prev != l) {
                out.push((t, l));
            }
        };
        for &b in bytes {
            put(t, false);
            t += bit;
            for i in 0..8 {
                put(t, (b >> i) & 1 != 0);
                t += bit;
            }
            put(t, true);
            t += bit;
        }
        out.push((t + bit, true));
        out
    }

    fn decode(samples: &[(f64, bool)], baud: f64) -> Vec<UartEvent> {
        let mut d = UartDecoder::new(baud);
        samples.iter().flat_map(|&(t, l)| d.feed(t, l)).collect()
    }

    #[test]
    fn decodes_an_8n1_message() {
        let ev = decode(&wave(b"ohmforge\n", 115_200.0), 115_200.0);
        assert_eq!(UartDecoder::text(&ev), "ohmforge\n");
        let UartEvent::Byte(t0, b'o') = ev[0] else {
            panic!("expected first byte: {ev:?}");
        };
        assert!((t0 - 2.0 / 115_200.0).abs() < 1e-12);
    }

    #[test]
    fn wrong_baud_does_not_decode_cleanly() {
        let ev = decode(&wave(b"U", 115_200.0), 9600.0);
        assert_ne!(UartDecoder::text(&ev), "U");
    }

    #[test]
    fn low_stop_bit_is_a_framing_error() {
        let baud = 1000.0;
        let bit = 1.0 / baud;
        let mut d = UartDecoder::new(baud);
        let mut ev = Vec::new();
        for &(t, l) in &[
            (0.0, true),
            (3.0 * bit, false),
            (4.0 * bit, true),
            (12.0 * bit, false),
            (14.0 * bit, true),
        ] {
            ev.extend(d.feed(t, l));
        }
        assert_eq!(ev, vec![UartEvent::FramingError(3.0 * bit)]);
    }
}
