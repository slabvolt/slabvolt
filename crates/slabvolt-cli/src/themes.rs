//! `slabvolt themes check [FILE...]` and `slabvolt themes list` (#144).
//!
//! The check is the validator the desktop theme picker uses: text at least
//! 4.5:1 and wires, live signals and LEDs at least 3:1 against the canvas.

use std::path::Path;
use std::process::ExitCode;

use slabvolt_circuit::schematic_theme::{self, BUILT_INS};

const USAGE: &str = "Usage:\n  slabvolt themes list\n  slabvolt themes check [FILE.toml]...\n\nWith no file, check validates every built-in theme.";

fn check_source(name: &str, text: &str) -> bool {
    match schematic_theme::parse(text) {
        Ok(theme) => {
            let findings = schematic_theme::check(&theme);
            if findings.is_empty() {
                println!("{name}: ok ({})", theme.name);
                true
            } else {
                for f in &findings {
                    println!("{name}: {f}");
                }
                false
            }
        }
        Err(e) => {
            println!("{name}: {e}");
            false
        }
    }
}

/// Run `slabvolt themes ...`.
pub fn run(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("list") => {
            for t in schematic_theme::built_ins() {
                println!("{}\t{}", t.id, t.name);
            }
            ExitCode::SUCCESS
        }
        Some("check") => {
            let files = &args[1..];
            let mut ok = true;
            if files.is_empty() {
                for b in BUILT_INS {
                    ok &= check_source(b.id, b.source);
                }
            }
            for file in files {
                match std::fs::read_to_string(Path::new(file)) {
                    Ok(text) => ok &= check_source(file, &text),
                    Err(e) => {
                        println!("{file}: {e}");
                        ok = false;
                    }
                }
            }
            if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}
