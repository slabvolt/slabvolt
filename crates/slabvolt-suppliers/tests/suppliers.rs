// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Integration tests for SQLite cache, ECB FX conversion, manual import, and hand BOMs.

use std::str::FromStr;

use slabvolt_bom::availability::{
    AltKind, Alternate, AvailabilityPolicy, Currency, Fact, Freshness, HandExtraLine, Lifecycle, Money,
    PartAvailability, PriceBreak, Source, SupplierOffer, Timestamp, TtlPolicy, resolve_bom_availability,
};
use slabvolt_bom::{Bom, BomLine};
use slabvolt_suppliers::cache::AvailabilityCache;
use slabvolt_suppliers::dataset::validate_availability_dir;
use slabvolt_suppliers::fx::parse_ecb_xml;
use slabvolt_suppliers::hand_bom::{import_hand_bom_csv, load_hand_bom, save_hand_bom};
use slabvolt_suppliers::import::{ImportFormat, import_offers_from_str};

const SAMPLE_ECB_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<gesmes:Envelope xmlns:gesmes="http://www.gesmes.org/xml/2002-08-01" xmlns="http://www.ecb.int/vocabulary/2002-08-01/eurofxref">
  <Cube>
    <Cube time='2026-12-30'>
      <Cube currency='USD' rate='1.1000'/>
      <Cube currency='ZAR' rate='19.8000'/>
      <Cube currency='CNY' rate='7.7000'/>
    </Cube>
  </Cube>
</gesmes:Envelope>"#;

#[test]
fn sqlite_cache_round_trip_and_ttl_expiry() {
    let mut cache = AvailabilityCache::open_in_memory().expect("open in-memory cache");
    let t0 = Timestamp::from_str("2026-12-29T10:00:00Z").unwrap();
    let t_fresh = Timestamp::from_str("2026-12-29T20:00:00Z").unwrap();
    let t_stale = Timestamp::from_str("2026-12-31T12:00:00Z").unwrap();

    let avail = PartAvailability {
        manufacturer: "Yageo".to_owned(),
        mpn: "RC0603FR-07330RL".to_owned(),
        part_id: Some("generic.resistor".to_owned()),
        lifecycle: vec![Fact {
            value: Lifecycle::Active,
            fetched_at: t0,
            source: Source::Dataset {
                path: Some("yageo.toml".to_owned()),
            },
        }],
        offers: vec![SupplierOffer {
            supplier: "lcsc".to_owned(),
            sku: "C23138".to_owned(),
            url: Some("https://lcsc.example/C23138".to_owned()),
            stock: Some(12_345),
            moq: Some(10),
            multiple: Some(10),
            lead_time_days: Some(4),
            packaging: Some("cut tape".to_owned()),
            breaks: vec![
                PriceBreak {
                    quantity: 10,
                    unit_price: Money::new(2_500, Currency::usd()),
                },
                PriceBreak {
                    quantity: 100,
                    unit_price: Money::new(1_500, Currency::usd()),
                },
            ],
            fetched_at: t0,
            source: Source::ManualImport {
                file: "quote.csv".to_owned(),
                imported_at: t0,
            },
        }],
        alternates: vec![Alternate {
            manufacturer: "Vishay".to_owned(),
            mpn: "CRCW0603330RFKEA".to_owned(),
            part_id: None,
            kind: AltKind::DropIn,
            note: Some("1% 0603 drop-in".to_owned()),
            source: Source::Dataset { path: None },
        }],
    };

    cache.upsert_availability(&avail).expect("upsert");
    let loaded = cache
        .get_availability("yageo", "rc0603fr-07330rl")
        .expect("get")
        .expect("present");
    assert_eq!(loaded.offers.len(), 1);
    assert_eq!(loaded.offers[0].breaks.len(), 2);
    assert_eq!(loaded.offers[0].stock, Some(12_345));
    assert_eq!(loaded.lifecycle.len(), 1);
    assert_eq!(loaded.alternates.len(), 1);

    let ttl = TtlPolicy::default();
    assert!(AvailabilityCache::is_offer_fresh(&loaded.offers[0], t_fresh, &ttl));
    assert!(!AvailabilityCache::is_offer_fresh(&loaded.offers[0], t_stale, &ttl));
    // Stale facts remain in cache and are never deleted silently.
    assert!(cache.get_availability("Yageo", "RC0603FR-07330RL").unwrap().is_some());

    // Snapshot export/import round-trip
    let snap = cache.export_snapshot().expect("export");
    let mut cache2 = AvailabilityCache::open_in_memory().expect("open 2");
    let imported = cache2.import_snapshot(&snap).expect("import");
    assert_eq!(imported, 1);
    assert!(cache2.get_availability("Yageo", "RC0603FR-07330RL").unwrap().is_some());
}

#[test]
fn ecb_xml_parse_cache_and_zar_conversion() {
    let rates = parse_ecb_xml(SAMPLE_ECB_XML).expect("parse ecb xml");
    assert_eq!(rates.date, "2026-12-30");
    let usd = Money::new(2_000_000, Currency::usd()); // $2.00
    let zar = rates.convert(&usd, &Currency::zar()).expect("convert to ZAR");
    assert_eq!(zar, Money::new(36_000_000, Currency::zar())); // R36.00

    let mut cache = AvailabilityCache::open_in_memory().unwrap();
    let now = Timestamp::from_str("2026-12-30T10:00:00Z").unwrap();
    cache.store_fx_rates(&rates, now).expect("store fx");
    let (loaded, fetched_at) = cache.latest_fx_rates().expect("load fx").expect("present");
    assert_eq!(loaded.date, "2026-12-30");
    assert_eq!(fetched_at, now);
    assert_eq!(loaded.convert(&usd, &Currency::zar()).unwrap(), zar);
}

#[test]
fn manual_import_csv_json_and_toml_snapshots() {
    let ts = Timestamp::from_str("2026-12-30T09:00:00Z").unwrap();

    let csv = concat!(
        "manufacturer,mpn,supplier,sku,stock,moq,currency,breaks,lifecycle\n",
        "Yageo,RC0603FR-07330RL,communica,RES-330,250,1,ZAR,1:0.50;10:0.35;100:0.20,active\n",
        "Espressif,ESP32-C3-MINI-1-N4,communica,ESP-C3,12,1,ZAR,1:65.00,active\n",
    );
    let from_csv = import_offers_from_str(csv, ImportFormat::Csv, None, "communica.csv", ts).expect("import csv");
    assert_eq!(from_csv.len(), 2);
    let r1 = from_csv.iter().find(|p| p.mpn == "RC0603FR-07330RL").unwrap();
    assert_eq!(r1.offers[0].breaks.len(), 3);
    assert_eq!(
        r1.offers[0].unit_price_for_qty(10),
        Some(&Money::new(350_000, Currency::zar()))
    );

    let json = r#"[
      {"manufacturer":"Kingbright","mpn":"APT1608EC","supplier":"lcsc","sku":"C2286","stock":5000,"currency":"USD","breaks":[{"quantity":1,"unit_price":"0.02"},{"quantity":100,"unit_price":"0.01"}]}
    ]"#;
    let from_json = import_offers_from_str(json, ImportFormat::Json, None, "lcsc.json", ts).expect("import json");
    assert_eq!(from_json.len(), 1);
    assert_eq!(from_json[0].offers[0].breaks.len(), 2);

    let toml_src = r#"
[[offers]]
manufacturer = "Bourns"
mpn = "PTV09A-4020F-B103"
supplier = "mouser"
sku = "652-PTV09A-4020FB103"
stock = 400
currency = "USD"
[[offers.breaks]]
quantity = 1
unit_price = "1.10"
"#;
    let from_toml = import_offers_from_str(toml_src, ImportFormat::Toml, None, "mouser.toml", ts).expect("import toml");
    assert_eq!(from_toml.len(), 1);
    assert_eq!(from_toml[0].offers[0].supplier, "mouser");
}

#[test]
fn hand_bom_round_trip_and_survives_newer_import_offline() {
    let tmp = std::env::temp_dir().join(format!("slabvolt_hand_bom_{}.toml", std::process::id()));
    let t_hand = Timestamp::from_str("2026-12-29T08:00:00Z").unwrap();
    let t_import = Timestamp::from_str("2026-12-30T09:00:00Z").unwrap();
    let now = Timestamp::from_str("2026-12-30T10:00:00Z").unwrap();

    let mut hand = import_hand_bom_csv(
        "References,Manufacturer,MPN,Quantity,Supplier,SKU,URL,UnitPriceZAR,ExtPriceZAR\nR1,Yageo,RC0603FR-07330RL,1,communica,RES-330,,1.20,1.20\n",
        t_hand,
    )
    .expect("import hand csv");
    hand.extras.push(HandExtraLine {
        references: vec!["ENC1".to_owned()],
        description: "ABS Enclosure".to_owned(),
        manufacturer: None,
        mpn: None,
        quantity: 1,
        supplier: Some("communica".to_owned()),
        sku: Some("ENC-01".to_owned()),
        url: None,
        unit_price: Some(Money::parse("R85.00", Currency::zar()).unwrap()),
        note: None,
        entered_at: t_hand,
    });
    save_hand_bom(&tmp, &hand).expect("save hand bom");
    let loaded_hand = load_hand_bom(&tmp).expect("load hand bom");
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(loaded_hand, hand);

    // Import a newer quote for R1 into SQLite cache; hand entry must still win!
    let mut cache = AvailabilityCache::open_in_memory().unwrap();
    let newer = import_offers_from_str(
        "manufacturer,mpn,supplier,sku,stock,currency,unit_price\nYageo,RC0603FR-07330RL,lcsc,C23138,50000,ZAR,0.05\n",
        ImportFormat::Csv,
        None,
        "newer.csv",
        t_import,
    )
    .unwrap();
    for p in &newer {
        cache.upsert_availability(p).unwrap();
    }

    let bom = Bom {
        title: Some("test".to_owned()),
        supplies: Vec::new(),
        lines: vec![BomLine {
            references: vec!["R1".to_owned()],
            part_id: "generic.resistor".to_owned(),
            mpn: "RC0603FR-07330RL".to_owned(),
            manufacturer: "Yageo".to_owned(),
            value: "330".to_owned(),
            footprint: None,
            lcsc: None,
            quantity: 1,
            supplier: None,
            sku: None,
            url: None,
            unit_price_zar_cents: None,
        }],
    };
    let map = cache
        .get_many(&[("Yageo".to_owned(), "RC0603FR-07330RL".to_owned())])
        .unwrap();
    let policy = AvailabilityPolicy::new(now);
    let resolved = resolve_bom_availability(&bom, &map, Some(&loaded_hand), None, &policy);
    assert_eq!(resolved.lines.len(), 2);
    assert_eq!(resolved.lines[0].supplier.as_deref(), Some("communica"));
    assert_eq!(
        resolved.lines[0].ext_price,
        Some(Money::new(1_200_000, Currency::zar()))
    );
    assert!(matches!(resolved.lines[0].freshness, Freshness::HandEntered { .. }));
    assert_eq!(resolved.lines[1].references, vec!["ENC1".to_owned()]);
}

#[test]
fn dataset_validator_checks_availability_toml_files() {
    let dir = std::env::temp_dir().join(format!("slabvolt_avail_ds_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("rc0603-330r.toml"),
        concat!(
            "manufacturer = \"Yageo\"\n",
            "mpn = \"RC0603FR-07330RL\"\n",
            "part_id = \"generic.resistor\"\n",
            "lifecycle = \"active\"\n",
            "[[alternates]]\n",
            "manufacturer = \"Vishay\"\n",
            "mpn = \"CRCW0603330RFKEA\"\n",
            "kind = \"drop_in\"\n",
            "note = \"1% 0603\"\n",
        ),
    )
    .unwrap();
    let count = validate_availability_dir(&dir).expect("valid dataset");
    assert_eq!(count, 1);
    let _ = std::fs::remove_dir_all(&dir);
}
