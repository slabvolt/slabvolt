// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Local SQLite cache for parts availability offers, lifecycle facts,
//! alternates, and ECB FX rates.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use slabvolt_bom::availability::{
    AltKind, Alternate, Currency, Fact, FxRates, Lifecycle, PartAvailability, PriceBreak, Source, SupplierOffer,
    Timestamp, TtlPolicy, part_key,
};

use crate::SupplierError;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS offers (
    manufacturer_key TEXT NOT NULL,
    mpn_key TEXT NOT NULL,
    manufacturer TEXT NOT NULL,
    mpn TEXT NOT NULL,
    part_id TEXT,
    supplier TEXT NOT NULL,
    sku TEXT NOT NULL,
    url TEXT,
    stock INTEGER,
    moq INTEGER,
    multiple INTEGER,
    lead_time_days INTEGER,
    packaging TEXT,
    breaks_json TEXT NOT NULL,
    fetched_at INTEGER NOT NULL,
    source_json TEXT NOT NULL,
    PRIMARY KEY (manufacturer_key, mpn_key, supplier, sku)
);
CREATE INDEX IF NOT EXISTS idx_offers_part ON offers (manufacturer_key, mpn_key);

CREATE TABLE IF NOT EXISTS lifecycle (
    manufacturer_key TEXT NOT NULL,
    mpn_key TEXT NOT NULL,
    manufacturer TEXT NOT NULL,
    mpn TEXT NOT NULL,
    part_id TEXT,
    source_key TEXT NOT NULL,
    lifecycle TEXT NOT NULL,
    fetched_at INTEGER NOT NULL,
    source_json TEXT NOT NULL,
    PRIMARY KEY (manufacturer_key, mpn_key, source_key)
);
CREATE INDEX IF NOT EXISTS idx_lifecycle_part ON lifecycle (manufacturer_key, mpn_key);

CREATE TABLE IF NOT EXISTS alternates (
    manufacturer_key TEXT NOT NULL,
    mpn_key TEXT NOT NULL,
    manufacturer TEXT NOT NULL,
    mpn TEXT NOT NULL,
    part_id TEXT,
    alt_manufacturer TEXT NOT NULL,
    alt_mpn TEXT NOT NULL,
    alt_part_id TEXT,
    kind TEXT NOT NULL,
    note TEXT,
    source_json TEXT NOT NULL,
    PRIMARY KEY (manufacturer_key, mpn_key, alt_manufacturer, alt_mpn)
);
CREATE INDEX IF NOT EXISTS idx_alternates_part ON alternates (manufacturer_key, mpn_key);

CREATE TABLE IF NOT EXISTS fx_rates (
    date TEXT NOT NULL,
    currency TEXT NOT NULL,
    rate REAL NOT NULL,
    fetched_at INTEGER NOT NULL,
    PRIMARY KEY (date, currency)
);
CREATE INDEX IF NOT EXISTS idx_fx_rates_date ON fx_rates (date DESC);
"#;

/// Portable snapshot of the local SQLite cache (for moving between machines).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CacheSnapshot {
    /// Cached part availability records in deterministic key order.
    pub parts: Vec<PartAvailability>,
    /// Latest cached FX rates and their fetch timestamp, if any.
    pub fx: Option<(FxRates, Timestamp)>,
}

/// Local SQLite-backed parts availability cache.
#[derive(Debug)]
pub struct AvailabilityCache {
    conn: Connection,
}

impl AvailabilityCache {
    /// Open (or create) the SQLite cache at `path`.
    ///
    /// # Errors
    /// Returns [`SupplierError`] if parent directories or SQLite cannot be initialised.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, SupplierError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "busy_timeout", 5_000i64)?;
        conn.execute_batch(SCHEMA_SQL)?;
        Ok(Self { conn })
    }

    /// Open an ephemeral in-memory SQLite cache (useful for tests).
    ///
    /// # Errors
    /// Returns [`SupplierError`] if SQLite fails to initialise.
    pub fn open_in_memory() -> Result<Self, SupplierError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA_SQL)?;
        Ok(Self { conn })
    }

    /// Default platform path for `availability.sqlite`.
    #[must_use]
    pub fn default_path() -> PathBuf {
        if let Ok(dir) = std::env::var("SLABVOLT_CACHE_DIR")
            && !dir.trim().is_empty()
        {
            return PathBuf::from(dir).join("availability.sqlite");
        }
        #[cfg(target_os = "windows")]
        {
            if let Ok(local) = std::env::var("LOCALAPPDATA") {
                return PathBuf::from(local).join("Slabvolt").join("availability.sqlite");
            }
        }
        #[cfg(target_os = "macos")]
        {
            if let Ok(home) = std::env::var("HOME") {
                return PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("Slabvolt")
                    .join("availability.sqlite");
            }
        }
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("slabvolt").join("availability.sqlite");
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("slabvolt")
                .join("availability.sqlite");
        }
        PathBuf::from("availability.sqlite")
    }

    /// True if `offer` is within the stock/price TTL at `now`.
    #[must_use]
    pub fn is_offer_fresh(offer: &SupplierOffer, now: Timestamp, ttl: &TtlPolicy) -> bool {
        offer.fetched_at.age_secs(now) <= ttl.stock_and_price_secs
    }

    /// True if `fact` is within the lifecycle/alternates TTL at `now`.
    #[must_use]
    pub fn is_lifecycle_fresh(fact: &Fact<Lifecycle>, now: Timestamp, ttl: &TtlPolicy) -> bool {
        fact.fetched_at.age_secs(now) <= ttl.lifecycle_and_alternates_secs
    }

    /// Atomically upsert all offers, lifecycle facts and alternates for one part.
    ///
    /// # Errors
    /// Returns [`SupplierError`] on SQLite or serialization failure.
    pub fn upsert_availability(&mut self, avail: &PartAvailability) -> Result<(), SupplierError> {
        let (mfr_key, mpn_key) = part_key(&avail.manufacturer, &avail.mpn);
        let tx = self.conn.transaction()?;

        for offer in &avail.offers {
            let breaks_json = serde_json::to_string(&offer.breaks)?;
            let source_json = serde_json::to_string(&offer.source)?;
            tx.execute(
                "INSERT INTO offers (manufacturer_key, mpn_key, manufacturer, mpn, part_id, supplier, sku, url, stock, moq, multiple, lead_time_days, packaging, breaks_json, fetched_at, source_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16) ON CONFLICT(manufacturer_key, mpn_key, supplier, sku) DO UPDATE SET manufacturer=excluded.manufacturer, mpn=excluded.mpn, part_id=COALESCE(excluded.part_id, offers.part_id), url=excluded.url, stock=excluded.stock, moq=excluded.moq, multiple=excluded.multiple, lead_time_days=excluded.lead_time_days, packaging=excluded.packaging, breaks_json=excluded.breaks_json, fetched_at=excluded.fetched_at, source_json=excluded.source_json",
                params![
                    mfr_key,
                    mpn_key,
                    avail.manufacturer,
                    avail.mpn,
                    avail.part_id,
                    offer.supplier,
                    offer.sku,
                    offer.url,
                    offer.stock.map(|s| s as i64),
                    offer.moq.map(i64::from),
                    offer.multiple.map(i64::from),
                    offer.lead_time_days.map(i64::from),
                    offer.packaging,
                    breaks_json,
                    offer.fetched_at.unix_secs(),
                    source_json,
                ],
            )?;
        }

        for lc in &avail.lifecycle {
            let source_key = lc.source.key();
            let lifecycle_json = serde_json::to_string(&lc.value)?;
            let source_json = serde_json::to_string(&lc.source)?;
            tx.execute(
                "INSERT INTO lifecycle (manufacturer_key, mpn_key, manufacturer, mpn, part_id, source_key, lifecycle, fetched_at, source_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) ON CONFLICT(manufacturer_key, mpn_key, source_key) DO UPDATE SET manufacturer=excluded.manufacturer, mpn=excluded.mpn, part_id=COALESCE(excluded.part_id, lifecycle.part_id), lifecycle=excluded.lifecycle, fetched_at=excluded.fetched_at, source_json=excluded.source_json",
                params![
                    mfr_key,
                    mpn_key,
                    avail.manufacturer,
                    avail.mpn,
                    avail.part_id,
                    source_key,
                    lifecycle_json,
                    lc.fetched_at.unix_secs(),
                    source_json,
                ],
            )?;
        }

        for alt in &avail.alternates {
            let kind_json = serde_json::to_string(&alt.kind)?;
            let source_json = serde_json::to_string(&alt.source)?;
            tx.execute(
                "INSERT INTO alternates (manufacturer_key, mpn_key, manufacturer, mpn, part_id, alt_manufacturer, alt_mpn, alt_part_id, kind, note, source_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) ON CONFLICT(manufacturer_key, mpn_key, alt_manufacturer, alt_mpn) DO UPDATE SET part_id=COALESCE(excluded.part_id, alternates.part_id), alt_part_id=excluded.alt_part_id, kind=excluded.kind, note=excluded.note, source_json=excluded.source_json",
                params![
                    mfr_key,
                    mpn_key,
                    avail.manufacturer,
                    avail.mpn,
                    avail.part_id,
                    alt.manufacturer,
                    alt.mpn,
                    alt.part_id,
                    kind_json,
                    alt.note,
                    source_json,
                ],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    /// Fetch all cached availability facts for `(manufacturer, mpn)` (case-insensitive).
    ///
    /// # Errors
    /// Returns [`SupplierError`] on SQLite or JSON deserialization failure.
    pub fn get_availability(&self, manufacturer: &str, mpn: &str) -> Result<Option<PartAvailability>, SupplierError> {
        let (mfr_key, mpn_key) = part_key(manufacturer, mpn);
        self.get_by_key(&mfr_key, &mpn_key)
    }

    fn get_by_key(&self, mfr_key: &str, mpn_key: &str) -> Result<Option<PartAvailability>, SupplierError> {
        let mut orig_mfr: Option<String> = None;
        let mut orig_mpn: Option<String> = None;
        let mut part_id: Option<String> = None;
        let mut offers = Vec::new();

        {
            let mut stmt = self.conn.prepare(
                "SELECT manufacturer, mpn, part_id, supplier, sku, url, stock, moq, multiple, lead_time_days, packaging, breaks_json, fetched_at, source_json FROM offers WHERE manufacturer_key = ?1 AND mpn_key = ?2 ORDER BY supplier, sku",
            )?;
            let rows = stmt.query_map(params![mfr_key, mpn_key], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<i64>>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                    row.get::<_, Option<i64>>(8)?,
                    row.get::<_, Option<i64>>(9)?,
                    row.get::<_, Option<String>>(10)?,
                    row.get::<_, String>(11)?,
                    row.get::<_, i64>(12)?,
                    row.get::<_, String>(13)?,
                ))
            })?;
            for row in rows {
                let (mfr, mpn, pid, supplier, sku, url, stock, moq, multiple, lead, pkg, breaks_j, fetched, src_j) =
                    row?;
                orig_mfr.get_or_insert(mfr);
                orig_mpn.get_or_insert(mpn);
                if part_id.is_none() {
                    part_id = pid;
                }
                let breaks: Vec<PriceBreak> = serde_json::from_str(&breaks_j)?;
                let source: Source = serde_json::from_str(&src_j)?;
                offers.push(SupplierOffer {
                    supplier,
                    sku,
                    url,
                    stock: stock.and_then(|v| u64::try_from(v).ok()),
                    moq: moq.and_then(|v| u32::try_from(v).ok()),
                    multiple: multiple.and_then(|v| u32::try_from(v).ok()),
                    lead_time_days: lead.and_then(|v| u32::try_from(v).ok()),
                    packaging: pkg,
                    breaks,
                    fetched_at: Timestamp::from_unix_secs(fetched),
                    source,
                });
            }
        }

        let mut lifecycle = Vec::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT manufacturer, mpn, part_id, lifecycle, fetched_at, source_json FROM lifecycle WHERE manufacturer_key = ?1 AND mpn_key = ?2 ORDER BY source_key",
            )?;
            let rows = stmt.query_map(params![mfr_key, mpn_key], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })?;
            for row in rows {
                let (mfr, mpn, pid, lc_j, fetched, src_j) = row?;
                orig_mfr.get_or_insert(mfr);
                orig_mpn.get_or_insert(mpn);
                if part_id.is_none() {
                    part_id = pid;
                }
                let value: Lifecycle = serde_json::from_str(&lc_j)?;
                let source: Source = serde_json::from_str(&src_j)?;
                lifecycle.push(Fact {
                    value,
                    fetched_at: Timestamp::from_unix_secs(fetched),
                    source,
                });
            }
        }

        let mut alternates = Vec::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT manufacturer, mpn, part_id, alt_manufacturer, alt_mpn, alt_part_id, kind, note, source_json FROM alternates WHERE manufacturer_key = ?1 AND mpn_key = ?2 ORDER BY alt_manufacturer, alt_mpn",
            )?;
            let rows = stmt.query_map(params![mfr_key, mpn_key], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, String>(8)?,
                ))
            })?;
            for row in rows {
                let (mfr, mpn, pid, alt_mfr, alt_mpn, alt_pid, kind_j, note, src_j) = row?;
                orig_mfr.get_or_insert(mfr);
                orig_mpn.get_or_insert(mpn);
                if part_id.is_none() {
                    part_id = pid;
                }
                let kind: AltKind = serde_json::from_str(&kind_j)?;
                let source: Source = serde_json::from_str(&src_j)?;
                alternates.push(Alternate {
                    manufacturer: alt_mfr,
                    mpn: alt_mpn,
                    part_id: alt_pid,
                    kind,
                    note,
                    source,
                });
            }
        }

        if offers.is_empty() && lifecycle.is_empty() && alternates.is_empty() {
            return Ok(None);
        }

        Ok(Some(PartAvailability {
            manufacturer: orig_mfr.unwrap_or_else(|| mfr_key.to_owned()),
            mpn: orig_mpn.unwrap_or_else(|| mpn_key.to_owned()),
            part_id,
            lifecycle,
            offers,
            alternates,
        }))
    }

    /// Batch lookup for a slice of `(manufacturer, mpn)` pairs, keyed by normalised `part_key`.
    ///
    /// # Errors
    /// Returns [`SupplierError`] on SQLite or deserialization failure.
    pub fn get_many(
        &self,
        keys: &[(String, String)],
    ) -> Result<BTreeMap<(String, String), PartAvailability>, SupplierError> {
        let mut out = BTreeMap::new();
        for (mfr, mpn) in keys {
            let k = part_key(mfr, mpn);
            if out.contains_key(&k) {
                continue;
            }
            if let Some(avail) = self.get_by_key(&k.0, &k.1)? {
                out.insert(k, avail);
            }
        }
        Ok(out)
    }

    /// Store a daily ECB FX rate table in the cache.
    ///
    /// # Errors
    /// Returns [`SupplierError`] on SQLite failure.
    pub fn store_fx_rates(&mut self, rates: &FxRates, fetched_at: Timestamp) -> Result<(), SupplierError> {
        let tx = self.conn.transaction()?;
        for (cur, rate) in &rates.rates {
            tx.execute(
                "INSERT INTO fx_rates (date, currency, rate, fetched_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(date, currency) DO UPDATE SET rate=excluded.rate, fetched_at=excluded.fetched_at",
                params![rates.date, cur.as_str(), rate, fetched_at.unix_secs()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Return the most recent cached FX rate table and when it was fetched.
    ///
    /// # Errors
    /// Returns [`SupplierError`] on SQLite failure.
    pub fn latest_fx_rates(&self) -> Result<Option<(FxRates, Timestamp)>, SupplierError> {
        let latest_date: Option<String> = self
            .conn
            .query_row("SELECT date FROM fx_rates ORDER BY date DESC LIMIT 1", [], |r| r.get(0))
            .optional()?;
        let Some(date) = latest_date else {
            return Ok(None);
        };
        let mut rates = FxRates::new(&date);
        let mut fetched_secs = 0i64;
        let mut stmt = self
            .conn
            .prepare("SELECT currency, rate, fetched_at FROM fx_rates WHERE date = ?1 ORDER BY currency")?;
        let rows = stmt.query_map(params![date], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?, r.get::<_, i64>(2)?))
        })?;
        for row in rows {
            let (cur_s, rate, fetched) = row?;
            if let Ok(cur) = Currency::try_new(&cur_s) {
                rates.insert(cur, rate);
            }
            if fetched > fetched_secs {
                fetched_secs = fetched;
            }
        }
        Ok(Some((rates, Timestamp::from_unix_secs(fetched_secs))))
    }

    /// Export all cached parts and latest FX rates to a portable [`CacheSnapshot`].
    ///
    /// # Errors
    /// Returns [`SupplierError`] on SQLite or deserialization failure.
    pub fn export_snapshot(&self) -> Result<CacheSnapshot, SupplierError> {
        let mut keys = BTreeSet::new();
        for table in ["offers", "lifecycle", "alternates"] {
            let sql = format!("SELECT DISTINCT manufacturer_key, mpn_key FROM {table}");
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                keys.insert(row?);
            }
        }
        let mut parts = Vec::with_capacity(keys.len());
        for (mfr_k, mpn_k) in keys {
            if let Some(avail) = self.get_by_key(&mfr_k, &mpn_k)? {
                parts.push(avail);
            }
        }
        let fx = self.latest_fx_rates()?;
        Ok(CacheSnapshot { parts, fx })
    }

    /// Import a [`CacheSnapshot`], returning the number of parts upserted.
    ///
    /// # Errors
    /// Returns [`SupplierError`] on SQLite or serialization failure.
    pub fn import_snapshot(&mut self, snapshot: &CacheSnapshot) -> Result<usize, SupplierError> {
        for part in &snapshot.parts {
            self.upsert_availability(part)?;
        }
        if let Some((rates, fetched_at)) = &snapshot.fx {
            self.store_fx_rates(rates, *fetched_at)?;
        }
        Ok(snapshot.parts.len())
    }
}
