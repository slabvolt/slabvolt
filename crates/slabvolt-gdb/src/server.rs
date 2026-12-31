//! TCP server and blocking `gdbstub` event loop.

use std::marker::PhantomData;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use gdbstub::common::Signal;
use gdbstub::conn::ConnectionExt;
use gdbstub::stub::run_blocking::{BlockingEventLoop, Event, WaitForStopReasonError};
use gdbstub::stub::{DisconnectReason as GdbDisconnectReason, GdbStub, SingleThreadStopReason};
use slabvolt_core::SimTime;

use crate::backend::{DebugBackend, RunStop};
use crate::target::{ExecMode, SlabvoltGdbTarget};
use crate::{DEFAULT_QUANTUM, GdbError};

/// Configuration for a GDB server session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ServerConfig {
    /// Virtual-time slice run between GDB Ctrl-C interrupt polls.
    pub quantum: SimTime,
    /// Initial simulation speed factor (`0.0` = unbounded / max speed).
    pub initial_speed: f64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            quantum: DEFAULT_QUANTUM,
            initial_speed: 0.0,
        }
    }
}

/// Why a GDB client session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisconnectReason {
    /// The GDB client detached (`D`) or closed the TCP connection.
    ClientDisconnected,
    /// The GDB client killed the target (`k`).
    TargetKilled,
    /// The target exited with code.
    TargetExited(u8),
    /// The target terminated with signal.
    TargetTerminated(u8),
}

/// TCP listener speaking the GDB Remote Serial Protocol on `127.0.0.1:<port>`.
#[derive(Debug)]
pub struct GdbServer {
    listener: TcpListener,
}

impl GdbServer {
    /// Bind a TCP listener at `addr` (for example `"127.0.0.1:3333"` or
    /// `"127.0.0.1:0"` for an OS-chosen port).
    ///
    /// # Errors
    /// Returns [`GdbError::Io`] if binding fails.
    pub fn bind(addr: &str) -> Result<Self, GdbError> {
        let listener = TcpListener::bind(addr)?;
        Ok(Self { listener })
    }

    /// The local socket address this server is listening on.
    ///
    /// # Errors
    /// Returns [`GdbError::Io`] if querying the OS socket fails.
    pub fn local_addr(&self) -> Result<SocketAddr, GdbError> {
        Ok(self.listener.local_addr()?)
    }

    /// Accept a single GDB client and serve it until it disconnects or kills
    /// the target, using [`ServerConfig::default`].
    ///
    /// # Errors
    /// Returns [`GdbError`] on socket, protocol, or simulation errors.
    pub fn serve_one<B: DebugBackend>(&self, backend: &mut B) -> Result<DisconnectReason, GdbError> {
        self.serve_one_with_config(backend, ServerConfig::default())
    }

    /// Accept a single GDB client and serve it with `cfg`.
    ///
    /// # Errors
    /// Returns [`GdbError`] on socket, protocol, or simulation errors.
    pub fn serve_one_with_config<B: DebugBackend>(
        &self,
        backend: &mut B,
        cfg: ServerConfig,
    ) -> Result<DisconnectReason, GdbError> {
        let (stream, _peer) = self.listener.accept()?;
        if cfg.initial_speed.is_finite() && cfg.initial_speed >= 0.0 {
            backend.set_speed(cfg.initial_speed);
        }
        serve_stream(stream, backend, cfg.quantum)
    }

    /// Accept GDB clients sequentially until a client sends `kill` or a fatal
    /// error occurs.
    ///
    /// # Errors
    /// Returns [`GdbError`] on socket, protocol, or simulation errors.
    pub fn serve<B: DebugBackend>(&self, backend: &mut B, cfg: ServerConfig) -> Result<(), GdbError> {
        loop {
            match self.serve_one_with_config(backend, cfg)? {
                DisconnectReason::ClientDisconnected => {}
                DisconnectReason::TargetKilled
                | DisconnectReason::TargetExited(_)
                | DisconnectReason::TargetTerminated(_) => return Ok(()),
            }
        }
    }
}

fn serve_stream<B: DebugBackend>(
    stream: TcpStream,
    backend: &mut B,
    quantum: SimTime,
) -> Result<DisconnectReason, GdbError> {
    let mut target = SlabvoltGdbTarget::new(backend, quantum);
    let gdb = GdbStub::new(stream);
    match gdb.run_blocking::<SlabvoltEventLoop<'_, B>>(&mut target) {
        Ok(GdbDisconnectReason::Disconnect) => Ok(DisconnectReason::ClientDisconnected),
        Ok(GdbDisconnectReason::Kill) => Ok(DisconnectReason::TargetKilled),
        Ok(GdbDisconnectReason::TargetExited(code)) => Ok(DisconnectReason::TargetExited(code)),
        Ok(GdbDisconnectReason::TargetTerminated(sig)) => Ok(DisconnectReason::TargetTerminated(sig.0)),
        Err(e) if e.is_connection_error() => Ok(DisconnectReason::ClientDisconnected),
        Err(e) => Err(GdbError::Protocol(e.to_string())),
    }
}

struct SlabvoltEventLoop<'a, B: DebugBackend>(PhantomData<&'a mut B>);

impl<'a, B: DebugBackend> BlockingEventLoop for SlabvoltEventLoop<'a, B> {
    type Target = SlabvoltGdbTarget<'a, B>;
    type Connection = TcpStream;
    type StopReason = SingleThreadStopReason<u32>;

    fn wait_for_stop_reason(
        target: &mut Self::Target,
        conn: &mut Self::Connection,
    ) -> Result<Event<Self::StopReason>, WaitForStopReasonError<GdbError, std::io::Error>> {
        match target.exec_mode() {
            ExecMode::SingleStep => {
                target
                    .backend_mut()
                    .step_instruction()
                    .map_err(WaitForStopReasonError::Target)?;
                Ok(Event::TargetStopped(SingleThreadStopReason::DoneStep))
            }
            ExecMode::Continue => {
                let quantum = target.quantum();
                loop {
                    let t0 = target.backend().virtual_time();
                    let wall0 = Instant::now();
                    let stop = target
                        .backend_mut()
                        .run_quantum(quantum)
                        .map_err(WaitForStopReasonError::Target)?;
                    match stop {
                        RunStop::Breakpoint(_) => {
                            return Ok(Event::TargetStopped(SingleThreadStopReason::SwBreak(())));
                        }
                        RunStop::Ebreak(_) => {
                            return Ok(Event::TargetStopped(SingleThreadStopReason::SwBreak(())));
                        }
                        RunStop::Halted => {
                            return Ok(Event::TargetStopped(SingleThreadStopReason::Signal(Signal::SIGTRAP)));
                        }
                        RunStop::QuantumElapsed => {}
                    }

                    if conn.peek().map_err(WaitForStopReasonError::Connection)?.is_some() {
                        let byte = conn.read().map_err(WaitForStopReasonError::Connection)?;
                        return Ok(Event::IncomingData(byte));
                    }

                    let speed = target.backend().speed();
                    if speed > 0.0 {
                        let dt_ps = target.backend().virtual_time().0.saturating_sub(t0.0);
                        let want_secs = (dt_ps as f64 * 1e-12) / speed;
                        let want = Duration::from_secs_f64(want_secs.min(1.0));
                        while wall0.elapsed() < want {
                            let rem = want.saturating_sub(wall0.elapsed());
                            thread::sleep(rem.min(Duration::from_millis(5)));
                            if conn.peek().map_err(WaitForStopReasonError::Connection)?.is_some() {
                                let byte = conn.read().map_err(WaitForStopReasonError::Connection)?;
                                return Ok(Event::IncomingData(byte));
                            }
                        }
                    }
                }
            }
        }
    }

    fn on_interrupt(target: &mut Self::Target) -> Result<Option<Self::StopReason>, GdbError> {
        target.backend_mut().soc_mut().hart.halt();
        Ok(Some(SingleThreadStopReason::Signal(Signal::SIGINT)))
    }
}
