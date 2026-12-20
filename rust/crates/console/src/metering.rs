//! S5b: the share-usage read face (`share/metering.py`).
//!
//! Read-only: the reader opens the caller-provided ledger for reading only,
//! never creates, truncates or writes it, and never reads the private
//! `usage-chat2api.jsonl`. Unknown values stay `null`; they are never folded
//! into `0`.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeZone, Utc};
use serde::de::{Deserialize, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{json, Map, Value};

use crate::share_read::read_key_labels;

pub const DEFAULT_LIMIT: usize = 200_000;
pub const SHARE_REQUEST_PAGE_DEFAULT: i64 = 50;
pub const SHARE_REQUEST_PAGE_MAX: i64 = 200;
pub const PRIVATE_LEDGER_BASENAME: &str = "usage-chat2api.jsonl";
pub const UNATTRIBUTED_FILTER: &str = "unattributed";
pub const COMPLETE_STATUS: &str = "ok";
pub const USAGE_SOURCES: [&str; 4] = ["upstream", "partial", "estimated", "none"];
pub const CACHE_REPORT_STATUSES: [&str; 2] = ["reported", "unreported"];
pub const SHARE_REQUEST_RESULTS: [&str; 4] = ["success", "failed", "cancelled", "unknown"];
pub const SHARE_USAGE_WINDOW_NAMES: [&str; 6] = ["1h", "today", "24h", "7d", "30d", "all"];

const BEIJING_OFFSET_MS: i64 = 8 * 3_600_000;
const DAY_MS: i64 = 86_400_000;
const SAMPLE_BYTES: usize = 256;
const MAX_CACHED_LEDGERS: usize = 16;

pub fn share_usage_windows() -> [(&'static str, Option<f64>); 6] {
    [
        ("1h", Some(3600.0)),
        ("today", None),
        ("24h", Some(86400.0)),
        ("7d", Some(7.0 * 86400.0)),
        ("30d", Some(30.0 * 86400.0)),
        ("all", None),
    ]
}

fn beijing() -> FixedOffset {
    FixedOffset::east_opt(8 * 3600).expect("beijing offset")
}

#[inline]
fn parse_digits(bytes: &[u8]) -> Option<u32> {
    let mut acc: u32 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc * 10 + u32::from(b - b'0');
    }
    Some(acc)
}

#[inline]
fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

#[inline]
fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

#[inline]
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[inline]
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + i64::from(m <= 2), m as u32, d as u32)
}

fn parse_ts_fast(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let sep = b[10];
    if sep != b'T' && sep != b't' && sep != b' ' {
        return None;
    }
    let year = i64::from(parse_digits(&b[0..4])?);
    let month = parse_digits(&b[5..7])?;
    let day = parse_digits(&b[8..10])?;
    if month == 0 || month > 12 || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let hour = parse_digits(&b[11..13])?;
    let minute = parse_digits(&b[14..16])?;
    let second = parse_digits(&b[17..19])?;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let mut idx = 19;
    let mut millis: i64 = 0;
    if idx < b.len() && b[idx] == b'.' {
        idx += 1;
        let frac_start = idx;
        while idx < b.len() && b[idx].is_ascii_digit() {
            idx += 1;
        }
        let frac_len = idx - frac_start;
        if frac_len == 0 || frac_len > 9 {
            return None;
        }
        let d0 = i64::from(b[frac_start] - b'0');
        let d1 = if frac_len >= 2 {
            i64::from(b[frac_start + 1] - b'0')
        } else {
            0
        };
        let d2 = if frac_len >= 3 {
            i64::from(b[frac_start + 2] - b'0')
        } else {
            0
        };
        millis = d0 * 100 + d1 * 10 + d2;
    }
    let rest = &b[idx..];
    let offset_secs: i64 = if rest.is_empty() {
        if sep != b' ' {
            return None;
        }
        0
    } else if rest.len() == 1 && (rest[0] == b'Z' || rest[0] == b'z') {
        0
    } else if rest.len() == 6 && (rest[0] == b'+' || rest[0] == b'-') && rest[3] == b':' {
        let oh = parse_digits(&rest[1..3])?;
        let om = parse_digits(&rest[4..6])?;
        if oh > 23 || om > 59 {
            return None;
        }
        let secs = i64::from(oh) * 3600 + i64::from(om) * 60;
        if rest[0] == b'-' {
            -secs
        } else {
            secs
        }
    } else {
        return None;
    };
    let days = days_from_civil(year, month, day);
    let secs =
        days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
            - offset_secs;
    Some(secs * 1000 + millis)
}

fn parse_ts_str(raw: &str) -> Option<i64> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(ms) = parse_ts_fast(text) {
        return Some(ms);
    }
    let normalized = match text.strip_suffix('Z') {
        Some(prefix) => format!("{prefix}+00:00"),
        None => text.to_string(),
    };
    if let Ok(parsed) = DateTime::parse_from_rfc3339(&normalized) {
        return Some(parsed.timestamp_millis());
    }
    if let Ok(parsed) = NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f") {
        return Some(parsed.and_utc().timestamp_millis());
    }
    None
}

#[inline]
fn beijing_day_index(ms: i64) -> i32 {
    (ms + BEIJING_OFFSET_MS).div_euclid(DAY_MS) as i32
}

fn format_beijing_day(day_index: i32) -> String {
    let (year, month, day) = civil_from_days(i64::from(day_index));
    format!("{year:04}-{month:02}-{day:02}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UsageSource {
    Upstream,
    Partial,
    Estimated,
    None,
}

impl UsageSource {
    #[inline]
    fn as_str(self) -> &'static str {
        match self {
            Self::Upstream => "upstream",
            Self::Partial => "partial",
            Self::Estimated => "estimated",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CacheStatus {
    Reported,
    Unreported,
    Unknown,
}

impl CacheStatus {
    #[inline]
    fn as_str(self) -> &'static str {
        match self {
            Self::Reported => "reported",
            Self::Unreported => "unreported",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestResult {
    Success,
    Failed,
    Cancelled,
    Unknown,
}

impl RequestResult {
    #[inline]
    fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
        }
    }

    fn from_filter(s: &str) -> Option<Self> {
        match s {
            "success" => Some(Self::Success),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
enum AttributionField {
    Legacy,
    Absent,
    Named(Box<str>),
}

impl AttributionField {
    #[inline]
    fn unattributed_reason(&self) -> &str {
        match self {
            Self::Legacy => "legacy",
            Self::Absent => "absent",
            Self::Named(reason) => reason.as_ref(),
        }
    }

    #[inline]
    fn row_value(&self) -> Option<&str> {
        match self {
            Self::Named(reason) => Some(reason.as_ref()),
            Self::Legacy | Self::Absent => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct NonNegNum {
    value: i64,
    is_int: bool,
}

impl NonNegNum {
    #[inline]
    fn count(self) -> i64 {
        self.value
    }

    #[inline]
    fn trusted(self) -> Option<i64> {
        self.is_int.then_some(self.value)
    }
}

struct OptStringSeed;

impl<'de> DeserializeSeed<'de> for OptStringSeed {
    type Value = Option<String>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Option<String>, D::Error> {
        struct V;

        impl<'de> Visitor<'de> for V {
            type Value = Option<String>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("optional string")
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Option<String>, E> {
                Ok(Some(v.to_string()))
            }

            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Option<String>, E> {
                Ok(Some(v))
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Option<String>, E> {
                Ok(None)
            }

            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Option<String>, E> {
                Ok(None)
            }

            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Option<String>, E> {
                Ok(None)
            }

            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Option<String>, E> {
                Ok(None)
            }

            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Option<String>, E> {
                Ok(None)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Option<String>, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(None)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Option<String>, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(None)
            }
        }

        deserializer.deserialize_any(V)
    }
}

struct OptBoolSeed;

impl<'de> DeserializeSeed<'de> for OptBoolSeed {
    type Value = Option<bool>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Option<bool>, D::Error> {
        struct V;

        impl<'de> Visitor<'de> for V {
            type Value = Option<bool>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("optional bool")
            }

            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Option<bool>, E> {
                Ok(Some(v))
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Option<bool>, E> {
                Ok(None)
            }

            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Option<bool>, E> {
                Ok(None)
            }

            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Option<bool>, E> {
                Ok(None)
            }

            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Option<bool>, E> {
                Ok(None)
            }

            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Option<bool>, E> {
                Ok(None)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Option<bool>, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(None)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Option<bool>, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(None)
            }
        }

        deserializer.deserialize_any(V)
    }
}

struct NonNegNumSeed;

impl<'de> DeserializeSeed<'de> for NonNegNumSeed {
    type Value = Option<NonNegNum>;

    fn deserialize<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Option<NonNegNum>, D::Error> {
        struct V;

        impl<'de> Visitor<'de> for V {
            type Value = Option<NonNegNum>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("optional non-negative number")
            }

            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Option<NonNegNum>, E> {
                if let Ok(value) = i64::try_from(v) {
                    Ok(Some(NonNegNum {
                        value,
                        is_int: true,
                    }))
                } else {
                    let f = v as f64;
                    Ok(Some(NonNegNum {
                        value: f as i64,
                        is_int: false,
                    }))
                }
            }

            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Option<NonNegNum>, E> {
                if v >= 0 {
                    Ok(Some(NonNegNum {
                        value: v,
                        is_int: true,
                    }))
                } else {
                    Ok(None)
                }
            }

            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Option<NonNegNum>, E> {
                if v.is_finite() && v >= 0.0 {
                    Ok(Some(NonNegNum {
                        value: v as i64,
                        is_int: false,
                    }))
                } else {
                    Ok(None)
                }
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Option<NonNegNum>, E> {
                Ok(None)
            }

            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Option<NonNegNum>, E> {
                Ok(None)
            }

            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Option<NonNegNum>, E> {
                Ok(None)
            }

            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Option<NonNegNum>, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(None)
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Option<NonNegNum>, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(None)
            }
        }

        deserializer.deserialize_any(V)
    }
}

#[derive(Debug, Clone)]
struct ParsedShareRecord {
    line_no: usize,
    time_raw: Option<Box<str>>,
    at_ms: Option<i64>,
    beijing_day: Option<i32>,
    request_id: Option<Box<str>>,
    key_id: Option<Box<str>>,
    model: Option<Box<str>>,
    status: Option<Box<str>>,
    status_is_complete: bool,
    result: RequestResult,
    attribution: AttributionField,
    source: UsageSource,
    cache_status: CacheStatus,
    input_tokens: Option<NonNegNum>,
    output_tokens: Option<NonNegNum>,
    cached_tokens_trusted: Option<i64>,
    cached_tokens_count: Option<i64>,
    reasoning_tokens: Option<i64>,
    duration_ms: Option<i64>,
}

struct RawShareRecord {
    time_raw: Option<String>,
    request_id: Option<String>,
    key_id: Option<String>,
    model: Option<String>,
    status: Option<String>,
    attribution_present: bool,
    attribution: Option<String>,
    usage_source: Option<String>,
    estimated: Option<bool>,
    cache_report_status: Option<String>,
    input_tokens: Option<NonNegNum>,
    output_tokens: Option<NonNegNum>,
    total_tokens: Option<NonNegNum>,
    cached_input_tokens_present: bool,
    cached_input_tokens: Option<NonNegNum>,
    cache_tokens: Option<NonNegNum>,
    reasoning_tokens: Option<NonNegNum>,
    duration_ms: Option<NonNegNum>,
}

impl<'de> Deserialize<'de> for RawShareRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RecordVisitor;

        impl<'de> Visitor<'de> for RecordVisitor {
            type Value = RawShareRecord;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("JSON object share record")
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<RawShareRecord, A::Error> {
                let mut rec = RawShareRecord {
                    time_raw: None,
                    request_id: None,
                    key_id: None,
                    model: None,
                    status: None,
                    attribution_present: false,
                    attribution: None,
                    usage_source: None,
                    estimated: None,
                    cache_report_status: None,
                    input_tokens: None,
                    output_tokens: None,
                    total_tokens: None,
                    cached_input_tokens_present: false,
                    cached_input_tokens: None,
                    cache_tokens: None,
                    reasoning_tokens: None,
                    duration_ms: None,
                };
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "time" => rec.time_raw = map.next_value_seed(OptStringSeed)?,
                        "request_id" => rec.request_id = map.next_value_seed(OptStringSeed)?,
                        "key_id" => rec.key_id = map.next_value_seed(OptStringSeed)?,
                        "model" => rec.model = map.next_value_seed(OptStringSeed)?,
                        "status" => rec.status = map.next_value_seed(OptStringSeed)?,
                        "attribution" => {
                            rec.attribution_present = true;
                            rec.attribution = map.next_value_seed(OptStringSeed)?;
                        }
                        "usage_source" => rec.usage_source = map.next_value_seed(OptStringSeed)?,
                        "estimated" => rec.estimated = map.next_value_seed(OptBoolSeed)?,
                        "cache_report_status" => {
                            rec.cache_report_status = map.next_value_seed(OptStringSeed)?;
                        }
                        "input_tokens" => rec.input_tokens = map.next_value_seed(NonNegNumSeed)?,
                        "output_tokens" => rec.output_tokens = map.next_value_seed(NonNegNumSeed)?,
                        "total_tokens" => rec.total_tokens = map.next_value_seed(NonNegNumSeed)?,
                        "cached_input_tokens" => {
                            rec.cached_input_tokens_present = true;
                            rec.cached_input_tokens = map.next_value_seed(NonNegNumSeed)?;
                        }
                        "cache_tokens" => rec.cache_tokens = map.next_value_seed(NonNegNumSeed)?,
                        "reasoning_tokens" => {
                            rec.reasoning_tokens = map.next_value_seed(NonNegNumSeed)?;
                        }
                        "duration_ms" => rec.duration_ms = map.next_value_seed(NonNegNumSeed)?,
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(rec)
            }
        }

        deserializer.deserialize_map(RecordVisitor)
    }
}

impl RawShareRecord {
    fn into_parsed(self, line_no: usize) -> ParsedShareRecord {
        let at_ms = self.time_raw.as_deref().and_then(parse_ts_str);
        let beijing_day = at_ms.map(beijing_day_index);
        let status = self
            .status
            .filter(|value| !value.is_empty())
            .map(String::into_boxed_str);
        let result = match status.as_deref() {
            None => RequestResult::Unknown,
            Some(COMPLETE_STATUS) => RequestResult::Success,
            Some("client_disconnected" | "cancelled" | "canceled") => RequestResult::Cancelled,
            Some(_) => RequestResult::Failed,
        };
        let status_is_complete = status.as_deref().unwrap_or(COMPLETE_STATUS) == COMPLETE_STATUS;
        let attribution = match self.attribution.filter(|value| !value.is_empty()) {
            Some(reason) => AttributionField::Named(reason.into_boxed_str()),
            None if self.attribution_present => AttributionField::Absent,
            None => AttributionField::Legacy,
        };
        let raw_source = match self.usage_source.as_deref() {
            Some("upstream") => UsageSource::Upstream,
            Some("partial") => UsageSource::Partial,
            Some("estimated") => UsageSource::Estimated,
            Some("none") => UsageSource::None,
            _ => match self.estimated {
                Some(true) => UsageSource::Estimated,
                Some(false) => UsageSource::Upstream,
                None => UsageSource::None,
            },
        };
        let has_any_tokens = self.input_tokens.is_some()
            || self.output_tokens.is_some()
            || self.total_tokens.is_some();
        let source = if raw_source == UsageSource::None || !has_any_tokens {
            UsageSource::None
        } else {
            raw_source
        };
        let cache_status = match self.cache_report_status.as_deref() {
            Some("reported") => CacheStatus::Reported,
            Some("unreported") => CacheStatus::Unreported,
            _ => CacheStatus::Unknown,
        };
        let cached_tokens_trusted = if self.cached_input_tokens_present {
            self.cached_input_tokens.and_then(NonNegNum::trusted)
        } else {
            self.cache_tokens.and_then(NonNegNum::trusted)
        };
        let cached_tokens_count = self
            .cached_input_tokens
            .or(self.cache_tokens)
            .map(NonNegNum::count);
        ParsedShareRecord {
            line_no,
            time_raw: self.time_raw.map(String::into_boxed_str),
            at_ms,
            beijing_day,
            request_id: self
                .request_id
                .filter(|value| !value.is_empty())
                .map(String::into_boxed_str),
            key_id: self
                .key_id
                .filter(|value| !value.is_empty())
                .map(String::into_boxed_str),
            model: self
                .model
                .filter(|value| !value.is_empty())
                .map(String::into_boxed_str),
            status,
            status_is_complete,
            result,
            attribution,
            source,
            cache_status,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cached_tokens_trusted,
            cached_tokens_count,
            reasoning_tokens: self.reasoning_tokens.map(NonNegNum::count),
            duration_ms: self.duration_ms.map(NonNegNum::count),
        }
    }
}

fn filter_value(
    name: &str,
    value: Option<&str>,
    allowed: Option<&[&str]>,
    max_length: usize,
) -> Result<Option<String>, ValueError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_empty() || value.len() > max_length {
        return Err(ValueError(format!("invalid {name} filter")));
    }
    if let Some(allowed) = allowed {
        if !allowed.contains(&value) {
            return Err(ValueError(format!("invalid {name} filter")));
        }
    }
    Ok(Some(value.to_string()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueError(pub String);

impl std::fmt::Display for ValueError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl std::error::Error for ValueError {}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as f64)
        .unwrap_or_default()
}

fn window_cutoff(window: &str, now_ms: f64) -> Result<Option<f64>, ValueError> {
    let seconds = match window {
        "1h" => Some(3600.0),
        "today" => None,
        "24h" => Some(86400.0),
        "7d" => Some(7.0 * 86400.0),
        "30d" => Some(30.0 * 86400.0),
        "all" => None,
        _ => return Err(ValueError("invalid window filter".to_string())),
    };
    if window == "today" {
        let local = beijing()
            .timestamp_millis_opt(now_ms as i64)
            .single()
            .ok_or_else(|| ValueError("invalid window filter".to_string()))?;
        let midnight = local
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .expect("midnight")
            .and_local_timezone(beijing())
            .single();
        return Ok(midnight.map(|value| value.timestamp_millis() as f64));
    }
    Ok(seconds.map(|seconds| now_ms - seconds * 1000.0))
}

#[inline]
fn record_matches(
    record: &ParsedShareRecord,
    cutoff: Option<f64>,
    key_id: Option<&str>,
    model: Option<&str>,
    result: Option<RequestResult>,
) -> bool {
    if let Some(cutoff) = cutoff {
        match record.at_ms {
            Some(at_ms) if (at_ms as f64) >= cutoff => {}
            _ => return false,
        }
    }
    if let Some(key_id) = key_id {
        if key_id == UNATTRIBUTED_FILTER {
            if record.key_id.is_some() {
                return false;
            }
        } else if record.key_id.as_deref() != Some(key_id) {
            return false;
        }
    }
    if let Some(model) = model {
        let record_model = record.model.as_deref().unwrap_or("unknown");
        if record_model != model {
            return false;
        }
    }
    if let Some(result) = result {
        if record.result != result {
            return false;
        }
    }
    true
}

fn filter_echo(
    window: &str,
    key_id: Option<&str>,
    model: Option<&str>,
    result: Option<&str>,
) -> Value {
    json!({
        "window": window,
        "key": key_id,
        "model": model,
        "result": result,
    })
}

#[derive(Debug, Clone)]
struct ReadCoverage {
    ledger_present: bool,
    ledger_readable: bool,
    records_total: usize,
    unparsed_lines: usize,
    truncated: bool,
}

#[derive(Default, Clone)]
struct TokenUsageAcc {
    complete_requests: i64,
    lower_bound_requests: i64,
    estimated_requests: i64,
    unknown_requests: i64,
    input_tokens: i64,
    output_tokens: i64,
    lower_bound_input_tokens: i64,
    lower_bound_output_tokens: i64,
    estimated_input_tokens: i64,
    estimated_output_tokens: i64,
    lower_bound_input_known: i64,
    lower_bound_output_known: i64,
    estimated_input_known: i64,
    estimated_output_known: i64,
    cached_input_tokens: i64,
    cache_reported_requests: i64,
    cache_unreported_requests: i64,
    cache_unknown_requests: i64,
}

impl TokenUsageAcc {
    #[inline]
    fn accumulate(&mut self, record: &ParsedShareRecord) {
        match record.cache_status {
            CacheStatus::Reported => match record.cached_tokens_trusted {
                None => self.cache_unknown_requests += 1,
                Some(cached) => {
                    self.cache_reported_requests += 1;
                    self.cached_input_tokens += cached;
                }
            },
            CacheStatus::Unreported => self.cache_unreported_requests += 1,
            CacheStatus::Unknown => self.cache_unknown_requests += 1,
        }
        let input_tok = record.input_tokens.and_then(NonNegNum::trusted);
        let output_tok = record.output_tokens.and_then(NonNegNum::trusted);
        if record.source == UsageSource::None || (input_tok.is_none() && output_tok.is_none()) {
            self.unknown_requests += 1;
            return;
        }
        if record.source == UsageSource::Upstream
            && input_tok.is_some()
            && output_tok.is_some()
            && record.status_is_complete
        {
            self.complete_requests += 1;
            self.input_tokens += input_tok.unwrap_or_default();
            self.output_tokens += output_tok.unwrap_or_default();
            return;
        }
        if record.source == UsageSource::Estimated {
            self.estimated_requests += 1;
            if let Some(value) = input_tok {
                self.estimated_input_tokens += value;
                self.estimated_input_known += 1;
            }
            if let Some(value) = output_tok {
                self.estimated_output_tokens += value;
                self.estimated_output_known += 1;
            }
        } else {
            self.lower_bound_requests += 1;
            if let Some(value) = input_tok {
                self.lower_bound_input_tokens += value;
                self.lower_bound_input_known += 1;
            }
            if let Some(value) = output_tok {
                self.lower_bound_output_tokens += value;
                self.lower_bound_output_known += 1;
            }
        }
    }

    fn finish(&self, records: i64) -> Value {
        let complete = self.complete_requests > 0;
        let lb_known = self.lower_bound_input_known > 0 || self.lower_bound_output_known > 0;
        let est_known = self.estimated_input_known > 0 || self.estimated_output_known > 0;
        json!({
            "completeRequests": self.complete_requests,
            "lowerBoundRequests": self.lower_bound_requests,
            "estimatedRequests": self.estimated_requests,
            "unknownRequests": self.unknown_requests,
            "inputTokens": if complete { json!(self.input_tokens) } else { Value::Null },
            "outputTokens": if complete { json!(self.output_tokens) } else { Value::Null },
            "totalTokens": if complete { json!(self.input_tokens + self.output_tokens) } else { Value::Null },
            "lowerBoundInputTokens": if self.lower_bound_input_known > 0 { json!(self.lower_bound_input_tokens) } else { Value::Null },
            "lowerBoundOutputTokens": if self.lower_bound_output_known > 0 { json!(self.lower_bound_output_tokens) } else { Value::Null },
            "lowerBoundTokens": if lb_known { json!(self.lower_bound_input_tokens + self.lower_bound_output_tokens) } else { Value::Null },
            "estimatedInputTokens": if self.estimated_input_known > 0 { json!(self.estimated_input_tokens) } else { Value::Null },
            "estimatedOutputTokens": if self.estimated_output_known > 0 { json!(self.estimated_output_tokens) } else { Value::Null },
            "estimatedTokens": if est_known { json!(self.estimated_input_tokens + self.estimated_output_tokens) } else { Value::Null },
            "complete": records > 0 && self.complete_requests == records,
            "cachedInputTokens": if self.cache_reported_requests > 0 { json!(self.cached_input_tokens) } else { Value::Null },
            "cacheReportedRequests": self.cache_reported_requests,
            "cacheUnreportedRequests": self.cache_unreported_requests,
            "cacheUnknownRequests": self.cache_unknown_requests,
        })
    }
}

#[derive(Default, Clone)]
struct SummaryAcc {
    requests: i64,
    unknown_requests: i64,
    input_tokens: i64,
    output_tokens: i64,
    records: i64,
    unknown_time_requests: i64,
    cache_reported_requests: i64,
    cache_unreported_requests: i64,
    cache_unknown_requests: i64,
    token_usage: TokenUsageAcc,
}

impl SummaryAcc {
    #[inline]
    fn add(&mut self, record: &ParsedShareRecord, include_unknown_request: bool) {
        if record.source != UsageSource::None || include_unknown_request {
            self.requests += 1;
        }
        self.records += 1;
        if record.at_ms.is_none() {
            self.unknown_time_requests += 1;
        }
        match record.cache_status {
            CacheStatus::Reported => self.cache_reported_requests += 1,
            CacheStatus::Unreported => self.cache_unreported_requests += 1,
            CacheStatus::Unknown => self.cache_unknown_requests += 1,
        }
        self.token_usage.accumulate(record);
        if record.source == UsageSource::None {
            self.unknown_requests += 1;
            return;
        }
        if let Some(value) = record.input_tokens {
            self.input_tokens += value.count();
        }
        if let Some(value) = record.output_tokens {
            self.output_tokens += value.count();
        }
    }

    fn write_into(&self, target: &mut Map<String, Value>) {
        let token_usage = self.token_usage.finish(self.records);
        let coverage = json!({
            "records": self.records,
            "unknownTimeRequests": self.unknown_time_requests,
            "cacheReportedRequests": self.cache_reported_requests,
            "cacheUnreportedRequests": self.cache_unreported_requests,
            "cacheUnknownRequests": self.cache_unknown_requests,
            "completeUsageRequests": self.token_usage.complete_requests,
            "partialUsageRequests": self.token_usage.lower_bound_requests,
            "estimatedUsageRequests": self.token_usage.estimated_requests,
            "unknownUsageRequests": self.token_usage.unknown_requests,
        });
        target.insert("requests".to_string(), json!(self.requests));
        target.insert("inputTokens".to_string(), json!(self.input_tokens));
        target.insert("outputTokens".to_string(), json!(self.output_tokens));
        target.insert("unknownRequests".to_string(), json!(self.unknown_requests));
        target.insert("coverage".to_string(), coverage);
        target.insert("tokenUsage".to_string(), token_usage);
    }
}

#[derive(Default)]
struct KeyBucketAcc<'a> {
    summary: SummaryAcc,
    models: HashMap<&'a str, SummaryAcc>,
    days: BTreeMap<i32, SummaryAcc>,
    undated: SummaryAcc,
}

impl KeyBucketAcc<'_> {
    fn finish(&self, key_id: Option<&str>) -> Value {
        let mut models: Vec<(&str, &SummaryAcc)> =
            self.models.iter().map(|(&name, acc)| (name, acc)).collect();
        models.sort_by(|(left_name, left_acc), (right_name, right_acc)| {
            right_acc
                .requests
                .cmp(&left_acc.requests)
                .then_with(|| left_name.cmp(right_name))
        });
        let mut result = Map::new();
        result.insert(
            "key_id".to_string(),
            key_id.map(Value::from).unwrap_or(Value::Null),
        );
        self.summary.write_into(&mut result);
        result.insert(
            "models".to_string(),
            Value::Array(
                models
                    .into_iter()
                    .map(|(model, acc)| {
                        let mut value = Map::new();
                        value.insert("model".to_string(), json!(model));
                        acc.write_into(&mut value);
                        Value::Object(value)
                    })
                    .collect(),
            ),
        );
        result.insert(
            "days".to_string(),
            Value::Array(
                self.days
                    .iter()
                    .map(|(&day_index, acc)| {
                        let mut value = Map::new();
                        value.insert("day".to_string(), json!(format_beijing_day(day_index)));
                        acc.write_into(&mut value);
                        Value::Object(value)
                    })
                    .collect(),
            ),
        );
        let undated = if self.undated.records > 0 {
            let mut value = Map::new();
            value.insert("day".to_string(), Value::Null);
            self.undated.write_into(&mut value);
            Value::Object(value)
        } else {
            Value::Null
        };
        result.insert("undated".to_string(), undated);
        Value::Object(result)
    }
}

#[derive(Default)]
struct UsageCounters<'a> {
    records: usize,
    records_scanned: usize,
    attributed: i64,
    unattributed: i64,
    incomplete_requests: i64,
    unknown_usage_requests: i64,
    unknown_time_requests: i64,
    excluded_unknown_time_requests: i64,
    cache_reported_requests: i64,
    cache_unreported_requests: i64,
    cache_unknown_requests: i64,
    result_success: i64,
    result_failed: i64,
    result_cancelled: i64,
    result_unknown: i64,
    attribution_reasons: BTreeMap<&'a str, i64>,
}

fn request_row(record: &ParsedShareRecord) -> Value {
    let (input_tokens, output_tokens, cache_tokens, reasoning_tokens) =
        if record.source == UsageSource::None {
            (None, None, None, None)
        } else {
            (
                record.input_tokens.map(NonNegNum::count),
                record.output_tokens.map(NonNegNum::count),
                if record.cache_status == CacheStatus::Reported {
                    record.cached_tokens_count
                } else {
                    None
                },
                record.reasoning_tokens,
            )
        };
    json!({
        "requestId": record.request_id.as_deref(),
        "time": record.time_raw.as_deref(),
        "day": record.beijing_day.map(format_beijing_day),
        "keyId": record.key_id.as_deref(),
        "model": record.model.as_deref(),
        "status": record.status.as_deref(),
        "result": record.result.as_str(),
        "attribution": record.attribution.row_value(),
        "usageSource": record.source.as_str(),
        "cacheReportStatus": record.cache_status.as_str(),
        "inputTokens": input_tokens,
        "outputTokens": output_tokens,
        "durationMs": record.duration_ms,
        "cacheTokens": cache_tokens,
        "reasoningTokens": reasoning_tokens,
    })
}

struct ParsedShareLedger {
    records: Vec<ParsedShareRecord>,
    unparsed_lines: usize,
}

struct CachedLedgerEntry {
    file_len: u64,
    modified: Option<SystemTime>,
    ended_with_newline: bool,
    next_line_no: usize,
    head_sample: Vec<u8>,
    tail_sample: Vec<u8>,
    ledger: Arc<ParsedShareLedger>,
}

fn read_prefix_samples(file: &mut File, len: u64) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    let head_len = len.min(SAMPLE_BYTES as u64) as usize;
    let mut head = vec![0u8; head_len];
    if head_len > 0 {
        file.seek(SeekFrom::Start(0))?;
        file.read_exact(&mut head)?;
    }
    let tail_len = len.min(SAMPLE_BYTES as u64) as usize;
    let mut tail = vec![0u8; tail_len];
    if tail_len > 0 {
        file.seek(SeekFrom::Start(len - tail_len as u64))?;
        file.read_exact(&mut tail)?;
    }
    Ok((head, tail))
}

fn parse_lines_into(
    text: &str,
    start_line_no: usize,
    records: &mut Vec<ParsedShareRecord>,
    unparsed: &mut usize,
) -> usize {
    let mut line_no = start_line_no;
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            match serde_json::from_str::<RawShareRecord>(trimmed) {
                Ok(raw) => records.push(raw.into_parsed(line_no)),
                Err(_) => *unparsed += 1,
            }
        }
        line_no += 1;
    }
    line_no
}

enum LoadedLedger {
    Missing,
    Unreadable,
    Loaded(Arc<ParsedShareLedger>),
}

fn load_cached_ledger(path: &Path) -> Result<LoadedLedger, ValueError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if name == PRIVATE_LEDGER_BASENAME {
        return Err(ValueError(
            "refusing to read the private chat2api ledger; pass the share ".to_string()
                + "backend ledger explicitly",
        ));
    }
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LoadedLedger::Missing);
        }
        Err(_) => return Ok(LoadedLedger::Unreadable),
    };
    let Ok(meta) = file.metadata() else {
        return Ok(LoadedLedger::Unreadable);
    };
    if !meta.is_file() {
        return Ok(LoadedLedger::Unreadable);
    }
    let file_len = meta.len();
    let modified = meta.modified().ok();
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedLedgerEntry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let cache_key = path.to_path_buf();

    let mut append_base: Option<(u64, usize, Arc<ParsedShareLedger>)> = None;
    if let Ok(guard) = cache.lock() {
        if let Some(entry) = guard.get(&cache_key) {
            if entry.file_len == file_len && entry.modified == modified {
                if let Ok((head, tail)) = read_prefix_samples(&mut file, file_len) {
                    if head == entry.head_sample && tail == entry.tail_sample {
                        return Ok(LoadedLedger::Loaded(Arc::clone(&entry.ledger)));
                    }
                }
            } else if file_len > entry.file_len && entry.ended_with_newline {
                if let Ok((head, tail)) = read_prefix_samples(&mut file, entry.file_len) {
                    if head == entry.head_sample && tail == entry.tail_sample {
                        append_base = Some((
                            entry.file_len,
                            entry.next_line_no,
                            Arc::clone(&entry.ledger),
                        ));
                    }
                }
            }
        }
    }

    let (records, unparsed_lines, next_line_no, ended_with_newline, head_sample, tail_sample) =
        if let Some((base_len, start_line_no, base_ledger)) = append_base {
            let delta_len = (file_len - base_len) as usize;
            let mut appended = Vec::with_capacity(delta_len);
            if file.seek(SeekFrom::Start(base_len)).is_err()
                || file.read_to_end(&mut appended).is_err()
            {
                return Ok(LoadedLedger::Unreadable);
            }
            let Ok(text) = std::str::from_utf8(&appended) else {
                return Ok(LoadedLedger::Unreadable);
            };
            let mut records = base_ledger.records.clone();
            let mut unparsed = base_ledger.unparsed_lines;
            let next_line = parse_lines_into(text, start_line_no, &mut records, &mut unparsed);
            let ended_with_nl = appended.last().copied() == Some(b'\n');
            let Ok((head, tail)) = read_prefix_samples(&mut file, file_len) else {
                return Ok(LoadedLedger::Unreadable);
            };
            (records, unparsed, next_line, ended_with_nl, head, tail)
        } else {
            let mut raw = Vec::with_capacity(file_len as usize);
            if file.seek(SeekFrom::Start(0)).is_err() || file.read_to_end(&mut raw).is_err() {
                return Ok(LoadedLedger::Unreadable);
            }
            let Ok(text) = std::str::from_utf8(&raw) else {
                return Ok(LoadedLedger::Unreadable);
            };
            let est_records = (raw.len() / 220).min(DEFAULT_LIMIT);
            let mut records = Vec::with_capacity(est_records);
            let mut unparsed = 0usize;
            let next_line = parse_lines_into(text, 1, &mut records, &mut unparsed);
            let ended_with_nl = raw.last().copied() == Some(b'\n');
            let head = raw[..raw.len().min(SAMPLE_BYTES)].to_vec();
            let tail = raw[raw.len().saturating_sub(SAMPLE_BYTES)..].to_vec();
            (records, unparsed, next_line, ended_with_nl, head, tail)
        };

    let ledger = Arc::new(ParsedShareLedger {
        records,
        unparsed_lines,
    });
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_CACHED_LEDGERS && !guard.contains_key(&cache_key) {
            guard.clear();
        }
        guard.insert(
            cache_key,
            CachedLedgerEntry {
                file_len,
                modified,
                ended_with_newline,
                next_line_no,
                head_sample,
                tail_sample,
                ledger: Arc::clone(&ledger),
            },
        );
    }
    Ok(LoadedLedger::Loaded(ledger))
}

fn read_ledger_slice(
    path: &Path,
    limit: usize,
) -> Result<(Option<Arc<ParsedShareLedger>>, usize, ReadCoverage), ValueError> {
    match load_cached_ledger(path)? {
        LoadedLedger::Missing => Ok((
            None,
            0,
            ReadCoverage {
                ledger_present: false,
                ledger_readable: false,
                records_total: 0,
                unparsed_lines: 0,
                truncated: false,
            },
        )),
        LoadedLedger::Unreadable => Ok((
            None,
            0,
            ReadCoverage {
                ledger_present: true,
                ledger_readable: false,
                records_total: 0,
                unparsed_lines: 0,
                truncated: false,
            },
        )),
        LoadedLedger::Loaded(ledger) => {
            let total = ledger.records.len();
            let truncated = total > limit;
            let start = if limit == 0 {
                total
            } else {
                total.saturating_sub(limit)
            };
            let coverage = ReadCoverage {
                ledger_present: true,
                ledger_readable: true,
                records_total: total,
                unparsed_lines: ledger.unparsed_lines,
                truncated,
            };
            Ok((Some(ledger), start, coverage))
        }
    }
}

fn coverage_fields(coverage: &ReadCoverage) -> Map<String, Value> {
    let mut fields = Map::new();
    fields.insert("ledgerPresent".to_string(), json!(coverage.ledger_present));
    fields.insert(
        "ledgerReadable".to_string(),
        json!(coverage.ledger_readable),
    );
    fields.insert("recordsTotal".to_string(), json!(coverage.records_total));
    fields.insert("unparsedLines".to_string(), json!(coverage.unparsed_lines));
    fields.insert("truncated".to_string(), json!(coverage.truncated));
    fields
}

fn ledger_basename(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string()
}

fn checked_at() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
}

#[derive(Debug, Default, Clone)]
pub struct UsageFilters {
    pub window: Option<String>,
    pub key_id: Option<String>,
    pub model: Option<String>,
    pub result: Option<String>,
}

pub fn read_share_usage(
    ledger_path: &Path,
    filters: &UsageFilters,
    limit: usize,
    now: Option<f64>,
) -> Result<Value, ValueError> {
    let window = filter_value(
        "window",
        Some(filters.window.as_deref().unwrap_or("all")),
        Some(&SHARE_USAGE_WINDOW_NAMES),
        200,
    )?
    .expect("window");
    let key_filter = filter_value("key", filters.key_id.as_deref(), None, 128)?;
    let model_filter = filter_value("model", filters.model.as_deref(), None, 200)?;
    let result_filter = filter_value(
        "result",
        filters.result.as_deref(),
        Some(&SHARE_REQUEST_RESULTS),
        200,
    )?;
    let result_enum = result_filter.as_deref().and_then(RequestResult::from_filter);
    let now_ms = now.map(|now| now * 1000.0).unwrap_or_else(now_ms);
    let cutoff = window_cutoff(&window, now_ms)?;
    let (ledger_opt, slice_start, read_coverage) = read_ledger_slice(ledger_path, limit)?;
    let empty_slice: &[ParsedShareRecord] = &[];
    let slice = ledger_opt
        .as_deref()
        .map(|ledger| &ledger.records[slice_start..])
        .unwrap_or(empty_slice);

    let mut counters = UsageCounters {
        records_scanned: slice.len(),
        ..UsageCounters::default()
    };
    let mut buckets: HashMap<Option<&str>, KeyBucketAcc<'_>> = HashMap::new();

    for record in slice {
        if !record_matches(
            record,
            cutoff,
            key_filter.as_deref(),
            model_filter.as_deref(),
            result_enum,
        ) {
            if cutoff.is_some() && record.at_ms.is_none() {
                counters.excluded_unknown_time_requests += 1;
            }
            continue;
        }
        counters.records += 1;
        let key_id = record.key_id.as_deref();
        if key_id.is_some() {
            counters.attributed += 1;
        } else {
            counters.unattributed += 1;
            *counters
                .attribution_reasons
                .entry(record.attribution.unattributed_reason())
                .or_insert(0) += 1;
        }
        if !record.status_is_complete {
            counters.incomplete_requests += 1;
        }
        match record.result {
            RequestResult::Success => counters.result_success += 1,
            RequestResult::Failed => counters.result_failed += 1,
            RequestResult::Cancelled => counters.result_cancelled += 1,
            RequestResult::Unknown => counters.result_unknown += 1,
        }
        if record.at_ms.is_none() {
            counters.unknown_time_requests += 1;
        }
        match record.cache_status {
            CacheStatus::Reported => counters.cache_reported_requests += 1,
            CacheStatus::Unreported => counters.cache_unreported_requests += 1,
            CacheStatus::Unknown => counters.cache_unknown_requests += 1,
        }
        if record.source == UsageSource::None {
            counters.unknown_usage_requests += 1;
        }

        let bucket = buckets.entry(key_id).or_default();
        let model = record.model.as_deref().unwrap_or("unknown");
        bucket.models.entry(model).or_default().add(record, false);
        if let Some(day_index) = record.beijing_day {
            bucket.days.entry(day_index).or_default().add(record, false);
        } else {
            bucket.undated.add(record, false);
        }
        bucket.summary.add(record, true);
    }

    let mut keys: Vec<(&str, &KeyBucketAcc<'_>)> = buckets
        .iter()
        .filter_map(|(&key_id, bucket)| key_id.map(|id| (id, bucket)))
        .collect();
    keys.sort_by(|(left_key, left_bucket), (right_key, right_bucket)| {
        right_bucket
            .summary
            .requests
            .cmp(&left_bucket.summary.requests)
            .then_with(|| left_key.cmp(right_key))
    });
    let unattributed = buckets
        .get(&None)
        .map(|bucket| bucket.finish(None))
        .unwrap_or_else(|| KeyBucketAcc::default().finish(None));
    let coverage = finish_coverage(&counters, &read_coverage, limit, ledger_path);
    let results = json!({
        "success": counters.result_success,
        "failed": counters.result_failed,
        "cancelled": counters.result_cancelled,
        "unknown": counters.result_unknown,
        "total": counters.result_success
            + counters.result_failed
            + counters.result_cancelled
            + counters.result_unknown,
        "coverage": {"unknownResult": counters.result_unknown},
    });
    Ok(json!({
        "requests": counters.records,
        "keys": keys
            .into_iter()
            .map(|(key_id, bucket)| bucket.finish(Some(key_id)))
            .collect::<Vec<_>>(),
        "unattributed": unattributed,
        "checkedAt": checked_at(),
        "filters": filter_echo(
            &window,
            key_filter.as_deref(),
            model_filter.as_deref(),
            result_filter.as_deref(),
        ),
        "results": results,
        "coverage": coverage,
    }))
}

fn finish_coverage(
    counters: &UsageCounters<'_>,
    read_coverage: &ReadCoverage,
    limit: usize,
    ledger_path: &Path,
) -> Value {
    let mut result = coverage_fields(read_coverage);
    result.insert("ledger".to_string(), json!(ledger_basename(ledger_path)));
    result.insert("limit".to_string(), json!(limit));
    result.insert("recordsScanned".to_string(), json!(counters.records_scanned));
    result.insert("recordsMatched".to_string(), json!(counters.records));
    result.insert("records".to_string(), json!(counters.records));
    result.insert("attributed".to_string(), json!(counters.attributed));
    result.insert("unattributed".to_string(), json!(counters.unattributed));
    result.insert(
        "incompleteRequests".to_string(),
        json!(counters.incomplete_requests),
    );
    result.insert(
        "unknownUsageRequests".to_string(),
        json!(counters.unknown_usage_requests),
    );
    result.insert(
        "unknownTimeRequests".to_string(),
        json!(counters.unknown_time_requests),
    );
    result.insert(
        "excludedUnknownTimeRequests".to_string(),
        json!(counters.excluded_unknown_time_requests),
    );
    result.insert(
        "cacheReportedRequests".to_string(),
        json!(counters.cache_reported_requests),
    );
    result.insert(
        "cacheUnreportedRequests".to_string(),
        json!(counters.cache_unreported_requests),
    );
    result.insert(
        "cacheUnknownRequests".to_string(),
        json!(counters.cache_unknown_requests),
    );
    result.insert(
        "attributionReasons".to_string(),
        json!(counters.attribution_reasons),
    );
    Value::Object(result)
}

pub fn read_share_requests(
    ledger_path: &Path,
    filters: &UsageFilters,
    cursor: Option<&str>,
    limit: i64,
    now: Option<f64>,
) -> Result<Value, ValueError> {
    if !(1..=SHARE_REQUEST_PAGE_MAX).contains(&limit) {
        return Err(ValueError(format!(
            "limit must be an integer in 1..{SHARE_REQUEST_PAGE_MAX}"
        )));
    }
    let window = filter_value(
        "window",
        Some(filters.window.as_deref().unwrap_or("all")),
        Some(&SHARE_USAGE_WINDOW_NAMES),
        200,
    )?
    .expect("window");
    let key_id = filter_value("key", filters.key_id.as_deref(), None, 128)?;
    let model = filter_value("model", filters.model.as_deref(), None, 200)?;
    let result_filter = filter_value(
        "result",
        filters.result.as_deref(),
        Some(&SHARE_REQUEST_RESULTS),
        200,
    )?;
    let result_enum = result_filter.as_deref().and_then(RequestResult::from_filter);
    let cursor_line = match cursor {
        None => None,
        Some(cursor) => {
            if cursor.is_empty() || !cursor.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(ValueError("invalid cursor".to_string()));
            }
            let line = cursor
                .parse::<usize>()
                .map_err(|_| ValueError("invalid cursor".to_string()))?;
            Some(line)
        }
    };
    let now_ms = now.map(|now| now * 1000.0).unwrap_or_else(now_ms);
    let cutoff = window_cutoff(&window, now_ms)?;
    let (ledger_opt, slice_start, read_coverage) = read_ledger_slice(ledger_path, DEFAULT_LIMIT)?;
    let empty_slice: &[ParsedShareRecord] = &[];
    let numbered = ledger_opt
        .as_deref()
        .map(|ledger| &ledger.records[slice_start..])
        .unwrap_or(empty_slice);

    let limit_usize = limit as usize;
    let mut page: Vec<&ParsedShareRecord> = Vec::with_capacity(limit_usize);
    let mut matched_total = 0usize;
    let mut excluded_unknown_time = 0usize;
    for record in numbered.iter().rev() {
        if !record_matches(
            record,
            cutoff,
            key_id.as_deref(),
            model.as_deref(),
            result_enum,
        ) {
            if cutoff.is_some() && record.at_ms.is_none() {
                excluded_unknown_time += 1;
            }
            continue;
        }
        if let Some(cursor_line) = cursor_line {
            if record.line_no >= cursor_line {
                continue;
            }
        }
        matched_total += 1;
        if page.len() < limit_usize {
            page.push(record);
        }
    }
    let has_more = matched_total > limit_usize;
    let next_cursor = if has_more && !page.is_empty() {
        Some(page[page.len() - 1].line_no.to_string())
    } else {
        None
    };
    let mut coverage = coverage_fields(&read_coverage);
    coverage.insert("ledger".to_string(), json!(ledger_basename(ledger_path)));
    coverage.insert("readLimit".to_string(), json!(DEFAULT_LIMIT));
    coverage.insert("limit".to_string(), json!(limit));
    coverage.insert("recordsScanned".to_string(), json!(numbered.len()));
    coverage.insert("recordsMatched".to_string(), json!(matched_total));
    coverage.insert("recordsReturned".to_string(), json!(page.len()));
    coverage.insert(
        "olderRecordsUnread".to_string(),
        json!(read_coverage.truncated),
    );
    coverage.insert(
        "excludedUnknownTimeRequests".to_string(),
        json!(excluded_unknown_time),
    );
    coverage.insert(
        "filters".to_string(),
        filter_echo(
            &window,
            key_id.as_deref(),
            model.as_deref(),
            result_filter.as_deref(),
        ),
    );
    let page_counters = page_counters(&page);
    for (field, value) in page_counters {
        coverage.insert(field, value);
    }
    let rows: Vec<Value> = page.iter().map(|record| request_row(record)).collect();
    Ok(json!({
        "rows": rows,
        "nextCursor": next_cursor,
        "truncated": has_more || read_coverage.truncated,
        "checkedAt": checked_at(),
        "filters": filter_echo(
            &window,
            key_id.as_deref(),
            model.as_deref(),
            result_filter.as_deref(),
        ),
        "coverage": coverage,
    }))
}

fn page_counters(page: &[&ParsedShareRecord]) -> Map<String, Value> {
    let mut attributed_requests: i64 = 0;
    let mut unattributed_requests: i64 = 0;
    let mut unknown_usage_requests: i64 = 0;
    let mut cache_reported_requests: i64 = 0;
    let mut cache_unreported_requests: i64 = 0;
    let mut cache_unknown_requests: i64 = 0;
    let mut reasons: BTreeMap<&str, i64> = BTreeMap::new();
    for record in page {
        if record.key_id.is_some() {
            attributed_requests += 1;
        } else {
            unattributed_requests += 1;
            *reasons
                .entry(record.attribution.unattributed_reason())
                .or_insert(0) += 1;
        }
        match record.cache_status {
            CacheStatus::Reported => cache_reported_requests += 1,
            CacheStatus::Unreported => cache_unreported_requests += 1,
            CacheStatus::Unknown => cache_unknown_requests += 1,
        }
        if record.source == UsageSource::None {
            unknown_usage_requests += 1;
        }
    }
    let mut counters = Map::new();
    counters.insert(
        "attributedRequests".to_string(),
        json!(attributed_requests),
    );
    counters.insert(
        "unattributedRequests".to_string(),
        json!(unattributed_requests),
    );
    counters.insert(
        "unknownUsageRequests".to_string(),
        json!(unknown_usage_requests),
    );
    counters.insert(
        "cacheReportedRequests".to_string(),
        json!(cache_reported_requests),
    );
    counters.insert(
        "cacheUnreportedRequests".to_string(),
        json!(cache_unreported_requests),
    );
    counters.insert(
        "cacheUnknownRequests".to_string(),
        json!(cache_unknown_requests),
    );
    counters.insert("attributionReasons".to_string(), json!(reasons));
    counters
}

/// Attach the whitelisted Key names/deleted state used by both usage read
/// faces. A missing/unreadable management store keeps every label `null`.
pub fn attach_key_labels(
    payload: &mut Value,
    rows_key: &str,
    id_key: &str,
    store_path: Option<&PathBuf>,
) {
    let wanted: std::collections::BTreeSet<String> = payload
        .get(rows_key)
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|entry| entry.get(id_key))
                .filter_map(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let labels = if wanted.is_empty() {
        None
    } else {
        store_path.and_then(|path| read_key_labels(path, &wanted).ok())
    };
    if let Some(rows) = payload.get_mut(rows_key).and_then(Value::as_array_mut) {
        for entry in rows {
            let Some(entry) = entry.as_object_mut() else {
                continue;
            };
            let key_id = entry.get(id_key).and_then(Value::as_str);
            let label =
                key_id.and_then(|key_id| labels.as_ref().and_then(|labels| labels.get(key_id)));
            match label {
                None => {
                    entry.insert("keyName".to_string(), Value::Null);
                    entry.insert("deleted".to_string(), Value::Null);
                }
                Some(label) => {
                    entry.insert("keyName".to_string(), json!(label.name));
                    entry.insert("deleted".to_string(), json!(label.deleted));
                }
            }
        }
    }
    if let Some(coverage) = payload.get_mut("coverage").and_then(Value::as_object_mut) {
        coverage.insert(
            "keyNames".to_string(),
            labels
                .as_ref()
                .map(|labels| json!(labels.len()))
                .unwrap_or(Value::Null),
        );
    }
}

/// Test seam: one usage summary from an in-memory ledger.
pub fn usage_summary_for_tests(
    ledger_path: &Path,
    filters: &UsageFilters,
    limit: usize,
    now: Option<f64>,
) -> Result<Value, ValueError> {
    read_share_usage(ledger_path, filters, limit, now)
}

/// Test seam: one request page from an in-memory ledger.
pub fn usage_requests_for_tests(
    ledger_path: &Path,
    filters: &UsageFilters,
    cursor: Option<&str>,
    limit: i64,
    now: Option<f64>,
) -> Result<Value, ValueError> {
    read_share_requests(ledger_path, filters, cursor, limit, now)
}
