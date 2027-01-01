//! ESP32-C3 Remote Control (RMT) peripheral (TRM chapter 34, base
//! `0x6001_6000`, IRQ 28).
//!
//! Models the two transmit channels (CH0, CH1) and two receive channels
//! (CH2, CH3), the shared 4 × 48 × 32-bit RMT RAM at `0x6001_6400..0x6001_6700`
//! (two 16-bit `{duration:15, level:1}` symbols per word), multi-block
//! `MEM_SIZE` allocation, ping-pong threshold and wrap modes, RX idle
//! detection and glitch filtering, optional TX carrier modulation, and
//! exact-time picosecond edge scheduling on the GPIO matrix signals
//! `RMT_SIG_OUT0..1` (51, 52) and `RMT_SIG_IN0..1` (51, 52).

use slabvolt_core::SimTime;

/// Number of TX channels (CH0, CH1).
pub const TX_CHANNELS: usize = 2;
/// Number of RX channels (CH2, CH3).
pub const RX_CHANNELS: usize = 2;
/// Total number of RMT channels (CH0..CH3).
pub const CHANNEL_COUNT: usize = TX_CHANNELS + RX_CHANNELS;
/// 32-bit words per channel RAM block.
pub const BLOCK_WORDS: usize = 48;
/// Total 32-bit words in the shared RMT RAM (4 × 48 = 192 words = 768 bytes).
pub const MEM_WORDS: usize = CHANNEL_COUNT * BLOCK_WORDS;

/// Reset value of `RMT_DATE_REG`.
pub const DATE: u32 = 0x0200_6231;

/// Clock source frequencies in Hz.
const APB_CLK_HZ: u64 = 80_000_000;
const XTAL_CLK_HZ: u64 = 40_000_000;
const RC_FAST_CLK_HZ: u64 = 17_500_000;

/// Register offsets from [`crate::map::RMT_BASE`].
pub mod reg {
    /// Channel 0 APB FIFO data port.
    pub const CH0DATA: u32 = 0x0000;
    /// Channel 1 APB FIFO data port.
    pub const CH1DATA: u32 = 0x0004;
    /// Channel 2 APB FIFO data port.
    pub const CH2DATA: u32 = 0x0008;
    /// Channel 3 APB FIFO data port.
    pub const CH3DATA: u32 = 0x000c;
    /// TX channel 0 configuration register 0.
    pub const CH0CONF0: u32 = 0x0010;
    /// TX channel 1 configuration register 0.
    pub const CH1CONF0: u32 = 0x0014;
    /// RX channel 2 configuration register 0.
    pub const CH2CONF0: u32 = 0x0018;
    /// RX channel 2 configuration register 1.
    pub const CH2CONF1: u32 = 0x001c;
    /// RX channel 3 configuration register 0.
    pub const CH3CONF0: u32 = 0x0020;
    /// RX channel 3 configuration register 1.
    pub const CH3CONF1: u32 = 0x0024;
    /// Channel 0 status register.
    pub const CH0STATUS: u32 = 0x0028;
    /// Channel 1 status register.
    pub const CH1STATUS: u32 = 0x002c;
    /// Channel 2 status register.
    pub const CH2STATUS: u32 = 0x0030;
    /// Channel 3 status register.
    pub const CH3STATUS: u32 = 0x0034;
    /// Raw interrupt status.
    pub const INT_RAW: u32 = 0x0038;
    /// Masked interrupt status.
    pub const INT_ST: u32 = 0x003c;
    /// Interrupt enable bits.
    pub const INT_ENA: u32 = 0x0040;
    /// Interrupt clear (write 1 to clear).
    pub const INT_CLR: u32 = 0x0044;
    /// TX channel 0 carrier duty cycle.
    pub const CH0CARRIER_DUTY: u32 = 0x0048;
    /// TX channel 1 carrier duty cycle.
    pub const CH1CARRIER_DUTY: u32 = 0x004c;
    /// RX channel 2 carrier removal threshold.
    pub const CH2_RX_CARRIER_RM: u32 = 0x0050;
    /// RX channel 3 carrier removal threshold.
    pub const CH3_RX_CARRIER_RM: u32 = 0x0054;
    /// TX channel 0 event limit and loop configuration.
    pub const CH0_TX_LIM: u32 = 0x0058;
    /// TX channel 1 event limit and loop configuration.
    pub const CH1_TX_LIM: u32 = 0x005c;
    /// RX channel 2 event limit.
    pub const CH2_RX_LIM: u32 = 0x0060;
    /// RX channel 3 event limit.
    pub const CH3_RX_LIM: u32 = 0x0064;
    /// RMT APB and clock configuration.
    pub const SYS_CONF: u32 = 0x0068;
    /// Simultaneous TX enable register.
    pub const TX_SIM: u32 = 0x006c;
    /// Reference counter reset register.
    pub const REF_CNT_RST: u32 = 0x0070;
    /// Version register.
    pub const DATE: u32 = 0x00cc;
    /// Start of the 4 × 48 × 32-bit shared RMT RAM (`0x6001_6400`).
    pub const MEM_START: u32 = 0x0400;
    /// Exclusive end of the shared RMT RAM (`0x6001_6700`).
    pub const MEM_END: u32 = 0x0700;
}

/// `RMT_CHnCONF0` (TX channels 0, 1) bit definitions.
pub mod tx_conf {
    /// Start transmitting data.
    pub const TX_START: u32 = 1 << 0;
    /// Reset RAM read address for the TX channel.
    pub const MEM_RD_RST: u32 = 1 << 1;
    /// Reset APB RAM write/read address.
    pub const APB_MEM_RST: u32 = 1 << 2;
    /// Continuous (looping) transmission mode.
    pub const TX_CONTI_MODE: u32 = 1 << 3;
    /// Wrap around allocated RAM blocks during transmission.
    pub const MEM_TX_WRAP_EN: u32 = 1 << 4;
    /// Output level while idle (when `IDLE_OUT_EN` is set).
    pub const IDLE_OUT_LV: u32 = 1 << 5;
    /// Enable driving `IDLE_OUT_LV` while idle.
    pub const IDLE_OUT_EN: u32 = 1 << 6;
    /// Stop transmitting immediately.
    pub const TX_STOP: u32 = 1 << 7;
    /// Channel clock divider shift (8 bits; 0 means 256).
    pub const DIV_CNT_SHIFT: u32 = 8;
    /// Number of 48-word RAM blocks allocated to this channel (3 bits).
    pub const MEM_SIZE_SHIFT: u32 = 16;
    /// Apply carrier modulation only during data transmission (not idle).
    pub const CARRIER_EFF_EN: u32 = 1 << 20;
    /// Enable TX carrier modulation.
    pub const CARRIER_EN: u32 = 1 << 21;
    /// Carrier modulation active level (1 = modulate high, 0 = modulate low).
    pub const CARRIER_OUT_LV: u32 = 1 << 22;
    /// Reset TX AFIFO.
    pub const AFIFO_RST: u32 = 1 << 23;
    /// Latch updated configuration into the channel clock domain.
    pub const CONF_UPDATE: u32 = 1 << 24;
    /// Write-only pulse bits that read back as 0.
    pub const PULSE_MASK: u32 = TX_START | MEM_RD_RST | APB_MEM_RST | TX_STOP | AFIFO_RST | CONF_UPDATE;
}

/// `RMT_CHnCONF0` (RX channels 2, 3) bit definitions.
pub mod rx_conf0 {
    /// Channel clock divider shift (8 bits; 0 means 256).
    pub const DIV_CNT_SHIFT: u32 = 0;
    /// Idle threshold shift (15 bits, in channel ticks).
    pub const IDLE_THRES_SHIFT: u32 = 8;
    /// Number of 48-word RAM blocks allocated to this channel (3 bits).
    pub const MEM_SIZE_SHIFT: u32 = 23;
    /// Enable RX carrier demodulation.
    pub const CARRIER_EN: u32 = 1 << 28;
    /// RX carrier active level.
    pub const CARRIER_OUT_LV: u32 = 1 << 29;
}

/// `RMT_CHnCONF1` (RX channels 2, 3) bit definitions.
pub mod rx_conf1 {
    /// Enable RX capture on this channel.
    pub const RX_EN: u32 = 1 << 0;
    /// Reset RAM write address for the RX channel.
    pub const MEM_WR_RST: u32 = 1 << 1;
    /// Reset APB RAM read address.
    pub const APB_MEM_RST: u32 = 1 << 2;
    /// RAM owner: 0 = SW (TX/CPU), 1 = RX hardware.
    pub const MEM_OWNER: u32 = 1 << 3;
    /// Enable RX glitch filter.
    pub const RX_FILTER_EN: u32 = 1 << 4;
    /// RX glitch filter threshold shift (8 bits, in APB/channel ticks).
    pub const RX_FILTER_THRES_SHIFT: u32 = 5;
    /// Wrap around allocated RAM blocks during reception.
    pub const MEM_RX_WRAP_EN: u32 = 1 << 13;
    /// Reset RX AFIFO.
    pub const AFIFO_RST: u32 = 1 << 14;
    /// Latch updated configuration.
    pub const CONF_UPDATE: u32 = 1 << 15;
    /// Write-only pulse bits that read back as 0.
    pub const PULSE_MASK: u32 = MEM_WR_RST | APB_MEM_RST | AFIFO_RST | CONF_UPDATE;
}

/// `RMT_INT_*` bit definitions.
pub mod int_bits {
    /// TX channel `ch` (0 or 1) finished transmitting.
    #[must_use]
    pub const fn tx_end(ch: usize) -> u32 {
        1 << ch
    }
    /// RX channel `rx` (0 = CH2, 1 = CH3) finished receiving (idle timeout).
    #[must_use]
    pub const fn rx_end(rx: usize) -> u32 {
        1 << (2 + rx)
    }
    /// TX channel `ch` (0 or 1) error.
    #[must_use]
    pub const fn tx_err(ch: usize) -> u32 {
        1 << (4 + ch)
    }
    /// RX channel `rx` (0 = CH2, 1 = CH3) error.
    #[must_use]
    pub const fn rx_err(rx: usize) -> u32 {
        1 << (6 + rx)
    }
    /// TX channel `ch` (0 or 1) reached its `TX_LIM` word threshold.
    #[must_use]
    pub const fn tx_thr(ch: usize) -> u32 {
        1 << (8 + ch)
    }
    /// RX channel `rx` (0 = CH2, 1 = CH3) reached its `RX_LIM` word threshold.
    #[must_use]
    pub const fn rx_thr(rx: usize) -> u32 {
        1 << (10 + rx)
    }
    /// TX channel `ch` (0 or 1) completed `TX_LOOP_NUM` loops.
    #[must_use]
    pub const fn tx_loop(ch: usize) -> u32 {
        1 << (12 + ch)
    }
}

/// `RMT_SYS_CONF_REG` bit definitions.
pub mod sys_conf {
    /// 0 = APB FIFO mode, 1 = direct RAM access mode.
    pub const APB_FIFO_MASK: u32 = 1 << 0;
    /// Integer SCLK divider minus one (8 bits, shift 4).
    pub const SCLK_DIV_NUM_SHIFT: u32 = 4;
    /// Fractional SCLK divider numerator (6 bits, shift 12).
    pub const SCLK_DIV_A_SHIFT: u32 = 12;
    /// Fractional SCLK divider denominator (6 bits, shift 18).
    pub const SCLK_DIV_B_SHIFT: u32 = 18;
    /// Clock source select (2 bits, shift 24): 1 = APB (80 MHz), 2 = RC_FAST, 3 = XTAL (40 MHz).
    pub const SCLK_SEL_SHIFT: u32 = 24;
    /// SCLK active enable.
    pub const SCLK_ACTIVE: u32 = 1 << 26;
}

/// `RMT_CHn_TX_LIM_REG` bit definitions.
pub mod tx_lim {
    /// Word threshold mask (9 bits).
    pub const LIM_MASK: u32 = 0x1ff;
    /// Loop count target shift (10 bits).
    pub const LOOP_NUM_SHIFT: u32 = 9;
    /// Enable loop counting.
    pub const LOOP_CNT_EN: u32 = 1 << 19;
    /// Reset loop counter (write-only pulse).
    pub const LOOP_COUNT_RESET: u32 = 1 << 20;
}

/// A GPIO matrix output signal change generated by an RMT TX channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalChange {
    /// Exact simulation time of the edge.
    pub at: SimTime,
    /// GPIO matrix output signal index (`RMT_SIG_OUT0` or `RMT_SIG_OUT1`).
    pub signal: usize,
    /// New logic level.
    pub level: bool,
}

/// Encode a pair of RMT half-symbols into one 32-bit RMT RAM word.
#[must_use]
pub const fn pack_word(duration0: u16, level0: bool, duration1: u16, level1: bool) -> u32 {
    let lo = ((duration0 & 0x7fff) as u32) | ((level0 as u32) << 15);
    let hi = ((duration1 & 0x7fff) as u32) | ((level1 as u32) << 15);
    lo | (hi << 16)
}

/// Decode a 32-bit RMT RAM word into `((duration0, level0), (duration1, level1))`.
#[must_use]
pub const fn unpack_word(word: u32) -> ((u16, bool), (u16, bool)) {
    let d0 = (word & 0x7fff) as u16;
    let l0 = ((word >> 15) & 1) != 0;
    let d1 = ((word >> 16) & 0x7fff) as u16;
    let l1 = ((word >> 31) & 1) != 0;
    ((d0, l0), (d1, l1))
}

#[derive(Debug, Clone)]
struct TxChannel {
    conf0: u32,
    carrier_duty: u32,
    tx_lim: u32,
    /// Current word offset relative to the channel's base block.
    mem_raddr: usize,
    /// Current half-symbol within the word (0 = low 16 bits, 1 = high 16 bits).
    half_idx: u8,
    /// Words sent since the last `TX_THR_EVENT`.
    sent_words: usize,
    /// Completed loops when `TX_CONTI_MODE` + `TX_LOOP_CNT_EN` are active.
    loop_count: u32,
    /// APB FIFO write pointer (relative to channel base block).
    apb_waddr: usize,
    /// APB FIFO read pointer (relative to channel base block).
    apb_raddr: usize,
    active: bool,
    /// Time when the current half-symbol ends.
    symbol_end: SimTime,
    /// Next event time (equals `symbol_end` unless carrier modulation toggles sooner).
    next_event: Option<SimTime>,
    /// Carrier modulation state while active on a modulated half-symbol.
    carrier_phase_high: bool,
    carrier_active: bool,
    /// Current driven output level.
    out_level: bool,
}

impl TxChannel {
    fn new() -> Self {
        Self {
            // TRM reset: CARRIER_OUT_LV=1, CARRIER_EN=1, CARRIER_EFF_EN=1, MEM_SIZE=1, DIV_CNT=2.
            conf0: tx_conf::CARRIER_OUT_LV
                | tx_conf::CARRIER_EN
                | tx_conf::CARRIER_EFF_EN
                | (1 << tx_conf::MEM_SIZE_SHIFT)
                | (2 << tx_conf::DIV_CNT_SHIFT),
            carrier_duty: (0x40 << 16) | 0x40,
            tx_lim: 0x80,
            mem_raddr: 0,
            half_idx: 0,
            sent_words: 0,
            loop_count: 0,
            apb_waddr: 0,
            apb_raddr: 0,
            active: false,
            symbol_end: SimTime::ZERO,
            next_event: None,
            carrier_phase_high: false,
            carrier_active: false,
            out_level: false,
        }
    }

    fn div_cnt(&self) -> u64 {
        let v = (self.conf0 >> tx_conf::DIV_CNT_SHIFT) & 0xff;
        if v == 0 { 256 } else { u64::from(v) }
    }

    fn mem_blocks(&self, ch: usize) -> usize {
        let blocks = ((self.conf0 >> tx_conf::MEM_SIZE_SHIFT) & 0x7) as usize;
        blocks.clamp(1, CHANNEL_COUNT - ch)
    }

    fn mem_span(&self, ch: usize) -> usize {
        self.mem_blocks(ch) * BLOCK_WORDS
    }

    fn idle_level(&self) -> bool {
        if (self.conf0 & tx_conf::IDLE_OUT_EN) != 0 {
            (self.conf0 & tx_conf::IDLE_OUT_LV) != 0
        } else {
            false
        }
    }

    fn status(&self, ch: usize) -> u32 {
        let base = ch * BLOCK_WORDS;
        let raddr = ((base + self.mem_raddr) as u32) & 0x1ff;
        let state = if self.active { 1u32 } else { 0u32 };
        let waddr = ((base + self.apb_waddr) as u32) & 0x1ff;
        let apb_raddr = ((base + self.apb_raddr) as u32) & 0xff;
        raddr | (state << 9) | (waddr << 12) | (apb_raddr << 24)
    }
}

#[derive(Debug, Clone)]
struct RxChannel {
    conf0: u32,
    conf1: u32,
    carrier_rm: u32,
    rx_lim: u32,
    /// Current word offset relative to the channel's base block.
    mem_waddr: usize,
    /// Current half-symbol slot within the word (0 = low, 1 = high).
    half_idx: u8,
    /// Words written since the last `RX_THR_EVENT`.
    recv_words: usize,
    /// APB FIFO read pointer.
    apb_raddr: usize,
    /// Last sampled input level (set once `RX_EN` is armed or on edge).
    last_level: Option<bool>,
    /// Whether an active RX frame has started (first edge observed).
    receiving: bool,
    /// Start time of the current level pulse.
    pulse_start: SimTime,
    /// Scheduled idle-timeout deadline while `receiving`.
    idle_deadline: Option<SimTime>,
    mem_full: bool,
    mem_owner_err: bool,
}

impl RxChannel {
    fn new() -> Self {
        Self {
            // TRM reset: CARRIER_OUT_LV=1, CARRIER_EN=1, MEM_SIZE=1, IDLE_THRES=0x7fff, DIV_CNT=2.
            conf0: rx_conf0::CARRIER_OUT_LV
                | rx_conf0::CARRIER_EN
                | (1 << rx_conf0::MEM_SIZE_SHIFT)
                | (0x7fff << rx_conf0::IDLE_THRES_SHIFT)
                | 2,
            // TRM reset: RX_FILTER_THRES=0xf, MEM_OWNER=1.
            conf1: (0xf << rx_conf1::RX_FILTER_THRES_SHIFT) | rx_conf1::MEM_OWNER,
            carrier_rm: 0,
            rx_lim: 0x80,
            mem_waddr: 0,
            half_idx: 0,
            recv_words: 0,
            apb_raddr: 0,
            last_level: None,
            receiving: false,
            pulse_start: SimTime::ZERO,
            idle_deadline: None,
            mem_full: false,
            mem_owner_err: false,
        }
    }

    fn div_cnt(&self) -> u64 {
        let v = (self.conf0 >> rx_conf0::DIV_CNT_SHIFT) & 0xff;
        if v == 0 { 256 } else { u64::from(v) }
    }

    fn idle_thres(&self) -> u64 {
        u64::from((self.conf0 >> rx_conf0::IDLE_THRES_SHIFT) & 0x7fff)
    }

    fn mem_blocks(&self, rx: usize) -> usize {
        let ch = TX_CHANNELS + rx;
        let blocks = ((self.conf0 >> rx_conf0::MEM_SIZE_SHIFT) & 0x7) as usize;
        blocks.clamp(1, CHANNEL_COUNT - ch)
    }

    fn mem_span(&self, rx: usize) -> usize {
        self.mem_blocks(rx) * BLOCK_WORDS
    }

    fn enabled(&self) -> bool {
        (self.conf1 & rx_conf1::RX_EN) != 0
    }

    fn rx_owns_mem(&self) -> bool {
        (self.conf1 & rx_conf1::MEM_OWNER) != 0
    }

    fn filter_thres(&self) -> Option<u64> {
        if (self.conf1 & rx_conf1::RX_FILTER_EN) != 0 {
            Some(u64::from((self.conf1 >> rx_conf1::RX_FILTER_THRES_SHIFT) & 0xff))
        } else {
            None
        }
    }

    fn status(&self, rx: usize) -> u32 {
        let base = (TX_CHANNELS + rx) * BLOCK_WORDS;
        let waddr = ((base + self.mem_waddr) as u32) & 0x1ff;
        let apb_raddr = ((base + self.apb_raddr) as u32) & 0x1ff;
        let state = if self.receiving { 1u32 } else { 0u32 };
        waddr
            | (apb_raddr << 12)
            | (state << 22)
            | (u32::from(self.mem_owner_err) << 25)
            | (u32::from(self.mem_full) << 26)
    }
}

/// ESP32-C3 RMT peripheral state.
#[derive(Debug, Clone)]
pub struct Rmt {
    tx: [TxChannel; TX_CHANNELS],
    rx: [RxChannel; RX_CHANNELS],
    mem: [u32; MEM_WORDS],
    int_raw: u32,
    int_ena: u32,
    sys_conf: u32,
    tx_sim: u32,
    date: u32,
    changes: Vec<SignalChange>,
}

impl Default for Rmt {
    fn default() -> Self {
        Self::new()
    }
}

impl Rmt {
    /// Power-on reset state per ESP32-C3 TRM chapter 34.
    #[must_use]
    pub fn new() -> Self {
        Self {
            tx: [TxChannel::new(), TxChannel::new()],
            rx: [RxChannel::new(), RxChannel::new()],
            mem: [0; MEM_WORDS],
            int_raw: 0,
            int_ena: 0,
            // TRM reset: SCLK_ACTIVE=1, SCLK_SEL=1 (APB), SCLK_DIV_NUM=1.
            sys_conf: sys_conf::SCLK_ACTIVE | (1 << sys_conf::SCLK_SEL_SHIFT) | (1 << sys_conf::SCLK_DIV_NUM_SHIFT),
            tx_sim: 0,
            date: DATE,
            changes: Vec::new(),
        }
    }

    /// Reset all registers and state (e.g. `SYSTEM_RMT_RST`).
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Whether `off` is a modelled RMT register or shared RAM word.
    #[must_use]
    pub fn is_reg(off: u32) -> bool {
        ((reg::MEM_START..reg::MEM_END).contains(&off) && (off & 3) == 0)
            || matches!(
                off,
                reg::CH0DATA
                    | reg::CH1DATA
                    | reg::CH2DATA
                    | reg::CH3DATA
                    | reg::CH0CONF0
                    | reg::CH1CONF0
                    | reg::CH2CONF0
                    | reg::CH2CONF1
                    | reg::CH3CONF0
                    | reg::CH3CONF1
                    | reg::CH0STATUS
                    | reg::CH1STATUS
                    | reg::CH2STATUS
                    | reg::CH3STATUS
                    | reg::INT_RAW
                    | reg::INT_ST
                    | reg::INT_ENA
                    | reg::INT_CLR
                    | reg::CH0CARRIER_DUTY
                    | reg::CH1CARRIER_DUTY
                    | reg::CH2_RX_CARRIER_RM
                    | reg::CH3_RX_CARRIER_RM
                    | reg::CH0_TX_LIM
                    | reg::CH1_TX_LIM
                    | reg::CH2_RX_LIM
                    | reg::CH3_RX_LIM
                    | reg::SYS_CONF
                    | reg::TX_SIM
                    | reg::REF_CNT_RST
                    | reg::DATE
            )
    }

    /// Whether any RMT interrupt is pending and enabled.
    #[must_use]
    pub fn irq(&self) -> bool {
        (self.int_raw & self.int_ena) != 0
    }

    /// Whether any RX channel is currently armed and listening.
    #[must_use]
    pub fn rx_active(&self) -> bool {
        self.rx.iter().any(RxChannel::enabled)
    }

    /// Current driven output level of TX channel `ch` (0 or 1).
    #[must_use]
    pub fn tx_output(&self, ch: usize) -> bool {
        self.tx.get(ch).is_some_and(|c| c.out_level)
    }

    /// Direct read-only view of the 192-word shared RMT RAM.
    #[must_use]
    pub fn ram(&self) -> &[u32; MEM_WORDS] {
        &self.mem
    }

    /// Take all pending GPIO matrix output changes, in chronological order.
    pub fn take_changes(&mut self) -> Vec<SignalChange> {
        std::mem::take(&mut self.changes)
    }

    /// Earliest simulation time at which an active TX edge or RX idle timeout is due.
    #[must_use]
    pub fn next_event(&self) -> Option<SimTime> {
        let tx_min = self.tx.iter().filter_map(|c| c.next_event).min();
        let rx_min = self.rx.iter().filter_map(|c| c.idle_deadline).min();
        match (tx_min, rx_min) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Period of one SCLK tick in picoseconds.
    fn sclk_period_ps(&self) -> u64 {
        let src_hz = match (self.sys_conf >> sys_conf::SCLK_SEL_SHIFT) & 0x3 {
            2 => RC_FAST_CLK_HZ,
            3 => XTAL_CLK_HZ,
            _ => APB_CLK_HZ,
        };
        let div_num = u128::from((self.sys_conf >> sys_conf::SCLK_DIV_NUM_SHIFT) & 0xff) + 1;
        let div_a = u128::from((self.sys_conf >> sys_conf::SCLK_DIV_A_SHIFT) & 0x3f);
        let div_b = u128::from((self.sys_conf >> sys_conf::SCLK_DIV_B_SHIFT) & 0x3f);
        // f_sclk = src_hz / (div_num + div_a / div_b) -> period_ps = 1e12 * (div_num * div_b + div_a) / (src_hz * div_b)
        let ps = if div_b > 0 {
            (1_000_000_000_000u128 * (div_num * div_b + div_a)) / (u128::from(src_hz) * div_b)
        } else {
            (1_000_000_000_000u128 * div_num) / u128::from(src_hz)
        };
        (ps as u64).max(1)
    }

    /// Period of one channel tick in picoseconds.
    fn channel_tick_ps(&self, div_cnt: u64) -> u64 {
        self.sclk_period_ps().saturating_mul(div_cnt).max(1)
    }

    fn tx_signal(ch: usize) -> usize {
        if ch == 0 {
            crate::gpio::RMT_SIG_OUT0
        } else {
            crate::gpio::RMT_SIG_OUT1
        }
    }

    fn emit_tx(&mut self, ch: usize, at: SimTime, level: bool) {
        if self.tx[ch].out_level != level {
            self.tx[ch].out_level = level;
            self.changes.push(SignalChange {
                at,
                signal: Self::tx_signal(ch),
                level,
            });
        }
    }

    /// Side-effect-free register read (for debugger / RMW).
    #[must_use]
    pub fn peek(&self, off: u32) -> Option<u32> {
        if (reg::MEM_START..reg::MEM_END).contains(&off) && (off & 3) == 0 {
            let idx = ((off - reg::MEM_START) / 4) as usize;
            return Some(self.mem[idx]);
        }
        Some(match off {
            reg::CH0DATA => self.mem[self.tx[0].apb_raddr % self.tx[0].mem_span(0)],
            reg::CH1DATA => self.mem[(BLOCK_WORDS + (self.tx[1].apb_raddr % self.tx[1].mem_span(1))) % MEM_WORDS],
            reg::CH2DATA => self.mem[2 * BLOCK_WORDS + (self.rx[0].apb_raddr % self.rx[0].mem_span(0))],
            reg::CH3DATA => self.mem[3 * BLOCK_WORDS + (self.rx[1].apb_raddr % self.rx[1].mem_span(1))],
            reg::CH0CONF0 => self.tx[0].conf0 & !tx_conf::PULSE_MASK,
            reg::CH1CONF0 => self.tx[1].conf0 & !tx_conf::PULSE_MASK,
            reg::CH2CONF0 => self.rx[0].conf0,
            reg::CH2CONF1 => self.rx[0].conf1 & !rx_conf1::PULSE_MASK,
            reg::CH3CONF0 => self.rx[1].conf0,
            reg::CH3CONF1 => self.rx[1].conf1 & !rx_conf1::PULSE_MASK,
            reg::CH0STATUS => self.tx[0].status(0),
            reg::CH1STATUS => self.tx[1].status(1),
            reg::CH2STATUS => self.rx[0].status(0),
            reg::CH3STATUS => self.rx[1].status(1),
            reg::INT_RAW => self.int_raw,
            reg::INT_ST => self.int_raw & self.int_ena,
            reg::INT_ENA => self.int_ena,
            reg::INT_CLR => 0,
            reg::CH0CARRIER_DUTY => self.tx[0].carrier_duty,
            reg::CH1CARRIER_DUTY => self.tx[1].carrier_duty,
            reg::CH2_RX_CARRIER_RM => self.rx[0].carrier_rm,
            reg::CH3_RX_CARRIER_RM => self.rx[1].carrier_rm,
            reg::CH0_TX_LIM => self.tx[0].tx_lim & !tx_lim::LOOP_COUNT_RESET,
            reg::CH1_TX_LIM => self.tx[1].tx_lim & !tx_lim::LOOP_COUNT_RESET,
            reg::CH2_RX_LIM => self.rx[0].rx_lim,
            reg::CH3_RX_LIM => self.rx[1].rx_lim,
            reg::SYS_CONF => self.sys_conf,
            reg::TX_SIM => self.tx_sim,
            reg::REF_CNT_RST => 0,
            reg::DATE => self.date,
            _ => return None,
        })
    }

    /// Read a register or RMT RAM word.
    pub fn read(&mut self, off: u32) -> Option<u32> {
        match off {
            reg::CH0DATA | reg::CH1DATA => {
                let ch = usize::from(off == reg::CH1DATA);
                let span = self.tx[ch].mem_span(ch);
                let base = ch * BLOCK_WORDS;
                let idx = (base + self.tx[ch].apb_raddr) % MEM_WORDS;
                self.tx[ch].apb_raddr = (self.tx[ch].apb_raddr + 1) % span;
                Some(self.mem[idx])
            }
            reg::CH2DATA | reg::CH3DATA => {
                let rx = usize::from(off == reg::CH3DATA);
                let span = self.rx[rx].mem_span(rx);
                let base = (TX_CHANNELS + rx) * BLOCK_WORDS;
                let idx = (base + self.rx[rx].apb_raddr) % MEM_WORDS;
                self.rx[rx].apb_raddr = (self.rx[rx].apb_raddr + 1) % span;
                Some(self.mem[idx])
            }
            _ => self.peek(off),
        }
    }

    /// Write a register or RMT RAM word at simulation time `now`.
    pub fn write(&mut self, off: u32, v: u32, now: SimTime) -> Option<()> {
        if (reg::MEM_START..reg::MEM_END).contains(&off) && (off & 3) == 0 {
            let idx = ((off - reg::MEM_START) / 4) as usize;
            self.mem[idx] = v;
            return Some(());
        }
        match off {
            reg::CH0DATA | reg::CH1DATA => {
                let ch = usize::from(off == reg::CH1DATA);
                let span = self.tx[ch].mem_span(ch);
                let base = ch * BLOCK_WORDS;
                let idx = (base + self.tx[ch].apb_waddr) % MEM_WORDS;
                self.mem[idx] = v;
                self.tx[ch].apb_waddr = (self.tx[ch].apb_waddr + 1) % span;
            }
            reg::CH2DATA | reg::CH3DATA => {
                // RX FIFO data port is read-only; accept write silently.
            }
            reg::CH0CONF0 | reg::CH1CONF0 => {
                let ch = usize::from(off == reg::CH1CONF0);
                self.write_tx_conf0(ch, v, now);
            }
            reg::CH2CONF0 | reg::CH3CONF0 => {
                let rx = usize::from(off == reg::CH3CONF0);
                self.rx[rx].conf0 = v;
            }
            reg::CH2CONF1 | reg::CH3CONF1 => {
                let rx = usize::from(off == reg::CH3CONF1);
                self.write_rx_conf1(rx, v);
            }
            reg::INT_ENA => self.int_ena = v & 0x3fff,
            reg::INT_CLR => self.int_raw &= !v,
            reg::CH0CARRIER_DUTY => self.tx[0].carrier_duty = v,
            reg::CH1CARRIER_DUTY => self.tx[1].carrier_duty = v,
            reg::CH2_RX_CARRIER_RM => self.rx[0].carrier_rm = v,
            reg::CH3_RX_CARRIER_RM => self.rx[1].carrier_rm = v,
            reg::CH0_TX_LIM | reg::CH1_TX_LIM => {
                let ch = usize::from(off == reg::CH1_TX_LIM);
                if (v & tx_lim::LOOP_COUNT_RESET) != 0 {
                    self.tx[ch].loop_count = 0;
                }
                self.tx[ch].tx_lim = v & !tx_lim::LOOP_COUNT_RESET;
            }
            reg::CH2_RX_LIM => self.rx[0].rx_lim = v & 0x1ff,
            reg::CH3_RX_LIM => self.rx[1].rx_lim = v & 0x1ff,
            reg::SYS_CONF => self.sys_conf = v,
            reg::TX_SIM => {
                self.tx_sim = v & 0x7;
                if (v & (1 << 2)) != 0 {
                    for ch in 0..TX_CHANNELS {
                        if (v & (1 << ch)) != 0 && !self.tx[ch].active {
                            self.start_tx(ch, now);
                        }
                    }
                }
            }
            reg::REF_CNT_RST => {}
            reg::DATE => self.date = v & 0x0fff_ffff,
            reg::CH0STATUS | reg::CH1STATUS | reg::CH2STATUS | reg::CH3STATUS | reg::INT_RAW | reg::INT_ST => {}
            _ => return None,
        }
        Some(())
    }

    fn write_tx_conf0(&mut self, ch: usize, v: u32, now: SimTime) {
        self.tx[ch].conf0 = v & !tx_conf::PULSE_MASK;
        if (v & tx_conf::MEM_RD_RST) != 0 {
            self.tx[ch].mem_raddr = 0;
            self.tx[ch].half_idx = 0;
            self.tx[ch].sent_words = 0;
        }
        if (v & tx_conf::APB_MEM_RST) != 0 {
            self.tx[ch].apb_waddr = 0;
            self.tx[ch].apb_raddr = 0;
        }
        if (v & tx_conf::TX_STOP) != 0 {
            self.tx[ch].active = false;
            self.tx[ch].next_event = None;
            self.tx[ch].carrier_active = false;
            let idle = self.tx[ch].idle_level();
            self.emit_tx(ch, now, idle);
        }
        if (v & tx_conf::TX_START) != 0 {
            self.start_tx(ch, now);
        } else if !self.tx[ch].active {
            let idle = self.tx[ch].idle_level();
            self.emit_tx(ch, now, idle);
        }
    }

    fn write_rx_conf1(&mut self, rx: usize, v: u32) {
        let was_en = self.rx[rx].enabled();
        self.rx[rx].conf1 = v & !rx_conf1::PULSE_MASK;
        if (v & rx_conf1::MEM_WR_RST) != 0 {
            self.rx[rx].mem_waddr = 0;
            self.rx[rx].half_idx = 0;
            self.rx[rx].recv_words = 0;
            self.rx[rx].mem_full = false;
            self.rx[rx].mem_owner_err = false;
        }
        if (v & rx_conf1::APB_MEM_RST) != 0 {
            self.rx[rx].apb_raddr = 0;
        }
        let now_en = self.rx[rx].enabled();
        if !now_en {
            self.rx[rx].receiving = false;
            self.rx[rx].idle_deadline = None;
            self.rx[rx].last_level = None;
        } else if !was_en {
            self.rx[rx].receiving = false;
            self.rx[rx].idle_deadline = None;
        }
    }

    fn start_tx(&mut self, ch: usize, now: SimTime) {
        self.tx[ch].active = true;
        self.tx[ch].half_idx = 0;
        self.tx[ch].sent_words = 0;
        self.tx[ch].carrier_active = false;
        self.step_tx_symbol(ch, now);
    }

    /// Fetch and schedule the next TX half-symbol at `at`.
    fn step_tx_symbol(&mut self, ch: usize, at: SimTime) {
        let span = self.tx[ch].mem_span(ch);
        if self.tx[ch].mem_raddr >= span {
            self.finish_tx(ch, at, true);
            return;
        }
        let base = ch * BLOCK_WORDS;
        let word_idx = (base + self.tx[ch].mem_raddr) % MEM_WORDS;
        let word = self.mem[word_idx];
        let ((d0, l0), (d1, l1)) = unpack_word(word);
        let (dur, level) = if self.tx[ch].half_idx == 0 { (d0, l0) } else { (d1, l1) };

        if dur == 0 {
            // End of symbol stream.
            if (self.tx[ch].conf0 & tx_conf::TX_CONTI_MODE) != 0 {
                let loop_en = (self.tx[ch].tx_lim & tx_lim::LOOP_CNT_EN) != 0;
                let loop_target = (self.tx[ch].tx_lim >> tx_lim::LOOP_NUM_SHIFT) & 0x3ff;
                if loop_en {
                    self.tx[ch].loop_count = self.tx[ch].loop_count.saturating_add(1);
                    if loop_target > 0 && self.tx[ch].loop_count >= loop_target {
                        self.int_raw |= int_bits::tx_loop(ch);
                        self.finish_tx(ch, at, false);
                        return;
                    }
                }
                // Guard against an empty (all-zero) buffer looping forever at the same timestamp.
                if self.tx[ch].mem_raddr == 0 && self.tx[ch].half_idx == 0 {
                    self.finish_tx(ch, at, true);
                    return;
                }
                self.tx[ch].mem_raddr = 0;
                self.tx[ch].half_idx = 0;
                self.tx[ch].sent_words = 0;
                self.step_tx_symbol(ch, at);
                return;
            }
            self.finish_tx(ch, at, true);
            return;
        }

        let tick_ps = self.channel_tick_ps(self.tx[ch].div_cnt());
        let end_at = SimTime(at.0.saturating_add(u64::from(dur).saturating_mul(tick_ps)));
        self.tx[ch].symbol_end = end_at;

        // Advance read pointer for the following half-symbol.
        if self.tx[ch].half_idx == 0 {
            self.tx[ch].half_idx = 1;
        } else {
            self.tx[ch].half_idx = 0;
            self.tx[ch].mem_raddr += 1;
            self.tx[ch].sent_words += 1;
            let lim = (self.tx[ch].tx_lim & tx_lim::LIM_MASK) as usize;
            if lim > 0 && self.tx[ch].sent_words >= lim {
                self.tx[ch].sent_words = 0;
                self.int_raw |= int_bits::tx_thr(ch);
            }
            if self.tx[ch].mem_raddr >= span {
                if (self.tx[ch].conf0 & tx_conf::MEM_TX_WRAP_EN) != 0 {
                    self.tx[ch].mem_raddr = 0;
                } else {
                    // Mark sentinel so after this symbol ends, TX finishes cleanly.
                    self.tx[ch].mem_raddr = span;
                }
            }
        }

        // Optional TX carrier modulation.
        let carrier_en = (self.tx[ch].conf0 & tx_conf::CARRIER_EN) != 0;
        let carrier_lv = (self.tx[ch].conf0 & tx_conf::CARRIER_OUT_LV) != 0;
        if carrier_en && level == carrier_lv {
            let sclk = self.sclk_period_ps();
            let high_ticks = u64::from((self.tx[ch].carrier_duty >> 16) & 0xffff).max(1);
            let toggle_at = SimTime(at.0.saturating_add(high_ticks.saturating_mul(sclk)));
            self.tx[ch].carrier_active = true;
            self.tx[ch].carrier_phase_high = true;
            self.emit_tx(ch, at, true);
            self.tx[ch].next_event = Some(toggle_at.min(end_at));
        } else {
            self.tx[ch].carrier_active = false;
            self.emit_tx(ch, at, level);
            self.tx[ch].next_event = Some(end_at);
        }
    }

    fn finish_tx(&mut self, ch: usize, at: SimTime, raise_end: bool) {
        self.tx[ch].active = false;
        self.tx[ch].next_event = None;
        self.tx[ch].carrier_active = false;
        let idle = self.tx[ch].idle_level();
        self.emit_tx(ch, at, idle);
        if raise_end {
            self.int_raw |= int_bits::tx_end(ch);
        }
    }

    /// Feed a logic level sample on RX channel `rx` (0 = CH2, 1 = CH3) at `at`.
    pub fn set_rx_input(&mut self, rx: usize, level: bool, at: SimTime) {
        if rx >= RX_CHANNELS || !self.rx[rx].enabled() {
            return;
        }
        // Check if an idle timeout already elapsed before this edge.
        if let Some(dl) = self.rx[rx].idle_deadline
            && at >= dl
        {
            self.finish_rx_idle(rx, dl);
        }

        let Some(prev) = self.rx[rx].last_level else {
            self.rx[rx].last_level = Some(level);
            return;
        };
        if prev == level {
            return;
        }

        if !self.rx[rx].rx_owns_mem() {
            self.rx[rx].mem_owner_err = true;
            self.int_raw |= int_bits::rx_err(rx);
            self.rx[rx].last_level = Some(level);
            return;
        }

        let tick_ps = self.channel_tick_ps(self.rx[rx].div_cnt());
        if !self.rx[rx].receiving {
            // First edge starts a new RX frame.
            self.rx[rx].receiving = true;
            self.rx[rx].last_level = Some(level);
            self.rx[rx].pulse_start = at;
            let idle_ps = self.rx[rx].idle_thres().saturating_mul(tick_ps);
            self.rx[rx].idle_deadline = Some(SimTime(at.0.saturating_add(idle_ps)));
            return;
        }

        let elapsed_ps = at.0.saturating_sub(self.rx[rx].pulse_start.0);
        let ticks = elapsed_ps / tick_ps;
        if let Some(filter) = self.rx[rx].filter_thres()
            && ticks < filter
        {
            // Ignore short glitch pulse.
            return;
        }

        let dur = ticks.clamp(1, 0x7fff) as u16;
        self.push_rx_symbol(rx, dur, prev);

        self.rx[rx].last_level = Some(level);
        self.rx[rx].pulse_start = at;
        let idle_ps = self.rx[rx].idle_thres().saturating_mul(tick_ps);
        self.rx[rx].idle_deadline = Some(SimTime(at.0.saturating_add(idle_ps)));
    }

    fn push_rx_symbol(&mut self, rx: usize, dur: u16, level: bool) {
        if self.rx[rx].mem_full {
            return;
        }
        let span = self.rx[rx].mem_span(rx);
        let base = (TX_CHANNELS + rx) * BLOCK_WORDS;
        let word_idx = (base + self.rx[rx].mem_waddr) % MEM_WORDS;
        let half = u32::from(dur & 0x7fff) | (u32::from(level) << 15);

        if self.rx[rx].half_idx == 0 {
            self.mem[word_idx] = half;
            self.rx[rx].half_idx = 1;
        } else {
            self.mem[word_idx] = (self.mem[word_idx] & 0xffff) | (half << 16);
            self.rx[rx].half_idx = 0;
            self.rx[rx].mem_waddr += 1;
            self.rx[rx].recv_words += 1;
            let lim = (self.rx[rx].rx_lim & 0x1ff) as usize;
            if lim > 0 && self.rx[rx].recv_words >= lim {
                self.rx[rx].recv_words = 0;
                self.int_raw |= int_bits::rx_thr(rx);
            }
            if self.rx[rx].mem_waddr >= span {
                if (self.rx[rx].conf1 & rx_conf1::MEM_RX_WRAP_EN) != 0 {
                    self.rx[rx].mem_waddr = 0;
                } else {
                    self.rx[rx].mem_full = true;
                    self.int_raw |= int_bits::rx_err(rx);
                }
            }
        }
    }

    fn finish_rx_idle(&mut self, rx: usize, _at: SimTime) {
        if !self.rx[rx].receiving {
            self.rx[rx].idle_deadline = None;
            return;
        }
        let level = self.rx[rx].last_level.unwrap_or(false);
        // Write terminating zero-duration half-symbol.
        if !self.rx[rx].mem_full && self.rx[rx].rx_owns_mem() {
            let base = (TX_CHANNELS + rx) * BLOCK_WORDS;
            let span = self.rx[rx].mem_span(rx);
            if self.rx[rx].mem_waddr < span {
                let word_idx = (base + self.rx[rx].mem_waddr) % MEM_WORDS;
                let term = u32::from(level) << 15;
                if self.rx[rx].half_idx == 0 {
                    self.mem[word_idx] = term;
                } else {
                    self.mem[word_idx] = (self.mem[word_idx] & 0xffff) | (term << 16);
                    self.rx[rx].half_idx = 0;
                    self.rx[rx].mem_waddr += 1;
                    if self.rx[rx].mem_waddr >= span && (self.rx[rx].conf1 & rx_conf1::MEM_RX_WRAP_EN) != 0 {
                        self.rx[rx].mem_waddr = 0;
                    }
                }
            }
        }
        self.rx[rx].receiving = false;
        self.rx[rx].idle_deadline = None;
        self.int_raw |= int_bits::rx_end(rx);
    }

    /// Advance TX channels and RX idle timers up to `now`.
    pub fn advance(&mut self, now: SimTime) {
        for ch in 0..TX_CHANNELS {
            while let Some(ev) = self.tx[ch].next_event {
                if ev > now {
                    break;
                }
                if ev < self.tx[ch].symbol_end && self.tx[ch].carrier_active {
                    let sclk = self.sclk_period_ps();
                    self.tx[ch].carrier_phase_high = !self.tx[ch].carrier_phase_high;
                    let ticks = if self.tx[ch].carrier_phase_high {
                        u64::from((self.tx[ch].carrier_duty >> 16) & 0xffff).max(1)
                    } else {
                        u64::from(self.tx[ch].carrier_duty & 0xffff).max(1)
                    };
                    self.emit_tx(ch, ev, self.tx[ch].carrier_phase_high);
                    let next_toggle = SimTime(ev.0.saturating_add(ticks.saturating_mul(sclk)));
                    self.tx[ch].next_event = Some(next_toggle.min(self.tx[ch].symbol_end));
                } else {
                    let span = self.tx[ch].mem_span(ch);
                    if self.tx[ch].mem_raddr >= span {
                        self.finish_tx(ch, ev, true);
                    } else {
                        self.step_tx_symbol(ch, ev);
                    }
                }
            }
        }

        for rx in 0..RX_CHANNELS {
            if let Some(dl) = self.rx[rx].idle_deadline
                && dl <= now
            {
                self.finish_rx_idle(rx, dl);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_sources_and_apb_fifo_port() {
        let mut rmt = Rmt::new();
        assert_eq!(rmt.peek(reg::DATE), Some(DATE));
        // XTAL 40 MHz, SCLK_DIV_NUM=0 (div 1), DIV_CNT=4 -> 10 MHz -> 100 ns/tick.
        rmt.write(
            reg::SYS_CONF,
            sys_conf::SCLK_ACTIVE | (3 << sys_conf::SCLK_SEL_SHIFT),
            SimTime::ZERO,
        )
        .unwrap();
        assert_eq!(rmt.channel_tick_ps(4), 100_000);

        // APB FIFO write/read wraps cleanly inside the channel block.
        let w = pack_word(10, true, 20, false);
        rmt.write(reg::CH0DATA, w, SimTime::ZERO).unwrap();
        assert_eq!(rmt.read(reg::CH0DATA), Some(w));
    }

    #[test]
    fn tx_carrier_modulation_and_loop_counter() {
        let mut rmt = Rmt::new();
        // 80 MHz SCLK (12.5 ns), DIV_CNT=80 -> 1 us channel tick.
        rmt.write(
            reg::SYS_CONF,
            sys_conf::SCLK_ACTIVE | (1 << sys_conf::SCLK_SEL_SHIFT) | sys_conf::APB_FIFO_MASK,
            SimTime::ZERO,
        )
        .unwrap();
        // Carrier: 40 SCLK ticks high (500 ns), 40 ticks low (500 ns) -> 1 MHz carrier.
        rmt.write(reg::CH0CARRIER_DUTY, (40 << 16) | 40, SimTime::ZERO).unwrap();
        // 3 us high (modulated -> 3 full carrier cycles), 2 us low (unmodulated), terminator.
        rmt.write(reg::MEM_START, pack_word(3, true, 2, false), SimTime::ZERO)
            .unwrap();
        rmt.write(reg::MEM_START + 4, 0, SimTime::ZERO).unwrap();
        rmt.write(
            reg::CH0_TX_LIM,
            (2 << tx_lim::LOOP_NUM_SHIFT) | tx_lim::LOOP_CNT_EN,
            SimTime::ZERO,
        )
        .unwrap();

        let conf0 = (80 << tx_conf::DIV_CNT_SHIFT)
            | (1 << tx_conf::MEM_SIZE_SHIFT)
            | tx_conf::CARRIER_EN
            | tx_conf::CARRIER_OUT_LV
            | tx_conf::TX_CONTI_MODE
            | tx_conf::IDLE_OUT_EN
            | tx_conf::MEM_RD_RST
            | tx_conf::TX_START;
        rmt.write(reg::CH0CONF0, conf0, SimTime::ZERO).unwrap();
        rmt.advance(SimTime::from_us(20));

        // 2 loops * 3 carrier cycles = 6 rising edges + 6 falling edges = 12 edges.
        let edges = rmt.take_changes();
        assert_eq!(edges.len(), 12, "carrier-modulated edges across 2 loops: {edges:?}");
        assert_ne!(rmt.peek(reg::INT_RAW).unwrap() & int_bits::tx_loop(0), 0);
    }
}
