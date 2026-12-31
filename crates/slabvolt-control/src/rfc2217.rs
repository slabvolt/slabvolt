//! RFC 2217 (Telnet COM-PORT-OPTION) parser and ESP32-C3 DTR/RTS auto-reset circuit.

/// Telnet IAC (Interpret As Command).
pub const IAC: u8 = 255;
/// Telnet SE (Subnegotiation End).
pub const SE: u8 = 240;
/// Telnet SB (Subnegotiation Begin).
pub const SB: u8 = 250;
/// Telnet WILL.
pub const WILL: u8 = 251;
/// Telnet WONT.
pub const WONT: u8 = 252;
/// Telnet DO.
pub const DO: u8 = 253;
/// Telnet DONT.
pub const DONT: u8 = 254;

/// Telnet option: BINARY transmission.
pub const OPT_BINARY: u8 = 0;
/// Telnet option: SUPPRESS-GO-AHEAD.
pub const OPT_SGA: u8 = 3;
/// Telnet option: COM-PORT-OPTION (RFC 2217).
pub const OPT_COM_PORT: u8 = 44;

/// RFC 2217 client->server subcommands.
pub mod com_port {
    /// Set baud rate (4-byte big-endian u32; 0 = query).
    pub const SET_BAUDRATE: u8 = 1;
    /// Set data size (5..=8; 0 = query).
    pub const SET_DATASIZE: u8 = 2;
    /// Set parity (1=NONE, 2=ODD, 3=EVEN, 4=MARK, 5=SPACE; 0 = query).
    pub const SET_PARITY: u8 = 3;
    /// Set stop size (1=1, 2=2, 3=1.5; 0 = query).
    pub const SET_STOPSIZE: u8 = 4;
    /// Set control lines (DTR/RTS/flow control).
    pub const SET_CONTROL: u8 = 5;
    /// Purge RX/TX buffers.
    pub const PURGE_DATA: u8 = 12;

    /// Server->client reply offset (+100).
    pub const SERVER_OFFSET: u8 = 100;

    /// Assert DTR.
    pub const DTR_ON: u8 = 8;
    /// Deassert DTR.
    pub const DTR_OFF: u8 = 9;
    /// Assert RTS.
    pub const RTS_ON: u8 = 11;
    /// Deassert RTS.
    pub const RTS_OFF: u8 = 12;
}

/// Result of a DTR/RTS transition on the ESP32-C3 two-transistor auto-reset circuit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoResetEvent {
    /// Rising edge of EN with GPIO9 high -> normal SPI flash boot reset.
    NormalBootReset,
    /// Rising edge of EN with GPIO9 low -> ROM serial download mode reset.
    DownloadModeReset,
}

/// Classic two-NPN (S8050) ESP32-C3 auto-reset circuit driven by DTR and RTS.
///
/// Truth table (active-high logic for DTR/RTS assertion, physical pin voltage for EN/GPIO9):
/// - `DTR=0, RTS=0` -> `EN=1, GPIO9=1`
/// - `DTR=1, RTS=1` -> `EN=1, GPIO9=1`
/// - `DTR=0, RTS=1` -> `EN=0, GPIO9=1` (chip held in reset)
/// - `DTR=1, RTS=0` -> `EN=1, GPIO9=0` (EN released while GPIO9 held low -> download mode)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoResetCircuit {
    dtr: bool,
    rts: bool,
    en_high: bool,
    gpio9_high: bool,
    /// Models the EN RC capacitor rise delay when moving from (DTR=0, RTS=1) through (1, 1) to (1, 0).
    en_rc_charging: bool,
}

impl Default for AutoResetCircuit {
    fn default() -> Self {
        Self::new()
    }
}

impl AutoResetCircuit {
    /// Create a new auto-reset circuit with DTR and RTS deasserted (`EN=1`, `GPIO9=1`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            dtr: false,
            rts: false,
            en_high: true,
            gpio9_high: true,
            en_rc_charging: false,
        }
    }

    /// Update DTR and RTS assertion states (`true` = asserted).
    ///
    /// Returns `Some(AutoResetEvent)` whenever `EN` has a rising edge (chip leaves reset).
    pub fn set_lines(&mut self, dtr: bool, rts: bool) -> Option<AutoResetEvent> {
        let prev_en = self.en_high;
        self.dtr = dtr;
        self.rts = rts;
        // Q1 (EN): pulled low iff RTS asserted and DTR deasserted.
        let raw_en = !(rts && !dtr);
        // Q2 (GPIO9): pulled low iff DTR asserted and RTS deasserted.
        self.gpio9_high = !(dtr && !rts);

        // On real ESP32-C3 boards an RC network on EN delays its rising edge across
        // the intermediate (DTR=1, RTS=1) state when tools (e.g. esptool over RFC 2217)
        // assert DTR before clearing RTS.
        if !prev_en && dtr && rts {
            self.en_high = false;
            self.en_rc_charging = true;
            return None;
        }

        self.en_high = raw_en;
        let rose = (!prev_en || self.en_rc_charging) && self.en_high;
        self.en_rc_charging = false;

        if rose {
            if self.gpio9_high {
                Some(AutoResetEvent::NormalBootReset)
            } else {
                Some(AutoResetEvent::DownloadModeReset)
            }
        } else {
            None
        }
    }

    /// Current DTR assertion state.
    #[must_use]
    pub fn dtr(&self) -> bool {
        self.dtr
    }

    /// Current RTS assertion state.
    #[must_use]
    pub fn rts(&self) -> bool {
        self.rts
    }

    /// Current EN pin level (`true` = high / running, `false` = low / held in reset).
    #[must_use]
    pub fn en_high(&self) -> bool {
        self.en_high
    }

    /// Current GPIO9 boot-strap pin level (`true` = high / normal boot, `false` = low / download mode).
    #[must_use]
    pub fn gpio9_high(&self) -> bool {
        self.gpio9_high
    }
}

/// Events emitted while feeding incoming bytes into [`Rfc2217Parser`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rfc2217Event {
    /// Unescaped payload bytes destined for UART0 RX.
    Data(Vec<u8>),
    /// Protocol negotiation reply bytes to send back to the client.
    Reply(Vec<u8>),
    /// Baud rate requested by the client.
    BaudRate(u32),
    /// Modem control line update (DTR, RTS).
    ModemLines {
        /// DTR asserted.
        dtr: bool,
        /// RTS asserted.
        rts: bool,
    },
    /// Purge buffers requested.
    Purge(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Data,
    Iac,
    Negotiate(u8),
    Subneg,
    SubnegIac,
}

/// Incremental RFC 2217 / Telnet state machine.
#[derive(Debug)]
pub struct Rfc2217Parser {
    state: State,
    subneg: Vec<u8>,
    baud: u32,
    datasize: u8,
    parity: u8,
    stopsize: u8,
    dtr: bool,
    rts: bool,
}

impl Default for Rfc2217Parser {
    fn default() -> Self {
        Self::new()
    }
}

impl Rfc2217Parser {
    /// Create a new parser with default 115200 8N1 settings and DTR/RTS deasserted.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: State::Data,
            subneg: Vec::new(),
            baud: 115_200,
            datasize: 8,
            parity: 1,
            stopsize: 1,
            dtr: false,
            rts: false,
        }
    }

    /// Build initial Telnet greeting advertising BINARY, SGA, and COM-PORT-OPTION.
    #[must_use]
    pub fn initial_greeting() -> Vec<u8> {
        vec![
            IAC,
            WILL,
            OPT_BINARY,
            IAC,
            DO,
            OPT_BINARY,
            IAC,
            WILL,
            OPT_SGA,
            IAC,
            DO,
            OPT_SGA,
            IAC,
            WILL,
            OPT_COM_PORT,
            IAC,
            DO,
            OPT_COM_PORT,
        ]
    }

    /// Feed incoming TCP bytes and return decoded events.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Rfc2217Event> {
        let mut events = Vec::new();
        let mut data_buf = Vec::new();

        for &b in bytes {
            match self.state {
                State::Data => {
                    if b == IAC {
                        self.state = State::Iac;
                    } else {
                        data_buf.push(b);
                    }
                }
                State::Iac => match b {
                    IAC => {
                        data_buf.push(IAC);
                        self.state = State::Data;
                    }
                    SB => {
                        if !data_buf.is_empty() {
                            events.push(Rfc2217Event::Data(std::mem::take(&mut data_buf)));
                        }
                        self.subneg.clear();
                        self.state = State::Subneg;
                    }
                    WILL | WONT | DO | DONT => {
                        if !data_buf.is_empty() {
                            events.push(Rfc2217Event::Data(std::mem::take(&mut data_buf)));
                        }
                        self.state = State::Negotiate(b);
                    }
                    _ => {
                        self.state = State::Data;
                    }
                },
                State::Negotiate(cmd) => {
                    if let Some(reply) = handle_negotiate(cmd, b) {
                        events.push(Rfc2217Event::Reply(reply));
                    }
                    self.state = State::Data;
                }
                State::Subneg => {
                    if b == IAC {
                        self.state = State::SubnegIac;
                    } else if self.subneg.len() < 64 {
                        self.subneg.push(b);
                    }
                }
                State::SubnegIac => {
                    if b == SE {
                        let sub = std::mem::take(&mut self.subneg);
                        self.handle_subneg(&sub, &mut events);
                        self.state = State::Data;
                    } else if b == IAC {
                        if self.subneg.len() < 64 {
                            self.subneg.push(IAC);
                        }
                        self.state = State::Subneg;
                    } else {
                        self.subneg.clear();
                        self.state = State::Data;
                    }
                }
            }
        }

        if !data_buf.is_empty() {
            events.push(Rfc2217Event::Data(data_buf));
        }
        events
    }

    /// Escape outgoing UART0 TX bytes for Telnet transport (doubling `0xFF`).
    #[must_use]
    pub fn escape_tx(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        for &b in bytes {
            out.push(b);
            if b == IAC {
                out.push(IAC);
            }
        }
        out
    }

    fn handle_subneg(&mut self, sub: &[u8], events: &mut Vec<Rfc2217Event>) {
        if sub.len() < 2 || sub[0] != OPT_COM_PORT {
            return;
        }
        let cmd = sub[1];
        let payload = &sub[2..];
        match cmd {
            com_port::SET_BAUDRATE if payload.len() >= 4 => {
                let requested = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                if requested != 0 {
                    self.baud = requested;
                    events.push(Rfc2217Event::BaudRate(self.baud));
                }
                events.push(Rfc2217Event::Reply(subneg_reply(
                    cmd + com_port::SERVER_OFFSET,
                    &self.baud.to_be_bytes(),
                )));
            }
            com_port::SET_DATASIZE if !payload.is_empty() => {
                if payload[0] != 0 {
                    self.datasize = payload[0];
                }
                events.push(Rfc2217Event::Reply(subneg_reply(
                    cmd + com_port::SERVER_OFFSET,
                    &[self.datasize],
                )));
            }
            com_port::SET_PARITY if !payload.is_empty() => {
                if payload[0] != 0 {
                    self.parity = payload[0];
                }
                events.push(Rfc2217Event::Reply(subneg_reply(
                    cmd + com_port::SERVER_OFFSET,
                    &[self.parity],
                )));
            }
            com_port::SET_STOPSIZE if !payload.is_empty() => {
                if payload[0] != 0 {
                    self.stopsize = payload[0];
                }
                events.push(Rfc2217Event::Reply(subneg_reply(
                    cmd + com_port::SERVER_OFFSET,
                    &[self.stopsize],
                )));
            }
            com_port::SET_CONTROL if !payload.is_empty() => {
                let val = payload[0];
                let mut changed = false;
                match val {
                    com_port::DTR_ON => {
                        self.dtr = true;
                        changed = true;
                    }
                    com_port::DTR_OFF => {
                        self.dtr = false;
                        changed = true;
                    }
                    com_port::RTS_ON => {
                        self.rts = true;
                        changed = true;
                    }
                    com_port::RTS_OFF => {
                        self.rts = false;
                        changed = true;
                    }
                    _ => {}
                }
                if changed {
                    events.push(Rfc2217Event::ModemLines {
                        dtr: self.dtr,
                        rts: self.rts,
                    });
                }
                events.push(Rfc2217Event::Reply(subneg_reply(cmd + com_port::SERVER_OFFSET, &[val])));
            }
            com_port::PURGE_DATA if !payload.is_empty() => {
                events.push(Rfc2217Event::Purge(payload[0]));
                events.push(Rfc2217Event::Reply(subneg_reply(
                    cmd + com_port::SERVER_OFFSET,
                    &[payload[0]],
                )));
            }
            _ => {}
        }
    }
}

fn handle_negotiate(cmd: u8, opt: u8) -> Option<Vec<u8>> {
    let supported = matches!(opt, OPT_BINARY | OPT_SGA | OPT_COM_PORT);
    match cmd {
        DO => Some(vec![IAC, if supported { WILL } else { WONT }, opt]),
        WILL => Some(vec![IAC, if supported { DO } else { DONT }, opt]),
        _ => None,
    }
}

fn subneg_reply(cmd: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + payload.len());
    out.extend_from_slice(&[IAC, SB, OPT_COM_PORT, cmd]);
    for &b in payload {
        out.push(b);
        if b == IAC {
            out.push(IAC);
        }
    }
    out.extend_from_slice(&[IAC, SE]);
    out
}
