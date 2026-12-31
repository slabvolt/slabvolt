//! I2C controller I2C0 (TRM v1.4 chapter 28, base `0x6001_3000`), master
//! mode, with the register layout of the TRM and the `esp32c3` PAC.
//!
//! **Pins.** SCL and SDA leave through the GPIO matrix as output signals
//! `I2CEXT0_SCL_OUT_IDX` (53) and `I2CEXT0_SDA_OUT_IDX` (54) and come back
//! as the input signals of the same numbers (ESP-IDF
//! `soc/esp32c3/include/soc/gpio_sig_map.h`). The controller only ever
//! pulls a line low or lets it go; with `SCL_FORCE_OUT` / `SDA_FORCE_OUT`
//! set and the pads' `PAD_DRIVER` (open drain) set, as esp-hal and ESP-IDF
//! configure them, a released line is high impedance and the pull-ups and
//! the bus capacitance decide when it is high again. Every decision the
//! controller makes about a line uses the level it sees on the input
//! signal, at the time it sees it: when SCL is released, the high period
//! is counted from SCL seen high, so slow rises and clock stretching
//! lengthen the clock as on hardware.
//!
//! **Clock.** `I2C_SCLK` is XTAL (40 MHz, `SCLK_SEL` 0) or RC_FAST
//! (17.5 MHz nominal, `SCLK_SEL` 1) divided by `SCLK_DIV_NUM + 1 +
//! SCLK_DIV_A / SCLK_DIV_B`; nothing runs with `SCLK_ACTIVE` clear.
//!
//! **Timing (TRM 28.4.7), in `I2C_SCLK` cycles.** From the falling edge of
//! SCL: SDA changes after `SDA_HOLD + 1`, SCL is released after
//! `SCL_LOW_PERIOD + 1`. The controller then waits `SCL_WAIT_HIGH_PERIOD
//! + 1` for the rise; the high period `SCL_HIGH_PERIOD + 1` starts at the
//! end of that wait, or when SCL is seen high if it is later (a slow rise
//! or a stretching target; the TRM only says the high period "may be
//! incorrect" then, this is the behaviour UM10204 §3.1.9 asks of a
//! controller). SDA is sampled `SDA_SAMPLE_TIME + 1` after the release, or
//! as long after the start of a late high period as `SDA_SAMPLE_TIME`
//! exceeds `SCL_WAIT_HIGH_PERIOD`. With SCL seen high in time, the clock
//! is `f_SCLK / (LOW + HIGH + WAIT_HIGH + 3)`, the TRM's formula. START:
//! `SCL_RSTART_SETUP_TIME + 1` after SCL is high SDA falls, and
//! `SCL_START_HOLD_TIME + 1` later SCL falls. STOP: SDA low in the low
//! period, SCL released, `SCL_STOP_SETUP_TIME + 1` after SCL is high SDA
//! is released; when SDA is seen high the STOP is on the bus
//! (`TRANS_COMPLETE`), and the bus is free `SCL_STOP_HOLD_TIME + 1` later.
//! The timing registers, `FILTER_CFG`, `TO` and the FSM timeouts take
//! effect at `CONF_UPGATE`, as the TRM requires.
//!
//! **Input filter.** With `SCL_FILTER_EN` / `SDA_FILTER_EN` (both set at
//! reset) a level must hold for `*_FILTER_THRES` cycles before the
//! controller sees it; shorter pulses are ignored.
//!
//! **Commands (28.4.9).** `TRANS_START` runs `COMD0..7` from 0 until STOP
//! or END: RSTART (6), WRITE (1, `byte_num` bytes from the TX FIFO, with
//! the ACK checked against `ack_exp` when `ack_check_en`), READ (3,
//! `byte_num` bytes to the RX FIFO, answering `ack_value`), STOP (2), END
//! (4, SCL held low until the next `TRANS_START`). Each command's `DONE`
//! bit is set when it finishes. A failed ACK check raises `NACK` and the
//! controller sends STOP. With `ARBITRATION_EN`, SDA seen low while the
//! controller sends a 1 loses arbitration (`ARBITRATION_LOST`, both lines
//! released). `SCL_RST_SLV_EN` sends `SCL_RST_SLV_NUM` clock pulses with
//! SDA released, then clears itself (the bus clear esp-hal uses).
//!
//! **Timeouts (28.4.8).** While the controller waits for SCL to go high,
//! `TIME_OUT` is raised when SCL has not changed for `2^TIME_OUT_VALUE`
//! cycles (with `TIME_OUT_EN`) and `SCL_ST_TO` / `SCL_MAIN_ST_TO` when the
//! FSM has not moved for `2^SCL_ST_TO_I2C` / `2^SCL_MAIN_ST_TO_I2C`
//! cycles; either ends the transfer with both lines released.
//!
//! **`RESP_REC`.** The TRM calls it the received ACK (0 ACK, 1 NACK).
//! esp-hal 1.2.2 reports a data NACK when `TRANS_COMPLETE` is set and
//! `RESP_REC` is 0, and works on silicon, so after a STOP the bit reads 1:
//! here it holds the last level the controller sampled on SDA, an ACK
//! slot or the SDA rise that completes a STOP.
//!
//! The interrupt is source 29 (`I2C_EXT0_INTR`): `INT_STATUS = INT_RAW &
//! INT_ENA`. Not modelled: slave mode, 10-bit addressing, the `SAMPLE_SCL_LEVEL`
//! option, `FORCE_OUT` clear (controller-driven output enable), the
//! `SCL_PD_EN` / `SDA_PD_EN` forcing, the input synchronizer's own delay,
//! the SYSTEM clock gate (the SYSTEM reset bit is, in [`crate::bus`]) and
//! detection of other controllers' START and STOP (`BUS_BUSY` follows this
//! controller's own transfers).

use std::collections::VecDeque;

use slabvolt_core::SimTime;

/// GPIO matrix signal of SCL (`I2CEXT0_SCL_OUT_IDX` / `I2CEXT0_SCL_IN_IDX`).
pub const SCL_SIGNAL: usize = 53;
/// GPIO matrix signal of SDA (`I2CEXT0_SDA_OUT_IDX` / `I2CEXT0_SDA_IN_IDX`).
pub const SDA_SIGNAL: usize = 54;
/// FIFO depth (TX and RX RAM, bytes).
pub const FIFO_LEN: usize = 32;

/// Register offsets from [`crate::map::I2C0_BASE`].
pub mod reg {
    /// `SCL_LOW_PERIOD[8:0]`.
    pub const SCL_LOW_PERIOD: u32 = 0x00;
    /// Control register.
    pub const CTR: u32 = 0x04;
    /// Status register.
    pub const SR: u32 = 0x08;
    /// SCL level timeout: `TIME_OUT_VALUE[4:0]`, `TIME_OUT_EN` bit 5.
    pub const TO: u32 = 0x0c;
    /// Slave address (slave mode, kept only).
    pub const SLAVE_ADDR: u32 = 0x10;
    /// FIFO pointers (read-only).
    pub const FIFO_ST: u32 = 0x14;
    /// FIFO configuration.
    pub const FIFO_CONF: u32 = 0x18;
    /// TX FIFO push (write) / RX FIFO pop (read).
    pub const DATA: u32 = 0x1c;
    /// Raw interrupt status.
    pub const INT_RAW: u32 = 0x20;
    /// Interrupt clear (write 1).
    pub const INT_CLR: u32 = 0x24;
    /// Interrupt enable.
    pub const INT_ENA: u32 = 0x28;
    /// Masked interrupt status.
    pub const INT_STATUS: u32 = 0x2c;
    /// `SDA_HOLD_TIME[8:0]`.
    pub const SDA_HOLD: u32 = 0x30;
    /// `SDA_SAMPLE_TIME[8:0]`.
    pub const SDA_SAMPLE: u32 = 0x34;
    /// `SCL_HIGH_PERIOD[8:0]`, `SCL_WAIT_HIGH_PERIOD[15:9]`.
    pub const SCL_HIGH_PERIOD: u32 = 0x38;
    /// `SCL_START_HOLD_TIME[8:0]`.
    pub const SCL_START_HOLD: u32 = 0x40;
    /// `SCL_RSTART_SETUP_TIME[8:0]`.
    pub const SCL_RSTART_SETUP: u32 = 0x44;
    /// `SCL_STOP_HOLD_TIME[8:0]`.
    pub const SCL_STOP_HOLD: u32 = 0x48;
    /// `SCL_STOP_SETUP_TIME[8:0]`.
    pub const SCL_STOP_SETUP: u32 = 0x4c;
    /// Input filters.
    pub const FILTER_CFG: u32 = 0x50;
    /// `I2C_SCLK` source and divider.
    pub const CLK_CONF: u32 = 0x54;
    /// `COMD0`; `COMDn` at `+ 4n`, n < 8.
    pub const COMD0: u32 = 0x58;
    /// `SCL_ST_TO_I2C[4:0]`.
    pub const SCL_ST_TIME_OUT: u32 = 0x78;
    /// `SCL_MAIN_ST_TO_I2C[4:0]`.
    pub const SCL_MAIN_ST_TIME_OUT: u32 = 0x7c;
    /// Bus clear pulses and forced pull-downs.
    pub const SCL_SP_CONF: u32 = 0x80;
    /// Slave clock stretching (kept only).
    pub const SCL_STRETCH_CONF: u32 = 0x84;
    /// Version.
    pub const DATE: u32 = 0xf8;
    /// TX RAM, one byte per word (`+ 4n`, n < 32).
    pub const TXFIFO_START: u32 = 0x100;
    /// RX RAM, one byte per word.
    pub const RXFIFO_START: u32 = 0x180;
}

/// `CTR` bits.
pub mod ctr {
    /// Master mode.
    pub const MS_MODE: u32 = 1 << 4;
    /// Start the command list (self-clearing).
    pub const TRANS_START: u32 = 1 << 5;
    /// Send LSB first.
    pub const TX_LSB_FIRST: u32 = 1 << 6;
    /// Receive LSB first.
    pub const RX_LSB_FIRST: u32 = 1 << 7;
    /// Lose arbitration on SDA mismatch.
    pub const ARBITRATION_EN: u32 = 1 << 9;
    /// Reset the FSMs (self-clearing).
    pub const FSM_RST: u32 = 1 << 10;
    /// Latch the configuration registers (self-clearing).
    pub const CONF_UPGATE: u32 = 1 << 11;
}

/// `INT_*` bits.
pub mod int {
    /// RX FIFO at or over its watermark.
    pub const RXFIFO_WM: u32 = 1 << 0;
    /// TX FIFO under its watermark.
    pub const TXFIFO_WM: u32 = 1 << 1;
    /// RX FIFO overflow.
    pub const RXFIFO_OVF: u32 = 1 << 2;
    /// END command executed.
    pub const END_DETECT: u32 = 1 << 3;
    /// A byte (and its ACK) transferred.
    pub const BYTE_TRANS_DONE: u32 = 1 << 4;
    /// Arbitration lost.
    pub const ARBITRATION_LOST: u32 = 1 << 5;
    /// WRITE with the TX FIFO empty.
    pub const MST_TXFIFO_UDF: u32 = 1 << 6;
    /// STOP on the bus.
    pub const TRANS_COMPLETE: u32 = 1 << 7;
    /// SCL level unchanged too long.
    pub const TIME_OUT: u32 = 1 << 8;
    /// START sent.
    pub const TRANS_START: u32 = 1 << 9;
    /// ACK check failed.
    pub const NACK: u32 = 1 << 10;
    /// TX FIFO overflow.
    pub const TXFIFO_OVF: u32 = 1 << 11;
    /// RX FIFO read while empty.
    pub const RXFIFO_UDF: u32 = 1 << 12;
    /// Slave TX FIFO empty when master reads (TRM §26.5.9 bit 15).
    pub const TX_SEND_EMPTY: u32 = 1 << 15;
    /// SCL FSM stuck.
    pub const SCL_ST_TO: u32 = 1 << 13;
    /// Main FSM stuck.
    pub const SCL_MAIN_ST_TO: u32 = 1 << 14;
    /// All implemented bits.
    pub const ALL: u32 = 0x3_ffff;
}

/// Command opcodes (`COMDn[13:11]`).
pub mod op {
    /// Send a byte stream.
    pub const WRITE: u32 = 1;
    /// STOP.
    pub const STOP: u32 = 2;
    /// Receive a byte stream.
    pub const READ: u32 = 3;
    /// Pause with SCL low.
    pub const END: u32 = 4;
    /// START or repeated START.
    pub const RSTART: u32 = 6;
}

const XTAL_HZ: f64 = 40e6;
const RC_FAST_HZ: f64 = 17.5e6;
const FIFO_FIELD: u32 = (FIFO_LEN - 1) as u32;

/// An I2C line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    /// Clock.
    Scl = 0,
    /// Data.
    Sda = 1,
}

impl Line {
    /// The GPIO matrix signal of the line.
    pub fn signal(self) -> usize {
        match self {
            Line::Scl => SCL_SIGNAL,
            Line::Sda => SDA_SIGNAL,
        }
    }
}

/// A controller output change: `level` true is released, false pulled low.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalChange {
    /// When the controller changed the line.
    pub at: SimTime,
    /// GPIO matrix signal.
    pub signal: usize,
    /// New output level.
    pub level: bool,
}

/// Configuration latched at `CONF_UPGATE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Timing {
    low: u32,
    high: u32,
    wait_high: u32,
    sda_hold: u32,
    sda_sample: u32,
    start_hold: u32,
    rstart_setup: u32,
    stop_hold: u32,
    stop_setup: u32,
    filter: u32,
    to: u32,
    st_to: u32,
    main_st_to: u32,
}

/// What a sample of SDA is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sample {
    /// A data bit we sent (arbitration check).
    Sent(bool),
    /// The target's ACK of a byte we sent.
    Ack { check: bool, exp: bool },
    /// A data bit we receive.
    Data,
    /// The ACK bit we send after a received byte.
    OwnAck,
}

/// One step of the bit engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Micro {
    /// Wait this many `I2C_SCLK` cycles from the current time.
    Wait(u64),
    /// Wait until this absolute time (a started [`Micro::Wait`]).
    At(SimTime),
    /// Drive a line: true releases it, false pulls it low.
    Set(Line, bool),
    /// Wait until the line is seen high (synchronised to `I2C_SCLK`).
    UntilHigh(Line),
    /// Sample SDA.
    Sample(Sample),
    /// SCL FSM state for `SR.SCL_STATE_LAST`.
    SclState(u8),
    /// A START is on the bus.
    Started,
    /// Command `n` finished.
    Done(usize),
    /// A failed ACK check: STOP after this clock.
    NackStop,
    /// A byte and its ACK slot finished.
    ByteDone,
    /// The STOP is on the bus (SDA seen high).
    Stopped,
    /// tBUF elapsed: the bus is free.
    Free,
    /// END: pause with SCL low.
    Pause,
    /// Bus clear finished.
    ClearDone,
}

/// Where the command list is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Run {
    /// No transfer (the bus is free as far as we know).
    Idle,
    /// Executing command `cmd`; `left` bytes to go in a WRITE or READ
    /// (`None` before its first byte).
    Cmd { cmd: usize, left: Option<u32> },
    /// Paused by END (SCL held low).
    Paused,
    /// Finishing a STOP or abort (no more commands).
    Ending,
    /// Sending bus-clear pulses.
    Clearing,
}

/// A FIFO in its 32-byte RAM.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fifo {
    ram: [u8; FIFO_LEN],
    raddr: u32,
    waddr: u32,
    count: u32,
}

impl Fifo {
    fn new() -> Self {
        Self {
            ram: [0; FIFO_LEN],
            raddr: 0,
            waddr: 0,
            count: 0,
        }
    }
    fn reset(&mut self) {
        self.raddr = 0;
        self.waddr = 0;
        self.count = 0;
    }
    fn push(&mut self, b: u8) -> bool {
        if self.count as usize >= FIFO_LEN {
            return false;
        }
        self.ram[self.waddr as usize] = b;
        self.waddr = (self.waddr + 1) & FIFO_FIELD;
        self.count += 1;
        true
    }
    fn pop(&mut self) -> Option<u8> {
        if self.count == 0 {
            return None;
        }
        let b = self.ram[self.raddr as usize];
        self.raddr = (self.raddr + 1) & FIFO_FIELD;
        self.count -= 1;
        Some(b)
    }
}

/// Input conditioning for one line: the raw level from the pad and the
/// level the controller sees after the filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Input {
    raw: bool,
    seen: bool,
    /// A raw change waiting out the filter: (effective time, level).
    pending: Option<(SimTime, bool)>,
    /// When `seen` last changed.
    since: SimTime,
}

impl Input {
    fn new() -> Self {
        Self {
            raw: true,
            seen: true,
            pending: None,
            since: SimTime::ZERO,
        }
    }
}

/// The I2C0 controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlavePhase {
    Idle,
    Addr,
    AddrAck,
    RxByte,
    RxAck,
    TxByte,
    TxAck,
}

#[derive(Debug, Clone)]
struct SlaveState {
    phase: SlavePhase,
    shift: u8,
    bits: u8,
    addressed: bool,
    rw: bool,
    ack_pending: bool,
}

impl SlaveState {
    const fn new() -> Self {
        Self {
            phase: SlavePhase::Idle,
            shift: 0,
            bits: 0,
            addressed: false,
            rw: false,
            ack_pending: false,
        }
    }
}

/// ESP32-C3 I2C0 peripheral (master and slave modes).
#[derive(Debug, Clone)]
pub struct I2c {
    scl_low: u32,
    ctr: u32,
    to: u32,
    slave_addr: u32,
    fifo_conf: u32,
    int_raw: u32,
    int_ena: u32,
    sda_hold: u32,
    sda_sample: u32,
    scl_high: u32,
    start_hold: u32,
    rstart_setup: u32,
    stop_hold: u32,
    stop_setup: u32,
    filter_cfg: u32,
    clk_conf: u32,
    comd: [u32; 8],
    st_to: u32,
    main_st_to: u32,
    sp_conf: u32,
    stretch_conf: u32,
    timing: Timing,
    tx: Fifo,
    rx: Fifo,
    // The engine.
    t: SimTime,
    micro: VecDeque<Micro>,
    run: Run,
    out: [bool; 2],
    input: [Input; 2],
    loopback: [bool; 2],
    shift: u8,
    bits: u8,
    resp_rec: bool,
    arb_lost: bool,
    bus_busy: bool,
    /// Holding SCL low between commands (after a byte, START or END).
    holding: bool,
    /// The next WRITE byte is an address byte.
    after_start: bool,
    main_state: u8,
    scl_state: u8,
    /// When the bit engine last moved (for the FSM timeouts).
    moved: SimTime,
    slave: SlaveState,
    changes: Vec<SignalChange>,
}

impl Default for I2c {
    fn default() -> Self {
        Self::new()
    }
}

impl I2c {
    /// Reset state (SVD reset values).
    pub fn new() -> Self {
        let mut i = Self {
            scl_low: 0,
            ctr: 0x20b,
            to: 0x10,
            slave_addr: 0,
            fifo_conf: 0x408b,
            int_raw: int::TXFIFO_WM,
            int_ena: 0,
            sda_hold: 0,
            sda_sample: 0,
            scl_high: 0,
            start_hold: 8,
            rstart_setup: 8,
            stop_hold: 8,
            stop_setup: 8,
            filter_cfg: 0x300,
            clk_conf: 0x20_0000,
            comd: [0; 8],
            st_to: 0x10,
            main_st_to: 0x10,
            sp_conf: 0,
            stretch_conf: 0,
            timing: Timing {
                low: 0,
                high: 0,
                wait_high: 0,
                sda_hold: 0,
                sda_sample: 0,
                start_hold: 0,
                rstart_setup: 0,
                stop_hold: 0,
                stop_setup: 0,
                filter: 0,
                to: 0,
                st_to: 0,
                main_st_to: 0,
            },
            tx: Fifo::new(),
            rx: Fifo::new(),
            t: SimTime::ZERO,
            micro: VecDeque::new(),
            run: Run::Idle,
            out: [true; 2],
            input: [Input::new(); 2],
            loopback: [true; 2],
            shift: 0,
            bits: 0,
            resp_rec: false,
            arb_lost: false,
            bus_busy: false,
            holding: false,
            after_start: false,
            main_state: 0,
            scl_state: 0,
            moved: SimTime::ZERO,
            slave: SlaveState::new(),
            changes: Vec::new(),
        };
        i.latch();
        i
    }

    /// Reset (SYSTEM `I2C_EXT0_RST`, or a chip reset): registers, FIFOs
    /// and FSM to their reset values, both lines released. The pad levels
    /// it sees and where they come from are kept.
    pub fn reset(&mut self) {
        let (input, loopback, out, t) = (self.input, self.loopback, self.out, self.t);
        let changes = std::mem::take(&mut self.changes);
        *self = Self::new();
        (self.input, self.loopback, self.out, self.t, self.changes) = (input, loopback, out, t, changes);
        for inp in &mut self.input {
            if let Some((_, level)) = inp.pending.take() {
                inp.seen = level;
            }
        }
        self.set(Line::Scl, true);
        self.set(Line::Sda, true);
    }

    /// Whether a transfer, a bus clear or a filtered input change is in
    /// progress (register state then depends on line levels).
    pub fn active(&self) -> bool {
        !matches!(self.run, Run::Idle | Run::Paused) || !self.micro.is_empty() || self.next_pending().is_some()
    }

    /// Whether `off` is one of the controller's registers.
    pub fn is_reg(off: u32) -> bool {
        off < 0x200
    }

    /// Interrupt output (source 29).
    pub fn irq(&self) -> bool {
        self.int_raw & self.int_ena != 0
    }

    /// Output changes since the last call, in time order.
    pub fn take_changes(&mut self) -> Vec<SignalChange> {
        std::mem::take(&mut self.changes)
    }

    /// The controller's output on `line` (true released).
    pub fn output(&self, line: Line) -> bool {
        self.out[line as usize]
    }

    /// The level the controller sees on `line`.
    pub fn seen(&self, line: Line) -> bool {
        self.input[line as usize].seen
    }

    /// Say whether `line`'s input comes back from the controller's own
    /// output (no circuit on the pin) rather than from
    /// [`Self::set_input`]. A looped-back line follows the output at once.
    pub fn set_loopback(&mut self, line: Line, loopback: bool, t: SimTime) {
        if self.loopback[line as usize] != loopback {
            self.loopback[line as usize] = loopback;
            if loopback {
                self.set_input(line, self.out[line as usize], t);
            }
        }
    }

    fn sclk_hz(&self) -> f64 {
        let src = if self.clk_conf >> 20 & 1 == 0 {
            XTAL_HZ
        } else {
            RC_FAST_HZ
        };
        let num = f64::from(self.clk_conf & 0xff);
        let a = f64::from(self.clk_conf >> 8 & 0x3f);
        let b = f64::from(self.clk_conf >> 14 & 0x3f);
        let frac = if b > 0.0 { a / b } else { 0.0 };
        src / (num + 1.0 + frac)
    }

    fn clock_on(&self) -> bool {
        self.clk_conf >> 21 & 1 != 0
    }

    /// The time `n` `I2C_SCLK` cycles after `t`.
    fn after(&self, t: SimTime, n: u64) -> SimTime {
        let ps = (n as f64) * 1e12 / self.sclk_hz();
        t.saturating_add(SimTime(ps.round() as u64))
    }

    /// The first `I2C_SCLK` edge at or after `a`, on the grid through `t`.
    fn align(&self, t: SimTime, a: SimTime) -> SimTime {
        if a <= t {
            return t;
        }
        let period = 1e12 / self.sclk_hz();
        let n = ((a.0 - t.0) as f64 / period).ceil() as u64;
        self.after(t, n)
    }

    fn latch(&mut self) {
        self.timing = Timing {
            low: self.scl_low & 0x1ff,
            high: self.scl_high & 0x1ff,
            wait_high: self.scl_high >> 9 & 0x7f,
            sda_hold: self.sda_hold & 0x1ff,
            sda_sample: self.sda_sample & 0x1ff,
            start_hold: self.start_hold & 0x1ff,
            rstart_setup: self.rstart_setup & 0x1ff,
            stop_hold: self.stop_hold & 0x1ff,
            stop_setup: self.stop_setup & 0x1ff,
            filter: self.filter_cfg & 0x3ff,
            to: self.to & 0x3f,
            st_to: self.st_to & 0x1f,
            main_st_to: self.main_st_to & 0x1f,
        };
    }

    fn filter_cycles(&self, line: Line) -> u64 {
        let f = self.timing.filter;
        let (en, thres) = match line {
            Line::Scl => (f >> 8 & 1, f & 0xf),
            Line::Sda => (f >> 9 & 1, f >> 4 & 0xf),
        };
        if en != 0 { u64::from(thres) } else { 0 }
    }

    /// The pad level of `line` changed at `t` (`t` not before the
    /// controller's time: call [`Self::advance`] to `t` first).
    pub fn set_input(&mut self, line: Line, level: bool, t: SimTime) {
        let i = line as usize;
        if self.input[i].raw == level {
            return;
        }
        self.input[i].raw = level;
        let d = self.filter_cycles(line);
        if d == 0 {
            self.input[i].pending = None;
            self.see(line, level, t);
        } else if self.input[i].pending.is_some() && level == self.input[i].seen {
            // Back before the filter let the pulse through.
            self.input[i].pending = None;
        } else {
            self.input[i].pending = Some((self.after(t, d), level));
        }
    }

    fn see(&mut self, line: Line, level: bool, t: SimTime) {
        let inp = &mut self.input[line as usize];
        if inp.seen == level {
            return;
        }
        inp.seen = level;
        inp.since = t;
        if self.ctr & ctr::MS_MODE == 0 {
            self.slave_see(line, level, t);
            return;
        }
        if level && self.micro.front() == Some(&Micro::UntilHigh(line)) {
            self.micro.pop_front();
            self.t = self.align(self.t, t);
            self.moved = self.t;
        }
    }

    /// Pin-level I²C slave state machine (TRM §26.3.4) active when `MS_MODE == 0`.
    fn slave_see(&mut self, line: Line, level: bool, t: SimTime) {
        self.t = self.t.max(t);
        let scl_high = self.input[Line::Scl as usize].seen;
        let sda_high = self.input[Line::Sda as usize].seen;

        match line {
            Line::Sda => {
                if !scl_high {
                    return;
                }
                if !level {
                    // START / repeated START
                    self.bus_busy = true;
                    self.slave.phase = SlavePhase::Addr;
                    self.slave.shift = 0;
                    self.slave.bits = 0;
                    self.slave.addressed = false;
                    self.slave.ack_pending = false;
                    self.set(Line::Sda, true);
                } else {
                    // STOP
                    let was_addressed = self.slave.addressed;
                    self.bus_busy = false;
                    self.slave = SlaveState::new();
                    self.set(Line::Sda, true);
                    if was_addressed {
                        self.int_raw |= int::TRANS_COMPLETE;
                    }
                }
            }
            Line::Scl => {
                if level {
                    // Rising edge of SCL: sample SDA.
                    match self.slave.phase {
                        SlavePhase::Idle => {}
                        SlavePhase::Addr => {
                            self.slave.shift = (self.slave.shift << 1) | u8::from(sda_high);
                            self.slave.bits += 1;
                            if self.slave.bits == 8 {
                                let addr7 = self.slave.shift >> 1;
                                let target = (self.slave_addr & 0x7F) as u8;
                                self.slave.rw = (self.slave.shift & 1) != 0;
                                self.slave.addressed = addr7 == target;
                                self.slave.ack_pending = self.slave.addressed;
                                self.slave.phase = SlavePhase::AddrAck;
                            }
                        }
                        SlavePhase::AddrAck => {
                            // Master has sampled our ACK/NACK.
                            if !self.slave.addressed {
                                self.slave.phase = SlavePhase::Idle;
                            } else if self.slave.rw {
                                self.slave.shift = match self.tx.pop() {
                                    Some(b) => {
                                        self.update_fifo_ints();
                                        b
                                    }
                                    None => {
                                        self.int_raw |= int::TX_SEND_EMPTY;
                                        0xFF
                                    }
                                };
                                self.slave.bits = 0;
                                self.slave.phase = SlavePhase::TxByte;
                            } else {
                                self.slave.shift = 0;
                                self.slave.bits = 0;
                                self.slave.phase = SlavePhase::RxByte;
                            }
                        }
                        SlavePhase::RxByte => {
                            self.slave.shift = (self.slave.shift << 1) | u8::from(sda_high);
                            self.slave.bits += 1;
                            if self.slave.bits == 8 {
                                if self.rx.push(self.slave.shift) {
                                    self.slave.ack_pending = true;
                                    self.update_fifo_ints();
                                } else {
                                    self.int_raw |= int::RXFIFO_OVF;
                                    self.slave.ack_pending = false;
                                }
                                self.slave.phase = SlavePhase::RxAck;
                            }
                        }
                        SlavePhase::RxAck => {
                            self.slave.shift = 0;
                            self.slave.bits = 0;
                            self.slave.phase = SlavePhase::RxByte;
                        }
                        SlavePhase::TxByte => {
                            self.slave.bits += 1;
                            if self.slave.bits == 8 {
                                self.slave.phase = SlavePhase::TxAck;
                            }
                        }
                        SlavePhase::TxAck => {
                            // Master ACK (SDA low) continues TX; NACK ends transfer.
                            if !sda_high {
                                self.slave.shift = match self.tx.pop() {
                                    Some(b) => {
                                        self.update_fifo_ints();
                                        b
                                    }
                                    None => {
                                        self.int_raw |= int::TX_SEND_EMPTY;
                                        0xFF
                                    }
                                };
                                self.slave.bits = 0;
                                self.slave.phase = SlavePhase::TxByte;
                            } else {
                                self.slave.phase = SlavePhase::Idle;
                            }
                        }
                    }
                } else {
                    // Falling edge of SCL: drive SDA for ACK or TX data.
                    match self.slave.phase {
                        SlavePhase::AddrAck | SlavePhase::RxAck => {
                            self.set(Line::Sda, !self.slave.ack_pending);
                        }
                        SlavePhase::TxByte => {
                            let bit = (self.slave.shift >> (7 - self.slave.bits)) & 1 != 0;
                            self.set(Line::Sda, bit);
                        }
                        SlavePhase::Idle | SlavePhase::Addr | SlavePhase::RxByte | SlavePhase::TxAck => {
                            self.set(Line::Sda, true);
                        }
                    }
                }
            }
        }
    }

    // -----------------------------------------------------------------
    // Registers
    // -----------------------------------------------------------------

    fn fifo_st(&self) -> u32 {
        self.rx.raddr | self.rx.waddr << 5 | self.tx.raddr << 10 | self.tx.waddr << 15
    }

    fn sr(&self) -> u32 {
        u32::from(self.resp_rec)
            | u32::from(self.slave.rw) << 1
            | u32::from(self.arb_lost) << 3
            | u32::from(self.slave.addressed) << 5
            | u32::from(self.bus_busy) << 4
            | self.rx.count.min(63) << 8
            | 3 << 14
            | self.tx.count.min(63) << 18
            | u32::from(self.main_state & 7) << 24
            | u32::from(self.scl_state & 7) << 28
    }

    /// Read `I2C_DATA_REG`: pop one RX FIFO byte, or raise the underflow
    /// interrupt and return the byte at the read pointer if it is empty.
    pub fn pop_data(&mut self) -> u32 {
        match self.rx.pop() {
            Some(b) => {
                self.update_fifo_ints();
                u32::from(b)
            }
            None => {
                self.int_raw |= int::RXFIFO_UDF;
                u32::from(self.rx.ram[self.rx.raddr as usize])
            }
        }
    }

    /// The byte a `DATA` read would return, without popping the RX FIFO or
    /// raising the underflow interrupt (debugger reads).
    pub fn peek_data(&self) -> u32 {
        u32::from(self.rx.ram[self.rx.raddr as usize])
    }

    /// Read a register (a `DATA` read pops the RX FIFO). `None` if not modelled.
    pub fn read(&mut self, off: u32) -> Option<u32> {
        if off == reg::DATA {
            return Some(self.pop_data());
        }
        self.peek(off)
    }

    /// Read a register without side effects: `DATA` returns the next RX
    /// byte without popping it (debugger reads). `None` if not modelled.
    pub fn peek(&self, off: u32) -> Option<u32> {
        Some(match off {
            reg::SCL_LOW_PERIOD => self.scl_low,
            reg::CTR => self.ctr,
            reg::SR => self.sr(),
            reg::TO => self.to,
            reg::SLAVE_ADDR => self.slave_addr,
            reg::FIFO_ST => self.fifo_st(),
            reg::FIFO_CONF => self.fifo_conf,
            reg::DATA => self.peek_data(),
            reg::INT_RAW => self.int_raw,
            reg::INT_CLR => 0,
            reg::INT_ENA => self.int_ena,
            reg::INT_STATUS => self.int_raw & self.int_ena,
            reg::SDA_HOLD => self.sda_hold,
            reg::SDA_SAMPLE => self.sda_sample,
            reg::SCL_HIGH_PERIOD => self.scl_high,
            reg::SCL_START_HOLD => self.start_hold,
            reg::SCL_RSTART_SETUP => self.rstart_setup,
            reg::SCL_STOP_HOLD => self.stop_hold,
            reg::SCL_STOP_SETUP => self.stop_setup,
            reg::FILTER_CFG => self.filter_cfg,
            reg::CLK_CONF => self.clk_conf,
            o if (reg::COMD0..reg::COMD0 + 32).contains(&o) => self.comd[((o - reg::COMD0) / 4) as usize],
            reg::SCL_ST_TIME_OUT => self.st_to,
            reg::SCL_MAIN_ST_TIME_OUT => self.main_st_to,
            reg::SCL_SP_CONF => self.sp_conf,
            reg::SCL_STRETCH_CONF => self.stretch_conf,
            reg::DATE => 0x2007_0201,
            o if (reg::TXFIFO_START..reg::RXFIFO_START).contains(&o) => {
                u32::from(self.tx.ram[((o - reg::TXFIFO_START) / 4) as usize])
            }
            o if (reg::RXFIFO_START..0x200).contains(&o) => {
                u32::from(self.rx.ram[((o - reg::RXFIFO_START) / 4) as usize])
            }
            _ => return None,
        })
    }

    /// Write a register at time `t` (after [`Self::advance`] to `t`).
    /// `None` if not modelled.
    pub fn write(&mut self, off: u32, v: u32, t: SimTime) -> Option<()> {
        match off {
            reg::SCL_LOW_PERIOD => self.scl_low = v & 0x1ff,
            reg::CTR => {
                self.ctr = v & 0x7fff & !(ctr::TRANS_START | ctr::FSM_RST | ctr::CONF_UPGATE);
                if v & ctr::FSM_RST != 0 {
                    self.fsm_reset(t);
                }
                if v & ctr::CONF_UPGATE != 0 {
                    self.latch();
                    if self.sp_conf & 1 != 0 && self.run == Run::Idle {
                        self.bus_clear(t);
                    }
                }
                if v & ctr::TRANS_START != 0 {
                    self.trans_start(t);
                }
            }
            reg::TO => self.to = v & 0x3f,
            reg::SLAVE_ADDR => self.slave_addr = v & 0x8000_7fff,
            reg::FIFO_CONF => {
                self.fifo_conf = v & 0x7fff;
                if v & (1 << 13) != 0 {
                    self.tx.reset();
                }
                if v & (1 << 12) != 0 {
                    self.rx.reset();
                }
                self.update_fifo_ints();
            }
            reg::DATA => {
                if self.fifo_conf & (1 << 10) == 0 && !self.tx.push(v as u8) {
                    self.int_raw |= int::TXFIFO_OVF;
                }
                self.update_fifo_ints();
            }
            reg::INT_RAW | reg::INT_STATUS | reg::FIFO_ST | reg::SR | reg::DATE => {}
            reg::INT_CLR => self.int_raw &= !(v & int::ALL),
            reg::INT_ENA => self.int_ena = v & int::ALL,
            reg::SDA_HOLD => self.sda_hold = v & 0x1ff,
            reg::SDA_SAMPLE => self.sda_sample = v & 0x1ff,
            reg::SCL_HIGH_PERIOD => self.scl_high = v & 0xffff,
            reg::SCL_START_HOLD => self.start_hold = v & 0x1ff,
            reg::SCL_RSTART_SETUP => self.rstart_setup = v & 0x1ff,
            reg::SCL_STOP_HOLD => self.stop_hold = v & 0x1ff,
            reg::SCL_STOP_SETUP => self.stop_setup = v & 0x1ff,
            reg::FILTER_CFG => self.filter_cfg = v & 0x3ff,
            reg::CLK_CONF => self.clk_conf = v & 0x3f_ffff,
            o if (reg::COMD0..reg::COMD0 + 32).contains(&o) => {
                self.comd[((o - reg::COMD0) / 4) as usize] = v & 0x8000_3fff;
            }
            reg::SCL_ST_TIME_OUT => self.st_to = v & 0x1f,
            reg::SCL_MAIN_ST_TIME_OUT => self.main_st_to = v & 0x1f,
            reg::SCL_SP_CONF => self.sp_conf = v & 0xff,
            reg::SCL_STRETCH_CONF => self.stretch_conf = v & 0x3fff,
            o if (reg::TXFIFO_START..reg::RXFIFO_START).contains(&o) => {
                self.tx.ram[((o - reg::TXFIFO_START) / 4) as usize] = v as u8;
            }
            o if (reg::RXFIFO_START..0x200).contains(&o) => {}
            _ => return None,
        }
        Some(())
    }

    fn update_fifo_ints(&mut self) {
        let rx_wm = self.fifo_conf & 0x1f;
        let tx_wm = self.fifo_conf >> 5 & 0x1f;
        if self.rx.count >= rx_wm.max(1) {
            self.int_raw |= int::RXFIFO_WM;
        }
        if self.tx.count < tx_wm {
            self.int_raw |= int::TXFIFO_WM;
        }
    }

    // -----------------------------------------------------------------
    // The bit engine
    // -----------------------------------------------------------------

    fn set(&mut self, line: Line, level: bool) {
        let i = line as usize;
        if self.out[i] != level {
            self.out[i] = level;
            self.changes.push(SignalChange {
                at: self.t,
                signal: line.signal(),
                level,
            });
            if self.loopback[i] {
                self.set_input(line, level, self.t);
            }
        }
    }

    fn fsm_reset(&mut self, t: SimTime) {
        self.micro.clear();
        self.run = Run::Idle;
        self.t = self.t.max(t);
        self.set(Line::Scl, true);
        self.set(Line::Sda, true);
        self.holding = false;
        self.bus_busy = false;
        self.main_state = 0;
        self.scl_state = 0;
    }

    fn trans_start(&mut self, t: SimTime) {
        if self.ctr & ctr::MS_MODE == 0 || !matches!(self.run, Run::Idle | Run::Paused) {
            return;
        }
        self.t = self.t.max(t);
        self.moved = self.t;
        self.arb_lost = false;
        self.run = Run::Cmd { cmd: 0, left: None };
    }

    fn bus_clear(&mut self, t: SimTime) {
        self.t = self.t.max(t);
        self.moved = self.t;
        self.run = Run::Clearing;
        let n = self.sp_conf >> 1 & 0x1f;
        let tm = self.timing;
        self.micro.push_back(Micro::Set(Line::Sda, true));
        for _ in 0..n {
            self.micro.extend([
                Micro::Set(Line::Scl, false),
                Micro::SclState(3),
                Micro::Wait(u64::from(tm.low) + 1),
                Micro::Set(Line::Scl, true),
                Micro::SclState(4),
                Micro::Wait(u64::from(tm.wait_high) + 1),
                Micro::UntilHigh(Line::Scl),
                Micro::SclState(5),
                Micro::Wait(u64::from(tm.high) + 1),
            ]);
        }
        self.micro.push_back(Micro::ClearDone);
    }

    /// Queue the low period and the rising edge of one clock: from SCL
    /// pulled low, set SDA after the hold time, release SCL at the end of
    /// the low period, wait for it high, sample, pull it low again.
    fn clock(&mut self, sda: bool, sample: Option<Sample>) {
        let tm = self.timing;
        let low = u64::from(tm.low) + 1;
        let hold = (u64::from(tm.sda_hold) + 1).min(low);
        let high = u64::from(tm.high) + 1;
        let off = u64::from(tm.sda_sample.saturating_sub(tm.wait_high)).min(high);
        self.micro.extend([
            Micro::Wait(hold),
            Micro::Set(Line::Sda, sda),
            Micro::Wait(low - hold),
            Micro::Set(Line::Scl, true),
            Micro::SclState(4),
            Micro::Wait(u64::from(tm.wait_high) + 1),
            Micro::UntilHigh(Line::Scl),
            Micro::SclState(5),
            Micro::Wait(off),
        ]);
        if let Some(s) = sample {
            self.micro.push_back(Micro::Sample(s));
        }
        self.micro.extend([
            Micro::Wait(high - off),
            Micro::Set(Line::Scl, false),
            Micro::SclState(3),
        ]);
    }

    /// Queue SCL high with SDA released, from wherever the bus is: from
    /// SCL held low, one low period first.
    fn release_to_high(&mut self, sda: bool) {
        let tm = self.timing;
        if self.holding {
            let low = u64::from(tm.low) + 1;
            let hold = (u64::from(tm.sda_hold) + 1).min(low);
            self.micro.extend([
                Micro::Wait(hold),
                Micro::Set(Line::Sda, sda),
                Micro::Wait(low - hold),
                Micro::Set(Line::Scl, true),
                Micro::SclState(4),
                Micro::Wait(u64::from(tm.wait_high) + 1),
            ]);
        } else {
            self.micro.push_back(Micro::Set(Line::Sda, sda));
        }
        self.micro.extend([Micro::UntilHigh(Line::Scl), Micro::SclState(5)]);
    }

    fn queue_start(&mut self) {
        let tm = self.timing;
        self.release_to_high(true);
        self.micro.extend([
            Micro::UntilHigh(Line::Sda),
            Micro::Wait(u64::from(tm.rstart_setup) + 1),
            Micro::SclState(1),
            Micro::Set(Line::Sda, false),
            Micro::Started,
            Micro::Wait(u64::from(tm.start_hold) + 1),
            Micro::Set(Line::Scl, false),
            Micro::SclState(3),
        ]);
        self.holding = true;
    }

    fn queue_stop(&mut self, cmd: Option<usize>) {
        let tm = self.timing;
        self.release_to_high(false);
        self.micro.extend([
            Micro::Wait(u64::from(tm.stop_setup) + 1),
            Micro::SclState(6),
            Micro::Set(Line::Sda, true),
            Micro::UntilHigh(Line::Sda),
            Micro::Stopped,
        ]);
        if let Some(n) = cmd {
            self.micro.push_back(Micro::Done(n));
        }
        self.micro
            .extend([Micro::Wait(u64::from(tm.stop_hold) + 1), Micro::Free]);
        self.holding = false;
        self.run = Run::Ending;
    }

    fn queue_write_byte(&mut self, b: u8, check: bool, exp: bool) {
        let lsb = self.ctr & ctr::TX_LSB_FIRST != 0;
        for k in 0..8 {
            let bit = if lsb { b >> k & 1 } else { b >> (7 - k) & 1 } != 0;
            self.clock(bit, Some(Sample::Sent(bit)));
        }
        self.clock(true, Some(Sample::Ack { check, exp }));
        self.micro.push_back(Micro::ByteDone);
    }

    fn queue_read_byte(&mut self, ack: bool) {
        self.shift = 0;
        self.bits = 0;
        for _ in 0..8 {
            self.clock(true, Some(Sample::Data));
        }
        // ack_value 0 answers ACK (SDA low), 1 NACK (released).
        self.clock(ack, Some(Sample::OwnAck));
        self.micro.push_back(Micro::ByteDone);
    }

    /// Queue the next piece of the command list (a command, or the next
    /// byte of a WRITE or READ). Returns false when there is nothing to do.
    fn next_piece(&mut self) -> bool {
        loop {
            let Run::Cmd { cmd, left } = self.run else {
                return false;
            };
            if cmd >= self.comd.len() {
                // Ran off the list without STOP or END: the FSM waits.
                self.run = Run::Idle;
                return false;
            }
            let c = self.comd[cmd];
            match c >> 11 & 7 {
                opc @ (op::WRITE | op::READ) => {
                    let left = left.unwrap_or(c & 0xff);
                    if left == 0 {
                        self.comd[cmd] |= 1 << 31;
                        self.run = Run::Cmd {
                            cmd: cmd + 1,
                            left: None,
                        };
                        continue;
                    }
                    self.run = Run::Cmd {
                        cmd,
                        left: Some(left - 1),
                    };
                    if opc == op::WRITE {
                        let b = self.tx.pop().unwrap_or_else(|| {
                            self.int_raw |= int::MST_TXFIFO_UDF;
                            0xff
                        });
                        self.update_fifo_ints();
                        self.main_state = if self.after_start { 1 } else { 4 };
                        self.after_start = false;
                        self.queue_write_byte(b, c >> 8 & 1 != 0, c >> 9 & 1 != 0);
                    } else {
                        self.main_state = 3;
                        self.queue_read_byte(c >> 10 & 1 != 0);
                    }
                    return true;
                }
                op::RSTART => {
                    self.after_start = true;
                    self.queue_start();
                    self.micro.push_back(Micro::Done(cmd));
                    self.run = Run::Cmd {
                        cmd: cmd + 1,
                        left: None,
                    };
                    return true;
                }
                op::STOP => {
                    self.queue_stop(Some(cmd));
                    return true;
                }
                op::END => {
                    self.micro.extend([Micro::Done(cmd), Micro::Pause]);
                    self.run = Run::Ending;
                    return true;
                }
                _ => {
                    // Not a command: the list hangs here.
                    self.run = Run::Idle;
                    return false;
                }
            }
        }
    }

    fn abort(&mut self, bits: u32) {
        self.int_raw |= bits;
        self.micro.clear();
        self.set(Line::Scl, true);
        self.set(Line::Sda, true);
        self.run = Run::Idle;
        self.holding = false;
        self.bus_busy = false;
        self.main_state = 0;
        self.scl_state = 0;
    }

    /// The earliest timeout while waiting for a line to go high, with the
    /// interrupt bits it raises.
    fn timeout(&self) -> Option<(SimTime, u32)> {
        let tm = self.timing;
        let mut cands = vec![
            (self.after(self.moved, 1 << tm.st_to.min(22)), int::SCL_ST_TO),
            (self.after(self.moved, 1 << tm.main_st_to.min(22)), int::SCL_MAIN_ST_TO),
        ];
        if tm.to & 0x20 != 0 {
            let since = self.input[Line::Scl as usize].since.max(self.moved);
            cands.push((self.after(since, 1 << (tm.to & 0x1f)), int::TIME_OUT));
        }
        let first = cands.iter().map(|c| c.0).min()?;
        let bits = cands.iter().filter(|c| c.0 == first).fold(0, |b, c| b | c.1);
        Some((first, bits))
    }

    fn next_pending(&self) -> Option<(SimTime, Line, bool)> {
        [Line::Scl, Line::Sda]
            .into_iter()
            .filter_map(|l| self.input[l as usize].pending.map(|(t, v)| (t, l, v)))
            .min_by_key(|p| p.0)
    }

    /// When the bit engine's next step is due (`None`: waiting for an
    /// input with no timeout, or nothing to do).
    fn step_time(&self) -> Option<SimTime> {
        match self.micro.front() {
            Some(Micro::At(t)) => Some(*t),
            Some(Micro::UntilHigh(l)) if !self.input[*l as usize].seen => self.timeout().map(|t| t.0),
            Some(_) => Some(self.t),
            None if matches!(self.run, Run::Cmd { .. }) => Some(self.t),
            None => None,
        }
    }

    /// Earliest time at which the controller needs [`Self::advance`].
    pub fn next_event(&self) -> Option<SimTime> {
        if !self.clock_on() {
            return None;
        }
        let pending = self.next_pending().map(|p| p.0);
        [pending, self.step_time()].into_iter().flatten().min()
    }

    /// Run the controller up to `limit` (line levels must be known up to
    /// `limit`).
    pub fn advance(&mut self, limit: SimTime) {
        if !self.clock_on() {
            return;
        }
        loop {
            let step = self.step_time();
            if let Some((eff, line, level)) = self.next_pending()
                && eff <= limit
                && step.is_none_or(|s| eff <= s)
            {
                self.input[line as usize].pending = None;
                self.see(line, level, eff);
                continue;
            }
            let Some(m) = self.micro.front().copied() else {
                if self.next_piece() {
                    continue;
                }
                break;
            };
            match m {
                Micro::Wait(n) => {
                    let t = self.after(self.t, n);
                    self.micro[0] = Micro::At(t);
                    continue;
                }
                Micro::At(t) => {
                    if t > limit {
                        break;
                    }
                    self.t = t;
                }
                Micro::UntilHigh(line) if !self.input[line as usize].seen => match self.timeout() {
                    Some((t, bits)) if t <= limit => {
                        self.t = t;
                        self.abort(bits);
                        continue;
                    }
                    _ => break,
                },
                _ => {}
            }
            self.micro.pop_front();
            self.moved = self.t;
            self.exec(m);
        }
    }

    fn exec(&mut self, m: Micro) {
        match m {
            Micro::Set(line, level) => self.set(line, level),
            Micro::SclState(s) => self.scl_state = s,
            Micro::Sample(s) => self.sample(s),
            Micro::Started => {
                self.int_raw |= int::TRANS_START;
                self.bus_busy = true;
            }
            Micro::Done(n) => self.comd[n] |= 1 << 31,
            Micro::ByteDone => {
                self.int_raw |= int::BYTE_TRANS_DONE;
                self.holding = true;
            }
            Micro::NackStop => {
                self.micro.clear();
                self.holding = true;
                self.queue_stop(None);
            }
            Micro::Stopped => {
                self.int_raw |= int::TRANS_COMPLETE;
                self.resp_rec = self.input[Line::Sda as usize].seen;
                self.bus_busy = false;
                self.main_state = 0;
            }
            Micro::Free => {
                self.run = Run::Idle;
                self.scl_state = 0;
            }
            Micro::Pause => {
                self.int_raw |= int::END_DETECT;
                self.run = Run::Paused;
            }
            Micro::ClearDone => {
                self.sp_conf &= !1;
                self.run = Run::Idle;
                self.scl_state = 0;
            }
            Micro::Wait(_) | Micro::At(_) | Micro::UntilHigh(_) => {}
        }
    }

    fn sample(&mut self, s: Sample) {
        let sda = self.input[Line::Sda as usize].seen;
        match s {
            Sample::Sent(bit) => {
                if bit && !sda && self.ctr & ctr::ARBITRATION_EN != 0 {
                    self.arb_lost = true;
                    self.abort(int::ARBITRATION_LOST);
                }
            }
            Sample::Ack { check, exp } => {
                self.resp_rec = sda;
                self.main_state = 6;
                if check && sda != exp {
                    self.int_raw |= int::NACK;
                    // Finish this clock, then STOP.
                    let at = self
                        .micro
                        .iter()
                        .position(|m| *m == Micro::ByteDone)
                        .unwrap_or(self.micro.len());
                    self.micro.truncate(at);
                    self.micro.push_back(Micro::NackStop);
                }
            }
            Sample::Data => {
                self.shift = if self.ctr & ctr::RX_LSB_FIRST != 0 {
                    self.shift >> 1 | u8::from(sda) << 7
                } else {
                    self.shift << 1 | u8::from(sda)
                };
                self.bits += 1;
                if self.bits == 8 {
                    if !self.rx.push(self.shift) {
                        self.int_raw |= int::RXFIFO_OVF;
                    }
                    self.update_fifo_ints();
                    self.main_state = 5;
                }
            }
            Sample::OwnAck => self.resp_rec = sda,
        }
    }
}

#[cfg(test)]
mod tests {
    use slabvolt_component_api::bus::i2c::{I2cLine, I2cTarget};

    use slabvolt_components::i2c::I2cRegisterFile;
    use slabvolt_components::i2c::phy::TargetPhy;

    use super::*;

    /// esp-hal 1.2.2's timing for `frequency` on XTAL (`low_level/v3.rs`).
    fn esp_hal_timing(i: &mut I2c, bus_hz: u32) {
        let sclk = 40_000_000 / (40_000_000 / (bus_hz * 1024) + 1);
        let half = sclk / bus_hz / 2;
        let wait_high = if bus_hz >= 80_000 { half / 2 - 2 } else { half / 4 };
        let high = half - wait_high;
        let t = SimTime::ZERO;
        i.write(reg::CLK_CONF, (40_000_000 / (bus_hz * 1024)) | 1 << 21, t)
            .unwrap();
        i.write(reg::CTR, ctr::MS_MODE | 0b11 | ctr::ARBITRATION_EN, t).unwrap();
        i.write(reg::FILTER_CFG, 7 | 7 << 4 | 0b11 << 8, t).unwrap();
        i.write(reg::SCL_LOW_PERIOD, half - 1, t).unwrap();
        i.write(reg::SCL_HIGH_PERIOD, high | wait_high << 9, t).unwrap();
        i.write(reg::SDA_HOLD, half / 4 - 1, t).unwrap();
        i.write(reg::SDA_SAMPLE, half / 2 - 1, t).unwrap();
        i.write(reg::SCL_RSTART_SETUP, half - 1, t).unwrap();
        i.write(reg::SCL_STOP_SETUP, half - 1, t).unwrap();
        i.write(reg::SCL_START_HOLD, half - 1, t).unwrap();
        i.write(reg::SCL_STOP_HOLD, half - 1, t).unwrap();
        i.write(reg::TO, 0x20 | 16, t).unwrap();
        i.write(
            reg::CTR,
            ctr::MS_MODE | 0b11 | ctr::ARBITRATION_EN | ctr::CONF_UPGATE,
            t,
        )
        .unwrap();
    }

    fn cmd(opcode: u32, ack_check: bool, ack_exp: bool, ack_value: bool, n: u32) -> u32 {
        opcode << 11 | u32::from(ack_value) << 10 | u32::from(ack_exp) << 9 | u32::from(ack_check) << 8 | n
    }

    /// Ideal wires (no rise time): the controller and one target, the
    /// target's SDA valid `t_vd` after SCL falls.
    struct Bench {
        i2c: I2c,
        phy: TargetPhy,
        dev: Box<dyn I2cTarget>,
        sink: bool,
        due: Option<(SimTime, bool)>,
        t_vd: SimTime,
        /// Line levels and when they changed.
        scl: Vec<(SimTime, bool)>,
        sda: Vec<(SimTime, bool)>,
        /// Hold SCL low (a stretching target) until this time.
        stretch_until: Option<SimTime>,
    }

    impl Bench {
        fn new(dev: Box<dyn I2cTarget>) -> Self {
            let mut i2c = I2c::new();
            i2c.set_loopback(Line::Scl, false, SimTime::ZERO);
            i2c.set_loopback(Line::Sda, false, SimTime::ZERO);
            Self {
                i2c,
                phy: TargetPhy::new(true, true),
                dev,
                sink: false,
                due: None,
                t_vd: SimTime::from_ns(300),
                scl: vec![(SimTime::ZERO, true)],
                sda: vec![(SimTime::ZERO, true)],
                stretch_until: None,
            }
        }

        fn level(&self, line: Line) -> bool {
            match line {
                Line::Scl => self.i2c.output(Line::Scl),
                Line::Sda => self.i2c.output(Line::Sda) && !self.sink,
            }
        }

        fn levels(&self, t: SimTime) -> (bool, bool) {
            let stretched = self.stretch_until.is_some_and(|u| t < u);
            (self.level(Line::Scl) && !stretched, self.level(Line::Sda))
        }

        /// Propagate the current outputs at `t` to the lines, the target
        /// and the controller's inputs.
        fn settle(&mut self, t: SimTime) {
            let (scl, sda) = self.levels(t);
            for (line, level) in [(Line::Scl, scl), (Line::Sda, sda)] {
                let log = if line == Line::Scl {
                    &mut self.scl
                } else {
                    &mut self.sda
                };
                if log.last().map(|e| e.1) != Some(level) {
                    log.push((t, level));
                    let l = if line == Line::Scl { I2cLine::Scl } else { I2cLine::Sda };
                    if let Some(sink) = self.phy.line(l, level, self.dev.as_mut()) {
                        self.due = Some((t.saturating_add(self.t_vd), sink));
                    }
                }
                self.i2c.set_input(line, level, t);
            }
        }

        fn run_until(&mut self, end: SimTime) {
            loop {
                let ctrl = self.i2c.next_event();
                let stretch = self.stretch_until.filter(|&u| u > self.scl.last().unwrap().0);
                let t = [ctrl, self.due.map(|d| d.0), stretch].into_iter().flatten().min();
                let Some(t) = t.filter(|&t| t <= end) else { break };
                self.i2c.advance(t);
                self.i2c.take_changes();
                if let Some((at, sink)) = self.due
                    && at <= t
                {
                    self.due = None;
                    self.sink = sink;
                }
                if stretch == Some(t) {
                    self.stretch_until = None;
                }
                self.settle(t);
            }
        }
    }

    fn rising(log: &[(SimTime, bool)]) -> Vec<SimTime> {
        log.iter().filter(|e| e.1).map(|e| e.0).skip(1).collect()
    }

    fn setup_write(b: &mut Bench, bytes: &[u8]) {
        let t = SimTime::ZERO;
        esp_hal_timing(&mut b.i2c, 100_000);
        for &x in bytes {
            b.i2c.write(reg::DATA, u32::from(x), t).unwrap();
        }
        b.i2c
            .write(reg::COMD0, cmd(op::RSTART, false, false, false, 0), t)
            .unwrap();
        b.i2c
            .write(
                reg::COMD0 + 4,
                cmd(op::WRITE, true, false, false, bytes.len() as u32),
                t,
            )
            .unwrap();
        b.i2c
            .write(reg::COMD0 + 8, cmd(op::STOP, false, false, false, 0), t)
            .unwrap();
    }

    #[test]
    fn a_write_reaches_the_target_at_the_trm_clock_rate() {
        let mut b = Bench::new(Box::new(I2cRegisterFile::new(0x50, 16)));
        setup_write(&mut b, &[0x50 << 1, 0x02, 0xab, 0xcd]);
        let t0 = SimTime::from_us(1);
        b.i2c
            .write(
                reg::CTR,
                ctr::MS_MODE | 0b11 | ctr::ARBITRATION_EN | ctr::TRANS_START,
                t0,
            )
            .unwrap();
        b.run_until(SimTime::from_ms(1));
        let raw = b.i2c.read(reg::INT_RAW).unwrap();
        assert_ne!(raw & int::TRANS_COMPLETE, 0, "INT_RAW {raw:#x}");
        assert_eq!(
            raw & (int::NACK | int::TIME_OUT | int::ARBITRATION_LOST),
            0,
            "INT_RAW {raw:#x}"
        );
        for n in 0..3 {
            assert_ne!(b.i2c.read(reg::COMD0 + 4 * n).unwrap() >> 31, 0, "COMD{n} done");
        }
        let sr = b.i2c.read(reg::SR).unwrap();
        assert_eq!(sr & 1, 1, "RESP_REC after the STOP");
        assert_eq!(sr & 1 << 4, 0, "bus free");
        // 4 bytes x 9 clocks; the clock period is LOW + HIGH + WAIT_HIGH + 3
        // = 199 + 102 + 98 + 3 = 402 cycles of 25 ns.
        let rises = rising(&b.scl);
        assert_eq!(rises.len(), 4 * 9 + 1, "36 data clocks and the STOP");
        let period = rises[5].0 - rises[4].0;
        assert_eq!(period, 402 * 25_000, "SCL period {period} ps");
    }

    #[test]
    fn a_write_then_read_returns_the_registers() {
        let mut b = Bench::new(Box::new(I2cRegisterFile::new(0x50, 16)));
        // Write pointer 4 and data 0x11 0x22 0x33, then read them back.
        setup_write(&mut b, &[0x50 << 1, 0x04, 0x11, 0x22, 0x33]);
        let go = ctr::MS_MODE | 0b11 | ctr::ARBITRATION_EN | ctr::TRANS_START;
        b.i2c.write(reg::CTR, go, SimTime::from_us(1)).unwrap();
        b.run_until(SimTime::from_ms(1));
        let t = SimTime::from_ms(1);
        b.i2c.write(reg::INT_CLR, int::ALL, t).unwrap();
        b.i2c.write(reg::FIFO_CONF, 0x408b | 3 << 12, t).unwrap();
        b.i2c.write(reg::FIFO_CONF, 0x408b, t).unwrap();
        for c in 0..8 {
            b.i2c.write(reg::COMD0 + 4 * c, 0, t).unwrap();
        }
        // esp-hal's write_read: START WRITE(addr, reg) END, then
        // RSTART WRITE(addr|R) READ(n-1, ACK) READ(1, NACK) STOP.
        b.i2c.write(reg::DATA, 0x50 << 1, t).unwrap();
        b.i2c.write(reg::DATA, 0x04, t).unwrap();
        b.i2c
            .write(reg::COMD0, cmd(op::RSTART, false, false, false, 0), t)
            .unwrap();
        b.i2c
            .write(reg::COMD0 + 4, cmd(op::WRITE, true, false, false, 2), t)
            .unwrap();
        b.i2c
            .write(reg::COMD0 + 8, cmd(op::END, false, false, false, 0), t)
            .unwrap();
        b.i2c.write(reg::CTR, go, t).unwrap();
        b.run_until(SimTime::from_ms(2));
        let raw = b.i2c.read(reg::INT_RAW).unwrap();
        assert_ne!(raw & int::END_DETECT, 0, "INT_RAW {raw:#x}");
        assert_eq!(raw & int::TRANS_COMPLETE, 0);
        assert!(!b.level(Line::Scl), "END holds SCL low");
        let t = SimTime::from_ms(2);
        b.i2c.write(reg::INT_CLR, int::ALL, t).unwrap();
        for c in 0..8 {
            b.i2c.write(reg::COMD0 + 4 * c, 0, t).unwrap();
        }
        b.i2c.write(reg::DATA, 0x50 << 1 | 1, t).unwrap();
        b.i2c
            .write(reg::COMD0, cmd(op::RSTART, false, false, false, 0), t)
            .unwrap();
        b.i2c
            .write(reg::COMD0 + 4, cmd(op::WRITE, true, false, false, 1), t)
            .unwrap();
        b.i2c
            .write(reg::COMD0 + 8, cmd(op::READ, false, false, false, 2), t)
            .unwrap();
        b.i2c
            .write(reg::COMD0 + 12, cmd(op::READ, false, false, true, 1), t)
            .unwrap();
        b.i2c
            .write(reg::COMD0 + 16, cmd(op::STOP, false, false, false, 0), t)
            .unwrap();
        b.i2c.write(reg::CTR, go, t).unwrap();
        b.run_until(SimTime::from_ms(3));
        let raw = b.i2c.read(reg::INT_RAW).unwrap();
        assert_ne!(raw & int::TRANS_COMPLETE, 0, "INT_RAW {raw:#x}");
        assert_eq!(raw & int::NACK, 0);
        let sr = b.i2c.read(reg::SR).unwrap();
        assert_eq!(sr >> 8 & 0x3f, 3, "three bytes in the RX FIFO");
        assert_eq!(sr & 1, 1, "RESP_REC: esp-hal's check passes");
        let got: Vec<u32> = (0..3).map(|_| b.i2c.read(reg::DATA).unwrap()).collect();
        assert_eq!(got, [0x11, 0x22, 0x33]);
    }

    #[test]
    fn an_absent_address_raises_nack_and_stops() {
        let mut b = Bench::new(Box::new(I2cRegisterFile::new(0x50, 16)));
        setup_write(&mut b, &[0x23 << 1, 0x00]);
        b.i2c
            .write(reg::CTR, ctr::MS_MODE | 0b11 | ctr::TRANS_START, SimTime::from_us(1))
            .unwrap();
        b.run_until(SimTime::from_ms(1));
        let raw = b.i2c.read(reg::INT_RAW).unwrap();
        assert_ne!(raw & int::NACK, 0, "INT_RAW {raw:#x}");
        assert_ne!(raw & int::TRANS_COMPLETE, 0, "the STOP after the NACK");
        assert_eq!(b.i2c.read(reg::COMD0 + 4).unwrap() >> 31, 0, "the WRITE is not done");
        assert_eq!(rising(&b.scl).len(), 9 + 1, "one byte, then STOP");
        assert!(b.level(Line::Scl) && b.level(Line::Sda), "bus released");
    }

    #[test]
    fn a_stretched_clock_waits_and_a_stuck_one_times_out() {
        let mut b = Bench::new(Box::new(I2cRegisterFile::new(0x50, 16)));
        setup_write(&mut b, &[0x50 << 1, 0x00]);
        b.i2c
            .write(reg::CTR, ctr::MS_MODE | 0b11 | ctr::TRANS_START, SimTime::from_us(1))
            .unwrap();
        // The target holds SCL low for 20 us during the first clock.
        b.run_until(SimTime::from_us(10));
        b.stretch_until = Some(SimTime::from_us(30));
        b.run_until(SimTime::from_ms(1));
        let raw = b.i2c.read(reg::INT_RAW).unwrap();
        assert_ne!(raw & int::TRANS_COMPLETE, 0, "INT_RAW {raw:#x}");
        let rises = rising(&b.scl);
        assert!(
            rises.contains(&SimTime::from_us(30)),
            "SCL rises when released: {rises:?}"
        );
        // After a stretch the high period counts from SCL seen high: the
        // 7-cycle input filter, then HIGH + 1 = 103 cycles.
        let i = b.scl.iter().position(|e| e.0 == SimTime::from_us(30)).unwrap();
        let high = b.scl[i + 1].0.0 - b.scl[i].0.0;
        assert_eq!(high, 110 * 25_000, "high {high} ps");

        // Held for good: TIME_OUT after 2^16 cycles (1.64 ms) of SCL low.
        let mut b = Bench::new(Box::new(I2cRegisterFile::new(0x50, 16)));
        setup_write(&mut b, &[0x50 << 1, 0x00]);
        b.i2c
            .write(reg::CTR, ctr::MS_MODE | 0b11 | ctr::TRANS_START, SimTime::from_us(1))
            .unwrap();
        b.run_until(SimTime::from_us(10));
        b.stretch_until = Some(SimTime::from_ms(100));
        b.run_until(SimTime::from_ms(5));
        let raw = b.i2c.read(reg::INT_RAW).unwrap();
        assert_ne!(raw & int::TIME_OUT, 0, "INT_RAW {raw:#x}");
        assert_eq!(raw & int::TRANS_COMPLETE, 0);
        assert!(b.i2c.output(Line::Scl) && b.i2c.output(Line::Sda), "released");
    }

    #[test]
    fn a_short_glitch_is_filtered_out() {
        let mut i = I2c::new();
        i.set_loopback(Line::Scl, false, SimTime::ZERO);
        i.write(reg::FILTER_CFG, 7 | 0b11 << 8, SimTime::ZERO).unwrap();
        i.write(reg::CTR, ctr::CONF_UPGATE, SimTime::ZERO).unwrap();
        // 100 ns low pulse: shorter than 7 cycles (175 ns).
        i.set_input(Line::Scl, false, SimTime::from_ns(1000));
        i.set_input(Line::Scl, true, SimTime::from_ns(1100));
        i.advance(SimTime::from_us(2));
        assert!(i.seen(Line::Scl));
        assert_eq!(i.input[0].since, SimTime::ZERO);
        // 300 ns: seen 175 ns after each edge.
        i.set_input(Line::Scl, false, SimTime::from_us(3));
        i.advance(SimTime::from_ns(3170));
        assert!(i.seen(Line::Scl));
        i.advance(SimTime::from_ns(3175));
        assert!(!i.seen(Line::Scl));
    }

    #[test]
    fn registers_reset_to_the_svd_values() {
        let mut i = I2c::new();
        let expect = [
            (reg::CTR, 0x20b),
            (reg::SR, 0xc000),
            (reg::TO, 0x10),
            (reg::FIFO_CONF, 0x408b),
            (reg::INT_RAW, 0x2),
            (reg::SCL_START_HOLD, 8),
            (reg::SCL_RSTART_SETUP, 8),
            (reg::SCL_STOP_HOLD, 8),
            (reg::SCL_STOP_SETUP, 8),
            (reg::FILTER_CFG, 0x300),
            (reg::CLK_CONF, 0x20_0000),
            (reg::SCL_ST_TIME_OUT, 0x10),
            (reg::SCL_MAIN_ST_TIME_OUT, 0x10),
            (reg::DATE, 0x2007_0201),
        ];
        for (off, v) in expect {
            assert_eq!(i.read(off), Some(v), "{off:#x}");
        }
    }

    /// Drive an ideal external master waveform onto a slave `I2c`,
    /// recording the slave's SDA drive on every ninth clock (ACK = low) and
    /// every data bit when reading.
    fn drive_master_onto_slave(ctl: &mut I2c, addr: u8, read: bool, tx_bytes: &[u8], rx_len: usize) -> (bool, Vec<u8>) {
        let mut t = SimTime::from_us(10);
        let step = SimTime::from_us(5);
        // Idle high -> START (SDA falls while SCL high)
        ctl.set_input(Line::Sda, false, t);
        t = t.saturating_add(step);
        ctl.set_input(Line::Scl, false, t);

        let clock_bit_out = |ctl: &mut I2c, t: &mut SimTime, bit: bool| {
            *t = t.saturating_add(step);
            ctl.set_input(Line::Sda, bit, *t);
            *t = t.saturating_add(step);
            ctl.set_input(Line::Scl, true, *t);
            *t = t.saturating_add(step);
            ctl.set_input(Line::Scl, false, *t);
        };
        let clock_bit_in = |ctl: &mut I2c, t: &mut SimTime| -> bool {
            *t = t.saturating_add(step);
            // Master releases SDA; line follows slave's open-drain output.
            let lvl = ctl.output(Line::Sda);
            ctl.set_input(Line::Sda, lvl, *t);
            *t = t.saturating_add(step);
            ctl.set_input(Line::Scl, true, *t);
            let sampled = ctl.output(Line::Sda);
            *t = t.saturating_add(step);
            ctl.set_input(Line::Scl, false, *t);
            sampled
        };

        let addr_byte = (addr << 1) | u8::from(read);
        for i in (0..8).rev() {
            clock_bit_out(ctl, &mut t, (addr_byte >> i) & 1 != 0);
        }
        let addr_ack = !clock_bit_in(ctl, &mut t);

        let mut received = Vec::new();
        if addr_ack {
            if !read {
                for &b in tx_bytes {
                    for i in (0..8).rev() {
                        clock_bit_out(ctl, &mut t, (b >> i) & 1 != 0);
                    }
                    let _ack = !clock_bit_in(ctl, &mut t);
                }
            } else {
                for idx in 0..rx_len {
                    let mut byte = 0u8;
                    for _ in 0..8 {
                        byte = (byte << 1) | u8::from(clock_bit_in(ctl, &mut t));
                    }
                    received.push(byte);
                    // Master ACKs all bytes except the last.
                    clock_bit_out(ctl, &mut t, idx + 1 == rx_len);
                }
            }
        }

        // STOP: SDA low, SCL high, SDA high.
        t = t.saturating_add(step);
        ctl.set_input(Line::Sda, false, t);
        t = t.saturating_add(step);
        ctl.set_input(Line::Scl, true, t);
        t = t.saturating_add(step);
        ctl.set_input(Line::Sda, true, t);

        (addr_ack, received)
    }

    #[test]
    fn slave_mode_receives_writes_transmits_reads_and_nacks_other_addresses() {
        let mut ctl = I2c::new();
        let t0 = SimTime::from_us(1);
        // MS_MODE = 0 (slave), open-drain SDA/SCL enabled.
        ctl.write(reg::CTR, 0b11, t0).unwrap();
        ctl.write(reg::SLAVE_ADDR, 0x42, t0).unwrap();
        ctl.write(reg::INT_ENA, int::TRANS_COMPLETE, t0).unwrap();

        // 1. Wrong address NACKs.
        let (ack_wrong, _) = drive_master_onto_slave(&mut ctl, 0x43, false, &[0xAA], 0);
        assert!(!ack_wrong, "slave must NACK non-matching address");

        // 2. Matching write fills RX FIFO and raises TRANS_COMPLETE.
        ctl.write(reg::INT_CLR, int::TRANS_COMPLETE, t0).unwrap();
        let (ack_w, _) = drive_master_onto_slave(&mut ctl, 0x42, false, &[0x12, 0x34], 0);
        assert!(ack_w, "slave must ACK matching write address");
        assert_ne!(ctl.read(reg::INT_RAW).unwrap() & int::TRANS_COMPLETE, 0);
        assert_eq!(ctl.read(reg::DATA).unwrap() & 0xFF, 0x12);
        assert_eq!(ctl.read(reg::DATA).unwrap() & 0xFF, 0x34);

        // 3. Matching read streams bytes from TX FIFO.
        ctl.write(reg::DATA, 0xDE, t0).unwrap();
        ctl.write(reg::DATA, 0xAD, t0).unwrap();
        let (ack_r, rx) = drive_master_onto_slave(&mut ctl, 0x42, true, &[], 2);
        assert!(ack_r, "slave must ACK matching read address");
        assert_eq!(rx, vec![0xDE, 0xAD]);
    }
}
