// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! The JSON Schema for `part.toml` (#58): generated from the loader types,
//! checked in for editors, and validated against every library part.

use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn part_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("parts directory is readable") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            part_files(&path, out);
        } else if path.file_name().is_some_and(|n| n == "part.toml") {
            out.push(path);
        }
    }
}

fn to_json(toml_src: &str) -> serde_json::Value {
    let value: toml::Value = toml::from_str(toml_src).expect("test TOML parses");
    serde_json::to_value(value).expect("TOML converts to JSON")
}

fn validator() -> jsonschema::Validator {
    let schema: serde_json::Value =
        serde_json::from_str(&slabvolt_parts::schema::part_toml_schema()).expect("schema is JSON");
    jsonschema::validator_for(&schema).expect("schema compiles")
}

fn errors(v: &jsonschema::Validator, toml_src: &str) -> Vec<String> {
    v.iter_errors(&to_json(toml_src))
        .map(|e| format!("{}: {e}", e.instance_path()))
        .collect()
}

const GOOD: &str = r#"
format = 1
[part]
id = "test.r"
name = "Test resistor"
category = "passive/resistor"
model = "rust:resistor"
verification = "datasheet"
[[pin]]
number = "1"
name = "1"
[[pin]]
number = "2"
name = "2"
[analog]
kind = "resistor"
pins = ["1", "2"]
params = { resistance = 330.0, tc1 = { typ = 1e-4, unit = "1/K" } }
[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"
"#;

#[test]
fn schema_describes_part_toml_fields() {
    let schema: serde_json::Value =
        serde_json::from_str(&slabvolt_parts::schema::part_toml_schema()).expect("schema is JSON");
    let props = schema["properties"].as_object().expect("root properties");
    for key in [
        "format",
        "part",
        "pin",
        "electrical",
        "interface",
        "analog",
        "variant",
        "model_source",
        "license",
        "symbol",
        "test",
        "breadboard",
    ] {
        assert!(
            props.contains_key(key),
            "schema lacks '{key}': {:?}",
            props.keys().collect::<Vec<_>>()
        );
    }
    let required: Vec<&str> = schema["required"]
        .as_array()
        .expect("required")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    for key in ["part", "license"] {
        assert!(required.contains(&key), "'{key}' should be required, got {required:?}");
    }
    assert!(!required.contains(&"pin"), "'pin' is optional");
}

#[test]
fn checked_in_schema_matches_generated_schema() {
    let path = repo_root().join(slabvolt_parts::schema::SCHEMA_PATH);
    let on_disk = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert_eq!(
        on_disk,
        slabvolt_parts::schema::part_toml_schema(),
        "{} is out of date; regenerate it from the loader types",
        path.display()
    );
}

#[test]
fn every_library_part_is_valid_against_the_schema() {
    let v = validator();
    let mut files = Vec::new();
    part_files(&repo_root().join("parts"), &mut files);
    files.sort();
    assert!(files.len() >= 60, "expected the library parts, found {}", files.len());
    let mut failures = Vec::new();
    for path in &files {
        let src = fs::read_to_string(path).expect("part.toml readable");
        slabvolt_parts::parse_part(&src).unwrap_or_else(|e| panic!("{}: loader rejects it: {e}", path.display()));
        let errs = errors(&v, &src);
        if !errs.is_empty() {
            failures.push(format!("{}:\n  {}", path.display(), errs.join("\n  ")));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_valid_part_passes_the_schema() {
    let v = validator();
    assert_eq!(errors(&v, GOOD), Vec::<String>::new());
}

#[test]
fn deliberately_broken_parts_fail_the_schema() {
    let v = validator();
    let broken = [
        (
            "missing license",
            GOOD.replace("[license]\ndata = \"CC-BY-SA-4.0\"\nartwork = \"CC-BY-SA-4.0\"\n", ""),
        ),
        (
            "missing part",
            GOOD.replace("id = \"test.r\"\n", "").replace("[part]\n", ""),
        ),
        ("format is a string", GOOD.replace("format = 1", "format = \"one\"")),
        (
            "pin number is a table",
            GOOD.replace("number = \"1\"", "number = { a = 1 }"),
        ),
        (
            "unknown key in analog",
            GOOD.replace("kind = \"resistor\"", "kind = \"resistor\"\ncolour = \"red\""),
        ),
        (
            "unknown breadboard style",
            format!("{GOOD}\n[breadboard]\nstyle = \"sphere\"\nbody_mm = [5.0, 2.0]\n"),
        ),
        (
            "license missing artwork",
            GOOD.replace("artwork = \"CC-BY-SA-4.0\"\n", ""),
        ),
    ];
    for (what, src) in broken {
        assert!(!errors(&v, &src).is_empty(), "{what}: schema accepted it\n{src}");
    }
}
