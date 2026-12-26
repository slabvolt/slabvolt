//! Integration tests for project pack creation, safe unpacking, and security checks.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use slabvolt_circuit::pack::{
    PackLimits, PackOptions, UnpackMode, UnpackOptions, inspect_pack, pack_project, unpack_project,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("sv-pack-{label}-{}-{id}", std::process::id()));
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

const MINIMAL_CIRCUIT: &str = r#"format = 1

[circuit]
name = "Pack Test"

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

fn write_file(path: &Path, data: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(path, data).expect("write file");
}

/// Build a minimal uncompressed (STORED) PKZIP archive with arbitrary entry names,
/// Unix external attributes, and optional CRC override for adversarial security tests.
fn craft_zip(entries: &[(&str, &[u8], u32, Option<u32>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data, ext_attr, crc_override) in entries {
        let offset = out.len() as u32;
        let crc = crc_override.unwrap_or_else(|| ieee_crc32(data));
        let name_bytes = name.as_bytes();
        let size = data.len() as u32;
        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method: STORED
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&0u16.to_le_bytes()); // date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&((3u16 << 8) | 20u16).to_le_bytes()); // version made by: Unix
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // method: STORED
        central.extend_from_slice(&0u16.to_le_bytes()); // time
        central.extend_from_slice(&0u16.to_le_bytes()); // date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attr
        central.extend_from_slice(&ext_attr.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    // End of central directory
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn ieee_crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[test]
fn folder_pack_and_unpack_round_trip_is_deterministic_and_excludes_secrets() {
    let tmp = TempDir::new("roundtrip");
    let proj = tmp.path().join("my-board");
    write_file(&proj.join("board.circuit.toml"), MINIMAL_CIRCUIT.as_bytes());
    write_file(&proj.join("README.md"), b"# My Board\n");
    write_file(&proj.join("bom.toml"), b"# User prices\n");
    write_file(&proj.join("parts/custom.r/part.toml"), b"format = 1\n");
    // Secrets and VCS junk that must never be packed:
    write_file(&proj.join(".env"), b"API_KEY=supersecret\n");
    write_file(&proj.join("supplier_credentials.toml"), b"token = \"x\"\n");
    write_file(&proj.join("cert.pem"), b"-----BEGIN PRIVATE KEY-----\n");
    write_file(&proj.join(".git/config"), b"[core]\n");

    let archive1 = tmp.path().join("board1.slabvolt");
    let archive2 = tmp.path().join("board2.slabvolt");
    let opts = PackOptions::default();

    let sum1 = pack_project(&proj, &archive1, &opts).expect("pack 1 should succeed");
    let sum2 = pack_project(&proj, &archive2, &opts).expect("pack 2 should succeed");
    assert_eq!(
        fs::read(&archive1).unwrap(),
        fs::read(&archive2).unwrap(),
        "packing the same folder twice must produce identical bytes"
    );
    assert_eq!(sum1.manifest.circuit, "board.circuit.toml");
    assert_eq!(sum1.manifest.readme.as_deref(), Some("README.md"));
    assert_eq!(sum1.manifest.bom.as_deref(), Some("bom.toml"));
    assert_eq!(sum1.manifest.parts_dir.as_deref(), Some("parts"));
    assert!(sum1.excluded_secrets.iter().any(|p| p == ".env"));
    assert!(sum1.excluded_secrets.iter().any(|p| p == "supplier_credentials.toml"));
    assert!(sum1.excluded_secrets.iter().any(|p| p == "cert.pem"));
    assert_eq!(sum1.entry_count, sum2.entry_count);

    // Inspect without extracting
    let insp = inspect_pack(&archive1, &PackLimits::default()).expect("inspect should succeed");
    assert_eq!(insp.manifest.name, "Pack Test");
    assert!(insp.entries.iter().any(|e| e.path == "project.toml"));
    assert!(insp.entries.iter().any(|e| e.path == "board.circuit.toml"));
    assert!(!insp.entries.iter().any(|e| e.path.contains(".env")));

    // Unpack into fresh dir
    let dest = tmp.path().join("unpacked");
    let unpacked = unpack_project(&archive1, &dest, &UnpackOptions::default()).expect("unpack should succeed");
    assert_eq!(unpacked.circuit_path, dest.join("board.circuit.toml"));
    assert_eq!(fs::read_to_string(&unpacked.circuit_path).unwrap(), MINIMAL_CIRCUIT);
    assert!(dest.join("project.toml").is_file());
    assert!(dest.join("README.md").is_file());
    assert!(dest.join("parts/custom.r/part.toml").is_file());
    assert!(!dest.join(".env").exists());
    assert!(!dest.join("supplier_credentials.toml").exists());
    assert!(!dest.join("cert.pem").exists());
    assert!(!dest.join(".git/config").exists());

    // Unpacking again into non-empty dir fails in CleanOnly mode, succeeds in Overwrite mode
    assert!(unpack_project(&archive1, &dest, &UnpackOptions::default()).is_err());
    let overwrite = UnpackOptions {
        mode: UnpackMode::Overwrite,
        ..UnpackOptions::default()
    };
    assert!(unpack_project(&archive1, &dest, &overwrite).is_ok());
}

#[test]
fn single_circuit_file_can_be_packed_and_unpacked() {
    let tmp = TempDir::new("single-file");
    let circuit_path = tmp.path().join("simple.circuit.toml");
    write_file(&circuit_path, MINIMAL_CIRCUIT.as_bytes());

    let archive = tmp.path().join("simple.slabvolt");
    let sum = pack_project(&circuit_path, &archive, &PackOptions::default())
        .expect("packing single circuit file should succeed");
    assert_eq!(sum.manifest.circuit, "simple.circuit.toml");

    let dest = tmp.path().join("out");
    let unpacked = unpack_project(&archive, &dest, &UnpackOptions::default()).expect("unpack should succeed");
    assert_eq!(fs::read_to_string(&unpacked.circuit_path).unwrap(), MINIMAL_CIRCUIT);
}

#[test]
fn folder_pack_can_be_unpacked_directly() {
    let tmp = TempDir::new("folder-pack");
    let src = tmp.path().join("pack-dir");
    write_file(
        &src.join("project.toml"),
        b"format = 1\nname = \"Folder Pack\"\ncircuit = \"main.circuit.toml\"\n",
    );
    write_file(&src.join("main.circuit.toml"), MINIMAL_CIRCUIT.as_bytes());

    let dest = tmp.path().join("copy");
    let unpacked =
        unpack_project(&src, &dest, &UnpackOptions::default()).expect("unpacking folder pack should succeed");
    assert_eq!(unpacked.manifest.name, "Folder Pack");
    assert!(dest.join("main.circuit.toml").is_file());
}

#[test]
fn unpack_rejects_path_traversal_absolute_symlinks_bad_crc_secrets_and_oversized_entries() {
    let tmp = TempDir::new("security");
    let valid_manifest = b"format = 1\nname = \"Evil\"\ncircuit = \"main.circuit.toml\"\n";
    let file_mode: u32 = 0o100644 << 16;
    let symlink_mode: u32 = 0o120777 << 16;

    let cases: [(&str, Vec<u8>); 6] = [
        (
            "traversal",
            craft_zip(&[
                ("project.toml", valid_manifest, file_mode, None),
                ("main.circuit.toml", MINIMAL_CIRCUIT.as_bytes(), file_mode, None),
                ("../escape.txt", b"pwn", file_mode, None),
            ]),
        ),
        (
            "absolute",
            craft_zip(&[
                ("project.toml", valid_manifest, file_mode, None),
                ("main.circuit.toml", MINIMAL_CIRCUIT.as_bytes(), file_mode, None),
                ("/etc/passwd", b"pwn", file_mode, None),
            ]),
        ),
        (
            "symlink",
            craft_zip(&[
                ("project.toml", valid_manifest, file_mode, None),
                ("main.circuit.toml", MINIMAL_CIRCUIT.as_bytes(), file_mode, None),
                ("link.txt", b"/etc/passwd", symlink_mode, None),
            ]),
        ),
        (
            "bad_crc",
            craft_zip(&[
                ("project.toml", valid_manifest, file_mode, None),
                (
                    "main.circuit.toml",
                    MINIMAL_CIRCUIT.as_bytes(),
                    file_mode,
                    Some(0xdead_beef),
                ),
            ]),
        ),
        (
            "secret_file",
            craft_zip(&[
                ("project.toml", valid_manifest, file_mode, None),
                ("main.circuit.toml", MINIMAL_CIRCUIT.as_bytes(), file_mode, None),
                (".env", b"SECRET=1", file_mode, None),
            ]),
        ),
        (
            "missing_manifest",
            craft_zip(&[("main.circuit.toml", MINIMAL_CIRCUIT.as_bytes(), file_mode, None)]),
        ),
    ];

    for (label, bytes) in cases {
        let archive = tmp.path().join(format!("{label}.slabvolt"));
        let dest = tmp.path().join(format!("out-{label}"));
        write_file(&archive, &bytes);
        let res = unpack_project(&archive, &dest, &UnpackOptions::default());
        assert!(res.is_err(), "case {label} must be rejected, got {res:?}");
        assert!(!dest.exists(), "case {label} must not write files to dest");
    }

    // Oversized entry / zip-bomb limit check
    let big = vec![b'A'; 4096];
    let archive_bytes = craft_zip(&[
        ("project.toml", valid_manifest, file_mode, None),
        ("main.circuit.toml", MINIMAL_CIRCUIT.as_bytes(), file_mode, None),
        ("payload.bin", &big, file_mode, None),
    ]);
    let archive = tmp.path().join("bomb.slabvolt");
    let dest = tmp.path().join("out-bomb");
    write_file(&archive, &archive_bytes);
    let tight = UnpackOptions {
        mode: UnpackMode::CleanOnly,
        limits: PackLimits {
            max_entry_uncompressed_bytes: 1024,
            ..PackLimits::default()
        },
    };
    assert!(unpack_project(&archive, &dest, &tight).is_err());
    assert!(!dest.exists());
}

#[test]
fn unpack_rejects_deflated_zip_bomb_even_when_header_lies_about_size() {
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use std::io::Write;

    let tmp = TempDir::new("deflate-bomb");
    let valid_manifest = b"format = 1\nname = \"Bomb\"\ncircuit = \"main.circuit.toml\"\n";
    let file_mode: u32 = 0o100644 << 16;

    // Compress 64 KiB of zeros (tiny compressed payload), but lie in header saying uncompressed = 16 bytes.
    let raw_bomb = vec![0u8; 64 * 1024];
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
    enc.write_all(&raw_bomb).unwrap();
    let deflated = enc.finish().unwrap();
    assert!(deflated.len() < 512, "deflated zeros should be tiny");

    let mut out = Vec::new();
    let mut central = Vec::new();
    let entries: [(&str, u16, &[u8], u32, u32); 3] = [
        (
            "project.toml",
            0,
            valid_manifest,
            valid_manifest.len() as u32,
            ieee_crc32(valid_manifest),
        ),
        (
            "main.circuit.toml",
            0,
            MINIMAL_CIRCUIT.as_bytes(),
            MINIMAL_CIRCUIT.len() as u32,
            ieee_crc32(MINIMAL_CIRCUIT.as_bytes()),
        ),
        ("bomb.bin", 8, &deflated, 16, ieee_crc32(&raw_bomb)),
    ];
    for &(name, method, payload, claimed_uncomp, crc) in &entries {
        let offset = out.len() as u32;
        let nb = name.as_bytes();
        let comp = payload.len() as u32;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp.to_le_bytes());
        out.extend_from_slice(&claimed_uncomp.to_le_bytes());
        out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(nb);
        out.extend_from_slice(payload);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&((3u16 << 8) | 20u16).to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&comp.to_le_bytes());
        central.extend_from_slice(&claimed_uncomp.to_le_bytes());
        central.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&file_mode.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(nb);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    let archive = tmp.path().join("deflate-bomb.slabvolt");
    let dest = tmp.path().join("out");
    write_file(&archive, &out);
    let tight = UnpackOptions {
        mode: UnpackMode::CleanOnly,
        limits: PackLimits {
            max_entry_uncompressed_bytes: 2048,
            ..PackLimits::default()
        },
    };
    assert!(unpack_project(&archive, &dest, &tight).is_err());
    assert!(!dest.exists());
}

#[test]
fn pack_single_circuit_bundles_extra_parts_dir() {
    let tmp = TempDir::new("extra-parts");
    let circuit_path = tmp.path().join("solo.circuit.toml");
    write_file(&circuit_path, MINIMAL_CIRCUIT.as_bytes());
    let extra_parts = tmp.path().join("my-parts");
    write_file(&extra_parts.join("acme.res/part.toml"), b"format = 1\n");

    let archive = tmp.path().join("solo.slabvolt");
    let opts = PackOptions {
        name: Some("Solo Override".to_owned()),
        parts_dir: Some(extra_parts),
        limits: PackLimits::default(),
    };
    let sum = pack_project(&circuit_path, &archive, &opts).expect("pack should succeed");
    assert_eq!(sum.manifest.name, "Solo Override");
    assert_eq!(sum.manifest.parts_dir.as_deref(), Some("parts"));

    let dest = tmp.path().join("out");
    unpack_project(&archive, &dest, &UnpackOptions::default()).expect("unpack should succeed");
    assert!(dest.join("parts/acme.res/part.toml").is_file());
}
