//! Classic ESP32 Timer Group peripheral (TIMG0 `0x3FF5_F000`, TIMG1 `0x3FF6_0000`, TRM Ch. 18).

const WDT_WKEY: u32 = 0x50D8_3AA1;

#[derive(Debug, Clone, Default)]
struct Timer {
    config: u32,
    counter: u64,
    latched: u64,
    alarm: u64,
    load: u64,
    prescale_rem: u64,
}

impl Timer {
    fn new() -> Self {
        Self {
            config: (1 << 30) | (1 << 29) | (1 << 13),
            ..Self::default()
        }
    }

    fn enabled(&self) -> bool {
        (self.config & (1 << 31)) != 0
    }
    fn increase(&self) -> bool {
        (self.config & (1 << 30)) != 0
    }
    fn autoreload(&self) -> bool {
        (self.config & (1 << 29)) != 0
    }
    fn alarm_en(&self) -> bool {
        (self.config & (1 << 10)) != 0
    }

    fn divider(&self) -> u64 {
        match (self.config >> 13) & 0xFFFF {
            0 => 65_536,
            1 => 2,
            d => u64::from(d),
        }
    }

    fn tick(&mut self, apb_ticks: u64) -> bool {
        if !self.enabled() || apb_ticks == 0 {
            return false;
        }
        let div = self.divider();
        let total = self.prescale_rem.saturating_add(apb_ticks);
        let steps = total / div;
        self.prescale_rem = total % div;
        if steps == 0 {
            return false;
        }
        let prev = self.counter;
        if self.increase() {
            self.counter = self.counter.wrapping_add(steps);
        } else {
            self.counter = self.counter.wrapping_sub(steps);
        }
        if self.alarm_en() {
            let fired = if self.increase() {
                prev < self.alarm && self.counter >= self.alarm
            } else {
                prev > self.alarm && self.counter <= self.alarm
            };
            if fired {
                self.config &= !(1 << 10);
                if self.autoreload() {
                    self.counter = self.load;
                }
                return true;
            }
        }
        false
    }

    fn read(&self, reg_off: u32) -> u32 {
        match reg_off {
            0x00 => self.config,
            0x04 => self.latched as u32,
            0x08 => (self.latched >> 32) as u32,
            0x10 => self.alarm as u32,
            0x14 => (self.alarm >> 32) as u32,
            0x18 => self.load as u32,
            0x1C => (self.load >> 32) as u32,
            _ => 0,
        }
    }

    fn write(&mut self, reg_off: u32, value: u32) {
        match reg_off {
            0x00 => self.config = value,
            0x0C => self.latched = self.counter,
            0x10 => self.alarm = (self.alarm & 0xFFFF_FFFF_0000_0000) | u64::from(value),
            0x14 => self.alarm = (self.alarm & 0x0000_0000_FFFF_FFFF) | (u64::from(value) << 32),
            0x18 => self.load = (self.load & 0xFFFF_FFFF_0000_0000) | u64::from(value),
            0x1C => self.load = (self.load & 0x0000_0000_FFFF_FFFF) | (u64::from(value) << 32),
            0x20 => self.counter = self.load,
            _ => {}
        }
    }
}

/// Classic ESP32 Timer Group (two 64-bit timers + MWDT).
#[derive(Debug, Clone)]
pub struct Timg {
    t0: Timer,
    t1: Timer,
    wdt_config: [u32; 6],
    wdt_wprotect: u32,
    int_ena: u32,
    int_raw: u32,
}

impl Default for Timg {
    fn default() -> Self {
        Self::new()
    }
}

impl Timg {
    /// Create a reset-state Timer Group with watchdog unlocked and idle.
    #[must_use]
    pub fn new() -> Self {
        Self {
            t0: Timer::new(),
            t1: Timer::new(),
            wdt_config: [0; 6],
            wdt_wprotect: WDT_WKEY,
            int_ena: 0,
            int_raw: 0,
        }
    }

    /// Advance both timers by `apb_ticks` (80 MHz APB ticks).
    pub fn tick(&mut self, apb_ticks: u64) {
        if self.t0.tick(apb_ticks) {
            self.int_raw |= 1 << 0;
        }
        if self.t1.tick(apb_ticks) {
            self.int_raw |= 1 << 1;
        }
    }

    /// Whether any enabled timer interrupt is currently asserted.
    #[must_use]
    pub fn irq_pending(&self) -> bool {
        (self.int_raw & self.int_ena) != 0
    }

    /// Read a 32-bit TIMG register at byte `offset`.
    #[must_use]
    pub fn read(&self, offset: u32) -> u32 {
        match offset {
            0x0000..=0x0020 => self.t0.read(offset),
            0x0024..=0x0044 => self.t1.read(offset - 0x0024),
            0x0048..=0x005C => self.wdt_config[((offset - 0x0048) / 4) as usize],
            0x0064 => self.wdt_wprotect,
            0x0098 => self.int_ena,
            0x009C => self.int_raw,
            0x00A0 => self.int_raw & self.int_ena,
            _ => 0,
        }
    }

    /// Write a 32-bit TIMG register at byte `offset`.
    pub fn write(&mut self, offset: u32, value: u32) {
        match offset {
            0x0000..=0x0020 => self.t0.write(offset, value),
            0x0024..=0x0044 => self.t1.write(offset - 0x0024, value),
            0x0048..=0x005C => {
                if self.wdt_wprotect == WDT_WKEY {
                    self.wdt_config[((offset - 0x0048) / 4) as usize] = value;
                }
            }
            0x0060 => {}
            0x0064 => self.wdt_wprotect = value,
            0x0098 => self.int_ena = value,
            0x00A4 => self.int_raw &= !value,
            _ => {}
        }
    }
}
