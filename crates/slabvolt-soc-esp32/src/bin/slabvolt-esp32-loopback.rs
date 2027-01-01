//! Out-of-process deterministic loopback sidecar binary for `slabvolt-soc-esp32` integration tests.

#[cfg(target_arch = "wasm32")]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::SUCCESS
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::process::ExitCode;

    pub fn main() -> ExitCode {
        match slabvolt_cpu_qemu_ipc::loopback::run_stdio_from_args(std::env::args()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("slabvolt-esp32-loopback: {err}");
                ExitCode::FAILURE
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> std::process::ExitCode {
    native::main()
}
