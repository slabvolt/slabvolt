//! B5 Logic analyser protocol decoders (SPI, I²C, UART) and export (VCD,
//! sigrok `.sr`, decoded CSV) — including the end-to-end BME280 capture test.

use slabvolt_analog::netlist::{BuildEnv, add_deck};
use slabvolt_component_api::bus::i2c::{I2cEvent, I2cMode, I2cOp};
use slabvolt_component_api::bus::spi::{CsPolarity, SpiBitOrder, SpiEvent, SpiMode};
use slabvolt_component_api::{Component, ComponentInfo, ElabCtx, ElabError, PinKind, PinSpec, SolutionView};
use slabvolt_components::i2c::I2cScriptedController;
use slabvolt_components::i2c::bme280::{Bme280, T_STARTUP, reg};
use slabvolt_core::SimTime;
use slabvolt_engine::{EngineBuilder, SessionConfig};
use slabvolt_instruments::i2c::{TimedI2cEvent, write_i2c_csv};
use slabvolt_instruments::spi::{SpiConfig, decode_spi_channels, write_spi_csv};
use slabvolt_instruments::uart::{UartConfig, UartDataBits, UartParity, UartStopBits, write_uart_csv};
use slabvolt_instruments::{I2cDecoder, LogicAnalyser, LogicChannel, Signal, UartDecoder, UartEvent};

fn channel_from_edges(name: &str, initial: (f64, bool), edges: Vec<(f64, bool)>) -> LogicChannel {
    let signal: Signal = name.parse().expect("valid digital signal");
    let mut analyser = LogicAnalyser::ideal(vec![signal]).expect("ideal analyser");
    let ch = &mut analyser.channels[0];
    ch.initial = Some(initial);
    ch.edges = edges;
    analyser.channels.remove(0)
}

/// Synthesise SPI waveforms for one CS-framed transfer in any SPI mode and bit order.
fn synth_spi(
    mode: SpiMode,
    order: SpiBitOrder,
    cs_pol: CsPolarity,
    pairs: &[(u8, u8)],
) -> (LogicChannel, LogicChannel, LogicChannel, LogicChannel) {
    let cpol = matches!(mode, SpiMode::Mode2 | SpiMode::Mode3);
    let cpha = matches!(mode, SpiMode::Mode1 | SpiMode::Mode3);
    let cs_idle = matches!(cs_pol, CsPolarity::ActiveLow);
    let cs_active = !cs_idle;

    let half_period = 1e-6; // 500 kHz SCK
    let mut t = 0.0;
    let mut sck_edges = Vec::new();
    let mut mosi_edges = Vec::new();
    let mut miso_edges = Vec::new();
    let mut cs_edges = Vec::new();

    let mut mosi_lvl = false;
    let mut miso_lvl = false;

    let set_data = |t: f64,
                    mosi_bit: bool,
                    miso_bit: bool,
                    mosi_lvl: &mut bool,
                    miso_lvl: &mut bool,
                    mosi_edges: &mut Vec<(f64, bool)>,
                    miso_edges: &mut Vec<(f64, bool)>| {
        if mosi_bit != *mosi_lvl {
            mosi_edges.push((t, mosi_bit));
            *mosi_lvl = mosi_bit;
        }
        if miso_bit != *miso_lvl {
            miso_edges.push((t, miso_bit));
            *miso_lvl = miso_bit;
        }
    };

    t += half_period;
    cs_edges.push((t, cs_active));

    for &(tx, rx) in pairs {
        for bit_idx in 0..8 {
            let shift = match order {
                SpiBitOrder::MsbFirst => 7 - bit_idx,
                SpiBitOrder::LsbFirst => bit_idx,
            };
            let mosi_bit = (tx >> shift) & 1 != 0;
            let miso_bit = (rx >> shift) & 1 != 0;

            if !cpha {
                // CPHA = 0: drive before leading edge, sample on leading edge.
                t += half_period * 0.5;
                set_data(
                    t,
                    mosi_bit,
                    miso_bit,
                    &mut mosi_lvl,
                    &mut miso_lvl,
                    &mut mosi_edges,
                    &mut miso_edges,
                );
                t += half_period * 0.5;
                sck_edges.push((t, !cpol)); // leading edge (sample)
                t += half_period;
                sck_edges.push((t, cpol)); // trailing edge
            } else {
                // CPHA = 1: leading edge shifts out data, trailing edge samples.
                t += half_period;
                sck_edges.push((t, !cpol)); // leading edge
                t += half_period * 0.25;
                set_data(
                    t,
                    mosi_bit,
                    miso_bit,
                    &mut mosi_lvl,
                    &mut miso_lvl,
                    &mut mosi_edges,
                    &mut miso_edges,
                );
                t += half_period * 0.75;
                sck_edges.push((t, cpol)); // trailing edge (sample)
            }
        }
    }

    t += half_period;
    cs_edges.push((t, cs_idle));

    (
        channel_from_edges("d(U1.SCK)", (0.0, cpol), sck_edges),
        channel_from_edges("d(U1.MOSI)", (0.0, false), mosi_edges),
        channel_from_edges("d(U1.MISO)", (0.0, false), miso_edges),
        channel_from_edges("d(U1.CS)", (0.0, cs_idle), cs_edges),
    )
}

#[test]
fn spi_decoder_handles_all_four_modes_and_bit_orders() {
    let pairs = [(0x9F, 0xEF), (0x00, 0x40), (0xA5, 0x5A)];
    for mode in [SpiMode::Mode0, SpiMode::Mode1, SpiMode::Mode2, SpiMode::Mode3] {
        for order in [SpiBitOrder::MsbFirst, SpiBitOrder::LsbFirst] {
            for cs_pol in [CsPolarity::ActiveLow, CsPolarity::ActiveHigh] {
                let (sck, mosi, miso, cs) = synth_spi(mode, order, cs_pol, &pairs);
                let cfg = SpiConfig {
                    mode,
                    bit_order: order,
                    cs_polarity: cs_pol,
                };
                let events = decode_spi_channels(cfg, &sck, Some(&mosi), Some(&miso), Some(&cs));
                let kinds: Vec<SpiEvent> = events.iter().map(|e| e.event).collect();
                assert_eq!(
                    kinds,
                    vec![
                        SpiEvent::Select,
                        SpiEvent::Transfer {
                            mosi: Some(0x9F),
                            miso: Some(0xEF)
                        },
                        SpiEvent::Transfer {
                            mosi: Some(0x00),
                            miso: Some(0x40)
                        },
                        SpiEvent::Transfer {
                            mosi: Some(0xA5),
                            miso: Some(0x5A)
                        },
                        SpiEvent::Deselect,
                    ],
                    "mode={mode:?} order={order:?} cs_pol={cs_pol:?}"
                );
            }
        }
    }
}

#[test]
fn spi_decoder_supports_optional_cs_single_line_and_csv() {
    let (sck, mosi, _miso, _cs) = synth_spi(
        SpiMode::Mode0,
        SpiBitOrder::MsbFirst,
        CsPolarity::ActiveLow,
        &[(0xAB, 0xCD)],
    );
    let events = decode_spi_channels(SpiConfig::default(), &sck, Some(&mosi), None, None);
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].event,
        SpiEvent::Transfer {
            mosi: Some(0xAB),
            miso: None
        }
    );

    let mut csv = Vec::new();
    write_spi_csv(&events, &mut csv).unwrap();
    let text = String::from_utf8(csv).unwrap();
    assert!(text.starts_with("time_s,event,mosi,miso\n"));
    assert!(text.contains(",transfer,0xAB,\n"), "got: {text}");
}

/// Synthesise a UART channel for arbitrary framing (5..8 data bits, parity, stop bits).
fn synth_uart(cfg: UartConfig, bytes: &[u8], corrupt_parity: bool) -> LogicChannel {
    let bit = 1.0 / cfg.baud;
    let mut t = 2.0 * bit;
    let mut edges = Vec::new();
    let mut lvl = true;
    let mut push = |t: f64, next: bool| {
        if next != lvl {
            edges.push((t, next));
            lvl = next;
        }
    };

    for &b in bytes {
        // Start bit (low)
        push(t, false);
        t += bit;

        let n_bits = cfg.data_bits.count();
        let mut ones = 0u32;
        for i in 0..n_bits {
            let bit_val = (b >> i) & 1 != 0;
            if bit_val {
                ones += 1;
            }
            push(t, bit_val);
            t += bit;
        }

        if let Some(p_bit) = match cfg.parity {
            UartParity::None => None,
            UartParity::Even => Some((!ones.is_multiple_of(2)) ^ corrupt_parity),
            UartParity::Odd => Some(ones.is_multiple_of(2) ^ corrupt_parity),
        } {
            push(t, p_bit);
            t += bit;
        }

        // Stop bits (high)
        push(t, true);
        t += cfg.stop_bits.bit_times() * bit;
    }

    channel_from_edges("d(U1.TX)", (0.0, true), edges)
}

#[test]
fn uart_decoder_handles_parity_data_bits_stop_bits_and_csv() {
    let cfg_7e1 = UartConfig {
        baud: 115_200.0,
        data_bits: UartDataBits::Seven,
        parity: UartParity::Even,
        stop_bits: UartStopBits::One,
    };
    let ch = synth_uart(cfg_7e1, b"OK", false);
    let ev = UartDecoder::decode_channel(cfg_7e1, &ch);
    assert_eq!(UartDecoder::text(&ev), "OK");

    let ch_bad = synth_uart(cfg_7e1, b"A", true);
    let ev_bad = UartDecoder::decode_channel(cfg_7e1, &ch_bad);
    assert!(
        matches!(ev_bad.as_slice(), [UartEvent::ParityError(_)]),
        "expected parity error, got {ev_bad:?}"
    );

    let cfg_8o2 = UartConfig {
        baud: 9600.0,
        data_bits: UartDataBits::Eight,
        parity: UartParity::Odd,
        stop_bits: UartStopBits::Two,
    };
    let ch_8o2 = synth_uart(cfg_8o2, b"Hi!", false);
    let ev_8o2 = UartDecoder::decode_channel(cfg_8o2, &ch_8o2);
    assert_eq!(UartDecoder::text(&ev_8o2), "Hi!");

    let mut csv = Vec::new();
    write_uart_csv(&ev, &mut csv).unwrap();
    let text = String::from_utf8(csv).unwrap();
    assert!(text.starts_with("time_s,event,byte,char\n"));
    assert!(text.contains(",byte,0x4F,O\n"), "got: {text}");
    assert!(text.contains(",byte,0x4B,K\n"), "got: {text}");
}

// ── Minimal ZIP reader for verifying sigrok .sr archives ────────────────────

fn read_zip_entries(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut entries = Vec::new();
    let mut pos = 0;
    while pos + 30 <= bytes.len() && &bytes[pos..pos + 4] == b"PK\x03\x04" {
        let method = u16::from_le_bytes([bytes[pos + 8], bytes[pos + 9]]);
        assert_eq!(method, 0, "expected STORED ZIP entry");
        let comp_size = u32::from_le_bytes(bytes[pos + 18..pos + 22].try_into().unwrap()) as usize;
        let name_len = u16::from_le_bytes([bytes[pos + 26], bytes[pos + 27]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[pos + 28], bytes[pos + 29]]) as usize;
        let name_start = pos + 30;
        let data_start = name_start + name_len + extra_len;
        let name = String::from_utf8(bytes[name_start..name_start + name_len].to_vec()).unwrap();
        let data = bytes[data_start..data_start + comp_size].to_vec();
        entries.push((name, data));
        pos = data_start + comp_size;
    }
    entries
}

/// Minimal VCD parser that reconstructs (channel_name -> LogicChannel) from our VCD output.
fn parse_vcd_channels(vcd: &str) -> Vec<(String, LogicChannel)> {
    let mut id_to_idx: Vec<(String, String)> = Vec::new();
    let mut timescale_s = 1e-12;
    let mut in_defs = true;
    let mut cur_t = 0.0;
    let mut initials: Vec<Option<(f64, bool)>> = Vec::new();
    let mut edges: Vec<Vec<(f64, bool)>> = Vec::new();

    for raw in vcd.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if in_defs {
            if line.starts_with("$timescale") {
                if line.contains("1ns") {
                    timescale_s = 1e-9;
                } else if line.contains("1ps") {
                    timescale_s = 1e-12;
                }
            } else if line.starts_with("$var") {
                let parts: Vec<&str> = line.split_whitespace().collect();
                // $var wire 1 <id> <name> $end
                let id = parts[3].to_owned();
                let name = parts[4].to_owned();
                id_to_idx.push((id, name));
                initials.push(None);
                edges.push(Vec::new());
            } else if line.starts_with("$enddefinitions") {
                in_defs = false;
            }
            continue;
        }
        if line.starts_with('$') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('#') {
            let ticks: u64 = rest.parse().unwrap();
            cur_t = ticks as f64 * timescale_s;
        } else if let Some(first) = line.chars().next()
            && (first == '0' || first == '1')
        {
            let val = first == '1';
            let id = &line[1..];
            let idx = id_to_idx.iter().position(|(i, _)| i == id).unwrap();
            if initials[idx].is_none() {
                initials[idx] = Some((cur_t, val));
            } else {
                edges[idx].push((cur_t, val));
            }
        }
    }

    id_to_idx
        .into_iter()
        .enumerate()
        .map(|(i, (_, name))| {
            let sig = format!("d(VCD.{name})");
            let ch = channel_from_edges(&sig, initials[i].unwrap_or((0.0, true)), edges[i].clone());
            (name, ch)
        })
        .collect()
}

// ── End-to-end B5 acceptance test: BME280 capture -> VCD + .sr + CSV ────────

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
fn bme280_capture_exports_vcd_and_sigrok_sr_decoding_identical_bytes_and_golden_csv() {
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

    let bus = [("SDA", "sda"), ("SCL", "scl"), ("VDD", "vdd"), ("GND", "gnd")];
    let ctl = I2cScriptedController::new(
        "U1",
        I2cMode::Standard,
        100e3,
        vec![I2cOp::WriteRead {
            addr: 0x76,
            data: vec![reg::ID],
            len: 1,
        }],
    )
    .with_start(T_STARTUP.saturating_add(SimTime::from_us(10)));
    eng.add(Box::new(ctl), &bus, &[], 0).unwrap();

    let bme = Bme280::new("U3");
    eng.add(
        Box::new(bme),
        &[
            ("VDD", "vdd"),
            ("VDDIO", "vdd"),
            ("GND_1", "gnd"),
            ("GND_7", "gnd"),
            ("CSB", "vdd"),
            ("SDI", "sda"),
            ("SCK", "scl"),
            ("SDO", "gnd"),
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

    let sda_sig: Signal = "d(U1.SDA)".parse().unwrap();
    let scl_sig: Signal = "d(U1.SCL)".parse().unwrap();
    let mut analyser = LogicAnalyser::ideal(vec![sda_sig, scl_sig]).unwrap();

    let t_start = T_STARTUP;
    let t_end = T_STARTUP.saturating_add(SimTime::from_us(500));
    let step = SimTime::from_us(1); // 1 MHz capture (10x 100 kHz I²C)
    session.run_until(t_start).unwrap();

    let mut t = t_start;
    while t <= t_end {
        session.run_until(t).unwrap();
        analyser.capture(&mut session).unwrap();
        t = t.saturating_add(step);
    }

    let expected = vec![
        I2cEvent::Start { repeated: false },
        I2cEvent::Address {
            addr: 0x76,
            read: false,
            ack: true,
        },
        I2cEvent::Data {
            byte: reg::ID,
            ack: true,
        },
        I2cEvent::Start { repeated: true },
        I2cEvent::Address {
            addr: 0x76,
            read: true,
            ack: true,
        },
        I2cEvent::Data { byte: 0x60, ack: false },
        I2cEvent::Stop,
    ];

    // 1. Direct LogicAnalyser channel decode
    let direct: Vec<TimedI2cEvent> = I2cDecoder::decode_channels(&analyser.channels[0], &analyser.channels[1]);
    let direct_events: Vec<I2cEvent> = direct.iter().map(|e| e.event).collect();
    assert_eq!(direct_events, expected, "direct decode mismatch");

    // 2. Export to VCD, parse back, and decode -> must match identically
    let mut vcd_buf = Vec::new();
    analyser.write_vcd(&mut vcd_buf).unwrap();
    let vcd_str = String::from_utf8(vcd_buf).unwrap();
    assert!(vcd_str.contains("$enddefinitions"));
    let vcd_channels = parse_vcd_channels(&vcd_str);
    assert_eq!(vcd_channels.len(), 2);
    let vcd_decoded: Vec<I2cEvent> = I2cDecoder::decode_channels(&vcd_channels[0].1, &vcd_channels[1].1)
        .into_iter()
        .map(|e| e.event)
        .collect();
    assert_eq!(vcd_decoded, expected, "VCD round-trip decode mismatch");

    // 3. Export to sigrok .sr, unpack ZIP, verify metadata, decode logic-1-1 -> must match identically
    let mut sr_buf = Vec::new();
    analyser.write_sigrok_sr(1_000_000.0, &mut sr_buf).unwrap();
    let entries = read_zip_entries(&sr_buf);
    let version = entries.iter().find(|(n, _)| n == "version").expect("version entry");
    assert_eq!(std::str::from_utf8(&version.1).unwrap().trim(), "2");
    let meta = entries.iter().find(|(n, _)| n == "metadata").expect("metadata entry");
    let meta_str = std::str::from_utf8(&meta.1).unwrap();
    assert!(meta_str.contains("capturefile=logic-1"));
    assert!(meta_str.contains("total probes=2"));
    assert!(meta_str.contains("unitsize=1"));
    assert!(meta_str.contains("probe1="));
    assert!(meta_str.contains("probe2="));

    let logic_data = entries.iter().find(|(n, _)| n == "logic-1-1").expect("logic-1-1 entry");
    assert!(!logic_data.1.is_empty());

    let mut sr_sda_edges = Vec::new();
    let mut sr_scl_edges = Vec::new();
    let mut prev_s = (logic_data.1[0] & 1) != 0;
    let mut prev_c = (logic_data.1[0] & 2) != 0;
    for (idx, &byte) in logic_data.1.iter().enumerate().skip(1) {
        let ts = idx as f64 / 1_000_000.0;
        let s = (byte & 1) != 0;
        let c = (byte & 2) != 0;
        if s != prev_s {
            sr_sda_edges.push((ts, s));
            prev_s = s;
        }
        if c != prev_c {
            sr_scl_edges.push((ts, c));
            prev_c = c;
        }
    }
    let sr_sda = channel_from_edges("d(SR.SDA)", (0.0, (logic_data.1[0] & 1) != 0), sr_sda_edges);
    let sr_scl = channel_from_edges("d(SR.SCL)", (0.0, (logic_data.1[0] & 2) != 0), sr_scl_edges);
    let sr_decoded: Vec<I2cEvent> = I2cDecoder::decode_channels(&sr_sda, &sr_scl)
        .into_iter()
        .map(|e| e.event)
        .collect();
    assert_eq!(sr_decoded, expected, "sigrok .sr round-trip decode mismatch");

    // 4. Decoded CSV matches golden schema & values
    let mut csv_buf = Vec::new();
    write_i2c_csv(&direct, &mut csv_buf).unwrap();
    let csv = String::from_utf8(csv_buf).unwrap();
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines[0], "time_s,event,address,rw,byte,ack");
    assert_eq!(lines.len(), 8);
    let cols: Vec<&str> = lines[1..].iter().map(|l| l.split_once(',').unwrap().1).collect();
    assert_eq!(
        cols,
        vec![
            "start,,,,",
            "address,0x76,W,,ACK",
            "data,,,0xD0,ACK",
            "repeated_start,,,,",
            "address,0x76,R,,ACK",
            "data,,,0x60,NACK",
            "stop,,,,",
        ]
    );
}

#[test]
fn spi_cs_deassert_mid_byte_discards_partial_bits() {
    // Only 5 clock edges while CS is low -> no Transfer emitted, only Select + Deselect.
    let mut sck_edges = Vec::new();
    for i in 0..5 {
        let t = (i as f64 + 1.0) * 1e-6;
        sck_edges.push((t, true));
        sck_edges.push((t + 0.5e-6, false));
    }
    let sck = channel_from_edges("d(U1.SCK)", (0.0, false), sck_edges);
    let mosi = channel_from_edges("d(U1.MOSI)", (0.0, true), vec![]);
    let cs = channel_from_edges("d(U1.CS)", (0.0, true), vec![(0.5e-6, false), (6.0e-6, true)]);
    let ev = decode_spi_channels(SpiConfig::default(), &sck, Some(&mosi), None, Some(&cs));
    let kinds: Vec<SpiEvent> = ev.iter().map(|e| e.event).collect();
    assert_eq!(kinds, vec![SpiEvent::Select, SpiEvent::Deselect]);
}

#[test]
fn uart_supports_5bit_6bit_and_1_5_stop_bits() {
    let cfg_5n15 = UartConfig {
        baud: 9600.0,
        data_bits: UartDataBits::Five,
        parity: UartParity::None,
        stop_bits: UartStopBits::OnePointFive,
    };
    let ch = synth_uart(cfg_5n15, &[0x15, 0x0A], false);
    let ev = UartDecoder::decode_channel(cfg_5n15, &ch);
    let bytes: Vec<u8> = ev
        .iter()
        .filter_map(|e| match *e {
            UartEvent::Byte(_, b) => Some(b),
            _ => None,
        })
        .collect();
    assert_eq!(bytes, vec![0x15, 0x0A]);
}

#[test]
fn sigrok_sr_handles_wide_bus_unitsize_and_rejects_invalid_rate() {
    // 10 channels -> unitsize = 2 bytes per sample, bit 9 lives in byte 1 bit 1.
    let sigs: Vec<Signal> = (0..10).map(|i| format!("d(U1.P{i})").parse().unwrap()).collect();
    let mut analyser = LogicAnalyser::ideal(sigs).unwrap();
    for (i, ch) in analyser.channels.iter_mut().enumerate() {
        ch.initial = Some((0.0, i == 0 || i == 9));
    }
    analyser.channels[9].edges.push((2e-6, false));

    let mut bad = Vec::new();
    assert!(analyser.write_sigrok_sr(0.0, &mut bad).is_err());
    assert!(analyser.write_sigrok_sr(f64::NAN, &mut bad).is_err());

    let mut sr = Vec::new();
    analyser.write_sigrok_sr_auto(1_000_000.0, &mut sr).unwrap();
    let entries = read_zip_entries(&sr);
    let meta = std::str::from_utf8(&entries.iter().find(|(n, _)| n == "metadata").unwrap().1).unwrap();
    assert!(meta.contains("total probes=10"));
    assert!(meta.contains("unitsize=2"));
    assert!(meta.contains("samplerate=1 MHz"));
    let data = &entries.iter().find(|(n, _)| n == "logic-1-1").unwrap().1;
    // Sample 0: channel 0 (bit 0) and channel 9 (byte 1 bit 1 = 0x02) are high
    assert_eq!(data[0], 0x01);
    assert_eq!(data[1], 0x02);
    // Last sample: channel 9 went low
    assert_eq!(data[data.len() - 2], 0x01);
    assert_eq!(data[data.len() - 1], 0x00);
}
