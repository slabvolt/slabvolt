//! Live test against an external user-supplied `qemu-system-xtensa` binary.
//!
//! Run manually when Espressif's QEMU fork is installed:
//! `SLABVOLT_QEMU_XTENSA=/path/to/qemu-system-xtensa cargo test -p slabvolt-soc-esp32 --test live_qemu -- --ignored`

use std::process::Command;

use slabvolt_cpu_qemu_ipc::{QemuLaunchConfig, find_qemu_binary};

#[test]
#[ignore = "requires external Espressif qemu-system-xtensa binary"]
fn external_qemu_system_xtensa_reports_esp32_machine() {
    let bin = find_qemu_binary(None).expect("locate qemu-system-xtensa");
    let out = Command::new(&bin)
        .args(["-M", "help"])
        .output()
        .expect("run qemu-system-xtensa -M help");
    assert!(out.status.success(), "qemu -M help failed");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("esp32"),
        "expected Espressif QEMU with `esp32` machine, got:\n{stdout}"
    );
    let cfg = QemuLaunchConfig::new(&bin);
    assert!(cfg.args().windows(2).any(|w| w == ["-M", "esp32"]));
}
