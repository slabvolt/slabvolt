//! MPU-6050 (TDK InvenSense PS-MPU-6000A-00 Rev. 3.4) I²C sensor tests
//! at both transaction level and pin level (roadmap B2).

use slabvolt_analog::netlist::{BuildEnv, add_deck};
use slabvolt_component_api::bus::i2c::{I2cEvent, I2cMode, I2cOp};
use slabvolt_component_api::{Component, ComponentInfo, ElabCtx, ElabError, PinKind, PinSpec, SolutionView};
use slabvolt_components::i2c::mpu6050::{Mpu6050, Mpu6050Core, Mpu6050Motion, reg};
use slabvolt_components::i2c::{I2cBus, I2cScriptedController};
use slabvolt_core::SimTime;
use slabvolt_engine::{EngineBuilder, SessionConfig};

fn read_bytes(events: &[I2cEvent]) -> Vec<u8> {
    let mut in_read = false;
    let mut out = Vec::new();
    for &ev in events {
        match ev {
            I2cEvent::Address { read, ack, .. } => in_read = read && ack,
            I2cEvent::Data { byte, .. } if in_read => out.push(byte),
            I2cEvent::Stop => in_read = false,
            _ => {}
        }
    }
    out
}

#[test]
fn transaction_level_who_am_i_wake_and_burst_read() {
    let mut core = Mpu6050Core::new(false);
    core.set_motion(Mpu6050Motion {
        accel_g: [0.0, 0.0, 1.0],
        gyro_dps: [131.0, -65.5, 0.0],
        temp_c: 25.0,
    });

    let mut bus = I2cBus::new();
    bus.add(Box::new(core));

    // 1. WHO_AM_I returns 0x68 even while sleeping.
    let ev = bus.run(&[I2cOp::WriteRead {
        addr: 0x68,
        data: vec![reg::WHO_AM_I],
        len: 1,
    }]);
    assert_eq!(read_bytes(&ev), vec![0x68]);

    // 2. While sleeping (PWR_MGMT_1 = 0x40), accel reads 0.
    let ev = bus.run(&[I2cOp::WriteRead {
        addr: 0x68,
        data: vec![reg::ACCEL_XOUT_H],
        len: 6,
    }]);
    assert_eq!(read_bytes(&ev), vec![0; 6]);

    // 3. Clear SLEEP bit in PWR_MGMT_1 and burst-read 14 bytes (accel + temp + gyro).
    let ev = bus.run(&[
        I2cOp::Write {
            addr: 0x68,
            data: vec![reg::PWR_MGMT_1, 0x00],
        },
        I2cOp::WriteRead {
            addr: 0x68,
            data: vec![reg::ACCEL_XOUT_H],
            len: 14,
        },
    ]);
    let raw = read_bytes(&ev);
    assert_eq!(raw.len(), 14);
    let az = i16::from_be_bytes([raw[4], raw[5]]);
    let temp_raw = i16::from_be_bytes([raw[6], raw[7]]);
    let gx = i16::from_be_bytes([raw[8], raw[9]]);
    let gy = i16::from_be_bytes([raw[10], raw[11]]);
    assert!((az - 16384).abs() <= 1, "az={az}");
    let temp_c = f64::from(temp_raw) / 340.0 + 36.53;
    assert!((temp_c - 25.0).abs() < 0.05, "temp_c={temp_c}");
    assert!((f64::from(gx) / 131.0 - 131.0).abs() < 0.2, "gx={gx}");
    assert!((f64::from(gy) / 131.0 - (-65.5)).abs() < 0.2, "gy={gy}");
}

#[test]
fn ad0_high_selects_address_0x69_and_0x68_nacks() {
    let mut bus = I2cBus::new();
    bus.add(Box::new(Mpu6050Core::new(true)));
    let ev68 = bus.run(&[I2cOp::WriteRead {
        addr: 0x68,
        data: vec![reg::WHO_AM_I],
        len: 1,
    }]);
    assert!(
        read_bytes(&ev68).is_empty(),
        "0x68 should NACK when AD0 is high: {ev68:?}"
    );
    let ev69 = bus.run(&[I2cOp::WriteRead {
        addr: 0x69,
        data: vec![reg::WHO_AM_I],
        len: 1,
    }]);
    assert_eq!(read_bytes(&ev69), vec![0x68]);
}

struct Bench {
    info: ComponentInfo,
    deck: String,
}

impl Component for Bench {
    fn info(&self) -> &ComponentInfo {
        &self.info
    }
    fn elaborate(&mut self, cx: &mut dyn ElabCtx) -> Result<(), ElabError> {
        let deck =
            slabvolt_netlist::spice::parse_str(&format!("bench\n{}\n.end\n", self.deck)).map_err(ElabError::msg)?;
        let mut w = Vec::new();
        add_deck(cx.circuit_mut(), &deck, &BuildEnv::default(), &mut w).map_err(ElabError::msg)
    }
    fn terminal_currents(&self, _view: &dyn SolutionView, out: &mut [f64]) {
        out.fill(0.0);
    }
    fn reports_terminal_currents(&self) -> bool {
        false
    }
}

#[test]
fn pin_level_mpu6050_reads_who_am_i_over_real_pullups() {
    let nets = ["vdd", "sda", "scl"];
    let mut eng = EngineBuilder::new("gnd");
    for n in nets {
        eng.net(n);
    }
    let bench = Bench {
        info: ComponentInfo {
            part_id: "test.bench".into(),
            refdes: "BENCH".into(),
            pins: nets
                .iter()
                .map(|n| PinSpec {
                    name: (*n).into(),
                    kind: PinKind::Passive,
                })
                .collect(),
        },
        deck: "VDD vdd 0 DC 3.3\nRPSDA vdd sda 4.7k\nRPSCL vdd scl 4.7k\nCBSDA sda 0 50p\nCBSCL scl 0 50p".into(),
    };
    eng.add(
        Box::new(bench),
        &[("vdd", "vdd"), ("sda", "sda"), ("scl", "scl")],
        &[],
        0,
    )
    .unwrap();

    let ctl = I2cScriptedController::new(
        "U1",
        I2cMode::Standard,
        100e3,
        vec![I2cOp::WriteRead {
            addr: 0x68,
            data: vec![reg::WHO_AM_I],
            len: 1,
        }],
    )
    .with_start(SimTime::from_us(20));
    let ctl_log = ctl.log();
    eng.add(
        Box::new(ctl),
        &[("SDA", "sda"), ("SCL", "scl"), ("VDD", "vdd"), ("GND", "gnd")],
        &[],
        0,
    )
    .unwrap();

    let mpu = Mpu6050::new("U2");
    eng.add(
        Box::new(mpu),
        &[
            ("VCC", "vdd"),
            ("GND", "gnd"),
            ("SCL", "scl"),
            ("SDA", "sda"),
            ("AD0", "gnd"),
        ],
        &[],
        0,
    )
    .unwrap();

    let mut session = eng
        .elaborate()
        .unwrap()
        .into_session(SessionConfig {
            quantum: SimTime::from_us(1),
            max_step: 2e-7,
            ..SessionConfig::default()
        })
        .unwrap();
    session.run_until(SimTime::from_us(500)).unwrap();
    let events = &ctl_log.lock().unwrap().events;
    assert_eq!(read_bytes(events), vec![0x68]);
}
