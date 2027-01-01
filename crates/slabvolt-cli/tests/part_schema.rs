//! `slabvolt part schema`: prints the JSON Schema for `part.toml` (#58).

use std::path::Path;
use std::process::Command;

fn slabvolt() -> Command {
    Command::new(env!("CARGO_BIN_EXE_slabvolt"))
}

#[test]
fn part_schema_prints_the_generated_schema() {
    let out = slabvolt().args(["part", "schema"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        slabvolt_parts::schema::part_toml_schema()
    );
}

#[test]
fn part_schema_check_accepts_the_checked_in_schema() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let file = root.join(slabvolt_parts::schema::SCHEMA_PATH);
    let out = slabvolt()
        .args(["part", "schema", "--check"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn part_schema_check_rejects_a_stale_schema() {
    let dir = std::env::temp_dir().join(format!("slabvolt-part-schema-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("part.schema.json");
    std::fs::write(&file, "{\"type\": \"object\"}\n").unwrap();
    let out = slabvolt()
        .args(["part", "schema", "--check"])
        .arg(&file)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("out of date"), "{err}");
}
