//! Classic ESP32 (Xtensa LX6) memory bus implementing [`slabvolt_cpu_xtensa::Bus`].

use slabvolt_cpu_xtensa::{AccessKind, Bus, BusError};

use crate::map::{
    DPORT_BASE, DRAM_BASE, DRAM_SIZE, DROM_BASE, DROM_SIZE, GPIO_BASE, IO_MUX_BASE, IRAM_BASE, IRAM_SIZE, IROM_BASE,
    IROM_SIZE, MMIO_BASE, MMIO_END, PERIPH_PAGE_SIZE, ROM0_BASE, ROM0_SIZE, RTC_CNTL_BASE, RTC_FAST_DATA_BASE,
    RTC_FAST_INST_BASE, RTC_FAST_SIZE, RTC_SLOW_BASE, RTC_SLOW_SIZE, TIMG0_BASE, TIMG1_BASE, UART0_BASE, UART1_BASE,
    UART2_BASE,
};
use crate::periph::dport::Dport;
use crate::periph::gpio::Gpio;
use crate::periph::io_mux::IoMux;
use crate::periph::rtc_cntl::RtcCntl;
use crate::periph::timg::Timg;
use crate::periph::uart::Uart;

/// Full classic ESP32 address space and MMIO peripherals.
#[derive(Debug, Clone)]
pub struct Esp32Bus {
    iram: Vec<u8>,
    dram: Vec<u8>,
    rtc_fast: Vec<u8>,
    rtc_slow: Vec<u8>,
    drom: Vec<u8>,
    irom: Vec<u8>,
    rom0: Vec<u8>,
    /// DPORT system/clock/reset registers (`0x3FF0_0000`).
    pub dport: Dport,
    /// UART0 (`0x3FF4_0000`).
    pub uart0: Uart,
    /// UART1 (`0x3FF5_0000`).
    pub uart1: Uart,
    /// UART2 (`0x3FF6_E000`).
    pub uart2: Uart,
    /// GPIO matrix (`0x3FF4_4000`).
    pub gpio: Gpio,
    /// IO_MUX pad configuration (`0x3FF4_9000`).
    pub io_mux: IoMux,
    /// RTC_CNTL (`0x3FF4_8000`).
    pub rtc_cntl: RtcCntl,
    /// Timer Group 0 (`0x3FF5_F000`).
    pub timg0: Timg,
    /// Timer Group 1 (`0x3FF6_0000`).
    pub timg1: Timg,
    /// Dirty flag set whenever GPIO or IO_MUX registers are written.
    pub(crate) gpio_dirty: bool,
    /// Dirty flag set whenever UART0 TX FIFO is written.
    pub(crate) uart0_dirty: bool,
    /// Count of reads/writes to unmodelled MMIO addresses in `0x3FF0_0000..=0x3FF7_FFFF`.
    unmodelled_mmio: u64,
}

impl Default for Esp32Bus {
    fn default() -> Self {
        Self::new()
    }
}

impl Esp32Bus {
    /// Create a fresh classic ESP32 memory bus with zeroed RAM and reset-state peripherals.
    #[must_use]
    pub fn new() -> Self {
        Self {
            iram: vec![0; IRAM_SIZE],
            dram: vec![0; DRAM_SIZE],
            rtc_fast: vec![0; RTC_FAST_SIZE],
            rtc_slow: vec![0; RTC_SLOW_SIZE],
            drom: Vec::new(),
            irom: Vec::new(),
            rom0: Vec::new(),
            dport: Dport::new(),
            uart0: Uart::new(),
            uart1: Uart::new(),
            uart2: Uart::new(),
            gpio: Gpio::new(),
            io_mux: IoMux::new(),
            rtc_cntl: RtcCntl::new(),
            timg0: Timg::new(),
            timg1: Timg::new(),
            gpio_dirty: false,
            uart0_dirty: false,
            unmodelled_mmio: 0,
        }
    }

    /// Number of accesses to unmodelled MMIO registers so far.
    #[must_use]
    pub const fn unmodelled_mmio_count(&self) -> u64 {
        self.unmodelled_mmio
    }

    /// Load `data` at `addr` and zero-fill up to `mem_len` bytes (for ELF `PT_LOAD` / ESP32 image segments).
    ///
    /// # Errors
    ///
    /// Returns [`BusError`] if the segment falls outside valid classic ESP32 memory regions.
    pub fn load_segment(&mut self, addr: u32, data: &[u8], mem_len: usize) -> Result<(), BusError> {
        let total = mem_len.max(data.len());
        if total == 0 {
            return Ok(());
        }
        let write_into = |buf: &mut Vec<u8>, off: usize, cap: usize| -> Result<(), BusError> {
            let end = off.checked_add(total).ok_or(BusError { addr })?;
            if end > cap {
                return Err(BusError {
                    addr: addr.wrapping_add(cap.saturating_sub(off) as u32),
                });
            }
            if buf.len() < end {
                buf.resize(end, 0);
            }
            buf[off..off + data.len()].copy_from_slice(data);
            if total > data.len() {
                buf[off + data.len()..end].fill(0);
            }
            Ok(())
        };

        if in_range(addr, IRAM_BASE, IRAM_SIZE) {
            return write_into(&mut self.iram, (addr - IRAM_BASE) as usize, IRAM_SIZE);
        }
        if in_range(addr, DRAM_BASE, DRAM_SIZE) {
            return write_into(&mut self.dram, (addr - DRAM_BASE) as usize, DRAM_SIZE);
        }
        if in_range(addr, DROM_BASE, DROM_SIZE) {
            return write_into(&mut self.drom, (addr - DROM_BASE) as usize, DROM_SIZE);
        }
        if in_range(addr, IROM_BASE, IROM_SIZE) {
            return write_into(&mut self.irom, (addr - IROM_BASE) as usize, IROM_SIZE);
        }
        if in_range(addr, RTC_FAST_DATA_BASE, RTC_FAST_SIZE) {
            return write_into(&mut self.rtc_fast, (addr - RTC_FAST_DATA_BASE) as usize, RTC_FAST_SIZE);
        }
        if in_range(addr, RTC_FAST_INST_BASE, RTC_FAST_SIZE) {
            return write_into(&mut self.rtc_fast, (addr - RTC_FAST_INST_BASE) as usize, RTC_FAST_SIZE);
        }
        if in_range(addr, RTC_SLOW_BASE, RTC_SLOW_SIZE) {
            return write_into(&mut self.rtc_slow, (addr - RTC_SLOW_BASE) as usize, RTC_SLOW_SIZE);
        }
        if in_range(addr, ROM0_BASE, ROM0_SIZE) {
            return write_into(&mut self.rom0, (addr - ROM0_BASE) as usize, ROM0_SIZE);
        }
        Err(BusError { addr })
    }

    /// Read a little-endian 32-bit word from RAM/ROM for inspection and tests (returns `0` if unmapped).
    #[must_use]
    pub fn read_u32_debug(&mut self, addr: u32) -> u32 {
        self.read32(addr, AccessKind::Load).unwrap_or(0)
    }

    fn read_mmio32(&mut self, addr: u32) -> u32 {
        let page = addr & !(PERIPH_PAGE_SIZE - 1);
        let off = addr & (PERIPH_PAGE_SIZE - 1);
        match page {
            DPORT_BASE => self.dport.read(off),
            UART0_BASE => self.uart0.read(off),
            UART1_BASE => self.uart1.read(off),
            UART2_BASE => self.uart2.read(off),
            GPIO_BASE => self.gpio.read(off),
            IO_MUX_BASE => self.io_mux.read(off),
            RTC_CNTL_BASE => self.rtc_cntl.read(off),
            TIMG0_BASE => self.timg0.read(off),
            TIMG1_BASE => self.timg1.read(off),
            _ => {
                self.unmodelled_mmio = self.unmodelled_mmio.saturating_add(1);
                0
            }
        }
    }

    fn write_mmio32(&mut self, addr: u32, value: u32) {
        let page = addr & !(PERIPH_PAGE_SIZE - 1);
        let off = addr & (PERIPH_PAGE_SIZE - 1);
        match page {
            DPORT_BASE => self.dport.write(off, value),
            UART0_BASE => {
                self.uart0.write(off, value);
                if off == 0x0000 {
                    self.uart0_dirty = true;
                }
            }
            UART1_BASE => self.uart1.write(off, value),
            UART2_BASE => self.uart2.write(off, value),
            GPIO_BASE => {
                self.gpio.write(off, value);
                self.gpio_dirty = true;
            }
            IO_MUX_BASE => {
                self.io_mux.write(off, value);
                self.gpio_dirty = true;
            }
            RTC_CNTL_BASE => self.rtc_cntl.write(off, value),
            TIMG0_BASE => self.timg0.write(off, value),
            TIMG1_BASE => self.timg1.write(off, value),
            _ => {
                self.unmodelled_mmio = self.unmodelled_mmio.saturating_add(1);
            }
        }
    }

    fn mem_read8(&self, addr: u32) -> Option<u8> {
        if in_range(addr, IRAM_BASE, IRAM_SIZE) {
            return Some(self.iram[(addr - IRAM_BASE) as usize]);
        }
        if in_range(addr, DRAM_BASE, DRAM_SIZE) {
            return Some(self.dram[(addr - DRAM_BASE) as usize]);
        }
        if in_range(addr, DROM_BASE, DROM_SIZE) {
            return Some(self.drom.get((addr - DROM_BASE) as usize).copied().unwrap_or(0));
        }
        if in_range(addr, IROM_BASE, IROM_SIZE) {
            return Some(self.irom.get((addr - IROM_BASE) as usize).copied().unwrap_or(0));
        }
        if in_range(addr, RTC_FAST_DATA_BASE, RTC_FAST_SIZE) {
            return Some(self.rtc_fast[(addr - RTC_FAST_DATA_BASE) as usize]);
        }
        if in_range(addr, RTC_FAST_INST_BASE, RTC_FAST_SIZE) {
            return Some(self.rtc_fast[(addr - RTC_FAST_INST_BASE) as usize]);
        }
        if in_range(addr, RTC_SLOW_BASE, RTC_SLOW_SIZE) {
            return Some(self.rtc_slow[(addr - RTC_SLOW_BASE) as usize]);
        }
        if in_range(addr, ROM0_BASE, ROM0_SIZE) {
            return Some(self.rom0.get((addr - ROM0_BASE) as usize).copied().unwrap_or(0));
        }
        None
    }

    fn mem_write8(&mut self, addr: u32, value: u8) -> bool {
        if in_range(addr, IRAM_BASE, IRAM_SIZE) {
            self.iram[(addr - IRAM_BASE) as usize] = value;
            return true;
        }
        if in_range(addr, DRAM_BASE, DRAM_SIZE) {
            self.dram[(addr - DRAM_BASE) as usize] = value;
            return true;
        }
        if in_range(addr, RTC_FAST_DATA_BASE, RTC_FAST_SIZE) {
            self.rtc_fast[(addr - RTC_FAST_DATA_BASE) as usize] = value;
            return true;
        }
        if in_range(addr, RTC_FAST_INST_BASE, RTC_FAST_SIZE) {
            self.rtc_fast[(addr - RTC_FAST_INST_BASE) as usize] = value;
            return true;
        }
        if in_range(addr, RTC_SLOW_BASE, RTC_SLOW_SIZE) {
            self.rtc_slow[(addr - RTC_SLOW_BASE) as usize] = value;
            return true;
        }
        false
    }
}

#[inline]
const fn in_range(addr: u32, base: u32, size: usize) -> bool {
    addr >= base && (addr - base) < (size as u32)
}

#[inline]
const fn is_mmio(addr: u32) -> bool {
    addr >= MMIO_BASE && addr <= MMIO_END
}

impl Bus for Esp32Bus {
    fn read8(&mut self, addr: u32, _kind: AccessKind) -> Result<u8, BusError> {
        if let Some(b) = self.mem_read8(addr) {
            return Ok(b);
        }
        if is_mmio(addr) {
            let word = self.read_mmio32(addr & !3);
            return Ok(((word >> ((addr & 3) * 8)) & 0xFF) as u8);
        }
        Err(BusError { addr })
    }

    fn write8(&mut self, addr: u32, value: u8, _kind: AccessKind) -> Result<(), BusError> {
        if self.mem_write8(addr, value) {
            return Ok(());
        }
        if is_mmio(addr) {
            let aligned = addr & !3;
            let shift = (addr & 3) * 8;
            let cur = self.read_mmio32(aligned);
            let next = (cur & !(0xFF << shift)) | (u32::from(value) << shift);
            self.write_mmio32(aligned, next);
            return Ok(());
        }
        Err(BusError { addr })
    }

    fn read32(&mut self, addr: u32, kind: AccessKind) -> Result<u32, BusError> {
        if addr & 3 != 0 {
            return Err(BusError { addr });
        }
        if is_mmio(addr) {
            return Ok(self.read_mmio32(addr));
        }
        let b0 = self.read8(addr, kind)?;
        let b1 = self.read8(addr.wrapping_add(1), kind)?;
        let b2 = self.read8(addr.wrapping_add(2), kind)?;
        let b3 = self.read8(addr.wrapping_add(3), kind)?;
        Ok(u32::from_le_bytes([b0, b1, b2, b3]))
    }

    fn write32(&mut self, addr: u32, value: u32, kind: AccessKind) -> Result<(), BusError> {
        if addr & 3 != 0 {
            return Err(BusError { addr });
        }
        if is_mmio(addr) {
            self.write_mmio32(addr, value);
            return Ok(());
        }
        let bytes = value.to_le_bytes();
        for (i, b) in bytes.into_iter().enumerate() {
            self.write8(addr.wrapping_add(i as u32), b, kind)?;
        }
        Ok(())
    }
}
