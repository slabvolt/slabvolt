//! Classic ESP32 RTC_CNTL peripheral (`0x3FF4_8000`, TRM Chapter 30).

const RTC_WDT_WKEY: u32 = 0x50D8_3AA1;

/// Minimal classic ESP32 RTC_CNTL register block supporting WDT, clock config, and store registers.
#[derive(Debug, Clone)]
pub struct RtcCntl {
    regs: [u32; 64],
}

impl Default for RtcCntl {
    fn default() -> Self {
        Self::new()
    }
}

impl RtcCntl {
    /// Create a reset-state RTC_CNTL block (power-on reset cause = 1, WDT unlocked).
    #[must_use]
    pub fn new() -> Self {
        let mut regs = [0u32; 64];
        regs[0x34 / 4] = 1;
        regs[0xA4 / 4] = RTC_WDT_WKEY;
        Self { regs }
    }

    /// Read a 32-bit RTC_CNTL register at byte `offset`.
    #[must_use]
    pub fn read(&self, offset: u32) -> u32 {
        self.regs.get((offset / 4) as usize).copied().unwrap_or(0)
    }

    /// Write a 32-bit RTC_CNTL register at byte `offset`.
    pub fn write(&mut self, offset: u32, value: u32) {
        let idx = (offset / 4) as usize;
        let unlocked = self.regs[0xA4 / 4] == RTC_WDT_WKEY;
        if let Some(slot) = self.regs.get_mut(idx) {
            if (0x8C..=0x9C).contains(&offset) && !unlocked {
                return;
            }
            *slot = value;
        }
    }
}
