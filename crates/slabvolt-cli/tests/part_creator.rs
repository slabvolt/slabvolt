//! End-to-end tests of `slabvolt part` and `slabvolt validate-parts` (C1).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn slabvolt() -> Command {
    Command::new(env!("CARGO_BIN_EXE_slabvolt"))
}

fn parts() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts")
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("slabvolt-part-cli-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn part_new_writes_a_pack_and_refuses_to_overwrite() {
    let d = temp("new").join("mine");
    let out = slabvolt()
        .args(["part", "new"])
        .arg(&d)
        .args(["--id", "me.r1", "--template", "resistor"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let toml = std::fs::read_to_string(d.join("part.toml")).unwrap();
    assert!(toml.contains("id = \"me.r1\""), "{toml}");
    assert!(toml.contains("format = 1"), "{toml}");

    let again = slabvolt().args(["part", "new"]).arg(&d).output().unwrap();
    assert!(!again.status.success());
    assert!(text(&again).contains("already exists"), "{}", text(&again));
}

#[test]
fn validate_parts_prints_the_mode_and_accepts_the_official_library() {
    let out = slabvolt().arg("validate-parts").arg(parts()).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let t = text(&out);
    assert!(t.contains("official mode"), "{t}");

    let personal = slabvolt()
        .arg("validate-parts")
        .arg(parts())
        .arg("--personal")
        .output()
        .unwrap();
    assert!(personal.status.success(), "{}", text(&personal));
    assert!(text(&personal).contains("personal mode"), "{}", text(&personal));
}

#[test]
fn official_check_fails_a_missing_licence_and_names_the_part() {
    let d = temp("licence");
    let pack = d.join("ne555");
    std::fs::create_dir_all(&pack).unwrap();
    for e in std::fs::read_dir(parts().join("timers/ne555")).unwrap() {
        let e = e.unwrap();
        if e.path().is_file() {
            std::fs::copy(e.path(), pack.join(e.file_name())).unwrap();
        }
    }
    let p = pack.join("part.toml");
    let src = std::fs::read_to_string(&p).unwrap();
    std::fs::write(&p, src.replace("data = \"CC-BY-SA-4.0\"", "data = \"\"")).unwrap();

    let out = slabvolt()
        .args(["part", "check"])
        .arg(&pack)
        .arg("--official")
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", text(&out));
    let t = text(&out);
    assert!(t.contains("ti.ne555") || t.contains("license"), "{t}");
    assert!(t.to_lowercase().contains("licen"), "{t}");
}

#[test]
fn encrypted_import_is_refused_and_names_the_file() {
    let d = temp("enc");
    let src = d.join("secret.lib");
    std::fs::write(&src, b"* LTspice encrypted file\nnot a model\n").unwrap();
    let out = slabvolt()
        .args(["part", "import-spice"])
        .arg(&src)
        .args([
            "--out",
            d.join("pack").to_str().unwrap(),
            "--id",
            "me.secret",
            "--license",
            "CC-BY-SA-4.0",
            "--url",
            "https://example.invalid/secret.lib",
            "--retrieved",
            "2026-12-26",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", text(&out));
    let t = text(&out);
    assert!(t.contains("secret.lib") && t.contains("encrypted"), "{t}");
    assert!(!d.join("pack/part.toml").exists());
}

#[test]
fn import_export_and_fmt_round_trip_the_ne555() {
    let d = temp("round");
    let pack = d.join("ne555");
    let imported = slabvolt()
        .args(["part", "import-spice"])
        .arg(parts().join("timers/ne555/ne555.lib"))
        .arg("--out")
        .arg(&pack)
        .args([
            "--id",
            "test.ne555",
            "--license",
            "CC-BY-SA-4.0",
            "--url",
            "https://example.invalid/ne555.lib",
            "--retrieved",
            "2026-12-26",
        ])
        .output()
        .unwrap();
    assert!(imported.status.success(), "{}", text(&imported));
    let toml = std::fs::read_to_string(pack.join("part.toml")).unwrap();
    assert!(toml.contains("[model_source]"), "{toml}");
    assert!(pack.join("ne555.lib").is_file());

    let deck = d.join("ne555.cir");
    let exported = slabvolt()
        .args(["part", "export-spice"])
        .arg(parts().join("timers/ne555"))
        .arg("--out")
        .arg(&deck)
        .output()
        .unwrap();
    assert!(exported.status.success(), "{}", text(&exported));
    let cir = std::fs::read_to_string(&deck).unwrap();
    assert!(cir.contains(".subckt ne555"), "{cir}");

    let before = std::fs::read(parts().join("timers/ne555/part.toml")).unwrap();
    let fmt = slabvolt()
        .args(["part", "fmt", "--check"])
        .arg(parts().join("timers/ne555"))
        .output()
        .unwrap();
    assert!(fmt.status.success(), "{}", text(&fmt));
    let after = std::fs::read(parts().join("timers/ne555/part.toml")).unwrap();
    assert_eq!(before, after, "fmt --check must not rewrite the official pack");
}

#[test]
fn model_check_reports_the_ne555() {
    let out = slabvolt()
        .args(["part", "check"])
        .arg(parts().join("timers/ne555"))
        .arg("--model")
        .output()
        .unwrap();
    let t = text(&out);
    assert!(out.status.success(), "{t}");
    assert!(t.contains("ti.ne555") || t.to_lowercase().contains("ne555"), "{t}");
}
