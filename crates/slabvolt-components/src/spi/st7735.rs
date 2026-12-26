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

// ---------------------------------------------------------------------------
// Pin-level SPI Component wrapper (`rust:st7735`)
// ---------------------------------------------------------------------------

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use slabvolt_component_api::bus::spi::{CsPolarity, SpiBitOrder, SpiMode};
use slabvolt_component_api::{
    AttachCtx, Component, ComponentInfo, ElabCtx, ElabError, ParamValue, PinKind, PinSpec, SolutionView,
};
use slabvolt_core::{Engine, EngineError, Event, SimTime, SyncCtx};

use super::{SpiSlavePhy, add_input_cap, decode_pin_event, net_of, watch_spi_input};

const ST_PIN_SCK: u8 = 0;
const ST_PIN_MOSI: u8 = 1;
const ST_PIN_CS: u8 = 2;
const ST_PIN_DC: u8 = 3;
const ST_PIN_RST: u8 = 4;

/// Pin-level Sitronix ST7735 TFT display component (pins: `VCC`, `GND`, `SCK`, `MOSI`, `CS`, `DC`, `RST`).
pub struct St7735 {
    info: ComponentInfo,
    vdd_net: String,
    sck_net: String,
    mosi_net: String,
    cs_net: String,
    dc_net: String,
    rst_net: String,
    device: Arc<Mutex<St7735Core>>,
    engine: Option<St7735Engine>,
}

struct St7735Engine {
    name: String,
    time: SimTime,
    phy: SpiSlavePhy,
    device: Arc<Mutex<St7735Core>>,
}

impl Engine for St7735Engine {
    fn name(&self) -> &str {
        &self.name
    }
    fn local_time(&self) -> SimTime {
        self.time
    }
    fn advance_to(&mut self, limit: SimTime, _cx: &mut SyncCtx<'_>) -> Result<SimTime, EngineError> {
        self.time = self.time.max(limit);
        Ok(limit)
    }
    fn is_quiescent(&self) -> bool {
        true
    }
    fn on_event(&mut self, ev: &Event, _cx: &mut SyncCtx<'_>) -> Result<(), EngineError> {
        let Some((pin, high)) = decode_pin_event(ev.code) else {
            return Ok(());
        };
        let mut dev = self.device.lock().expect("ST7735 model");
        match pin {
            ST_PIN_MOSI => self.phy.set_mosi(high),
            ST_PIN_CS => self.phy.set_cs(high, &mut *dev),
            ST_PIN_SCK => self.phy.set_sck(high, &mut *dev),
            ST_PIN_DC => dev.set_dc(high),
            ST_PIN_RST if !high => dev.reset(),
            _ => {}
        }
        Ok(())
    }
}

impl St7735 {
    /// Part id of the pack entry.
    pub const PART_ID: &'static str = "sitronix.st7735";

    /// Construct a pin-level ST7735 display of `width` × `height` pixels.
    #[must_use]
    pub fn new(refdes: &str, width: usize, height: usize) -> Self {
        let pins = [
            ("VCC", PinKind::Power),
            ("GND", PinKind::Ground),
            ("SCK", PinKind::Input),
            ("MOSI", PinKind::Input),
            ("CS", PinKind::Input),
            ("DC", PinKind::Input),
            ("RST", PinKind::Input),
        ]
        .into_iter()
        .map(|(name, kind)| PinSpec {
            name: name.into(),
            kind,
        })
        .collect();
        Self {
            info: ComponentInfo {
                part_id: Self::PART_ID.into(),
                refdes: refdes.to_owned(),
                pins,
            },
            vdd_net: String::new(),
            sck_net: String::new(),
            mosi_net: String::new(),
            cs_net: String::new(),
            dc_net: String::new(),
            rst_net: String::new(),
            device: Arc::new(Mutex::new(St7735Core::new(width, height))),
            engine: None,
        }
    }

    /// Construct from circuit parameters (optional `width` default 128, `height` default 160).
    ///
    /// # Errors
    /// Returns `ElabError` if `width` or `height` is invalid.
    pub fn from_params(refdes: &str, params: &BTreeMap<String, ParamValue>) -> Result<Self, ElabError> {
        let dim = |k: &str, default: usize| -> Result<usize, ElabError> {
            match params.get(k) {
                None => Ok(default),
                Some(ParamValue::Number(n)) if *n >= 1.0 && *n <= 512.0 && n.is_finite() => Ok(*n as usize),
                Some(_) => Err(ElabError::msg(format!(
                    "{refdes}: parameter {k} must be a number in 1..=512"
                ))),
            }
        };
        Ok(Self::new(refdes, dim("width", 128)?, dim("height", 160)?))
    }

    /// Shared handle to the underlying ST7735 protocol model and framebuffer.
    #[must_use]
    pub fn device(&self) -> Arc<Mutex<St7735Core>> {
        Arc::clone(&self.device)
    }
}

impl Component for St7735 {
    fn info(&self) -> &ComponentInfo {
        &self.info
    }

    fn elaborate(&mut self, cx: &mut dyn ElabCtx) -> Result<(), ElabError> {
        let vdd = cx.pin_node("VCC")?;
        let gnd = cx.pin_node("GND")?;
        let sck = cx.pin_node("SCK")?;
        let mosi = cx.pin_node("MOSI")?;
        let cs = cx.pin_node("CS")?;
        let dc = cx.pin_node("DC")?;
        let rst = cx.pin_node("RST")?;
        self.vdd_net = net_of(cx, vdd);
        self.sck_net = net_of(cx, sck);
        self.mosi_net = net_of(cx, mosi);
        self.cs_net = net_of(cx, cs);
        self.dc_net = net_of(cx, dc);
        self.rst_net = net_of(cx, rst);
        let prefix = self.info.refdes.to_ascii_lowercase();
        add_input_cap(cx, &format!("{prefix}.sck_ci"), sck, gnd)?;
        add_input_cap(cx, &format!("{prefix}.mosi_ci"), mosi, gnd)?;
        add_input_cap(cx, &format!("{prefix}.cs_ci"), cs, gnd)?;
        add_input_cap(cx, &format!("{prefix}.dc_ci"), dc, gnd)?;
        add_input_cap(cx, &format!("{prefix}.rst_ci"), rst, gnd)?;
        Ok(())
    }

    fn attach(&mut self, cx: &mut dyn AttachCtx) -> Result<(), ElabError> {
        let refdes = self.info.refdes.clone();
        let id = cx
            .own_engine_id()
            .ok_or_else(|| ElabError::msg(format!("{refdes}: no engine id for ST7735")))?;
        let _sck_hi = watch_spi_input(cx, &refdes, &self.vdd_net, &self.sck_net, ST_PIN_SCK, id)?;
        let mosi_hi = watch_spi_input(cx, &refdes, &self.vdd_net, &self.mosi_net, ST_PIN_MOSI, id)?;
        let cs_hi = watch_spi_input(cx, &refdes, &self.vdd_net, &self.cs_net, ST_PIN_CS, id)?;
        let dc_hi = watch_spi_input(cx, &refdes, &self.vdd_net, &self.dc_net, ST_PIN_DC, id)?;
        let _rst_hi = watch_spi_input(cx, &refdes, &self.vdd_net, &self.rst_net, ST_PIN_RST, id)?;
        let mut phy = SpiSlavePhy::new(SpiMode::Mode0, SpiBitOrder::MsbFirst, CsPolarity::ActiveLow);
        phy.set_mosi(mosi_hi);
        {
            let mut dev = self.device.lock().expect("ST7735 model");
            dev.set_dc(dc_hi);
            phy.set_cs(cs_hi, &mut *dev);
        }
        self.engine = Some(St7735Engine {
            name: format!("{refdes} ST7735"),
            time: SimTime::ZERO,
            phy,
            device: Arc::clone(&self.device),
        });
        Ok(())
    }

    fn has_engine(&self) -> bool {
        true
    }

    fn take_engine(&mut self) -> Option<Box<dyn Engine>> {
        self.engine.take().map(|e| Box::new(e) as Box<dyn Engine>)
    }

    fn terminal_currents(&self, _view: &dyn SolutionView, out: &mut [f64]) {
        out.fill(0.0);
    }

    fn reports_terminal_currents(&self) -> bool {
        false
    }
}
