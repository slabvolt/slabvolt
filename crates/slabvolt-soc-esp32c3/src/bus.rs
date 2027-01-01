//! The ESP32-C3 system bus: memories and peripheral dispatch.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use crate::spi::Gpspi2;

use slabvolt_core::SimTime;
use slabvolt_cpu_riscv::{AccessKind, Bus, BusError, Size};

use crate::cache::{self, Cache, CacheBus, CacheFault};
use crate::csr::C3Csrs;
use crate::efuse::Efuse;
use crate::flash::SpiFlash;
use crate::gdma::Gdma;
use crate::gpio::Gpio;
use crate::i2c::{I2c, Line};
use crate::intmatrix::{IntMatrix, source};
use crate::ledc::{Ledc, SignalChange};
use crate::map::{self, within};
use crate::rmt::Rmt;
use crate::rng::{self, Rng};
use crate::rtc_cntl::{RtcCntl, RtcWatchdog};
use crate::saradc::SarAdc;
use crate::sha::Sha;
use crate::spi_mem::SpiMem;
use crate::system::System;
use crate::systimer::Systimer;
use crate::timg::Timg;
use crate::uart::{self, Uart};
use crate::usb_serial::UsbSerialJtag;
use crate::watchdog::{ResetKind, ResetSource, WatchdogReset};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mem {
    RomI,
    RomD,
    Sram,
    Rtc,
}

/// Memories plus peripherals, as seen from the hart.
#[derive(Debug, Clone)]
pub struct SocBus {
    rom: Vec<u8>,
    sram: Vec<u8>,
    rtc: Vec<u8>,
    /// The external SPI flash chip, seen through the cache windows.
    pub flash: SpiFlash,
    /// Cache controller and MMU (maps flash into the IROM/DROM windows).
    pub cache: Cache,
    /// SPI memory controllers: `spi[0]` is SPI0 (cache side), `spi[1]` is
    /// SPI1 (software flash commands).
    pub spi: [SpiMem; 2],
    /// C3-specific CSRs (performance counters, user trap CSRs).
    pub csrs: C3Csrs,
    /// Strapping pins latched at reset, as `GPIO_STRAP_REG` reports them
    /// ([`STRAP_SPI_BOOT`] by default).
    pub strapping: u32,
    /// USB Serial/JTAG controller (console output only).
    pub usb_serial: UsbSerialJtag,
    /// SHA accelerator.
    pub sha: Sha,
    /// eFuse controller (all fuses blank).
    pub efuse: Efuse,
    /// Random number generator (deterministic).
    pub rng: Rng,
    /// GPIO, GPIO matrix and IO MUX.
    pub gpio: Gpio,
    /// SYSTEM clock configuration (the CPU clock).
    pub system: System,
    /// SYSTIMER.
    pub systimer: Systimer,
    /// Timer groups 0 and 1 (timer and MWDT each).
    pub timg: [Timg; 2],
    /// RTC_CNTL watchdogs (RWDT, SWD).
    pub rtc_cntl: RtcCntl,
    /// Interrupt matrix and CPU interrupt controller.
    pub intmatrix: IntMatrix,
    /// LED PWM controller.
    pub ledc: Ledc,
    /// Remote Control (RMT) peripheral.
    pub rmt: Rmt,
    /// General DMA (GDMA) controller.
    pub gdma: Gdma,
    /// I2C controller 0.
    pub i2c: I2c,
    /// General-purpose SPI2 (GPSPI2) controller.
    pub spi2: Gpspi2,
    /// SAR ADC digital controller (one-time sampling).
    pub saradc: SarAdc,
    /// UART0 configuration (the bytes it sends are in `uart_tx`).
    pub uart0: Uart,
    /// UART1 controller (`0x6001_0000`).
    pub uart1: Uart,
    uart_tx: Vec<u8>,
    /// Bytes written to the UART1 FIFO since the last drain.
    uart1_tx: Vec<u8>,
    /// Writes to timed peripherals, applied at the next [`Self::settle`].
    deferred: Vec<(u32, u32)>,
    regs: BTreeMap<u32, u32>,
    unmodelled: BTreeMap<u32, u64>,
    /// Unmodelled peripheral blocks (4 KiB bases) firmware accessed that
    /// deserve a warning, shared with the chip component (see
    /// [`Self::share_unmodelled_blocks`]).
    unmodelled_blocks: Arc<Mutex<BTreeSet<u32>>>,
    sync: bool,
    pins_dirty: bool,
    input_horizon: Option<SimTime>,
    /// GPIO pads the circuit watches (see [`Self::note_linked_pin`]).
    linked_pins: u32,
    /// Set when flash contents or the cache/MMU mapping changed, so the
    /// hart must drop decoded instructions before its next fetch.
    icache_stale: bool,
}

impl Default for SocBus {
    fn default() -> Self {
        Self::new()
    }
}

/// `GPIO_STRAP_REG` for SPI flash boot (GPIO9 and GPIO8 high): the ROM
/// reports `boot:0xc (SPI_FAST_FLASH_BOOT)`.
pub const STRAP_SPI_BOOT: u32 = 0x0c;
/// `GPIO_STRAP_REG` for download mode (GPIO9 low, GPIO8 high).
pub const STRAP_DOWNLOAD: u32 = 0x04;
const GPIO_STRAP: u32 = 0x38;
/// `SYSTEM_PERIP_RST_EN0_REG` and its `I2C_EXT0_RST` / `RMT_RST` bits.
const PERIP_RST_EN0: u32 = 0x18;
const PERIP_RST_I2C_EXT0: u32 = 1 << 7;
const PERIP_RST_RMT: u32 = 1 << 9;
/// `SYSTEM_PERIP_RST_EN1_REG` and its `DMA_RST` bit.
const PERIP_RST_EN1: u32 = 0x1c;
const PERIP_RST_DMA: u32 = 1 << 6;

/// Human-readable name of the unmodelled ESP32-C3 peripheral block at
/// 4 KiB-aligned `block`, or `None` when accesses there should not warn:
/// modelled blocks (including their unmodelled registers) and the blocks
/// the mask ROM, the bootloader and ordinary startup code probe (RTC I2C
/// analog master, the radio front ends FE/FE2/NRX/BB, SENSITIVE and
/// ASSIST_DEBUG).
#[must_use]
pub fn unmodelled_block_name(block: u32) -> Option<&'static str> {
    Some(match block {
        0x6001_4000 => "UHCI0",
        0x6002_b000 => "TWAI",
        0x6002_d000 => "I2S",
        0x6003_a000 => "AES",
        0x6003_c000 => "RSA",
        0x6003_d000 => "DS",
        0x6003_e000 => "HMAC",
        0x600c_c000 => "XTS_AES",
        0x600c_f000 => "DEDICATED_GPIO",
        0x600d_0000 => "WORLD_CNTL",
        _ => return None,
    })
}

/// Whether a sub-word (`SB`/`SH`) write to `block + off` must not read the
/// register first: FIFOs and data ports whose read pops or advances state,
/// and write-1-to-set/clear, interrupt-clear and command registers where
/// writing back the bits read would repeat an action. Such a write applies
/// only the bits written, with zeros in the other lanes.
fn subword_write_without_read(block: u32, off: u32) -> bool {
    use crate::gpio::reg as gpio;
    match block {
        map::UART0_BASE | map::UART1_BASE => matches!(off, uart::reg::FIFO | uart::reg::INT_CLR),
        map::GPIO_BASE => matches!(
            off,
            gpio::OUT_W1TS
                | gpio::OUT_W1TC
                | gpio::ENABLE_W1TS
                | gpio::ENABLE_W1TC
                | gpio::STATUS_W1TS
                | gpio::STATUS_W1TC
        ),
        map::I2C0_BASE => matches!(off, crate::i2c::reg::DATA | crate::i2c::reg::INT_CLR),
        map::SYSTIMER_BASE => matches!(off, 0x50..=0x60 | 0x68 | crate::systimer::reg::INT_CLR),
        map::TIMG0_BASE | map::TIMG1_BASE => matches!(
            off,
            crate::timg::reg::T0UPDATE
                | crate::timg::reg::T0LOAD
                | crate::timg::reg::WDTFEED
                | crate::timg::reg::INT_RAW
                | crate::timg::reg::INT_CLR
        ),
        map::RTC_CNTL_BASE => matches!(off, crate::rtc_cntl::reg::INT_CLR | crate::rtc_cntl::reg::WDTFEED),
        map::LEDC_BASE => off == crate::ledc::reg::INT_CLR,
        map::RMT_BASE => {
            off == crate::rmt::reg::INT_CLR || matches!(off, crate::rmt::reg::CH0DATA..=crate::rmt::reg::CH3DATA)
        }
        map::GDMA_BASE => Gdma::is_int_clr(off),
        map::APB_SARADC_BASE => off == crate::saradc::reg::INT_CLR,
        map::APB_CTRL_BASE => off == rng::DATA,
        map::SPI2_BASE => matches!(off, crate::spi::reg::CMD | crate::spi::reg::DMA_INT_CLR),
        map::INTERRUPT_BASE => off == crate::intmatrix::reg::CPU_INT_CLEAR,
        map::USB_SERIAL_JTAG_BASE => off == crate::usb_serial::reg::EP1,
        map::SHA_BASE => matches!(
            off,
            crate::sha::reg::START
                | crate::sha::reg::CONTINUE
                | crate::sha::reg::DMA_START
                | crate::sha::reg::DMA_CONTINUE
        ),
        _ => false,
    }
}

impl SocBus {
    /// Power-on state: zeroed memories, an erased 4 MiB flash, peripherals
    /// at reset (cache disabled, MMU entries invalid).
    pub fn new() -> Self {
        Self::with_flash(SpiFlash::default())
    }

    /// Power-on state with the given flash chip.
    pub fn with_flash(flash: SpiFlash) -> Self {
        let mut bus = Self {
            rom: vec![0; map::IROM_INTERNAL.1 as usize],
            sram: vec![0; map::IRAM.1 as usize],
            rtc: vec![0; map::RTC_FAST.1 as usize],
            flash,
            cache: Cache::new(),
            spi: [SpiMem::new(), SpiMem::new()],
            csrs: C3Csrs::new(),
            strapping: STRAP_SPI_BOOT,
            usb_serial: UsbSerialJtag::new(),
            sha: Sha::new(),
            efuse: Efuse::new(),
            rng: Rng::new(),
            gpio: Gpio::new(),
            system: System::new(),
            systimer: Systimer::new(),
            timg: [Timg::new(), Timg::new()],
            rtc_cntl: RtcCntl::new(),
            intmatrix: IntMatrix::new(),
            ledc: Ledc::new(),
            rmt: Rmt::new(),
            gdma: Gdma::new(),
            i2c: I2c::new(),
            spi2: Gpspi2::new(),
            saradc: SarAdc::new(),
            uart0: Uart::new(),
            uart1: Uart::new(),
            uart_tx: Vec::new(),
            uart1_tx: Vec::new(),
            deferred: Vec::new(),
            regs: BTreeMap::new(),
            unmodelled: BTreeMap::new(),
            unmodelled_blocks: Arc::default(),
            sync: false,
            pins_dirty: false,
            input_horizon: None,
            linked_pins: 0,
            icache_stale: false,
        };
        bus.sync_i2c_signals();
        bus
    }

    /// Route external UART0/UART1 RX and CTS pin levels at `t`.
    fn route_uart_inputs(&mut self, t: SimTime) {
        use crate::gpio::{U0CTS_IN, U0RXD_IN, U0RXD_PIN, U1CTS_IN, U1RXD_IN};
        if let Some(level) = self.gpio.routed_input_level(U0RXD_IN, Some(U0RXD_PIN)) {
            self.uart0.feed_rx_pin(t, level, uart::APB_HZ);
        }
        if let Some(level) = self.gpio.routed_input_level(U0CTS_IN, None) {
            self.uart0.set_cts(level, t, uart::APB_HZ);
        }
        if let Some(level) = self.gpio.routed_input_level(U1RXD_IN, None) {
            self.uart1.feed_rx_pin(t, level, uart::APB_HZ);
        }
        if let Some(level) = self.gpio.routed_input_level(U1CTS_IN, None) {
            self.uart1.set_cts(level, t, uart::APB_HZ);
        }
    }

    /// Put I2C0's SCL and SDA output levels on the GPIO matrix signals
    /// (idle: released, high), after power-on or a reset that cleared
    /// either side.
    fn sync_i2c_signals(&mut self) {
        for line in [Line::Scl, Line::Sda] {
            self.gpio.set_output_signal(line.signal(), self.i2c.output(line));
        }
    }

    fn locate(&self, addr: u32, len: u32) -> Option<(Mem, usize)> {
        let table = [
            (Mem::RomI, map::IROM_INTERNAL),
            // DROM_INTERNAL is ROM1 (the upper 128 KiB of the ROM).
            (Mem::RomD, map::DROM_INTERNAL),
            (Mem::Sram, map::IRAM),
            (Mem::Sram, map::DRAM),
            (Mem::Rtc, map::RTC_FAST),
        ];
        let (m, region) = table.into_iter().find(|&(_, r)| within(r, addr, len))?;
        let mut off = (addr - region.0) as usize;
        if m == Mem::RomD {
            off += 0x4_0000;
        }
        let backing = self.mem(m).len();
        (off + len as usize <= backing).then_some((m, off))
    }

    fn mem(&self, m: Mem) -> &[u8] {
        match m {
            Mem::RomI | Mem::RomD => &self.rom,
            Mem::Sram => &self.sram,
            Mem::Rtc => &self.rtc,
        }
    }

    fn mem_mut(&mut self, m: Mem) -> &mut [u8] {
        match m {
            Mem::RomI | Mem::RomD => &mut self.rom,
            Mem::Sram => &mut self.sram,
            Mem::Rtc => &mut self.rtc,
        }
    }

    /// Which flash window `addr..addr+len` lies in, if any.
    fn window(addr: u32, len: u32) -> Option<CacheBus> {
        if within(map::IROM_FLASH, addr, len) {
            Some(CacheBus::IBus)
        } else if within(map::DROM_FLASH, addr, len) {
            Some(CacheBus::DBus)
        } else {
            None
        }
    }

    /// The flash address behind a window address according to the MMU
    /// entry alone (cache enable and bus shut-off ignored; for loaders and
    /// debuggers).
    pub fn mmu_lookup(&self, addr: u32) -> Option<u32> {
        let linear = addr & (map::IROM_FLASH.1 - 1);
        let e = self.cache.entry((linear / cache::PAGE) as usize);
        (e & cache::MMU_INVALID == 0).then(|| (e & cache::MMU_PAGE_MASK) * cache::PAGE + linear % cache::PAGE)
    }

    /// Direct-boot placement of bytes meant for a cache window: map every
    /// 64 KiB page they touch to the flash page with the same number (an
    /// identity layout, flash offset = window offset), write them to flash
    /// and return the flash range used. Fails if the range is outside the
    /// flash chip.
    pub fn place_in_flash(&mut self, addr: u32, bytes: &[u8]) -> Result<(u32, u32), BusError> {
        let len = bytes.len() as u32;
        if Self::window(addr, len).is_none() {
            return Err(BusError { addr });
        }
        let start = addr & (map::IROM_FLASH.1 - 1);
        let end = start + len;
        if end as usize > self.flash.size() {
            return Err(BusError { addr });
        }
        for n in start / cache::PAGE..end.div_ceil(cache::PAGE) {
            self.cache.map(n as usize, n);
        }
        self.flash.write_raw(start, bytes);
        self.icache_stale = true;
        Ok((start, end))
    }

    /// Back-door write used by loaders: also fills ROM, which the hart
    /// cannot write, and the flash behind a mapped cache window.
    pub fn load(&mut self, addr: u32, bytes: &[u8]) -> Result<(), BusError> {
        self.icache_stale = true;
        if Self::window(addr, bytes.len() as u32).is_some() {
            for (i, b) in bytes.iter().enumerate() {
                let a = addr + i as u32;
                let off = self.mmu_lookup(a).ok_or(BusError { addr: a })?;
                self.flash.write_raw(off, &[*b]);
            }
            return Ok(());
        }
        let (m, off) = self.locate(addr, bytes.len() as u32).ok_or(BusError { addr })?;
        self.mem_mut(m)[off..off + bytes.len()].copy_from_slice(bytes);
        Ok(())
    }

    /// Note that instruction bytes behind the flash windows may have
    /// changed (flash written, MMU remapped, cache enabled, disabled or
    /// invalidated). The hart drops its decode cache before its next fetch.
    pub fn mark_icache_stale(&mut self) {
        self.icache_stale = true;
    }

    /// Read memory without side effects (peripherals excluded). Flash
    /// windows are read through the MMU entries (the range must stay
    /// inside one 64 KiB page).
    pub fn peek(&self, addr: u32, len: usize) -> Option<&[u8]> {
        if Self::window(addr, len as u32).is_some() {
            let off = self.mmu_lookup(addr)? as usize;
            let same_page = (addr % cache::PAGE) as usize + len <= cache::PAGE as usize;
            return (same_page && off + len <= self.flash.size()).then(|| &self.flash.bytes()[off..off + len]);
        }
        let (m, off) = self.locate(addr, len as u32)?;
        Some(&self.mem(m)[off..off + len])
    }

    /// Raw slice of internal SRAM (400 KiB), for side-effect-free inspection and sampled heat.
    #[must_use]
    pub fn sram_bytes(&self) -> &[u8] {
        &self.sram
    }

    /// Raw slice of RTC fast memory (8 KiB), for side-effect-free inspection and sampled heat.
    #[must_use]
    pub fn rtc_bytes(&self) -> &[u8] {
        &self.rtc
    }

    /// Debugger poke of a single byte into writable memory (SRAM or RTC fast) while paused.
    ///
    /// # Errors
    /// Returns [`BusError`] if `addr` is outside writable RAM (ROM, flash windows, and peripherals are rejected).
    pub fn poke_memory(&mut self, addr: u32, byte: u8) -> Result<(), BusError> {
        let (m, off) = self.locate(addr, 1).ok_or(BusError { addr })?;
        if !matches!(m, Mem::Sram | Mem::Rtc) {
            return Err(BusError { addr });
        }
        self.mem_mut(m)[off] = byte;
        Ok(())
    }

    /// A read through a cache window, as the hart sees it.
    fn window_read(&self, addr: u32, size: Size, bus: CacheBus) -> Result<u32, CacheFault> {
        let mut bytes = [0u8; 4];
        let n = size.bytes();
        if addr % cache::PAGE + n <= cache::PAGE {
            // One translation for the whole access.
            let base = self.cache.translate(addr, bus)?;
            for (i, b) in bytes.iter_mut().enumerate().take(n as usize) {
                *b = self.flash.byte(base + i as u32);
            }
        } else {
            for (i, b) in bytes.iter_mut().enumerate().take(n as usize) {
                *b = self.flash.byte(self.cache.translate(addr + i as u32, bus)?);
            }
        }
        Ok(get(&bytes, size))
    }

    /// Bytes written to UART0 since the last [`Self::take_uart_tx`].
    pub fn take_uart_tx(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.uart_tx)
    }

    /// Bytes written to UART1 since the last call.
    pub fn take_uart1_tx(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.uart1_tx)
    }

    /// LEDC output changes since the last call, in time order (the pins
    /// they drive are not updated yet; see [`Self::apply_signal`]).
    pub fn take_signal_changes(&mut self) -> Vec<SignalChange> {
        self.ledc.take_changes()
    }

    /// Put an LEDC output change on its GPIO matrix signal.
    pub fn apply_signal(&mut self, c: SignalChange) {
        self.gpio
            .set_output_signal(usize::from(crate::ledc::SIGNAL_BASE + c.channel), c.level);
    }

    /// Record that the circuit watches `pin`, so UART0 times its TX
    /// frames on the line once `U0TXD_OUT` reaches a watched pad.
    pub fn note_linked_pin(&mut self, pin: u8) {
        if usize::from(pin) < crate::gpio::GPIO_COUNT {
            self.linked_pins |= 1 << pin;
        }
        self.refresh_uart0_tx_line();
    }

    /// Time UART0's TX frames on `U0TXD` when GPIO21 (its IO MUX pin) is
    /// watched, as before, or when `U0TXD_OUT` is routed through the GPIO
    /// matrix to any other watched pad. Otherwise the line stays untimed,
    /// so a run that only logs UART0 bytes costs no extra events.
    fn refresh_uart0_tx_line(&mut self) {
        use crate::gpio::{GPIO_COUNT, U0TXD_OUT, U0TXD_PIN};
        if self.uart0.tx_line() {
            return;
        }
        let watched = |pin: usize| self.linked_pins >> pin & 1 != 0;
        let remapped = (0..GPIO_COUNT).any(|pin| watched(pin) && self.gpio.pin_routes_output(pin, U0TXD_OUT));
        if watched(U0TXD_PIN) || remapped {
            self.uart0.set_tx_line(true);
        }
    }

    /// Whether GPIO output state may have changed since the last call.
    pub fn take_pins_dirty(&mut self) -> bool {
        std::mem::take(&mut self.pins_dirty)
    }

    /// Defer loads of the GPIO input registers (`GPIO_IN`, `GPIO_STATUS`,
    /// `GPIO_PCPU_INT`, `GPIO_PCPU_NMI_INT`) made after `horizon`, the time
    /// up to which outside pin levels are known (see
    /// [`slabvolt_cpu_riscv::Bus::defer_load`]). `None` (the default) never
    /// defers: pin levels are whatever was last set.
    pub fn set_input_horizon(&mut self, horizon: Option<SimTime>) {
        self.input_horizon = horizon;
    }

    /// Accesses to peripheral registers that are not modelled, by word
    /// address, with access counts. Useful to see what firmware expects.
    pub fn unmodelled(&self) -> &BTreeMap<u32, u64> {
        &self.unmodelled
    }

    /// Share the set of unmodelled peripheral blocks firmware has accessed
    /// (see [`unmodelled_block_name`]) with `shared`, which then receives
    /// every block recorded so far and every later one.
    pub fn share_unmodelled_blocks(&mut self, shared: &Arc<Mutex<BTreeSet<u32>>>) {
        {
            let mut dst = shared.lock().expect("unmodelled block set");
            dst.extend(
                self.unmodelled_blocks
                    .lock()
                    .expect("unmodelled block set")
                    .iter()
                    .copied(),
            );
        }
        self.unmodelled_blocks = Arc::clone(shared);
    }

    /// Record an access to the unmodelled register `addr`.
    fn note_unmodelled(&mut self, addr: u32) {
        *self.unmodelled.entry(addr).or_default() += 1;
        let block = addr & !(map::BLOCK - 1);
        if unmodelled_block_name(block).is_some() {
            self.unmodelled_blocks
                .lock()
                .expect("unmodelled block set")
                .insert(block);
        }
    }

    /// The current 32-bit value of peripheral word `addr` for a sub-word
    /// read-modify-write, without read side effects: a timed write still
    /// waiting for [`Self::settle`] wins, FIFOs and `RNG_DATA_REG` are not
    /// popped or advanced, and unmodelled registers are not counted again.
    fn periph_rmw_value(&mut self, addr: u32) -> u32 {
        if let Some(&(_, v)) = self.deferred.iter().rev().find(|&&(a, _)| a == addr) {
            return v;
        }
        let block = addr & !(map::BLOCK - 1);
        let off = addr - block;
        let fifo = off == uart::reg::FIFO && (block == map::UART0_BASE || block == map::UART1_BASE);
        if fifo || (block == map::I2C0_BASE && off == crate::i2c::reg::DATA) {
            return 0;
        }
        if block == map::APB_CTRL_BASE && off == rng::DATA {
            return 0;
        }
        if block == map::RMT_BASE && matches!(off, crate::rmt::reg::CH0DATA..=crate::rmt::reg::CH3DATA) {
            return 0;
        }
        if let Some(&v) = self.regs.get(&addr) {
            return v;
        }
        let before = self.unmodelled.len();
        let v = self.periph_read(addr);
        if self.unmodelled.len() != before {
            self.unmodelled.remove(&addr);
        } else if let Some(n) = self.unmodelled.get_mut(&addr) {
            *n -= 1;
            if *n == 0 {
                self.unmodelled.remove(&addr);
            }
        }
        v
    }

    /// Whether `word` is a UART0/UART1 receive register (`FIFO`, `STATUS`,
    /// `INT_RAW`, `INT_ST`) whose UART takes RX from an external pin.
    fn uart_rx_load(&self, word: u32) -> bool {
        use crate::gpio::{U0RXD_IN, U0RXD_PIN, U1RXD_IN};
        let block = word & !(map::BLOCK - 1);
        let off = word - block;
        if !matches!(
            off,
            uart::reg::FIFO | uart::reg::STATUS | uart::reg::INT_RAW | uart::reg::INT_ST
        ) {
            return false;
        }
        let external = |pin: usize| self.gpio.is_external(pin);
        match block {
            map::UART0_BASE => match self.gpio.input_route(U0RXD_IN) {
                Some(Ok(pin)) => external(pin),
                Some(Err(_)) => false,
                None => {
                    let mux = self.gpio.io_mux_read(4 + 4 * U0RXD_PIN as u32).unwrap_or(0);
                    external(U0RXD_PIN)
                        && (mux >> crate::gpio::io_mux::MCU_SEL_SHIFT) & 7 == 0
                        && mux & crate::gpio::io_mux::FUN_IE != 0
                }
            },
            map::UART1_BASE => matches!(self.gpio.input_route(U1RXD_IN), Some(Ok(pin)) if external(pin)),
            _ => false,
        }
    }

    /// Arm the watchdogs the ROM leaves running after a power-on reset into
    /// flash boot (TIMG0 MWDT and RWDT flash boot protection, SWD) at `t`.
    pub fn arm_boot_watchdogs(&mut self, t: SimTime) {
        self.timg[0].arm_boot_protection(t);
        self.rtc_cntl.arm_boot_watchdogs(t);
    }

    /// Reset the peripherals a `kind` reset clears: digital peripherals for
    /// a core or system reset, the RTC watchdogs too for a system reset.
    /// Memories are left alone.
    pub fn reset_peripherals(&mut self, kind: ResetKind) {
        // The core's own CSRs reset with it.
        self.csrs = C3Csrs::new();
        if kind == ResetKind::Cpu {
            return;
        }
        self.sha = Sha::new();
        let tx_line0 = self.uart0.tx_line();
        let tx_line1 = self.uart1.tx_line();
        self.uart0 = Uart::new();
        self.uart0.set_tx_line(tx_line0);
        self.gpio.reset();
        self.cache = Cache::new();
        self.icache_stale = true;
        self.spi = [SpiMem::new(), SpiMem::new()];
        self.system = System::new();
        self.systimer = Systimer::new();
        self.timg = [Timg::new(), Timg::new()];
        self.intmatrix = IntMatrix::new();
        // With the GPIO matrix (its signal levels are cleared too).
        self.ledc = Ledc::new();
        self.rmt.reset();
        self.gdma.reset();
        self.i2c.reset();
        self.spi2 = Gpspi2::new();
        self.uart1 = Uart::new();
        self.uart1.set_tx_line(tx_line1);
        self.uart1_tx.clear();
        self.sync_i2c_signals();
        self.saradc.reset();
        self.deferred.clear();
        self.pins_dirty = true;
        if kind == ResetKind::System {
            self.rtc_cntl = RtcCntl::new();
        }
    }

    /// Earliest time at which a timer or watchdog needs [`Self::settle`].
    pub fn next_event(&self) -> Option<SimTime> {
        [
            self.systimer.next_event(),
            self.timg[0].next_event(),
            self.timg[1].next_event(),
            self.rtc_cntl.next_event(),
            self.ledc.next_event(),
            self.rmt.next_event(),
            self.i2c.next_event(),
            self.saradc.next_event(),
            self.uart0.next_event(uart::APB_HZ),
            self.uart1.next_event(uart::APB_HZ),
            self.spi2.next_event(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn advance(&mut self, now: SimTime) -> Option<WatchdogReset> {
        self.systimer.advance(now);
        self.ledc.advance(now);
        let lim = self.i2c_limit(now);
        self.route_rmt_inputs(lim);
        self.rmt.advance(now);
        self.route_i2c_inputs(lim);
        self.i2c.advance(lim);
        self.saradc.advance(now);
        self.route_uart_inputs(now);
        self.uart0.advance(now, uart::APB_HZ);
        self.uart1.advance(now, uart::APB_HZ);
        self.gdma.service_m2m(&mut self.sram);
        if self.spi2.has_pending_master() {
            if self.gpio.signal_is_routed_out(crate::gpio::FSPICLK_OUT)
                || self.gpio.signal_is_routed_out(crate::gpio::FSPID_OUT)
            {
                self.spi2.start_pin_master(now);
            } else {
                self.spi2.complete_pending_master(now);
            }
        }
        self.route_spi_inputs();
        self.spi2.advance(lim);
        if self.spi2.dma_rx_enabled() && self.spi2.has_dma_rx() && self.gdma.has_peripheral_rx(crate::gdma::peri::SPI2)
        {
            let rx = self.spi2.take_dma_rx();
            let _ = self
                .gdma
                .push_peripheral_rx(crate::gdma::peri::SPI2, &rx, &mut self.sram);
        }
        let mut resets = Vec::new();
        for (g, timg) in (0u8..).zip(&mut self.timg) {
            if let Some((at, kind)) = timg.advance(now) {
                resets.push(WatchdogReset {
                    at,
                    kind,
                    source: ResetSource::Mwdt(g),
                });
            }
        }
        if let Some((at, kind, which)) = self.rtc_cntl.advance(now) {
            let source = match which {
                RtcWatchdog::Rwdt => ResetSource::Rwdt,
                RtcWatchdog::Swd => ResetSource::Swd,
            };
            resets.push(WatchdogReset { at, kind, source });
        }
        resets.into_iter().min_by_key(|r| (r.at, std::cmp::Reverse(r.kind)))
    }

    /// Bring timers and watchdogs up to `now`, apply the writes made by
    /// the last instruction (at `now`) and update the interrupt sources.
    /// Returns a watchdog reset if one is due; the caller performs it.
    pub fn settle(&mut self, now: SimTime) -> Option<WatchdogReset> {
        let mut reset = self.advance(now);
        if reset.is_none() {
            for (addr, v) in std::mem::take(&mut self.deferred) {
                let block = addr & !(map::BLOCK - 1);
                let off = addr - block;
                match block {
                    map::SYSTIMER_BASE => self.systimer.write(off, v, now),
                    map::TIMG0_BASE => self.timg[0].write(off, v, now),
                    map::TIMG1_BASE => self.timg[1].write(off, v, now),
                    map::RTC_CNTL_BASE => self.rtc_cntl.write(off, v, now),
                    map::LEDC_BASE => self.ledc.write(off, v, now),
                    map::RMT_BASE => self.rmt.write(off, v, now),
                    map::I2C0_BASE => self.i2c.write(off, v, now),
                    map::SPI2_BASE => {
                        if off == crate::spi::reg::CMD
                            && (v & crate::spi::bits::CMD_USR) != 0
                            && self.spi2.dma_tx_enabled()
                            && let Some(tx) = self.gdma.pull_peripheral_tx(crate::gdma::peri::SPI2, &mut self.sram)
                        {
                            self.spi2.load_dma_tx(tx);
                        }
                        self.spi2.write(off, v)
                    }
                    map::APB_SARADC_BASE => self.saradc.write(off, v, now),
                    _ => None,
                };
            }
            reset = self.advance(now);
        }
        self.deferred.clear();
        self.update_sources();
        reset
    }

    fn update_sources(&mut self) {
        let st = |bit: u32, src: u8| u64::from(bit != 0) << src;
        let (g0, g1) = (self.timg[0].int_status(), self.timg[1].int_status());
        let (gpio_cpu, gpio_nmi) = self.gpio.irq();
        let levels = (u64::from(self.systimer.int_status()) << source::SYSTIMER_TARGET0)
            | st(g0 & 1, source::TG0_T0)
            | st(g0 & 2, source::TG0_WDT)
            | st(g1 & 1, source::TG1_T0)
            | st(g1 & 2, source::TG1_WDT)
            | st(u32::from(self.rtc_cntl.irq()), source::RTC_CORE)
            | st(u32::from(self.ledc.irq()), source::LEDC)
            | st(u32::from(self.rmt.irq()), source::RMT)
            | st(u32::from(self.gdma.irq(0)), source::DMA_CH0)
            | st(u32::from(self.gdma.irq(1)), source::DMA_CH1)
            | st(u32::from(self.gdma.irq(2)), source::DMA_CH2)
            | st(u32::from(self.i2c.irq()), source::I2C_EXT0)
            | st(u32::from(self.saradc.irq()), source::APB_ADC)
            | st(u32::from(gpio_cpu), source::GPIO)
            | st(u32::from(gpio_nmi), source::GPIO_NMI)
            | st(u32::from(self.uart0.irq()), source::UART0)
            | st(u32::from(self.uart1.irq()), source::UART1)
            | st(u32::from(self.spi2.irq()), source::SPI2)
            | st(u32::from(self.system.from_cpu_irq() & 1), source::FROM_CPU_INTR0)
            | st(u32::from((self.system.from_cpu_irq() >> 1) & 1), source::FROM_CPU_INTR1)
            | st(u32::from((self.system.from_cpu_irq() >> 2) & 1), source::FROM_CPU_INTR2)
            | st(u32::from((self.system.from_cpu_irq() >> 3) & 1), source::FROM_CPU_INTR3);
        self.intmatrix.set_sources(levels);
    }

    /// Update the interrupt sources after a pin input changed outside an
    /// instruction (see [`Gpio::set_input`]).
    pub fn inputs_changed(&mut self) {
        self.update_sources();
    }

    /// How far I2C0 may run at hart time `now`: line levels from outside
    /// are known up to the input horizon.
    fn i2c_limit(&self, now: SimTime) -> SimTime {
        self.input_horizon.map_or(now, |h| h.min(now))
    }

    /// Whether I2C0 has work due at or before `now` that waits for line
    /// levels beyond the input horizon (the hart must not run past it).
    pub fn i2c_blocked(&self, now: SimTime) -> bool {
        let lim = self.i2c_limit(now);
        self.i2c.next_event().is_some_and(|t| t <= now && t > lim)
            || self.spi2.next_event().is_some_and(|t| t <= now && t > lim)
    }

    /// Route external or loopback RMT RX input pin levels at `t`.
    pub fn route_rmt_inputs(&mut self, t: SimTime) {
        if let Some(level) = self.gpio.peripheral_input(crate::gpio::RMT_SIG_IN0) {
            self.rmt.set_rx_input(0, level, t);
        }
        if let Some(level) = self.gpio.peripheral_input(crate::gpio::RMT_SIG_IN1) {
            self.rmt.set_rx_input(1, level, t);
        }
    }

    fn route_spi_inputs(&mut self) {
        let miso = self.gpio.peripheral_input(crate::gpio::FSPIQ_IN).unwrap_or(true);
        self.spi2.set_miso_input(miso);
    }

    /// Tell I2C0 where its SCL and SDA inputs come from (a linked pin, a
    /// GPIO matrix constant, or its own output) and their levels at `t`.
    fn route_i2c_inputs(&mut self, t: SimTime) {
        for line in [Line::Scl, Line::Sda] {
            let sig = line.signal();
            match self.gpio.input_route(sig) {
                Some(Ok(pin)) if self.gpio.is_external(pin) => {
                    self.i2c.set_loopback(line, false, t);
                    let level = self.gpio.peripheral_input(sig).unwrap_or(true);
                    self.i2c.set_input(line, level, t);
                }
                Some(Err(level)) => {
                    self.i2c.set_loopback(line, false, t);
                    self.i2c.set_input(line, level, t);
                }
                _ => self.i2c.set_loopback(line, true, t),
            }
        }
    }

    /// A pad level from outside changes at `at` (before it is applied):
    /// bring I2C0 up to `at` with the old levels.
    pub fn before_pin_input(&mut self, at: SimTime) {
        self.route_rmt_inputs(at);
        self.rmt.advance(at);
        self.route_i2c_inputs(at);
        self.i2c.advance(at);
        self.route_spi_inputs();
        self.spi2.advance(at);
    }

    /// After a pad level from outside changed at `at`: hand RMT, I2C0, GPSPI2,
    /// and UART0/UART1 their new input levels.
    pub fn after_pin_input(&mut self, at: SimTime) {
        self.route_rmt_inputs(at);
        self.route_i2c_inputs(at);
        self.route_spi_inputs();
        self.route_uart_inputs(at);
    }

    /// I2C0 output changes since the last call, in time order.
    pub fn take_i2c_changes(&mut self) -> Vec<crate::i2c::SignalChange> {
        self.i2c.take_changes()
    }

    /// Interrupt lines for the hart: the controller's winning interrupt.
    pub fn cpu_lines(&self) -> u32 {
        self.intmatrix.cpu_lines()
    }

    /// Whether a write to `block + off` must wait for the hart's time.
    fn timed_reg(block: u32, off: u32) -> bool {
        match block {
            map::SYSTIMER_BASE => Systimer::is_reg(off),
            map::TIMG0_BASE | map::TIMG1_BASE => Timg::is_reg(off),
            map::RTC_CNTL_BASE => RtcCntl::is_reg(off),
            map::LEDC_BASE => Ledc::is_reg(off),
            map::RMT_BASE => Rmt::is_reg(off),
            map::I2C0_BASE => I2c::is_reg(off),
            map::SPI2_BASE => crate::spi::Gpspi2::is_reg(off),
            map::APB_SARADC_BASE => SarAdc::is_reg(off),
            _ => false,
        }
    }

    fn periph_read(&mut self, addr: u32) -> u32 {
        let block = addr & !(map::BLOCK - 1);
        let off = addr - block;
        let v = match block {
            map::GPIO_BASE if off == GPIO_STRAP => Some(self.strapping),
            map::GPIO_BASE => self.gpio.read(off),
            map::RTC_CNTL_BASE if off >= map::EFUSE_OFFSET => self.efuse.read(off - map::EFUSE_OFFSET),
            map::RTC_CNTL_BASE if self.rtc_cntl.read_static(off).is_some() => self.rtc_cntl.read_static(off),
            map::USB_SERIAL_JTAG_BASE => self.usb_serial.read(off),
            map::APB_CTRL_BASE if off == rng::DATA => Some(self.rng.next_word()),
            map::SHA_BASE => self.sha.read(off),
            map::IO_MUX_BASE => self.gpio.io_mux_read(off),
            map::SYSTIMER_BASE => self.systimer.read(off),
            map::TIMG0_BASE => self.timg[0].read(off),
            map::TIMG1_BASE => self.timg[1].read(off),
            map::RTC_CNTL_BASE => self.rtc_cntl.read(off),
            map::LEDC_BASE => self.ledc.read(off),
            map::RMT_BASE => self.rmt.read(off),
            map::GDMA_BASE => self.gdma.read(off),
            map::I2C0_BASE if off == crate::i2c::reg::DATA => Some(self.i2c.pop_data()),
            map::I2C0_BASE => self.i2c.read(off),
            map::SPI2_BASE => self.spi2.read(off),
            map::APB_SARADC_BASE => self.saradc.read(off),
            map::INTERRUPT_BASE => self.intmatrix.read(off),
            map::SYSTEM_BASE => self.system.read(off),
            map::SPI0_BASE => self.spi[0].read(off),
            map::SPI1_BASE => self.spi[1].read(off),
            map::EXTMEM_BASE => self.cache.read(off),
            map::MMU_TABLE_BASE => self.cache.mmu_read(off),
            map::UART0_BASE if off == uart::reg::FIFO => Some(u32::from(self.uart0.pop_rx())),
            map::UART0_BASE => self.uart0.read(off),
            map::UART1_BASE if off == uart::reg::FIFO => Some(u32::from(self.uart1.pop_rx())),
            map::UART1_BASE => self.uart1.read(off),
            _ => None,
        };
        v.unwrap_or_else(|| {
            self.note_unmodelled(addr);
            self.regs.get(&addr).copied().unwrap_or(0)
        })
    }

    fn periph_write(&mut self, addr: u32, v: u32) {
        let block = addr & !(map::BLOCK - 1);
        let off = addr - block;
        if block == map::SYSTEM_BASE && off == PERIP_RST_EN0 && v & PERIP_RST_I2C_EXT0 != 0 {
            // SYSTEM_I2C_EXT0_RST: esp-hal's FSM reset on the C3.
            self.i2c.reset();
            // The reset releases SCL and SDA: put that on the GPIO matrix
            // now, or a line held low stays low in the circuit. The
            // release is stamped at the current time through
            // `pins_dirty`; the controller would time-stamp it with its
            // own last event, which can be well in the past.
            let _ = self.i2c.take_changes();
            self.sync_i2c_signals();
            self.pins_dirty = true;
        }
        if block == map::SYSTEM_BASE && off == PERIP_RST_EN0 && v & PERIP_RST_RMT != 0 {
            self.rmt.reset();
            self.gpio.set_output_signal(crate::gpio::RMT_SIG_OUT0, false);
            self.gpio.set_output_signal(crate::gpio::RMT_SIG_OUT1, false);
            self.pins_dirty = true;
        }
        if block == map::SYSTEM_BASE && off == PERIP_RST_EN1 && v & PERIP_RST_DMA != 0 {
            self.gdma.reset();
        }
        let handled = match block {
            map::GPIO_BASE if off == GPIO_STRAP => Some(()),
            map::GPIO_BASE => self.gpio.write(off, v).map(|()| {
                self.pins_dirty = true;
                if self.gpio.signal_is_routed_out(crate::gpio::U1TXD_OUT) {
                    self.uart1.set_tx_line(true);
                }
                self.refresh_uart0_tx_line();
            }),
            map::RTC_CNTL_BASE if off >= map::EFUSE_OFFSET => self.efuse.write(off - map::EFUSE_OFFSET, v),
            map::USB_SERIAL_JTAG_BASE => self.usb_serial.write(off, v),
            map::SHA_BASE => self.sha.write(off, v),
            map::IO_MUX_BASE => self.gpio.io_mux_write(off, v).map(|()| {
                self.pins_dirty = true;
                self.refresh_uart0_tx_line();
            }),
            map::SYSTIMER_BASE
            | map::TIMG0_BASE
            | map::TIMG1_BASE
            | map::RTC_CNTL_BASE
            | map::LEDC_BASE
            | map::RMT_BASE
            | map::I2C0_BASE
            | map::SPI2_BASE
            | map::APB_SARADC_BASE
                if Self::timed_reg(block, off) =>
            {
                self.deferred.push((addr, v));
                Some(())
            }
            map::RTC_CNTL_BASE if self.rtc_cntl.write_static(off, v).is_some() => Some(()),
            map::INTERRUPT_BASE => self.intmatrix.write(off, v),
            map::SYSTEM_BASE => self.system.write(off, v),
            map::SPI0_BASE | map::SPI1_BASE => {
                let i = usize::from(block == map::SPI1_BASE);
                let written = self.spi[i].write(off, v, &mut self.flash);
                // A flash command may have programmed or erased code.
                self.icache_stale = true;
                written
            }
            map::EXTMEM_BASE => {
                let written = self.cache.write(off, v);
                if matches!(
                    off,
                    cache::reg::ICACHE_CTRL | cache::reg::ICACHE_CTRL1 | cache::reg::ICACHE_SYNC_CTRL
                ) {
                    self.icache_stale = true;
                }
                written
            }
            map::MMU_TABLE_BASE => {
                let written = self.cache.mmu_write(off, v);
                self.icache_stale = true;
                written
            }
            map::UART0_BASE if off == uart::reg::FIFO => {
                self.uart_tx.push(v as u8);
                Some(())
            }
            map::SPI2_BASE => self.spi2.write(off, v),
            map::GDMA_BASE => self.gdma.write(off, v),
            map::UART0_BASE => self.uart0.write(off, v),
            map::UART1_BASE if off == uart::reg::FIFO => {
                self.uart1_tx.push(v as u8);
                Some(())
            }
            map::UART1_BASE => self.uart1.write(off, v),
            _ => None,
        };
        if handled.is_none() {
            self.note_unmodelled(addr);
            self.regs.insert(addr, v);
        }
    }
}

fn get(bytes: &[u8], size: Size) -> u32 {
    match size {
        Size::Byte => u32::from(bytes[0]),
        Size::Half => u32::from(u16::from_le_bytes([bytes[0], bytes[1]])),
        Size::Word => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
    }
}

impl SocBus {
    /// Read `size` bytes at `addr` as a debugger: the same value the hart
    /// would read, but without side effects. FIFO reads (`UART_FIFO`,
    /// I2C `DATA`) do not pop, `RNG_DATA_REG` does not advance, unmodelled
    /// registers are not counted, and no peripheral sync is requested.
    pub fn debug_read(&self, addr: u32, size: Size) -> Result<u32, BusError> {
        let n = size.bytes();
        if within(map::PERIPHERALS, addr, n) {
            let word = self.periph_peek(addr & !3);
            let shift = 8 * (addr & 3);
            return Ok(match size {
                Size::Byte => (word >> shift) & 0xff,
                Size::Half => (word >> shift) & 0xffff,
                Size::Word => word,
            });
        }
        if let Some(bus) = Self::window(addr, n) {
            return self.window_read(addr, size, bus).map_err(|_| BusError { addr });
        }
        let (m, off) = self.locate(addr, n).ok_or(BusError { addr })?;
        Ok(get(&self.mem(m)[off..], size))
    }

    /// [`Self::periph_read`] without side effects.
    fn periph_peek(&self, addr: u32) -> u32 {
        let block = addr & !(map::BLOCK - 1);
        let off = addr - block;
        let v = match block {
            map::GPIO_BASE if off == GPIO_STRAP => Some(self.strapping),
            map::GPIO_BASE => self.gpio.read(off),
            map::RTC_CNTL_BASE if off >= map::EFUSE_OFFSET => self.efuse.read(off - map::EFUSE_OFFSET),
            map::RTC_CNTL_BASE if self.rtc_cntl.read_static(off).is_some() => self.rtc_cntl.read_static(off),
            map::USB_SERIAL_JTAG_BASE => self.usb_serial.read(off),
            map::APB_CTRL_BASE if off == rng::DATA => Some(self.rng.peek_word()),
            map::SHA_BASE => self.sha.read(off),
            map::IO_MUX_BASE => self.gpio.io_mux_read(off),
            map::SYSTIMER_BASE => self.systimer.read(off),
            map::TIMG0_BASE => self.timg[0].read(off),
            map::TIMG1_BASE => self.timg[1].read(off),
            map::RTC_CNTL_BASE => self.rtc_cntl.read(off),
            map::LEDC_BASE => self.ledc.read(off),
            map::RMT_BASE => self.rmt.peek(off),
            map::GDMA_BASE => self.gdma.read(off),
            map::I2C0_BASE if off == crate::i2c::reg::DATA => Some(self.i2c.peek_data()),
            map::I2C0_BASE => self.i2c.peek(off),
            map::SPI2_BASE => self.spi2.read(off),
            map::APB_SARADC_BASE => self.saradc.read(off),
            map::INTERRUPT_BASE => self.intmatrix.read(off),
            map::SYSTEM_BASE => self.system.read(off),
            map::SPI0_BASE => self.spi[0].read(off),
            map::SPI1_BASE => self.spi[1].read(off),
            map::EXTMEM_BASE => self.cache.read(off),
            map::MMU_TABLE_BASE => self.cache.mmu_read(off),
            map::UART0_BASE if off == uart::reg::FIFO => Some(u32::from(self.uart0.peek_rx())),
            map::UART0_BASE => self.uart0.read(off),
            map::UART1_BASE if off == uart::reg::FIFO => Some(u32::from(self.uart1.peek_rx())),
            map::UART1_BASE => self.uart1.read(off),
            _ => None,
        };
        v.unwrap_or_else(|| self.regs.get(&addr).copied().unwrap_or(0))
    }
}

impl Bus for SocBus {
    fn read(&mut self, addr: u32, size: Size, kind: AccessKind) -> Result<u32, BusError> {
        let n = size.bytes();
        if within(map::PERIPHERALS, addr, n) {
            if kind == AccessKind::Fetch {
                return Err(BusError { addr });
            }
            self.sync = true;
            let word = self.periph_read(addr & !3);
            let shift = 8 * (addr & 3);
            return Ok(match size {
                Size::Byte => (word >> shift) & 0xff,
                Size::Half => (word >> shift) & 0xffff,
                Size::Word => word,
            });
        }
        if let Some(bus) = Self::window(addr, n) {
            if kind == AccessKind::Fetch && bus == CacheBus::DBus {
                return Err(BusError { addr });
            }
            return self.window_read(addr, size, bus).map_err(|_| BusError { addr });
        }
        let (m, off) = self.locate(addr, n).ok_or(BusError { addr })?;
        if kind == AccessKind::Fetch && m == Mem::RomD {
            return Err(BusError { addr });
        }
        if kind == AccessKind::Fetch && m == Mem::Sram && within(map::DRAM, addr, n) {
            return Err(BusError { addr });
        }
        Ok(get(&self.mem(m)[off..], size))
    }

    fn write(&mut self, addr: u32, size: Size, value: u32, _kind: AccessKind) -> Result<(), BusError> {
        let n = size.bytes();
        if within(map::PERIPHERALS, addr, n) {
            self.sync = true;
            let word = addr & !3;
            let shift = 8 * (addr & 3);
            let v = if size == Size::Word {
                value
            } else {
                // Narrow stores change only their own lanes: merge them
                // into the current word, unless reading the register would
                // pop a FIFO or writing back its bits would repeat an action.
                let mask = match size {
                    Size::Byte => 0xff,
                    _ => 0xffff,
                } << shift;
                let block = word & !(map::BLOCK - 1);
                let old = if subword_write_without_read(block, word - block) {
                    0
                } else {
                    self.periph_rmw_value(word)
                };
                (old & !mask) | ((value << shift) & mask)
            };
            self.periph_write(word, v);
            return Ok(());
        }
        let (m, off) = self.locate(addr, n).ok_or(BusError { addr })?;
        if !matches!(m, Mem::Sram | Mem::Rtc) {
            return Err(BusError { addr });
        }
        self.mem_mut(m)[off..off + n as usize].copy_from_slice(&value.to_le_bytes()[..n as usize]);
        Ok(())
    }

    fn defer_load(&mut self, addr: u32, now: SimTime) -> bool {
        use crate::gpio::reg;
        let word = addr & !3;
        let ahead = self.input_horizon.is_some_and(|h| now > h);
        let gpio_input = word
            .checked_sub(map::GPIO_BASE)
            .is_some_and(|off| matches!(off, reg::IN | reg::STATUS | reg::PCPU_INT | reg::PCPU_NMI_INT));
        // I2C0's state depends on line levels while it runs.
        let i2c = word & !(map::BLOCK - 1) == map::I2C0_BASE && self.i2c.active();
        let spi = word & !(map::BLOCK - 1) == map::SPI2_BASE && self.spi2.active();
        let rmt_rx = word & !(map::BLOCK - 1) == map::RMT_BASE && self.rmt.rx_active();
        let uart_rx = self.uart_rx_load(word);
        if ahead && (gpio_input || i2c || spi || rmt_rx || uart_rx) {
            return true;
        }
        if uart_rx {
            // Inputs are known up to `now`: bring the UART up to the load's
            // time so a byte whose frame has finished is already in the FIFO.
            self.route_uart_inputs(now);
            self.uart0.advance(now, uart::APB_HZ);
            self.uart1.advance(now, uart::APB_HZ);
        }
        false
    }

    fn take_sync_request(&mut self) -> bool {
        std::mem::take(&mut self.sync)
    }

    fn take_icache_invalidate(&mut self) -> bool {
        std::mem::take(&mut self.icache_stale)
    }

    fn csr_cycles(&mut self, cycles: u64) {
        self.csrs.set_cycles(cycles);
    }

    fn csr_read(&mut self, csr: u16) -> Option<u32> {
        self.csrs.read(csr)
    }

    fn csr_write(&mut self, csr: u16, value: u32) -> bool {
        self.csrs.write(csr, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iram_and_dram_alias_the_same_sram() {
        let mut b = SocBus::new();
        b.write(0x3fc8_0000, Size::Word, 0xdead_beef, AccessKind::Store)
            .unwrap();
        assert_eq!(b.read(0x4038_0000, Size::Word, AccessKind::Fetch), Ok(0xdead_beef));
        assert_eq!(b.read(0x4038_0002, Size::Half, AccessKind::Load), Ok(0xdead));
        assert_eq!(b.read(0x3fc8_0000, Size::Byte, AccessKind::Load), Ok(0xef));
        assert!(
            b.read(0x3fc8_0000, Size::Word, AccessKind::Fetch).is_err(),
            "DRAM is not executable"
        );
        // Top of SRAM.
        b.write(0x3fcd_fffc, Size::Word, 7, AccessKind::Store).unwrap();
        assert!(b.write(0x3fce_0000, Size::Word, 7, AccessKind::Store).is_err());
    }

    #[test]
    fn flash_and_rom_are_read_only_to_the_hart() {
        let mut b = SocBus::new();
        assert!(b.load(0x4200_0020, &[0x13, 0, 0, 0]).is_err(), "page not mapped yet");
        b.place_in_flash(0x4200_0020, &[0x13, 0, 0, 0]).unwrap();
        b.place_in_flash(0x3c01_0020, &[1, 2, 3, 4]).unwrap();
        b.cache.enable();
        assert_eq!(b.read(0x4200_0020, Size::Word, AccessKind::Fetch), Ok(0x13));
        assert_eq!(b.read(0x3c01_0020, Size::Word, AccessKind::Load), Ok(0x0403_0201));
        b.load(0x3c01_0020, &[5]).unwrap();
        assert_eq!(b.flash.byte(0x1_0020), 5, "loads go through the MMU to flash");
        assert!(b.write(0x4200_0020, Size::Word, 0, AccessKind::Store).is_err());
        assert!(b.write(0x4000_0000, Size::Word, 0, AccessKind::Store).is_err());
        assert!(b.read(0x3c01_0020, Size::Word, AccessKind::Fetch).is_err());
        // ROM1 through the data bus.
        b.load(0x4004_0000, &[9, 0, 0, 0]).unwrap();
        assert_eq!(b.read(0x3ff0_0000, Size::Word, AccessKind::Load), Ok(9));
        assert!(b.read(0x2000_0000, Size::Word, AccessKind::Load).is_err(), "unmapped");
    }

    #[test]
    fn flash_windows_read_through_the_mmu_registers() {
        let mut b = SocBus::new();
        b.flash.write_raw(0x3_0000, &[0xaa, 0xbb, 0xcc, 0xdd]);
        b.flash.write_raw(0x5_fffe, &[0x11, 0x22]);
        b.flash.write_raw(0x7_0000, &[0x33, 0x44]);
        assert!(
            b.read(0x4200_0000, Size::Word, AccessKind::Fetch).is_err(),
            "cache off at reset"
        );
        // What a bootloader does: map pages, enable the cache, open both buses.
        let st = |b: &mut SocBus, a: u32, v: u32| b.write(a, Size::Word, v, AccessKind::Store).unwrap();
        st(&mut b, 0x600c_5000, 3); // entry 0 -> flash page 3
        st(&mut b, 0x600c_5000 + 4 * 0x22, 5); // entry 0x22 -> page 5
        st(&mut b, 0x600c_5000 + 4 * 0x23, 7); // entry 0x23 -> page 7
        st(&mut b, 0x600c_4000, 1);
        st(&mut b, 0x600c_4004, 0);
        assert_eq!(b.read(0x4200_0000, Size::Word, AccessKind::Fetch), Ok(0xddcc_bbaa));
        assert_eq!(
            b.read(0x3c00_0002, Size::Half, AccessKind::Load),
            Ok(0xddcc),
            "same entry on DBus"
        );
        // A fetch straddling two pages is translated byte by byte.
        assert_eq!(b.read(0x4222_fffe, Size::Word, AccessKind::Fetch), Ok(0x4433_2211));
        assert_eq!(b.read(0x600c_5000 + 4 * 0x22, Size::Word, AccessKind::Load), Ok(5));
        assert_eq!(b.peek(0x3c00_0000, 2), Some(&[0xaa, 0xbb][..]));
        // Invalidating the entry makes the page inaccessible.
        st(&mut b, 0x600c_5000, 0x100);
        assert!(b.read(0x3c00_0000, Size::Word, AccessKind::Load).is_err());
        // Shut DBus only.
        st(&mut b, 0x600c_4004, 0b10);
        assert!(b.read(0x3c22_0000, Size::Word, AccessKind::Load).is_err());
        assert!(b.read(0x4222_0000, Size::Word, AccessKind::Fetch).is_ok());
        assert!(b.unmodelled().is_empty());
    }

    #[test]
    fn spi1_reads_the_flash_chip() {
        let mut b = SocBus::new();
        b.flash.write_raw(0x8000, &[0xaa, 0x50, 0x00, 0x00]);
        let st = |b: &mut SocBus, a: u32, v: u32| b.write(a, Size::Word, v, AccessKind::Store).unwrap();
        st(&mut b, 0x6000_2004, 0x8000);
        st(&mut b, 0x6000_2028, 31);
        st(&mut b, 0x6000_2000, 1 << 31);
        assert_eq!(b.read(0x6000_2000, Size::Word, AccessKind::Load), Ok(0));
        assert_eq!(b.read(0x6000_2058, Size::Word, AccessKind::Load), Ok(0x50aa));
        st(&mut b, 0x6000_2000, 1 << 28);
        assert_eq!(
            b.read(0x6000_2058, Size::Word, AccessKind::Load),
            Ok(0x16_40c8),
            "JEDEC ID"
        );
        assert!(b.unmodelled().is_empty());
    }

    #[test]
    fn peripheral_access_requests_sync_and_reaches_gpio() {
        let mut b = SocBus::new();
        assert!(!b.take_sync_request());
        b.write(0x6000_4024, Size::Word, 1 << 2, AccessKind::Store).unwrap();
        b.write(0x6000_4008, Size::Word, 1 << 2, AccessKind::Store).unwrap();
        assert!(b.take_sync_request());
        assert!(!b.take_sync_request(), "taken once");
        assert!(b.take_pins_dirty());
        assert_eq!(b.gpio.pin_out(2).level, Some(true));
        assert_eq!(b.read(0x6000_4004, Size::Word, AccessKind::Load), Ok(1 << 2));
        assert!(b.read(0x6000_4004, Size::Word, AccessKind::Fetch).is_err());
    }

    #[test]
    fn uart_fifo_and_unmodelled_registers() {
        let mut b = SocBus::new();
        for c in b"hi" {
            b.write(0x6000_0000, Size::Word, u32::from(*c), AccessKind::Store)
                .unwrap();
        }
        assert_eq!(b.take_uart_tx(), b"hi");
        // RTC_CNTL_OPTIONS0: not modelled, reads back.
        b.write(0x6000_8000, Size::Word, 0x1c00_a000, AccessKind::Store)
            .unwrap();
        assert_eq!(b.read(0x6000_8000, Size::Word, AccessKind::Load), Ok(0x1c00_a000));
        assert_eq!(b.unmodelled().get(&0x6000_8000), Some(&2));
    }

    #[test]
    fn uart_rx_fifo_readable_from_bus() {
        let mut b = SocBus::new();
        b.uart0.push_rx(b"x");
        let status = b.read(0x6000_001c, Size::Word, AccessKind::Load).unwrap();
        assert_eq!(status & 0x3ff, 1);
        assert_eq!(
            b.read(0x6000_0000, Size::Word, AccessKind::Load).unwrap() & 0xff,
            u32::from(b'x')
        );
        assert_eq!(b.read(0x6000_001c, Size::Word, AccessKind::Load).unwrap() & 0x3ff, 0);
    }

    #[test]
    fn uart_rx_arrives_at_baud_and_raises_the_matrix_source() {
        let mut b = SocBus::new();
        // 115 200 baud, 8N1: one frame is 10 / 115200 s.
        b.uart0.write(uart::reg::CLK_CONF, 0x0370_0000).unwrap();
        b.uart0.write(uart::reg::CLKDIV, 3 << 20 | 347).unwrap();
        b.uart0.write(uart::reg::CONF1, 0).unwrap(); // full when count > 0
        b.uart0.write(uart::reg::INT_ENA, uart::RXFIFO_FULL).unwrap();
        // Route UART0 (source 21) to CPU line 4, priority 2, enable it.
        b.write(0x600c_2000 + 4 * 21, Size::Word, 4, AccessKind::Store).unwrap();
        b.write(0x600c_2114 + 4 * 4, Size::Word, 2, AccessKind::Store).unwrap();
        b.write(0x600c_2104, Size::Word, 1 << 4, AccessKind::Store).unwrap();

        let frame = b.uart0.frame_time(uart::APB_HZ).unwrap();
        b.uart0.queue_rx(SimTime::ZERO, b"Hi", uart::APB_HZ);
        b.settle(SimTime::from_us(1));
        assert_eq!(b.uart0.read(uart::reg::STATUS).unwrap() & 0x3ff, 0);
        assert_eq!(b.cpu_lines(), 0);
        b.settle(frame);
        assert_eq!(b.uart0.read(uart::reg::STATUS).unwrap() & 0x3ff, 1);
        assert_eq!(b.cpu_lines(), 1 << 4, "UART0 RXFIFO_FULL should reach the CPU");
        b.settle(frame.saturating_add(frame));
        assert_eq!(b.uart0.read(uart::reg::STATUS).unwrap() & 0x3ff, 2);
    }

    #[test]
    fn timed_writes_apply_at_settle_and_raise_interrupts() {
        let mut b = SocBus::new();
        let t = SimTime::from_us(10);
        // Route SYSTIMER_TARGET0 to CPU interrupt 3, priority 2.
        b.write(0x600c_2000 + 4 * 37, Size::Word, 3, AccessKind::Store).unwrap();
        b.write(0x600c_2114 + 4 * 3, Size::Word, 2, AccessKind::Store).unwrap();
        b.write(0x600c_2104, Size::Word, 1 << 3, AccessKind::Store).unwrap();
        // Comparator 0: target 16 ticks after 10 µs (11 µs).
        b.write(0x6002_3020, Size::Word, 176, AccessKind::Store).unwrap();
        assert_eq!(b.systimer.read(0x20), Some(0), "deferred until settle");
        assert_eq!(b.settle(t), None);
        assert_eq!(b.systimer.read(0x20), Some(176));
        for (off, v) in [(0x50, 1), (0x64, 1), (0x00, 0x4600_0000 | 1 << 24)] {
            b.write(0x6002_3000 + off, Size::Word, v, AccessKind::Store).unwrap();
            b.settle(t);
        }
        assert_eq!(b.next_event(), Some(SimTime::from_us(11)));
        assert_eq!(b.cpu_lines(), 0);
        b.settle(SimTime::from_us(11));
        assert_eq!(b.cpu_lines(), 1 << 3);
        assert_eq!(b.read(0x600c_20fc, Size::Word, AccessKind::Load), Ok(1 << (37 - 32)));
        // ISR clears the interrupt.
        b.write(0x6002_306c, Size::Word, 1, AccessKind::Store).unwrap();
        b.settle(SimTime::from_us(12));
        assert_eq!(b.cpu_lines(), 0);
        assert!(b.unmodelled().is_empty());
    }

    #[test]
    fn watchdog_resets_are_reported_and_clear_peripherals() {
        let mut b = SocBus::new();
        b.arm_boot_watchdogs(SimTime::ZERO);
        assert_eq!(b.next_event(), Some(SimTime::from_ms(325)));
        let r = b.settle(SimTime::from_ms(400)).unwrap();
        assert_eq!(r.source, ResetSource::Mwdt(0));
        assert_eq!(r.kind, ResetKind::System);
        assert_eq!(r.at, SimTime::from_ms(325));
        b.write(0x6000_4024, Size::Word, 1 << 2, AccessKind::Store).unwrap();
        b.reset_peripherals(ResetKind::Core);
        assert_eq!(b.gpio.read(0x20), Some(0), "GPIO_ENABLE back to reset");
        assert_eq!(b.next_event(), Some(SimTime::from_ms(1000)), "core reset keeps the SWD");
        b.reset_peripherals(ResetKind::System);
        assert_eq!(b.next_event(), None);
    }
}
