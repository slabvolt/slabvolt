//! Tests for project pack manifest, entry path safety, secret filtering, and share links.

use slabvolt_circuit_format::project::{
    MANIFEST_FILE, PACK_FORMAT_VERSION, ProjectFirmware, ProjectManifest, is_secret_path, parse_manifest,
    save_manifest, validate_entry_path,
};
use slabvolt_circuit_format::share::{ShareLink, ShareLinkError};

#[test]
fn manifest_round_trips_canonical_toml() {
    let manifest = ProjectManifest {
        format: PACK_FORMAT_VERSION,
        name: "ESP32-C3 LED Blink".to_owned(),
        circuit: "blink.circuit.toml".to_owned(),
        description: Some("Minimal GPIO8 blink starter project.".to_owned()),
        chip: Some("esp32c3".to_owned()),
        difficulty: Some("beginner".to_owned()),
        license: Some("CC-BY-SA-4.0".to_owned()),
        readme: Some("README.md".to_owned()),
        bom: Some("bom.toml".to_owned()),
        parts_dir: Some("parts".to_owned()),
        firmware: Some(ProjectFirmware {
            path: Some("firmware/blink.elf".to_owned()),
            rebuild: Some("cargo build --release".to_owned()),
            license: Some("AGPL-3.0-or-later".to_owned()),
        }),
    };

    let saved = save_manifest(&manifest);
    assert!(saved.contains("format = 1"), "saved manifest: {saved}");
    assert_eq!(MANIFEST_FILE, "project.toml");

    let parsed = parse_manifest(&saved).expect("round-trip manifest should parse");
    assert_eq!(parsed, manifest);
    assert_eq!(save_manifest(&parsed), saved, "canonical save must be idempotent");
}

#[test]
fn manifest_rejects_unsupported_format_version() {
    let src = r#"
format = 2
name = "Future pack"
circuit = "main.circuit.toml"
"#;
    let err = parse_manifest(src).expect_err("format = 2 must be rejected");
    assert!(err.to_string().contains("format"), "error should mention format: {err}");
}

#[test]
fn manifest_rejects_unsafe_or_missing_circuit_path() {
    let traversal = r#"
format = 1
name = "Bad"
circuit = "../secret.circuit.toml"
"#;
    assert!(parse_manifest(traversal).is_err());

    let non_circuit = r#"
format = 1
name = "Bad"
circuit = "notes.txt"
"#;
    assert!(parse_manifest(non_circuit).is_err());

    let empty_name = r#"
format = 1
name = "   "
circuit = "main.circuit.toml"
"#;
    assert!(parse_manifest(empty_name).is_err());
}

#[test]
fn validate_entry_path_accepts_safe_relative_paths() {
    assert_eq!(validate_entry_path("project.toml").unwrap(), "project.toml");
    assert_eq!(validate_entry_path("firmware/blink.elf").unwrap(), "firmware/blink.elf");
    assert_eq!(
        validate_entry_path("parts/custom.led/part.toml").unwrap(),
        "parts/custom.led/part.toml"
    );
}

#[test]
fn validate_entry_path_rejects_traversal_absolute_backslash_and_nul() {
    for bad in [
        "",
        "/",
        "/etc/passwd",
        "../outside.toml",
        "a/../../outside.toml",
        "./project.toml",
        "a/./b.toml",
        "a//b.toml",
        "firmware\\blink.elf",
        "C:project.toml",
        "C:/project.toml",
        "trailing/",
        "bad\0name.toml",
    ] {
        assert!(
            validate_entry_path(bad).is_err(),
            "expected path {bad:?} to be rejected"
        );
    }
}

#[test]
fn secret_path_filter_blocks_credentials_and_allows_project_files() {
    for secret in [
        ".env",
        ".env.local",
        "sub/.env.production",
        "cert.pem",
        "private.key",
        "store.p12",
        "keystore.pfx",
        "secrets.toml",
        "my_credentials.json",
        "keychain.db",
        "supplier_api_key.txt",
        "oauth.token",
        ".ssh/id_rsa",
        ".aws/credentials",
        ".gnupg/secring.gpg",
        ".netrc",
        ".npmrc",
        ".git/config",
        "id_ed25519",
    ] {
        assert!(is_secret_path(secret), "expected {secret:?} to be flagged as secret");
    }

    for allowed in [
        "project.toml",
        "blink.circuit.toml",
        "README.md",
        "bom.toml",
        "bom.csv",
        "firmware/blink.elf",
        "parts/led/part.toml",
        "LICENSE-CC-BY-SA-4.0.txt",
    ] {
        assert!(!is_secret_path(allowed), "expected {allowed:?} to be allowed");
    }
}

#[test]
fn share_link_parses_local_path_file_url_and_https_url() {
    assert_eq!(
        ShareLink::parse("./blink.slabvolt").unwrap(),
        ShareLink::Path("./blink.slabvolt".to_owned())
    );
    assert!(!ShareLink::parse("./blink.slabvolt").unwrap().requires_network());

    let file_link = ShareLink::parse("file:///tmp/my%20project/blink.slabvolt").unwrap();
    assert_eq!(
        file_link,
        ShareLink::FileUrl("/tmp/my project/blink.slabvolt".to_owned())
    );
    assert_eq!(
        file_link.local_path().as_deref(),
        Some("/tmp/my project/blink.slabvolt")
    );
    assert!(!file_link.requires_network());

    let https_link = ShareLink::parse("https://example.com/packs/blink.slabvolt").unwrap();
    assert_eq!(
        https_link,
        ShareLink::HttpsUrl("https://example.com/packs/blink.slabvolt".to_owned())
    );
    assert!(https_link.requires_network());
    assert_eq!(https_link.local_path(), None);

    // Web app ?pack= wrapper unwraps to the inner HTTPS pack URL.
    let wrapped =
        ShareLink::parse("https://slabvolt.com/?pack=https%3A%2F%2Fexample.com%2Fpacks%2Fblink.slabvolt").unwrap();
    assert_eq!(wrapped, https_link);

    // Formatting a web share URL percent-encodes the HTTPS pack URL.
    let web_url = https_link.format_web_url("https://slabvolt.com/").unwrap();
    assert_eq!(
        web_url,
        "https://slabvolt.com/?pack=https%3A%2F%2Fexample.com%2Fpacks%2Fblink.slabvolt"
    );
}

#[test]
fn share_link_rejects_insecure_or_malformed_schemes() {
    for bad in [
        "",
        "   ",
        "http://example.com/blink.slabvolt",
        "javascript:alert(1)",
        "data:application/zip;base64,AAAA",
        "ftp://example.com/blink.slabvolt",
        "https://user:pass@example.com/blink.slabvolt",
        "https://",
        "file://remote-host/share/blink.slabvolt",
        "https://slabvolt.com/?pack=http%3A%2F%2Fexample.com%2Fblink.slabvolt",
        "https://slabvolt.com/?pack=file%3A%2F%2F%2Fetc%2Fpasswd",
    ] {
        let res = ShareLink::parse(bad);
        assert!(
            matches!(res, Err(ShareLinkError::Invalid(_))),
            "expected {bad:?} to fail, got {res:?}"
        );
    }

    // Local paths cannot be formatted as a web share URL.
    let local = ShareLink::parse("./blink.slabvolt").unwrap();
    assert!(local.format_web_url("https://slabvolt.com/").is_err());
}

#[test]
fn share_link_parses_windows_drive_file_urls() {
    for url in [
        "file:///C:/path/to/demo.slabvolt",
        "file://localhost/C:/path/to/demo.slabvolt",
        "file://C:/path/to/demo.slabvolt",
        r"file://C:\path\to\demo.slabvolt",
        r"file:///C:\path\to\demo.slabvolt",
        "file:///C%3A/path/to/demo.slabvolt",
        "FILE:///c:/path/to/demo.slabvolt",
    ] {
        let link = ShareLink::parse(url).unwrap_or_else(|e| panic!("{url:?} should parse: {e}"));
        let expected = if url.starts_with("FILE") {
            "c:/path/to/demo.slabvolt"
        } else {
            "C:/path/to/demo.slabvolt"
        };
        assert_eq!(link.local_path().as_deref(), Some(expected), "url {url:?}");
        assert!(!link.requires_network());
    }

    // Spaces stay percent-decoded, and the drive letter is kept.
    let spaced = ShareLink::parse("file:///C:/My%20Packs/demo.slabvolt").unwrap();
    assert_eq!(spaced.local_path().as_deref(), Some("C:/My Packs/demo.slabvolt"));

    // Unix paths keep their leading slash, including localhost and a name that merely
    // starts with a drive-like letter.
    for (url, path) in [
        ("file://localhost/tmp/demo.slabvolt", "/tmp/demo.slabvolt"),
        ("file:///C/path/demo.slabvolt", "/C/path/demo.slabvolt"),
        ("file:///home/user/demo.slabvolt", "/home/user/demo.slabvolt"),
    ] {
        assert_eq!(
            ShareLink::parse(url).unwrap().local_path().as_deref(),
            Some(path),
            "url {url:?}"
        );
    }
}

#[test]
fn share_link_formats_local_paths_as_file_urls() {
    assert_eq!(
        ShareLink::format_file_url(r"C:\path\to\demo.slabvolt").unwrap(),
        "file:///C:/path/to/demo.slabvolt"
    );
    assert_eq!(
        ShareLink::format_file_url("C:/path/to/demo.slabvolt").unwrap(),
        "file:///C:/path/to/demo.slabvolt"
    );
    assert_eq!(
        ShareLink::format_file_url("/home/user/my packs/demo.slabvolt").unwrap(),
        "file:///home/user/my%20packs/demo.slabvolt"
    );

    // Formatting then parsing returns the path with forward slashes.
    for (path, round_trip) in [
        (r"C:\path\to\demo.slabvolt", "C:/path/to/demo.slabvolt"),
        ("/tmp/my project/demo.slabvolt", "/tmp/my project/demo.slabvolt"),
    ] {
        let url = ShareLink::format_file_url(path).unwrap();
        assert_eq!(
            ShareLink::parse(&url).unwrap().local_path().as_deref(),
            Some(round_trip)
        );
    }

    assert!(ShareLink::format_file_url("").is_err());
    assert!(ShareLink::format_file_url("relative/demo.slabvolt").is_err());
}

#[test]
fn share_link_still_rejects_remote_file_hosts() {
    for bad in [
        "file://evil.example/a.slabvolt",
        "file://evil.example/C:/path/to/demo.slabvolt",
        "file://localhost",
        "file://CC:/path/demo.slabvolt",
    ] {
        let res = ShareLink::parse(bad);
        assert!(
            matches!(res, Err(ShareLinkError::Invalid(_))),
            "expected {bad:?} to fail, got {res:?}"
        );
    }
}
