// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pure data model for parts availability, supplier offers, tiered price breaks,
//! lifecycle facts, alternates, currency conversion and BOM availability resolution.
//!
//! This module performs no I/O and compiles on `wasm32-unknown-unknown`.
//! Caching, ECB XML parsing, manual import and file persistence live in the
//! host-only `slabvolt-suppliers` crate.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{Bom, BomLine};

/// Micros per whole currency unit (10^6), allowing exact sub-cent prices.
pub const MICROS_PER_UNIT: i64 = 1_000_000;

/// Micros per cent (10^4).
pub const MICROS_PER_CENT: i64 = 10_000;

/// Default TTL for stock and price facts: 24 hours.
pub const DEFAULT_STOCK_PRICE_TTL_SECS: i64 = 24 * 3600;

/// Default TTL for lead-time facts: 7 days.
pub const DEFAULT_LEAD_TIME_TTL_SECS: i64 = 7 * 24 * 3600;

/// Default TTL for lifecycle and alternate facts: 30 days.
pub const DEFAULT_LIFECYCLE_ALT_TTL_SECS: i64 = 30 * 24 * 3600;

/// Normalise a `(manufacturer, mpn)` pair into a deterministic cache lookup key.
#[must_use]
pub fn part_key(manufacturer: &str, mpn: &str) -> (String, String) {
    (
        manufacturer.trim().to_ascii_lowercase(),
        mpn.trim().to_ascii_lowercase(),
    )
}

/// Errors parsing a currency code.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid ISO-4217 currency code '{0}' (expected 3 ASCII letters)")]
pub struct CurrencyError(pub String);

/// Three-letter uppercase ISO-4217 currency code (for example `ZAR`, `USD`, `EUR`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Currency(String);

impl Currency {
    /// Validate and construct a currency code, normalising to uppercase.
    ///
    /// # Errors
    /// Returns [`CurrencyError`] if `code` is not exactly 3 ASCII letters.
    pub fn try_new(code: &str) -> Result<Self, CurrencyError> {
        let trimmed = code.trim();
        if trimmed.len() == 3 && trimmed.bytes().all(|b| b.is_ascii_alphabetic()) {
            Ok(Self(trimmed.to_ascii_uppercase()))
        } else {
            Err(CurrencyError(code.to_owned()))
        }
    }

    /// South African Rand (`ZAR`).
    #[must_use]
    pub fn zar() -> Self {
        Self("ZAR".to_owned())
    }

    /// United States Dollar (`USD`).
    #[must_use]
    pub fn usd() -> Self {
        Self("USD".to_owned())
    }

    /// Euro (`EUR`).
    #[must_use]
    pub fn eur() -> Self {
        Self("EUR".to_owned())
    }

    /// Chinese Yuan Renminbi (`CNY`).
    #[must_use]
    pub fn cny() -> Self {
        Self("CNY".to_owned())
    }

    /// British Pound Sterling (`GBP`).
    #[must_use]
    pub fn gbp() -> Self {
        Self("GBP".to_owned())
    }

    /// The uppercase three-letter code.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for Currency {
    fn default() -> Self {
        Self::zar()
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Currency {
    type Err = CurrencyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::try_new(s)
    }
}

impl TryFrom<String> for Currency {
    type Error = CurrencyError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::try_new(&value)
    }
}

impl From<Currency> for String {
    fn from(value: Currency) -> Self {
        value.0
    }
}

/// Errors parsing a [`Money`] amount.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseMoneyError {
    /// The input string was empty or had no numeric portion.
    #[error("invalid price '{0}'")]
    InvalidFormat(String),
    /// The currency prefix or suffix was invalid.
    #[error(transparent)]
    InvalidCurrency(#[from] CurrencyError),
    /// The numeric value overflowed `i64` millionths.
    #[error("price '{0}' overflows supported range")]
    Overflow(String),
}

/// An exact monetary amount stored as integer millionths of the currency unit.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Money {
    /// Millionths of the currency unit (e.g. `1_200_000` = 1.20, `2_500` = 0.0025).
    pub micros: i64,
    /// Currency of this amount.
    pub currency: Currency,
}

impl Money {
    /// Construct a [`Money`] value from millionths and a currency.
    #[must_use]
    pub fn new(micros: i64, currency: Currency) -> Self {
        Self { micros, currency }
    }

    /// Zero in `currency`.
    #[must_use]
    pub fn zero(currency: Currency) -> Self {
        Self { micros: 0, currency }
    }

    /// Construct a [`Money`] value from whole cents (hundredths of a unit).
    #[must_use]
    pub fn from_cents(cents: i64, currency: Currency) -> Self {
        Self {
            micros: cents.saturating_mul(MICROS_PER_CENT),
            currency,
        }
    }

    /// Construct a ZAR [`Money`] value from ZAR cents (matching `part.toml` snapshots).
    #[must_use]
    pub fn from_zar_cents(cents: u64) -> Self {
        let cents_i64 = i64::try_from(cents).unwrap_or(i64::MAX / MICROS_PER_CENT);
        Self::from_cents(cents_i64, Currency::zar())
    }

    /// Round to the nearest cent (half away from zero).
    #[must_use]
    pub fn to_cents_rounded(&self) -> i64 {
        let half = MICROS_PER_CENT / 2;
        if self.micros >= 0 {
            (self.micros.saturating_add(half)) / MICROS_PER_CENT
        } else {
            (self.micros.saturating_sub(half)) / MICROS_PER_CENT
        }
    }

    /// Multiply by an order quantity, returning `None` on overflow.
    #[must_use]
    pub fn checked_mul_qty(&self, qty: u32) -> Option<Self> {
        self.micros.checked_mul(i64::from(qty)).map(|micros| Self {
            micros,
            currency: self.currency.clone(),
        })
    }

    /// Add another amount in the same currency, returning `None` on mismatch or overflow.
    #[must_use]
    pub fn checked_add(&self, other: &Self) -> Option<Self> {
        if self.currency != other.currency {
            return None;
        }
        self.micros.checked_add(other.micros).map(|micros| Self {
            micros,
            currency: self.currency.clone(),
        })
    }

    /// Apply a landed-cost multiplier (for example `1.15` for VAT), rounding to nearest micro.
    #[must_use]
    pub fn scaled(&self, factor: f64) -> Self {
        if !factor.is_finite() || factor <= 0.0 || (factor - 1.0).abs() < f64::EPSILON {
            return self.clone();
        }
        let scaled = (self.micros as f64 * factor).round();
        let micros = if scaled >= i64::MAX as f64 {
            i64::MAX
        } else if scaled <= i64::MIN as f64 {
            i64::MIN
        } else {
            scaled as i64
        };
        Self {
            micros,
            currency: self.currency.clone(),
        }
    }

    /// Parse a human-entered price such as `R12.50`, `$0.0025`, `EUR 1.25`, or `12.50`.
    ///
    /// # Errors
    /// Returns [`ParseMoneyError`] if the input cannot be parsed as a decimal price.
    pub fn parse(raw: &str, default_currency: Currency) -> Result<Self, ParseMoneyError> {
        let s = raw.trim();
        if s.is_empty() {
            return Err(ParseMoneyError::InvalidFormat(raw.to_owned()));
        }

        let (currency, num_part) = if let Some(rest) = s.strip_prefix("R") {
            if rest.starts_with(|c: char| c.is_ascii_digit() || c == '.' || c == ' ' || c == '-') {
                (Currency::zar(), rest.trim())
            } else {
                parse_prefix_currency(s, default_currency)?
            }
        } else if let Some(rest) = s.strip_prefix('$') {
            (Currency::usd(), rest.trim())
        } else if let Some(rest) = s.strip_prefix('€') {
            (Currency::eur(), rest.trim())
        } else if let Some(rest) = s.strip_prefix('£') {
            (Currency::gbp(), rest.trim())
        } else if let Some(rest) = s.strip_prefix('¥') {
            (Currency::cny(), rest.trim())
        } else {
            parse_prefix_currency(s, default_currency)?
        };

        let micros = parse_decimal_micros(num_part, raw)?;
        Ok(Self { micros, currency })
    }

    /// Format as a plain decimal string (at least 2 decimal places; up to 6 for sub-cent values).
    #[must_use]
    pub fn format_decimal(&self) -> String {
        let neg = self.micros < 0;
        let abs = self.micros.unsigned_abs();
        let whole = abs / (MICROS_PER_UNIT as u64);
        let frac = abs % (MICROS_PER_UNIT as u64);
        let sign = if neg { "-" } else { "" };
        if frac.is_multiple_of(MICROS_PER_CENT as u64) {
            let cents = frac / (MICROS_PER_CENT as u64);
            format!("{sign}{whole}.{cents:02}")
        } else {
            let frac_str = format!("{frac:06}");
            let trimmed = frac_str.trim_end_matches('0');
            format!("{sign}{whole}.{trimmed}")
        }
    }

    /// Format with currency symbol (for ZAR/USD/EUR/GBP) or ISO prefix.
    #[must_use]
    pub fn format_display(&self) -> String {
        let dec = self.format_decimal();
        match self.currency.as_str() {
            "ZAR" => format!("R{dec}"),
            "USD" => format!("${dec}"),
            "EUR" => format!("€{dec}"),
            "GBP" => format!("£{dec}"),
            code => format!("{code} {dec}"),
        }
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_display())
    }
}

fn parse_prefix_currency(s: &str, default_currency: Currency) -> Result<(Currency, &str), ParseMoneyError> {
    let parts: Vec<&str> = s.split_whitespace().collect();
    if parts.len() == 2 {
        if let Ok(cur) = Currency::try_new(parts[0]) {
            return Ok((cur, parts[1]));
        }
        if let Ok(cur) = Currency::try_new(parts[1]) {
            return Ok((cur, parts[0]));
        }
    }
    Ok((default_currency, s))
}

fn parse_decimal_micros(num_str: &str, original: &str) -> Result<i64, ParseMoneyError> {
    let cleaned = num_str.replace(',', "");
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return Err(ParseMoneyError::InvalidFormat(original.to_owned()));
    }
    let (neg, digits) = if let Some(rest) = cleaned.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = cleaned.strip_prefix('+') {
        (false, rest)
    } else {
        (false, cleaned)
    };

    let (whole_str, frac_str) = match digits.split_once('.') {
        Some((w, f)) => {
            if f.contains('.') {
                return Err(ParseMoneyError::InvalidFormat(original.to_owned()));
            }
            (w, f)
        }
        None => (digits, ""),
    };

    if (whole_str.is_empty() && frac_str.is_empty())
        || !whole_str.bytes().all(|b| b.is_ascii_digit())
        || !frac_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(ParseMoneyError::InvalidFormat(original.to_owned()));
    }

    let whole: i64 = if whole_str.is_empty() {
        0
    } else {
        whole_str
            .parse()
            .map_err(|_| ParseMoneyError::Overflow(original.to_owned()))?
    };

    let mut frac_micros: i64 = 0;
    let mut scale: i64 = MICROS_PER_UNIT / 10;
    let mut round_up = false;
    for (idx, b) in frac_str.bytes().enumerate() {
        let d = i64::from(b - b'0');
        if idx < 6 {
            frac_micros += d * scale;
            scale /= 10;
        } else if idx == 6 && d >= 5 {
            round_up = true;
        }
    }
    if round_up {
        frac_micros += 1;
    }

    let total = whole
        .checked_mul(MICROS_PER_UNIT)
        .and_then(|w| w.checked_add(frac_micros))
        .ok_or_else(|| ParseMoneyError::Overflow(original.to_owned()))?;
    Ok(if neg { -total } else { total })
}

/// Errors parsing a UTC [`Timestamp`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid UTC timestamp '{0}' (expected YYYY-MM-DD or YYYY-MM-DDTHH:MM:SSZ)")]
pub struct TimestampError(pub String);

/// A UTC timestamp stored as Unix epoch seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub struct Timestamp(i64);

impl Timestamp {
    /// Construct from Unix epoch seconds (UTC).
    #[must_use]
    pub const fn from_unix_secs(secs: i64) -> Self {
        Self(secs)
    }

    /// Unix epoch seconds (UTC).
    #[must_use]
    pub const fn unix_secs(self) -> i64 {
        self.0
    }

    /// Age of this timestamp in seconds relative to `now` (clamped at 0 if in the future).
    #[must_use]
    pub const fn age_secs(self, now: Self) -> i64 {
        let diff = now.0.saturating_sub(self.0);
        if diff < 0 { 0 } else { diff }
    }

    /// Format as an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    #[must_use]
    pub fn to_iso8601(self) -> String {
        let days = self.0.div_euclid(86_400);
        let secs_of_day = self.0.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        let hour = secs_of_day / 3600;
        let min = (secs_of_day % 3600) / 60;
        let sec = secs_of_day % 60;
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z")
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_iso8601())
    }
}

impl FromStr for Timestamp {
    type Err = TimestampError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let raw = s.trim();
        let (date_part, time_part) = if let Some((d, t)) = raw.split_once('T') {
            (d, Some(t))
        } else if let Some((d, t)) = raw.split_once(' ') {
            (d, Some(t))
        } else {
            (raw, None)
        };

        let mut d_it = date_part.split('-');
        let year: i64 = d_it
            .next()
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| TimestampError(s.to_owned()))?;
        let month: u32 = d_it
            .next()
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| TimestampError(s.to_owned()))?;
        let day: u32 = d_it
            .next()
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| TimestampError(s.to_owned()))?;
        if d_it.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
            return Err(TimestampError(s.to_owned()));
        }

        let (hour, min, sec) = if let Some(t) = time_part {
            let t = t.strip_suffix('Z').unwrap_or(t);
            let mut t_it = t.split(':');
            let h: u32 = t_it
                .next()
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| TimestampError(s.to_owned()))?;
            let m: u32 = t_it
                .next()
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| TimestampError(s.to_owned()))?;
            let sec_str = t_it.next().unwrap_or("0");
            let sec_whole = sec_str.split('.').next().unwrap_or(sec_str);
            let sec: u32 = sec_whole.parse().map_err(|_| TimestampError(s.to_owned()))?;
            if t_it.next().is_some() || h > 23 || m > 59 || sec > 59 {
                return Err(TimestampError(s.to_owned()));
            }
            (h, m, sec)
        } else {
            (0, 0, 0)
        };

        let days = days_from_civil(year, month, day);
        let secs = days * 86_400 + i64::from(hour) * 3600 + i64::from(min) * 60 + i64::from(sec);
        Ok(Self(secs))
    }
}

/// Howard Hinnant's civil-from-days algorithm (exact proleptic Gregorian calendar).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

/// Howard Hinnant's days-from-civil algorithm.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Lifecycle status of a component variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lifecycle {
    /// Actively manufactured and recommended for new designs.
    Active,
    /// Not recommended for new designs.
    Nrnd,
    /// Last-time buy notice issued.
    LastTimeBuy,
    /// End of life.
    Eol,
    /// Obsolete / discontinued.
    Obsolete,
    /// Lifecycle status is not known.
    #[default]
    Unknown,
}

impl Lifecycle {
    /// Severity rank used when multiple sources disagree (higher is more severe).
    #[must_use]
    pub const fn severity(self) -> u8 {
        match self {
            Self::Active => 0,
            Self::Unknown => 1,
            Self::Nrnd => 2,
            Self::LastTimeBuy => 3,
            Self::Eol => 4,
            Self::Obsolete => 5,
        }
    }

    /// Return the more severe of two lifecycle statuses.
    #[must_use]
    pub const fn most_severe(a: Self, b: Self) -> Self {
        if a.severity() >= b.severity() { a } else { b }
    }

    /// True if this lifecycle should emit any warning (`Nrnd` or worse).
    #[must_use]
    pub const fn is_warning(self) -> bool {
        matches!(self, Self::Nrnd | Self::LastTimeBuy | Self::Eol | Self::Obsolete)
    }

    /// True if this lifecycle is critical (`LastTimeBuy`, `Eol`, or `Obsolete`).
    #[must_use]
    pub const fn is_critical(self) -> bool {
        matches!(self, Self::LastTimeBuy | Self::Eol | Self::Obsolete)
    }

    /// Short uppercase label for CLI tables and CSV exports.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Nrnd => "NRND",
            Self::LastTimeBuy => "LTB",
            Self::Eol => "EOL",
            Self::Obsolete => "OBSOLETE",
            Self::Unknown => "UNKNOWN",
        }
    }
}

impl fmt::Display for Lifecycle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Errors parsing a [`Lifecycle`] string.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown lifecycle status '{0}'")]
pub struct LifecycleParseError(pub String);

impl FromStr for Lifecycle {
    type Err = LifecycleParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let norm = s.trim().to_ascii_lowercase().replace(['-', ' '], "_");
        match norm.as_str() {
            "active" | "production" | "in_production" => Ok(Self::Active),
            "nrnd" | "not_recommended_for_new_designs" => Ok(Self::Nrnd),
            "ltb" | "last_time_buy" => Ok(Self::LastTimeBuy),
            "eol" | "end_of_life" => Ok(Self::Eol),
            "obsolete" | "discontinued" => Ok(Self::Obsolete),
            "unknown" | "" => Ok(Self::Unknown),
            _ => Err(LifecycleParseError(s.to_owned())),
        }
    }
}

/// Provenance of an availability fact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// Fetched from an official supplier API provider.
    ProviderApi {
        /// Provider identifier (for example `"lcsc"`, `"mouser"`).
        provider: String,
    },
    /// Imported from a user-saved CSV, JSON or TOML quote/cart file.
    ManualImport {
        /// Source file name or label.
        file: String,
        /// UTC time of import.
        imported_at: Timestamp,
    },
    /// Hand-entered in the project's `bom.toml`.
    HandEntry {
        /// Optional user note.
        note: Option<String>,
        /// UTC time entered.
        entered_at: Timestamp,
    },
    /// Snapshot price recorded in `part.toml`.
    LibrarySnapshot,
    /// Curated shareable fact from the `availability/` dataset.
    Dataset {
        /// Optional relative path inside `availability/`.
        path: Option<String>,
    },
}

impl Source {
    /// Stable short key identifying this source (for cache primary keys and display).
    #[must_use]
    pub fn key(&self) -> String {
        match self {
            Self::ProviderApi { provider } => format!("api:{provider}"),
            Self::ManualImport { file, .. } => format!("manual:{file}"),
            Self::HandEntry { .. } => "hand:bom.toml".to_owned(),
            Self::LibrarySnapshot => "library:part.toml".to_owned(),
            Self::Dataset { path } => match path {
                Some(p) => format!("dataset:{p}"),
                None => "dataset".to_owned(),
            },
        }
    }
}

/// A dated fact with its provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact<T> {
    /// The fact value.
    pub value: T,
    /// UTC timestamp when the fact was fetched or recorded.
    pub fetched_at: Timestamp,
    /// Where the fact came from.
    pub source: Source,
}

/// One quantity tier in a supplier's price schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceBreak {
    /// Minimum quantity at which this unit price applies.
    pub quantity: u32,
    /// Unit price as quoted by the supplier.
    pub unit_price: Money,
}

/// A supplier's dated offer for a component variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupplierOffer {
    /// Stable supplier key (same keys as `part.toml`, e.g. `"lcsc"`, `"communica"`).
    pub supplier: String,
    /// Supplier's SKU or catalogue number.
    pub sku: String,
    /// Product page URL, if known.
    pub url: Option<String>,
    /// Quantity currently in stock, if reported.
    pub stock: Option<u64>,
    /// Minimum order quantity.
    pub moq: Option<u32>,
    /// Order multiple increment.
    pub multiple: Option<u32>,
    /// Lead time in days when out of stock or factory-ordered.
    pub lead_time_days: Option<u32>,
    /// Packaging description (for example `"cut tape"`, `"reel"`).
    pub packaging: Option<String>,
    /// Tiered unit price breaks.
    pub breaks: Vec<PriceBreak>,
    /// UTC timestamp when this offer was fetched or imported.
    pub fetched_at: Timestamp,
    /// Provenance of this offer.
    pub source: Source,
}

impl SupplierOffer {
    /// Compute the actual quantity that must be ordered to cover `needed`,
    /// honouring `moq` and `multiple`.
    #[must_use]
    pub fn effective_order_qty(&self, needed: u32) -> u32 {
        let min_qty = self.moq.unwrap_or(1).max(1);
        let base = needed.max(min_qty);
        let mult = self.multiple.unwrap_or(1).max(1);
        if mult == 1 {
            base
        } else {
            let rem = base % mult;
            if rem == 0 {
                base
            } else {
                base.saturating_add(mult - rem)
            }
        }
    }

    /// Return the unit price applicable at `order_qty` (the highest break with
    /// `quantity <= order_qty`).
    #[must_use]
    pub fn unit_price_for_qty(&self, order_qty: u32) -> Option<&Money> {
        self.breaks
            .iter()
            .filter(|b| b.quantity <= order_qty)
            .max_by_key(|b| b.quantity)
            .map(|b| &b.unit_price)
    }

    /// Compute the extended price for `needed` units, respecting `moq` and `multiple`.
    #[must_use]
    pub fn extended_price_for_qty(&self, needed: u32) -> Option<Money> {
        let order_qty = self.effective_order_qty(needed);
        let unit = self.unit_price_for_qty(order_qty)?;
        unit.checked_mul_qty(order_qty)
    }

    /// True if reported stock covers `needed` units.
    #[must_use]
    pub fn has_enough_stock(&self, needed: u32) -> bool {
        self.stock.is_some_and(|s| s >= u64::from(needed))
    }
}

/// Compatibility classification for an alternate component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AltKind {
    /// Same footprint and pin mapping.
    DropIn,
    /// Same footprint; pinout or electrical parameters may differ.
    Footprint,
    /// Functionally equivalent; requires review (see `note`).
    Functional,
}

impl fmt::Display for AltKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DropIn => f.write_str("drop-in"),
            Self::Footprint => f.write_str("footprint"),
            Self::Functional => f.write_str("functional"),
        }
    }
}

/// A known alternate component for a variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alternate {
    /// Alternate manufacturer.
    pub manufacturer: String,
    /// Alternate MPN.
    pub mpn: String,
    /// Library part id if the alternate is itself in `parts/`.
    pub part_id: Option<String>,
    /// Compatibility level.
    pub kind: AltKind,
    /// Note explaining differences (for example Vf, tolerance, temperature range).
    pub note: Option<String>,
    /// Provenance of this alternate.
    pub source: Source,
}

/// Aggregated availability facts for one `(manufacturer, mpn)` variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartAvailability {
    /// Manufacturer name.
    pub manufacturer: String,
    /// Manufacturer part number.
    pub mpn: String,
    /// Library part id when known (for example `"generic.led-red-0603"`).
    pub part_id: Option<String>,
    /// Lifecycle facts (multiple allowed when providers disagree).
    pub lifecycle: Vec<Fact<Lifecycle>>,
    /// Supplier offers for this variant.
    pub offers: Vec<SupplierOffer>,
    /// Known alternates.
    pub alternates: Vec<Alternate>,
}

impl PartAvailability {
    /// Construct an empty availability record for `(manufacturer, mpn)`.
    #[must_use]
    pub fn new(manufacturer: impl Into<String>, mpn: impl Into<String>) -> Self {
        Self {
            manufacturer: manufacturer.into(),
            mpn: mpn.into(),
            part_id: None,
            lifecycle: Vec::new(),
            offers: Vec::new(),
            alternates: Vec::new(),
        }
    }

    /// The effective lifecycle status: the most severe among all recorded facts,
    /// or [`Lifecycle::Unknown`] when none are present.
    #[must_use]
    pub fn effective_lifecycle(&self) -> Lifecycle {
        self.lifecycle
            .iter()
            .fold(Lifecycle::Unknown, |acc, f| Lifecycle::most_severe(acc, f.value))
    }
}

/// Errors during currency conversion.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FxError {
    /// No exchange rate was available for the given currency.
    #[error("no FX rate available for currency '{0}'")]
    MissingRate(Currency),
    /// An exchange rate was non-positive or non-finite.
    #[error("invalid FX rate for currency '{0}'")]
    InvalidRate(Currency),
}

/// Daily ECB euro reference exchange rates (units of currency per 1 EUR).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FxRates {
    /// Rate publication date (`YYYY-MM-DD`).
    pub date: String,
    /// Map from currency to units per 1 EUR (`EUR` is always `1.0`).
    pub rates: BTreeMap<Currency, f64>,
}

impl FxRates {
    /// Create a new rate table for `date` with `EUR = 1.0`.
    #[must_use]
    pub fn new(date: impl Into<String>) -> Self {
        let mut rates = BTreeMap::new();
        rates.insert(Currency::eur(), 1.0);
        Self {
            date: date.into(),
            rates,
        }
    }

    /// Insert a rate (units of `currency` per 1 EUR).
    pub fn insert(&mut self, currency: Currency, per_eur: f64) {
        self.rates.insert(currency, per_eur);
    }

    /// Convert `money` to `target` currency.
    ///
    /// Amounts already in `target` are returned unchanged without rounding or
    /// requiring an FX rate lookup.
    ///
    /// # Errors
    /// Returns [`FxError::MissingRate`] if either currency is absent from the table,
    /// or [`FxError::InvalidRate`] if a stored rate is non-positive or non-finite.
    pub fn convert(&self, money: &Money, target: &Currency) -> Result<Money, FxError> {
        if &money.currency == target {
            return Ok(money.clone());
        }
        let src_rate = *self
            .rates
            .get(&money.currency)
            .ok_or_else(|| FxError::MissingRate(money.currency.clone()))?;
        let dst_rate = *self
            .rates
            .get(target)
            .ok_or_else(|| FxError::MissingRate(target.clone()))?;
        if !src_rate.is_finite() || src_rate <= 0.0 {
            return Err(FxError::InvalidRate(money.currency.clone()));
        }
        if !dst_rate.is_finite() || dst_rate <= 0.0 {
            return Err(FxError::InvalidRate(target.clone()));
        }
        let converted = (money.micros as f64 * (dst_rate / src_rate)).round();
        let micros = if converted >= i64::MAX as f64 {
            i64::MAX
        } else if converted <= i64::MIN as f64 {
            i64::MIN
        } else {
            converted as i64
        };
        Ok(Money::new(micros, target.clone()))
    }
}

/// Configurable per-field TTLs for cached availability facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TtlPolicy {
    /// TTL for stock and price breaks (default 24 hours).
    pub stock_and_price_secs: i64,
    /// TTL for lead time (default 7 days).
    pub lead_time_secs: i64,
    /// TTL for lifecycle and alternates (default 30 days).
    pub lifecycle_and_alternates_secs: i64,
}

impl Default for TtlPolicy {
    fn default() -> Self {
        Self {
            stock_and_price_secs: DEFAULT_STOCK_PRICE_TTL_SECS,
            lead_time_secs: DEFAULT_LEAD_TIME_TTL_SECS,
            lifecycle_and_alternates_secs: DEFAULT_LIFECYCLE_ALT_TTL_SECS,
        }
    }
}

/// Freshness badge for a resolved BOM line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Freshness {
    /// Fetched within the configured TTL.
    Fresh,
    /// Older than the configured TTL.
    Stale {
        /// Age in seconds.
        age_secs: i64,
    },
    /// Entered by hand in `bom.toml` (never flagged as stale).
    HandEntered {
        /// Age in seconds since `entered_at`.
        age_secs: i64,
    },
    /// No dated offer was available.
    NeverFetched,
}

impl Freshness {
    /// Human-readable short badge for CLI tables and CSV status.
    #[must_use]
    pub fn badge(self) -> String {
        match self {
            Self::Fresh => "fresh".to_owned(),
            Self::Stale { age_secs } => format!("stale {}", format_age(age_secs)),
            Self::HandEntered { age_secs } => format!("hand-entered {}", format_age(age_secs)),
            Self::NeverFetched => "never-fetched".to_owned(),
        }
    }
}

/// Format an age in seconds as a compact label (e.g. `45m`, `6h`, `3d`).
#[must_use]
pub fn format_age(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m", s / 60)
    } else if s < 86_400 {
        format!("{}h", s / 3600)
    } else {
        format!("{}d", s / 86_400)
    }
}

/// Actionable warnings attached to a resolved BOM line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AvailabilityWarning {
    /// No offer was found in the cache or library snapshot.
    NoOffer,
    /// All known offers report zero stock.
    OutOfStock,
    /// Best available stock is below the build quantity.
    InsufficientStock {
        /// Highest stock available on the chosen offer.
        available: u64,
        /// Units required for the build.
        needed: u32,
    },
    /// Critical lifecycle notice (`LastTimeBuy`, `Eol`, or `Obsolete`).
    LifecycleCritical(Lifecycle),
    /// Softer lifecycle notice (`Nrnd`).
    LifecycleNrnd,
    /// Chosen offer is older than the stock/price TTL.
    StaleOffer {
        /// Age in seconds.
        age_secs: i64,
        /// Configured TTL in seconds.
        ttl_secs: i64,
    },
    /// Lifecycle fact is older than the lifecycle TTL.
    StaleLifecycle {
        /// Age in seconds.
        age_secs: i64,
        /// Configured TTL in seconds.
        ttl_secs: i64,
    },
    /// Offer currency could not be converted to the display currency.
    CurrencyConversionMissing(Currency),
}

impl AvailabilityWarning {
    /// True if this warning should fail a CI gate by default.
    #[must_use]
    pub const fn is_critical(&self) -> bool {
        matches!(
            self,
            Self::OutOfStock | Self::InsufficientStock { .. } | Self::LifecycleCritical(_)
        )
    }
}

impl fmt::Display for AvailabilityWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoOffer => f.write_str("no offer"),
            Self::OutOfStock => f.write_str("out of stock"),
            Self::InsufficientStock { available, needed } => {
                write!(f, "low stock ({available} < {needed})")
            }
            Self::LifecycleCritical(lc) => write!(f, "lifecycle {lc}"),
            Self::LifecycleNrnd => f.write_str("lifecycle NRND"),
            Self::StaleOffer { age_secs, .. } => write!(f, "stale ({})", format_age(*age_secs)),
            Self::StaleLifecycle { age_secs, .. } => {
                write!(f, "stale lifecycle ({})", format_age(*age_secs))
            }
            Self::CurrencyConversionMissing(cur) => write!(f, "no FX rate for {cur}"),
        }
    }
}

/// Hand-entered override for a circuit BOM reference designator in `bom.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandOverride {
    /// Supplier key or store name.
    pub supplier: Option<String>,
    /// Supplier SKU.
    pub sku: Option<String>,
    /// Product page URL.
    pub url: Option<String>,
    /// Unit price entered by the user.
    pub unit_price: Option<Money>,
    /// Free-text note.
    pub note: Option<String>,
    /// Mark component as Do Not Fit (excluded from purchasing totals).
    #[serde(default)]
    pub do_not_fit: bool,
    /// Mark component as already on hand (excluded from purchasing totals).
    #[serde(default)]
    pub already_have: bool,
    /// UTC timestamp when the user entered this override.
    pub entered_at: Timestamp,
}

/// Extra hand-entered BOM line (enclosure, wire, headers, shipping) in `bom.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandExtraLine {
    /// Reference designators (for example `["ENC1"]`).
    pub references: Vec<String>,
    /// Human-readable description.
    pub description: String,
    /// Optional manufacturer.
    pub manufacturer: Option<String>,
    /// Optional MPN.
    pub mpn: Option<String>,
    /// Quantity per board.
    pub quantity: u32,
    /// Optional supplier key.
    pub supplier: Option<String>,
    /// Optional supplier SKU.
    pub sku: Option<String>,
    /// Optional product page URL.
    pub url: Option<String>,
    /// Optional unit price.
    pub unit_price: Option<Money>,
    /// Optional note.
    pub note: Option<String>,
    /// UTC timestamp when the user entered this line.
    pub entered_at: Timestamp,
}

/// Project-local hand-entered BOM (`bom.toml`), never overwritten by imports or refreshes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandBom {
    /// Per-reference overrides keyed by reference designator (for example `"R1"`).
    #[serde(default)]
    pub overrides: BTreeMap<String, HandOverride>,
    /// Extra non-circuit BOM lines.
    #[serde(default)]
    pub extras: Vec<HandExtraLine>,
}

/// Policy controlling how BOM availability is resolved and costed.
#[derive(Debug, Clone)]
pub struct AvailabilityPolicy {
    /// Number of boards to build (multiplies each line's quantity).
    pub build_qty: u32,
    /// Target currency for display and totals (default ZAR).
    pub display_currency: Currency,
    /// Preferred supplier keys in priority order (used to break cost ties).
    pub preferred_suppliers: Vec<String>,
    /// Optional per-supplier landed-cost multiplier (shipping/duties/VAT).
    pub landed_cost_factors: BTreeMap<String, f64>,
    /// Per-field staleness TTLs.
    pub ttl: TtlPolicy,
    /// Current UTC timestamp for age and staleness checks.
    pub now: Timestamp,
}

impl AvailabilityPolicy {
    /// Create a default policy evaluated at `now` in ZAR for 1 board.
    #[must_use]
    pub fn new(now: Timestamp) -> Self {
        Self {
            build_qty: 1,
            display_currency: Currency::zar(),
            preferred_suppliers: Vec::new(),
            landed_cost_factors: BTreeMap::new(),
            ttl: TtlPolicy::default(),
            now,
        }
    }

    fn landed_factor(&self, supplier: &str) -> f64 {
        self.landed_cost_factors
            .get(supplier)
            .copied()
            .filter(|f| f.is_finite() && *f > 0.0)
            .unwrap_or(1.0)
    }

    fn supplier_rank(&self, supplier: &str) -> usize {
        self.preferred_suppliers
            .iter()
            .position(|s| s.eq_ignore_ascii_case(supplier))
            .unwrap_or(usize::MAX)
    }
}

/// One resolved BOM line with chosen offer, converted prices, freshness and warnings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedBomLine {
    /// Reference designators.
    pub references: Vec<String>,
    /// Library part id (empty for extra hand-entered lines).
    pub part_id: String,
    /// Manufacturer.
    pub manufacturer: String,
    /// Manufacturer part number.
    pub mpn: String,
    /// Value or description.
    pub value: String,
    /// Total quantity needed (`line.quantity * build_qty`).
    pub needed_qty: u32,
    /// Effective quantity ordered (respecting MOQ and order multiple).
    pub order_qty: u32,
    /// Chosen supplier key.
    pub supplier: Option<String>,
    /// Chosen supplier SKU.
    pub sku: Option<String>,
    /// Product page URL.
    pub url: Option<String>,
    /// Unit price in the display currency (after landed-cost factor).
    pub unit_price: Option<Money>,
    /// Extended price in the display currency.
    pub ext_price: Option<Money>,
    /// Reported stock on the chosen offer.
    pub stock: Option<u64>,
    /// Lead time in days on the chosen offer.
    pub lead_time_days: Option<u32>,
    /// Effective lifecycle status (most severe across sources).
    pub lifecycle: Lifecycle,
    /// All lifecycle facts (preserved when providers disagree).
    pub lifecycle_facts: Vec<Fact<Lifecycle>>,
    /// Timestamp when the chosen offer was fetched or entered.
    pub fetched_at: Option<Timestamp>,
    /// Freshness badge.
    pub freshness: Freshness,
    /// Warnings for this line.
    pub warnings: Vec<AvailabilityWarning>,
    /// Known alternates for this variant.
    pub alternates: Vec<Alternate>,
    /// True if priced from a hand-entered `bom.toml` entry.
    pub hand_entered: bool,
    /// True if marked Do Not Fit.
    pub do_not_fit: bool,
    /// True if marked Already Have.
    pub already_have: bool,
}

/// A fully resolved BOM with supplier subtotals, best-mix total and deterministic exports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedBom {
    /// Optional board title.
    pub title: Option<String>,
    /// Number of boards costed.
    pub build_qty: u32,
    /// Display currency.
    pub display_currency: Currency,
    /// ECB FX rate date used, if any.
    pub rate_date: Option<String>,
    /// Resolved lines in deterministic display order.
    pub lines: Vec<ResolvedBomLine>,
    /// Deterministic subtotals grouped by chosen supplier.
    pub totals_by_supplier: BTreeMap<String, Money>,
    /// Best-mix total across all purchasable lines.
    pub best_mix_total: Money,
}

impl ResolvedBom {
    /// True if any line has a critical warning (out of stock, low stock, LTB/EOL/Obsolete).
    #[must_use]
    pub fn has_critical_warnings(&self) -> bool {
        self.lines
            .iter()
            .any(|l| l.warnings.iter().any(AvailabilityWarning::is_critical))
    }

    /// True if any line has any warning (including stale, NRND, or no offer).
    #[must_use]
    pub fn has_any_warnings(&self) -> bool {
        self.lines.iter().any(|l| !l.warnings.is_empty())
    }

    /// Deterministic CSV export with availability, lifecycle, age and indicative price notice.
    #[must_use]
    pub fn to_csv(&self) -> String {
        let mut out = String::new();
        let rate_note = self.rate_date.as_deref().unwrap_or("none");
        out.push_str(&format!(
            "# Slabvolt BOM availability (indicative prices; currency={}; fx_rate_date={}; qty={})\n",
            self.display_currency, rate_note, self.build_qty
        ));
        out.push_str("References,Manufacturer,MPN,Quantity,OrderQty,Supplier,SKU,URL,UnitPrice,Currency,ExtPrice,Stock,Lifecycle,FetchedAt,Status\n");
        for line in &self.lines {
            let refs = line.references.join(" ");
            let unit = line.unit_price.as_ref().map(Money::format_decimal).unwrap_or_default();
            let ext = line.ext_price.as_ref().map(Money::format_decimal).unwrap_or_default();
            let stock = line.stock.map(|s| s.to_string()).unwrap_or_default();
            let fetched = line.fetched_at.map(Timestamp::to_iso8601).unwrap_or_default();
            let status = if line.do_not_fit {
                "DNF".to_owned()
            } else if line.already_have {
                "already-have".to_owned()
            } else if line.warnings.is_empty() {
                line.freshness.badge()
            } else {
                let warns: Vec<String> = line.warnings.iter().map(ToString::to_string).collect();
                format!("{}; {}", line.freshness.badge(), warns.join("; "))
            };
            let fields = [
                refs,
                line.manufacturer.clone(),
                line.mpn.clone(),
                line.needed_qty.to_string(),
                line.order_qty.to_string(),
                line.supplier.clone().unwrap_or_default(),
                line.sku.clone().unwrap_or_default(),
                line.url.clone().unwrap_or_default(),
                unit,
                self.display_currency.as_str().to_owned(),
                ext,
                stock,
                line.lifecycle.label().to_owned(),
                fetched,
                status,
            ];
            for (i, field) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_csv_field(&mut out, field);
            }
            out.push('\n');
        }
        out
    }

    /// Plain-text CLI summary table showing offers, stock, lifecycle, badges, warnings and totals.
    #[must_use]
    pub fn to_table(&self) -> String {
        let mut out = String::new();
        let title = self.title.as_deref().unwrap_or("BOM");
        out.push_str(&format!(
            "{title} (qty {}, currency {}, FX rate date: {})\n",
            self.build_qty,
            self.display_currency,
            self.rate_date.as_deref().unwrap_or("none")
        ));
        out.push_str("Refs\tMPN\tQty\tSupplier\tSKU\tUnit\tExt\tStock\tLifecycle\tFreshness\tWarnings\n");
        for line in &self.lines {
            let refs = line.references.join(",");
            let supplier = line.supplier.as_deref().unwrap_or("-");
            let sku = line.sku.as_deref().unwrap_or("-");
            let unit = line
                .unit_price
                .as_ref()
                .map(Money::format_display)
                .unwrap_or_else(|| "-".to_owned());
            let ext = line
                .ext_price
                .as_ref()
                .map(Money::format_display)
                .unwrap_or_else(|| "-".to_owned());
            let stock = line.stock.map(|s| s.to_string()).unwrap_or_else(|| "-".to_owned());
            let warns = if line.warnings.is_empty() {
                "-".to_owned()
            } else {
                line.warnings
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            };
            out.push_str(&format!(
                "{refs}\t{}\t{}\t{supplier}\t{sku}\t{unit}\t{ext}\t{stock}\t{}\t[{}]\t{warns}\n",
                line.mpn,
                line.needed_qty,
                line.lifecycle.label(),
                line.freshness.badge()
            ));
        }
        out.push_str(&format!("Best-mix total: {} (indicative)\n", self.best_mix_total));
        for (sup, total) in &self.totals_by_supplier {
            out.push_str(&format!("  {sup}: {total}\n"));
        }
        out
    }
}

/// Resolve a [`Bom`] against cached [`PartAvailability`] records, optional hand-entered
/// [`HandBom`] overrides/extras, and optional [`FxRates`].
///
/// Output is strictly deterministic for a given cache, FX table, and policy.
#[must_use]
pub fn resolve_bom_availability(
    bom: &Bom,
    availability: &BTreeMap<(String, String), PartAvailability>,
    hand_bom: Option<&HandBom>,
    fx_rates: Option<&FxRates>,
    policy: &AvailabilityPolicy,
) -> ResolvedBom {
    let build_qty = policy.build_qty.max(1);
    let mut lines = Vec::with_capacity(bom.lines.len() + hand_bom.map_or(0, |h| h.extras.len()));
    let mut totals_by_supplier: BTreeMap<String, Money> = BTreeMap::new();
    let mut best_mix_total = Money::zero(policy.display_currency.clone());

    for bom_line in &bom.lines {
        let needed_qty = bom_line.quantity.saturating_mul(build_qty);
        let key = part_key(&bom_line.manufacturer, &bom_line.mpn);
        let avail = availability.get(&key);

        let hand_override = hand_bom.and_then(|hb| bom_line.references.iter().find_map(|r| hb.overrides.get(r)));

        let resolved = resolve_single_line(bom_line, needed_qty, avail, hand_override, fx_rates, policy);

        if !resolved.do_not_fit
            && !resolved.already_have
            && let Some(ext) = &resolved.ext_price
        {
            if let Some(sum) = best_mix_total.checked_add(ext) {
                best_mix_total = sum;
            }
            if let Some(sup) = &resolved.supplier {
                let entry = totals_by_supplier
                    .entry(sup.clone())
                    .or_insert_with(|| Money::zero(policy.display_currency.clone()));
                if let Some(sum) = entry.checked_add(ext) {
                    *entry = sum;
                }
            }
        }
        lines.push(resolved);
    }

    if let Some(hb) = hand_bom {
        for extra in &hb.extras {
            let needed_qty = extra.quantity.saturating_mul(build_qty);
            let mut warnings = Vec::new();
            let (unit_price, ext_price) = match &extra.unit_price {
                Some(raw_unit) => match convert_money(raw_unit, &policy.display_currency, fx_rates) {
                    Ok(unit) => {
                        let ext = unit.checked_mul_qty(needed_qty);
                        (Some(unit), ext)
                    }
                    Err(cur) => {
                        warnings.push(AvailabilityWarning::CurrencyConversionMissing(cur));
                        (None, None)
                    }
                },
                None => (None, None),
            };
            if let Some(ext) = &ext_price {
                if let Some(sum) = best_mix_total.checked_add(ext) {
                    best_mix_total = sum;
                }
                if let Some(sup) = &extra.supplier {
                    let entry = totals_by_supplier
                        .entry(sup.clone())
                        .or_insert_with(|| Money::zero(policy.display_currency.clone()));
                    if let Some(sum) = entry.checked_add(ext) {
                        *entry = sum;
                    }
                }
            }
            lines.push(ResolvedBomLine {
                references: extra.references.clone(),
                part_id: String::new(),
                manufacturer: extra.manufacturer.clone().unwrap_or_default(),
                mpn: extra.mpn.clone().unwrap_or_default(),
                value: extra.description.clone(),
                needed_qty,
                order_qty: needed_qty,
                supplier: extra.supplier.clone(),
                sku: extra.sku.clone(),
                url: extra.url.clone(),
                unit_price,
                ext_price,
                stock: None,
                lead_time_days: None,
                lifecycle: Lifecycle::Unknown,
                lifecycle_facts: Vec::new(),
                fetched_at: Some(extra.entered_at),
                freshness: Freshness::HandEntered {
                    age_secs: extra.entered_at.age_secs(policy.now),
                },
                warnings,
                alternates: Vec::new(),
                hand_entered: true,
                do_not_fit: false,
                already_have: false,
            });
        }
    }

    ResolvedBom {
        title: bom.title.clone(),
        build_qty,
        display_currency: policy.display_currency.clone(),
        rate_date: fx_rates.map(|r| r.date.clone()),
        lines,
        totals_by_supplier,
        best_mix_total,
    }
}

fn resolve_single_line(
    bom_line: &BomLine,
    needed_qty: u32,
    avail: Option<&PartAvailability>,
    hand_override: Option<&HandOverride>,
    fx_rates: Option<&FxRates>,
    policy: &AvailabilityPolicy,
) -> ResolvedBomLine {
    let mut warnings = Vec::new();
    let lifecycle_facts = avail.map(|a| a.lifecycle.clone()).unwrap_or_default();
    let lifecycle = avail
        .map(PartAvailability::effective_lifecycle)
        .unwrap_or(Lifecycle::Unknown);
    let alternates = avail.map(|a| a.alternates.clone()).unwrap_or_default();

    if lifecycle.is_critical() {
        warnings.push(AvailabilityWarning::LifecycleCritical(lifecycle));
    } else if lifecycle == Lifecycle::Nrnd {
        warnings.push(AvailabilityWarning::LifecycleNrnd);
    }

    if let Some(newest_lc) = lifecycle_facts.iter().map(|f| f.fetched_at).max() {
        let age = newest_lc.age_secs(policy.now);
        if age > policy.ttl.lifecycle_and_alternates_secs {
            warnings.push(AvailabilityWarning::StaleLifecycle {
                age_secs: age,
                ttl_secs: policy.ttl.lifecycle_and_alternates_secs,
            });
        }
    }

    if let Some(ov) = hand_override {
        let (unit_price, ext_price) = match &ov.unit_price {
            Some(raw) => match convert_money(raw, &policy.display_currency, fx_rates) {
                Ok(u) => (Some(u.clone()), u.checked_mul_qty(needed_qty)),
                Err(cur) => {
                    warnings.push(AvailabilityWarning::CurrencyConversionMissing(cur));
                    (None, None)
                }
            },
            None => (None, None),
        };
        return ResolvedBomLine {
            references: bom_line.references.clone(),
            part_id: bom_line.part_id.clone(),
            manufacturer: bom_line.manufacturer.clone(),
            mpn: bom_line.mpn.clone(),
            value: bom_line.value.clone(),
            needed_qty,
            order_qty: needed_qty,
            supplier: ov.supplier.clone().or_else(|| bom_line.supplier.clone()),
            sku: if ov.supplier.is_some() && ov.supplier != bom_line.supplier {
                ov.sku.clone()
            } else {
                ov.sku.clone().or_else(|| bom_line.sku.clone())
            },
            url: if ov.supplier.is_some() && ov.supplier != bom_line.supplier {
                ov.url.clone()
            } else {
                ov.url.clone().or_else(|| bom_line.url.clone())
            },
            unit_price,
            ext_price,
            stock: None,
            lead_time_days: None,
            lifecycle,
            lifecycle_facts,
            fetched_at: Some(ov.entered_at),
            freshness: Freshness::HandEntered {
                age_secs: ov.entered_at.age_secs(policy.now),
            },
            warnings,
            alternates,
            hand_entered: true,
            do_not_fit: ov.do_not_fit,
            already_have: ov.already_have,
        };
    }

    let mut candidates: Vec<SupplierOffer> = avail.map(|a| a.offers.clone()).unwrap_or_default();

    if candidates.is_empty()
        && let (Some(sup), Some(sku)) = (&bom_line.supplier, &bom_line.sku)
    {
        let mut breaks = Vec::new();
        if let Some(cents) = bom_line.unit_price_zar_cents {
            breaks.push(PriceBreak {
                quantity: 1,
                unit_price: Money::from_zar_cents(cents),
            });
        }
        candidates.push(SupplierOffer {
            supplier: sup.clone(),
            sku: sku.clone(),
            url: bom_line.url.clone(),
            stock: None,
            moq: Some(1),
            multiple: Some(1),
            lead_time_days: None,
            packaging: None,
            breaks,
            fetched_at: Timestamp::from_unix_secs(0),
            source: Source::LibrarySnapshot,
        });
    }

    if candidates.is_empty() {
        warnings.push(AvailabilityWarning::NoOffer);
        return ResolvedBomLine {
            references: bom_line.references.clone(),
            part_id: bom_line.part_id.clone(),
            manufacturer: bom_line.manufacturer.clone(),
            mpn: bom_line.mpn.clone(),
            value: bom_line.value.clone(),
            needed_qty,
            order_qty: needed_qty,
            supplier: None,
            sku: None,
            url: None,
            unit_price: None,
            ext_price: None,
            stock: None,
            lead_time_days: None,
            lifecycle,
            lifecycle_facts,
            fetched_at: None,
            freshness: Freshness::NeverFetched,
            warnings,
            alternates,
            hand_entered: false,
            do_not_fit: false,
            already_have: false,
        };
    }

    struct Scored<'a> {
        offer: &'a SupplierOffer,
        order_qty: u32,
        unit: Option<Money>,
        ext: Option<Money>,
        missing_currency: Option<Currency>,
        in_stock: bool,
        rank: usize,
    }

    let mut scored: Vec<Scored<'_>> = candidates
        .iter()
        .map(|offer| {
            let order_qty = offer.effective_order_qty(needed_qty);
            let factor = policy.landed_factor(&offer.supplier);
            let (unit, ext, missing_currency) = match offer.unit_price_for_qty(order_qty) {
                Some(raw_unit) => match convert_money(raw_unit, &policy.display_currency, fx_rates) {
                    Ok(conv_unit) => {
                        let landed_unit = conv_unit.scaled(factor);
                        let landed_ext = landed_unit.checked_mul_qty(order_qty);
                        (Some(landed_unit), landed_ext, None)
                    }
                    Err(cur) => (None, None, Some(cur)),
                },
                None => (None, None, None),
            };
            Scored {
                offer,
                order_qty,
                unit,
                ext,
                missing_currency,
                in_stock: offer.has_enough_stock(order_qty),
                rank: policy.supplier_rank(&offer.supplier),
            }
        })
        .collect();

    scored.sort_by(|a, b| {
        b.in_stock
            .cmp(&a.in_stock)
            .then_with(|| b.ext.is_some().cmp(&a.ext.is_some()))
            .then_with(|| {
                let a_m = a.ext.as_ref().map_or(i64::MAX, |m| m.micros);
                let b_m = b.ext.as_ref().map_or(i64::MAX, |m| m.micros);
                a_m.cmp(&b_m)
            })
            .then_with(|| a.rank.cmp(&b.rank))
            .then_with(|| a.offer.supplier.cmp(&b.offer.supplier))
            .then_with(|| a.offer.sku.cmp(&b.offer.sku))
    });

    let best = &scored[0];

    if let Some(cur) = &best.missing_currency {
        warnings.push(AvailabilityWarning::CurrencyConversionMissing(cur.clone()));
    }

    if let Some(stock) = best.offer.stock {
        if stock == 0 {
            warnings.push(AvailabilityWarning::OutOfStock);
        } else if stock < u64::from(best.order_qty) {
            warnings.push(AvailabilityWarning::InsufficientStock {
                available: stock,
                needed: best.order_qty,
            });
        }
    }

    let (fetched_at, freshness) =
        if matches!(best.offer.source, Source::LibrarySnapshot) && best.offer.fetched_at.unix_secs() == 0 {
            (None, Freshness::NeverFetched)
        } else {
            let age = best.offer.fetched_at.age_secs(policy.now);
            if age > policy.ttl.stock_and_price_secs {
                warnings.push(AvailabilityWarning::StaleOffer {
                    age_secs: age,
                    ttl_secs: policy.ttl.stock_and_price_secs,
                });
                (Some(best.offer.fetched_at), Freshness::Stale { age_secs: age })
            } else {
                (Some(best.offer.fetched_at), Freshness::Fresh)
            }
        };

    ResolvedBomLine {
        references: bom_line.references.clone(),
        part_id: bom_line.part_id.clone(),
        manufacturer: bom_line.manufacturer.clone(),
        mpn: bom_line.mpn.clone(),
        value: bom_line.value.clone(),
        needed_qty,
        order_qty: best.order_qty,
        supplier: Some(best.offer.supplier.clone()),
        sku: Some(best.offer.sku.clone()),
        url: best.offer.url.clone(),
        unit_price: best.unit.clone(),
        ext_price: best.ext.clone(),
        stock: best.offer.stock,
        lead_time_days: best.offer.lead_time_days,
        lifecycle,
        lifecycle_facts,
        fetched_at,
        freshness,
        warnings,
        alternates,
        hand_entered: false,
        do_not_fit: false,
        already_have: false,
    }
}

fn convert_money(money: &Money, target: &Currency, fx_rates: Option<&FxRates>) -> Result<Money, Currency> {
    if &money.currency == target {
        return Ok(money.clone());
    }
    let Some(rates) = fx_rates else {
        return Err(money.currency.clone());
    };
    rates.convert(money, target).map_err(|_| money.currency.clone())
}

fn push_csv_field(out: &mut String, field: &str) {
    if field.contains([',', '"', '\n', '\r']) {
        out.push('"');
        for ch in field.chars() {
            if ch == '"' {
                out.push('"');
            }
            out.push(ch);
        }
        out.push('"');
    } else {
        out.push_str(field);
    }
}
