//! SD / SDHC memory card in SPI mode (roadmap B3, SD Physical Layer Spec §7).
//!
//! Supports SPI initialization (CMD0, CMD8, CMD55+ACMD41, CMD58), CSD/CID
//! (CMD9/CMD10), block length (CMD16), single/multi-block read (CMD17, CMD18,
//! CMD12), and single-block write (CMD24) backed by a 512-byte sector image.

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::Path;

use slabvolt_component_api::bus::spi::SpiTarget;

/// Standard SD sector size in bytes.
pub const SECTOR_SIZE: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Command,
    WriteWaitToken { sector: usize },
    WriteData { sector: usize, offset: usize },
    WriteCrc { remaining: u8 },
    MultiRead { next_sector: usize },
}

/// SPI-mode SD/SDHC card protocol model.
#[derive(Debug, Clone)]
pub struct SdCardCore {
    image: Vec<u8>,
    idle: bool,
    sdhc: bool,
    app_cmd: bool,
    block_len: usize,
    cmd_buf: [u8; 6],
    cmd_len: usize,
    tx: VecDeque<u8>,
    phase: Phase,
    write_buf: [u8; SECTOR_SIZE],
}

impl SdCardCore {
    /// Create a card backed by `image` (padded up to a multiple of 512 bytes).
    #[must_use]
    pub fn from_bytes(mut image: Vec<u8>) -> Self {
        let rem = image.len() % SECTOR_SIZE;
        if rem != 0 {
            image.resize(image.len() + (SECTOR_SIZE - rem), 0);
        }
        if image.is_empty() {
            image.resize(SECTOR_SIZE, 0);
        }
        Self {
            image,
            idle: true,
            sdhc: true,
            app_cmd: false,
            block_len: SECTOR_SIZE,
            cmd_buf: [0; 6],
            cmd_len: 0,
            tx: VecDeque::new(),
            phase: Phase::Command,
            write_buf: [0; SECTOR_SIZE],
        }
    }

    /// Load a card image from a host file.
    ///
    /// # Errors
    /// Returns any filesystem error from reading `path`.
    pub fn from_file(path: impl AsRef<Path>) -> io::Result<Self> {
        Ok(Self::from_bytes(fs::read(path)?))
    }

    /// Raw backing image bytes.
    #[must_use]
    pub fn image(&self) -> &[u8] {
        &self.image
    }

    /// Number of 512-byte sectors on this card.
    #[must_use]
    pub fn sector_count(&self) -> usize {
        self.image.len() / SECTOR_SIZE
    }

    fn r1(&self) -> u8 {
        u8::from(self.idle)
    }

    fn arg_to_sector(&self, arg: u32) -> usize {
        if self.sdhc {
            arg as usize
        } else {
            (arg as usize) / SECTOR_SIZE
        }
    }

    fn queue_sector(&mut self, sector: usize) {
        let start = sector * SECTOR_SIZE;
        if start + SECTOR_SIZE > self.image.len() {
            // Out-of-range error token
            self.tx.push_back(0x08);
            return;
        }
        let data = &self.image[start..start + SECTOR_SIZE];
        let crc = crc16_ccitt(data);
        self.tx.push_back(0xFE);
        self.tx.extend(data.iter().copied());
        self.tx.push_back((crc >> 8) as u8);
        self.tx.push_back(crc as u8);
    }

    fn execute_command(&mut self) {
        let cmd = self.cmd_buf[0] & 0x3F;
        let arg = u32::from_be_bytes([self.cmd_buf[1], self.cmd_buf[2], self.cmd_buf[3], self.cmd_buf[4]]);
        let is_acmd = std::mem::take(&mut self.app_cmd);

        // NCR: 1 dummy 0xFF byte before response
        self.tx.push_back(0xFF);

        if is_acmd {
            match cmd {
                41 => {
                    // ACMD41: SD_SEND_OP_COND
                    self.idle = false;
                    self.sdhc = (arg & 0x4000_0000) != 0;
                    self.tx.push_back(0x00);
                }
                _ => {
                    self.tx.push_back(self.r1() | 0x04); // illegal command
                }
            }
            return;
        }

        match cmd {
            0 => {
                // CMD0: GO_IDLE_STATE
                self.idle = true;
                self.phase = Phase::Command;
                self.tx.push_back(0x01);
            }
            8 => {
                // CMD8: SEND_IF_COND (R7)
                self.tx.push_back(self.r1());
                self.tx.push_back(0x00);
                self.tx.push_back(0x00);
                self.tx.push_back(((arg >> 8) & 0x0F) as u8);
                self.tx.push_back((arg & 0xFF) as u8);
            }
            9 | 10 => {
                // CMD9 SEND_CSD / CMD10 SEND_CID: 16-byte register
                let mut reg = [0u8; 16];
                if cmd == 9 {
                    // CSD v2.0 (SDHC): C_SIZE in 512 KiB blocks
                    reg[0] = 0x40;
                    let c_size = (self.sector_count() / 1024).saturating_sub(1) as u32;
                    reg[7] = ((c_size >> 16) & 0x3F) as u8;
                    reg[8] = ((c_size >> 8) & 0xFF) as u8;
                    reg[9] = (c_size & 0xFF) as u8;
                } else {
                    reg[0] = 0x53; // 'S' manufacturer id
                    reg[1..5].copy_from_slice(b"SLAB");
                }
                let crc = crc16_ccitt(&reg);
                self.tx.push_back(self.r1());
                self.tx.push_back(0xFE);
                self.tx.extend(reg);
                self.tx.push_back((crc >> 8) as u8);
                self.tx.push_back(crc as u8);
            }
            12 => {
                // CMD12: STOP_TRANSMISSION
                self.tx.clear();
                self.phase = Phase::Command;
                self.tx.push_back(0xFF);
                self.tx.push_back(self.r1());
            }
            16 => {
                // CMD16: SET_BLOCKLEN
                self.block_len = (arg as usize).max(1);
                self.tx.push_back(self.r1());
            }
            17 => {
                // CMD17: READ_SINGLE_BLOCK
                let sec = self.arg_to_sector(arg);
                self.tx.push_back(self.r1());
                self.queue_sector(sec);
            }
            18 => {
                // CMD18: READ_MULTIPLE_BLOCK
                let sec = self.arg_to_sector(arg);
                self.tx.push_back(self.r1());
                self.queue_sector(sec);
                self.phase = Phase::MultiRead { next_sector: sec + 1 };
            }
            24 => {
                // CMD24: WRITE_BLOCK
                let sec = self.arg_to_sector(arg);
                self.tx.push_back(self.r1());
                self.phase = Phase::WriteWaitToken { sector: sec };
            }
            55 => {
                // CMD55: APP_CMD
                self.app_cmd = true;
                self.tx.push_back(self.r1());
            }
            58 => {
                // CMD58: READ_OCR (R3)
                self.tx.push_back(self.r1());
                let ccs = if self.sdhc { 0x40 } else { 0x00 };
                let busy = if self.idle { 0x00 } else { 0x80 };
                self.tx.push_back(busy | ccs);
                self.tx.push_back(0xFF);
                self.tx.push_back(0x80);
                self.tx.push_back(0x00);
            }
            _ => {
                self.tx.push_back(self.r1() | 0x04);
            }
        }
    }
}

impl SpiTarget for SdCardCore {
    fn transfer(&mut self, mosi: u8) -> u8 {
        match self.phase {
            Phase::WriteWaitToken { sector } => {
                if let Some(b) = self.tx.pop_front() {
                    return b;
                }
                if mosi == 0xFE {
                    self.phase = Phase::WriteData { sector, offset: 0 };
                }
                0xFF
            }
            Phase::WriteData { sector, mut offset } => {
                self.write_buf[offset] = mosi;
                offset += 1;
                if offset >= SECTOR_SIZE {
                    let start = sector * SECTOR_SIZE;
                    if start + SECTOR_SIZE <= self.image.len() {
                        self.image[start..start + SECTOR_SIZE].copy_from_slice(&self.write_buf);
                    }
                    self.phase = Phase::WriteCrc { remaining: 2 };
                } else {
                    self.phase = Phase::WriteData { sector, offset };
                }
                0xFF
            }
            Phase::WriteCrc { remaining } => {
                if remaining <= 1 {
                    self.phase = Phase::Command;
                    // Data accepted token: 0bxxx00101 = 0x05
                    self.tx.push_back(0x05);
                } else {
                    self.phase = Phase::WriteCrc {
                        remaining: remaining - 1,
                    };
                }
                0xFF
            }
            Phase::MultiRead { next_sector } => {
                if self.cmd_len > 0 || (mosi & 0xC0) == 0x40 {
                    self.cmd_buf[self.cmd_len] = mosi;
                    self.cmd_len += 1;
                    if self.cmd_len == 6 {
                        self.cmd_len = 0;
                        self.execute_command();
                    }
                    return self.tx.pop_front().unwrap_or(0xFF);
                }
                if self.tx.is_empty() {
                    self.queue_sector(next_sector);
                    self.phase = Phase::MultiRead {
                        next_sector: next_sector + 1,
                    };
                }
                self.tx.pop_front().unwrap_or(0xFF)
            }
            Phase::Command => {
                if self.cmd_len > 0 || (mosi & 0xC0) == 0x40 {
                    self.cmd_buf[self.cmd_len] = mosi;
                    self.cmd_len += 1;
                    if self.cmd_len == 6 {
                        self.cmd_len = 0;
                        self.execute_command();
                    }
                    return 0xFF;
                }
                self.tx.pop_front().unwrap_or(0xFF)
            }
        }
    }

    fn deselect(&mut self) {
        self.cmd_len = 0;
    }
}

fn crc16_ccitt(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &b in data {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

// ---------------------------------------------------------------------------
// Pin-level SPI Component wrapper (`rust:sd_card`)
// ---------------------------------------------------------------------------

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use slabvolt_component_api::bus::spi::{CsPolarity, SpiBitOrder, SpiMode};
use slabvolt_component_api::{
    AttachCtx, Component, ComponentInfo, ElabCtx, ElabError, ParamValue, PinKind, PinSpec, SolutionView,
};
use slabvolt_core::{Engine, EngineError, Event, SimTime, SyncCtx};

use super::{
    MisoDrive, SpiSlavePhy, add_input_cap, add_miso_driver, decode_pin_event, hook_miso_driver, miso_pad_code, net_of,
    watch_spi_input,
};

const PIN_SCK: u8 = 0;
const PIN_MOSI: u8 = 1;
const PIN_CS: u8 = 2;

/// Pin-level SPI-mode SD/SDHC card component (pins: `VCC`, `GND`, `SCK`, `MOSI`, `MISO`, `CS`).
pub struct SdCard {
    info: ComponentInfo,
    vdd_net: String,
    sck_net: String,
    mosi_net: String,
    cs_net: String,
    device: Arc<Mutex<SdCardCore>>,
    engine: Option<SdCardEngine>,
}

struct SdCardEngine {
    name: String,
    time: SimTime,
    id: u32,
    analog: u32,
    phy: SpiSlavePhy,
    selected: bool,
    last_drive: MisoDrive,
    device: Arc<Mutex<SdCardCore>>,
}

impl SdCardEngine {
    fn sync_miso(&mut self, at: SimTime, cx: &mut SyncCtx<'_>) {
        let drive = if !self.selected {
            MisoDrive::HiZ
        } else if self.phy.miso() {
            MisoDrive::High
        } else {
            MisoDrive::Low
        };
        if drive != self.last_drive {
            self.last_drive = drive;
            cx.schedule(
                at.saturating_add(SimTime::from_ns(20)),
                self.analog,
                miso_pad_code(self.id, drive),
            );
        }
    }
}

impl Engine for SdCardEngine {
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
    fn on_event(&mut self, ev: &Event, cx: &mut SyncCtx<'_>) -> Result<(), EngineError> {
        let Some((pin, high)) = decode_pin_event(ev.code) else {
            return Ok(());
        };
        let mut dev = self.device.lock().expect("SD card model");
        match pin {
            PIN_MOSI => self.phy.set_mosi(high),
            PIN_CS => {
                self.selected = !high;
                self.phy.set_cs(high, &mut *dev);
                drop(dev);
                self.sync_miso(ev.at, cx);
                return Ok(());
            }
            PIN_SCK => {
                self.phy.set_sck(high, &mut *dev);
                drop(dev);
                self.sync_miso(ev.at, cx);
                return Ok(());
            }
            _ => {}
        }
        Ok(())
    }
}

impl SdCard {
    /// Part id of the pack entry.
    pub const PART_ID: &'static str = "generic.sd-card-spi";

    /// Construct a pin-level SD card with 16 zeroed 512-byte sectors (8 KiB).
    #[must_use]
    pub fn new(refdes: &str) -> Self {
        Self::with_core(refdes, SdCardCore::from_bytes(vec![0u8; 16 * SECTOR_SIZE]))
    }

    /// Construct a pin-level SD card backed by `core`.
    #[must_use]
    pub fn with_core(refdes: &str, core: SdCardCore) -> Self {
        let pins = [
            ("VCC", PinKind::Power),
            ("GND", PinKind::Ground),
            ("SCK", PinKind::Input),
            ("MOSI", PinKind::Input),
            ("MISO", PinKind::Output),
            ("CS", PinKind::Input),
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
            device: Arc::new(Mutex::new(core)),
            engine: None,
        }
    }

    /// Construct from circuit parameters (optional `sectors` count, default 16).
    ///
    /// # Errors
    /// Returns `ElabError` if `sectors` is not a positive number.
    pub fn from_params(refdes: &str, params: &BTreeMap<String, ParamValue>) -> Result<Self, ElabError> {
        let sectors = match params.get("sectors") {
            None => 16usize,
            Some(ParamValue::Number(n)) if *n >= 1.0 && n.is_finite() => (*n as usize).min(65_536),
            Some(_) => {
                return Err(ElabError::msg(format!(
                    "{refdes}: parameter sectors must be a positive number"
                )));
            }
        };
        Ok(Self::with_core(
            refdes,
            SdCardCore::from_bytes(vec![0u8; sectors * SECTOR_SIZE]),
        ))
    }

    /// Shared handle to the underlying SD card protocol model.
    #[must_use]
    pub fn device(&self) -> Arc<Mutex<SdCardCore>> {
        Arc::clone(&self.device)
    }
}

impl Component for SdCard {
    fn info(&self) -> &ComponentInfo {
        &self.info
    }

    fn elaborate(&mut self, cx: &mut dyn ElabCtx) -> Result<(), ElabError> {
        let vdd = cx.pin_node("VCC")?;
        let gnd = cx.pin_node("GND")?;
        let sck = cx.pin_node("SCK")?;
        let mosi = cx.pin_node("MOSI")?;
        let miso = cx.pin_node("MISO")?;
        let cs = cx.pin_node("CS")?;
        self.vdd_net = net_of(cx, vdd);
        self.sck_net = net_of(cx, sck);
        self.mosi_net = net_of(cx, mosi);
        self.cs_net = net_of(cx, cs);
        let prefix = self.info.refdes.to_ascii_lowercase();
        add_input_cap(cx, &format!("{prefix}.sck_ci"), sck, gnd)?;
        add_input_cap(cx, &format!("{prefix}.mosi_ci"), mosi, gnd)?;
        add_input_cap(cx, &format!("{prefix}.cs_ci"), cs, gnd)?;
        add_miso_driver(cx, &prefix, vdd, miso, gnd)?;
        Ok(())
    }

    fn attach(&mut self, cx: &mut dyn AttachCtx) -> Result<(), ElabError> {
        let refdes = self.info.refdes.clone();
        let prefix = refdes.to_ascii_lowercase();
        let id = cx
            .own_engine_id()
            .ok_or_else(|| ElabError::msg(format!("{refdes}: no engine id for SD card")))?;
        let analog = cx.analog_id();
        let _sck_hi = watch_spi_input(cx, &refdes, &self.vdd_net, &self.sck_net, PIN_SCK, id)?;
        let mosi_hi = watch_spi_input(cx, &refdes, &self.vdd_net, &self.mosi_net, PIN_MOSI, id)?;
        let cs_hi = watch_spi_input(cx, &refdes, &self.vdd_net, &self.cs_net, PIN_CS, id)?;
        hook_miso_driver(cx.analog(), &prefix, id);
        let mut phy = SpiSlavePhy::new(SpiMode::Mode0, SpiBitOrder::MsbFirst, CsPolarity::ActiveLow);
        phy.set_mosi(mosi_hi);
        {
            let mut dev = self.device.lock().expect("SD card model");
            phy.set_cs(cs_hi, &mut *dev);
        }
        self.engine = Some(SdCardEngine {
            name: format!("{refdes} SD Card"),
            time: SimTime::ZERO,
            id,
            analog,
            phy,
            selected: !cs_hi,
            last_drive: MisoDrive::HiZ,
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
