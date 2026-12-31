//! Virtual serial port servers: RFC 2217 TCP, raw TCP, and Unix PTY bridge (I2).

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::ControlError;
use crate::auth::validate_loopback;
use crate::rfc2217::{Rfc2217Event, Rfc2217Parser};
use crate::session::SimHost;

const POLL_DELAY: Duration = Duration::from_millis(5);

/// RFC 2217 (Telnet COM-PORT-OPTION) loopback TCP server wired to UART0 and DTR/RTS auto-reset.
#[derive(Debug)]
pub struct Rfc2217Server {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Rfc2217Server {
    /// Bind an RFC 2217 server on loopback `addr` (pass port `0` for an ephemeral port).
    ///
    /// # Errors
    /// Returns [`ControlError::NonLoopbackBind`] if `addr` is not loopback, or [`ControlError::Io`].
    pub fn start(addr: SocketAddr, host: SimHost) -> Result<Self, ControlError> {
        validate_loopback(addr)?;
        let listener = TcpListener::bind(addr)?;
        let local = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _peer)) => {
                        serve_rfc2217_client(stream, &host, &stop_bg);
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(POLL_DELAY);
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            addr: local,
            stop,
            thread: Some(thread),
        })
    }

    /// Bound loopback socket address.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// RFC 2217 URL suitable for `esptool`, `idf.py`, VS Code, and Arduino IDE.
    #[must_use]
    pub fn url(&self) -> String {
        format!("rfc2217://{}", self.addr)
    }

    /// Stop the server and join its background thread.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Rfc2217Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn serve_rfc2217_client(mut stream: TcpStream, host: &SimHost, stop: &AtomicBool) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_nonblocking(true);
    let _ = write_all_nonblocking(&mut stream, &Rfc2217Parser::initial_greeting(), stop);

    let mut parser = Rfc2217Parser::new();
    let mut tx_cursor = 0usize;
    let mut buf = [0u8; 1024];

    while !stop.load(Ordering::Relaxed) {
        let mut did_work = false;

        // 1. Forward any new UART0 TX bytes to client (IAC-escaped).
        let (tx_bytes, next_cursor) = host.read_uart_tx(tx_cursor);
        if !tx_bytes.is_empty() {
            let escaped = Rfc2217Parser::escape_tx(&tx_bytes);
            if write_all_nonblocking(&mut stream, &escaped, stop).is_err() {
                break;
            }
            tx_cursor = next_cursor;
            did_work = true;
        }

        // 2. Read incoming RFC 2217 / RX bytes from client.
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                did_work = true;
                for event in parser.feed(&buf[..n]) {
                    match event {
                        Rfc2217Event::Data(data) => {
                            let _ = host.push_uart_rx(&data);
                        }
                        Rfc2217Event::Reply(reply) => {
                            if write_all_nonblocking(&mut stream, &reply, stop).is_err() {
                                return;
                            }
                        }
                        Rfc2217Event::ModemLines { dtr, rts } => {
                            host.apply_modem_lines(dtr, rts);
                        }
                        Rfc2217Event::BaudRate(_) | Rfc2217Event::Purge(_) => {}
                    }
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(_) => break,
        }

        if !did_work {
            thread::sleep(POLL_DELAY);
        }
    }
}

/// Raw TCP loopback serial monitor wired directly to UART0 TX/RX (no Telnet escaping).
#[derive(Debug)]
pub struct RawTcpSerialServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl RawTcpSerialServer {
    /// Bind a raw TCP serial server on loopback `addr`.
    ///
    /// # Errors
    /// Returns [`ControlError::NonLoopbackBind`] if `addr` is not loopback, or [`ControlError::Io`].
    pub fn start(addr: SocketAddr, host: SimHost) -> Result<Self, ControlError> {
        validate_loopback(addr)?;
        let listener = TcpListener::bind(addr)?;
        let local = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => serve_raw_client(stream, &host, &stop_bg),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => thread::sleep(POLL_DELAY),
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            addr: local,
            stop,
            thread: Some(thread),
        })
    }

    /// Bound loopback socket address.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stop the server and join its background thread.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RawTcpSerialServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn serve_raw_client(mut stream: TcpStream, host: &SimHost, stop: &AtomicBool) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_nonblocking(true);
    let mut tx_cursor = 0usize;
    let mut buf = [0u8; 1024];
    while !stop.load(Ordering::Relaxed) {
        let mut did_work = false;
        let (tx_bytes, next_cursor) = host.read_uart_tx(tx_cursor);
        if !tx_bytes.is_empty() {
            if write_all_nonblocking(&mut stream, &tx_bytes, stop).is_err() {
                break;
            }
            tx_cursor = next_cursor;
            did_work = true;
        }
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                did_work = true;
                let _ = host.push_uart_rx(&buf[..n]);
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(_) => break,
        }
        if !did_work {
            thread::sleep(POLL_DELAY);
        }
    }
}

fn write_all_nonblocking<W: Write>(w: &mut W, mut data: &[u8], stop: &AtomicBool) -> std::io::Result<()> {
    while !data.is_empty() && !stop.load(Ordering::Relaxed) {
        match w.write(data) {
            Ok(0) => return Err(std::io::Error::new(ErrorKind::WriteZero, "write zero")),
            Ok(n) => data = &data[n..],
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::Interrupted => {
                thread::sleep(Duration::from_millis(1));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Unix pseudoterminal (PTY) bridge exposing UART0 as a real OS tty device (e.g. `/dev/pts/N`).
#[cfg(unix)]
#[derive(Debug)]
pub struct PtyBridge {
    slave_path: std::path::PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

#[cfg(unix)]
impl PtyBridge {
    /// Open a Unix PTY pair in raw mode and bridge bytes to `host`'s UART0.
    ///
    /// # Errors
    /// Returns [`ControlError::Io`] if opening or configuring the PTY fails.
    pub fn start(host: SimHost) -> Result<Self, ControlError> {
        use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
        use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
        use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};

        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)
            .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
        grantpt(&master).map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
        unlockpt(&master).map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
        let name = ptsname(&master, Vec::new()).map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
        let slave_path = std::path::PathBuf::from(name.to_string_lossy().into_owned());

        if let Ok(mut termios) = tcgetattr(&master) {
            termios.make_raw();
            let _ = tcsetattr(&master, OptionalActions::Now, &termios);
        }
        if let Ok(flags) = fcntl_getfl(&master) {
            let _ = fcntl_setfl(&master, flags | OFlags::NONBLOCK);
        }

        let mut file = std::fs::File::from(master);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            let mut tx_cursor = 0usize;
            let mut buf = [0u8; 512];
            while !stop_bg.load(Ordering::Relaxed) {
                let mut did_work = false;
                let (tx_bytes, next_cursor) = host.read_uart_tx(tx_cursor);
                if !tx_bytes.is_empty() && file.write_all(&tx_bytes).is_ok() {
                    tx_cursor = next_cursor;
                    did_work = true;
                }
                match file.read(&mut buf) {
                    Ok(n) if n > 0 => {
                        did_work = true;
                        let _ = host.push_uart_rx(&buf[..n]);
                    }
                    _ => {}
                }
                if !did_work {
                    thread::sleep(POLL_DELAY);
                }
            }
        });
        Ok(Self {
            slave_path,
            stop,
            thread: Some(thread),
        })
    }

    /// Path to the PTY slave device (for example `/dev/pts/4`).
    #[must_use]
    pub fn slave_path(&self) -> &std::path::Path {
        &self.slave_path
    }

    /// Stop the PTY bridge thread.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(unix)]
impl Drop for PtyBridge {
    fn drop(&mut self) {
        self.stop();
    }
}
