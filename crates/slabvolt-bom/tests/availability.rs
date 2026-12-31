// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Integration tests for parts availability data model and BOM resolution.

use std::collections::BTreeMap;
use std::str::FromStr;

use slabvolt_bom::availability::{
    AltKind, Alternate, AvailabilityPolicy, AvailabilityWarning, Currency, Fact, Freshness, FxError, FxRates, HandBom,
    HandExtraLine, HandOverride, Lifecycle, Money, PartAvailability, PriceBreak, Source, SupplierOffer, Timestamp,
    TtlPolicy, resolve_bom_availability,
};
use slabvolt_bom::{Bom, BomLine};

fn sample_bom() -> Bom {
    Bom {
        title: Some("dimmer".to_owned()),
        supplies: Vec::new(),
        lines: vec![
            BomLine {
                references: vec!["R1".to_owned()],
                part_id: "generic.resistor".to_owned(),
                mpn: "RC0603FR-07330RL".to_owned(),
                manufacturer: "Yageo".to_owned(),
                value: "330".to_owned(),
                footprint: Some("Resistor_SMD:R_0603_1608Metric".to_owned()),
                lcsc: Some("C23138".to_owned()),
                quantity: 1,
                supplier: Some("lcsc".to_owned()),
                sku: Some("C23138".to_owned()),
                url: Some("https://www.lcsc.com/product-detail/C23138.html".to_owned()),
                unit_price_zar_cents: Some(5),
            },
            BomLine {
                references: vec!["U1".to_owned()],
                part_id: "espressif.esp32-c3".to_owned(),
                mpn: "ESP32-C3-MINI-1-N4".to_owned(),
                manufacturer: "Espressif".to_owned(),
                value: "ESP32-C3-MINI-1-N4".to_owned(),
                footprint: None,
                lcsc: Some("C2934560".to_owned()),
                quantity: 1,
                supplier: Some("lcsc".to_owned()),
                sku: Some("C2934560".to_owned()),
                url: None,
                unit_price_zar_cents: Some(4500),
            },
        ],
    }
}

#[test]
fn money_sub_cent_precision_and_parsing() {
    let sub_cent = Money::new(2_500, Currency::usd()); // $0.0025
    assert_eq!(sub_cent.micros, 2_500);
    assert_eq!(
        sub_cent.checked_mul_qty(100),
        Some(Money::new(250_000, Currency::usd()))
    ); // $0.25
    assert_eq!(sub_cent.checked_mul_qty(100).unwrap().to_cents_rounded(), 25);

    let zar = Money::parse("R12.50", Currency::zar()).expect("parse ZAR");
    assert_eq!(zar, Money::new(12_500_000, Currency::zar()));
    assert_eq!(zar.format_display(), "R12.50");

    let usd = Money::parse("$0.0025", Currency::zar()).expect("parse USD");
    assert_eq!(usd, Money::new(2_500, Currency::usd()));
    assert_eq!(usd.format_display(), "$0.0025");
}

#[test]
fn timestamp_iso8601_round_trip_and_age() {
    let ts = Timestamp::from_str("2026-12-30T10:00:00Z").expect("parse iso8601");
    assert_eq!(ts.to_iso8601(), "2026-12-30T10:00:00Z");

    let date_only = Timestamp::from_str("2026-12-29").expect("parse date");
    assert_eq!(date_only.to_iso8601(), "2026-12-29T00:00:00Z");

    let later = Timestamp::from_str("2026-12-31T10:00:00Z").expect("parse later");
    assert_eq!(ts.age_secs(later), 86_400);
}

#[test]
fn lifecycle_most_severe_wins_when_providers_disagree() {
    assert_eq!(
        Lifecycle::most_severe(Lifecycle::Active, Lifecycle::Nrnd),
        Lifecycle::Nrnd
    );
    assert_eq!(Lifecycle::most_severe(Lifecycle::Nrnd, Lifecycle::Eol), Lifecycle::Eol);
    assert_eq!(
        Lifecycle::most_severe(Lifecycle::Eol, Lifecycle::Obsolete),
        Lifecycle::Obsolete
    );
    assert!(Lifecycle::Obsolete.is_critical());
    assert!(Lifecycle::Nrnd.is_warning());
    assert!(!Lifecycle::Nrnd.is_critical());
}

#[test]
fn offer_price_breaks_moq_and_multiple() {
    let ts = Timestamp::from_str("2026-12-30T08:00:00Z").unwrap();
    let offer = SupplierOffer {
        supplier: "lcsc".to_owned(),
        sku: "C23138".to_owned(),
        url: None,
        stock: Some(5000),
        moq: Some(10),
        multiple: Some(5),
        lead_time_days: Some(3),
        packaging: Some("cut tape".to_owned()),
        breaks: vec![
            PriceBreak {
                quantity: 1,
                unit_price: Money::new(50_000, Currency::zar()),
            },
            PriceBreak {
                quantity: 10,
                unit_price: Money::new(20_000, Currency::zar()),
            },
            PriceBreak {
                quantity: 100,
                unit_price: Money::new(10_000, Currency::zar()),
            },
        ],
        fetched_at: ts,
        source: Source::ManualImport {
            file: "quote.csv".to_owned(),
            imported_at: ts,
        },
    };

    // Needed 3 -> MOQ 10 -> uses 10-break (R0.02 each) -> extended R0.20
    assert_eq!(offer.effective_order_qty(3), 10);
    assert_eq!(offer.unit_price_for_qty(10), Some(&Money::new(20_000, Currency::zar())));
    assert_eq!(
        offer.extended_price_for_qty(3),
        Some(Money::new(200_000, Currency::zar()))
    );

    // Needed 12 -> rounded up to multiple of 5 -> 15 -> 10-break -> R0.30
    assert_eq!(offer.effective_order_qty(12), 15);
    assert_eq!(
        offer.extended_price_for_qty(12),
        Some(Money::new(300_000, Currency::zar()))
    );

    // Needed 100 -> 100-break (R0.01 each) -> R1.00
    assert_eq!(
        offer.extended_price_for_qty(100),
        Some(Money::new(1_000_000, Currency::zar()))
    );
}

#[test]
fn fx_rates_converts_via_eur_and_keeps_direct_zar_unchanged() {
    let mut rates = FxRates::new("2026-12-30");
    rates.insert(Currency::usd(), 1.10);
    rates.insert(Currency::zar(), 19.80); // 1 USD = 18.00 ZAR

    // Direct ZAR is untouched
    let zar = Money::new(1_250_000, Currency::zar());
    assert_eq!(rates.convert(&zar, &Currency::zar()).unwrap(), zar);

    // $1.00 -> R18.00
    let usd = Money::new(1_000_000, Currency::usd());
    assert_eq!(
        rates.convert(&usd, &Currency::zar()).unwrap(),
        Money::new(18_000_000, Currency::zar())
    );

    // Missing currency returns Err
    let gbp = Money::new(1_000_000, Currency::gbp());
    assert!(matches!(
        rates.convert(&gbp, &Currency::zar()),
        Err(FxError::MissingRate(_))
    ));
}

#[test]
fn resolve_bom_picks_best_in_stock_offer_flags_stale_and_lifecycle_and_respects_hand_entries() {
    let now = Timestamp::from_str("2026-12-30T12:00:00Z").unwrap();
    let fresh_ts = Timestamp::from_str("2026-12-30T10:00:00Z").unwrap();
    let stale_ts = Timestamp::from_str("2026-12-27T12:00:00Z").unwrap(); // 72h old > 24h TTL

    let mut fx = FxRates::new("2026-12-30");
    fx.insert(Currency::usd(), 1.10);
    fx.insert(Currency::zar(), 19.80); // 1 USD = 18 ZAR

    let mut avail_map: BTreeMap<(String, String), PartAvailability> = BTreeMap::new();

    // R1: two cached offers (LCSC cheap in USD, Communica in ZAR), plus a hand override that must win!
    avail_map.insert(
        ("yageo".to_owned(), "rc0603fr-07330rl".to_owned()),
        PartAvailability {
            manufacturer: "Yageo".to_owned(),
            mpn: "RC0603FR-07330RL".to_owned(),
            part_id: Some("generic.resistor".to_owned()),
            lifecycle: vec![Fact {
                value: Lifecycle::Active,
                fetched_at: fresh_ts,
                source: Source::Dataset { path: None },
            }],
            offers: vec![SupplierOffer {
                supplier: "lcsc".to_owned(),
                sku: "C23138".to_owned(),
                url: None,
                stock: Some(10_000),
                moq: Some(1),
                multiple: Some(1),
                lead_time_days: Some(5),
                packaging: None,
                breaks: vec![PriceBreak {
                    quantity: 1,
                    unit_price: Money::new(5_000, Currency::usd()), // $0.005 = R0.09
                }],
                fetched_at: fresh_ts,
                source: Source::ManualImport {
                    file: "lcsc.csv".to_owned(),
                    imported_at: fresh_ts,
                },
            }],
            alternates: vec![],
        },
    );

    // U1: stale offer + NRND/EOL disagreement + alternate
    avail_map.insert(
        ("espressif".to_owned(), "esp32-c3-mini-1-n4".to_owned()),
        PartAvailability {
            manufacturer: "Espressif".to_owned(),
            mpn: "ESP32-C3-MINI-1-N4".to_owned(),
            part_id: Some("espressif.esp32-c3".to_owned()),
            lifecycle: vec![
                Fact {
                    value: Lifecycle::Nrnd,
                    fetched_at: fresh_ts,
                    source: Source::ManualImport {
                        file: "a.csv".to_owned(),
                        imported_at: fresh_ts,
                    },
                },
                Fact {
                    value: Lifecycle::Eol,
                    fetched_at: fresh_ts,
                    source: Source::ManualImport {
                        file: "b.csv".to_owned(),
                        imported_at: fresh_ts,
                    },
                },
            ],
            offers: vec![SupplierOffer {
                supplier: "mouser".to_owned(),
                sku: "356-ESP32C3MINI1N4".to_owned(),
                url: Some("https://mouser.example/u1".to_owned()),
                stock: Some(50),
                moq: Some(1),
                multiple: Some(1),
                lead_time_days: Some(7),
                packaging: None,
                breaks: vec![PriceBreak {
                    quantity: 1,
                    unit_price: Money::new(2_500_000, Currency::usd()), // $2.50 = R45.00
                }],
                fetched_at: stale_ts,
                source: Source::ManualImport {
                    file: "mouser.csv".to_owned(),
                    imported_at: stale_ts,
                },
            }],
            alternates: vec![Alternate {
                manufacturer: "Espressif".to_owned(),
                mpn: "ESP32-C3-MINI-1U-N4".to_owned(),
                part_id: None,
                kind: AltKind::Functional,
                note: Some("External antenna connector".to_owned()),
                source: Source::Dataset { path: None },
            }],
        },
    );

    let mut hand = HandBom::default();
    hand.overrides.insert(
        "R1".to_owned(),
        HandOverride {
            supplier: Some("communica".to_owned()),
            sku: Some("RES-330".to_owned()),
            url: None,
            unit_price: Some(Money::new(1_200_000, Currency::zar())), // R1.20
            note: Some("Shelf price".to_owned()),
            do_not_fit: false,
            already_have: false,
            entered_at: fresh_ts,
        },
    );
    hand.extras.push(HandExtraLine {
        references: vec!["ENC1".to_owned()],
        description: "Hammond 1591B enclosure".to_owned(),
        manufacturer: Some("Hammond".to_owned()),
        mpn: Some("1591BSBK".to_owned()),
        quantity: 1,
        supplier: Some("communica".to_owned()),
        sku: Some("HAM-1591B".to_owned()),
        url: None,
        unit_price: Some(Money::new(120_000_000, Currency::zar())), // R120.00
        note: None,
        entered_at: fresh_ts,
    });

    let policy = AvailabilityPolicy {
        build_qty: 1,
        display_currency: Currency::zar(),
        preferred_suppliers: vec!["communica".to_owned()],
        landed_cost_factors: BTreeMap::new(),
        ttl: TtlPolicy::default(),
        now,
    };

    let resolved = resolve_bom_availability(&sample_bom(), &avail_map, Some(&hand), Some(&fx), &policy);
    assert_eq!(resolved.lines.len(), 3); // R1, U1, ENC1

    // R1 uses hand-entered Communica R1.20 (never overwritten by LCSC import)
    let r1 = &resolved.lines[0];
    assert!(r1.hand_entered);
    assert_eq!(r1.supplier.as_deref(), Some("communica"));
    assert_eq!(r1.ext_price, Some(Money::new(1_200_000, Currency::zar())));
    assert!(matches!(r1.freshness, Freshness::HandEntered { .. }));

    // U1 uses Mouser $2.50 -> R45.00, flagged stale and EOL (most severe of NRND vs EOL)
    let u1 = &resolved.lines[1];
    assert_eq!(u1.ext_price, Some(Money::new(45_000_000, Currency::zar())));
    assert_eq!(u1.lifecycle, Lifecycle::Eol);
    assert!(
        u1.warnings
            .iter()
            .any(|w| matches!(w, AvailabilityWarning::StaleOffer { .. }))
    );
    assert!(
        u1.warnings
            .iter()
            .any(|w| matches!(w, AvailabilityWarning::LifecycleCritical(Lifecycle::Eol)))
    );
    assert_eq!(u1.alternates.len(), 1);

    // ENC1 extra line included
    let enc = &resolved.lines[2];
    assert_eq!(enc.references, vec!["ENC1".to_owned()]);
    assert_eq!(enc.ext_price, Some(Money::new(120_000_000, Currency::zar())));

    // Totals: R1.20 + R45.00 + R120.00 = R166.20
    assert_eq!(resolved.best_mix_total, Money::new(166_200_000, Currency::zar()));
    assert_eq!(
        resolved.totals_by_supplier.get("communica"),
        Some(&Money::new(121_200_000, Currency::zar()))
    );
    assert_eq!(
        resolved.totals_by_supplier.get("mouser"),
        Some(&Money::new(45_000_000, Currency::zar()))
    );

    // Deterministic CSV includes rate date and indicative note
    let csv = resolved.to_csv();
    assert!(csv.contains("2026-12-30"));
    assert!(csv.contains("ENC1"));
    assert!(csv.contains("communica"));
    assert!(csv.contains("EOL"));
}
