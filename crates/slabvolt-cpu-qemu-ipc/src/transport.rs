//! Process supervisor and IPC transport for out-of-process QEMU sidecars.

use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use slabvolt_core::SimTime;

use crate::error::IpcError;
use crate::protocol::{
    HandshakeInfo, HostMsg, PROTOCOL_VERSION, SidecarEvent, SidecarMsg, decode_sidecar_msg, encode_host_msg,
};
use crate::time::VirtualClock;

/// Maximum time `ProcessTransport` waits for a graceful exit after `Shutdown`
/// before sending `SIGKILL` / `TerminateProcess`.
const GRACEFUL_EXIT_TIMEOUT: Duration = Duration::from_millis(500);

/// Abstract bidirectional message transport to a sidecar process.
pub trait SidecarTransport: Send + std::fmt::Debug {
    /// Send a single protocol frame to the sidecar.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Io`] if writing fails.
    fn send(&mut self, msg: &HostMsg) -> Result<(), IpcError>;

    /// Block until the next protocol frame arrives from the sidecar.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Io`], [`IpcError::Protocol`], or [`IpcError::ProcessExited`].
    fn recv(&mut self) -> Result<SidecarMsg, IpcError>;

    /// Perform graceful shutdown and reap any OS child process.
    ///
    /// # Errors
    ///
    /// Returns an error if clean teardown fails.
    fn close(&mut self) -> Result<(), IpcError>;
}

/// Out-of-process transport communicating with a child process over stdin/stdout pipes.
///
/// Dropping `ProcessTransport` guarantees the child process is terminated and reaped
/// so no orphan `qemu-system-xtensa` process can leak.
#[derive(Debug)]
pub struct ProcessTransport {
    child: Child,
    stdin: Option<BufWriter<ChildStdin>>,
    stdout: BufReader<ChildStdout>,
    closed: bool,
}

impl ProcessTransport {
    /// Spawn `command` with piped stdin and stdout.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::SpawnFailed`] if the OS cannot start the child process.
    pub fn spawn(mut command: Command) -> Result<Self, IpcError> {
        let program = PathBuf::from(command.get_program());
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = command.spawn().map_err(|source| IpcError::SpawnFailed {
            program: program.clone(),
            source,
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| IpcError::Protocol("child process stdin pipe was not captured".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| IpcError::Protocol("child process stdout pipe was not captured".into()))?;
        Ok(Self {
            child,
            stdin: Some(BufWriter::new(stdin)),
            stdout: BufReader::new(stdout),
            closed: false,
        })
    }

    fn reap_or_kill(&mut self) {
        self.stdin = None;
        let deadline = Instant::now() + GRACEFUL_EXIT_TIMEOUT;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(5));
                }
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return;
                }
            }
        }
    }
}

impl SidecarTransport for ProcessTransport {
    fn send(&mut self, msg: &HostMsg) -> Result<(), IpcError> {
        let writer = self
            .stdin
            .as_mut()
            .ok_or_else(|| IpcError::Protocol("cannot send after transport closed".into()))?;
        let line = encode_host_msg(msg);
        writer.write_all(line.as_bytes())?;
        writer.write_all(b"\n")?;
        writer.flush()?;
        Ok(())
    }

    fn recv(&mut self) -> Result<SidecarMsg, IpcError> {
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line)?;
        if n == 0 {
            let status = self.child.try_wait().ok().flatten().and_then(|s| s.code());
            return Err(IpcError::ProcessExited { status });
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        decode_sidecar_msg(trimmed)
    }

    fn close(&mut self) -> Result<(), IpcError> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        if self.stdin.is_some() {
            let _ = self.send(&HostMsg::Shutdown);
        }
        self.reap_or_kill();
        Ok(())
    }
}

impl Drop for ProcessTransport {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// Result of advancing the sidecar's virtual clock by one step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepOutcome {
    /// Simulated time reached by the sidecar.
    pub at: SimTime,
    /// Events produced during this step, in chronological order.
    pub events: Vec<SidecarEvent>,
    /// Whether the emulated CPU halted.
    pub halted: bool,
}

/// High-level client supervising a sidecar session over a [`SidecarTransport`].
#[derive(Debug)]
pub struct SidecarClient {
    transport: Box<dyn SidecarTransport>,
    handshake: HandshakeInfo,
    clock: VirtualClock,
    stopped: bool,
}

impl SidecarClient {
    /// Perform the initial protocol handshake over `transport`.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::VersionMismatch`], [`IpcError::SidecarFault`], or transport errors.
    pub fn connect(
        mut transport: impl SidecarTransport + 'static,
        chip: &str,
        flash_image: Option<&str>,
    ) -> Result<Self, IpcError> {
        transport.send(&HostMsg::Hello {
            protocol_version: PROTOCOL_VERSION,
            chip: chip.to_owned(),
            flash_image: flash_image.map(ToOwned::to_owned),
        })?;
        match transport.recv()? {
            SidecarMsg::HelloAck {
                protocol_version,
                chip: ack_chip,
                tick_ps,
            } => {
                if protocol_version != PROTOCOL_VERSION {
                    let _ = transport.close();
                    return Err(IpcError::VersionMismatch {
                        expected: PROTOCOL_VERSION,
                        actual: protocol_version,
                    });
                }
                Ok(Self {
                    transport: Box::new(transport),
                    handshake: HandshakeInfo {
                        protocol_version,
                        chip: ack_chip,
                        tick_ps,
                    },
                    clock: VirtualClock::new(tick_ps),
                    stopped: false,
                })
            }
            SidecarMsg::Error { message } => {
                let _ = transport.close();
                Err(IpcError::SidecarFault(message))
            }
            other => {
                let _ = transport.close();
                Err(IpcError::Protocol(format!("expected hello_ack, got {other:?}")))
            }
        }
    }

    /// Negotiated handshake metadata.
    #[must_use]
    pub fn handshake(&self) -> &HandshakeInfo {
        &self.handshake
    }

    /// Current simulated time of the sidecar.
    #[must_use]
    pub fn local_time(&self) -> SimTime {
        self.clock.now()
    }

    /// Advance the sidecar up to `limit` and return any timestamped events.
    ///
    /// # Errors
    ///
    /// Returns an error if the sidecar faults, exits, or reports a backwards clock jump.
    pub fn step_until(&mut self, limit: SimTime) -> Result<StepOutcome, IpcError> {
        if limit < self.clock.now() {
            return Ok(StepOutcome {
                at: self.clock.now(),
                events: Vec::new(),
                halted: false,
            });
        }
        self.transport.send(&HostMsg::Step { until_ps: limit.0 })?;
        match self.transport.recv()? {
            SidecarMsg::StepResult { at_ps, events, halted } => {
                let at = SimTime(at_ps);
                self.clock.advance_to(at)?;
                Ok(StepOutcome { at, events, halted })
            }
            SidecarMsg::Error { message } => Err(IpcError::SidecarFault(message)),
            other => Err(IpcError::Protocol(format!("expected step_result, got {other:?}"))),
        }
    }

    /// Deliver an external GPIO input level change to the sidecar.
    ///
    /// # Errors
    ///
    /// Returns an error if the sidecar rejects the message or disconnects.
    pub fn set_pin_input(&mut self, pin: u8, level: bool, at: SimTime) -> Result<(), IpcError> {
        self.transport.send(&HostMsg::SetPinInput {
            pin,
            level,
            at_ps: at.0,
        })?;
        self.expect_ack()
    }

    /// Inject received UART bytes into the sidecar.
    ///
    /// # Errors
    ///
    /// Returns an error if the sidecar rejects the message or disconnects.
    pub fn send_uart_rx(&mut self, uart: u8, bytes: &[u8], at: SimTime) -> Result<(), IpcError> {
        self.transport.send(&HostMsg::UartRx {
            uart,
            bytes: bytes.to_vec(),
            at_ps: at.0,
        })?;
        self.expect_ack()
    }

    /// Reset the emulated chip back to time zero.
    ///
    /// # Errors
    ///
    /// Returns an error if the sidecar rejects the reset or disconnects.
    pub fn reset(&mut self) -> Result<(), IpcError> {
        self.transport.send(&HostMsg::Reset)?;
        self.expect_ack()?;
        self.clock.reset();
        Ok(())
    }

    /// Gracefully shut down the sidecar process.
    ///
    /// # Errors
    ///
    /// Returns an error if shutdown fails.
    pub fn stop(mut self) -> Result<(), IpcError> {
        self.stopped = true;
        self.transport.close()
    }

    fn expect_ack(&mut self) -> Result<(), IpcError> {
        match self.transport.recv()? {
            SidecarMsg::Ack => Ok(()),
            SidecarMsg::Error { message } => Err(IpcError::SidecarFault(message)),
            other => Err(IpcError::Protocol(format!("expected ack, got {other:?}"))),
        }
    }
}

impl Drop for SidecarClient {
    fn drop(&mut self) {
        if !self.stopped {
            self.stopped = true;
            let _ = self.transport.close();
        }
    }
}
