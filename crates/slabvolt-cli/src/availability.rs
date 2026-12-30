// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

//! CLI handlers for `slabvolt bom check|set|import` and `slabvolt parts import|import-fx|export-cache`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use slabvolt_bom::availability::{
    AvailabilityPolicy, Currency, HandOverride, Money, TtlPolicy, resolve_bom_availability,
};
use slabvolt_suppliers::cache::AvailabilityCache;
use slabvolt_suppliers::fx::load_ecb_xml_file;
use slabvolt_suppliers::hand_bom::{import_hand_bom_csv, load_hand_bom, save_hand_bom};
use slabvolt_suppliers::import::import_offers_from_file;
use slabvolt_suppliers::now_utc;

use crate::bom_source;

pub fn run_bom_subcmd(args: &[String]) -> ExitCode {
    let res = match args.first().map(String::as_str) {
        Some("check") => bom_check(&args[1..]),
        Some("set") => bom_set(&args[1..]),
        Some("import") => bom_import(&args[1..]),
        other => Err(format!("unknown bom subcommand '{}'", other.unwrap_or(""))),
    };
    match res {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

pub fn run_parts_cmd(args: &[String]) -> ExitCode {
    let res = match args.first().map(String::as_str) {
        Some("import") => parts_import(&args[1..]),
        Some("import-fx") => parts_import_fx(&args[1..]),
        Some("export-cache") => parts_export_cache(&args[1..]),
        Some("--help" | "-h") | None => {
            println!(
                "Usage:\n  slabvolt parts import <FILE.csv|json|toml> [--supplier ID] [--cache FILE]\n  slabvolt parts import-fx <ECB.xml> [--cache FILE]\n  slabvolt parts export-cache <OUT.json> [--cache FILE]"
            );
            return ExitCode::SUCCESS;
        }
        Some(other) => Err(format!(
            "unknown parts subcommand '{other}' (expected import, import-fx, or export-cache)"
        )),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn bom_check(args: &[String]) -> Result<ExitCode, String> {
    let mut source: Option<String> = None;
    let mut parts_dirs: Vec<PathBuf> = Vec::new();
    let mut build_qty: u32 = 1;
    let mut _offline = true;
    let mut max_age_secs: Option<i64> = None;
    let mut cache_path: Option<PathBuf> = None;
    let mut bom_toml_path: Option<PathBuf> = None;
    let mut fx_file: Option<PathBuf> = None;
    let mut currency = Currency::zar();
    let mut out_csv: Option<PathBuf> = None;
    let mut fail_on_warn = false;

    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--parts" => parts_dirs.push(it.next().ok_or("--parts needs a directory")?.into()),
            "--qty" => {
                let raw = it.next().ok_or("--qty needs a positive integer")?;
                build_qty = raw.parse::<u32>().map_err(|_| format!("invalid --qty '{raw}'"))?;
                if build_qty == 0 {
                    return Err("--qty must be at least 1".to_owned());
                }
            }
            "--offline" => _offline = true,
            "--max-age" => {
                let raw = it.next().ok_or("--max-age needs a duration such as 24h or 7d")?;
                max_age_secs = Some(parse_duration_secs(raw)?);
            }
            "--cache" => cache_path = Some(it.next().ok_or("--cache needs a file path")?.into()),
            "--bom-toml" => {
                bom_toml_path = Some(it.next().ok_or("--bom-toml needs a file path")?.into());
            }
            "--fx-file" => fx_file = Some(it.next().ok_or("--fx-file needs an ECB XML path")?.into()),
            "--currency" => {
                let raw = it.next().ok_or("--currency needs a 3-letter ISO code")?;
                currency = Currency::try_new(raw).map_err(|e| e.to_string())?;
            }
            "--out" | "-o" => out_csv = Some(it.next().ok_or("--out needs a file path")?.into()),
            "--fail-on-warn" => fail_on_warn = true,
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s if source.is_none() => source = Some(s.to_owned()),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }

    if parts_dirs.is_empty() {
        parts_dirs.push(PathBuf::from("parts"));
    }
    let source = source.ok_or("bom check needs a circuit file or demo name (for example dimmer)")?;
    let path = bom_source(&source)?;
    let (_, file) = slabvolt_circuit::fs::read_circuit(&path).map_err(|e| e.to_string())?;
    let lib = slabvolt_circuit::fs::load_parts_dirs(&parts_dirs)
        .map_err(|e| format!("parts library: {e} (use --parts DIR)"))?;
    let (bom, errors) = slabvolt_circuit::bom::bom_lenient(&file, &lib);
    if !errors.is_empty() {
        for e in &errors {
            eprintln!("error: {}: {e}", path.display());
        }
        return Err(format!(
            "{} component(s) of {} have no BOM line",
            errors.len(),
            path.display()
        ));
    }

    let cache_file = cache_path.unwrap_or_else(AvailabilityCache::default_path);
    let cache = AvailabilityCache::open(&cache_file).map_err(|e| e.to_string())?;
    let keys: Vec<(String, String)> = bom
        .lines
        .iter()
        .map(|l| (l.manufacturer.clone(), l.mpn.clone()))
        .collect();
    let avail_map = cache.get_many(&keys).map_err(|e| e.to_string())?;

    let fx_rates = if let Some(fx_path) = fx_file {
        Some(load_ecb_xml_file(&fx_path).map_err(|e| e.to_string())?)
    } else {
        cache.latest_fx_rates().map_err(|e| e.to_string())?.map(|(r, _)| r)
    };

    let hand_path = bom_toml_path.or_else(|| {
        let candidate = path.parent().unwrap_or_else(|| Path::new(".")).join("bom.toml");
        candidate.is_file().then_some(candidate)
    });
    let hand_bom = match hand_path {
        Some(p) if p.is_file() => Some(load_hand_bom(&p).map_err(|e| e.to_string())?),
        _ => None,
    };

    let mut ttl = TtlPolicy::default();
    if let Some(secs) = max_age_secs {
        ttl.stock_and_price_secs = secs;
    }
    let mut policy = AvailabilityPolicy::new(now_utc());
    policy.build_qty = build_qty;
    policy.display_currency = currency;
    policy.ttl = ttl;

    let resolved = resolve_bom_availability(&bom, &avail_map, hand_bom.as_ref(), fx_rates.as_ref(), &policy);
    print!("{}", resolved.to_table());

    if let Some(out_path) = out_csv {
        let csv = resolved.to_csv();
        std::fs::write(&out_path, csv).map_err(|e| format!("{}: {e}", out_path.display()))?;
        eprintln!("wrote {}", out_path.display());
    }

    if resolved.has_critical_warnings() || (fail_on_warn && resolved.has_any_warnings()) {
        Ok(ExitCode::FAILURE)
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

fn bom_set(args: &[String]) -> Result<ExitCode, String> {
    let mut refdes: Option<String> = None;
    let mut price_raw: Option<String> = None;
    let mut supplier: Option<String> = None;
    let mut sku: Option<String> = None;
    let mut url: Option<String> = None;
    let mut note: Option<String> = None;
    let mut do_not_fit = false;
    let mut already_have = false;
    let mut bom_toml = PathBuf::from("bom.toml");

    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--price" => price_raw = Some(it.next().ok_or("--price needs a value such as R12.50")?.to_owned()),
            "--supplier" => supplier = Some(it.next().ok_or("--supplier needs a supplier id")?.to_owned()),
            "--sku" => sku = Some(it.next().ok_or("--sku needs a SKU")?.to_owned()),
            "--url" => url = Some(it.next().ok_or("--url needs a URL")?.to_owned()),
            "--note" => note = Some(it.next().ok_or("--note needs text")?.to_owned()),
            "--dnf" => do_not_fit = true,
            "--already-have" => already_have = true,
            "--bom-toml" => bom_toml = it.next().ok_or("--bom-toml needs a path")?.into(),
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s if refdes.is_none() => refdes = Some(s.to_owned()),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }

    let refdes = refdes.ok_or("bom set needs a reference designator (for example R1)")?;
    let unit_price = match price_raw {
        Some(raw) => Some(Money::parse(&raw, Currency::zar()).map_err(|e| e.to_string())?),
        None => None,
    };

    let mut hand = if bom_toml.is_file() {
        load_hand_bom(&bom_toml).map_err(|e| e.to_string())?
    } else {
        Default::default()
    };
    hand.overrides.insert(
        refdes.clone(),
        HandOverride {
            supplier,
            sku,
            url,
            unit_price,
            note,
            do_not_fit,
            already_have,
            entered_at: now_utc(),
        },
    );
    save_hand_bom(&bom_toml, &hand).map_err(|e| e.to_string())?;
    eprintln!("updated {} for {refdes}", bom_toml.display());
    Ok(ExitCode::SUCCESS)
}

fn bom_import(args: &[String]) -> Result<ExitCode, String> {
    let mut csv_path: Option<PathBuf> = None;
    let mut bom_toml = PathBuf::from("bom.toml");
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--bom-toml" => bom_toml = it.next().ok_or("--bom-toml needs a path")?.into(),
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s if csv_path.is_none() => csv_path = Some(s.into()),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }
    let csv_path = csv_path.ok_or("bom import needs a CSV file")?;
    let content = std::fs::read_to_string(&csv_path).map_err(|e| format!("{}: {e}", csv_path.display()))?;
    let imported = import_hand_bom_csv(&content, now_utc()).map_err(|e| e.to_string())?;
    let mut hand = if bom_toml.is_file() {
        load_hand_bom(&bom_toml).map_err(|e| e.to_string())?
    } else {
        Default::default()
    };
    let count = imported.overrides.len();
    for (k, v) in imported.overrides {
        hand.overrides.insert(k, v);
    }
    save_hand_bom(&bom_toml, &hand).map_err(|e| e.to_string())?;
    eprintln!(
        "imported {count} hand-entered BOM override(s) into {}",
        bom_toml.display()
    );
    Ok(ExitCode::SUCCESS)
}

fn parts_import(args: &[String]) -> Result<(), String> {
    let mut file_path: Option<PathBuf> = None;
    let mut supplier: Option<String> = None;
    let mut cache_path: Option<PathBuf> = None;

    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--supplier" => supplier = Some(it.next().ok_or("--supplier needs a supplier id")?.to_owned()),
            "--cache" => cache_path = Some(it.next().ok_or("--cache needs a file path")?.into()),
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s if file_path.is_none() => file_path = Some(s.into()),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }
    let file_path = file_path.ok_or("parts import needs a CSV, JSON, or TOML file")?;
    let records = import_offers_from_file(&file_path, supplier.as_deref(), now_utc()).map_err(|e| e.to_string())?;
    let cache_file = cache_path.unwrap_or_else(AvailabilityCache::default_path);
    let mut cache = AvailabilityCache::open(&cache_file).map_err(|e| e.to_string())?;
    for rec in &records {
        cache.upsert_availability(rec).map_err(|e| e.to_string())?;
    }
    eprintln!("imported {} part(s) into {}", records.len(), cache_file.display());
    Ok(())
}

fn parts_import_fx(args: &[String]) -> Result<(), String> {
    let mut xml_path: Option<PathBuf> = None;
    let mut cache_path: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--cache" => cache_path = Some(it.next().ok_or("--cache needs a file path")?.into()),
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s if xml_path.is_none() => xml_path = Some(s.into()),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }
    let xml_path = xml_path.ok_or("parts import-fx needs an ECB daily XML file")?;
    let rates = load_ecb_xml_file(&xml_path).map_err(|e| e.to_string())?;
    let cache_file = cache_path.unwrap_or_else(AvailabilityCache::default_path);
    let mut cache = AvailabilityCache::open(&cache_file).map_err(|e| e.to_string())?;
    cache.store_fx_rates(&rates, now_utc()).map_err(|e| e.to_string())?;
    eprintln!(
        "stored {} ECB FX rate(s) for {} in {}",
        rates.rates.len(),
        rates.date,
        cache_file.display()
    );
    Ok(())
}

fn parts_export_cache(args: &[String]) -> Result<(), String> {
    let mut out_path: Option<PathBuf> = None;
    let mut cache_path: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--cache" => cache_path = Some(it.next().ok_or("--cache needs a file path")?.into()),
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s if out_path.is_none() => out_path = Some(s.into()),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }
    let out_path = out_path.ok_or("parts export-cache needs an output JSON path")?;
    let cache_file = cache_path.unwrap_or_else(AvailabilityCache::default_path);
    let cache = AvailabilityCache::open(&cache_file).map_err(|e| e.to_string())?;
    let snap = cache.export_snapshot().map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&snap).map_err(|e| e.to_string())?;
    std::fs::write(&out_path, json).map_err(|e| format!("{}: {e}", out_path.display()))?;
    eprintln!("exported {} part(s) to {}", snap.parts.len(), out_path.display());
    Ok(())
}

fn parse_duration_secs(raw: &str) -> Result<i64, String> {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(v) = s.strip_suffix('d') {
        let n: i64 = v.parse().map_err(|_| format!("invalid duration '{raw}'"))?;
        return Ok(n.saturating_mul(86_400));
    }
    if let Some(v) = s.strip_suffix('h') {
        let n: i64 = v.parse().map_err(|_| format!("invalid duration '{raw}'"))?;
        return Ok(n.saturating_mul(3600));
    }
    if let Some(v) = s.strip_suffix('m') {
        let n: i64 = v.parse().map_err(|_| format!("invalid duration '{raw}'"))?;
        return Ok(n.saturating_mul(60));
    }
    if let Some(v) = s.strip_suffix('s') {
        return v.parse::<i64>().map_err(|_| format!("invalid duration '{raw}'"));
    }
    s.parse::<i64>()
        .map_err(|_| format!("invalid duration '{raw}' (expected e.g. 24h, 7d, 3600s)"))
}
