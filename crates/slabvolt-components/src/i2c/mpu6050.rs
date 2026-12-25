//! TDK InvenSense MPU-6050 6-axis IMU (accelerometer + gyroscope + temperature)
//! on I²C (roadmap B2, datasheet PS-MPU-6000A-00 Rev. 3.4).
//!
//! [`Mpu6050Core`] is the protocol model shared by both simulation levels;
//! [`Mpu6050`] puts it on pins (VCC, GND, SCL, SDA, AD0) with a real open-drain
//! SDA stage and Table 10 input thresholds.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use slabvolt_analog::AnalogEngine;
use slabvolt_analog::devices::{Capacitor, PinDriver};
use slabvolt_analog::engine::SetParam;
use slabvolt_component_api::bus::BusPort;
use slabvolt_component_api::bus::i2c::{CI_MAX, I2cLine, I2cTarget, VOL_MAX};
use slabvolt_component_api::{
    AttachCtx, Component, ComponentInfo, ElabCtx, ElabError, ParamValue, PinKind, PinSpec, SolutionView,
};
use slabvolt_core::{Engine, EngineError, Event, SimTime, SyncCtx};

use super::phy::TargetPhy;
use super::{Nets, OpenDrainPad, attach_pads, decode_level, pad_code};

/// Register addresses from the MPU-6050 Register Map (RM-MPU-6000A-00 Rev. 4.2).
pub mod reg {
    /// Sample rate divider.
    pub const SMPLRT_DIV: u8 = 0x19;
    /// External sync & DLPF configuration.
    pub const CONFIG: u8 = 0x1A;
    /// Gyroscope full-scale configuration (bits 4:3 = FS_SEL).
    pub const GYRO_CONFIG: u8 = 0x1B;
    /// Accelerometer full-scale configuration (bits 4:3 = AFS_SEL).
    pub const ACCEL_CONFIG: u8 = 0x1C;
    /// Interrupt enable.
    pub const INT_ENABLE: u8 = 0x38;
    /// Interrupt status.
    pub const INT_STATUS: u8 = 0x3A;
    /// First byte of the 14-byte sensor burst (ACCEL_XOUT_H..GYRO_ZOUT_L).
    pub const ACCEL_XOUT_H: u8 = 0x3B;
    /// Temperature high byte.
    pub const TEMP_OUT_H: u8 = 0x41;
    /// Gyroscope X high byte.
    pub const GYRO_XOUT_H: u8 = 0x43;
    /// Power management 1 (reset value 0x40 = SLEEP).
    pub const PWR_MGMT_1: u8 = 0x6B;
    /// Power management 2.
    pub const PWR_MGMT_2: u8 = 0x6C;
    /// Device identity register (always reads 0x68).
    pub const WHO_AM_I: u8 = 0x75;
}

/// Default 7-bit I²C address when `AD0` is low.
pub const ADDR_AD0_LOW: u8 = 0x68;
/// Alternate 7-bit I²C address when `AD0` is high.
pub const ADDR_AD0_HIGH: u8 = 0x69;
/// Constant value returned by [`reg::WHO_AM_I`].
pub const WHO_AM_I_VALUE: u8 = 0x68;

/// Physical motion & temperature stimulus applied to an [`Mpu6050Core`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mpu6050Motion {
    /// Acceleration along X, Y, Z in standard gravity (g).
    pub accel_g: [f64; 3],
    /// Angular rate around X, Y, Z in degrees per second (°/s).
    pub gyro_dps: [f64; 3],
    /// Die temperature in °C.
    pub temp_c: f64,
}

impl Default for Mpu6050Motion {
    fn default() -> Self {
        Self {
            accel_g: [0.0, 0.0, 1.0],
            gyro_dps: [0.0, 0.0, 0.0],
            temp_c: 25.0,
        }
    }
}

/// Protocol model of the MPU-6050, shared by transaction and pin levels.
#[derive(Debug, Clone)]
pub struct Mpu6050Core {
    ad0_high: bool,
    motion: Mpu6050Motion,
    smplrt_div: u8,
    config: u8,
    gyro_config: u8,
    accel_config: u8,
    int_enable: u8,
    pwr_mgmt_1: u8,
    pwr_mgmt_2: u8,
    ptr: u8,
    expect_reg: bool,
}

impl Mpu6050Core {
    /// A freshly reset MPU-6050 (starts in SLEEP mode, `PWR_MGMT_1 = 0x40`).
    #[must_use]
    pub fn new(ad0_high: bool) -> Self {
        Self {
            ad0_high,
            motion: Mpu6050Motion::default(),
            smplrt_div: 0,
            config: 0,
            gyro_config: 0,
            accel_config: 0,
            int_enable: 0,
            pwr_mgmt_1: 0x40,
            pwr_mgmt_2: 0,
            ptr: 0,
            expect_reg: false,
        }
    }

    /// Update the physical acceleration, angular rate and temperature stimulus.
    pub fn set_motion(&mut self, motion: Mpu6050Motion) {
        self.motion = motion;
    }

    /// Current stimulus.
    #[must_use]
    pub const fn motion(&self) -> Mpu6050Motion {
        self.motion
    }

    /// Set the `AD0` address-select pin level.
    pub fn set_ad0_high(&mut self, high: bool) {
        self.ad0_high = high;
    }

    /// Active 7-bit I²C address.
    #[must_use]
    pub const fn address(&self) -> u8 {
        if self.ad0_high { ADDR_AD0_HIGH } else { ADDR_AD0_LOW }
    }

    fn sleeping(&self) -> bool {
        (self.pwr_mgmt_1 & 0x40) != 0
    }

    fn reset(&mut self) {
        let ad0 = self.ad0_high;
        let motion = self.motion;
        *self = Self::new(ad0);
        self.motion = motion;
    }

    fn accel_lsb_per_g(&self) -> f64 {
        match (self.accel_config >> 3) & 0x03 {
            0 => 16_384.0,
            1 => 8_192.0,
            2 => 4_096.0,
            _ => 2_048.0,
        }
    }

    fn gyro_lsb_per_dps(&self) -> f64 {
        match (self.gyro_config >> 3) & 0x03 {
            0 => 131.0,
            1 => 65.5,
            2 => 32.8,
            _ => 16.4,
        }
    }

    fn quantize_i16(val: f64) -> [u8; 2] {
        let clamped = val.round().clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        clamped.to_be_bytes()
    }

    fn sensor_burst(&self) -> [u8; 14] {
        if self.sleeping() {
            return [0; 14];
        }
        let a_scale = self.accel_lsb_per_g();
        let g_scale = self.gyro_lsb_per_dps();
        let ax = Self::quantize_i16(self.motion.accel_g[0] * a_scale);
        let ay = Self::quantize_i16(self.motion.accel_g[1] * a_scale);
        let az = Self::quantize_i16(self.motion.accel_g[2] * a_scale);
        let temp = Self::quantize_i16((self.motion.temp_c - 36.53) * 340.0);
        let gx = Self::quantize_i16(self.motion.gyro_dps[0] * g_scale);
        let gy = Self::quantize_i16(self.motion.gyro_dps[1] * g_scale);
        let gz = Self::quantize_i16(self.motion.gyro_dps[2] * g_scale);
        [
            ax[0], ax[1], ay[0], ay[1], az[0], az[1], temp[0], temp[1], gx[0], gx[1], gy[0], gy[1], gz[0], gz[1],
        ]
    }

    fn read_reg(&self, addr: u8) -> u8 {
        match addr {
            reg::SMPLRT_DIV => self.smplrt_div,
            reg::CONFIG => self.config,
            reg::GYRO_CONFIG => self.gyro_config,
            reg::ACCEL_CONFIG => self.accel_config,
            reg::INT_ENABLE => self.int_enable,
            reg::INT_STATUS => u8::from(!self.sleeping()),
            0x3B..=0x48 => self.sensor_burst()[(addr - 0x3B) as usize],
            reg::PWR_MGMT_1 => self.pwr_mgmt_1,
            reg::PWR_MGMT_2 => self.pwr_mgmt_2,
            reg::WHO_AM_I => WHO_AM_I_VALUE,
            _ => 0,
        }
    }

    fn write_reg(&mut self, addr: u8, val: u8) {
        match addr {
            reg::SMPLRT_DIV => self.smplrt_div = val,
            reg::CONFIG => self.config = val,
            reg::GYRO_CONFIG => self.gyro_config = val,
            reg::ACCEL_CONFIG => self.accel_config = val,
            reg::INT_ENABLE => self.int_enable = val,
            reg::PWR_MGMT_1 => {
                if (val & 0x80) != 0 {
                    self.reset();
                } else {
                    self.pwr_mgmt_1 = val & 0x7F;
                }
            }
            reg::PWR_MGMT_2 => self.pwr_mgmt_2 = val,
            _ => {}
        }
    }
}

impl I2cTarget for Mpu6050Core {
    fn responds_to(&self, addr: u8) -> bool {
        addr == self.address()
    }

    fn addressed(&mut self, read: bool) -> bool {
        self.expect_reg = !read;
        true
    }

    fn write(&mut self, byte: u8) -> bool {
        if self.expect_reg {
            self.ptr = byte;
            self.expect_reg = false;
        } else {
            self.write_reg(self.ptr, byte);
            self.ptr = self.ptr.wrapping_add(1);
        }
        true
    }

    fn read(&mut self) -> u8 {
        let v = self.read_reg(self.ptr);
        self.ptr = self.ptr.wrapping_add(1);
        v
    }
}

/// Pin-level MPU-6050 component (pins: `VCC`, `GND`, `SCL`, `SDA`, `AD0`).
pub struct Mpu6050 {
    info: ComponentInfo,
    pad: OpenDrainPad,
    nets: Nets,
    ad0_net: String,
    device: Arc<Mutex<Mpu6050Core>>,
    engine: Option<Mpu6050Engine>,
}

struct Mpu6050Engine {
    name: String,
    time: SimTime,
    id: u32,
    analog: u32,
    phy: TargetPhy,
    device: Arc<Mutex<Mpu6050Core>>,
}

impl Engine for Mpu6050Engine {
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
        if let Some((line, high)) = decode_level(ev.code) {
            let mut dev = self.device.lock().expect("MPU-6050 model");
            dev.at(ev.at);
            if let Some(sink) = self.phy.line(line, high, &mut *dev) {
                cx.schedule(
                    ev.at.saturating_add(SimTime::from_ns(100)),
                    self.analog,
                    pad_code(self.id, I2cLine::Sda, sink),
                );
            }
        }
        Ok(())
    }
}

impl Mpu6050 {
    /// Part id of the pack entry.
    pub const PART_ID: &'static str = "tdk.mpu6050";

    /// Construct a pin-level MPU-6050 component.
    #[must_use]
    pub fn new(refdes: &str) -> Self {
        let pins = [
            ("VCC", PinKind::Power),
            ("GND", PinKind::Ground),
            ("SCL", PinKind::Input),
            ("SDA", PinKind::Bidir),
            ("AD0", PinKind::Input),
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
            pad: OpenDrainPad {
                r_on: VOL_MAX / 3.0e-3,
                c_pin: CI_MAX,
            },
            nets: Nets::default(),
            ad0_net: String::new(),
            device: Arc::new(Mutex::new(Mpu6050Core::new(false))),
            engine: None,
        }
    }

    /// Construct from circuit parameters (`accel_x/y/z` in g, `gyro_x/y/z` in °/s, `temperature` in °C).
    ///
    /// # Errors
    /// Returns [`ElabError`] if any parameter has the wrong type.
    pub fn from_params(refdes: &str, params: &BTreeMap<String, ParamValue>) -> Result<Self, ElabError> {
        let mut motion = Mpu6050Motion::default();
        let num = |k: &str| -> Result<Option<f64>, ElabError> {
            match params.get(k) {
                None => Ok(None),
                Some(ParamValue::Number(x)) => Ok(Some(*x)),
                Some(_) => Err(ElabError::msg(format!("{refdes}: parameter {k} must be a number"))),
            }
        };
        if let Some(v) = num("accel_x")? {
            motion.accel_g[0] = v;
        }
        if let Some(v) = num("accel_y")? {
            motion.accel_g[1] = v;
        }
        if let Some(v) = num("accel_z")? {
            motion.accel_g[2] = v;
        }
        if let Some(v) = num("gyro_x")? {
            motion.gyro_dps[0] = v;
        }
        if let Some(v) = num("gyro_y")? {
            motion.gyro_dps[1] = v;
        }
        if let Some(v) = num("gyro_z")? {
            motion.gyro_dps[2] = v;
        }
        if let Some(v) = num("temperature")? {
            motion.temp_c = v;
        }
        let part = Self::new(refdes);
        part.device.lock().expect("MPU-6050 model").set_motion(motion);
        Ok(part)
    }

    /// Shared handle to the protocol model.
    #[must_use]
    pub fn device(&self) -> Arc<Mutex<Mpu6050Core>> {
        Arc::clone(&self.device)
    }
}

impl Component for Mpu6050 {
    fn info(&self) -> &ComponentInfo {
        &self.info
    }
    fn bus_ports(&self) -> Vec<BusPort> {
        vec![BusPort::i2c("i2c", "SDA", "SCL")]
    }
    fn elaborate(&mut self, cx: &mut dyn ElabCtx) -> Result<(), ElabError> {
        self.nets = Nets::read_pins(cx, "SDA", "SCL", "VCC")?;
        let ad0 = cx.pin_node("AD0")?;
        self.ad0_net = crate::net_name(cx.circuit_mut(), ad0);
        let name = self.info.refdes.to_ascii_lowercase();
        let gnd = cx.pin_node("GND")?;
        let sda = cx.pin_node("SDA")?;
        let scl = cx.pin_node("SCL")?;
        cx.add_device(Box::new(PinDriver::new(
            &format!("{name}.sda_od"),
            sda,
            gnd,
            0.0,
            PinDriver::HI_Z,
        )))?;
        cx.add_device(Box::new(Capacitor::new(
            &format!("{name}.sda_ci"),
            sda,
            gnd,
            self.pad.c_pin,
            None,
        )))?;
        cx.add_device(Box::new(Capacitor::new(
            &format!("{name}.scl_ci"),
            scl,
            gnd,
            self.pad.c_pin,
            None,
        )))?;
        Ok(())
    }
    fn attach(&mut self, cx: &mut dyn AttachCtx) -> Result<(), ElabError> {
        let refdes = self.info.refdes.clone();
        let name = refdes.to_ascii_lowercase();
        let (id, analog, scl, sda) = attach_pads(cx, &refdes, &name, &self.nets, self.pad, false)?;
        let ad0_high = cx
            .analog()
            .value(&format!("v({})", self.ad0_net))
            .zip(cx.analog().value(&format!("v({})", self.nets.vdd)))
            .is_some_and(|(vad0, vdd)| vad0 >= 0.5 * vdd.max(1.0));
        self.device.lock().expect("MPU-6050 model").set_ad0_high(ad0_high);
        let analog_engine: &mut AnalogEngine = cx.analog();
        for sink in [false, true] {
            analog_engine.on_code(
                pad_code(id, I2cLine::Sda, sink),
                vec![SetParam {
                    device: format!("{name}.sda_od"),
                    param: "r".into(),
                    value: if sink { self.pad.r_on } else { PinDriver::HI_Z },
                }],
            );
        }
        self.engine = Some(Mpu6050Engine {
            name: format!("{refdes} MPU-6050"),
            time: SimTime::ZERO,
            id,
            analog,
            phy: TargetPhy::new(scl, sda),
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
