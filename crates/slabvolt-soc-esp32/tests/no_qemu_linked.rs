//! Verify that Slabvolt never links, vendors, or depends on any QEMU crate or library.

use std::fs;
use std::path::Path;

#[test]
fn workspace_links_no_qemu_code() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lock = fs::read_to_string(root.join("Cargo.lock")).expect("read Cargo.lock");

    let mut pkg_name: Option<&str> = None;
    let mut pkg_source: Option<&str> = None;
    let mut offenders = Vec::new();

    let check_pkg = |name: Option<&str>, source: Option<&str>, offenders: &mut Vec<String>| {
        if let Some(n) = name {
            let lower = n.to_ascii_lowercase();
            // Our own out-of-process IPC client crate is allowed; any external QEMU crate or -sys binding is forbidden.
            let is_own_ipc = lower == "slabvolt-cpu-qemu-ipc";
            if !is_own_ipc && (lower.contains("qemu") || lower.contains("libqemu")) {
                offenders.push(format!("Cargo.lock package `{n}` (source: {source:?})"));
            }
        }
    };

    for line in lock.lines() {
        let trimmed = line.trim();
        if trimmed == "[[package]]" {
            check_pkg(pkg_name, pkg_source, &mut offenders);
            pkg_name = None;
            pkg_source = None;
        } else if let Some(rest) = trimmed.strip_prefix("name = \"") {
            pkg_name = rest.strip_suffix('"');
        } else if let Some(rest) = trimmed.strip_prefix("source = \"") {
            pkg_source = rest.strip_suffix('"');
        }
    }
    check_pkg(pkg_name, pkg_source, &mut offenders);

    for crate_dir in ["crates/slabvolt-cpu-qemu-ipc", "crates/slabvolt-soc-esp32"] {
        let dir = root.join(crate_dir);
        assert!(
            !dir.join("build.rs").exists(),
            "{crate_dir} must not have a native-linking build.rs"
        );
        let toml = fs::read_to_string(dir.join("Cargo.toml")).expect("read crate Cargo.toml");
        assert!(
            !toml.contains("-sys"),
            "{crate_dir}/Cargo.toml must not depend on any -sys crate"
        );
    }

    assert!(offenders.is_empty(), "workspace must not link QEMU: {offenders:?}");
}
