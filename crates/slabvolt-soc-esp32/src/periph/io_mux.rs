//! Classic ESP32 IO_MUX peripheral (`0x3FF4_9000`, TRM Table 4-10).

use crate::gpio::{GPIO_COUNT, is_input_only};

/// Weak pull-down enable bit (`FUN_WPD`, bit 7).
pub const FUN_WPD_BIT: u32 = 1 << 7;
/// Weak pull-up enable bit (`FUN_WPU`, bit 8).
pub const FUN_WPU_BIT: u32 = 1 << 8;
/// Input enable bit (`FUN_IE`, bit 9).
pub const FUN_IE_BIT: u32 = 1 << 9;
/// Drive strength field shift (`FUN_DRV`, bits 11:10).
pub const FUN_DRV_SHIFT: u32 = 10;
/// Drive strength field mask.
pub const FUN_DRV_MASK: u32 = 0x3 << FUN_DRV_SHIFT;
/// Function select field shift (`MCU_SEL`, bits 14:12).
pub const MCU_SEL_SHIFT: u32 = 12;

/// Exact IO_MUX register byte offset from `0x3FF4_9000` for each GPIO `0..40` (TRM Table 4-10).
/// Entries for unbonded GPIOs (28..=31) are `0` (unused).
pub const GPIO_IO_MUX_OFFSET: [u16; GPIO_COUNT] = [
    0x44, // GPIO0
    0x88, // GPIO1 (U0TXD)
    0x40, // GPIO2
    0x84, // GPIO3 (U0RXD)
    0x48, // GPIO4
    0x6C, // GPIO5
    0x60, // GPIO6 (SD_CLK)
    0x64, // GPIO7 (SD_DATA0)
    0x68, // GPIO8 (SD_DATA1)
    0x54, // GPIO9 (SD_DATA2)
    0x58, // GPIO10 (SD_DATA3)
    0x5C, // GPIO11 (SD_CMD)
    0x34, // GPIO12 (MTDI)
    0x38, // GPIO13 (MTCK)
    0x30, // GPIO14 (MTMS)
    0x3C, // GPIO15 (MTDO)
    0x4C, // GPIO16
    0x50, // GPIO17
    0x70, // GPIO18
    0x74, // GPIO19
    0x78, // GPIO20
    0x7C, // GPIO21
    0x80, // GPIO22
    0x8C, // GPIO23
    0x90, // GPIO24
    0x24, // GPIO25
    0x28, // GPIO26
    0x2C, // GPIO27
    0x00, // GPIO28 (unbonded)
    0x00, // GPIO29 (unbonded)
    0x00, // GPIO30 (unbonded)
    0x00, // GPIO31 (unbonded)
    0x1C, // GPIO32
    0x20, // GPIO33
    0x14, // GPIO34 (input-only)
    0x18, // GPIO35 (input-only)
    0x04, // GPIO36 (SENSOR_VP, input-only)
    0x08, // GPIO37 (SENSOR_CAPP, input-only)
    0x0C, // GPIO38 (SENSOR_CAPN, input-only)
    0x10, // GPIO39 (SENSOR_VN, input-only)
];

/// Classic ESP32 IO_MUX register block (`0x3FF4_9000`).
#[derive(Debug, Clone)]
pub struct IoMux {
    regs: [u32; 64],
}

impl Default for IoMux {
    fn default() -> Self {
        Self::new()
    }
}

impl IoMux {
    /// Create reset-state IO_MUX with default drive strength 2 and input enable.
    #[must_use]
    pub fn new() -> Self {
        let mut regs = [0u32; 64];
        for (pin, &off) in GPIO_IO_MUX_OFFSET.iter().enumerate() {
            if off != 0 {
                regs[(off as usize) / 4] = if is_input_only(pin as u8) {
                    FUN_IE_BIT | (2 << MCU_SEL_SHIFT)
                } else {
                    FUN_IE_BIT | (2 << FUN_DRV_SHIFT) | (2 << MCU_SEL_SHIFT)
                };
            }
        }
        Self { regs }
    }

    /// Read a 32-bit IO_MUX register at byte `offset`.
    #[must_use]
    pub fn read(&self, offset: u32) -> u32 {
        self.regs.get((offset / 4) as usize).copied().unwrap_or(0)
    }

    /// Write a 32-bit IO_MUX register at byte `offset`.
    pub fn write(&mut self, offset: u32, value: u32) {
        let idx = (offset / 4) as usize;
        if let Some(slot) = self.regs.get_mut(idx) {
            let is_in_only = GPIO_IO_MUX_OFFSET
                .iter()
                .enumerate()
                .any(|(p, &off)| off != 0 && u32::from(off) == offset && is_input_only(p as u8));
            *slot = if is_in_only {
                value & !(FUN_WPU_BIT | FUN_WPD_BIT | FUN_DRV_MASK)
            } else {
                value
            };
        }
    }

    /// Return `(strength, pull_up, pull_down)` for `pin` (`0..40`).
    #[must_use]
    pub fn pad_config(&self, pin: u8) -> (u8, bool, bool) {
        if usize::from(pin) >= GPIO_COUNT || is_input_only(pin) {
            return (2, false, false);
        }
        let off = GPIO_IO_MUX_OFFSET[usize::from(pin)];
        if off == 0 {
            return (2, false, false);
        }
        let reg = self.regs[(off as usize) / 4];
        let strength = ((reg & FUN_DRV_MASK) >> FUN_DRV_SHIFT) as u8;
        let pull_up = (reg & FUN_WPU_BIT) != 0;
        let pull_down = (reg & FUN_WPD_BIT) != 0;
        (strength, pull_up, pull_down)
    }
}
