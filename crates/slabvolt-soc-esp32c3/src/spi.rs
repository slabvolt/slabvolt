//! ESP32-C3 General-Purpose SPI2 (GPSPI2) controller (TRM chapter 25,
//! base `0x6002_4000`, IRQ 19, roadmap B3).
//!
//! Models master mode (SPI modes 0–3 via `CK_IDLE_EDGE`/`CK_OUT_EDGE`,
//! MSB/LSB bit order, CS0–CS2, full/half duplex, `W0..W15` 64-byte buffer
//! and DMA buffer transfers) and slave mode (`SPI_SLAVE_REG.SLAVE_MODE`).

use slabvolt_component_api::bus::spi::{ClockPhase, ClockPolarity, SpiBitOrder, SpiMode, SpiTarget};
use slabvolt_core::SimTime;

/// GPSPI2 register offsets (TRM §25.7).
pub mod reg {
    /// Command trigger register (bit 24 = USR, bit 23 = UPDATE).
    pub const CMD: u32 = 0x00;
    /// Address phase value.
    pub const ADDR: u32 = 0x04;
    /// Control register (bit order, QIO/DIO).
    pub const CTRL: u32 = 0x08;
    /// Clock divider configuration.
    pub const CLOCK: u32 = 0x0C;
    /// User phase & mode configuration.
    pub const USER: u32 = 0x10;
    /// Address & dummy bit lengths.
    pub const USER1: u32 = 0x14;
    /// Command bit length & value.
    pub const USER2: u32 = 0x18;
    /// Master data bit length (bits - 1).
    pub const MS_DLEN: u32 = 0x1C;
    /// CS disables & clock idle polarity.
    pub const MISC: u32 = 0x20;
    /// DMA configuration.
    pub const DMA_CONF: u32 = 0x28;
    /// Interrupt enable.
    pub const DMA_INT_ENA: u32 = 0x34;
    /// Interrupt clear.
    pub const DMA_INT_CLR: u32 = 0x38;
    /// Raw interrupt status.
    pub const DMA_INT_RAW: u32 = 0x3C;
    /// Masked interrupt status.
    pub const DMA_INT_ST: u32 = 0x40;
    /// First data buffer word (`W0..W15` = `0x98..=0xD4`).
    pub const W0: u32 = 0x98;
    /// Last data buffer word.
    pub const W15: u32 = 0xD4;
    /// Slave mode control.
    pub const SLAVE: u32 = 0xE0;
    /// Slave received data bit length.
    pub const SLAVE1: u32 = 0xE4;
}

/// Bit masks for GPSPI2 registers.
pub mod bits {
    /// `SPI_CMD_REG.USR`: start user-defined transaction.
    pub const CMD_USR: u32 = 1 << 24;
    /// `SPI_CTRL_REG.WR_BIT_ORDER` (1 = LSB first).
    pub const CTRL_WR_LSB: u32 = 1 << 26;
    /// `SPI_CTRL_REG.RD_BIT_ORDER` (1 = LSB first).
    pub const CTRL_RD_LSB: u32 = 1 << 25;
    /// `SPI_USER_REG.DOUTDIN`: full-duplex mode.
    pub const USER_DOUTDIN: u32 = 1 << 0;
    /// `SPI_USER_REG.CK_OUT_EDGE` (CPHA).
    pub const USER_CK_OUT_EDGE: u32 = 1 << 9;
    /// `SPI_USER_REG.USR_MOSI`: enable MOSI data phase.
    pub const USER_MOSI: u32 = 1 << 27;
    /// `SPI_USER_REG.USR_MISO`: enable MISO data phase.
    pub const USER_MISO: u32 = 1 << 28;
    /// `SPI_MISC_REG.CK_IDLE_EDGE` (CPOL).
    pub const MISC_CK_IDLE_EDGE: u32 = 1 << 29;
    /// `SPI_DMA_CONF_REG.DMA_RX_ENA`.
    pub const DMA_RX_ENA: u32 = 1 << 27;
    /// `SPI_DMA_CONF_REG.DMA_TX_ENA`.
    pub const DMA_TX_ENA: u32 = 1 << 28;
    /// `SPI_DMA_INT_*.TRANS_DONE_INT`.
    pub const INT_TRANS_DONE: u32 = 1 << 12;
    /// `SPI_SLAVE_REG.SLAVE_MODE`.
    pub const SLAVE_MODE: u32 = 1 << 26;
    /// `SPI_SLAVE_REG.SOFT_RESET`.
    pub const SLAVE_SOFT_RESET: u32 = 1 << 27;
}

/// One recorded SPI pin transition produced by a GPSPI2 master transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpiPinEdge {
    /// Timestamp of the edge.
    pub at: SimTime,
    /// Pin index: 0 = SCK, 1 = MOSI, 2 = MISO, 3 = CS.
    pub pin: u8,
    /// New logic level.
    pub high: bool,
}

/// One GPIO-matrix signal change emitted by GPSPI2 during a pin-level master transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpiSignalChange {
    /// Simulation time of the transition.
    pub at: SimTime,
    /// GPIO matrix output signal index (`FSPICLK_OUT`, `FSPID_OUT`, `FSPICS0_OUT..2`).
    pub signal: usize,
    /// New logic level (`true` = high).
    pub level: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PinPhase {
    AssertCs,
    SetupMosi,
    LeadEdge,
    TrailEdge,
    DeassertCs,
}

#[derive(Debug, Clone)]
struct PinMasterTx {
    tx: Vec<u8>,
    rx: Vec<u8>,
    byte_idx: usize,
    bit_idx: u8,
    rx_byte: u8,
    cpol: bool,
    cpha: bool,
    order: SpiBitOrder,
    cs_signal: Option<usize>,
    /// Time SCK stays at its active level (`!CPOL`) each bit.
    active: SimTime,
    /// Time SCK stays at its idle level (`CPOL`) each bit.
    idle: SimTime,
    next_at: SimTime,
    phase: PinPhase,
}

/// APB clock that feeds GPSPI2 while the CPU runs from the PLL (TRM
/// chapter 1: APB_CLK is 80 MHz).
const APB_PS: u64 = 12_500;

/// First half of `d`, rounded down to the picosecond.
fn half_of(d: SimTime) -> SimTime {
    SimTime(d.0 / 2)
}

/// What is left of `d` after [`half_of`].
fn rest_after_half(d: SimTime) -> SimTime {
    SimTime(d.0 - d.0 / 2)
}

/// ESP32-C3 GPSPI2 peripheral (master and slave).
#[derive(Debug, Clone)]
pub struct Gpspi2 {
    addr: u32,
    ctrl: u32,
    clock: u32,
    user: u32,
    user1: u32,
    user2: u32,
    ms_dlen: u32,
    misc: u32,
    dma_conf: u32,
    int_ena: u32,
    int_raw: u32,
    data_buf: [u32; 16],
    slave: u32,
    slave1: u32,
    dma_tx: Vec<u8>,
    dma_rx: Vec<u8>,
    edges: Vec<SpiPinEdge>,
    /// Pending master transaction ready to execute against a target.
    pending_tx: Option<Vec<u8>>,
    /// Active pin-level master transaction stepped over `SimTime`.
    pin_tx: Option<PinMasterTx>,
    /// External MISO (`FSPIQ_IN`) line level seen by the controller.
    miso_in: bool,
    /// GPIO-matrix output signal changes ready to apply.
    sig_changes: Vec<SpiSignalChange>,
}

impl Default for Gpspi2 {
    fn default() -> Self {
        Self::new()
    }
}

impl Gpspi2 {
    /// Reset state per ESP32-C3 TRM §25.7.
    #[must_use]
    pub fn new() -> Self {
        Self {
            addr: 0,
            ctrl: 0x003C_0000,
            clock: 0x0000_3043,
            user: 0x8000_0040,
            user1: 0xB800_0007,
            user2: 0x7000_0000,
            ms_dlen: 0,
            misc: 0x0000_003E, // CS0 enabled (bit 0 = 0), CS1..CS5 disabled
            dma_conf: 0,
            int_ena: 0,
            int_raw: 0,
            data_buf: [0; 16],
            slave: 0,
            slave1: 0,
            dma_tx: Vec::new(),
            dma_rx: Vec::new(),
            edges: Vec::new(),
            pending_tx: None,
            pin_tx: None,
            miso_in: true,
            sig_changes: Vec::new(),
        }
    }

    /// Whether `off` is a modelled GPSPI2 register offset.
    #[must_use]
    pub const fn is_reg(off: u32) -> bool {
        matches!(
            off,
            reg::CMD
                | reg::ADDR
                | reg::CTRL
                | reg::CLOCK
                | reg::USER
                | reg::USER1
                | reg::USER2
                | reg::MS_DLEN
                | reg::MISC
                | reg::DMA_CONF
                | reg::DMA_INT_ENA
                | reg::DMA_INT_CLR
                | reg::DMA_INT_RAW
                | reg::DMA_INT_ST
                | reg::W0..=reg::W15 | reg::SLAVE | reg::SLAVE1
        )
    }

    /// Active SPI mode decoded from `MISC.CK_IDLE_EDGE` (CPOL) and `USER.CK_OUT_EDGE` (CPHA).
    #[must_use]
    pub const fn mode(&self) -> SpiMode {
        let pol = if (self.misc & bits::MISC_CK_IDLE_EDGE) != 0 {
            ClockPolarity::IdleHigh
        } else {
            ClockPolarity::IdleLow
        };
        let pha = if (self.user & bits::USER_CK_OUT_EDGE) != 0 {
            ClockPhase::TrailingEdge
        } else {
            ClockPhase::LeadingEdge
        };
        SpiMode::from_parts(pol, pha)
    }

    /// Configured transmit bit order.
    #[must_use]
    pub const fn tx_bit_order(&self) -> SpiBitOrder {
        if (self.ctrl & bits::CTRL_WR_LSB) != 0 {
            SpiBitOrder::LsbFirst
        } else {
            SpiBitOrder::MsbFirst
        }
    }

    /// Active chip-select line index (`0..=2`) or `None` if all disabled.
    #[must_use]
    pub const fn active_cs(&self) -> Option<u8> {
        if (self.misc & 1) == 0 {
            Some(0)
        } else if (self.misc & 2) == 0 {
            Some(1)
        } else if (self.misc & 4) == 0 {
            Some(2)
        } else {
            None
        }
    }

    /// Whether slave mode is active.
    #[must_use]
    pub const fn is_slave(&self) -> bool {
        (self.slave & bits::SLAVE_MODE) != 0
    }

    /// Whether an enabled GPSPI2 interrupt is pending.
    #[must_use]
    pub const fn irq(&self) -> bool {
        (self.int_raw & self.int_ena) != 0
    }

    /// Whether DMA TX is enabled (`SPI_DMA_CONF_REG.DMA_TX_ENA`).
    #[must_use]
    pub fn dma_tx_enabled(&self) -> bool {
        (self.dma_conf & bits::DMA_TX_ENA) != 0
    }

    /// Whether DMA RX is enabled (`SPI_DMA_CONF_REG.DMA_RX_ENA`).
    #[must_use]
    pub fn dma_rx_enabled(&self) -> bool {
        (self.dma_conf & bits::DMA_RX_ENA) != 0
    }

    /// Whether any DMA RX bytes are buffered waiting to be drained.
    #[must_use]
    pub fn has_dma_rx(&self) -> bool {
        !self.dma_rx.is_empty()
    }

    /// Stage a DMA TX buffer for the next master or slave transaction.
    pub fn load_dma_tx(&mut self, data: Vec<u8>) {
        self.dma_tx = data;
    }

    /// Take bytes received via DMA during the last transaction.
    pub fn take_dma_rx(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.dma_rx)
    }

    /// Take pin-level edges generated by master transactions.
    pub fn take_edges(&mut self) -> Vec<SpiPinEdge> {
        std::mem::take(&mut self.edges)
    }

    /// Read a GPSPI2 register.
    pub fn read(&self, off: u32) -> Option<u32> {
        Some(match off {
            reg::CMD => {
                if self.pin_tx.is_some() || self.pending_tx.is_some() {
                    bits::CMD_USR
                } else {
                    0
                }
            }
            reg::ADDR => self.addr,
            reg::CTRL => self.ctrl,
            reg::CLOCK => self.clock,
            reg::USER => self.user,
            reg::USER1 => self.user1,
            reg::USER2 => self.user2,
            reg::MS_DLEN => self.ms_dlen,
            reg::MISC => self.misc,
            reg::DMA_CONF => self.dma_conf,
            reg::DMA_INT_ENA => self.int_ena,
            reg::DMA_INT_CLR => 0,
            reg::DMA_INT_RAW => self.int_raw,
            reg::DMA_INT_ST => self.int_raw & self.int_ena,
            reg::W0..=reg::W15 => self.data_buf[((off - reg::W0) / 4) as usize],
            reg::SLAVE => self.slave,
            reg::SLAVE1 => self.slave1,
            _ => return None,
        })
    }

    /// Write a GPSPI2 register.
    pub fn write(&mut self, off: u32, v: u32) -> Option<()> {
        match off {
            reg::CMD => {
                if (v & bits::CMD_USR) != 0 && !self.is_slave() {
                    let bytes = self.extract_tx_bytes();
                    self.pending_tx = Some(bytes);
                }
            }
            reg::ADDR => self.addr = v,
            reg::CTRL => self.ctrl = v,
            reg::CLOCK => self.clock = v,
            reg::USER => self.user = v,
            reg::USER1 => self.user1 = v,
            reg::USER2 => self.user2 = v,
            reg::MS_DLEN => self.ms_dlen = v & 0x0003_FFFF,
            reg::MISC => self.misc = v,
            reg::DMA_CONF => self.dma_conf = v,
            reg::DMA_INT_ENA => self.int_ena = v,
            reg::DMA_INT_CLR => self.int_raw &= !v,
            reg::W0..=reg::W15 => self.data_buf[((off - reg::W0) / 4) as usize] = v,
            reg::SLAVE => {
                if (v & bits::SLAVE_SOFT_RESET) != 0 {
                    self.slave1 = 0;
                }
                self.slave = v & !bits::SLAVE_SOFT_RESET;
            }
            reg::SLAVE1 => self.slave1 = v,
            _ => return None,
        }
        Some(())
    }

    fn transfer_len_bytes(&self) -> usize {
        let bits = (self.ms_dlen as usize) + 1;
        bits.div_ceil(8)
    }

    fn extract_tx_bytes(&self) -> Vec<u8> {
        let len = self.transfer_len_bytes();
        if (self.dma_conf & bits::DMA_TX_ENA) != 0 {
            let mut out = self.dma_tx.clone();
            out.resize(len, 0xFF);
            return out;
        }
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            let word = self.data_buf.get(i / 4).copied().unwrap_or(0);
            out.push(((word >> ((i % 4) * 8)) & 0xFF) as u8);
        }
        out
    }

    fn store_rx_bytes(&mut self, rx: &[u8]) {
        if (self.dma_conf & bits::DMA_RX_ENA) != 0 {
            self.dma_rx = rx.to_vec();
            return;
        }
        self.data_buf.fill(0);
        for (i, &b) in rx.iter().take(64).enumerate() {
            self.data_buf[i / 4] |= u32::from(b) << ((i % 4) * 8);
        }
    }

    /// Execute a pending master transaction against `target`, recording pin-level
    /// SCK/MOSI/MISO/CS edges starting at `start` and raising `TRANS_DONE_INT`.
    pub fn run_pending_master<T: SpiTarget + ?Sized>(&mut self, target: &mut T, start: SimTime) -> bool {
        let Some(tx) = self.pending_tx.take() else {
            return false;
        };
        let mode = self.mode();
        let order = self.tx_bit_order();
        let cpol = matches!(mode, SpiMode::Mode2 | SpiMode::Mode3);
        let cpha = matches!(mode, SpiMode::Mode1 | SpiMode::Mode3);
        let half = SimTime::from_ns(500); // 1 MHz nominal edge cadence
        let mut t = start;

        target.select();
        self.edges.push(SpiPinEdge {
            at: t,
            pin: 3,
            high: false,
        }); // CS assert

        let mut rx = Vec::with_capacity(tx.len());
        for &mosi_byte in &tx {
            let miso_byte = target.transfer(mosi_byte);
            rx.push(miso_byte);
            for bit_i in 0..8 {
                let shift = match order {
                    SpiBitOrder::MsbFirst => 7 - bit_i,
                    SpiBitOrder::LsbFirst => bit_i,
                };
                let mb = (mosi_byte >> shift) & 1 != 0;
                let ib = (miso_byte >> shift) & 1 != 0;
                if !cpha {
                    t = t.saturating_add(SimTime::from_ns(250));
                    self.edges.push(SpiPinEdge {
                        at: t,
                        pin: 1,
                        high: mb,
                    });
                    self.edges.push(SpiPinEdge {
                        at: t,
                        pin: 2,
                        high: ib,
                    });
                    t = t.saturating_add(SimTime::from_ns(250));
                    self.edges.push(SpiPinEdge {
                        at: t,
                        pin: 0,
                        high: !cpol,
                    });
                    t = t.saturating_add(half);
                    self.edges.push(SpiPinEdge {
                        at: t,
                        pin: 0,
                        high: cpol,
                    });
                } else {
                    t = t.saturating_add(half);
                    self.edges.push(SpiPinEdge {
                        at: t,
                        pin: 0,
                        high: !cpol,
                    });
                    t = t.saturating_add(SimTime::from_ns(125));
                    self.edges.push(SpiPinEdge {
                        at: t,
                        pin: 1,
                        high: mb,
                    });
                    self.edges.push(SpiPinEdge {
                        at: t,
                        pin: 2,
                        high: ib,
                    });
                    t = t.saturating_add(SimTime::from_ns(375));
                    self.edges.push(SpiPinEdge {
                        at: t,
                        pin: 0,
                        high: cpol,
                    });
                }
            }
        }

        t = t.saturating_add(half);
        target.deselect();
        self.edges.push(SpiPinEdge {
            at: t,
            pin: 3,
            high: true,
        }); // CS deassert

        self.store_rx_bytes(&rx);
        self.int_raw |= bits::INT_TRANS_DONE;
        true
    }

    /// Whether a master transaction is queued by `SPI_CMD.USR`.
    #[must_use]
    pub const fn has_pending_master(&self) -> bool {
        self.pending_tx.is_some()
    }

    /// Whether a pin-level master transaction is currently shifting bits.
    #[must_use]
    pub const fn active(&self) -> bool {
        self.pin_tx.is_some()
    }

    /// Update the external MISO (`FSPIQ_IN`) input level.
    pub fn set_miso_input(&mut self, high: bool) {
        self.miso_in = high;
    }

    /// Next scheduled transition time of an active pin-level master transfer.
    #[must_use]
    pub fn next_event(&self) -> Option<SimTime> {
        self.pin_tx.as_ref().map(|p| p.next_at)
    }

    /// Drain GPIO-matrix output signal changes emitted since the last call.
    pub fn take_signal_changes(&mut self) -> Vec<SpiSignalChange> {
        std::mem::take(&mut self.sig_changes)
    }

    /// Begin stepping a pending master transaction over real GPIO-matrix pins.
    pub fn start_pin_master(&mut self, start: SimTime) -> bool {
        let Some(tx) = self.pending_tx.take() else {
            return false;
        };
        let mode = self.mode();
        let cpol = matches!(mode, SpiMode::Mode2 | SpiMode::Mode3);
        let cpha = matches!(mode, SpiMode::Mode1 | SpiMode::Mode3);
        let cs_signal = match self.active_cs() {
            Some(0) => Some(crate::gpio::FSPICS0_OUT),
            Some(1) => Some(crate::gpio::FSPICS1_OUT),
            Some(2) => Some(crate::gpio::FSPICS2_OUT),
            _ => None,
        };
        let (high, low) = self.sck_phase_times();
        let (active, idle) = if cpol { (low, high) } else { (high, low) };
        let rx_cap = tx.len();
        self.pin_tx = Some(PinMasterTx {
            tx,
            rx: Vec::with_capacity(rx_cap),
            byte_idx: 0,
            bit_idx: 0,
            rx_byte: 0,
            cpol,
            cpha,
            order: self.tx_bit_order(),
            cs_signal,
            active,
            idle,
            next_at: start,
            phase: PinPhase::AssertCs,
        });
        true
    }

    /// SCK high and low times for a pin-level master transfer, from
    /// `SPI_CLOCK_REG` (TRM register 27.12).
    ///
    /// `SPI_CLK` is `f_apb / (CLKDIV_PRE + 1) / (CLKCNT_N + 1)`, or
    /// `f_apb` when `CLK_EQU_SYSCLK` is set. One period spans
    /// `CLKCNT_N + 1` divider ticks: SCK is high for `CLKCNT_H + 1` of
    /// them and low for the rest (`CLKCNT_L` must equal `CLKCNT_N` in
    /// master mode). Each phase is at least one picosecond, so a
    /// transfer always makes progress.
    fn sck_phase_times(&self) -> (SimTime, SimTime) {
        let clk = self.clock;
        if clk & (1 << 31) != 0 {
            return (SimTime(APB_PS / 2), SimTime(APB_PS - APB_PS / 2));
        }
        let pre = u64::from(clk >> 18 & 0xf) + 1;
        let n = u64::from(clk >> 12 & 0x3f);
        let h = u64::from(clk >> 6 & 0x3f);
        let ticks = n + 1;
        // Keep both phases non-empty even if CLKCNT_H is out of range.
        let high_ticks = (h + 1).min(ticks.saturating_sub(1)).max(1);
        let low_ticks = ticks.saturating_sub(high_ticks).max(1);
        let tick_ps = APB_PS * pre;
        (
            SimTime((tick_ps * high_ticks).max(1)),
            SimTime((tick_ps * low_ticks).max(1)),
        )
    }

    /// Advance an active pin-level master transaction up to `now`.
    pub fn advance(&mut self, now: SimTime) {
        use crate::gpio::{FSPICLK_OUT, FSPID_OUT};
        while let Some(mut st) = self.pin_tx.take() {
            if st.next_at > now {
                self.pin_tx = Some(st);
                break;
            }
            let at = st.next_at;
            match st.phase {
                PinPhase::AssertCs => {
                    self.sig_changes.push(SpiSignalChange {
                        at,
                        signal: FSPICLK_OUT,
                        level: st.cpol,
                    });
                    if let Some(cs) = st.cs_signal {
                        self.sig_changes.push(SpiSignalChange {
                            at,
                            signal: cs,
                            level: false,
                        });
                    }
                    if st.tx.is_empty() {
                        st.phase = PinPhase::DeassertCs;
                        st.next_at = at.saturating_add(st.idle);
                    } else {
                        st.phase = PinPhase::SetupMosi;
                        st.next_at = at.saturating_add(half_of(st.idle));
                    }
                    self.pin_tx = Some(st);
                }
                PinPhase::SetupMosi => {
                    let byte = st.tx[st.byte_idx];
                    let shift = match st.order {
                        SpiBitOrder::MsbFirst => 7 - st.bit_idx,
                        SpiBitOrder::LsbFirst => st.bit_idx,
                    };
                    let mb = (byte >> shift) & 1 != 0;
                    self.sig_changes.push(SpiSignalChange {
                        at,
                        signal: FSPID_OUT,
                        level: mb,
                    });
                    st.phase = PinPhase::LeadEdge;
                    st.next_at = at.saturating_add(rest_after_half(st.idle));
                    self.pin_tx = Some(st);
                }
                PinPhase::LeadEdge => {
                    self.sig_changes.push(SpiSignalChange {
                        at,
                        signal: FSPICLK_OUT,
                        level: !st.cpol,
                    });
                    if !st.cpha {
                        let shift = match st.order {
                            SpiBitOrder::MsbFirst => 7 - st.bit_idx,
                            SpiBitOrder::LsbFirst => st.bit_idx,
                        };
                        if self.miso_in {
                            st.rx_byte |= 1u8 << shift;
                        }
                    }
                    st.phase = PinPhase::TrailEdge;
                    st.next_at = at.saturating_add(st.active);
                    self.pin_tx = Some(st);
                }
                PinPhase::TrailEdge => {
                    self.sig_changes.push(SpiSignalChange {
                        at,
                        signal: FSPICLK_OUT,
                        level: st.cpol,
                    });
                    if st.cpha {
                        let shift = match st.order {
                            SpiBitOrder::MsbFirst => 7 - st.bit_idx,
                            SpiBitOrder::LsbFirst => st.bit_idx,
                        };
                        if self.miso_in {
                            st.rx_byte |= 1u8 << shift;
                        }
                    }
                    st.bit_idx += 1;
                    if st.bit_idx == 8 {
                        st.rx.push(st.rx_byte);
                        st.rx_byte = 0;
                        st.bit_idx = 0;
                        st.byte_idx += 1;
                    }
                    if st.byte_idx >= st.tx.len() {
                        st.phase = PinPhase::DeassertCs;
                        st.next_at = at.saturating_add(st.idle);
                    } else {
                        st.phase = PinPhase::SetupMosi;
                        st.next_at = at.saturating_add(half_of(st.idle));
                    }
                    self.pin_tx = Some(st);
                }
                PinPhase::DeassertCs => {
                    if let Some(cs) = st.cs_signal {
                        self.sig_changes.push(SpiSignalChange {
                            at,
                            signal: cs,
                            level: true,
                        });
                    }
                    self.store_rx_bytes(&st.rx);
                    self.int_raw |= bits::INT_TRANS_DONE;
                    // pin_tx stays None (transaction complete).
                }
            }
        }
    }

    /// Complete a master transaction started by `SPI_CMD.USR` when no
    /// external target is attached to the controller.
    ///
    /// MISO is idle high, so every received byte is `0xFF`. Returns
    /// whether a transaction was pending. Without this, firmware that
    /// polls `TRANS_DONE` never sees the transaction finish.
    pub fn complete_pending_master(&mut self, start: SimTime) -> bool {
        struct IdleMiso;
        impl SpiTarget for IdleMiso {
            fn transfer(&mut self, _mosi: u8) -> u8 {
                0xFF
            }
        }
        self.run_pending_master(&mut IdleMiso, start)
    }

    /// Serve an external master's transfer while in slave mode (`SLAVE_MODE == 1`).
    ///
    /// Returns the MISO bytes shifted out from `W0..W15` (or DMA TX), stores
    /// received MOSI bytes into `W0..W15` (or DMA RX), updates `SLAVE1.SLV_DATA_BITLEN`,
    /// and raises `TRANS_DONE_INT`.
    pub fn slave_transfer(&mut self, mosi: &[u8]) -> Vec<u8> {
        if !self.is_slave() {
            return vec![0xFF; mosi.len()];
        }
        let tx_src: Vec<u8> = if (self.dma_conf & bits::DMA_TX_ENA) != 0 {
            self.dma_tx.clone()
        } else {
            (0..mosi.len())
                .map(|i| {
                    let w = self.data_buf.get(i / 4).copied().unwrap_or(0);
                    ((w >> ((i % 4) * 8)) & 0xFF) as u8
                })
                .collect()
        };
        let miso: Vec<u8> = (0..mosi.len())
            .map(|i| tx_src.get(i).copied().unwrap_or(0xFF))
            .collect();
        self.store_rx_bytes(mosi);
        self.slave1 = ((mosi.len() * 8) as u32) & 0x0003_FFFF;
        self.int_raw |= bits::INT_TRANS_DONE;
        miso
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EchoInc;
    impl SpiTarget for EchoInc {
        fn transfer(&mut self, mosi: u8) -> u8 {
            mosi.wrapping_add(1)
        }
    }

    #[test]
    fn master_modes_cs_and_w0_w15_transfer() {
        let mut spi = Gpspi2::new();
        for (misc, user, want_mode) in [
            (0u32, 0u32, SpiMode::Mode0),
            (0, bits::USER_CK_OUT_EDGE, SpiMode::Mode1),
            (bits::MISC_CK_IDLE_EDGE, 0, SpiMode::Mode2),
            (bits::MISC_CK_IDLE_EDGE, bits::USER_CK_OUT_EDGE, SpiMode::Mode3),
        ] {
            spi.write(reg::MISC, misc).unwrap();
            spi.write(reg::USER, user | bits::USER_DOUTDIN | bits::USER_MOSI | bits::USER_MISO)
                .unwrap();
            assert_eq!(spi.mode(), want_mode);
            assert_eq!(spi.active_cs(), Some(0));
            spi.write(reg::MS_DLEN, 31).unwrap(); // 4 bytes
            spi.write(reg::W0, u32::from_le_bytes([0x10, 0x20, 0x30, 0x40]))
                .unwrap();
            spi.write(reg::DMA_INT_ENA, bits::INT_TRANS_DONE).unwrap();
            spi.write(reg::DMA_INT_CLR, bits::INT_TRANS_DONE).unwrap();
            spi.write(reg::CMD, bits::CMD_USR).unwrap();
            assert!(spi.run_pending_master(&mut EchoInc, SimTime::from_us(1)));
            assert!(spi.irq());
            assert_eq!(spi.read(reg::W0).unwrap().to_le_bytes(), [0x11, 0x21, 0x31, 0x41]);
            assert!(!spi.take_edges().is_empty());
        }
    }

    #[test]
    fn master_dma_and_slave_mode_exchange_buffers() {
        let mut master = Gpspi2::new();
        master
            .write(reg::DMA_CONF, bits::DMA_TX_ENA | bits::DMA_RX_ENA)
            .unwrap();
        master.write(reg::MS_DLEN, 23).unwrap(); // 3 bytes
        master.load_dma_tx(vec![0xAA, 0xBB, 0xCC]);
        master.write(reg::CMD, bits::CMD_USR).unwrap();
        assert!(master.run_pending_master(&mut EchoInc, SimTime::ZERO));
        assert_eq!(master.take_dma_rx(), vec![0xAB, 0xBC, 0xCD]);

        let mut slave = Gpspi2::new();
        slave.write(reg::SLAVE, bits::SLAVE_MODE).unwrap();
        slave
            .write(reg::W0, u32::from_le_bytes([0xDE, 0xAD, 0xBE, 0xEF]))
            .unwrap();
        let miso = slave.slave_transfer(&[0x01, 0x02, 0x03, 0x04]);
        assert_eq!(miso, vec![0xDE, 0xAD, 0xBE, 0xEF]);
        assert_eq!(slave.read(reg::W0).unwrap().to_le_bytes(), [0x01, 0x02, 0x03, 0x04]);
        assert_eq!(slave.read(reg::SLAVE1).unwrap(), 32);
        assert_ne!(slave.read(reg::DMA_INT_RAW).unwrap() & bits::INT_TRANS_DONE, 0);
    }
}
