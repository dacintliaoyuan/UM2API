//! Fast cached ledger analytics for the desktop app (extracted from the retired
//! local 8001 console so `um-desktop` no longer depends on `um-console` / SQLite).
//!
//! Reads the instance's private `usage.jsonl` with:
//! - bounded 32 MiB / 200,000-record tail semantics identical to the contract;
//! - zero-DOM typed `Deserialize` + zero-allocation ASCII timestamp parsing;
//! - an in-memory incremental file cache validated by `(size, mtime, head/tail hash)`;
//! - binary-searched time windows, streaming reading accumulators, and lazy
//!   reverse-chronological row-digest hashing for paginated request views.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet};
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeZone};
use ring::digest::{Context as Sha256Context, SHA256};
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::{json, Map, Value};

mod overview;
pub use overview::{desktop_overview, DesktopOverview};

pub const UM_WINDOWS: [&str; 5] = ["today", "24h", "7d", "30d", "all"];
pub const UM_RESULTS: [&str; 6] = [
    "success",
    "failed",
    "truncated",
    "client_disconnected",
    "cancelled",
    "unknown",
];
pub const UM_RETRY_STATUSES: [&str; 2] = [
    "upstream_transient_retried",
    "degenerate_repetition_retried",
];
pub const UM_TRUNCATED_STATUSES: [&str; 3] = [
    "upstream_missing_finish_reason",
    "upstream_eof_without_done",
    "aggregate_upstream_missing_terminal",
];
pub const UM_MAX_PAGE: i64 = 100;
pub const UM_MAX_SEARCH_CHARS: usize = 120;
pub const UM_MAX_READ_BYTES: u64 = 32 * 1024 * 1024;
pub const UM_LEDGER_RECORD_LIMIT: usize = 200_000;

const CACHE_MAX_ENTRIES: usize = 16;
const SIGNATURE_BYTES: usize = 256;
const BEIJING_OFFSET_SECS: i64 = 8 * 3600;
const DAY_SECS: i64 = 86_400;

#[derive(Debug, Clone)]
pub struct UmQueryError(pub String);

impl std::fmt::Display for UmQueryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl std::error::Error for UmQueryError {}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NumberValue {
    Int(i64),
    Float(f64),
}

impl NumberValue {
    fn as_f64(self) -> f64 {
        match self {
            Self::Int(value) => value as f64,
            Self::Float(value) => value,
        }
    }

    fn to_json(self) -> Value {
        match self {
            Self::Int(value) => json!(value),
            Self::Float(value) => json!(value),
        }
    }

    fn is_float(self) -> bool {
        matches!(self, Self::Float(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadingKind {
    Exact,
    AtLeast,
    Estimate,
    Unreported,
    Unknown,
    Missing,
}

impl ReadingKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::AtLeast => "atLeast",
            Self::Estimate => "estimate",
            Self::Unreported => "unreported",
            Self::Unknown => "unknown",
            Self::Missing => "missing",
        }
    }

    fn carries_value(self) -> bool {
        matches!(self, Self::Exact | Self::AtLeast | Self::Estimate)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub kind: ReadingKind,
    pub value: Option<NumberValue>,
    pub note: Option<String>,
}

impl Reading {
    fn new(kind: ReadingKind, value: Option<NumberValue>, note: Option<String>) -> Self {
        Self { kind, value, note }
    }

    pub fn exact_int(value: i64) -> Self {
        Self::new(ReadingKind::Exact, Some(NumberValue::Int(value)), None)
    }

    pub fn exact_float(value: f64) -> Self {
        Self::new(ReadingKind::Exact, Some(NumberValue::Float(value)), None)
    }

    pub fn at_least_int(value: i64, note: &str) -> Self {
        Self::new(
            ReadingKind::AtLeast,
            Some(NumberValue::Int(value)),
            Some(note.to_string()),
        )
    }

    pub fn at_least_float(value: f64, note: &str) -> Self {
        Self::new(
            ReadingKind::AtLeast,
            Some(NumberValue::Float(value)),
            Some(note.to_string()),
        )
    }

    pub fn estimate_float(value: f64, note: &str) -> Self {
        Self::new(
            ReadingKind::Estimate,
            Some(NumberValue::Float(value)),
            Some(note.to_string()),
        )
    }

    pub fn unreported(note: &str) -> Self {
        Self::new(ReadingKind::Unreported, None, Some(note.to_string()))
    }

    pub fn unknown(note: &str) -> Self {
        Self::new(ReadingKind::Unknown, None, Some(note.to_string()))
    }

    pub fn missing(note: &str) -> Self {
        Self::new(ReadingKind::Missing, None, Some(note.to_string()))
    }

    pub fn to_json(&self) -> Value {
        let mut payload = Map::new();
        payload.insert("kind".to_string(), json!(self.kind.as_str()));
        if let Some(value) = self.value {
            payload.insert("value".to_string(), value.to_json());
        }
        if let Some(note) = &self.note {
            payload.insert("note".to_string(), json!(note));
        }
        Value::Object(payload)
    }
}

/// Streaming zero-intermediate-Vec equivalent of `sum_readings`.
#[derive(Default)]
struct ReadingAccumulator {
    count: usize,
    value_count: usize,
    any_float: bool,
    total_int: i64,
    total_float: f64,
    has_gap_or_at_least: bool,
    has_estimate: bool,
    has_unknown: bool,
    has_unreported: bool,
    notes: Vec<String>,
    notes_chars: usize,
}

impl ReadingAccumulator {
    fn push_note(&mut self, note: &str) {
        if note.is_empty() || self.notes_chars >= 240 {
            return;
        }
        if !self.notes.iter().any(|existing| existing == note) {
            if !self.notes.is_empty() {
                self.notes_chars += 1; // '；'
            }
            self.notes_chars += note.chars().count();
            self.notes.push(note.to_string());
        }
    }

    fn push(&mut self, reading: &Reading) {
        self.count += 1;
        if let Some(note) = &reading.note {
            self.push_note(note);
        }
        if reading.kind.carries_value() {
            self.value_count += 1;
            if let Some(value) = reading.value {
                if value.is_float() {
                    if !self.any_float {
                        self.total_float = self.total_int as f64;
                        self.any_float = true;
                    }
                    self.total_float += value.as_f64();
                } else if self.any_float {
                    self.total_float += value.as_f64();
                } else {
                    self.total_int = self.total_int.saturating_add(match value {
                        NumberValue::Int(v) => v,
                        NumberValue::Float(v) => v as i64,
                    });
                }
            }
        }
        match reading.kind {
            ReadingKind::AtLeast => self.has_gap_or_at_least = true,
            ReadingKind::Unknown => {
                self.has_gap_or_at_least = true;
                self.has_unknown = true;
            }
            ReadingKind::Unreported => {
                self.has_gap_or_at_least = true;
                self.has_unreported = true;
            }
            ReadingKind::Missing => self.has_gap_or_at_least = true,
            ReadingKind::Estimate => self.has_estimate = true,
            ReadingKind::Exact => {}
        }
    }

    /// Fast inline path for summing `token_reading(event, side)` without allocating
    /// a `Reading` struct or `String` note for the common exact-upstream case.
    fn push_token(&mut self, event: &Event, side: &str) {
        let value = if side == "input" {
            event.input_tokens
        } else {
            event.output_tokens
        };
        if is_zero_consumption_rejection(event) {
            self.count += 1;
            self.value_count += 1;
            return;
        }
        if event.usage_source.as_deref() == Some("none") {
            self.count += 1;
            self.has_gap_or_at_least = true;
            self.has_unknown = true;
            if self.notes_chars < 240 {
                let note = if side == "input" {
                    "上游没有报告 input Token（写端记为 0 表示未知）"
                } else {
                    "上游没有报告 output Token（写端记为 0 表示未知）"
                };
                self.push_note(note);
            }
            return;
        }
        let Some(value) = value else {
            self.count += 1;
            self.has_gap_or_at_least = true;
            self.has_unknown = true;
            if self.notes_chars < 240 {
                let note = if side == "input" {
                    "旧记录缺少 input Token 字段"
                } else {
                    "旧记录缺少 output Token 字段"
                };
                self.push_note(note);
            }
            return;
        };
        self.count += 1;
        self.value_count += 1;
        if self.any_float {
            self.total_float += value as f64;
        } else {
            self.total_int = self.total_int.saturating_add(value);
        }
        if event.estimated || event.usage_source.as_deref() == Some("estimated") {
            self.has_estimate = true;
            self.push_note("本地估算，不是上游报告值");
        } else if event.usage_source.as_deref() == Some("partial") {
            self.has_gap_or_at_least = true;
            self.push_note("上游只报告了一侧，另一侧为本地估算");
        }
    }

    /// Fast inline path for summing `total_reading(event)` = input + output.
    fn push_total_tokens(&mut self, event: &Event) {
        if is_zero_consumption_rejection(event) {
            self.count += 1;
            self.value_count += 1;
            return;
        }
        // Note: `total_reading(event)` is `sum_readings(&[input, output])`.
        // Fast path: common upstream-exact row with both sides present.
        if !event.estimated
            && event.usage_source.as_deref() != Some("none")
            && event.usage_source.as_deref() != Some("estimated")
            && event.usage_source.as_deref() != Some("partial")
        {
            if let (Some(inp), Some(out)) = (event.input_tokens, event.output_tokens) {
                self.count += 1;
                self.value_count += 1;
                let sum = inp.saturating_add(out);
                if self.any_float {
                    self.total_float += sum as f64;
                } else {
                    self.total_int = self.total_int.saturating_add(sum);
                }
                return;
            }
        }
        let reading = total_reading(event);
        self.push(&reading);
    }

    fn push_cache(&mut self, event: &Event) {
        match event.cache_report_status.as_deref() {
            Some("reported") => match event.cache_tokens {
                Some(value) => {
                    self.count += 1;
                    self.value_count += 1;
                    if self.any_float {
                        self.total_float += value as f64;
                    } else {
                        self.total_int = self.total_int.saturating_add(value);
                    }
                }
                None => {
                    self.count += 1;
                    self.has_gap_or_at_least = true;
                    self.has_unknown = true;
                    self.push_note("缓存报告状态为 reported 但缓存字段缺失");
                }
            },
            Some("unreported") => {
                if is_zero_consumption_rejection(event) {
                    // 网关本地拒接或未调通上游的 0 消耗请求不会产生上游缓存报告，
                    // 不应拖累其余成功请求的缓存读数为下界（若全为这类请求仍按未报告处理）。
                    self.count += 1;
                    self.has_unreported = true;
                    return;
                }
                self.count += 1;
                self.has_gap_or_at_least = true;
                self.has_unreported = true;
                self.push_note("上游没有报告缓存");
            }
            _ => {
                self.count += 1;
                self.has_gap_or_at_least = true;
                self.has_unknown = true;
                self.push_note("旧记录没有缓存报告状态（Q11 unknown）");
            }
        }
    }

    fn push_reasoning(&mut self, event: &Event) {
        let Some(value) = event.reasoning_tokens else {
            self.count += 1;
            self.has_gap_or_at_least = true;
            self.has_unknown = true;
            self.push_note("旧记录缺少思考 Token 字段；已计入输出，不重复相加");
            return;
        };
        self.count += 1;
        if value > 0 {
            self.value_count += 1;
            if self.any_float {
                self.total_float += value as f64;
            } else {
                self.total_int = self.total_int.saturating_add(value);
            }
            self.push_note("已计入输出，不重复相加");
        } else {
            self.has_gap_or_at_least = true;
            self.has_unreported = true;
            self.push_note("上游没有报告思考 Token（写端把缺失折为 0；已计入输出）");
        }
    }

    fn finish(self) -> Reading {
        if self.count == 0 {
            return Reading::exact_int(0);
        }
        let note = if self.notes.is_empty() {
            None
        } else {
            let joined = self.notes.join("；");
            Some(joined.chars().take(240).collect::<String>())
        };
        if self.value_count == 0 {
            if self.has_unknown {
                return Reading::unknown(note.as_deref().unwrap_or("部分记录没有可用数值"));
            }
            if self.has_unreported {
                return Reading::new(
                    ReadingKind::Unreported,
                    None,
                    note.or_else(|| Some("没有报告该数值".to_string())),
                );
            }
            return Reading::new(
                ReadingKind::Missing,
                None,
                note.or_else(|| Some("没有该数值".to_string())),
            );
        }
        let total = if self.any_float {
            NumberValue::Float(self.total_float)
        } else {
            NumberValue::Int(self.total_int)
        };
        if self.has_gap_or_at_least {
            return Reading::new(
                ReadingKind::AtLeast,
                Some(total),
                note.or_else(|| Some("部分记录缺少数值，合计为下界".to_string())),
            );
        }
        if self.has_estimate {
            return Reading::new(
                ReadingKind::Estimate,
                Some(total),
                note.or_else(|| Some("含估算值".to_string())),
            );
        }
        Reading::new(ReadingKind::Exact, Some(total), None)
    }
}

fn sum_readings(readings: &[Reading]) -> Reading {
    let mut acc = ReadingAccumulator::default();
    for reading in readings {
        acc.push(reading);
    }
    acc.finish()
}

fn lower_bound(reading: &Reading, note: &str) -> Reading {
    if matches!(reading.kind, ReadingKind::Exact | ReadingKind::Estimate) {
        return Reading::new(
            ReadingKind::AtLeast,
            Some(reading.value.unwrap_or(NumberValue::Int(0))),
            Some(note.to_string()),
        );
    }
    reading.clone()
}

fn sample_reading(reading: &Reading) -> Reading {
    if reading.kind == ReadingKind::Exact {
        return Reading::new(
            ReadingKind::Estimate,
            Some(reading.value.unwrap_or(NumberValue::Int(0))),
            Some("账本不完整：按已读样本的整次平均".to_string()),
        );
    }
    reading.clone()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurationState {
    Ok,
    Missing,
    Invalid,
}

#[derive(Debug, Clone)]
pub struct Event {
    pub ms: Option<f64>,
    pub model: String,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub duration_ms: Option<i64>,
    pub duration_state: DurationState,
    pub first_token_ms: Option<i64>,
    pub stream: Option<bool>,
    pub request_source: Option<String>,
    pub desktop_retained: Option<String>,
    pub desktop_trace: Vec<(i64, String)>,
    pub status: Option<Value>,
    pub cache_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub cache_report_status: Option<String>,
    pub request_id: Option<String>,
    pub usage_source: Option<String>,
    pub estimated: bool,
}

impl Event {
    pub(crate) fn visible_in_usage(&self) -> bool {
        self.desktop_retained.as_deref() != Some("requests")
    }

    pub(crate) fn visible_in_requests(&self) -> bool {
        self.desktop_retained.as_deref() != Some("usage")
    }

    fn effective_output_tokens(&self, mask_none: bool) -> Option<i64> {
        if mask_none && self.usage_source.as_deref() == Some("none") {
            None
        } else {
            self.output_tokens
        }
    }
}

/// Immutable parsed ledger snapshot shared across queries via `Arc`.
#[derive(Debug, Default)]
pub struct CachedLedger {
    /// Undated events (`ms == None`) come first (`0..dated_start`), followed by
    /// dated events (`dated_start..`) sorted ascending by `ms`.
    pub events: Vec<Event>,
    pub dated_start: usize,
    pub ledger_present: bool,
    pub errors: Vec<Value>,
    pub truncated: bool,
    pub trusted: bool,
    /// Indices into `events` of retry rows keyed by valid 32-hex `request_id`.
    retries_by_id: HashMap<String, Vec<usize>>,
}

impl CachedLedger {
    pub(crate) fn from_events(
        mut events: Vec<Event>,
        ledger_present: bool,
        errors: Vec<Value>,
        truncated: bool,
        trusted: bool,
    ) -> Self {
        events.sort_by(|left, right| match (left.ms, right.ms) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Less,
            (Some(_), None) => std::cmp::Ordering::Greater,
            (Some(a), Some(b)) => a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal),
        });
        let dated_start = events.partition_point(|event| event.ms.is_none());
        let retries_by_id = build_retry_index(&events);
        Self {
            events,
            dated_start,
            ledger_present,
            errors,
            truncated,
            trusted,
            retries_by_id,
        }
    }

    /// O(log N) slice of all events with `start <= ms < end`.
    pub(crate) fn window_slice(&self, start: f64, end: f64) -> &[Event] {
        let dated = &self.events[self.dated_start..];
        let lo = dated.partition_point(|event| event.ms.unwrap_or(f64::NEG_INFINITY) < start);
        let hi =
            dated[lo..].partition_point(|event| event.ms.unwrap_or(f64::NEG_INFINITY) < end) + lo;
        &dated[lo..hi]
    }

    fn retries_for<'a>(
        &'a self,
        request_id: &str,
        source: RequestSource,
        require_request_visible: bool,
    ) -> Vec<&'a Event> {
        let Some(indices) = self.retries_by_id.get(request_id) else {
            return Vec::new();
        };
        indices
            .iter()
            .filter_map(|&idx| {
                let event = self.events.get(idx)?;
                if !source.matches(event) {
                    return None;
                }
                if require_request_visible && !event.visible_in_requests() {
                    return None;
                }
                Some(event)
            })
            .collect()
    }

    fn has_retry_for(
        &self,
        request_id: &str,
        source: RequestSource,
        require_request_visible: bool,
    ) -> bool {
        let Some(indices) = self.retries_by_id.get(request_id) else {
            return false;
        };
        indices.iter().any(|&idx| {
            self.events.get(idx).is_some_and(|event| {
                source.matches(event) && (!require_request_visible || event.visible_in_requests())
            })
        })
    }
}

fn build_retry_index(events: &[Event]) -> HashMap<String, Vec<usize>> {
    let mut map: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, event) in events.iter().enumerate() {
        if !is_retry(event) {
            continue;
        }
        if let Some(id) = valid_request_id(event.request_id.as_deref()) {
            map.entry(id).or_default().push(idx);
        }
    }
    map
}

// ------------------------------------------------------------------
// Zero-DOM typed JSONL parser matching the exact original semantics
// ------------------------------------------------------------------

enum FlexibleInt {
    Valid(i64),
    Null,
    Invalid,
}

impl<'de> Deserialize<'de> for FlexibleInt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IntVisitor;
        impl<'de> Visitor<'de> for IntVisitor {
            type Value = FlexibleInt;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("integer, string, or arbitrary JSON value")
            }
            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
                Ok(FlexibleInt::Valid(v))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
                Ok(i64::try_from(v)
                    .map(FlexibleInt::Valid)
                    .unwrap_or(FlexibleInt::Invalid))
            }
            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(FlexibleInt::Invalid)
            }
            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(FlexibleInt::Invalid)
            }
            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(v.trim()
                    .parse::<i64>()
                    .map(FlexibleInt::Valid)
                    .unwrap_or(FlexibleInt::Invalid))
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(FlexibleInt::Null)
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(FlexibleInt::Null)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<de::IgnoredAny>()?.is_some() {}
                Ok(FlexibleInt::Invalid)
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map
                    .next_entry::<de::IgnoredAny, de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(FlexibleInt::Invalid)
            }
        }
        deserializer.deserialize_any(IntVisitor)
    }
}

impl FlexibleInt {
    fn as_opt(self) -> Option<i64> {
        match self {
            Self::Valid(v) => Some(v),
            _ => None,
        }
    }
}

struct OptStr(Option<String>);

impl<'de> Deserialize<'de> for OptStr {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StrVisitor;
        impl<'de> Visitor<'de> for StrVisitor {
            type Value = OptStr;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("optional string")
            }
            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(OptStr(Some(v.to_owned())))
            }
            fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
                Ok(OptStr(Some(v)))
            }
            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(OptStr(None))
            }
            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OptStr(None))
            }
            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OptStr(None))
            }
            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(OptStr(None))
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(OptStr(None))
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(OptStr(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<de::IgnoredAny>()?.is_some() {}
                Ok(OptStr(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map
                    .next_entry::<de::IgnoredAny, de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(OptStr(None))
            }
        }
        deserializer.deserialize_any(StrVisitor)
    }
}

struct OptBool(Option<bool>);

impl<'de> Deserialize<'de> for OptBool {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BoolVisitor;
        impl<'de> Visitor<'de> for BoolVisitor {
            type Value = OptBool;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("optional bool")
            }
            fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
                Ok(OptBool(Some(v)))
            }
            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OptBool(None))
            }
            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OptBool(None))
            }
            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(OptBool(None))
            }
            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(OptBool(None))
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(OptBool(None))
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(OptBool(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<de::IgnoredAny>()?.is_some() {}
                Ok(OptBool(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map
                    .next_entry::<de::IgnoredAny, de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(OptBool(None))
            }
        }
        deserializer.deserialize_any(BoolVisitor)
    }
}

struct ModelField(String);

impl<'de> Deserialize<'de> for ModelField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Ok(ModelField(match value {
            Value::String(text) => text,
            Value::Null => "unknown".to_string(),
            other => other.to_string(),
        }))
    }
}

struct DesktopTraceField(Vec<(i64, String)>);

impl<'de> Deserialize<'de> for DesktopTraceField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let rows = value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| Some((item["at"].as_i64()?, item["event"].as_str()?.to_owned())))
            .collect();
        Ok(DesktopTraceField(rows))
    }
}

fn parse_event_line(line: &str) -> Option<Event> {
    struct EventVisitor;
    impl<'de> Visitor<'de> for EventVisitor {
        type Value = Event;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("JSON object ledger row")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut ms: Option<f64> = None;
            let mut model: Option<String> = None;
            let mut input_tokens: Option<i64> = None;
            let mut output_tokens: Option<i64> = None;
            let mut duration_ms: Option<i64> = None;
            let mut duration_state = DurationState::Missing;
            let mut first_token_ms: Option<i64> = None;
            let mut stream: Option<bool> = None;
            let mut request_source: Option<String> = None;
            let mut desktop_retained: Option<String> = None;
            let mut desktop_trace: Vec<(i64, String)> = Vec::new();
            let mut status: Option<Value> = None;
            let mut cached_input_tokens: Option<i64> = None;
            let mut cache_tokens: Option<i64> = None;
            let mut reasoning_tokens: Option<i64> = None;
            let mut cache_report_status: Option<String> = None;
            let mut request_id: Option<String> = None;
            let mut usage_source: Option<String> = None;
            let mut estimated = false;

            while let Some(key) = map.next_key::<&str>()? {
                match key {
                    "time" => {
                        let s: OptStr = map.next_value()?;
                        ms = s.0.as_deref().and_then(parse_ts_ms);
                    }
                    "model" => {
                        let m: ModelField = map.next_value()?;
                        model = Some(m.0);
                    }
                    "input_tokens" => {
                        input_tokens = map.next_value::<FlexibleInt>()?.as_opt();
                    }
                    "output_tokens" => {
                        output_tokens = map.next_value::<FlexibleInt>()?.as_opt();
                    }
                    "duration_ms" => match map.next_value::<FlexibleInt>()? {
                        FlexibleInt::Null => {
                            duration_ms = None;
                            duration_state = DurationState::Missing;
                        }
                        FlexibleInt::Valid(v) if v > 0 => {
                            duration_ms = Some(v);
                            duration_state = DurationState::Ok;
                        }
                        _ => {
                            duration_ms = None;
                            duration_state = DurationState::Invalid;
                        }
                    },
                    "first_token_ms" => {
                        first_token_ms = map.next_value::<FlexibleInt>()?.as_opt();
                    }
                    "stream" => {
                        stream = map.next_value::<OptBool>()?.0;
                    }
                    "request_source" => {
                        request_source = map.next_value::<OptStr>()?.0;
                    }
                    "desktop_retained" => {
                        desktop_retained = map.next_value::<OptStr>()?.0;
                    }
                    "desktop_trace" => {
                        desktop_trace = map.next_value::<DesktopTraceField>()?.0;
                    }
                    "status" => {
                        status = Some(map.next_value::<Value>()?);
                    }
                    "cached_input_tokens" => {
                        cached_input_tokens = map.next_value::<FlexibleInt>()?.as_opt();
                    }
                    "cache_tokens" => {
                        cache_tokens = map.next_value::<FlexibleInt>()?.as_opt();
                    }
                    "reasoning_tokens" => {
                        reasoning_tokens = map.next_value::<FlexibleInt>()?.as_opt();
                    }
                    "cache_report_status" => {
                        let s = map.next_value::<OptStr>()?.0;
                        cache_report_status =
                            s.filter(|v| matches!(v.as_str(), "reported" | "unreported"));
                    }
                    "request_id" => {
                        let s = map.next_value::<OptStr>()?.0;
                        request_id = s.filter(|v| !v.trim().is_empty());
                    }
                    "usage_source" => {
                        let s = map.next_value::<OptStr>()?.0;
                        usage_source = s.filter(|v| {
                            matches!(v.as_str(), "upstream" | "partial" | "estimated" | "none")
                        });
                    }
                    "estimated" => {
                        estimated = map.next_value::<OptBool>()?.0 == Some(true);
                    }
                    _ => {
                        let _: de::IgnoredAny = map.next_value()?;
                    }
                }
            }

            Ok(Event {
                ms,
                model: model.unwrap_or_else(|| "unknown".to_string()),
                input_tokens,
                output_tokens,
                duration_ms,
                duration_state,
                first_token_ms,
                stream,
                request_source,
                desktop_retained,
                desktop_trace,
                status,
                cache_tokens: cached_input_tokens.or(cache_tokens),
                reasoning_tokens,
                cache_report_status,
                request_id,
                usage_source,
                estimated,
            })
        }
    }

    let mut de = serde_json::Deserializer::from_str(line);
    let event = de.deserialize_map(EventVisitor).ok()?;
    de.end().ok()?;
    Some(event)
}

// ------------------------------------------------------------------
// Incremental cached ledger reader
// ------------------------------------------------------------------

struct CacheEntry {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
    head_hash: u64,
    tail_hash: u64,
    window_offset: u64,
    ends_with_newline: bool,
    bad_lines: usize,
    omitted_valid_record: bool,
    max_ms: Option<f64>,
    ledger: Arc<CachedLedger>,
}

fn ledger_cache() -> &'static Mutex<Vec<CacheEntry>> {
    static CACHE: OnceLock<Mutex<Vec<CacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn read_sig(file: &mut File, offset: u64, len: usize) -> std::io::Result<(u64, bool)> {
    if len == 0 {
        return Ok((0, true));
    }
    let mut buf = [0u8; SIGNATURE_BYTES];
    let n = len.min(SIGNATURE_BYTES);
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut buf[..n])?;
    Ok((fnv1a(&buf[..n]), buf[n - 1] == b'\n'))
}

fn ledger_read_error(detail: String) -> Arc<CachedLedger> {
    Arc::new(CachedLedger {
        ledger_present: true,
        trusted: false,
        errors: vec![json!({"type": "read_error", "detail": detail})],
        ..CachedLedger::default()
    })
}

pub fn read_ledger(path: &Path) -> Arc<CachedLedger> {
    read_ledger_cached(path)
}

pub(crate) fn read_ledger_cached(path: &Path) -> Arc<CachedLedger> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Arc::new(CachedLedger::default());
        }
        Err(error) => return ledger_read_error(error.to_string()),
    };
    let metadata = match file.metadata() {
        Ok(metadata) => metadata,
        Err(error) => return ledger_read_error(error.to_string()),
    };
    if !metadata.is_file() {
        return ledger_read_error("ledger not a file".to_string());
    }
    let size = metadata.len();
    let modified = metadata.modified().ok();
    let head_len = (size as usize).min(SIGNATURE_BYTES);
    let (head_hash, _) = match read_sig(&mut file, 0, head_len) {
        Ok(sig) => sig,
        Err(error) => return ledger_read_error(error.to_string()),
    };
    let tail_offset = size.saturating_sub(SIGNATURE_BYTES as u64);
    let tail_len = (size - tail_offset) as usize;
    let (tail_hash, ends_with_newline) = match read_sig(&mut file, tail_offset, tail_len) {
        Ok(sig) => sig,
        Err(error) => return ledger_read_error(error.to_string()),
    };

    // Fast path 1: exact cache hit (unchanged file) or append-only tail extension.
    let append_candidate = {
        let mut cache = ledger_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(pos) = cache.iter().position(|entry| entry.path == path) {
            let entry = &cache[pos];
            if entry.size == size
                && entry.modified == modified
                && entry.head_hash == head_hash
                && entry.tail_hash == tail_hash
            {
                let hit = Arc::clone(&entry.ledger);
                if pos + 1 != cache.len() {
                    let moved = cache.remove(pos);
                    cache.push(moved);
                }
                return hit;
            }
            if size > entry.size
                && entry.window_offset == 0
                && size <= UM_MAX_READ_BYTES
                && entry.head_hash == head_hash
                && entry.ends_with_newline
                && !entry.omitted_valid_record
            {
                Some((
                    entry.size,
                    entry.tail_hash,
                    entry.bad_lines,
                    entry.max_ms,
                    Arc::clone(&entry.ledger),
                ))
            } else {
                None
            }
        } else {
            None
        }
    };

    // Fast path 2: verify old tail hash still matches (pure append), then parse only appended bytes.
    if let Some((old_size, old_tail_hash, old_bad_lines, old_max_ms, prev_ledger)) =
        append_candidate
    {
        let prev_tail_offset = old_size.saturating_sub(SIGNATURE_BYTES as u64);
        let prev_tail_len = (old_size - prev_tail_offset) as usize;
        if let Ok((verified_hash, _)) = read_sig(&mut file, prev_tail_offset, prev_tail_len) {
            if verified_hash == old_tail_hash && file.seek(SeekFrom::Start(old_size)).is_ok() {
                let mut delta = Vec::with_capacity((size - old_size) as usize);
                if (&file)
                    .take(size - old_size)
                    .read_to_end(&mut delta)
                    .is_ok()
                {
                    let text = String::from_utf8_lossy(&delta);
                    let mut added = Vec::new();
                    let mut new_bad = 0usize;
                    let mut needs_sort = false;
                    let mut max_ms = old_max_ms;
                    for line in text.lines() {
                        let line = line.trim();
                        if line.is_empty() {
                            continue;
                        }
                        match parse_event_line(line) {
                            Some(event) => {
                                if let Some(ms) = event.ms {
                                    if max_ms.is_some_and(|prev| ms < prev) {
                                        needs_sort = true;
                                    } else {
                                        max_ms = Some(ms);
                                    }
                                } else if prev_ledger.events.len() > prev_ledger.dated_start {
                                    needs_sort = true;
                                }
                                added.push(event);
                            }
                            None => new_bad += 1,
                        }
                    }
                    if prev_ledger.events.len() + added.len() <= UM_LEDGER_RECORD_LIMIT {
                        let total_bad = old_bad_lines + new_bad;
                        let mut errors = Vec::new();
                        if total_bad > 0 {
                            errors.push(json!({"type": "malformed_lines", "bad_lines": total_bad}));
                        }
                        let mut events = prev_ledger.events.clone();
                        let updated = if needs_sort {
                            events.extend(added);
                            Arc::new(CachedLedger::from_events(events, true, errors, false, true))
                        } else {
                            let start_idx = events.len();
                            let mut retries_by_id = prev_ledger.retries_by_id.clone();
                            let mut dated_start = prev_ledger.dated_start;
                            for (offset, event) in added.into_iter().enumerate() {
                                let idx = start_idx + offset;
                                if event.ms.is_none() {
                                    dated_start += 1;
                                }
                                if is_retry(&event) {
                                    if let Some(id) = valid_request_id(event.request_id.as_deref())
                                    {
                                        retries_by_id.entry(id).or_default().push(idx);
                                    }
                                }
                                events.push(event);
                            }
                            Arc::new(CachedLedger {
                                events,
                                dated_start,
                                ledger_present: true,
                                errors,
                                truncated: false,
                                trusted: true,
                                retries_by_id,
                            })
                        };
                        store_cache_entry(CacheEntry {
                            path: path.to_path_buf(),
                            size,
                            modified,
                            head_hash,
                            tail_hash,
                            window_offset: 0,
                            ends_with_newline,
                            bad_lines: total_bad,
                            omitted_valid_record: false,
                            max_ms,
                            ledger: Arc::clone(&updated),
                        });
                        return updated;
                    }
                }
            }
        }
    }

    // Full bounded tail read (identical to original contract).
    let offset = size.saturating_sub(UM_MAX_READ_BYTES);
    let mut truncated = offset > 0;
    let skip_partial_line = if offset > 0 {
        if let Err(error) = file.seek(SeekFrom::Start(offset - 1)) {
            return ledger_read_error(error.to_string());
        }
        let mut byte = [0u8; 1];
        if let Err(error) = file.read_exact(&mut byte) {
            return ledger_read_error(error.to_string());
        }
        byte[0] != b'\n'
    } else {
        if let Err(error) = file.seek(SeekFrom::Start(0)) {
            return ledger_read_error(error.to_string());
        }
        false
    };
    let mut data = Vec::with_capacity((size - offset) as usize);
    if let Err(error) = (&file).take(size - offset).read_to_end(&mut data) {
        return ledger_read_error(error.to_string());
    }
    let text = String::from_utf8_lossy(&data);
    let mut lines = text.lines();
    if skip_partial_line {
        let _ = lines.next();
    }
    let mut events = Vec::new();
    let mut bad_lines = 0usize;
    let mut omitted_valid_record = false;
    for line in lines.rev() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(event) = parse_event_line(line) else {
            bad_lines += 1;
            continue;
        };
        if events.len() < UM_LEDGER_RECORD_LIMIT {
            events.push(event);
        } else {
            omitted_valid_record = true;
        }
    }
    let mut errors = Vec::new();
    if bad_lines > 0 {
        errors.push(json!({"type": "malformed_lines", "bad_lines": bad_lines}));
    }
    if omitted_valid_record {
        truncated = true;
    }
    events.reverse();
    let ledger = Arc::new(CachedLedger::from_events(
        events, true, errors, truncated, true,
    ));
    let max_ms = ledger.events.last().and_then(|e| e.ms);
    store_cache_entry(CacheEntry {
        path: path.to_path_buf(),
        size,
        modified,
        head_hash,
        tail_hash,
        window_offset: offset,
        ends_with_newline,
        bad_lines,
        omitted_valid_record,
        max_ms,
        ledger: Arc::clone(&ledger),
    });
    ledger
}

fn store_cache_entry(entry: CacheEntry) {
    let mut cache = ledger_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(pos) = cache
        .iter()
        .position(|existing| existing.path == entry.path)
    {
        cache.remove(pos);
    }
    if cache.len() >= CACHE_MAX_ENTRIES {
        cache.remove(0);
    }
    cache.push(entry);
}

// ------------------------------------------------------------------
// Zero-allocation ASCII timestamp & civil-date arithmetic
// ------------------------------------------------------------------

#[inline]
fn parse_2_digits(b: &[u8], i: usize) -> Option<u32> {
    let d0 = b.get(i)?.wrapping_sub(b'0');
    let d1 = b.get(i + 1)?.wrapping_sub(b'0');
    if d0 <= 9 && d1 <= 9 {
        Some((d0 as u32) * 10 + (d1 as u32))
    } else {
        None
    }
}

#[inline]
fn parse_4_digits(b: &[u8], i: usize) -> Option<i32> {
    let hi = parse_2_digits(b, i)? as i32;
    let lo = parse_2_digits(b, i + 2)? as i32;
    Some(hi * 100 + lo)
}

#[inline]
fn is_leap_year(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

#[inline]
fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant's civil-to-days-since-1970-01-01 algorithm.
#[inline]
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Howard Hinnant's days-since-1970-01-01-to-civil algorithm.
#[inline]
fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y as i32, m as u32, d as u32)
}

fn parse_ts_ms_fast(text: &str) -> Option<f64> {
    let b = text.as_bytes();
    if b.len() < 19
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't' | b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year = parse_4_digits(b, 0)?;
    let month = parse_2_digits(b, 5)?;
    let day = parse_2_digits(b, 8)?;
    let hour = parse_2_digits(b, 11)?;
    let minute = parse_2_digits(b, 14)?;
    let second = parse_2_digits(b, 17)?;
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let mut pos = 19;
    let mut frac_nanos: u32 = 0;
    if pos < b.len() && b[pos] == b'.' {
        pos += 1;
        let start = pos;
        let mut scale = 100_000_000u32;
        while pos < b.len() && b[pos].is_ascii_digit() {
            if scale > 0 {
                frac_nanos += (b[pos] - b'0') as u32 * scale;
                scale /= 10;
            }
            pos += 1;
        }
        if pos == start {
            return None;
        }
    }
    let offset_secs: i64 = if pos == b.len() {
        0
    } else if pos + 1 == b.len() && matches!(b[pos], b'Z' | b'z') {
        0
    } else if pos + 6 == b.len() && matches!(b[pos], b'+' | b'-') && b[pos + 3] == b':' {
        let sign = if b[pos] == b'+' { 1i64 } else { -1i64 };
        let oh = parse_2_digits(b, pos + 1)? as i64;
        let om = parse_2_digits(b, pos + 4)? as i64;
        if oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };
    let days = days_from_civil(year, month, day);
    let secs = days * DAY_SECS + (hour as i64) * 3600 + (minute as i64) * 60 + (second as i64)
        - offset_secs;
    // Matches `chrono::DateTime::timestamp_millis()` for all timestamps.
    let millis = secs.checked_mul(1000)? + (frac_nanos / 1_000_000) as i64;
    Some(millis as f64)
}

pub(crate) fn parse_ts_ms(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(ms) = parse_ts_ms_fast(text) {
        return Some(ms);
    }
    let normalized = text
        .strip_suffix('Z')
        .map_or_else(|| text.to_string(), |prefix| format!("{prefix}+00:00"));
    if let Ok(parsed) = DateTime::parse_from_rfc3339(&normalized) {
        return Some(parsed.timestamp_millis() as f64);
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f%:z", "%Y-%m-%d %H:%M:%S%.f%:z"] {
        if let Ok(parsed) = DateTime::parse_from_str(&normalized, format) {
            return Some(parsed.timestamp_millis() as f64);
        }
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"] {
        if let Ok(parsed) = NaiveDateTime::parse_from_str(&normalized, format) {
            return Some(parsed.and_utc().timestamp_millis() as f64);
        }
    }
    None
}

fn beijing() -> FixedOffset {
    FixedOffset::east_opt(BEIJING_OFFSET_SECS as i32).expect("+08:00")
}

fn beijing_day(ms: Option<f64>) -> Option<String> {
    let ms = ms?;
    if !ms.is_finite() {
        return None;
    }
    let seconds = (ms / 1000.0).floor() as i64;
    let bj = seconds.checked_add(BEIJING_OFFSET_SECS)?;
    let (y, m, d) = civil_from_days(bj.div_euclid(DAY_SECS));
    if (0..=9999).contains(&y) {
        Some(format!("{y:04}-{m:02}-{d:02}"))
    } else {
        beijing()
            .timestamp_opt(seconds, 0)
            .single()
            .map(|stamp| stamp.format("%Y-%m-%d").to_string())
    }
}

fn beijing_hour(ms: Option<f64>) -> Option<String> {
    let ms = ms?;
    if !ms.is_finite() {
        return None;
    }
    let seconds = (ms / 1000.0).floor() as i64;
    let bj = seconds.checked_add(BEIJING_OFFSET_SECS)?;
    let hour = bj.rem_euclid(DAY_SECS) / 3600;
    Some(format!("{hour:02}:00"))
}

fn day_start_ms(day: &str) -> Option<f64> {
    let b = day.as_bytes();
    if b.len() == 10 && b[4] == b'-' && b[7] == b'-' {
        if let (Some(y), Some(m), Some(d)) = (
            parse_4_digits(b, 0),
            parse_2_digits(b, 5),
            parse_2_digits(b, 8),
        ) {
            if (1..=12).contains(&m) && d >= 1 && d <= days_in_month(y, m) {
                let secs = days_from_civil(y, m, d) * DAY_SECS - BEIJING_OFFSET_SECS;
                return Some((secs * 1000) as f64);
            }
        }
    }
    let naive =
        NaiveDateTime::parse_from_str(&format!("{day}T00:00:00"), "%Y-%m-%dT%H:%M:%S").ok()?;
    beijing()
        .from_local_datetime(&naive)
        .single()
        .map(|stamp| stamp.timestamp_millis() as f64)
}

fn iso(ms: f64) -> Option<String> {
    if !ms.is_finite() {
        return None;
    }
    let seconds = (ms / 1000.0).floor() as i64;
    let bj = seconds.checked_add(BEIJING_OFFSET_SECS)?;
    let (y, m, d) = civil_from_days(bj.div_euclid(DAY_SECS));
    if (0..=9999).contains(&y) {
        let sod = bj.rem_euclid(DAY_SECS);
        let hh = sod / 3600;
        let mm = (sod % 3600) / 60;
        let ss = sod % 60;
        return Some(format!(
            "{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}+08:00"
        ));
    }
    beijing()
        .timestamp_opt(seconds, 0)
        .single()
        .map(|stamp| stamp.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false))
}

fn window_day_keys(days: i64, now_ms: f64) -> Vec<String> {
    let today = beijing_day(Some(now_ms)).unwrap_or_default();
    let Some(today_ms) = day_start_ms(&today) else {
        return Vec::new();
    };
    (0..days)
        .rev()
        .filter_map(|offset| beijing_day(Some(today_ms - offset as f64 * 86_400_000.0)))
        .collect()
}

pub(crate) fn window_bounds(window: &str, now_ms: f64) -> Result<(f64, f64, String), UmQueryError> {
    if !UM_WINDOWS.contains(&window) {
        return Err(UmQueryError(format!(
            "invalid window {window:?}: expected one of {}",
            UM_WINDOWS.join(", ")
        )));
    }
    if window == "today" {
        let day = window_day_keys(1, now_ms)
            .first()
            .cloned()
            .unwrap_or_default();
        let start = day_start_ms(&day).unwrap_or(now_ms);
        return Ok((start, start + 86_400_000.0, "今天".to_string()));
    }
    if window == "24h" {
        return Ok((
            now_ms - 86_400_000.0,
            now_ms + 1.0,
            "近 24 小时".to_string(),
        ));
    }
    if window == "all" {
        return Ok((0.0, now_ms + 1.0, "全部".to_string()));
    }
    let days = if window == "7d" { 7 } else { 30 };
    let start = window_day_keys(days, now_ms)
        .first()
        .and_then(|day| day_start_ms(day))
        .unwrap_or(now_ms);
    let end = window_day_keys(1, now_ms)
        .first()
        .and_then(|day| day_start_ms(day))
        .unwrap_or(now_ms)
        + 86_400_000.0;
    Ok((start, end, format!("近 {days} 天")))
}

// ------------------------------------------------------------------
// Ledger status, classification, and reading calculations
// ------------------------------------------------------------------

pub(crate) fn ledger_status(read: &CachedLedger) -> (&'static str, String) {
    if !read.ledger_present {
        return (
            "missing",
            "账本文件缺席：本来源不出行，不以 0 冒充无用量".to_string(),
        );
    }
    if !read.trusted {
        return (
            "unavailable",
            "账本读取失败或结构损坏：旧缓存不是本次读数".to_string(),
        );
    }
    if !read.errors.is_empty() {
        return (
            "partial",
            "账本有坏行/坏记录，可解析部分照常保留".to_string(),
        );
    }
    if read.truncated {
        return (
            "partial",
            "账本超出有界读取上限，保留部分合计为下界".to_string(),
        );
    }
    ("ok", String::new())
}

fn coverage_with_count(read: &CachedLedger, event_count: usize) -> Value {
    let (status, note) = ledger_status(read);
    json!({
        "status": status,
        "note": note,
        "ledger_present": read.ledger_present,
        "events": event_count,
        "errors": read.errors,
        "truncated": read.truncated,
    })
}

pub(crate) fn is_retry(event: &Event) -> bool {
    event
        .status
        .as_ref()
        .and_then(Value::as_str)
        .is_some_and(|status| {
            let trimmed = status.trim();
            UM_RETRY_STATUSES
                .iter()
                .any(|retry| trimmed.eq_ignore_ascii_case(retry))
        })
}

fn http_status_str(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.len() >= 4 && text[..4].eq_ignore_ascii_case("http") {
        return text[4..].trim().parse::<i64>().ok();
    }
    None
}

pub(crate) struct RequestFailure {
    pub note: &'static str,
    pub title: &'static str,
    pub next_step: Option<&'static str>,
}

fn failure_note(status: &str) -> Option<&'static str> {
    request_failure(status).map(|failure| failure.note)
}

/// 账本保留精确错误名称，抽屉优先说明用户能采取的操作。
pub(crate) fn request_failure(status: &str) -> Option<RequestFailure> {
    let guided = |note, title, step| {
        Some(RequestFailure {
            note,
            title,
            next_step: Some(step),
        })
    };
    let note = match status {
        "upstream_unavailable" => {
            return guided(
                "上游不可用",
                "上游不可用",
                "请在总览查看上游状态，恢复后再试。",
            )
        }
        "reauthentication_required" => {
            return guided(
                "上游认证失效",
                "需要重新登录",
                "请在总览确认 UM 登录状态，按提示完成登录。",
            )
        }
        "request_deadline_exceeded" => {
            return guided(
                "请求超过截止时间",
                "请求超时",
                "请检查请求的耗时和超时设置。",
            )
        }
        "concurrency_limit" => {
            return guided("并发上限", "同时处理的请求过多", "请等其他请求完成后再试。")
        }
        "unexpected_upstream_response" => "上游响应不符合预期",
        "upstream_stream_error" => "上游流失败",
        "upstream_read_error" => "上游读取失败",
        "upstream_prelude_overflow" => "上游预读超出上限",
        "upstream_first_byte_timeout" => {
            return guided(
                "上游首字节超时",
                "上游响应超时",
                "未在时限内收到响应，请稍后重试。",
            )
        }
        "upstream_explicit_error" => "上游明确报错",
        "upstream_bad_frame" => "上游返回无效帧",
        "upstream_missing_terminal" => "上游流缺少完整终止",
        "upstream_error" => "上游错误",
        "degenerate_repetition" => "上游重复输出",
        "error" | "failed" => "请求失败",
        _ => return None,
    };
    Some(RequestFailure {
        note,
        title: note,
        next_step: None,
    })
}

fn status_note(status: &str) -> String {
    let lower = status.trim().to_lowercase();
    if let Some(note) = failure_note(&lower) {
        return note.to_string();
    }
    if lower.starts_with("aggregate_") {
        return format!(
            "上游流失败（{}）",
            status.chars().take(64).collect::<String>()
        );
    }
    format!("账本状态：{}", status.chars().take(64).collect::<String>())
}

fn result_of(event: &Event) -> (&'static str, String, Option<i64>) {
    let Some(status) = event.status.as_ref().and_then(Value::as_str) else {
        return ("unknown", "账本没有记录完成状态".to_string(), None);
    };
    let text = status.trim();
    if text.is_empty() {
        return ("unknown", "账本没有记录完成状态".to_string(), None);
    }
    if text.eq_ignore_ascii_case("ok") || text.eq_ignore_ascii_case("success") {
        return ("success", "HTTP 200，正常完成".to_string(), Some(200));
    }
    let lower = text.to_lowercase();
    if UM_RETRY_STATUSES.contains(&lower.as_str()) {
        return ("unknown", "物理重试记录，不是独立请求".to_string(), None);
    }
    if UM_TRUNCATED_STATUSES.contains(&lower.as_str()) {
        return (
            "truncated",
            "HTTP 200，但回复在完成前截断，按失败计".to_string(),
            Some(200),
        );
    }
    if lower == "cancelled" || lower == "canceled" {
        return ("cancelled", "收到明确的取消请求后停止".to_string(), None);
    }
    if lower == "client_disconnected" {
        return (
            "client_disconnected",
            "客户端在回复完成前断开连接；不推断为主动取消".to_string(),
            None,
        );
    }
    if let Some(status) = http_status_str(text) {
        if (200..300).contains(&status) {
            return ("success", format!("HTTP {status}，正常完成"), Some(status));
        }
        return ("failed", status_note(text), Some(status));
    }
    if failure_note(&lower).is_some() || lower.starts_with("aggregate_") {
        return ("failed", status_note(text), None);
    }
    ("unknown", status_note(text), None)
}

/// Zero-allocation classification for counting & filtering when the note string isn't needed.
fn result_kind_of(event: &Event) -> &'static str {
    let Some(status) = event.status.as_ref().and_then(Value::as_str) else {
        return "unknown";
    };
    let text = status.trim();
    if text.is_empty() {
        return "unknown";
    }
    if text.eq_ignore_ascii_case("ok") || text.eq_ignore_ascii_case("success") {
        return "success";
    }
    let lower = text.to_lowercase();
    if UM_RETRY_STATUSES.contains(&lower.as_str()) {
        return "unknown";
    }
    if UM_TRUNCATED_STATUSES.contains(&lower.as_str()) {
        return "truncated";
    }
    if lower == "cancelled" || lower == "canceled" {
        return "cancelled";
    }
    if lower == "client_disconnected" {
        return "client_disconnected";
    }
    if let Some(status) = http_status_str(text) {
        return if (200..300).contains(&status) {
            "success"
        } else {
            "failed"
        };
    }
    if failure_note(&lower).is_some() || lower.starts_with("aggregate_") {
        return "failed";
    }
    "unknown"
}

/// Requests rejected locally or before upstream inference (e.g. auth HTTP 503,
/// concurrency limits, bad requests) never consume upstream tokens and should
/// not degrade the window's exact token/cache totals into `≥` lower bounds.
fn is_zero_consumption_rejection(event: &Event) -> bool {
    if event.usage_source.as_deref() != Some("none") {
        return false;
    }
    if event.input_tokens.unwrap_or(0) != 0 || event.output_tokens.unwrap_or(0) != 0 {
        return false;
    }
    let Some(status) = event.status.as_ref().and_then(Value::as_str) else {
        return false;
    };
    let lower = status.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "http400"
            | "http401"
            | "http403"
            | "http404"
            | "http405"
            | "http409"
            | "http413"
            | "http415"
            | "http422"
            | "http429"
            | "http502"
            | "http503"
            | "reauthentication_required"
            | "concurrency_limit"
    )
}

fn token_reading(event: &Event, side: &str) -> Reading {
    let value = if side == "input" {
        event.input_tokens
    } else {
        event.output_tokens
    };
    if is_zero_consumption_rejection(event) {
        return Reading::exact_int(0);
    }
    if event.usage_source.as_deref() == Some("none") {
        return Reading::unknown(&format!("上游没有报告 {side} Token（写端记为 0 表示未知）"));
    }
    let Some(value) = value else {
        return Reading::unknown(&format!("旧记录缺少 {side} Token 字段"));
    };
    if event.estimated || event.usage_source.as_deref() == Some("estimated") {
        return Reading::new(
            ReadingKind::Estimate,
            Some(NumberValue::Int(value)),
            Some("本地估算，不是上游报告值".to_string()),
        );
    }
    if event.usage_source.as_deref() == Some("partial") {
        return Reading::at_least_int(value, "上游只报告了一侧，另一侧为本地估算");
    }
    Reading::exact_int(value)
}

fn total_reading(event: &Event) -> Reading {
    sum_readings(&[
        token_reading(event, "input"),
        token_reading(event, "output"),
    ])
}

fn first_token_reading(events: &[&Event]) -> Reading {
    if events.is_empty() {
        return Reading::missing("所选时间没有请求");
    }
    let mut sum = 0i64;
    let mut count = 0usize;
    let mut invalid = 0usize;
    for event in events {
        match event.first_token_ms {
            Some(value) if value >= 0 => {
                sum = sum.saturating_add(value);
                count += 1;
            }
            Some(_) => invalid += 1,
            None => {}
        }
    }
    if count == 0 {
        if invalid > 0 {
            return Reading::unknown("首字耗时字段为负，不可解析");
        }
        return Reading::missing("账本没有记录首字耗时，不推算");
    }
    let average = sum as f64 / count as f64;
    let rounded = (average * 10.0).round() / 10.0;
    let reading = if rounded.fract() == 0.0 {
        Reading::exact_int(rounded as i64)
    } else {
        Reading::exact_float(rounded)
    };
    if count == events.len() {
        reading
    } else {
        let missing = events.len() - count - invalid;
        let mut reasons = Vec::new();
        if invalid > 0 {
            reasons.push(format!("{invalid} 个字段为负"));
        }
        if missing > 0 {
            reasons.push(format!("{missing} 个旧记录缺字段"));
        }
        let note = format!(
            "按 {count} 个记录了首字耗时的请求平均；{}",
            reasons.join("，")
        );
        Reading::estimate_float(rounded, &note)
    }
}

fn cache_report(events: &[&Event]) -> (&'static str, String) {
    if events.is_empty() {
        return ("unknown", "今天没有请求，缓存报告状态不适用".to_string());
    }
    let mut reported = 0usize;
    let mut unreported = 0usize;
    for event in events {
        match event.cache_report_status.as_deref() {
            Some("reported") => reported += 1,
            Some("unreported") => unreported += 1,
            _ => {}
        }
    }
    let unknown = events.len() - reported - unreported;
    if reported > 0 && unreported == 0 && unknown == 0 {
        return ("reported", "已含在输入中；每条回复都报告了缓存".to_string());
    }
    if reported > 0 {
        return (
            "partial",
            format!(
                "已含在输入中；部分回复未报告缓存（reported={reported}, unreported={unreported}, unknown={unknown}）"
            ),
        );
    }
    if unreported > 0 && unknown == 0 {
        return ("unreported", "已含在输入中；上游没有报告缓存".to_string());
    }
    if unreported > 0 && unknown > 0 {
        return (
            "partial",
            format!(
                "已含在输入中；部分回复未报告缓存，部分旧记录状态未知（unreported={unreported}, unknown={unknown}）"
            ),
        );
    }
    (
        "unknown",
        "已含在输入中；旧记录没有缓存报告状态（Q11 unknown）".to_string(),
    )
}

fn cache_tokens_reading(events: &[&Event]) -> Reading {
    if events.is_empty() {
        return Reading::exact_int(0);
    }
    let mut reported = 0usize;
    let mut unreported = 0usize;
    let mut value = 0i64;
    for event in events {
        match event.cache_report_status.as_deref() {
            Some("reported") => {
                reported += 1;
                value = value.saturating_add(event.cache_tokens.unwrap_or(0));
            }
            Some("unreported") => unreported += 1,
            _ => {}
        }
    }
    if reported == events.len() {
        return Reading::exact_int(value);
    }
    if reported > 0 {
        return Reading::at_least_int(value, "部分记录未报告缓存，合计为下界");
    }
    if unreported > 0 {
        return Reading::unreported("上游没有报告缓存");
    }
    Reading::unknown("旧记录没有缓存报告状态（Q11 unknown）")
}

pub(crate) fn requests_reading(logical: &[&Event]) -> (Reading, Reading, Map<String, Value>) {
    let mut success = 0i64;
    let mut failed = 0i64;
    let mut truncated = 0i64;
    let mut client_disconnected = 0i64;
    let mut cancelled = 0i64;
    let mut unknown = 0i64;
    for event in logical {
        match result_kind_of(event) {
            "success" => success += 1,
            "failed" => failed += 1,
            "truncated" => truncated += 1,
            "client_disconnected" => client_disconnected += 1,
            "cancelled" => cancelled += 1,
            _ => unknown += 1,
        }
    }
    let failed_total = failed + truncated;
    let failed_reading = if unknown > 0 {
        Reading::at_least_int(
            failed_total,
            &format!("部分记录没有完成状态，失败数至少为 {failed_total}"),
        )
    } else {
        Reading::exact_int(failed_total)
    };
    let mut counts_json = Map::new();
    counts_json.insert("cancelled".to_string(), json!(cancelled));
    counts_json.insert(
        "client_disconnected".to_string(),
        json!(client_disconnected),
    );
    counts_json.insert("failed".to_string(), json!(failed));
    counts_json.insert("success".to_string(), json!(success));
    counts_json.insert("truncated".to_string(), json!(truncated));
    counts_json.insert("unknown".to_string(), json!(unknown));
    (
        Reading::exact_int(logical.len() as i64),
        failed_reading,
        counts_json,
    )
}

fn speed_payload(logical: &[&Event], empty_note: &str, mask_none: bool) -> Value {
    let mut sample_count = 0usize;
    let mut missing_output = 0usize;
    let mut missing_duration = 0usize;
    let mut invalid_duration = 0usize;
    let mut estimated = 0usize;
    let mut output_sum = 0i64;
    let mut duration_sum = 0i64;
    for event in logical {
        let out = event.effective_output_tokens(mask_none);
        if out.is_none() {
            missing_output += 1;
        }
        match event.duration_state {
            DurationState::Missing => missing_duration += 1,
            DurationState::Invalid => invalid_duration += 1,
            DurationState::Ok => {
                if let Some(tokens) = out {
                    sample_count += 1;
                    output_sum = output_sum.saturating_add(tokens);
                    duration_sum = duration_sum.saturating_add(event.duration_ms.unwrap_or(0));
                    if event.estimated || event.usage_source.as_deref() == Some("estimated") {
                        estimated += 1;
                    }
                }
            }
        }
    }
    let value = if logical.is_empty() {
        Reading::missing(empty_note)
    } else if sample_count == 0 {
        Reading::missing("没有可计时的请求")
    } else if duration_sum <= 0 {
        Reading::missing("耗时合计非正，无法计算")
    } else {
        let rate = (output_sum as f64 / (duration_sum as f64 / 1000.0) * 1_000_000.0).round()
            / 1_000_000.0;
        if sample_count == logical.len() && estimated == 0 {
            Reading::exact_float(rate)
        } else {
            Reading::estimate_float(
                rate,
                &format!(
                    "按 {sample_count} 个可计时请求的整次平均；{} 个请求缺输出/耗时，{estimated} 个输出为估算",
                    logical.len() - sample_count
                ),
            )
        }
    };
    json!({
        "value": value.to_json(),
        "basis": "whole_request",
        "samples": sample_count,
        "coverage": {
            "samples": sample_count,
            "missing_output_tokens": missing_output,
            "missing_duration": missing_duration,
            "invalid_duration": invalid_duration,
            "requests": logical.len(),
            "estimated_samples": estimated,
            "note": "整次平均含首字等待；不是首字耗时或纯生成速度",
        },
    })
}

fn cache_hit_rate_reading(events: &[&Event]) -> Reading {
    if events.is_empty() {
        return Reading::missing("所选时间没有请求");
    }
    let mut reported_count = 0usize;
    let mut eligible_count = 0usize;
    let mut unreported_any = false;
    let mut cached = 0i64;
    let mut missing_cache = 0usize;
    let mut input_sum = 0i64;
    let mut any_missing_input = false;
    for event in events {
        if event.cache_report_status.as_deref() == Some("unreported")
            && is_zero_consumption_rejection(event)
        {
            unreported_any = true;
            continue;
        }
        eligible_count += 1;
        match event.cache_report_status.as_deref() {
            Some("reported") => {
                reported_count += 1;
                match event.cache_tokens {
                    Some(v) => cached = cached.saturating_add(v),
                    None => missing_cache += 1,
                }
                match event.input_tokens {
                    Some(v) => input_sum = input_sum.saturating_add(v),
                    None => any_missing_input = true,
                }
            }
            Some("unreported") => unreported_any = true,
            _ => {}
        }
    }
    if reported_count == 0 {
        if unreported_any {
            return Reading::unreported("上游没有报告缓存");
        }
        return Reading::unknown("旧记录没有缓存报告状态（Q11 unknown）");
    }
    if missing_cache == reported_count {
        return Reading::unknown("缓存报告状态为 reported 但缓存字段缺失");
    }
    if any_missing_input || input_sum <= 0 {
        return Reading::missing("报告缓存的请求输入 Token 缺失或合计非正，无法计算命中率");
    }
    let rate = (cached as f64 / input_sum as f64 * 1000.0).round() / 10.0;
    if missing_cache > 0 {
        let mut reasons = vec![format!(
            "{missing_cache} 个报告缓存的请求缺少缓存字段，命中率按下界计算"
        )];
        if reported_count != eligible_count {
            reasons.push(format!(
                "{} 个请求未报告缓存",
                eligible_count - reported_count
            ));
        }
        return Reading::at_least_float(rate, &reasons.join("；"));
    }
    if reported_count == eligible_count {
        Reading::exact_float(rate)
    } else {
        Reading::estimate_float(
            rate,
            &format!(
                "按 {reported_count} 个报告缓存的请求计算；{} 个请求未报告缓存",
                eligible_count - reported_count
            ),
        )
    }
}

#[derive(Default)]
pub(crate) struct RequestAnalytics<'a> {
    pub(crate) logical: Vec<&'a Event>,
    pub(crate) retries: Vec<&'a Event>,
}

pub(crate) fn requests_summary(analytics: &RequestAnalytics<'_>, mask_none: bool) -> Value {
    let logical = &analytics.logical;
    let mut dur_sum = 0.0f64;
    let mut dur_samples = 0usize;
    let mut input_acc = ReadingAccumulator::default();
    let mut output_acc = ReadingAccumulator::default();
    let mut cache_acc = ReadingAccumulator::default();
    for event in logical {
        if let Some(ms) = event.duration_ms.filter(|ms| *ms > 0) {
            dur_sum += ms as f64;
            dur_samples += 1;
        }
        input_acc.push_token(event, "input");
        output_acc.push_token(event, "output");
        cache_acc.push_cache(event);
    }
    for retry in &analytics.retries {
        input_acc.push_token(retry, "input");
        output_acc.push_token(retry, "output");
    }
    let average = (dur_samples > 0).then(|| (dur_sum / dur_samples as f64).round() as i64);
    let input = input_acc.finish();
    let output = output_acc.finish();
    let total = sum_readings(&[input.clone(), output.clone()]);
    let (recorded, failed, counts) = requests_reading(logical);
    json!({
        "tokens": {
            "total": total.to_json(),
            "input": input.to_json(),
            "output": output.to_json(),
        },
        "requests": {
            "recorded": recorded.to_json(),
            "failed": failed.to_json(),
            "counts": counts,
        },
        "averageDurationMs": average,
        "durationSamples": dur_samples,
        "cache": {
            "hitRate": cache_hit_rate_reading(logical).to_json(),
            "read": cache_acc.finish().to_json(),
        },
        "speed": speed_payload(logical, "所选时间没有请求", mask_none),
        "firstTokenMs": first_token_reading(logical).to_json(),
    })
}

pub(crate) fn model_speeds(analytics: &RequestAnalytics<'_>, mask_none: bool) -> Value {
    let mut grouped: BTreeMap<&str, RequestModelUsage<'_>> = BTreeMap::new();
    for event in &analytics.logical {
        let group = grouped.entry(event.model.as_str()).or_default();
        group.logical.push(event);
        group.events.push(event);
    }
    for retry in &analytics.retries {
        if let Some(group) = grouped.get_mut(retry.model.as_str()) {
            group.events.push(retry);
        }
    }
    let mut rows = Vec::with_capacity(grouped.len());
    for (model, usage) in grouped {
        let mut out_acc = ReadingAccumulator::default();
        for event in &usage.events {
            out_acc.push_token(event, "output");
        }
        let output = out_acc.finish();
        let speed = speed_payload(&usage.logical, "该模型没有请求", mask_none)
            .get("value")
            .cloned()
            .unwrap_or(Value::Null);
        rows.push(json!({
            "model": model,
            "requests": Reading::exact_int(usage.logical.len() as i64).to_json(),
            "output": output.to_json(),
            "speed": speed,
            "firstTokenMs": first_token_reading(&usage.logical).to_json(),
        }));
    }
    rows.sort_by(|left, right| {
        let left_tokens = left.get("output").and_then(reading_value).unwrap_or(0.0);
        let right_tokens = right.get("output").and_then(reading_value).unwrap_or(0.0);
        right_tokens
            .partial_cmp(&left_tokens)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Value::Array(rows)
}

#[derive(Clone, Default)]
struct RequestModelUsage<'a> {
    events: Vec<&'a Event>,
    logical: Vec<&'a Event>,
}

#[derive(Clone, Default)]
struct RequestBucketUsage<'a> {
    events: Vec<&'a Event>,
    logical: Vec<&'a Event>,
    models: BTreeMap<&'a str, RequestModelUsage<'a>>,
}

fn request_bucket_index(event: &Event, start: f64, end: f64, step: f64) -> Option<usize> {
    event
        .ms
        .filter(|at| start <= *at && *at < end)
        .map(|at| ((at - start) / step) as usize)
}

fn request_buckets(
    analytics: &RequestAnalytics<'_>,
    window: &str,
    now_ms: f64,
    mask_none: bool,
) -> (Vec<Value>, Vec<String>) {
    let hourly = window == "today" || window == "24h";
    let step = if hourly { 3_600_000.0 } else { 86_400_000.0 };
    let (start, end) = match window_bounds(window, now_ms) {
        Ok((start, end, _)) => (start, end),
        Err(_) => (now_ms, now_ms + 1.0),
    };
    let start = if window == "all" {
        let today_start = window_day_keys(1, now_ms)
            .first()
            .and_then(|day| day_start_ms(day))
            .unwrap_or(now_ms);
        let earliest = analytics
            .logical
            .iter()
            .chain(analytics.retries.iter())
            .copied()
            .filter_map(|event| event.ms)
            .reduce(f64::min);
        earliest
            .and_then(|ms| beijing_day(Some(ms)))
            .and_then(|day| day_start_ms(&day))
            .unwrap_or(today_start)
            .clamp(0.0, today_start)
    } else {
        start
    };
    let count = (((end - start) / step).ceil() as usize).max(1);
    let mut groups = vec![RequestBucketUsage::default(); count];
    let mut models: BTreeSet<&str> = BTreeSet::new();
    for event in &analytics.logical {
        models.insert(event.model.as_str());
        if let Some(index) = request_bucket_index(event, start, end, step) {
            if let Some(group) = groups.get_mut(index) {
                group.events.push(event);
                group.logical.push(event);
                let model = group.models.entry(event.model.as_str()).or_default();
                model.logical.push(event);
                model.events.push(event);
            }
        }
    }
    for retry in &analytics.retries {
        if let Some(index) = request_bucket_index(retry, start, end, step) {
            if let Some(group) = groups.get_mut(index) {
                group.events.push(retry);
                if models.contains(retry.model.as_str()) {
                    group
                        .models
                        .entry(retry.model.as_str())
                        .or_default()
                        .events
                        .push(retry);
                }
            }
        }
    }
    let mut buckets = Vec::with_capacity(count);
    for (index, group) in groups.iter().enumerate() {
        let label = if hourly {
            beijing_hour(Some(start + index as f64 * step))
                .unwrap_or_else(|| format!("{index:02}:00"))
        } else {
            beijing_day(Some(start + index as f64 * step)).unwrap_or_default()
        };
        let mut by_model = Vec::with_capacity(group.models.len());
        for (model, usage) in &group.models {
            let mut tok = ReadingAccumulator::default();
            for event in &usage.events {
                tok.push_total_tokens(event);
            }
            by_model.push(json!({
                "model": model,
                "tokens": tok.finish().to_json(),
                "requests": Reading::exact_int(usage.logical.len() as i64).to_json(),
                "speed": speed_payload(&usage.logical, "该时段没有请求", mask_none)
                    .get("value").cloned().unwrap_or(Value::Null),
            }));
        }
        let mut tok = ReadingAccumulator::default();
        for event in &group.events {
            tok.push_total_tokens(event);
        }
        buckets.push(json!({
            "label": label,
            "tokens": tok.finish().to_json(),
            "requests": Reading::exact_int(group.logical.len() as i64).to_json(),
            "speed": speed_payload(&group.logical, "该时段没有请求", mask_none)
                .get("value").cloned().unwrap_or(Value::Null),
            "models": by_model,
        }));
    }
    (buckets, models.into_iter().map(str::to_owned).collect())
}

fn empty_today(status: &str, note: &str, now_ms: f64) -> Value {
    let day = window_day_keys(1, now_ms)
        .first()
        .cloned()
        .unwrap_or_default();
    let start = day_start_ms(&day).unwrap_or(now_ms);
    let boundaries = json!({
        "timezone": "Asia/Shanghai",
        "start": iso(start),
        "end": iso(start + 86_400_000.0),
        "half_open": true,
    });
    if status == "ok" {
        let reading = Reading::exact_int(0);
        json!({
            "day": day,
            "tokens": {"total": reading.to_json(), "input": reading.to_json(), "output": reading.to_json()},
            "cacheRead": {"tokens": reading.to_json(), "report": "unknown",
                            "detail": "今天没有请求，缓存报告状态不适用"},
            "reasoning": reading.to_json(),
            "requests": {"recorded": reading.to_json(), "failed": reading.to_json()},
            "speed": {"value": Reading::missing("今天没有请求").to_json(),
                       "basis": "whole_request", "samples": 0},
            "boundaries": boundaries,
        })
    } else if status == "partial" {
        let reading = Reading::at_least_int(0, "账本不完整，合计为下界");
        json!({
            "day": day,
            "tokens": {"total": reading.to_json(), "input": reading.to_json(), "output": reading.to_json()},
            "cacheRead": {"tokens": reading.to_json(), "report": "unknown",
                            "detail": "账本不完整，缓存报告状态未知"},
            "reasoning": reading.to_json(),
            "requests": {"recorded": reading.to_json(), "failed": reading.to_json()},
            "speed": {"value": Reading::missing("账本不完整，无法计算").to_json(),
                       "basis": "whole_request", "samples": 0},
            "boundaries": boundaries,
        })
    } else {
        let reading = Reading::missing(note);
        json!({
            "day": day,
            "tokens": {"total": reading.to_json(), "input": reading.to_json(), "output": reading.to_json()},
            "cacheRead": {"tokens": reading.to_json(), "report": "unknown", "detail": note},
            "reasoning": reading.to_json(),
            "requests": {"recorded": reading.to_json(), "failed": reading.to_json()},
            "speed": {"value": reading.to_json(), "basis": "whole_request", "samples": null},
            "boundaries": boundaries,
        })
    }
}

fn mark_partial(today: &mut Value) {
    let note = "账本有损坏行/截断，合计为下界";
    for key in ["total", "input", "output"] {
        if let Some(value) = today
            .get_mut("tokens")
            .and_then(|tokens| tokens.get_mut(key))
        {
            *value = lower_bound_from_json(value, note);
        }
    }
    if let Some(value) = today
        .get_mut("cacheRead")
        .and_then(|cache| cache.get_mut("tokens"))
    {
        *value = lower_bound_from_json(value, note);
    }
    if let Some(value) = today.get_mut("reasoning") {
        *value = lower_bound_from_json(value, note);
    }
    for key in ["recorded", "failed"] {
        if let Some(value) = today
            .get_mut("requests")
            .and_then(|requests| requests.get_mut(key))
        {
            *value = lower_bound_from_json(value, note);
        }
    }
    if let Some(value) = today
        .get_mut("speed")
        .and_then(|speed| speed.get_mut("value"))
    {
        *value = sample_reading_from_json(value);
    }
}

fn lower_bound_from_json(value: &Value, note: &str) -> Value {
    let reading = reading_from_json(value);
    lower_bound(&reading, note).to_json()
}

fn sample_reading_from_json(value: &Value) -> Value {
    let reading = reading_from_json(value);
    sample_reading(&reading).to_json()
}

fn reading_from_json(value: &Value) -> Reading {
    let Some(object) = value.as_object() else {
        return Reading::unknown("读数缺失或形状无法解析");
    };
    let kind = match object.get("kind").and_then(Value::as_str) {
        Some("exact") => ReadingKind::Exact,
        Some("atLeast") => ReadingKind::AtLeast,
        Some("estimate") => ReadingKind::Estimate,
        Some("unreported") => ReadingKind::Unreported,
        Some("unknown") => ReadingKind::Unknown,
        Some("missing") => ReadingKind::Missing,
        _ => return Reading::unknown("读数的报告状态无法解析"),
    };
    let value = object.get("value").and_then(|value| {
        value
            .as_i64()
            .map(NumberValue::Int)
            .or_else(|| value.as_f64().map(NumberValue::Float))
    });
    let note = object
        .get("note")
        .and_then(Value::as_str)
        .map(str::to_string);
    Reading::new(kind, value, note)
}

pub fn um_today(ledger: &Path, now_ms: f64) -> Value {
    let read = read_ledger_cached(ledger);
    let (status, note) = ledger_status(&read);
    let visible_total = read
        .events
        .iter()
        .filter(|event| event.visible_in_usage())
        .count();
    let undated = read.events[..read.dated_start]
        .iter()
        .filter(|event| event.visible_in_usage())
        .count();
    let day = window_day_keys(1, now_ms)
        .first()
        .cloned()
        .unwrap_or_default();
    let start = day_start_ms(&day).unwrap_or(now_ms);
    let end = start + 86_400_000.0;
    let events: Vec<&Event> = read
        .window_slice(start, end)
        .iter()
        .filter(|event| event.visible_in_usage())
        .collect();
    let coverage_payload = coverage_with_count(&read, visible_total);
    if status == "missing" || status == "unavailable" {
        return json!({
            "today": empty_today(status, &note, now_ms),
            "coverage": coverage_payload,
            "timezone": "Asia/Shanghai",
            "checked_epoch": (now_ms / 1000.0).floor() as i64,
        });
    }
    if events.is_empty() && status == "partial" {
        return json!({
            "today": empty_today(status, &note, now_ms),
            "coverage": coverage_payload,
            "timezone": "Asia/Shanghai",
            "checked_epoch": (now_ms / 1000.0).floor() as i64,
        });
    }
    let mut logical = Vec::with_capacity(events.len());
    let mut retries = 0usize;
    let mut input_acc = ReadingAccumulator::default();
    let mut output_acc = ReadingAccumulator::default();
    let mut reasoning_acc = ReadingAccumulator::default();
    for &event in &events {
        input_acc.push_token(event, "input");
        output_acc.push_token(event, "output");
        reasoning_acc.push_reasoning(event);
        if is_retry(event) {
            retries += 1;
        } else {
            logical.push(event);
        }
    }
    let input_reading = input_acc.finish();
    let output_reading = output_acc.finish();
    let total = sum_readings(&[input_reading.clone(), output_reading.clone()]);
    let cache_reading = cache_tokens_reading(&events);
    let (cache_report, cache_detail) = cache_report(&events);
    let reasoning = reasoning_acc.finish();
    let (recorded, failed, result_counts) = requests_reading(&logical);
    let speed = speed_payload(&logical, "今天没有请求", false);
    let boundaries = json!({
        "timezone": "Asia/Shanghai",
        "start": iso(start),
        "end": iso(end),
        "half_open": true,
    });
    let mut today = json!({
        "day": day,
        "tokens": {"total": total.to_json(), "input": input_reading.to_json(),
                    "output": output_reading.to_json()},
        "cacheRead": {"tokens": cache_reading.to_json(),
                       "report": cache_report, "detail": cache_detail},
        "reasoning": reasoning.to_json(),
        "requests": {"recorded": recorded.to_json(), "failed": failed.to_json()},
        "speed": speed,
        "boundaries": boundaries,
        "results": result_counts,
    });
    if status == "partial" {
        mark_partial(&mut today);
    }
    json!({
        "today": today,
        "coverage": {
            "status": status,
            "note": note,
            "ledger_present": read.ledger_present,
            "events": visible_total,
            "scanned": events.len(),
            "undated_records": undated,
            "logical_records": logical.len(),
            "retry_records": retries,
            "truncated": read.truncated,
            "errors": read.errors,
            "boundaries": boundaries,
        },
        "timezone": "Asia/Shanghai",
        "checked_epoch": (now_ms / 1000.0).floor() as i64,
    })
}

fn trend_model_name(model: &str) -> &str {
    if model.trim().is_empty() {
        "unknown"
    } else {
        model
    }
}

fn trend_models(events: &[&Event]) -> Vec<Value> {
    struct ModelTrendAcc {
        tokens: ReadingAccumulator,
        requests: i64,
    }
    let mut grouped: BTreeMap<&str, ModelTrendAcc> = BTreeMap::new();
    for event in events {
        let entry = grouped
            .entry(trend_model_name(&event.model))
            .or_insert_with(|| ModelTrendAcc {
                tokens: ReadingAccumulator::default(),
                requests: 0,
            });
        entry.tokens.push_total_tokens(event);
        if !is_retry(event) {
            entry.requests += 1;
        }
    }
    grouped
        .into_iter()
        .map(|(model, acc)| {
            json!({
                "model": model,
                "tokens": acc.tokens.finish().to_json(),
                "requests": Reading::exact_int(acc.requests).to_json(),
            })
        })
        .collect()
}

fn merge_buckets(buckets: &[Value]) -> Value {
    let mut tok_acc = ReadingAccumulator::default();
    let mut req_acc = ReadingAccumulator::default();
    for bucket in buckets {
        if let Some(value) = bucket.get("tokens") {
            tok_acc.push(&reading_from_json(value));
        }
        if let Some(value) = bucket.get("requests") {
            req_acc.push(&reading_from_json(value));
        }
    }
    json!({
        "tokens": tok_acc.finish().to_json(),
        "requests": req_acc.finish().to_json(),
        "speed": Reading::missing("按请求加权的整次平均").to_json(),
    })
}

fn mark_trend_bucket(bucket: &mut Value, note: &str) {
    for key in ["tokens", "requests"] {
        if let Some(value) = bucket.get_mut(key) {
            *value = lower_bound_from_json(value, note);
        }
    }
    if let Some(value) = bucket.get_mut("speed") {
        *value = sample_reading_from_json(value);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RequestSource {
    #[default]
    All,
    Daily,
    Test,
}

impl RequestSource {
    pub const CHOICES: [(Self, &'static str, &'static str); 3] = [
        (Self::All, "all", "全部用量"),
        (Self::Daily, "daily", "日常调用"),
        (Self::Test, "test", "测试用量"),
    ];

    pub fn label(self) -> &'static str {
        Self::CHOICES
            .iter()
            .find(|(choice, _, _)| *choice == self)
            .map_or("全部用量", |(_, _, label)| *label)
    }

    pub(crate) fn matches(self, event: &Event) -> bool {
        match self {
            Self::All => true,
            Self::Daily => event.request_source.as_deref() == Some("daily"),
            Self::Test => matches!(event.request_source.as_deref(), Some("speed_test")),
        }
    }
}

pub fn desktop_trend(ledger: &Path, range: &str, now_ms: f64) -> Result<Value, UmQueryError> {
    scoped_trend(ledger, range, now_ms, RequestSource::All)
}

pub(crate) fn validate_usage_query(range: &str, now_ms: f64) -> Result<(), UmQueryError> {
    if !matches!(range, "today" | "24h" | "7d" | "30d" | "all") || !now_ms.is_finite() {
        return Err(UmQueryError(
            "invalid desktop usage range or time".to_string(),
        ));
    }
    Ok(())
}

pub fn scoped_trend(
    ledger: &Path,
    range: &str,
    now_ms: f64,
    source: RequestSource,
) -> Result<Value, UmQueryError> {
    validate_usage_query(range, now_ms)?;
    let read = read_ledger_cached(ledger);
    let (status, note) = ledger_status(&read);
    desktop_trend_value(&read, source, status, &note, range, now_ms)
}

pub(crate) fn desktop_trend_value(
    read: &CachedLedger,
    source: RequestSource,
    status: &'static str,
    note: &str,
    range: &str,
    now_ms: f64,
) -> Result<Value, UmQueryError> {
    let hourly = range == "today" || range == "24h";
    let step = if hourly { 3_600_000.0 } else { 86_400_000.0 };
    let (start, end) = if range == "all" {
        let today_start = window_day_keys(1, now_ms)
            .first()
            .and_then(|day| day_start_ms(day))
            .unwrap_or(now_ms);
        // `events[dated_start..]` is already sorted ascending by `ms`, so the first
        // matching event IS the earliest!
        let earliest = read.events[read.dated_start..]
            .iter()
            .find(|event| source.matches(event) && event.visible_in_usage())
            .and_then(|event| event.ms);
        let start = earliest
            .and_then(|ms| beijing_day(Some(ms)))
            .and_then(|day| day_start_ms(&day))
            .unwrap_or(today_start)
            .clamp(0.0, today_start);
        (start, now_ms + 1.0)
    } else {
        let (start, end, _) = window_bounds(range, now_ms)?;
        (start, end)
    };
    let count = if range == "all" {
        (((end - start) / step).ceil() as usize).max(1)
    } else {
        ((end - start) / step) as usize
    };
    let mut groups: Vec<Vec<&Event>> = vec![Vec::new(); count];
    let mut scanned = 0usize;
    for event in read.window_slice(start, end) {
        if !source.matches(event) || !event.visible_in_usage() {
            continue;
        }
        if let Some(at) = event.ms {
            let idx = ((at - start) / step) as usize;
            if let Some(group) = groups.get_mut(idx) {
                group.push(event);
                scanned += 1;
            }
        }
    }
    let mut buckets = Vec::with_capacity(count);
    for (index, group_events) in groups.iter().enumerate() {
        let label = if hourly {
            beijing_hour(Some(start + index as f64 * step))
                .unwrap_or_else(|| format!("{index:02}:00"))
        } else {
            beijing_day(Some(start + index as f64 * step)).unwrap_or_default()
        };
        let mut bucket = if matches!(status, "missing" | "unavailable") {
            let missing = Reading::missing(note).to_json();
            json!({ "tokens": missing, "requests": missing, "models": [] })
        } else {
            let mut tok = ReadingAccumulator::default();
            let mut logical_count = 0i64;
            for event in group_events {
                tok.push_total_tokens(event);
                if !is_retry(event) {
                    logical_count += 1;
                }
            }
            json!({
                "tokens": tok.finish().to_json(),
                "requests": Reading::exact_int(logical_count).to_json(),
                "models": if group_events.is_empty() { Vec::new() } else { trend_models(group_events) },
            })
        };
        bucket["label"] = json!(label);
        buckets.push(bucket);
    }
    let mut total = merge_buckets(&buckets);
    if status == "partial" {
        for bucket in &mut buckets {
            mark_trend_bucket(bucket, note);
            if let Some(models) = bucket.get_mut("models").and_then(Value::as_array_mut) {
                for model in models {
                    mark_trend_bucket(model, note);
                }
            }
        }
        mark_trend_bucket(&mut total, note);
    }
    Ok(json!({
        "range": range,
        "buckets": buckets,
        "total": total,
        "coverage": { "status": status, "note": note, "scanned": scanned },
    }))
}

fn reading_value(reading: &Value) -> Option<f64> {
    let object = reading.as_object()?;
    let kind = object.get("kind").and_then(Value::as_str)?;
    if !matches!(kind, "exact" | "atLeast" | "estimate") {
        return None;
    }
    object.get("value").and_then(Value::as_f64)
}

fn valid_request_id(value: Option<&str>) -> Option<String> {
    value
        .filter(|text| {
            text.len() == 32
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        })
        .map(str::to_string)
}

fn valid_request_id_str(value: Option<&str>) -> Option<&str> {
    value.filter(|text| {
        text.len() == 32
            && text
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    })
}

fn push_json_field(json: &mut Vec<u8>, first: bool, key: &str) {
    if !first {
        json.extend_from_slice(b", ");
    }
    json.push(b'"');
    json.extend_from_slice(key.as_bytes());
    json.extend_from_slice(b"\": ");
}

fn push_json_i64(json: &mut Vec<u8>, value: Option<i64>) {
    serde_json::to_writer(&mut *json, &value).expect("writing JSON to a byte buffer cannot fail");
}

fn push_json_f64(json: &mut Vec<u8>, value: Option<f64>) {
    serde_json::to_writer(&mut *json, &value).expect("writing JSON to a byte buffer cannot fail");
}

fn push_json_bool(json: &mut Vec<u8>, value: bool) {
    serde_json::to_writer(&mut *json, &value).expect("writing JSON to a byte buffer cannot fail");
}

fn push_json_string(json: &mut Vec<u8>, value: &str) {
    serde_json::to_writer(&mut *json, value).expect("writing JSON to a byte buffer cannot fail");
}

fn push_json_optional_string(json: &mut Vec<u8>, value: Option<&str>) {
    serde_json::to_writer(&mut *json, &value).expect("writing JSON to a byte buffer cannot fail");
}

fn push_json_status(json: &mut Vec<u8>, status: Option<&Value>) {
    match status {
        Some(Value::String(text)) => push_json_string(json, text),
        Some(status) => json.extend_from_slice(python_json(status).as_bytes()),
        None => json.extend_from_slice(b"null"),
    }
}

fn row_digest(event: &Event, mask_none: bool) -> String {
    let mut json = Vec::with_capacity(
        256 + event.model.len()
            + event.cache_report_status.as_ref().map_or(0, String::len)
            + event.request_id.as_ref().map_or(0, String::len)
            + event.usage_source.as_ref().map_or(0, String::len),
    );
    json.push(b'{');
    push_json_field(&mut json, true, "cache");
    push_json_i64(&mut json, event.cache_tokens);
    push_json_field(&mut json, false, "cache_report_status");
    push_json_optional_string(&mut json, event.cache_report_status.as_deref());
    push_json_field(&mut json, false, "duration");
    push_json_i64(&mut json, event.duration_ms);
    push_json_field(&mut json, false, "estimated");
    push_json_bool(&mut json, event.estimated);
    push_json_field(&mut json, false, "input");
    push_json_i64(&mut json, event.input_tokens);
    push_json_field(&mut json, false, "model");
    push_json_string(&mut json, &event.model);
    push_json_field(&mut json, false, "output");
    push_json_i64(&mut json, event.effective_output_tokens(mask_none));
    push_json_field(&mut json, false, "reasoning");
    push_json_i64(&mut json, event.reasoning_tokens);
    push_json_field(&mut json, false, "request_id");
    push_json_optional_string(&mut json, event.request_id.as_deref());
    push_json_field(&mut json, false, "status");
    push_json_status(&mut json, event.status.as_ref());
    push_json_field(&mut json, false, "time");
    push_json_f64(&mut json, event.ms);
    push_json_field(&mut json, false, "usage_source");
    push_json_optional_string(&mut json, event.usage_source.as_deref());
    json.push(b'}');
    let mut ctx = Sha256Context::new(&SHA256);
    ctx.update(&json);
    let digest = ctx.finish();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut rendered = String::with_capacity(16);
    for &byte in &digest.as_ref()[..8] {
        rendered.push(HEX[(byte >> 4) as usize] as char);
        rendered.push(HEX[(byte & 0x0f) as usize] as char);
    }
    rendered
}

fn python_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => serde_json::to_string(text).unwrap_or_default(),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(python_json).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            format!(
                "{{{}}}",
                keys.iter()
                    .map(|key| format!(
                        "{}: {}",
                        serde_json::to_string(key).unwrap_or_default(),
                        python_json(&map[*key])
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    }
}

fn request_order_key(at: i64, key: &str) -> (Reverse<i64>, &str) {
    (Reverse(at), key)
}

struct RequestPageCandidate<'a> {
    event: &'a Event,
    at: i64,
    key: String,
}

impl RequestPageCandidate<'_> {
    fn order_key(&self) -> (Reverse<i64>, &str) {
        request_order_key(self.at, &self.key)
    }
}

impl PartialEq for RequestPageCandidate<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.order_key() == other.order_key()
    }
}

impl Eq for RequestPageCandidate<'_> {}

impl PartialOrd for RequestPageCandidate<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RequestPageCandidate<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.order_key().cmp(&other.order_key())
    }
}

struct RequestPageSelection<'a> {
    items: Vec<RequestPageCandidate<'a>>,
    earlier: Option<(i64, String)>,
}

#[inline]
fn event_at_i64(event: &Event) -> i64 {
    event.ms.map(|ms| ms.floor() as i64).unwrap_or(0)
}

fn visit_request_candidates<'a>(
    logical: &[&'a Event],
    mask_none: bool,
    mut include: impl FnMut(&'a Event) -> bool,
    mut visit: impl FnMut(RequestPageCandidate<'a>),
) {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for &event in logical {
        let digest = row_digest(event, mask_none);
        let occurrence = *counts.get(&digest).unwrap_or(&0);
        let key = include(event).then(|| format!("chat2api:{digest}:{occurrence}"));
        counts.insert(digest, occurrence + 1);
        let Some(key) = key else {
            continue;
        };
        let at = event_at_i64(event);
        visit(RequestPageCandidate { event, at, key });
    }
}

/// Lazy reverse-chronological top-K selector.
///
/// Because `logical` is sorted ascending by `ms` and `row_digest` embeds `ms`,
/// events with different `at = floor(ms)` cannot share a digest. Walking
/// contiguous `at`-groups from newest to oldest lets us stop hashing as soon as
/// we have collected `limit + 1` matching candidates and moved to a strictly
/// older timestamp.
fn select_request_page<'a>(
    logical: &[&'a Event],
    mask_none: bool,
    cursor: Option<&(i64, String)>,
    limit: usize,
    mut include: impl FnMut(&'a Event) -> bool,
) -> RequestPageSelection<'a> {
    debug_assert!(limit > 0);
    let capacity = limit.saturating_add(1);
    let mut items: BinaryHeap<RequestPageCandidate<'a>> = BinaryHeap::with_capacity(capacity);

    // Narrow upper bound in O(log N) when a cursor is active: any event with
    // `at > cursor_at` has `Reverse(at) < Reverse(cursor_at)` and is excluded.
    let mut group_end = match cursor {
        Some((cursor_at, _)) => logical.partition_point(|e| event_at_i64(e) <= *cursor_at),
        None => logical.len(),
    };

    let mut counts: HashMap<String, usize> = HashMap::new();
    while group_end > 0 {
        let group_at = event_at_i64(logical[group_end - 1]);
        // Once the heap has `capacity` entries, its worst item has some timestamp
        // `worst_at`. Any strictly older `group_at < worst_at` has a larger
        // `Reverse(at)` and can never enter the top `capacity`.
        if items.len() == capacity && items.peek().is_some_and(|worst| group_at < worst.at) {
            break;
        }
        let mut group_start = group_end - 1;
        while group_start > 0 && event_at_i64(logical[group_start - 1]) == group_at {
            group_start -= 1;
        }

        // Fast check: if nothing in this timestamp group matches the filter, skip hashing it.
        let mut any_included = false;
        let group_len = group_end - group_start;
        if group_len == 1 {
            let event = logical[group_start];
            if include(event) {
                let digest = row_digest(event, mask_none);
                let key = format!("chat2api:{digest}:0");
                let candidate = RequestPageCandidate {
                    event,
                    at: group_at,
                    key,
                };
                push_candidate(&mut items, capacity, cursor, candidate);
            }
        } else {
            let mut flags = Vec::with_capacity(group_len);
            for &event in &logical[group_start..group_end] {
                let ok = include(event);
                any_included |= ok;
                flags.push(ok);
            }
            if any_included {
                counts.clear();
                for (&event, included) in logical[group_start..group_end].iter().zip(flags) {
                    let digest = row_digest(event, mask_none);
                    let occurrence = *counts.get(&digest).unwrap_or(&0);
                    counts.insert(digest.clone(), occurrence + 1);
                    if !included {
                        continue;
                    }
                    let key = format!("chat2api:{digest}:{occurrence}");
                    let candidate = RequestPageCandidate {
                        event,
                        at: group_at,
                        key,
                    };
                    push_candidate(&mut items, capacity, cursor, candidate);
                }
            }
        }
        group_end = group_start;
    }

    let mut items = items.into_sorted_vec();
    let earlier = if items.len() > limit {
        let last = &items[limit - 1];
        Some((last.at, last.key.clone()))
    } else {
        None
    };
    items.truncate(limit);
    RequestPageSelection { items, earlier }
}

#[inline]
fn push_candidate<'a>(
    items: &mut BinaryHeap<RequestPageCandidate<'a>>,
    capacity: usize,
    cursor: Option<&(i64, String)>,
    candidate: RequestPageCandidate<'a>,
) {
    if cursor.is_some_and(|(cursor_at, cursor_key)| {
        candidate.order_key() <= request_order_key(*cursor_at, cursor_key)
    }) {
        return;
    }
    if items.len() < capacity {
        items.push(candidate);
    } else if let Some(mut worst) = items.peek_mut() {
        if candidate.order_key() < worst.order_key() {
            *worst = candidate;
        }
    }
}

fn retry_note(event: &Event) -> String {
    let status = event
        .status
        .as_ref()
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    format!(
        "物理重试记录：{}；本次记录是估算下界",
        status.chars().take(64).collect::<String>()
    )
}

fn request_row(event: &Event, key: &str, retries: &[&Event], mask_none: bool) -> Value {
    let (result, result_note, http_status) = result_of(event);
    let mut input_acc = ReadingAccumulator::default();
    let mut output_acc = ReadingAccumulator::default();
    let mut cache_acc = ReadingAccumulator::default();
    let mut reasoning_acc = ReadingAccumulator::default();
    for item in std::iter::once(&event).chain(retries.iter()) {
        input_acc.push_token(item, "input");
        output_acc.push_token(item, "output");
        cache_acc.push_cache(item);
        reasoning_acc.push_reasoning(item);
    }
    let duration_reading = match event.duration_state {
        DurationState::Ok => Reading::exact_int(event.duration_ms.unwrap_or(0)),
        DurationState::Invalid => Reading::unknown("耗时字段非正或不可解析"),
        DurationState::Missing => Reading::unknown("账本没有记录耗时"),
    };
    let speed_reading = match (
        event.effective_output_tokens(mask_none),
        event.duration_state,
    ) {
        (Some(output), DurationState::Ok) => {
            let rate = (output as f64 / (event.duration_ms.unwrap_or(1) as f64 / 1000.0)
                * 1_000_000.0)
                .round()
                / 1_000_000.0;
            if event.estimated {
                Reading::estimate_float(rate, "输出为本地估算")
            } else {
                Reading::exact_float(rate)
            }
        }
        _ => Reading::missing("缺输出 Token 或正耗时，无法计算"),
    };
    let first_token_reading = match event.first_token_ms {
        Some(value) if value >= 0 => Reading::exact_int(value),
        Some(_) => Reading::unknown("首字耗时字段为负，不可解析"),
        None => Reading::missing("账本没有记录首字耗时，不推算"),
    };
    let request_id = valid_request_id(event.request_id.as_deref());
    let retry_rows = request_id.as_ref().map(|_| {
        retries
            .iter()
            .map(|event| {
                json!({
                    "at": event.ms.map(|ms| ms.floor() as i64),
                    "note": retry_note(event),
                })
            })
            .collect::<Vec<_>>()
    });
    let error = if matches!(
        result,
        "failed" | "truncated" | "client_disconnected" | "cancelled"
    ) {
        Some(json!({
            "code": event.status.as_ref().and_then(Value::as_str)
                .unwrap_or("unknown").chars().take(64).collect::<String>(),
            "message": result_note.chars().take(160).collect::<String>(),
        }))
    } else {
        None
    };
    json!({
        "key": key,
        "requestId": request_id,
        "at": event.ms.map(|ms| ms.floor() as i64),
        "model": event.model,
        "result": result,
        "resultNote": result_note,
        "httpStatus": http_status,
        "input": input_acc.finish().to_json(),
        "output": output_acc.finish().to_json(),
        "cacheRead": cache_acc.finish().to_json(),
        "reasoning": reasoning_acc.finish().to_json(),
        "stream": event.stream,
        "requestSource": event.request_source,
        "timeline": event.desktop_trace,
        "durationMs": duration_reading.to_json(),
        "firstTokenMs": first_token_reading.to_json(),
        "speed": speed_reading.to_json(),
        "speedBasis": "whole_request",
        "retries": retry_rows,
        "error": error,
        "status": event.status.as_ref().and_then(Value::as_str),
    })
}

fn decode_cursor(cursor: &str) -> Result<(i64, String), UmQueryError> {
    if cursor.is_empty() {
        return Err(UmQueryError("invalid cursor".to_string()));
    }
    let raw = base64_decode(cursor).ok_or_else(|| UmQueryError("invalid cursor".to_string()))?;
    let text = String::from_utf8(raw).map_err(|_| UmQueryError("invalid cursor".to_string()))?;
    let value: Value =
        serde_json::from_str(&text).map_err(|_| UmQueryError("invalid cursor".to_string()))?;
    let Some(object) = value.as_object() else {
        return Err(UmQueryError("invalid cursor".to_string()));
    };
    if object.get("v").and_then(Value::as_i64) != Some(1) {
        return Err(UmQueryError("invalid cursor".to_string()));
    }
    let Some(at) = object.get("at").and_then(Value::as_i64) else {
        return Err(UmQueryError("invalid cursor".to_string()));
    };
    let Some(key) = object.get("key").and_then(Value::as_str) else {
        return Err(UmQueryError("invalid cursor".to_string()));
    };
    if key.is_empty() {
        return Err(UmQueryError("invalid cursor".to_string()));
    }
    Ok((at, key.to_string()))
}

fn encode_cursor(at: i64, key: &str) -> String {
    let payload = json!({"v": 1, "at": at, "key": key});
    base64_encode(python_json(&payload).as_bytes())
}

pub fn um_requests(
    ledger: &Path,
    window: &str,
    model: Option<&str>,
    result: &str,
    search: &str,
    cursor: Option<&str>,
    limit: i64,
    now_ms: f64,
) -> Result<Value, UmQueryError> {
    read_request_page(
        ledger,
        window,
        model,
        result,
        search,
        cursor,
        limit,
        now_ms,
        false,
        RequestSource::All,
    )
}

pub fn desktop_requests(
    ledger: &Path,
    window: &str,
    model: Option<&str>,
    result: &str,
    search: &str,
    cursor: Option<&str>,
    limit: i64,
    now_ms: f64,
) -> Result<Value, UmQueryError> {
    read_request_page(
        ledger,
        window,
        model,
        result,
        search,
        cursor,
        limit,
        now_ms,
        true,
        RequestSource::All,
    )
}

pub fn scoped_requests(
    ledger: &Path,
    window: &str,
    model: Option<&str>,
    result: &str,
    search: &str,
    cursor: Option<&str>,
    limit: i64,
    now_ms: f64,
    source: RequestSource,
) -> Result<Value, UmQueryError> {
    read_request_page(
        ledger, window, model, result, search, cursor, limit, now_ms, true, source,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestExportCoverage {
    Complete,
    Missing,
    Partial(String),
    Unavailable(String),
}

#[derive(Debug)]
pub enum RequestExportError<E> {
    Query(UmQueryError),
    Visit(E),
}

fn validate_request_query(
    window: &str,
    result: &str,
    desktop_analytics: bool,
) -> Result<bool, UmQueryError> {
    if !UM_WINDOWS.contains(&window) {
        return Err(UmQueryError(format!(
            "invalid window {window:?}: expected one of {}",
            UM_WINDOWS.join(", ")
        )));
    }
    let retried = desktop_analytics && result == "retried";
    if !retried && result != "all" && !UM_RESULTS.contains(&result) {
        return Err(UmQueryError(format!(
            "invalid result {result:?}: expected all or one of {}",
            UM_RESULTS.join(", ")
        )));
    }
    Ok(retried)
}

struct RequestFilter<'a> {
    model: Option<&'a str>,
    result: &'a str,
    retried: bool,
    search_lower: Option<&'a str>,
    read: &'a CachedLedger,
    source: RequestSource,
}

impl RequestFilter<'_> {
    fn includes(&self, event: &Event) -> bool {
        if self.model.is_some_and(|model| event.model != model) {
            return false;
        }
        if !self.retried && self.result != "all" && result_kind_of(event) != self.result {
            return false;
        }
        let event_request_id = if self.retried || self.search_lower.is_some() {
            valid_request_id_str(event.request_id.as_deref())
        } else {
            None
        };
        if self.retried {
            let has_retry =
                event_request_id.is_some_and(|id| self.read.has_retry_for(id, self.source, true));
            if !has_retry
                && !event
                    .desktop_trace
                    .iter()
                    .any(|(_, stage)| stage == "retry")
            {
                return false;
            }
        }
        if let Some(search_lower) = self.search_lower {
            let (_, row_note, _) = result_of(event);
            let haystack = format!(
                "{} {} {} {}",
                event.model,
                event.status.as_ref().and_then(Value::as_str).unwrap_or(""),
                event_request_id.unwrap_or(""),
                row_note
            );
            if !haystack.to_lowercase().contains(search_lower) {
                return false;
            }
        }
        true
    }
}

pub fn visit_request_export_rows<E>(
    ledger: &Path,
    window: &str,
    model: Option<&str>,
    result: &str,
    search: &str,
    now_ms: f64,
    source: RequestSource,
    mut visit: impl FnMut(Value) -> Result<(), E>,
) -> Result<RequestExportCoverage, RequestExportError<E>> {
    let retried =
        validate_request_query(window, result, true).map_err(RequestExportError::Query)?;
    let search: String = search.chars().take(UM_MAX_SEARCH_CHARS).collect();
    let read = read_ledger_cached(ledger);
    let (status, note) = ledger_status(&read);
    match status {
        "missing" => return Ok(RequestExportCoverage::Missing),
        "unavailable" => return Ok(RequestExportCoverage::Unavailable(note)),
        "partial" => return Ok(RequestExportCoverage::Partial(note)),
        _ => {}
    }
    let (start, end, _) = window_bounds(window, now_ms).map_err(RequestExportError::Query)?;
    let logical: Vec<&Event> = read
        .window_slice(start, end)
        .iter()
        .filter(|event| source.matches(event) && event.visible_in_requests() && !is_retry(event))
        .collect();
    let search_lower = (!search.is_empty()).then(|| search.to_lowercase());
    let filter = RequestFilter {
        model,
        result,
        retried,
        search_lower: search_lower.as_deref(),
        read: &read,
        source,
    };
    let mut candidates = Vec::new();
    visit_request_candidates(
        &logical,
        true,
        |event| filter.includes(event),
        |candidate| candidates.push(candidate),
    );
    drop(logical);
    candidates.sort();
    for candidate in &candidates {
        let attached = valid_request_id_str(candidate.event.request_id.as_deref())
            .map(|id| read.retries_for(id, source, true))
            .unwrap_or_default();
        let row = request_row(candidate.event, &candidate.key, &attached, true);
        visit(row).map_err(RequestExportError::Visit)?;
    }
    Ok(RequestExportCoverage::Complete)
}

pub(crate) fn missing_request_summary(note: &str) -> Value {
    let missing = Reading::missing(note);
    json!({
        "tokens": {
            "total": missing.to_json(),
            "input": missing.to_json(),
            "output": missing.to_json(),
        },
        "requests": {
            "recorded": missing.to_json(),
            "failed": missing.to_json(),
            "counts": {},
        },
        "cache": {"hitRate": missing.to_json()},
        "speed": {"value": missing.to_json(), "basis": "whole_request", "samples": 0},
        "firstTokenMs": missing.to_json(),
    })
}

pub(crate) fn request_analytics<'a>(
    logical: Vec<&'a Event>,
    retries: &[&'a Event],
) -> RequestAnalytics<'a> {
    if retries.is_empty() {
        return RequestAnalytics {
            logical,
            retries: Vec::new(),
        };
    }
    let retry_ids: HashSet<&str> = retries
        .iter()
        .filter_map(|event| valid_request_id_str(event.request_id.as_deref()))
        .collect();
    let selected_ids: HashSet<&str> = logical
        .iter()
        .filter_map(|event| {
            let id = valid_request_id_str(event.request_id.as_deref())?;
            retry_ids.contains(id).then_some(id)
        })
        .collect();
    let analytics_retries = retries
        .iter()
        .copied()
        .filter(|event| {
            valid_request_id_str(event.request_id.as_deref())
                .is_some_and(|id| selected_ids.contains(id))
        })
        .collect();
    RequestAnalytics {
        logical,
        retries: analytics_retries,
    }
}

#[allow(clippy::too_many_arguments)]
fn read_request_page(
    ledger: &Path,
    window: &str,
    model: Option<&str>,
    result: &str,
    search: &str,
    cursor: Option<&str>,
    limit: i64,
    now_ms: f64,
    desktop_analytics: bool,
    source: RequestSource,
) -> Result<Value, UmQueryError> {
    let retried = validate_request_query(window, result, desktop_analytics)?;
    let search: String = search.chars().take(UM_MAX_SEARCH_CHARS).collect();
    let limit = limit.clamp(1, UM_MAX_PAGE);
    let cursor_at_key = cursor.map(decode_cursor).transpose()?;
    let read = read_ledger_cached(ledger);
    let (status, note) = ledger_status(&read);
    let (start, end, label) = window_bounds(window, now_ms)?;
    let scope = if window == "all" {
        "全部时间的 UM 账本（chat2api）".to_string()
    } else {
        format!(
            "北京时间{label}（{} – {}）的 UM 账本（chat2api）",
            iso(start).unwrap_or_default(),
            iso(end).unwrap_or_default()
        )
    };
    let visible_total = read
        .events
        .iter()
        .filter(|event| source.matches(event) && event.visible_in_requests())
        .count();
    if status == "missing" || status == "unavailable" {
        let page_coverage = json!({
            "status": status, "note": note.clone(), "ledger_present": read.ledger_present,
            "events": visible_total, "errors": read.errors,
            "truncated": read.truncated,
        });
        let mut payload = json!({
            "page": {
                "rows": [],
                "scope": scope,
                "earlier": null,
                "coverage": page_coverage,
            },
            "range": window,
            "models": [],
            "coverage": coverage_with_count(&read, visible_total),
            "timezone": "Asia/Shanghai",
            "checked_epoch": (now_ms / 1000.0).floor() as i64,
        });
        if desktop_analytics {
            payload["summary"] = missing_request_summary(&note);
            for key in ["modelSpeeds", "buckets", "splitModels"] {
                payload[key] = json!([]);
            }
        }
        return Ok(payload);
    }
    let slice = read.window_slice(start, end);
    let mut retries = Vec::new();
    let mut logical = Vec::with_capacity(slice.len());
    let mut models_set: BTreeSet<&str> = BTreeSet::new();
    let mut scanned = 0usize;
    for event in slice {
        if !source.matches(event) || !event.visible_in_requests() {
            continue;
        }
        scanned += 1;
        models_set.insert(event.model.as_str());
        if is_retry(event) {
            retries.push(event);
        } else {
            logical.push(event);
        }
    }
    let undated = read.events[..read.dated_start]
        .iter()
        .filter(|event| source.matches(event) && event.visible_in_requests())
        .count();
    let unattached = if retries.is_empty() {
        0
    } else {
        let retry_ids: HashSet<&str> = retries
            .iter()
            .filter_map(|event| valid_request_id_str(event.request_id.as_deref()))
            .collect();
        let logical_ids: HashSet<&str> = logical
            .iter()
            .filter_map(|event| {
                let id = valid_request_id_str(event.request_id.as_deref())?;
                retry_ids.contains(id).then_some(id)
            })
            .collect();
        retries
            .iter()
            .filter(|event| {
                valid_request_id_str(event.request_id.as_deref())
                    .is_none_or(|id| !logical_ids.contains(id))
            })
            .count()
    };
    let search_lower = (!search.is_empty()).then(|| search.to_lowercase());
    let filter = RequestFilter {
        model,
        result,
        retried,
        search_lower: search_lower.as_deref(),
        read: &read,
        source,
    };
    let selection = select_request_page(
        &logical,
        desktop_analytics,
        cursor_at_key.as_ref(),
        limit as usize,
        |event| filter.includes(event),
    );
    let RequestPageSelection { items, earlier } = selection;
    let earlier = earlier.map(|(at, key)| encode_cursor(at, &key));
    let rows = items
        .into_iter()
        .map(|candidate| {
            let attached = valid_request_id_str(candidate.event.request_id.as_deref())
                .map(|id| read.retries_for(id, source, true))
                .unwrap_or_default();
            request_row(
                candidate.event,
                &candidate.key,
                &attached,
                desktop_analytics,
            )
        })
        .collect::<Vec<_>>();
    let models: Vec<String> = models_set.into_iter().map(str::to_owned).collect();
    let mut page_coverage = coverage_with_count(&read, visible_total);
    if let Some(object) = page_coverage.as_object_mut() {
        object.insert("scanned".to_string(), json!(scanned));
        object.insert("undated_records".to_string(), json!(undated));
        object.insert("logical_records".to_string(), json!(logical.len()));
        object.insert("retry_records".to_string(), json!(retries.len()));
        object.insert("unattached_retries".to_string(), json!(unattached));
        object.insert("bounded".to_string(), json!(true));
        object.insert("clamped".to_string(), json!(false));
    }
    let mut payload = json!({
        "page": {
            "rows": rows,
            "scope": format!("{scope}，时间倒序；物理重试不单独成行"),
            "earlier": earlier,
            "coverage": page_coverage,
        },
        "range": window,
        "models": models,
        "coverage": page_coverage,
        "timezone": "Asia/Shanghai",
        "checked_epoch": (now_ms / 1000.0).floor() as i64,
    });
    if desktop_analytics {
        let filtered: Vec<&Event> =
            if model.is_none() && !retried && result == "all" && search_lower.is_none() {
                logical
            } else {
                logical
                    .into_iter()
                    .filter(|event| filter.includes(event))
                    .collect()
            };
        let analytics = request_analytics(filtered, &retries);
        let (buckets, split_models) = request_buckets(&analytics, window, now_ms, true);
        payload["summary"] = requests_summary(&analytics, true);
        payload["modelSpeeds"] = model_speeds(&analytics, true);
        payload["buckets"] = json!(buckets);
        payload["splitModels"] = json!(split_models);
    }
    Ok(payload)
}

fn base64_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let first = chunk[0] as u32;
        let second = chunk.get(1).copied().unwrap_or(0) as u32;
        let third = chunk.get(2).copied().unwrap_or(0) as u32;
        let value = (first << 16) | (second << 8) | third;
        output.push(ALPHABET[((value >> 18) & 63) as usize] as char);
        output.push(ALPHABET[((value >> 12) & 63) as usize] as char);
        output.push(if chunk.len() > 1 {
            ALPHABET[((value >> 6) & 63) as usize] as char
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            ALPHABET[(value & 63) as usize] as char
        } else {
            '='
        });
    }
    output
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut output = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let mut values = [0u32; 4];
        for (index, byte) in chunk.iter().enumerate() {
            values[index] = match *byte {
                b'A'..=b'Z' => (*byte - b'A') as u32,
                b'a'..=b'z' => (*byte - b'a' + 26) as u32,
                b'0'..=b'9' => (*byte - b'0' + 52) as u32,
                b'+' => 62,
                b'/' => 63,
                b'=' => 0,
                _ => return None,
            };
        }
        let value = (values[0] << 18) | (values[1] << 12) | (values[2] << 6) | values[3];
        output.push((value >> 16) as u8);
        if chunk[2] != b'=' {
            output.push((value >> 8) as u8);
        }
        if chunk[3] != b'=' {
            output.push(value as u8);
        }
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_event(ms: i64, request_id: String) -> Event {
        Event {
            ms: Some(ms as f64),
            model: "m1".to_string(),
            input_tokens: Some(1),
            output_tokens: Some(1),
            duration_ms: Some(1000),
            duration_state: DurationState::Ok,
            first_token_ms: Some(100),
            stream: Some(true),
            request_source: Some("daily".to_string()),
            desktop_retained: None,
            desktop_trace: Vec::new(),
            status: Some(json!("ok")),
            cache_tokens: Some(0),
            reasoning_tokens: Some(0),
            cache_report_status: Some("reported".to_string()),
            request_id: Some(request_id),
            usage_source: Some("upstream".to_string()),
            estimated: false,
        }
    }

    #[test]
    fn selection_returns_only_the_requested_page_candidates() {
        let events: Vec<Event> = (0..100)
            .map(|index| sample_event(index, format!("{index:032x}")))
            .collect();
        let logical: Vec<&Event> = events.iter().collect();

        let page = select_request_page(&logical, true, None, 7, |_| true);

        assert_eq!(page.items.len(), 7);
        assert!(page.earlier.is_some());
        assert_eq!(page.items[0].at, 99);
        assert_eq!(page.items[6].at, 93);
    }

    #[test]
    fn cursor_comparison_covers_the_full_signed_range() {
        let events = [sample_event(0, "0".repeat(32))];
        let logical: Vec<&Event> = events.iter().collect();
        let minimum = (i64::MIN, String::new());
        let maximum = (i64::MAX, String::new());

        let before_minimum = select_request_page(&logical, true, Some(&minimum), 7, |_| true);
        let before_maximum = select_request_page(&logical, true, Some(&maximum), 7, |_| true);

        assert!(before_minimum.items.is_empty());
        assert_eq!(before_maximum.items.len(), 1);
    }

    #[test]
    fn fast_timestamp_matches_chrono_across_formats() {
        for sample in [
            "2026-12-15T10:00:00+08:00",
            "2026-12-15T10:00:00.123+08:00",
            "2026-12-15T02:00:00Z",
            "2026-12-15T02:00:00.987654Z",
            "2026-02-29T00:00:00+08:00", // invalid leap day -> None
            "2024-02-29T23:59:59-05:30",
            "2026-12-15 10:00:00",
        ] {
            let fast = parse_ts_ms_fast(sample);
            let normalized = sample
                .strip_suffix('Z')
                .map_or_else(|| sample.to_string(), |p| format!("{p}+00:00"));
            let slow = DateTime::parse_from_rfc3339(&normalized)
                .ok()
                .map(|d| d.timestamp_millis() as f64)
                .or_else(|| {
                    NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%d %H:%M:%S%.f")
                        .ok()
                        .map(|d| d.and_utc().timestamp_millis() as f64)
                });
            assert_eq!(fast, slow, "mismatch on {sample}");
        }
    }

    #[test]
    fn incremental_append_and_overwrite_cache_stay_exact() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("usage.jsonl");
        let line1 = r#"{"time":"2026-12-15T10:00:00+08:00","model":"m1","status":"ok","input_tokens":10,"output_tokens":5,"duration_ms":500,"usage_source":"upstream"}"#;
        let line2 = r#"{"time":"2026-12-15T10:01:00+08:00","model":"m2","status":"ok","input_tokens":20,"output_tokens":8,"duration_ms":800,"usage_source":"upstream"}"#;
        std::fs::write(&path, format!("{line1}\n")).unwrap();
        let r1 = read_ledger_cached(&path);
        assert_eq!(r1.events.len(), 1);
        assert_eq!(r1.events[0].model, "m1");

        // Append line2 -> hits append-only fast path
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap();
            writeln!(f, "{line2}").unwrap();
        }
        let r2 = read_ledger_cached(&path);
        assert_eq!(r2.events.len(), 2);
        assert_eq!(r2.events[1].model, "m2");

        // Overwrite with same size / different content -> invalidates via head/tail hash
        let line3 = r#"{"time":"2026-12-15T10:02:00+08:00","model":"m3","status":"ok","input_tokens":30,"output_tokens":9,"duration_ms":900,"usage_source":"upstream"}"#;
        std::fs::write(&path, format!("{line3}\n")).unwrap();
        let r3 = read_ledger_cached(&path);
        assert_eq!(r3.events.len(), 1);
        assert_eq!(r3.events[0].model, "m3");
    }
}
