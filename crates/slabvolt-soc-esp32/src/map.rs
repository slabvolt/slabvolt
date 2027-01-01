//! Classic ESP32 (Xtensa LX6) memory map constants per the ESP32 Technical Reference Manual.

/// Internal ROM0 (`0x4000_0000..=0x4005_FFFF`, 384 KiB).
pub const ROM0_BASE: u32 = 0x4000_0000;
/// Size of Internal ROM0 in bytes.
pub const ROM0_SIZE: usize = 384 * 1024;

/// Internal SRAM0/1 instruction bus IRAM (`0x4007_0000..=0x400B_FFFF`, 320 KiB).
pub const IRAM_BASE: u32 = 0x4007_0000;
/// Size of IRAM window in bytes.
pub const IRAM_SIZE: usize = 320 * 1024;

/// Internal SRAM1/2 data bus DRAM (`0x3FFA_E000..=0x3FFF_FFFF`, 328 KiB).
pub const DRAM_BASE: u32 = 0x3FFA_E000;
/// Size of DRAM window in bytes.
pub const DRAM_SIZE: usize = 328 * 1024;

/// External Flash DROM data window (`0x3F40_0000..=0x3F7F_FFFF`, 4 MiB).
pub const DROM_BASE: u32 = 0x3F40_0000;
/// Size of DROM window in bytes.
pub const DROM_SIZE: usize = 4 * 1024 * 1024;

/// External Flash IROM instruction window (`0x400D_0000..=0x40BF_FFFF`, 11,456 KiB).
pub const IROM_BASE: u32 = 0x400D_0000;
/// Size of IROM window in bytes.
pub const IROM_SIZE: usize = 0x00B3_0000;

/// RTC Fast Memory data bus alias (`0x3FF8_0000..=0x3FF8_1FFF`, 8 KiB).
pub const RTC_FAST_DATA_BASE: u32 = 0x3FF8_0000;
/// RTC Fast Memory instruction bus alias (`0x400C_0000..=0x400C_1FFF`, 8 KiB).
pub const RTC_FAST_INST_BASE: u32 = 0x400C_0000;
/// Size of RTC Fast Memory in bytes.
pub const RTC_FAST_SIZE: usize = 8 * 1024;

/// RTC Slow Memory (`0x5000_0000..=0x5000_1FFF`, 8 KiB).
pub const RTC_SLOW_BASE: u32 = 0x5000_0000;
/// Size of RTC Slow Memory in bytes.
pub const RTC_SLOW_SIZE: usize = 8 * 1024;

/// MMIO peripheral aperture start (`0x3FF0_0000`).
pub const MMIO_BASE: u32 = 0x3FF0_0000;
/// MMIO peripheral aperture end inclusive (`0x3FF7_FFFF`).
pub const MMIO_END: u32 = 0x3FF7_FFFF;

/// DPORT peripheral base (`0x3FF0_0000`).
pub const DPORT_BASE: u32 = 0x3FF0_0000;
/// UART0 peripheral base (`0x3FF4_0000`).
pub const UART0_BASE: u32 = 0x3FF4_0000;
/// GPIO matrix peripheral base (`0x3FF4_4000`).
pub const GPIO_BASE: u32 = 0x3FF4_4000;
/// RTC_CNTL peripheral base (`0x3FF4_8000`).
pub const RTC_CNTL_BASE: u32 = 0x3FF4_8000;
/// IO_MUX peripheral base (`0x3FF4_9000`).
pub const IO_MUX_BASE: u32 = 0x3FF4_9000;
/// UART1 peripheral base (`0x3FF5_0000`).
pub const UART1_BASE: u32 = 0x3FF5_0000;
/// TIMG0 peripheral base (`0x3FF5_F000`).
pub const TIMG0_BASE: u32 = 0x3FF5_F000;
/// TIMG1 peripheral base (`0x3FF6_0000`).
pub const TIMG1_BASE: u32 = 0x3FF6_0000;
/// UART2 peripheral base (`0x3FF6_E000`).
pub const UART2_BASE: u32 = 0x3FF6_E000;

/// Size of a single peripheral MMIO page (4 KiB).
pub const PERIPH_PAGE_SIZE: u32 = 0x1000;

/// Default APB clock frequency (80 MHz).
pub const APB_CLK_HZ: u64 = 80_000_000;

/// Default CPU clock frequency (160 MHz).
pub const DEFAULT_CPU_CLK_HZ: u64 = 160_000_000;
