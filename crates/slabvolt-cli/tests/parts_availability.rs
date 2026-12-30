// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

//! End-to-end CLI tests for offline parts availability, manual import, FX rates, and `bom.toml`.

use std::path::PathBuf;
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_slabvolt"))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

#[test]
fn offline_bom_check_manual_import_fx_and_hand_override_survives_reimport() {
    let root = repo_root();
    let tmp = std::env::temp_dir().join(format!("slabvolt_cli_avail_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let cache = tmp.join("availability.sqlite");
    let bom_toml = tmp.join("bom.toml");
    let fx_xml = tmp.join("ecb.xml");
    let quote_csv = tmp.join("quote.csv");
    let newer_csv = tmp.join("newer.csv");
    let out_csv = tmp.join("resolved.csv");

    std::fs::write(
        &fx_xml,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<gesmes:Envelope xmlns="http://www.ecb.int/vocabulary/2002-08-01/eurofxref">
  <Cube><Cube time='2026-12-30'><Cube currency='USD' rate='1.1000'/><Cube currency='ZAR' rate='19.8000'/></Cube></Cube>
</gesmes:Envelope>"#,
    )
    .unwrap();

    // 1. Offline check from part.toml snapshots before any import
    let snap = bin()
        .current_dir(&root)
        .args(["bom", "check", "dimmer", "--offline", "--cache"])
        .arg(&cache)
        .output()
        .unwrap();
    assert!(
        snap.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&snap.stderr)
    );
    let snap_stdout = String::from_utf8_lossy(&snap.stdout);
    assert!(snap_stdout.contains("RC0603FR-07330RL"));

    // 2. Import FX rates and manual quote into SQLite cache
    let fx_out = bin()
        .current_dir(&root)
        .args(["parts", "import-fx"])
        .arg(&fx_xml)
        .arg("--cache")
        .arg(&cache)
        .output()
        .unwrap();
    assert!(
        fx_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&fx_out.stderr)
    );

    std::fs::write(
        &quote_csv,
        concat!(
            "manufacturer,mpn,supplier,sku,stock,currency,breaks,lifecycle\n",
            "Yageo,RC0603FR-07330RL,lcsc,C23138,5000,USD,1:0.01;100:0.005,active\n",
            "Espressif,ESP32-C3-MINI-1-N4,lcsc,C2934560,200,USD,1:2.00,active\n",
            "Kingbright,APT1608EC,lcsc,C2286,1000,USD,1:0.05,active\n",
            "Bourns,PTV09A-4020F-B103,mouser,652-PTV09A,50,USD,1:1.00,active\n",
        ),
    )
    .unwrap();

    let imp_out = bin()
        .current_dir(&root)
        .args(["parts", "import"])
        .arg(&quote_csv)
        .arg("--cache")
        .arg(&cache)
        .output()
        .unwrap();
    assert!(
        imp_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&imp_out.stderr)
    );

    // 3. Hand-enter R1 price via `slabvolt bom set`
    let set_out = bin()
        .current_dir(&root)
        .args([
            "bom",
            "set",
            "R2",
            "--price",
            "R1.20",
            "--supplier",
            "communica",
            "--sku",
            "RES-330",
            "--bom-toml",
        ])
        .arg(&bom_toml)
        .output()
        .unwrap();
    assert!(
        set_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&set_out.stderr)
    );

    // 4. Import a newer quote for R1; hand entry must survive unchanged
    std::fs::write(
        &newer_csv,
        "manufacturer,mpn,supplier,sku,stock,currency,unit_price\nYageo,RC0603FR-07330RL,lcsc,C23138,9999,ZAR,0.05\n",
    )
    .unwrap();
    let imp2 = bin()
        .current_dir(&root)
        .args(["parts", "import"])
        .arg(&newer_csv)
        .arg("--cache")
        .arg(&cache)
        .output()
        .unwrap();
    assert!(imp2.status.success());

    // 5. Run `slabvolt bom check dimmer --offline` with CSV output
    let check_out = bin()
        .current_dir(&root)
        .args(["bom", "check", "dimmer", "--offline", "--cache"])
        .arg(&cache)
        .arg("--bom-toml")
        .arg(&bom_toml)
        .arg("--out")
        .arg(&out_csv)
        .output()
        .unwrap();
    assert!(
        check_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&check_out.stderr)
    );
    let csv_text = std::fs::read_to_string(&out_csv).unwrap();
    assert!(csv_text.contains("fx_rate_date=2026-12-30"));
    assert!(csv_text.contains("communica,RES-330,,1.20,ZAR,1.20"));
    assert!(csv_text.contains("hand-entered"));
    assert!(csv_text.contains("36.00")); // U1 $2.00 -> R36.00

    // 6. Importing an EOL/out-of-stock part causes `bom check` to exit non-zero
    let eol_csv = tmp.join("eol.csv");
    std::fs::write(
        &eol_csv,
        "manufacturer,mpn,supplier,sku,stock,currency,unit_price,lifecycle\nEspressif,ESP32-C3-MINI-1-N4,lcsc,C2934560,0,USD,2.00,eol\n",
    )
    .unwrap();
    let _ = bin()
        .current_dir(&root)
        .args(["parts", "import"])
        .arg(&eol_csv)
        .arg("--cache")
        .arg(&cache)
        .output()
        .unwrap();
    let fail_out = bin()
        .current_dir(&root)
        .args(["bom", "check", "dimmer", "--offline", "--cache"])
        .arg(&cache)
        .output()
        .unwrap();
    assert!(!fail_out.status.success(), "expected non-zero exit on EOL/out-of-stock");

    let _ = std::fs::remove_dir_all(&tmp);
}
