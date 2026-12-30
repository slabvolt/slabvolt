//! Out-of-process deterministic loopback sidecar binary used by integration tests.

use std::process::ExitCode;

fn main() -> ExitCode {
    match slabvolt_cpu_qemu_ipc::loopback::run_stdio_from_args(std::env::args()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("slabvolt-qemu-loopback: {err}");
            ExitCode::FAILURE
        }
    }
}
