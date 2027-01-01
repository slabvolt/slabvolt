//! ESP32-C3 General DMA (GDMA) controller (TRM chapter 3, base
//! `0x6003_F000`, IRQs 47, 48, 49).
//!
//! Models the three bidirectional channels (CH0..CH2), standard 3-word
//! scatter/gather DMA descriptors in internal SRAM, memory-to-memory
//! transfers (`IN_CONF0.MEM_TRANS_EN`), and peripheral-channel TX/RX hooks
//! selected by `IN_PERI_SEL` / `OUT_PERI_SEL` (such as GPSPI2 = 0).

use crate::map;

/// Number of bidirectional GDMA channels on ESP32-C3.
pub const CHANNEL_COUNT: usize = 3;

/// Reset value of `GDMA_DATE_REG`.
pub const DATE: u32 = 0x0200_8250;

/// Maximum descriptors walked in a single transfer (guards against cycles).
const MAX_DESCRIPTOR_CHAIN: usize = 4096;

/// Base DRAM prefix for 20-bit `INLINK_ADDR` / `OUTLINK_ADDR` values.
const LINK_ADDR_PREFIX: u32 = 0x3fc0_0000;
const LINK_ADDR_MASK: u32 = 0x000f_ffff;

/// Peripheral selection codes for `GDMA_IN_PERI_SEL_CHn` / `GDMA_OUT_PERI_SEL_CHn`
/// (ESP32-C3 TRM §3.5.3).
pub mod peri {
    /// General-purpose SPI2 (GPSPI2).
    pub const SPI2: u8 = 0;
    /// UHCI0.
    pub const UHCI0: u8 = 2;
    /// I2S.
    pub const I2S: u8 = 3;
    /// AES accelerator.
    pub const AES: u8 = 6;
    /// SHA accelerator.
    pub const SHA: u8 = 7;
    /// SAR ADC.
    pub const ADC: u8 = 8;
    /// No peripheral selected (reset value).
    pub const NONE: u8 = 0x3f;
}

/// Register offsets from [`crate::map::GDMA_BASE`].
pub mod reg {
    /// Stride between per-channel interrupt register groups (`CH0=0x00, CH1=0x10, CH2=0x20`).
    pub const INT_STRIDE: u32 = 0x10;
    /// Raw interrupt status for channel 0.
    pub const INT_RAW_CH0: u32 = 0x00;
    /// Masked interrupt status for channel 0.
    pub const INT_ST_CH0: u32 = 0x04;
    /// Interrupt enable for channel 0.
    pub const INT_ENA_CH0: u32 = 0x08;
    /// Interrupt clear for channel 0.
    pub const INT_CLR_CH0: u32 = 0x0c;

    /// Miscellaneous configuration.
    pub const MISC_CONF: u32 = 0x44;
    /// Version register.
    pub const DATE: u32 = 0x48;

    /// Base offset of channel 0 registers.
    pub const CH_BASE: u32 = 0x70;
    /// Stride between channel register blocks (`CH0=0x70, CH1=0x130, CH2=0x1F0`).
    pub const CH_STRIDE: u32 = 0xc0;

    /// Relative offsets within each channel block (`CH_BASE + ch * CH_STRIDE`).
    pub const IN_CONF0: u32 = 0x00;
    /// RX configuration 1.
    pub const IN_CONF1: u32 = 0x04;
    /// RX FIFO status.
    pub const INFIFO_STATUS: u32 = 0x08;
    /// RX FIFO pop.
    pub const IN_POP: u32 = 0x0c;
    /// RX descriptor link control.
    pub const IN_LINK: u32 = 0x10;
    /// RX state machine status.
    pub const IN_STATE: u32 = 0x14;
    /// Last RX descriptor address with `suc_eof = 1`.
    pub const IN_SUC_EOF_DES_ADDR: u32 = 0x18;
    /// Last RX descriptor address with `err_eof = 1`.
    pub const IN_ERR_EOF_DES_ADDR: u32 = 0x1c;
    /// Current RX descriptor address.
    pub const IN_DSCR: u32 = 0x20;
    /// Previous RX descriptor address.
    pub const IN_DSCR_BF0: u32 = 0x24;
    /// Second-previous RX descriptor address.
    pub const IN_DSCR_BF1: u32 = 0x28;
    /// RX channel priority.
    pub const IN_PRI: u32 = 0x2c;
    /// RX peripheral selection.
    pub const IN_PERI_SEL: u32 = 0x30;

    /// TX configuration 0.
    pub const OUT_CONF0: u32 = 0x60;
    /// TX configuration 1.
    pub const OUT_CONF1: u32 = 0x64;
    /// TX FIFO status.
    pub const OUTFIFO_STATUS: u32 = 0x68;
    /// TX FIFO push.
    pub const OUT_PUSH: u32 = 0x6c;
    /// TX descriptor link control.
    pub const OUT_LINK: u32 = 0x70;
    /// TX state machine status.
    pub const OUT_STATE: u32 = 0x74;
    /// Last TX descriptor address with `eof = 1`.
    pub const OUT_EOF_DES_ADDR: u32 = 0x78;
    /// Previous TX descriptor address before EOF.
    pub const OUT_EOF_BFR_DES_ADDR: u32 = 0x7c;
    /// Current TX descriptor address.
    pub const OUT_DSCR: u32 = 0x80;
    /// Previous TX descriptor address.
    pub const OUT_DSCR_BF0: u32 = 0x84;
    /// Second-previous TX descriptor address.
    pub const OUT_DSCR_BF1: u32 = 0x88;
    /// TX channel priority.
    pub const OUT_PRI: u32 = 0x8c;
    /// TX peripheral selection.
    pub const OUT_PERI_SEL: u32 = 0x90;
}

/// Per-channel `GDMA_INT_*` bit definitions.
pub mod int_bits {
    /// RX descriptor finished.
    pub const IN_DONE: u32 = 1 << 0;
    /// RX EOF descriptor received successfully.
    pub const IN_SUC_EOF: u32 = 1 << 1;
    /// RX EOF descriptor received with error.
    pub const IN_ERR_EOF: u32 = 1 << 2;
    /// TX descriptor finished.
    pub const OUT_DONE: u32 = 1 << 3;
    /// TX EOF descriptor finished.
    pub const OUT_EOF: u32 = 1 << 4;
    /// RX descriptor error (invalid address or owner=0).
    pub const IN_DSCR_ERR: u32 = 1 << 5;
    /// TX descriptor error (invalid address or owner=0).
    pub const OUT_DSCR_ERR: u32 = 1 << 6;
    /// RX descriptor chain ran out of space.
    pub const IN_DSCR_EMPTY: u32 = 1 << 7;
    /// All TX descriptors through EOF finished.
    pub const OUT_TOTAL_EOF: u32 = 1 << 8;
}

/// `IN_CONF0` / `OUT_CONF0` / `IN_LINK` / `OUT_LINK` bit definitions.
pub mod bits {
    /// Reset RX channel FSM and FIFO.
    pub const IN_RST: u32 = 1 << 0;
    /// Enable memory-to-memory transfer on this channel.
    pub const MEM_TRANS_EN: u32 = 1 << 4;
    /// Check owner bit on RX descriptors (`IN_CONF1`).
    pub const IN_CHECK_OWNER: u32 = 1 << 12;

    /// Stop RX link.
    pub const INLINK_STOP: u32 = 1 << 21;
    /// Start RX link from `INLINK_ADDR`.
    pub const INLINK_START: u32 = 1 << 22;
    /// Restart RX link from next descriptor.
    pub const INLINK_RESTART: u32 = 1 << 23;
    /// RX link is parked (idle).
    pub const INLINK_PARK: u32 = 1 << 24;

    /// Reset TX channel FSM and FIFO.
    pub const OUT_RST: u32 = 1 << 0;
    /// Automatically clear TX descriptor owner bit on completion.
    pub const OUT_AUTO_WRBACK: u32 = 1 << 2;
    /// Check owner bit on TX descriptors (`OUT_CONF1`).
    pub const OUT_CHECK_OWNER: u32 = 1 << 12;

    /// Stop TX link.
    pub const OUTLINK_STOP: u32 = 1 << 20;
    /// Start TX link from `OUTLINK_ADDR`.
    pub const OUTLINK_START: u32 = 1 << 21;
    /// Restart TX link from next descriptor.
    pub const OUTLINK_RESTART: u32 = 1 << 22;
    /// TX link is parked (idle).
    pub const OUTLINK_PARK: u32 = 1 << 23;

    /// Descriptor `dw0` bit: `suc_eof`.
    pub const DESC_SUC_EOF: u32 = 1 << 30;
    /// Descriptor `dw0` bit: `owner` (1 = DMA, 0 = CPU).
    pub const DESC_OWNER: u32 = 1 << 31;
}

#[derive(Debug, Clone)]
struct Channel {
    int_raw: u32,
    int_ena: u32,

    in_conf0: u32,
    in_conf1: u32,
    in_link: u32,
    in_state: u32,
    in_suc_eof_des_addr: u32,
    in_err_eof_des_addr: u32,
    in_dscr: u32,
    in_dscr_bf0: u32,
    in_dscr_bf1: u32,
    in_pri: u32,
    in_peri_sel: u32,
    in_active: bool,
    in_next_addr: u32,

    out_conf0: u32,
    out_conf1: u32,
    out_link: u32,
    out_state: u32,
    out_eof_des_addr: u32,
    out_eof_bfr_des_addr: u32,
    out_dscr: u32,
    out_dscr_bf0: u32,
    out_dscr_bf1: u32,
    out_pri: u32,
    out_peri_sel: u32,
    out_active: bool,
    out_next_addr: u32,
}

impl Channel {
    fn new() -> Self {
        Self {
            int_raw: 0,
            int_ena: 0,
            in_conf0: 0,
            in_conf1: 0,
            in_link: bits::INLINK_PARK,
            in_state: 0,
            in_suc_eof_des_addr: 0,
            in_err_eof_des_addr: 0,
            in_dscr: 0,
            in_dscr_bf0: 0,
            in_dscr_bf1: 0,
            in_pri: 0,
            in_peri_sel: u32::from(peri::NONE),
            in_active: false,
            in_next_addr: 0,
            out_conf0: 0,
            out_conf1: 0,
            out_link: bits::OUTLINK_PARK,
            out_state: 0,
            out_eof_des_addr: 0,
            out_eof_bfr_des_addr: 0,
            out_dscr: 0,
            out_dscr_bf0: 0,
            out_dscr_bf1: 0,
            out_pri: 0,
            out_peri_sel: u32::from(peri::NONE),
            out_active: false,
            out_next_addr: 0,
        }
    }

    fn reset_in(&mut self) {
        self.in_active = false;
        self.in_next_addr = 0;
        self.in_link |= bits::INLINK_PARK;
        self.in_state = 0;
    }

    fn reset_out(&mut self) {
        self.out_active = false;
        self.out_next_addr = 0;
        self.out_link |= bits::OUTLINK_PARK;
        self.out_state = 0;
    }

    fn irq(&self) -> bool {
        (self.int_raw & self.int_ena) != 0
    }

    fn mem_trans_en(&self) -> bool {
        (self.in_conf0 & bits::MEM_TRANS_EN) != 0
    }

    fn in_peri(&self) -> u8 {
        (self.in_peri_sel & 0x3f) as u8
    }

    fn out_peri(&self) -> u8 {
        (self.out_peri_sel & 0x3f) as u8
    }
}

/// Decoded 3-word ESP32-C3 DMA descriptor.
#[derive(Debug, Clone, Copy)]
struct Descriptor {
    dw0: u32,
    buf_ptr: u32,
    next_desc: u32,
}

impl Descriptor {
    fn size(self) -> usize {
        (self.dw0 & 0x0fff) as usize
    }

    fn length(self) -> usize {
        ((self.dw0 >> 12) & 0x0fff) as usize
    }

    fn suc_eof(self) -> bool {
        (self.dw0 & bits::DESC_SUC_EOF) != 0
    }

    fn owner(self) -> bool {
        (self.dw0 & bits::DESC_OWNER) != 0
    }
}

/// Read a little-endian `u32` from internal SRAM via its DRAM address.
fn sram_read_u32(sram: &[u8], addr: u32) -> Option<u32> {
    if (addr & 3) != 0 || !map::within(map::DRAM, addr, 4) {
        return None;
    }
    let off = (addr - map::DRAM.0) as usize;
    let slice = sram.get(off..off + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Write a little-endian `u32` to internal SRAM via its DRAM address.
fn sram_write_u32(sram: &mut [u8], addr: u32, val: u32) -> bool {
    if (addr & 3) != 0 || !map::within(map::DRAM, addr, 4) {
        return false;
    }
    let off = (addr - map::DRAM.0) as usize;
    let Some(dst) = sram.get_mut(off..off + 4) else {
        return false;
    };
    dst.copy_from_slice(&val.to_le_bytes());
    true
}

fn read_descriptor(sram: &[u8], addr: u32) -> Option<Descriptor> {
    let dw0 = sram_read_u32(sram, addr)?;
    let buf_ptr = sram_read_u32(sram, addr.checked_add(4)?)?;
    let next_desc = sram_read_u32(sram, addr.checked_add(8)?)?;
    Some(Descriptor {
        dw0,
        buf_ptr,
        next_desc,
    })
}

fn sram_slice(sram: &[u8], addr: u32, len: usize) -> Option<&[u8]> {
    let len_u32 = u32::try_from(len).ok()?;
    if !map::within(map::DRAM, addr, len_u32) {
        return None;
    }
    let off = (addr - map::DRAM.0) as usize;
    sram.get(off..off + len)
}

fn sram_slice_mut(sram: &mut [u8], addr: u32, len: usize) -> Option<&mut [u8]> {
    let len_u32 = u32::try_from(len).ok()?;
    if !map::within(map::DRAM, addr, len_u32) {
        return None;
    }
    let off = (addr - map::DRAM.0) as usize;
    sram.get_mut(off..off + len)
}

/// ESP32-C3 General DMA controller.
#[derive(Debug, Clone)]
pub struct Gdma {
    ch: [Channel; CHANNEL_COUNT],
    misc_conf: u32,
    date: u32,
}

impl Default for Gdma {
    fn default() -> Self {
        Self::new()
    }
}

impl Gdma {
    /// Power-on reset state per ESP32-C3 TRM chapter 3.
    #[must_use]
    pub fn new() -> Self {
        Self {
            ch: [Channel::new(), Channel::new(), Channel::new()],
            misc_conf: 0,
            date: DATE,
        }
    }

    /// Reset all channels and global configuration.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Decode `(channel_index, relative_offset)` for a channel register, if valid.
    fn decode_ch_reg(off: u32) -> Option<(usize, u32)> {
        if off < reg::CH_BASE {
            return None;
        }
        let rel = off - reg::CH_BASE;
        let idx = (rel / reg::CH_STRIDE) as usize;
        if idx >= CHANNEL_COUNT {
            return None;
        }
        let r = rel % reg::CH_STRIDE;
        let valid = matches!(
            r,
            reg::IN_CONF0
                | reg::IN_CONF1
                | reg::INFIFO_STATUS
                | reg::IN_POP
                | reg::IN_LINK
                | reg::IN_STATE
                | reg::IN_SUC_EOF_DES_ADDR
                | reg::IN_ERR_EOF_DES_ADDR
                | reg::IN_DSCR
                | reg::IN_DSCR_BF0
                | reg::IN_DSCR_BF1
                | reg::IN_PRI
                | reg::IN_PERI_SEL
                | reg::OUT_CONF0
                | reg::OUT_CONF1
                | reg::OUTFIFO_STATUS
                | reg::OUT_PUSH
                | reg::OUT_LINK
                | reg::OUT_STATE
                | reg::OUT_EOF_DES_ADDR
                | reg::OUT_EOF_BFR_DES_ADDR
                | reg::OUT_DSCR
                | reg::OUT_DSCR_BF0
                | reg::OUT_DSCR_BF1
                | reg::OUT_PRI
                | reg::OUT_PERI_SEL
        );
        valid.then_some((idx, r))
    }

    /// Whether `off` is a modelled GDMA register.
    #[must_use]
    pub fn is_reg(off: u32) -> bool {
        if off < (CHANNEL_COUNT as u32) * reg::INT_STRIDE && (off & 3) == 0 {
            return true;
        }
        if matches!(off, reg::MISC_CONF | reg::DATE) {
            return true;
        }
        Self::decode_ch_reg(off).is_some()
    }

    /// Whether `off` is an interrupt-clear register (write-only pulse).
    #[must_use]
    pub fn is_int_clr(off: u32) -> bool {
        off < (CHANNEL_COUNT as u32) * reg::INT_STRIDE && (off % reg::INT_STRIDE) == reg::INT_CLR_CH0
    }

    /// Whether channel `ch` (0..3) has a pending, enabled interrupt.
    #[must_use]
    pub fn irq(&self, ch: usize) -> bool {
        self.ch.get(ch).is_some_and(Channel::irq)
    }

    /// Read a GDMA register.
    #[must_use]
    pub fn read(&self, off: u32) -> Option<u32> {
        if off < (CHANNEL_COUNT as u32) * reg::INT_STRIDE && (off & 3) == 0 {
            let idx = (off / reg::INT_STRIDE) as usize;
            let r = off % reg::INT_STRIDE;
            return Some(match r {
                reg::INT_RAW_CH0 => self.ch[idx].int_raw,
                reg::INT_ST_CH0 => self.ch[idx].int_raw & self.ch[idx].int_ena,
                reg::INT_ENA_CH0 => self.ch[idx].int_ena,
                reg::INT_CLR_CH0 => 0,
                _ => return None,
            });
        }
        if off == reg::MISC_CONF {
            return Some(self.misc_conf);
        }
        if off == reg::DATE {
            return Some(self.date);
        }
        let (idx, r) = Self::decode_ch_reg(off)?;
        let c = &self.ch[idx];
        Some(match r {
            reg::IN_CONF0 => c.in_conf0,
            reg::IN_CONF1 => c.in_conf1,
            reg::INFIFO_STATUS => 0x0000_0002, // INFIFO_EMPTY = 1
            reg::IN_POP => 0,
            reg::IN_LINK => c.in_link,
            reg::IN_STATE => c.in_state,
            reg::IN_SUC_EOF_DES_ADDR => c.in_suc_eof_des_addr,
            reg::IN_ERR_EOF_DES_ADDR => c.in_err_eof_des_addr,
            reg::IN_DSCR => c.in_dscr,
            reg::IN_DSCR_BF0 => c.in_dscr_bf0,
            reg::IN_DSCR_BF1 => c.in_dscr_bf1,
            reg::IN_PRI => c.in_pri,
            reg::IN_PERI_SEL => c.in_peri_sel,
            reg::OUT_CONF0 => c.out_conf0,
            reg::OUT_CONF1 => c.out_conf1,
            reg::OUTFIFO_STATUS => 0x0000_0002, // OUTFIFO_EMPTY = 1
            reg::OUT_PUSH => 0,
            reg::OUT_LINK => c.out_link,
            reg::OUT_STATE => c.out_state,
            reg::OUT_EOF_DES_ADDR => c.out_eof_des_addr,
            reg::OUT_EOF_BFR_DES_ADDR => c.out_eof_bfr_des_addr,
            reg::OUT_DSCR => c.out_dscr,
            reg::OUT_DSCR_BF0 => c.out_dscr_bf0,
            reg::OUT_DSCR_BF1 => c.out_dscr_bf1,
            reg::OUT_PRI => c.out_pri,
            reg::OUT_PERI_SEL => c.out_peri_sel,
            _ => return None,
        })
    }

    /// Write a GDMA register.
    pub fn write(&mut self, off: u32, v: u32) -> Option<()> {
        if off < (CHANNEL_COUNT as u32) * reg::INT_STRIDE && (off & 3) == 0 {
            let idx = (off / reg::INT_STRIDE) as usize;
            let r = off % reg::INT_STRIDE;
            match r {
                reg::INT_ENA_CH0 => self.ch[idx].int_ena = v & 0x1fff,
                reg::INT_CLR_CH0 => self.ch[idx].int_raw &= !v,
                reg::INT_RAW_CH0 | reg::INT_ST_CH0 => {}
                _ => return None,
            }
            return Some(());
        }
        if off == reg::MISC_CONF {
            self.misc_conf = v;
            return Some(());
        }
        if off == reg::DATE {
            self.date = v;
            return Some(());
        }
        let (idx, r) = Self::decode_ch_reg(off)?;
        let c = &mut self.ch[idx];
        match r {
            reg::IN_CONF0 => {
                c.in_conf0 = v;
                if (v & bits::IN_RST) != 0 {
                    c.reset_in();
                }
            }
            reg::IN_CONF1 => c.in_conf1 = v,
            reg::IN_LINK => {
                let addr_bits = v & LINK_ADDR_MASK;
                let auto_ret = v & (1 << 20);
                c.in_link = addr_bits | auto_ret | (c.in_link & bits::INLINK_PARK);
                if (v & bits::INLINK_STOP) != 0 {
                    c.in_active = false;
                    c.in_link |= bits::INLINK_PARK;
                }
                if (v & bits::INLINK_START) != 0 {
                    c.in_next_addr = LINK_ADDR_PREFIX | addr_bits;
                    c.in_active = true;
                    c.in_link &= !bits::INLINK_PARK;
                } else if (v & bits::INLINK_RESTART) != 0 && c.in_next_addr != 0 {
                    c.in_active = true;
                    c.in_link &= !bits::INLINK_PARK;
                }
            }
            reg::IN_PRI => c.in_pri = v & 0xf,
            reg::IN_PERI_SEL => c.in_peri_sel = v & 0x3f,
            reg::OUT_CONF0 => {
                c.out_conf0 = v;
                if (v & bits::OUT_RST) != 0 {
                    c.reset_out();
                }
            }
            reg::OUT_CONF1 => c.out_conf1 = v,
            reg::OUT_LINK => {
                let addr_bits = v & LINK_ADDR_MASK;
                c.out_link = addr_bits | (c.out_link & bits::OUTLINK_PARK);
                if (v & bits::OUTLINK_STOP) != 0 {
                    c.out_active = false;
                    c.out_link |= bits::OUTLINK_PARK;
                }
                if (v & bits::OUTLINK_START) != 0 {
                    c.out_next_addr = LINK_ADDR_PREFIX | addr_bits;
                    c.out_active = true;
                    c.out_link &= !bits::OUTLINK_PARK;
                } else if (v & bits::OUTLINK_RESTART) != 0 && c.out_next_addr != 0 {
                    c.out_active = true;
                    c.out_link &= !bits::OUTLINK_PARK;
                }
            }
            reg::OUT_PRI => c.out_pri = v & 0xf,
            reg::OUT_PERI_SEL => c.out_peri_sel = v & 0x3f,
            reg::INFIFO_STATUS
            | reg::IN_POP
            | reg::IN_STATE
            | reg::IN_SUC_EOF_DES_ADDR
            | reg::IN_ERR_EOF_DES_ADDR
            | reg::IN_DSCR
            | reg::IN_DSCR_BF0
            | reg::IN_DSCR_BF1
            | reg::OUTFIFO_STATUS
            | reg::OUT_PUSH
            | reg::OUT_STATE
            | reg::OUT_EOF_DES_ADDR
            | reg::OUT_EOF_BFR_DES_ADDR
            | reg::OUT_DSCR
            | reg::OUT_DSCR_BF0
            | reg::OUT_DSCR_BF1 => {}
            _ => return None,
        }
        Some(())
    }

    /// Walk the active TX (`OUT`) descriptor chain on channel `idx`,
    /// gathering all payload bytes from internal SRAM.
    fn walk_tx_chain(&mut self, idx: usize, sram: &mut [u8]) -> Option<Vec<u8>> {
        let mut data = Vec::new();
        let mut addr = self.ch[idx].out_next_addr;
        let auto_wrback = (self.ch[idx].out_conf0 & bits::OUT_AUTO_WRBACK) != 0;

        for _ in 0..MAX_DESCRIPTOR_CHAIN {
            let Some(desc) = read_descriptor(sram, addr) else {
                self.ch[idx].int_raw |= int_bits::OUT_DSCR_ERR;
                self.ch[idx].out_active = false;
                self.ch[idx].out_link |= bits::OUTLINK_PARK;
                return None;
            };
            if !desc.owner() {
                self.ch[idx].int_raw |= int_bits::OUT_DSCR_ERR;
                self.ch[idx].out_active = false;
                self.ch[idx].out_link |= bits::OUTLINK_PARK;
                return None;
            }
            let len = desc.length();
            if len > 0 {
                let Some(src) = sram_slice(sram, desc.buf_ptr, len) else {
                    self.ch[idx].int_raw |= int_bits::OUT_DSCR_ERR;
                    self.ch[idx].out_active = false;
                    self.ch[idx].out_link |= bits::OUTLINK_PARK;
                    return None;
                };
                data.extend_from_slice(src);
            }

            if auto_wrback {
                let _ = sram_write_u32(sram, addr, desc.dw0 & !bits::DESC_OWNER);
            }

            let prev = self.ch[idx].out_dscr;
            self.ch[idx].out_dscr_bf1 = self.ch[idx].out_dscr_bf0;
            self.ch[idx].out_dscr_bf0 = prev;
            self.ch[idx].out_dscr = addr;
            self.ch[idx].out_state = (addr & 0x0003_ffff) | (1 << 20);
            self.ch[idx].int_raw |= int_bits::OUT_DONE;

            let is_eof = desc.suc_eof() || desc.next_desc == 0;
            if is_eof {
                self.ch[idx].out_eof_bfr_des_addr = prev;
                self.ch[idx].out_eof_des_addr = addr;
                self.ch[idx].out_next_addr = desc.next_desc;
                self.ch[idx].out_active = false;
                self.ch[idx].out_link |= bits::OUTLINK_PARK;
                self.ch[idx].out_state = addr & 0x0003_ffff;
                self.ch[idx].int_raw |= int_bits::OUT_EOF | int_bits::OUT_TOTAL_EOF;
                return Some(data);
            }
            addr = desc.next_desc;
        }

        // Exceeded maximum chain length (probable cycle).
        self.ch[idx].int_raw |= int_bits::OUT_DSCR_ERR;
        self.ch[idx].out_active = false;
        self.ch[idx].out_link |= bits::OUTLINK_PARK;
        None
    }

    /// Scatter `data` into the active RX (`IN`) descriptor chain on channel `idx`.
    fn walk_rx_chain(&mut self, idx: usize, data: &[u8], sram: &mut [u8]) -> bool {
        let mut offset = 0usize;
        let mut addr = self.ch[idx].in_next_addr;

        for _ in 0..MAX_DESCRIPTOR_CHAIN {
            let Some(desc) = read_descriptor(sram, addr) else {
                self.ch[idx].int_raw |= int_bits::IN_DSCR_ERR;
                self.ch[idx].in_active = false;
                self.ch[idx].in_link |= bits::INLINK_PARK;
                return false;
            };
            if !desc.owner() {
                self.ch[idx].int_raw |= int_bits::IN_DSCR_ERR;
                self.ch[idx].in_active = false;
                self.ch[idx].in_link |= bits::INLINK_PARK;
                return false;
            }

            let cap = desc.size();
            let remaining = data.len() - offset;
            let chunk = remaining.min(cap);
            if chunk > 0 {
                let Some(dst) = sram_slice_mut(sram, desc.buf_ptr, chunk) else {
                    self.ch[idx].int_raw |= int_bits::IN_DSCR_ERR;
                    self.ch[idx].in_active = false;
                    self.ch[idx].in_link |= bits::INLINK_PARK;
                    return false;
                };
                dst.copy_from_slice(&data[offset..offset + chunk]);
                offset += chunk;
            }

            let is_eof = offset >= data.len();
            // Write back dw0: preserve size[11:0], set length[23:12], set suc_eof on final desc, clear owner.
            let mut new_dw0 = (desc.dw0 & 0x00ff_ffff & !(0x0fff << 12)) | (((chunk as u32) & 0x0fff) << 12);
            if is_eof {
                new_dw0 |= bits::DESC_SUC_EOF;
            }
            let _ = sram_write_u32(sram, addr, new_dw0);

            let prev = self.ch[idx].in_dscr;
            self.ch[idx].in_dscr_bf1 = self.ch[idx].in_dscr_bf0;
            self.ch[idx].in_dscr_bf0 = prev;
            self.ch[idx].in_dscr = addr;
            self.ch[idx].in_state = (addr & 0x0003_ffff) | (1 << 20);
            self.ch[idx].int_raw |= int_bits::IN_DONE;

            if is_eof {
                self.ch[idx].in_suc_eof_des_addr = addr;
                self.ch[idx].in_next_addr = desc.next_desc;
                self.ch[idx].in_active = false;
                self.ch[idx].in_link |= bits::INLINK_PARK;
                self.ch[idx].in_state = addr & 0x0003_ffff;
                self.ch[idx].int_raw |= int_bits::IN_SUC_EOF;
                return true;
            }

            if desc.next_desc == 0 {
                self.ch[idx].in_next_addr = 0;
                self.ch[idx].in_active = false;
                self.ch[idx].in_link |= bits::INLINK_PARK;
                self.ch[idx].in_state = addr & 0x0003_ffff;
                self.ch[idx].int_raw |= int_bits::IN_DSCR_EMPTY;
                return false;
            }
            addr = desc.next_desc;
        }

        self.ch[idx].int_raw |= int_bits::IN_DSCR_ERR;
        self.ch[idx].in_active = false;
        self.ch[idx].in_link |= bits::INLINK_PARK;
        false
    }

    /// Execute any armed memory-to-memory transfers across all channels.
    pub fn service_m2m(&mut self, sram: &mut [u8]) {
        for idx in 0..CHANNEL_COUNT {
            if self.ch[idx].mem_trans_en()
                && self.ch[idx].in_active
                && self.ch[idx].out_active
                && let Some(payload) = self.walk_tx_chain(idx, sram)
            {
                let _ = self.walk_rx_chain(idx, &payload, sram);
            }
        }
    }

    /// Whether any non-M2M RX channel is armed for peripheral `peri_sel`.
    #[must_use]
    pub fn has_peripheral_rx(&self, peri_sel: u8) -> bool {
        self.ch
            .iter()
            .any(|c| !c.mem_trans_en() && c.in_active && c.in_peri() == peri_sel)
    }

    /// Pull TX bytes from the first armed `OUT` channel assigned to `peri_sel`.
    pub fn pull_peripheral_tx(&mut self, peri_sel: u8, sram: &mut [u8]) -> Option<Vec<u8>> {
        let idx = self
            .ch
            .iter()
            .position(|c| !c.mem_trans_en() && c.out_active && c.out_peri() == peri_sel)?;
        self.walk_tx_chain(idx, sram)
    }

    /// Push RX bytes into the first armed `IN` channel assigned to `peri_sel`.
    pub fn push_peripheral_rx(&mut self, peri_sel: u8, data: &[u8], sram: &mut [u8]) -> bool {
        let Some(idx) = self
            .ch
            .iter()
            .position(|c| !c.mem_trans_en() && c.in_active && c.in_peri() == peri_sel)
        else {
            return false;
        };
        self.walk_rx_chain(idx, data, sram)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_desc(sram: &mut [u8], addr: u32, dw0: u32, buf: u32, next: u32) {
        assert!(sram_write_u32(sram, addr, dw0));
        assert!(sram_write_u32(sram, addr + 4, buf));
        assert!(sram_write_u32(sram, addr + 8, next));
    }

    #[test]
    fn out_auto_wrback_in_dscr_empty_and_invalid_addr_err() {
        let mut sram = vec![0u8; map::DRAM.1 as usize];
        let mut dma = Gdma::new();
        assert_eq!(dma.read(reg::DATE), Some(DATE));

        let base = map::DRAM.0 + 0x400;
        let src = base;
        let dst = base + 0x40;
        let tx_d = base + 0x100;
        let rx_d = base + 0x120;
        sram[(src - map::DRAM.0) as usize..(src - map::DRAM.0) as usize + 12].copy_from_slice(&[7u8; 12]);

        // TX has 12 bytes, RX only has capacity 4 -> triggers IN_DSCR_EMPTY, and OUT_AUTO_WRBACK clears TX owner.
        put_desc(
            &mut sram,
            tx_d,
            12 | (12 << 12) | bits::DESC_SUC_EOF | bits::DESC_OWNER,
            src,
            0,
        );
        put_desc(&mut sram, rx_d, 4 | bits::DESC_OWNER, dst, 0);

        let ch0 = reg::CH_BASE;
        dma.write(ch0 + reg::IN_CONF0, bits::MEM_TRANS_EN).unwrap();
        dma.write(ch0 + reg::OUT_CONF0, bits::OUT_AUTO_WRBACK).unwrap();
        dma.write(ch0 + reg::IN_LINK, (rx_d & LINK_ADDR_MASK) | bits::INLINK_START)
            .unwrap();
        dma.write(ch0 + reg::OUT_LINK, (tx_d & LINK_ADDR_MASK) | bits::OUTLINK_START)
            .unwrap();
        dma.service_m2m(&mut sram);

        assert_eq!(
            sram_read_u32(&sram, tx_d).unwrap() & bits::DESC_OWNER,
            0,
            "OUT_AUTO_WRBACK clears owner"
        );
        assert_ne!(dma.read(reg::INT_RAW_CH0).unwrap() & int_bits::IN_DSCR_EMPTY, 0);
        assert_eq!(
            &sram[(dst - map::DRAM.0) as usize..(dst - map::DRAM.0) as usize + 4],
            &[7u8; 4]
        );

        // Invalid descriptor address outside DRAM -> OUT_DSCR_ERR.
        dma.write(reg::INT_CLR_CH0, 0x1fff).unwrap();
        dma.write(ch0 + reg::OUT_LINK, bits::OUTLINK_START).unwrap();
        dma.write(ch0 + reg::IN_LINK, (rx_d & LINK_ADDR_MASK) | bits::INLINK_START)
            .unwrap();
        dma.service_m2m(&mut sram);
        assert_ne!(dma.read(reg::INT_RAW_CH0).unwrap() & int_bits::OUT_DSCR_ERR, 0);
    }
}
