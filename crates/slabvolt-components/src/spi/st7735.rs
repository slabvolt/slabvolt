//! Sitronix ST7735 TFT LCD controller on SPI (roadmap B3, `docs/design/buses.md` §4b).
//!
//! Supports SWRESET, SLPIN/SLPOUT, DISPOFF/DISPON, COLMOD (RGB565 / RGB666),
//! MADCTL, CASET, RASET, and RAMWR writing into a live RGB888 framebuffer.

use slabvolt_component_api::bus::spi::SpiTarget;

/// Standard ST7735 command opcodes.
pub mod cmd {
    /// Software reset.
    pub const SWRESET: u8 = 0x01;
    /// Enter sleep mode.
    pub const SLPIN: u8 = 0x10;
    /// Exit sleep mode.
    pub const SLPOUT: u8 = 0x11;
    /// Display off.
    pub const DISPOFF: u8 = 0x28;
    /// Display on.
    pub const DISPON: u8 = 0x29;
    /// Column address set (4 parameter bytes: xs_hi, xs_lo, xe_hi, xe_lo).
    pub const CASET: u8 = 0x2A;
    /// Row address set (4 parameter bytes: ys_hi, ys_lo, ye_hi, ye_lo).
    pub const RASET: u8 = 0x2B;
    /// Memory write (streams pixel data into the active address window).
    pub const RAMWR: u8 = 0x2C;
    /// Memory data access control.
    pub const MADCTL: u8 = 0x36;
    /// Interface pixel format (0x05 = 16-bit RGB565, 0x06 = 18-bit RGB666).
    pub const COLMOD: u8 = 0x3A;
}

/// Sitronix ST7735 TFT protocol model with an RGB888 framebuffer.
#[derive(Debug, Clone)]
pub struct St7735Core {
    width: usize,
    height: usize,
    dc_data: bool,
    sleeping: bool,
    display_on: bool,
    colmod: u8,
    madctl: u8,
    active_cmd: u8,
    param_buf: Vec<u8>,
    xs: usize,
    xe: usize,
    ys: usize,
    ye: usize,
    cur_x: usize,
    cur_y: usize,
    fb: Vec<[u8; 3]>,
}

impl St7735Core {
    /// Create a freshly reset ST7735 panel of `width` × `height` pixels.
    #[must_use]
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            dc_data: false,
            sleeping: true,
            display_on: false,
            colmod: 0x05,
            madctl: 0x00,
            active_cmd: 0,
            param_buf: Vec::new(),
            xs: 0,
            xe: width.saturating_sub(1),
            ys: 0,
            ye: height.saturating_sub(1),
            cur_x: 0,
            cur_y: 0,
            fb: vec![[0, 0, 0]; width * height],
        }
    }

    /// Set the D/C (data/command) pin level (`false` = command, `true` = data).
    pub fn set_dc(&mut self, data: bool) {
        self.dc_data = data;
    }

    /// Hardware/software reset.
    pub fn reset(&mut self) {
        *self = Self::new(self.width, self.height);
    }

    /// Whether the display output is enabled (`DISPON`).
    #[must_use]
    pub const fn display_on(&self) -> bool {
        self.display_on
    }

    /// Whether the controller is currently in sleep mode.
    #[must_use]
    pub const fn sleeping(&self) -> bool {
        self.sleeping
    }

    /// Read one RGB888 pixel at `(x, y)`.
    #[must_use]
    pub fn pixel_rgb888(&self, x: usize, y: usize) -> Option<[u8; 3]> {
        if x < self.width && y < self.height {
            Some(self.fb[y * self.width + x])
        } else {
            None
        }
    }

    /// Entire RGB888 framebuffer in row-major order.
    #[must_use]
    pub fn framebuffer(&self) -> &[[u8; 3]] {
        &self.fb
    }

    fn write_pixel(&mut self, rgb: [u8; 3]) {
        if self.cur_x < self.width && self.cur_y < self.height {
            self.fb[self.cur_y * self.width + self.cur_x] = rgb;
        }
        if self.cur_x >= self.xe {
            self.cur_x = self.xs;
            if self.cur_y >= self.ye {
                self.cur_y = self.ys;
            } else {
                self.cur_y += 1;
            }
        } else {
            self.cur_x += 1;
        }
    }
}

impl SpiTarget for St7735Core {
    fn transfer(&mut self, mosi: u8) -> u8 {
        if !self.dc_data {
            self.active_cmd = mosi;
            self.param_buf.clear();
            match mosi {
                cmd::SWRESET => self.reset(),
                cmd::SLPIN => self.sleeping = true,
                cmd::SLPOUT => self.sleeping = false,
                cmd::DISPOFF => self.display_on = false,
                cmd::DISPON => self.display_on = true,
                cmd::RAMWR => {
                    self.cur_x = self.xs;
                    self.cur_y = self.ys;
                }
                _ => {}
            }
            return 0xFF;
        }

        match self.active_cmd {
            cmd::COLMOD => {
                self.colmod = mosi & 0x07;
            }
            cmd::MADCTL => {
                self.madctl = mosi;
            }
            cmd::CASET => {
                self.param_buf.push(mosi);
                if self.param_buf.len() == 4 {
                    self.xs = u16::from_be_bytes([self.param_buf[0], self.param_buf[1]]) as usize;
                    self.xe = u16::from_be_bytes([self.param_buf[2], self.param_buf[3]]) as usize;
                    self.cur_x = self.xs;
                }
            }
            cmd::RASET => {
                self.param_buf.push(mosi);
                if self.param_buf.len() == 4 {
                    self.ys = u16::from_be_bytes([self.param_buf[0], self.param_buf[1]]) as usize;
                    self.ye = u16::from_be_bytes([self.param_buf[2], self.param_buf[3]]) as usize;
                    self.cur_y = self.ys;
                }
            }
            cmd::RAMWR => {
                self.param_buf.push(mosi);
                if self.colmod == 0x06 {
                    if self.param_buf.len() == 3 {
                        let rgb = [self.param_buf[0], self.param_buf[1], self.param_buf[2]];
                        self.param_buf.clear();
                        self.write_pixel(rgb);
                    }
                } else if self.param_buf.len() == 2 {
                    let raw = u16::from_be_bytes([self.param_buf[0], self.param_buf[1]]);
                    self.param_buf.clear();
                    let r5 = ((raw >> 11) & 0x1F) as u8;
                    let g6 = ((raw >> 5) & 0x3F) as u8;
                    let b5 = (raw & 0x1F) as u8;
                    let r = (r5 << 3) | (r5 >> 2);
                    let g = (g6 << 2) | (g6 >> 4);
                    let b = (b5 << 3) | (b5 >> 2);
                    self.write_pixel([r, g, b]);
                }
            }
            _ => {}
        }
        0xFF
    }
}
