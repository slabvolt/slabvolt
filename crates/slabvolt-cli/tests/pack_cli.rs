//! End-to-end CLI tests for `slabvolt pack` and `slabvolt unpack`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("sv-cli-pack-{label}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const CIRCUIT: &str = r#"format = 1

[circuit]
name = "CLI Pack Demo"

[[component]]
ref = "V1"
part = "bench.psu"
params = { volts = 3.3, limit_ma = 500 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { ohms = 1000 }

[[net]]
name = "GND"
kind = "ground"
pins = ["V1.GND", "R1.B"]

[[net]]
name = "V3V3"
pins = ["V1.VOUT", "R1.A"]
"#;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_slabvolt")
}

#[test]
fn cli_pack_inspect_and_unpack_round_trip() {
    let tmp = TempDir::new("roundtrip");
    let proj = tmp.path().join("demo");
    fs::create_dir_all(&proj).unwrap();
    fs::write(proj.join("demo.circuit.toml"), CIRCUIT).unwrap();
    fs::write(proj.join("README.md"), "# Demo\n").unwrap();
    fs::write(proj.join(".env"), "SECRET=nope\n").unwrap();

    let archive = tmp.path().join("demo.slabvolt");
    let pack_out = Command::new(bin())
        .args([
            "pack",
            proj.to_str().unwrap(),
            "--out",
            archive.to_str().unwrap(),
            "--share-url",
            "https://example.com/packs/demo.slabvolt",
        ])
        .output()
        .expect("run slabvolt pack");
    assert!(
        pack_out.status.success(),
        "pack failed: stderr={}",
        String::from_utf8_lossy(&pack_out.stderr)
    );
    assert!(archive.is_file());
    let pack_stdout = String::from_utf8_lossy(&pack_out.stdout);
    assert!(
        pack_stdout.contains("https://slabvolt.com/?pack=https%3A%2F%2Fexample.com%2Fpacks%2Fdemo.slabvolt"),
        "expected web share link in stdout: {pack_stdout}"
    );

    // --list inspects without unpacking
    let list_out = Command::new(bin())
        .args(["unpack", "--list", archive.to_str().unwrap()])
        .output()
        .expect("run slabvolt unpack --list");
    assert!(list_out.status.success());
    let list_stdout = String::from_utf8_lossy(&list_out.stdout);
    assert!(list_stdout.contains("demo.circuit.toml"), "list stdout: {list_stdout}");
    assert!(list_stdout.contains("project.toml"), "list stdout: {list_stdout}");
    assert!(
        !list_stdout.contains(".env"),
        "secrets must not be listed: {list_stdout}"
    );

    // Unpack via file:// share link
    let dest = tmp.path().join("unpacked");
    // Build a proper file:/// URL on every platform (Windows: file:///C:/...).
    let file_url = slabvolt_circuit::share::ShareLink::format_file_url(archive.to_str().unwrap())
        .expect("absolute archive path formats as a file:// URL");
    assert!(file_url.starts_with("file:///"), "file url: {file_url}");
    let unpack_out = Command::new(bin())
        .args(["unpack", &file_url, dest.to_str().unwrap()])
        .output()
        .expect("run slabvolt unpack");
    assert!(
        unpack_out.status.success(),
        "unpack failed: stderr={}",
        String::from_utf8_lossy(&unpack_out.stderr)
    );
    assert_eq!(fs::read_to_string(dest.join("demo.circuit.toml")).unwrap(), CIRCUIT);
    assert!(!dest.join(".env").exists());

    // Unpacking again into non-empty dir fails without --force and succeeds with --force
    let dup_out = Command::new(bin())
        .args(["unpack", archive.to_str().unwrap(), dest.to_str().unwrap()])
        .output()
        .expect("run duplicate unpack");
    assert!(!dup_out.status.success());

    let force_out = Command::new(bin())
        .args(["unpack", "--force", archive.to_str().unwrap(), dest.to_str().unwrap()])
        .output()
        .expect("run forced unpack");
    assert!(force_out.status.success());
}

#[test]
fn cli_unpack_rejects_unprompted_https_download() {
    let tmp = TempDir::new("https");
    let dest = tmp.path().join("out");
    let out = Command::new(bin())
        .args(["unpack", "https://example.com/demo.slabvolt", dest.to_str().unwrap()])
        .output()
        .expect("run slabvolt unpack https");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("network") || stderr.contains("download"),
        "expected network consent message in stderr: {stderr}"
    );
}
