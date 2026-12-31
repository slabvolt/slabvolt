//! End-to-end TCP GDB Remote Serial Protocol integration tests.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::thread;
use std::time::Duration;

use slabvolt_analog::devices::Capacitor as AnalogCapacitor;
use slabvolt_component_api::{Component, ComponentInfo, ElabCtx, ElabError, PinKind, PinSpec, SolutionView};
use slabvolt_components::{BenchPsu, Resistor, SupplySettings};
use slabvolt_core::SimTime;
use slabvolt_cpu_riscv::{AccessKind, Bus, Size};
use slabvolt_engine::{EngineBuilder, SessionConfig};
use slabvolt_gdb::{DisconnectReason, GdbServer, ServerConfig, SessionBackend, SocBackend};
use slabvolt_soc_esp32c3::{Esp32c3, Esp32c3Component};

// RV32I instruction encoders for small deterministic test programs.
const fn addi(rd: u32, rs1: u32, imm: i32) -> u32 {
    (((imm as u32) & 0xfff) << 20) | (rs1 << 15) | (rd << 7) | 0x13
}
const fn lui(rd: u32, imm20: u32) -> u32 {
    (imm20 & 0xffff_f000) | (rd << 7) | 0x37
}
const fn sw(rs1: u32, rs2: u32, imm: i32) -> u32 {
    let u = (imm as u32) & 0xfff;
    let lo = u & 0x1f;
    let hi = (u >> 5) & 0x7f;
    (hi << 25) | (rs2 << 20) | (rs1 << 15) | (2 << 12) | (lo << 7) | 0x23
}
const fn jal(rd: u32, imm: i32) -> u32 {
    let u = imm as u32;
    let b20 = (u >> 20) & 1;
    let b10_1 = (u >> 1) & 0x3ff;
    let b11 = (u >> 11) & 1;
    let b19_12 = (u >> 12) & 0xff;
    (b20 << 31) | (b10_1 << 21) | (b11 << 20) | (b19_12 << 12) | (rd << 7) | 0x6f
}

const ENTRY: u32 = 0x4038_0000;
const DRAM_SCRATCH: u32 = 0x3fc8_1000;
const GPIO_OUT_REG: u32 = 0x6000_4004;
const GPIO_ENABLE_REG: u32 = 0x6000_4020;

/// Build a minimal valid 32-bit little-endian RISC-V ELF with one PT_LOAD
/// segment at `entry` containing `words`.
fn make_rv32_elf(entry: u32, words: &[u32]) -> Vec<u8> {
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let ehdr_size: u16 = 52;
    let phdr_size: u16 = 32;
    let data_off: u32 = u32::from(ehdr_size) + u32::from(phdr_size);
    let filesz: u32 = code.len() as u32;

    let mut elf = Vec::with_capacity(data_off as usize + code.len());
    // e_ident: magic, ELFCLASS32, ELFDATA2LSB, EV_CURRENT
    elf.extend_from_slice(&[0x7f, b'E', b'L', b'F', 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    elf.extend_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    elf.extend_from_slice(&243u16.to_le_bytes()); // EM_RISCV
    elf.extend_from_slice(&1u32.to_le_bytes()); // EV_CURRENT
    elf.extend_from_slice(&entry.to_le_bytes()); // e_entry
    elf.extend_from_slice(&u32::from(ehdr_size).to_le_bytes()); // e_phoff
    elf.extend_from_slice(&0u32.to_le_bytes()); // e_shoff
    elf.extend_from_slice(&0u32.to_le_bytes()); // e_flags
    elf.extend_from_slice(&ehdr_size.to_le_bytes()); // e_ehsize
    elf.extend_from_slice(&phdr_size.to_le_bytes()); // e_phentsize
    elf.extend_from_slice(&1u16.to_le_bytes()); // e_phnum
    elf.extend_from_slice(&0u16.to_le_bytes()); // e_shentsize
    elf.extend_from_slice(&0u16.to_le_bytes()); // e_shnum
    elf.extend_from_slice(&0u16.to_le_bytes()); // e_shstrndx

    // Program header: PT_LOAD
    elf.extend_from_slice(&1u32.to_le_bytes()); // p_type = PT_LOAD
    elf.extend_from_slice(&data_off.to_le_bytes()); // p_offset
    elf.extend_from_slice(&entry.to_le_bytes()); // p_vaddr
    elf.extend_from_slice(&entry.to_le_bytes()); // p_paddr
    elf.extend_from_slice(&filesz.to_le_bytes()); // p_filesz
    elf.extend_from_slice(&filesz.to_le_bytes()); // p_memsz
    elf.extend_from_slice(&5u32.to_le_bytes()); // p_flags = PF_R | PF_X
    elf.extend_from_slice(&4u32.to_le_bytes()); // p_align

    elf.extend_from_slice(&code);
    elf
}

struct TestCap {
    info: ComponentInfo,
    farads: f64,
}

impl TestCap {
    fn new(refdes: &str, farads: f64) -> Self {
        Self {
            info: ComponentInfo {
                part_id: "test.capacitor".into(),
                refdes: refdes.to_owned(),
                pins: vec![
                    PinSpec {
                        name: "1".into(),
                        kind: PinKind::Passive,
                    },
                    PinSpec {
                        name: "2".into(),
                        kind: PinKind::Passive,
                    },
                ],
            },
            farads,
        }
    }
}

impl Component for TestCap {
    fn info(&self) -> &ComponentInfo {
        &self.info
    }

    fn elaborate(&mut self, cx: &mut dyn ElabCtx) -> Result<(), ElabError> {
        let a = cx.pin_node("1")?;
        let b = cx.pin_node("2")?;
        cx.add_device(Box::new(AnalogCapacitor::new(cx.refdes(), a, b, self.farads, None)))?;
        Ok(())
    }

    fn terminal_currents(&self, _sol: &dyn SolutionView, _out: &mut [f64]) {}
}

/// Minimal RSP client over TCP.
struct RspClient {
    stream: TcpStream,
}

impl RspClient {
    fn connect(addr: std::net::SocketAddr) -> Self {
        let stream = TcpStream::connect(addr).expect("connect to gdb server");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("set read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .expect("set write timeout");
        Self { stream }
    }

    fn send_packet(&mut self, payload: &str) {
        let csum: u8 = payload.bytes().fold(0u8, u8::wrapping_add);
        let pkt = format!("${payload}#{csum:02x}");
        self.stream.write_all(pkt.as_bytes()).expect("write packet");
        self.stream.flush().expect("flush packet");
        let mut ack = [0u8; 1];
        self.stream.read_exact(&mut ack).expect("read ack");
        assert_eq!(ack[0], b'+', "expected '+' ack for packet {payload}");
    }

    fn recv_packet(&mut self) -> String {
        let mut b = [0u8; 1];
        loop {
            self.stream.read_exact(&mut b).expect("read packet start");
            if b[0] == b'$' {
                break;
            }
        }
        let mut data = Vec::new();
        loop {
            self.stream.read_exact(&mut b).expect("read packet body");
            if b[0] == b'#' {
                break;
            }
            data.push(b[0]);
        }
        let mut csum_hex = [0u8; 2];
        self.stream.read_exact(&mut csum_hex).expect("read checksum");
        let got_csum = u8::from_str_radix(std::str::from_utf8(&csum_hex).unwrap(), 16).unwrap();
        let calc_csum: u8 = data.iter().copied().fold(0u8, u8::wrapping_add);
        assert_eq!(got_csum, calc_csum, "checksum mismatch");
        self.stream.write_all(b"+").expect("write ack");
        self.stream.flush().expect("flush ack");
        // Expand GDB RSP run-length encoding: `<c>*<n>` repeats `<c>` (n - 29) times.
        let mut out = Vec::with_capacity(data.len());
        let mut i = 0;
        while i < data.len() {
            if i + 1 < data.len() && data[i + 1] == b'*' && i + 2 < data.len() {
                let ch = data[i];
                let repeat = (data[i + 2] - 29) as usize;
                out.push(ch);
                for _ in 0..repeat {
                    out.push(ch);
                }
                i += 3;
            } else {
                out.push(data[i]);
                i += 1;
            }
        }
        String::from_utf8(out).expect("utf8 packet")
    }

    fn exchange(&mut self, payload: &str) -> String {
        self.send_packet(payload);
        self.recv_packet()
    }

    fn send_ctrl_c(&mut self) {
        self.stream.write_all(&[0x03]).expect("send ctrl-c");
        self.stream.flush().expect("flush ctrl-c");
    }

    fn monitor(&mut self, cmd: &str) -> String {
        let hex = hex_encode(cmd.as_bytes());
        self.send_packet(&format!("qRcmd,{hex}"));
        let mut out = String::new();
        loop {
            let resp = self.recv_packet();
            if resp == "OK" {
                return out;
            }
            if let Some(rest) = resp.strip_prefix('O') {
                let bytes = hex_decode(rest);
                out.push_str(&String::from_utf8_lossy(&bytes));
            } else {
                panic!("unexpected monitor response: {resp}");
            }
        }
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn hex_decode(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2), "odd hex length: {s}");
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn le32_from_hex(s: &str) -> u32 {
    let b = hex_decode(s);
    u32::from_le_bytes(b.try_into().expect("4 bytes"))
}

fn le32_to_hex(v: u32) -> String {
    hex_encode(&v.to_le_bytes())
}

fn soc_with_program(words: &[u32]) -> Esp32c3 {
    let mut soc = Esp32c3::new();
    for (i, &w) in words.iter().enumerate() {
        let addr = ENTRY + (i as u32) * 4;
        soc.bus
            .write(addr, Size::Word, w, AccessKind::Store)
            .expect("write program word");
    }
    soc.hart.set_pc(ENTRY);
    soc
}

#[test]
fn tcp_rsp_connect_regs_csrs_xml_and_bus_memory() {
    let soc = soc_with_program(&[addi(1, 0, 7), jal(0, 0)]);
    let server = GdbServer::bind("127.0.0.1:0").expect("bind");
    let addr = server.local_addr().expect("local addr");

    let handle = thread::spawn(move || {
        let mut backend = SocBackend::new(soc);
        server.serve_one(&mut backend).expect("serve_one")
    });

    let mut client = RspClient::connect(addr);

    // Extended-remote mode
    assert_eq!(client.exchange("!"), "OK");

    // Target description XML advertises RV32IMC + CSRs
    let supported = client.exchange("qSupported:xmlRegisters=i386");
    assert!(supported.contains("qXfer:features:read+"), "supported: {supported}");

    let target_xml = client.exchange("qXfer:features:read:target.xml:0,fff");
    assert!(target_xml.contains("riscv:rv32"), "target.xml: {target_xml}");
    assert!(target_xml.contains("riscv-32bit-csr.xml"), "target.xml: {target_xml}");

    let csr_xml = client.exchange("qXfer:features:read:riscv-32bit-csr.xml:0,fff");
    assert!(csr_xml.contains("mstatus"), "csr xml: {csr_xml}");
    assert!(csr_xml.contains("mscratch"), "csr xml: {csr_xml}");

    // Initial stop reason
    let stop = client.exchange("?");
    assert!(stop.starts_with('S') || stop.starts_with('T'), "stop: {stop}");

    // Read all GPRs + PC (33 * 4 bytes = 264 hex chars)
    let g = client.exchange("g");
    assert_eq!(g.len(), 33 * 8);
    assert_eq!(le32_from_hex(&g[32 * 8..33 * 8]), ENTRY);

    // Write & read individual GPR x5 (regnum 5)
    assert_eq!(client.exchange(&format!("P5={}", le32_to_hex(0x1234_5678))), "OK");
    assert_eq!(le32_from_hex(&client.exchange("p5")), 0x1234_5678);

    // Write & read CSR mscratch (0x340 -> regnum 65 + 0x340 = 897 = 0x381)
    let mscratch_reg = 65u32 + 0x340;
    assert_eq!(
        client.exchange(&format!("P{mscratch_reg:x}={}", le32_to_hex(0xcafe_babe))),
        "OK"
    );
    assert_eq!(
        le32_from_hex(&client.exchange(&format!("p{mscratch_reg:x}"))),
        0xcafe_babe
    );

    // Write & read DRAM through SocBus
    assert_eq!(
        client.exchange(&format!("M{DRAM_SCRATCH:x},4:{}", le32_to_hex(0xdead_beef))),
        "OK"
    );
    assert_eq!(
        le32_from_hex(&client.exchange(&format!("m{DRAM_SCRATCH:x},4"))),
        0xdead_beef
    );

    // Write & read GPIO_OUT_REG peripheral through SocBus
    assert_eq!(
        client.exchange(&format!("M{GPIO_OUT_REG:x},4:{}", le32_to_hex(1 << 4))),
        "OK"
    );
    assert_eq!(le32_from_hex(&client.exchange(&format!("m{GPIO_OUT_REG:x},4"))), 1 << 4);

    assert_eq!(client.exchange("D"), "OK");
    drop(client);
    assert_eq!(
        handle.join().expect("server join"),
        DisconnectReason::ClientDisconnected
    );
}

#[test]
fn tcp_rsp_breakpoint_step_continue_and_ctrl_c() {
    // 0: addi x1, x0, 1
    // 4: addi x1, x1, 2
    // 8: addi x1, x1, 4   <-- breakpoint here
    // c: addi x2, x0, 99
    // 10: j . (infinite loop for Ctrl-C)
    let soc = soc_with_program(&[addi(1, 0, 1), addi(1, 1, 2), addi(1, 1, 4), addi(2, 0, 99), jal(0, 0)]);
    let server = GdbServer::bind("127.0.0.1:0").expect("bind");
    let addr = server.local_addr().expect("local addr");

    let handle = thread::spawn(move || {
        let mut backend = SocBackend::new(soc);
        server.serve_one(&mut backend).expect("serve_one")
    });

    let mut client = RspClient::connect(addr);
    assert_eq!(client.exchange("!"), "OK");

    let bp = ENTRY + 8;
    assert_eq!(client.exchange(&format!("Z0,{bp:x},4")), "OK");

    // Continue -> hit breakpoint at ENTRY + 8
    let stop = client.exchange("c");
    assert!(stop.contains("swbreak"), "expected swbreak stop, got: {stop}");
    assert_eq!(le32_from_hex(&client.exchange("p20")), bp);
    assert_eq!(le32_from_hex(&client.exchange("p1")), 3);

    // Remove breakpoint and single-step twice
    assert_eq!(client.exchange(&format!("z0,{bp:x},4")), "OK");
    let step1 = client.exchange("s");
    assert!(step1.starts_with('T') || step1.starts_with('S'), "step1: {step1}");
    assert_eq!(le32_from_hex(&client.exchange("p20")), ENTRY + 12);
    assert_eq!(le32_from_hex(&client.exchange("p1")), 7);

    let _step2 = client.exchange("s");
    assert_eq!(le32_from_hex(&client.exchange("p20")), ENTRY + 16);
    assert_eq!(le32_from_hex(&client.exchange("p2")), 99);

    // Continue into infinite loop, then interrupt with Ctrl-C
    client.send_packet("c");
    thread::sleep(Duration::from_millis(30));
    client.send_ctrl_c();
    let intr = client.recv_packet();
    assert!(
        intr.starts_with("T02") || intr.starts_with("S02"),
        "expected SIGINT, got: {intr}"
    );

    assert_eq!(client.exchange("D"), "OK");
    drop(client);
    assert_eq!(
        handle.join().expect("server join"),
        DisconnectReason::ClientDisconnected
    );
}

#[test]
fn tcp_rsp_virtual_time_and_analog_stay_frozen_while_halted() {
    // Build a real mixed-signal session: 3.3V PSU + ESP32-C3 GPIO4 -> 1k -> 10nF cap -> gnd.
    // Firmware enables GPIO4 output high, runs 400 NOPs (~2.5 us), then hits a breakpoint.
    let mut words = vec![
        lui(10, 0x6000_4000),
        addi(11, 0, 1 << 4),
        sw(10, 11, (GPIO_ENABLE_REG - 0x6000_4000) as i32),
        sw(10, 11, (GPIO_OUT_REG - 0x6000_4000) as i32),
    ];
    for _ in 0..400 {
        words.push(addi(0, 0, 0));
    }
    let bp_idx = words.len();
    words.push(addi(3, 0, 42));
    words.push(jal(0, 0));

    let elf = make_rv32_elf(ENTRY, &words);
    let bp = ENTRY + (bp_idx as u32) * 4;

    let mut eb = EngineBuilder::new("gnd");
    eb.net("vdd").net("gpio4").net("vcap");
    eb.add(
        Box::new(BenchPsu::new("PSU1", SupplySettings::default())),
        &[("+", "vdd"), ("-", "gnd")],
        &[],
        0,
    )
    .expect("add psu");
    eb.add(
        Box::new(Esp32c3Component::with_elf("U1", &elf, &["3V3", "GND", "GPIO4"]).expect("with_elf")),
        &[("3V3", "vdd"), ("GND", "gnd"), ("GPIO4", "gpio4")],
        &[],
        0,
    )
    .expect("add mcu");
    eb.add(
        Box::new(Resistor::new("R1", 1_000.0)),
        &[("1", "gpio4"), ("2", "vcap")],
        &[],
        0,
    )
    .expect("add r1");
    eb.add(
        Box::new(TestCap::new("C1", 10e-9)),
        &[("1", "vcap"), ("2", "gnd")],
        &[],
        0,
    )
    .expect("add c1");
    let session = eb
        .elaborate()
        .expect("elaborate")
        .into_session(SessionConfig::default())
        .expect("into_session");

    let server = GdbServer::bind("127.0.0.1:0").expect("bind");
    let addr = server.local_addr().expect("local addr");

    let handle = thread::spawn(move || {
        let mut backend = SessionBackend::new(session, "U1").expect("session backend");
        let reason = server
            .serve_one_with_config(&mut backend, ServerConfig::default())
            .expect("serve_one");
        (reason, backend.into_session())
    });

    let mut client = RspClient::connect(addr);
    assert_eq!(client.exchange("!"), "OK");
    assert_eq!(client.exchange(&format!("Z0,{bp:x},4")), "OK");

    // Continue until breakpoint.
    let stop = client.exchange("c");
    assert!(stop.contains("swbreak"), "expected swbreak, got: {stop}");
    assert_eq!(le32_from_hex(&client.exchange("p20")), bp);

    // Capture virtual time and GPIO_OUT_REG immediately at halt.
    let time_at_halt = client.monitor("time");
    let gpio_at_halt = le32_from_hex(&client.exchange(&format!("m{GPIO_OUT_REG:x},4")));
    assert_eq!(gpio_at_halt & (1 << 4), 1 << 4);

    // Wait 50 ms wall time and perform register/memory reads while halted.
    thread::sleep(Duration::from_millis(50));
    let _ = client.exchange("g");
    let _ = client.exchange(&format!("m{GPIO_OUT_REG:x},4"));
    let time_still_halted = client.monitor("time");
    assert_eq!(
        time_at_halt, time_still_halted,
        "virtual time must stay frozen while halted"
    );

    // Remove breakpoint and single-step once; time advances by 1 cycle (6250 ps).
    assert_eq!(client.exchange(&format!("z0,{bp:x},4")), "OK");
    let _ = client.exchange("s");
    assert_eq!(le32_from_hex(&client.exchange("p3")), 42);
    let time_after_step = client.monitor("time");
    assert_ne!(time_at_halt, time_after_step, "step should advance virtual time");

    assert_eq!(client.exchange("D"), "OK");
    drop(client);
    let (reason, mut session) = handle.join().expect("server join");
    assert_eq!(reason, DisconnectReason::ClientDisconnected);

    // Confirm analog capacitor actually charged during the ~2.5 us run before halt
    // and stayed synced with virtual time.
    let vcap = session.value("v(vcap)").expect("v(vcap)");
    assert!(
        vcap > 0.3 && vcap < 3.3,
        "expected partial RC charge at halt, got vcap={vcap}"
    );
    assert!(
        session.now() > SimTime::from_us(2),
        "expected >2us elapsed, got {:?}",
        session.now()
    );
}

#[test]
fn tcp_rsp_monitor_commands_and_reset_halt() {
    let elf = make_rv32_elf(ENTRY, &[addi(1, 0, 5), addi(1, 1, 6), jal(0, 0)]);
    let mut soc = Esp32c3::new();
    let img = slabvolt_firmware::ElfImage::parse(&elf).expect("parse elf");
    soc.load_elf(&img).expect("load elf");

    let server = GdbServer::bind("127.0.0.1:0").expect("bind");
    let addr = server.local_addr().expect("local addr");

    let handle = thread::spawn(move || {
        let mut backend = SocBackend::new(soc);
        server.serve_one(&mut backend).expect("serve_one")
    });

    let mut client = RspClient::connect(addr);
    assert_eq!(client.exchange("!"), "OK");

    // Step once so PC and x1 move away from reset state.
    let _ = client.exchange("s");
    assert_eq!(le32_from_hex(&client.exchange("p20")), ENTRY + 4);
    assert_eq!(le32_from_hex(&client.exchange("p1")), 5);

    // monitor help / status / speed
    let help = client.monitor("help");
    assert!(help.contains("reset halt"), "help: {help}");
    assert!(help.contains("speed"), "help: {help}");

    let speed_set = client.monitor("speed 0.1");
    assert!(speed_set.contains("0.1"), "speed: {speed_set}");
    let speed_max = client.monitor("speed max");
    assert!(
        speed_max.contains("max") || speed_max.contains("unbounded"),
        "speed: {speed_max}"
    );

    let info = client.monitor("info");
    assert!(info.contains("pc="), "info: {info}");

    // monitor reset halt resets PC back to ENTRY and clears x1
    let reset = client.monitor("reset halt");
    assert!(reset.to_ascii_lowercase().contains("reset"), "reset: {reset}");
    assert_eq!(le32_from_hex(&client.exchange("p20")), ENTRY);
    assert_eq!(le32_from_hex(&client.exchange("p1")), 0);

    assert_eq!(client.exchange("D"), "OK");
    drop(client);
    assert_eq!(
        handle.join().expect("server join"),
        DisconnectReason::ClientDisconnected
    );
}

#[test]
fn tcp_rsp_code_patch_flushes_decode_cache_and_custom_csrs() {
    // 0: addi x1, x0, 1
    // 4: jal x0, -4  (loop back to 0)
    let soc = soc_with_program(&[addi(1, 0, 1), jal(0, -4)]);
    let server = GdbServer::bind("127.0.0.1:0").expect("bind");
    let addr = server.local_addr().expect("local addr");

    let handle = thread::spawn(move || {
        let mut backend = SocBackend::new(soc);
        server.serve_one(&mut backend).expect("serve_one")
    });

    let mut client = RspClient::connect(addr);
    // Step twice so ENTRY is cached in DecodeCache and PC wraps back to ENTRY.
    let _ = client.exchange("s");
    assert_eq!(le32_from_hex(&client.exchange("p1")), 1);
    let _ = client.exchange("s");
    assert_eq!(le32_from_hex(&client.exchange("p20")), ENTRY);

    // Patch instruction at ENTRY to `addi x1, x0, 77`.
    let patched = addi(1, 0, 77);
    assert_eq!(client.exchange(&format!("M{ENTRY:x},4:{}", le32_to_hex(patched))), "OK");
    let _ = client.exchange("s");
    assert_eq!(le32_from_hex(&client.exchange("p1")), 77);

    // Exercise ESP32-C3 custom CSR `tselect` (0x7a0 -> regnum 65 + 0x7a0 = 2017 = 0x7e1).
    let tselect_reg = 65u32 + 0x7a0;
    assert_eq!(client.exchange(&format!("P{tselect_reg:x}={}", le32_to_hex(3))), "OK");
    assert_eq!(le32_from_hex(&client.exchange(&format!("p{tselect_reg:x}"))), 3);

    // Invalid monitor speed and unknown monitor command return clean messages.
    let bad_speed = client.monitor("speed -1");
    assert!(bad_speed.contains("error"), "bad_speed: {bad_speed}");
    let unknown = client.monitor("frobnicate");
    assert!(unknown.contains("unknown"), "unknown: {unknown}");

    assert_eq!(client.exchange("D"), "OK");
    drop(client);
    assert_eq!(
        handle.join().expect("server join"),
        DisconnectReason::ClientDisconnected
    );
}

#[test]
fn session_backend_rejects_unknown_mcu_refdes() {
    let mut eb = EngineBuilder::new("gnd");
    eb.net("vdd");
    eb.add(
        Box::new(BenchPsu::new("PSU1", SupplySettings::default())),
        &[("+", "vdd"), ("-", "gnd")],
        &[],
        0,
    )
    .expect("add psu");
    eb.add(
        Box::new(Resistor::new("R1", 1_000.0)),
        &[("1", "vdd"), ("2", "gnd")],
        &[],
        0,
    )
    .expect("add load");
    let session = eb
        .elaborate()
        .expect("elaborate")
        .into_session(SessionConfig::default())
        .expect("into_session");
    let err = SessionBackend::new(session, "U99").unwrap_err();
    assert!(err.to_string().contains("U99"), "err: {err}");
}

#[test]
fn tcp_rsp_memory_reads_do_not_pop_uart_fifo_or_advance_rng() {
    let mut soc = soc_with_program(&[addi(1, 0, 7), jal(0, 0)]);
    soc.bus.uart0.push_rx(b"xy");
    let server = GdbServer::bind("127.0.0.1:0").expect("bind");
    let addr = server.local_addr().expect("local addr");

    let handle = thread::spawn(move || {
        let mut backend = SocBackend::new(soc);
        server.serve_one(&mut backend).expect("serve_one")
    });

    let mut client = RspClient::connect(addr);
    let uart_fifo = 0x6000_0000u32;
    let rng_data = 0x6002_60b0u32;

    // Repeated debugger reads of UART_FIFO keep returning the first queued
    // byte: inspection must not pop it.
    for _ in 0..3 {
        let v = le32_from_hex(&client.exchange(&format!("m{uart_fifo:x},4")));
        assert_eq!(v & 0xff, u32::from(b'x'), "UART_FIFO read popped or changed");
    }
    // RNG_DATA_REG reads do not advance the generator.
    let r1 = client.exchange(&format!("m{rng_data:x},4"));
    let r2 = client.exchange(&format!("m{rng_data:x},4"));
    assert_eq!(r1, r2, "RNG advanced on debugger read");
    // Unreadable address as the first access reports an error.
    assert!(client.exchange("m0,4").starts_with('E'));

    assert_eq!(client.exchange("D"), "OK");
    drop(client);
    assert_eq!(
        handle.join().expect("server join"),
        DisconnectReason::ClientDisconnected
    );
}
