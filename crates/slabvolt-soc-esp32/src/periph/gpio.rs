//! Classic ESP32 GPIO matrix peripheral (`0x3FF4_4000`, TRM Chapter 4).

use crate::gpio::{GPIO_COUNT, PinOut, is_input_only};
use crate::periph::io_mux::IoMux;

/// Mask for the 2 output-capable pads in `OUT1`/`ENABLE1` (GPIO32 = bit 0, GPIO33 = bit 1).
/// Bits 2..=7 correspond to input-only pads GPIO34..=39 and can never be driven.
const OUT1_DRIVABLE_MASK: u32 = 0x0000_0003;

/// Mask for all 8 pads in `IN1`/`STATUS1` (GPIO32..=39).
const BANK1_MASK: u32 = 0x0000_00FF;

/// Classic ESP32 GPIO controller (`0x3FF4_4000`).
#[derive(Debug, Clone)]
pub struct Gpio {
    out: u32,
    out1: u32,
    enable: u32,
    enable1: u32,
    strap: u32,
    ext_in: u32,
    ext_in1: u32,
    status: u32,
    status1: u32,
    pin_cfg: [u32; GPIO_COUNT],
    func_in_sel: [u32; 256],
    func_out_sel: [u32; GPIO_COUNT],
}

impl Default for Gpio {
    fn default() -> Self {
        Self::new()
    }
}

impl Gpio {
    /// Create reset-state GPIO controller with normal SPI-flash boot strapping.
    #[must_use]
    pub fn new() -> Self {
        Self {
            out: 0,
            out1: 0,
            enable: 0,
            enable1: 0,
            strap: 0x0000_0013,
            ext_in: 0,
            ext_in1: 0,
            status: 0,
            status1: 0,
            pin_cfg: [0; GPIO_COUNT],
            func_in_sel: [0; 256],
            func_out_sel: [0x100; GPIO_COUNT],
        }
    }

    /// Set the external logic level presented on `pin` (`0..40`).
    pub fn set_input(&mut self, pin: u8, level: bool) {
        if usize::from(pin) >= GPIO_COUNT {
            return;
        }
        if pin < 32 {
            let bit = 1u32 << pin;
            if level {
                self.ext_in |= bit;
            } else {
                self.ext_in &= !bit;
            }
        } else {
            let bit = 1u32 << (pin - 32);
            if level {
                self.ext_in1 |= bit;
            } else {
                self.ext_in1 &= !bit;
            }
        }
    }

    /// Compute the electrical pad state of `pin` combining GPIO direction/level and IO_MUX pulls/drive.
    #[must_use]
    pub fn pin_out(&self, pin: u8, io_mux: &IoMux) -> PinOut {
        if usize::from(pin) >= GPIO_COUNT || is_input_only(pin) {
            return PinOut::hi_z();
        }
        let (enabled, high) = if pin < 32 {
            let bit = 1u32 << pin;
            ((self.enable & bit) != 0, (self.out & bit) != 0)
        } else {
            let bit = 1u32 << (pin - 32);
            ((self.enable1 & bit) != 0, (self.out1 & bit) != 0)
        };
        let open_drain = (self.pin_cfg[usize::from(pin)] & (1 << 2)) != 0;
        let level = if !enabled || (open_drain && high) {
            None
        } else {
            Some(high)
        };
        let (strength, pull_up, pull_down) = io_mux.pad_config(pin);
        PinOut {
            level,
            strength,
            pull_up,
            pull_down,
        }
    }

    /// Read a 32-bit GPIO register at byte `offset` from `0x3FF4_4000`.
    #[must_use]
    pub fn read(&self, offset: u32) -> u32 {
        match offset {
            0x0004 => self.out,
            0x0010 => self.out1,
            0x0020 => self.enable,
            0x002C => self.enable1,
            0x0038 => self.strap,
            0x003C => (self.out & self.enable) | (self.ext_in & !self.enable),
            0x0040 => ((self.out1 & self.enable1) | (self.ext_in1 & !self.enable1)) & BANK1_MASK,
            0x0044 => self.status,
            0x0050 => self.status1,
            off if (0x0088..0x0088 + (GPIO_COUNT as u32) * 4).contains(&off) => {
                self.pin_cfg[((off - 0x0088) / 4) as usize]
            }
            off if (0x0130..0x0130 + 256 * 4).contains(&off) => self.func_in_sel[((off - 0x0130) / 4) as usize],
            off if (0x0530..0x0530 + (GPIO_COUNT as u32) * 4).contains(&off) => {
                self.func_out_sel[((off - 0x0530) / 4) as usize]
            }
            _ => 0,
        }
    }

    /// Write a 32-bit GPIO register at byte `offset` from `0x3FF4_4000`.
    pub fn write(&mut self, offset: u32, value: u32) {
        match offset {
            0x0004 => self.out = value,
            0x0008 => self.out |= value,
            0x000C => self.out &= !value,
            0x0010 => self.out1 = value & OUT1_DRIVABLE_MASK,
            0x0014 => self.out1 |= value & OUT1_DRIVABLE_MASK,
            0x0018 => self.out1 &= !(value & OUT1_DRIVABLE_MASK),
            0x0020 => self.enable = value,
            0x0024 => self.enable |= value,
            0x0028 => self.enable &= !value,
            0x002C => self.enable1 = value & OUT1_DRIVABLE_MASK,
            0x0030 => self.enable1 |= value & OUT1_DRIVABLE_MASK,
            0x0034 => self.enable1 &= !(value & OUT1_DRIVABLE_MASK),
            0x0044 => self.status = value,
            0x0048 => self.status |= value,
            0x004C => self.status &= !value,
            0x0050 => self.status1 = value & BANK1_MASK,
            0x0054 => self.status1 |= value & BANK1_MASK,
            0x0058 => self.status1 &= !(value & BANK1_MASK),
            off if (0x0088..0x0088 + (GPIO_COUNT as u32) * 4).contains(&off) => {
                self.pin_cfg[((off - 0x0088) / 4) as usize] = value;
            }
            off if (0x0130..0x0130 + 256 * 4).contains(&off) => {
                self.func_in_sel[((off - 0x0130) / 4) as usize] = value;
            }
            off if (0x0530..0x0530 + (GPIO_COUNT as u32) * 4).contains(&off) => {
                self.func_out_sel[((off - 0x0530) / 4) as usize] = value;
            }
            _ => {}
        }
    }
}
