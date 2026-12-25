//! Bus ports (RFC 0002, roadmap B1, `docs/design/buses.md` §3).
//!
//! A part that speaks a serial bus declares a [`BusPort`]: which of its pins
//! carry which bus role (I²C SDA and SCL, SPI SCK/MOSI/MISO/CS and so on).
//! One protocol model per device serves both simulation levels
//! ([`BusLevel`]): at the transaction level a router hands whole bytes to
//! the model; at the pin level a bit-level front end drives the real pads
//! through the analog solver and calls the same model.
//!
//! [`i2c`] holds the I²C vocabulary: the decoded [`i2c::I2cEvent`]s that
//! both levels and the protocol decoder produce, the scripted
//! [`i2c::I2cOp`]s, the [`i2c::I2cTarget`] protocol model, and the timing
//! and electrical limits of NXP UM10204 (I²C-bus specification and user
//! manual, Rev. 7.0, 1 October 2021).

use std::fmt;

/// Which serial bus a port speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BusKind {
    /// I²C (NXP UM10204): open-drain SDA and SCL with pull-ups.
    I2c,
    /// SPI: push-pull SCK, MOSI, MISO and chip selects.
    Spi,
    /// Asynchronous serial (UART).
    Uart,
    /// CAN (ISO 11898).
    Can,
}

impl BusKind {
    /// Lower-case name as used in circuit files and messages.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::I2c => "i2c",
            Self::Spi => "spi",
            Self::Uart => "uart",
            Self::Can => "can",
        }
    }
}

impl fmt::Display for BusKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How a bus is simulated (`docs/design/buses.md` §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BusLevel {
    /// Whole transactions are routed between protocol models at their
    /// nominal timing; the pads are not driven. Fast, and the default.
    #[default]
    Transaction,
    /// Every edge goes through the pads and the analog solver: pull-ups,
    /// bus capacitance, wired-AND, rise times and clock stretching are real.
    Pin,
}

impl BusLevel {
    /// Parse `"transaction"` or `"pin"`.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "transaction" => Some(Self::Transaction),
            "pin" => Some(Self::Pin),
            _ => None,
        }
    }

    /// The name [`Self::parse`] accepts.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transaction => "transaction",
            Self::Pin => "pin",
        }
    }
}

/// A bus a part takes part in: its kind and which pin plays each role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusPort {
    /// Port name, unique on the part (for example `i2c0`).
    pub name: String,
    /// The bus it speaks.
    pub kind: BusKind,
    /// Role to pin name, for example `("sda", "SDA")`, in a fixed order.
    pub pins: Vec<(String, String)>,
}

impl BusPort {
    /// An I²C port on pins `sda` and `scl`.
    pub fn i2c(name: &str, sda: &str, scl: &str) -> Self {
        Self {
            name: name.to_owned(),
            kind: BusKind::I2c,
            pins: vec![("sda".into(), sda.to_owned()), ("scl".into(), scl.to_owned())],
        }
    }

    /// An SPI port on pins `sck`, `mosi`, `miso` and `cs`.
    pub fn spi(name: &str, sck: &str, mosi: &str, miso: &str, cs: &str) -> Self {
        Self {
            name: name.to_owned(),
            kind: BusKind::Spi,
            pins: vec![
                ("sck".into(), sck.to_owned()),
                ("mosi".into(), mosi.to_owned()),
                ("miso".into(), miso.to_owned()),
                ("cs".into(), cs.to_owned()),
            ],
        }
    }

    /// A UART port on pins `tx` and `rx`.
    pub fn uart(name: &str, tx: &str, rx: &str) -> Self {
        Self {
            name: name.to_owned(),
            kind: BusKind::Uart,
            pins: vec![("tx".into(), tx.to_owned()), ("rx".into(), rx.to_owned())],
        }
    }

    /// The pin playing `role`, if any.
    pub fn pin(&self, role: &str) -> Option<&str> {
        self.pins.iter().find(|(r, _)| r == role).map(|(_, p)| p.as_str())
    }
}

pub mod i2c {
    //! I²C vocabulary and NXP UM10204 Rev. 7.0 limits.

    /// The two I²C lines.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
    pub enum I2cLine {
        /// Serial data.
        Sda,
        /// Serial clock.
        Scl,
    }

    impl I2cLine {
        /// Upper-case line name for messages.
        pub fn as_str(self) -> &'static str {
            match self {
                Self::Sda => "SDA",
                Self::Scl => "SCL",
            }
        }
    }

    /// One decoded piece of I²C traffic. The transaction-level router, the
    /// pin-level controller and the protocol decoder all produce these, so
    /// the two levels can be compared event for event.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum I2cEvent {
        /// START (`repeated` for a START without a STOP before it, Sr).
        Start {
            /// A repeated START (Sr).
            repeated: bool,
        },
        /// The address byte: 7-bit address, R/W̄ bit and whether a target
        /// acknowledged it (ninth bit low).
        Address {
            /// 7-bit address.
            addr: u8,
            /// R/W̄ = 1.
            read: bool,
            /// Acknowledged.
            ack: bool,
        },
        /// A data byte and its ninth bit (ACK low, NACK high), from either
        /// direction.
        Data {
            /// The byte.
            byte: u8,
            /// Acknowledged.
            ack: bool,
        },
        /// STOP.
        Stop,
    }

    /// One scripted controller transaction (START … STOP).
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum I2cOp {
        /// Write `data` to `addr`.
        Write {
            /// 7-bit address.
            addr: u8,
            /// Bytes to send.
            data: Vec<u8>,
        },
        /// Read `len` bytes from `addr` (the controller ACKs all but the last).
        Read {
            /// 7-bit address.
            addr: u8,
            /// Bytes to read.
            len: usize,
        },
        /// Write `data`, then a repeated START and read `len` bytes.
        WriteRead {
            /// 7-bit address.
            addr: u8,
            /// Bytes to send first.
            data: Vec<u8>,
            /// Bytes to read after Sr.
            len: usize,
        },
    }

    /// A device's I²C protocol model, shared by both simulation levels.
    ///
    /// The calls follow the bus: [`Self::addressed`] after an address byte
    /// that matches, then [`Self::write`] per byte received or
    /// [`Self::read`] per byte to send (and [`Self::read_acked`] with the
    /// controller's ninth bit), and [`Self::stop`] at STOP. A repeated START
    /// calls [`Self::addressed`] again without a STOP.
    pub trait I2cTarget: Send {
        /// Whether this device answers to `addr` (7-bit).
        fn responds_to(&self, addr: u8) -> bool;
        /// Addressed for a write (`read = false`) or read; return the ACK.
        fn addressed(&mut self, read: bool) -> bool;
        /// A byte from the controller; return the ACK.
        fn write(&mut self, byte: u8) -> bool;
        /// The next byte to send to the controller.
        fn read(&mut self) -> u8;
        /// The controller's ninth bit after a byte we sent (true = ACK).
        fn read_acked(&mut self, _ack: bool) {}
        /// STOP on the bus.
        fn stop(&mut self) {}
        /// The bus time of the calls that follow: at the pin level, the
        /// time of the edge being handled (called before every line
        /// change). A model with internal timing, such as an EEPROM write
        /// cycle, keeps its clock from here. The transaction-level router
        /// has no clock of its own; it forwards a time only when its owner
        /// sets one.
        fn at(&mut self, _now: slabvolt_core::SimTime) {}
    }

    /// I²C speed modes of UM10204 Table 11.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum I2cMode {
        /// Standard-mode, up to 100 kbit/s.
        Standard,
        /// Fast-mode, up to 400 kbit/s.
        Fast,
        /// Fast-mode Plus, up to 1 Mbit/s.
        FastPlus,
    }

    /// Timing and load limits of one speed mode (seconds and farads), from
    /// UM10204 Rev. 7.0 Table 11, referred to VIL(max) = 0.3 VDD and
    /// VIH(min) = 0.7 VDD.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct I2cTiming {
        /// fSCL maximum (Hz).
        pub f_scl_max: f64,
        /// tHD;STA minimum: hold time of a (repeated) START.
        pub t_hd_sta: f64,
        /// tLOW minimum: SCL low period.
        pub t_low: f64,
        /// tHIGH minimum: SCL high period.
        pub t_high: f64,
        /// tSU;STA minimum: set-up time of a repeated START.
        pub t_su_sta: f64,
        /// tSU;DAT minimum: data set-up time.
        pub t_su_dat: f64,
        /// tr maximum: rise time of SDA and SCL.
        pub t_r_max: f64,
        /// tf maximum: fall time of SDA and SCL.
        pub t_f_max: f64,
        /// tSU;STO minimum: set-up time of STOP.
        pub t_su_sto: f64,
        /// tBUF minimum: bus free time between STOP and START.
        pub t_buf: f64,
        /// tVD;DAT and tVD;ACK maximum: data valid time after SCL low.
        pub t_vd_dat_max: f64,
        /// Cb maximum: capacitive load of each bus line.
        pub cb_max: f64,
    }

    /// ln(0.7 / 0.3): an RC rise from 0.3 VDD to 0.7 VDD takes 0.8473 RC
    /// (UM10204 §7.1, Figure 40).
    pub const RISE_FACTOR: f64 = 0.847_297_860_387_203_8;
    /// VIL maximum as a fraction of VDD (Table 10).
    pub const VIL_FRACTION: f64 = 0.3;
    /// VIH minimum as a fraction of VDD (Table 10).
    pub const VIH_FRACTION: f64 = 0.7;
    /// VOL maximum (V) at the mode's IOL, VDD > 2 V (Table 10, VOL1).
    pub const VOL_MAX: f64 = 0.4;
    /// Ci maximum per I/O pin (F) (Table 10).
    pub const CI_MAX: f64 = 10e-12;

    impl I2cMode {
        /// Table 11 limits for this mode.
        pub fn timing(self) -> I2cTiming {
            match self {
                Self::Standard => I2cTiming {
                    f_scl_max: 100e3,
                    t_hd_sta: 4.0e-6,
                    t_low: 4.7e-6,
                    t_high: 4.0e-6,
                    t_su_sta: 4.7e-6,
                    t_su_dat: 250e-9,
                    t_r_max: 1000e-9,
                    t_f_max: 300e-9,
                    t_su_sto: 4.0e-6,
                    t_buf: 4.7e-6,
                    t_vd_dat_max: 3.45e-6,
                    cb_max: 400e-12,
                },
                Self::Fast => I2cTiming {
                    f_scl_max: 400e3,
                    t_hd_sta: 0.6e-6,
                    t_low: 1.3e-6,
                    t_high: 0.6e-6,
                    t_su_sta: 0.6e-6,
                    t_su_dat: 100e-9,
                    t_r_max: 300e-9,
                    t_f_max: 300e-9,
                    t_su_sto: 0.6e-6,
                    t_buf: 1.3e-6,
                    t_vd_dat_max: 0.9e-6,
                    cb_max: 400e-12,
                },
                Self::FastPlus => I2cTiming {
                    f_scl_max: 1e6,
                    t_hd_sta: 0.26e-6,
                    t_low: 0.5e-6,
                    t_high: 0.26e-6,
                    t_su_sta: 0.26e-6,
                    t_su_dat: 50e-9,
                    t_r_max: 120e-9,
                    t_f_max: 120e-9,
                    t_su_sto: 0.26e-6,
                    t_buf: 0.5e-6,
                    t_vd_dat_max: 0.45e-6,
                    cb_max: 550e-12,
                },
            }
        }

        /// IOL (A) at which VOL ≤ [`VOL_MAX`] (Table 10: 3 mA in Standard-
        /// and Fast-mode, 20 mA in Fast-mode Plus).
        pub fn iol(self) -> f64 {
            match self {
                Self::Standard | Self::Fast => 3e-3,
                Self::FastPlus => 20e-3,
            }
        }

        /// Human-readable name.
        pub fn as_str(self) -> &'static str {
            match self {
                Self::Standard => "Standard-mode",
                Self::Fast => "Fast-mode",
                Self::FastPlus => "Fast-mode Plus",
            }
        }

        /// Smallest pull-up (Ω) that lets an output reach VOL at IOL:
        /// (VDD − VOL(max)) / IOL (UM10204 §7.1).
        pub fn rp_min(self, vdd: f64) -> f64 {
            (vdd - VOL_MAX) / self.iol()
        }

        /// Largest pull-up (Ω) that keeps the rise time within tr(max) on
        /// `cb` farads: tr / (0.8473 · Cb) (UM10204 §7.1).
        pub fn rp_max(self, cb: f64) -> f64 {
            self.timing().t_r_max / (RISE_FACTOR * cb)
        }
    }

    /// The 0.3 VDD to 0.7 VDD rise time (s) of a pull-up `rp` on `cb`.
    pub fn rise_time(rp: f64, cb: f64) -> f64 {
        RISE_FACTOR * rp * cb
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn close(a: f64, b: f64, rel: f64) -> bool {
            ((a - b) / b).abs() <= rel
        }

        #[test]
        fn rise_factor_is_ln_seven_thirds() {
            assert!((RISE_FACTOR - (0.7f64 / 0.3).ln()).abs() < 1e-15);
        }

        #[test]
        fn pull_up_limits_match_um10204_section_7_1() {
            // Rp(min) at 3.3 V with 3 mA: (3.3 - 0.4) / 3 mA = 967 Ω; at
            // 5.5 V, 1.7 kΩ (the §7.1 worked example).
            assert!(close(I2cMode::Fast.rp_min(3.3), 966.7, 1e-3));
            assert!(close(I2cMode::Standard.rp_min(5.5), 1700.0, 1e-9));
            // Rp(max) at each mode's Cb(max) (Figure 41's end points).
            assert!(close(I2cMode::Standard.rp_max(400e-12), 2950.6, 1e-3));
            assert!(close(I2cMode::Fast.rp_max(400e-12), 885.2, 1e-3));
            assert!(close(I2cMode::FastPlus.rp_max(550e-12), 257.5, 1e-3));
            // Fast-mode at 3.3 V on 400 pF has no valid pull-up.
            assert!(I2cMode::Fast.rp_min(3.3) > I2cMode::Fast.rp_max(400e-12));
        }

        #[test]
        fn rise_time_scales_with_rc() {
            assert!(close(rise_time(10e3, 400e-12), 3.389e-6, 1e-3));
            assert!(close(rise_time(4.7e3, 120e-12), 477.9e-9, 1e-3));
        }

        #[test]
        fn modes_are_ordered() {
            let (s, f, p) = (
                I2cMode::Standard.timing(),
                I2cMode::Fast.timing(),
                I2cMode::FastPlus.timing(),
            );
            assert!(s.f_scl_max < f.f_scl_max && f.f_scl_max < p.f_scl_max);
            assert!(s.t_r_max > f.t_r_max && f.t_r_max > p.t_r_max);
            // The minimum low and high periods fit in one fSCL(max) period.
            for t in [s, f, p] {
                assert!(t.t_low + t.t_high <= 1.0 / t.f_scl_max + 1e-12);
            }
        }
    }
}

pub mod spi {
    //! SPI vocabulary (roadmap B3 / B5, `docs/design/buses.md` §4b).

    /// Idle level of the serial clock (`CPOL`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub enum ClockPolarity {
        /// Clock idles low (`CPOL = 0`).
        #[default]
        IdleLow,
        /// Clock idles high (`CPOL = 1`).
        IdleHigh,
    }

    /// Clock edge on which data is sampled (`CPHA`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub enum ClockPhase {
        /// Sample on the leading (first) edge of each clock cycle (`CPHA = 0`).
        #[default]
        LeadingEdge,
        /// Sample on the trailing (second) edge of each clock cycle (`CPHA = 1`).
        TrailingEdge,
    }

    /// Standard SPI clock mode (modes 0 through 3).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub enum SpiMode {
        /// `CPOL = 0, CPHA = 0`: idle low, sample on rising edge.
        #[default]
        Mode0,
        /// `CPOL = 0, CPHA = 1`: idle low, sample on falling edge.
        Mode1,
        /// `CPOL = 1, CPHA = 0`: idle high, sample on falling edge.
        Mode2,
        /// `CPOL = 1, CPHA = 1`: idle high, sample on rising edge.
        Mode3,
    }

    impl SpiMode {
        /// Construct a mode from its clock polarity and phase.
        #[must_use]
        pub const fn from_parts(polarity: ClockPolarity, phase: ClockPhase) -> Self {
            match (polarity, phase) {
                (ClockPolarity::IdleLow, ClockPhase::LeadingEdge) => Self::Mode0,
                (ClockPolarity::IdleLow, ClockPhase::TrailingEdge) => Self::Mode1,
                (ClockPolarity::IdleHigh, ClockPhase::LeadingEdge) => Self::Mode2,
                (ClockPolarity::IdleHigh, ClockPhase::TrailingEdge) => Self::Mode3,
            }
        }

        /// Clock polarity (`CPOL`).
        #[must_use]
        pub const fn polarity(self) -> ClockPolarity {
            match self {
                Self::Mode0 | Self::Mode1 => ClockPolarity::IdleLow,
                Self::Mode2 | Self::Mode3 => ClockPolarity::IdleHigh,
            }
        }

        /// Clock phase (`CPHA`).
        #[must_use]
        pub const fn phase(self) -> ClockPhase {
            match self {
                Self::Mode0 | Self::Mode2 => ClockPhase::LeadingEdge,
                Self::Mode1 | Self::Mode3 => ClockPhase::TrailingEdge,
            }
        }

        /// `true` when data is sampled on the rising edge of `SCK` (modes 0 and 3).
        #[must_use]
        pub const fn samples_on_rising(self) -> bool {
            matches!(self, Self::Mode0 | Self::Mode3)
        }
    }

    /// Bit transmission order within each SPI byte.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub enum SpiBitOrder {
        /// Most-significant bit first (standard default).
        #[default]
        MsbFirst,
        /// Least-significant bit first.
        LsbFirst,
    }

    /// Active polarity of the chip-select (`CS`) line.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub enum CsPolarity {
        /// Chip select is asserted when low (standard `CS#` / `SS#`).
        #[default]
        ActiveLow,
        /// Chip select is asserted when high.
        ActiveHigh,
    }

    impl CsPolarity {
        /// `true` if the given logic level asserts chip select.
        #[must_use]
        pub const fn is_selected(self, high: bool) -> bool {
            match self {
                Self::ActiveLow => !high,
                Self::ActiveHigh => high,
            }
        }
    }

    /// The four SPI signal lines.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
    pub enum SpiLine {
        /// Serial clock.
        Sck,
        /// Controller-out, peripheral-in.
        Mosi,
        /// Controller-in, peripheral-out.
        Miso,
        /// Chip select.
        Cs,
    }

    impl SpiLine {
        /// Upper-case line name for messages.
        #[must_use]
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Sck => "SCK",
                Self::Mosi => "MOSI",
                Self::Miso => "MISO",
                Self::Cs => "CS",
            }
        }
    }

    /// One decoded piece of SPI traffic.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SpiEvent {
        /// Chip select asserted.
        Select,
        /// One full-duplex 8-bit transfer; `None` for an unprobed data line.
        Transfer {
            /// Byte shifted on MOSI, if that line is observed.
            mosi: Option<u8>,
            /// Byte shifted on MISO, if that line is observed.
            miso: Option<u8>,
        },
        /// Chip select deasserted.
        Deselect,
    }

    /// A device's SPI protocol model, shared by transaction and pin levels.
    ///
    /// Follows the bus: [`Self::select`] when CS asserts, [`Self::transfer`]
    /// for each full-duplex 8-bit exchange (MOSI in, MISO out), and
    /// [`Self::deselect`] when CS deasserts.
    pub trait SpiTarget: Send {
        /// Chip select asserted.
        fn select(&mut self) {}
        /// One 8-bit full-duplex transfer: receives `mosi`, returns `miso`.
        fn transfer(&mut self, mosi: u8) -> u8;
        /// Chip select deasserted.
        fn deselect(&mut self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_parse_round_trip() {
        for l in [BusLevel::Transaction, BusLevel::Pin] {
            assert_eq!(BusLevel::parse(l.as_str()), Some(l));
        }
        assert_eq!(BusLevel::parse("Pin"), None);
        assert_eq!(BusLevel::default(), BusLevel::Transaction);
    }

    #[test]
    fn i2c_port_names_its_pins() {
        let p = BusPort::i2c("i2c0", "SDA", "SCL");
        assert_eq!(p.kind, BusKind::I2c);
        assert_eq!(p.pin("sda"), Some("SDA"));
        assert_eq!(p.pin("scl"), Some("SCL"));
        assert_eq!(p.pin("sck"), None);
        assert_eq!(p.kind.to_string(), "i2c");
    }

    #[test]
    fn spi_and_uart_ports_name_their_pins() {
        let s = BusPort::spi("spi2", "SCK", "MOSI", "MISO", "CS");
        assert_eq!(s.kind, BusKind::Spi);
        assert_eq!(s.pin("sck"), Some("SCK"));
        assert_eq!(s.pin("mosi"), Some("MOSI"));
        assert_eq!(s.pin("miso"), Some("MISO"));
        assert_eq!(s.pin("cs"), Some("CS"));

        let u = BusPort::uart("uart0", "TX", "RX");
        assert_eq!(u.kind, BusKind::Uart);
        assert_eq!(u.pin("tx"), Some("TX"));
        assert_eq!(u.pin("rx"), Some("RX"));
    }

    #[test]
    fn spi_modes_map_polarity_phase_and_sampling_edge() {
        use spi::{ClockPhase, ClockPolarity, SpiMode};
        assert_eq!(SpiMode::Mode0.polarity(), ClockPolarity::IdleLow);
        assert_eq!(SpiMode::Mode0.phase(), ClockPhase::LeadingEdge);
        assert!(SpiMode::Mode0.samples_on_rising());

        assert_eq!(SpiMode::Mode1.polarity(), ClockPolarity::IdleLow);
        assert_eq!(SpiMode::Mode1.phase(), ClockPhase::TrailingEdge);
        assert!(!SpiMode::Mode1.samples_on_rising());

        assert_eq!(SpiMode::Mode2.polarity(), ClockPolarity::IdleHigh);
        assert_eq!(SpiMode::Mode2.phase(), ClockPhase::LeadingEdge);
        assert!(!SpiMode::Mode2.samples_on_rising());

        assert_eq!(SpiMode::Mode3.polarity(), ClockPolarity::IdleHigh);
        assert_eq!(SpiMode::Mode3.phase(), ClockPhase::TrailingEdge);
        assert!(SpiMode::Mode3.samples_on_rising());

        for mode in [SpiMode::Mode0, SpiMode::Mode1, SpiMode::Mode2, SpiMode::Mode3] {
            assert_eq!(SpiMode::from_parts(mode.polarity(), mode.phase()), mode);
        }
    }
}
