//! Classic ESP32 DPORT system/clock/reset peripheral (`0x3FF0_0000`, TRM Chapter 5).

/// Classic ESP32 DPORT register block.
#[derive(Debug, Clone)]
pub struct Dport {
    regs: [u32; 256],
}

impl Default for Dport {
    fn default() -> Self {
        Self::new()
    }
}

impl Dport {
    /// Create a reset-state DPORT block with 160 MHz CPU clock and core peripherals clocked.
    #[must_use]
    pub fn new() -> Self {
        let mut regs = [0u32; 256];
        regs[0x03C / 4] = 1;
        regs[0x0C0 / 4] = 0xFFFF_FFFF;
        regs[0x0C4 / 4] = 0;
        Self { regs }
    }

    /// Configured CPU clock frequency in Hz from `DPORT_CPU_PER_CONF_REG` (`0x03C`).
    #[must_use]
    pub fn cpu_hz(&self) -> u64 {
        match self.regs[0x03C / 4] & 0x3 {
            0 => 80_000_000,
            2 => 240_000_000,
            _ => 160_000_000,
        }
    }

    /// Read a 32-bit DPORT register at byte `offset`.
    #[must_use]
    pub fn read(&self, offset: u32) -> u32 {
        self.regs.get((offset / 4) as usize).copied().unwrap_or(0)
    }

    /// Write a 32-bit DPORT register at byte `offset`.
    pub fn write(&mut self, offset: u32, value: u32) {
        if let Some(slot) = self.regs.get_mut((offset / 4) as usize) {
            *slot = value;
        }
    }
}
