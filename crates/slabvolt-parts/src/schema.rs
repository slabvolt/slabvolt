// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! JSON Schema for `part.toml`, generated with schemars from the loader types.

use crate::PartFile;

/// Where the generated schema is checked in, relative to the repository root.
pub const SCHEMA_PATH: &str = "docs/schema/part.schema.json";

/// The JSON Schema for a `part.toml` file, as pretty-printed JSON ending in a newline.
#[must_use]
pub fn part_toml_schema() -> String {
    let schema = schemars::schema_for!(PartFile);
    let mut json = serde_json::to_string_pretty(&schema).expect("a generated schema serialises");
    json.push('\n');
    json
}
