//! `slabvolt gdb <FILE.circuit.toml|FILE.elf> [--port 3333] [--mcu REFDES] [--parts DIR]...`
//!
//! Starts a TCP GDB Remote Serial Protocol stub on `127.0.0.1:<port>` for
//! `target extended-remote`.

use slabvolt_circuit::build::build;
use slabvolt_circuit::fs::{FsResolver, RomSource, load_parts_dirs, read_circuit};
use slabvolt_firmware::ElfImage;
use slabvolt_gdb::{DEFAULT_PORT, GdbServer, ServerConfig, SessionBackend, SocBackend};
use slabvolt_soc_esp32c3::{Esp32c3, Esp32c3Engine};
use std::path::{Path, PathBuf};

use crate::run_circuit;

const C3_ROM: RomSource = RomSource {
    release: slabvolt_soc_esp32c3::rom::ROM_ELFS_RELEASE,
    rom_file: slabvolt_soc_esp32c3::rom::C3_ROM_FILE,
    rom_sha256: slabvolt_soc_esp32c3::rom::C3_ROM_SHA256,
    bootloader_file: slabvolt_soc_esp32c3::bootloader::C3_BOOTLOADER_FILE,
    bootloader_sha256: slabvolt_soc_esp32c3::bootloader::C3_BOOTLOADER_SHA256,
};

/// Parsed options for `slabvolt gdb`.
#[derive(Debug, PartialEq, Eq)]
pub struct Args {
    /// Path to a `.circuit.toml` or `.elf` file.
    pub target: PathBuf,
    /// TCP port to listen on (`127.0.0.1:<port>`).
    pub port: u16,
    /// Optional MCU reference designator (for multi-MCU circuits).
    pub mcu: Option<String>,
    /// `--parts` directories for circuit files.
    pub parts: Vec<PathBuf>,
}

/// Parse arguments after `slabvolt gdb`.
pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut target: Option<PathBuf> = None;
    let mut port = DEFAULT_PORT;
    let mut mcu: Option<String> = None;
    let mut parts: Vec<PathBuf> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--port" | "-p" => {
                let raw = it.next().ok_or("--port needs a port number")?;
                port = raw
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --port '{raw}' (expected 0..=65535)"))?;
            }
            "--mcu" => {
                let raw = it.next().ok_or("--mcu needs a component refdes (e.g. U1)")?;
                mcu = Some(raw.clone());
            }
            "--parts" => {
                let raw = it.next().ok_or("--parts needs a directory")?;
                parts.push(PathBuf::from(raw));
            }
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s if target.is_none() => target = Some(PathBuf::from(s)),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }
    let target = target.ok_or("gdb needs a <FILE.circuit.toml> or <FILE.elf>")?;
    Ok(Args {
        target,
        port,
        mcu,
        parts,
    })
}

/// Run the GDB server for a circuit or standalone ELF.
pub fn run(args: &Args) -> Result<(), String> {
    let bind_addr = format!("127.0.0.1:{}", args.port);
    let server = GdbServer::bind(&bind_addr).map_err(|e| format!("bind {bind_addr}: {e}"))?;
    let local = server.local_addr().map_err(|e| e.to_string())?;
    eprintln!("slabvolt-gdb listening on {local}");
    eprintln!("connect with: target extended-remote {local}");

    if run_circuit::is_circuit_file(&args.target) {
        let (src, file) = read_circuit(&args.target).map_err(|e| e.to_string())?;
        let parts = load_parts_dirs(&args.parts).map_err(|e| format!("parts library: {e} (use --parts DIR)"))?;
        let reg = run_circuit::registry(&args.parts, &file)?;
        let res = FsResolver::for_file(&args.target).with_rom("espressif.esp32-c3", C3_ROM);
        let built = build(&src, &file, &parts, &reg, &res).map_err(|e| e.with_path(&args.target).to_string())?;

        let refdes = match &args.mcu {
            Some(r) => r.clone(),
            None => built
                .session
                .components()
                .iter()
                .map(|pc| pc.component.info().refdes.clone())
                .find(|r| built.session.engine_ref::<Esp32c3Engine>(r).is_some())
                .ok_or_else(|| format!("{}: no ESP32-C3 component found", args.target.display()))?,
        };
        let mut backend = SessionBackend::new(built.session, &refdes).map_err(|e| e.to_string())?;
        server
            .serve(&mut backend, ServerConfig::default())
            .map_err(|e| e.to_string())
    } else {
        run_elf(&args.target, &server)
    }
}

fn run_elf(path: &Path, server: &GdbServer) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let img = ElfImage::parse(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut soc = Esp32c3::new();
    soc.load_elf(&img).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut backend = SocBackend::new(soc);
    server
        .serve(&mut backend, ServerConfig::default())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_defaults_and_flags() {
        let args = parse_args(&["demo.circuit.toml".into()]).unwrap();
        assert_eq!(args.target, PathBuf::from("demo.circuit.toml"));
        assert_eq!(args.port, DEFAULT_PORT);
        assert_eq!(args.mcu, None);

        let args = parse_args(&[
            "fw.elf".into(),
            "--port".into(),
            "4444".into(),
            "--mcu".into(),
            "U2".into(),
            "--parts".into(),
            "parts".into(),
        ])
        .unwrap();
        assert_eq!(args.port, 4444);
        assert_eq!(args.mcu.as_deref(), Some("U2"));
        assert_eq!(args.parts, vec![PathBuf::from("parts")]);
    }

    #[test]
    fn rejects_invalid_port_and_missing_target() {
        assert!(parse_args(&[]).is_err());
        assert!(parse_args(&["fw.elf".into(), "--port".into(), "99999".into()]).is_err());
    }
}
