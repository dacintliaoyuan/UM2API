//! Bounded run-log view over the app instance's own service log.
//!
//! The gateway writes JSONL events to `<app_data_root>/instance/gateway.log`,
//! where the root is `%LOCALAPPDATA%\UM2API` or `<exe_dir>/data`.
//! The live incremental reader and its backfill live in [`crate::logstream`]; this
//! module parses one line and keeps the page status. The gateway only appends the
//! file after a request finally fails, so a missing file is the legal "no log
//! produced yet" state and reads as an empty list; only a real I/O error keeps its
//! own failure reason.

use std::path::Path;

use serde_json::Value;

use crate::overview::Tone;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub at: Option<i64>,
    pub level: String,
    pub text: String,
}

const LOCAL_SOURCE: &str = "本机";

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct LogSourceKey(String);

impl LogSourceKey {
    fn new(raw: &str) -> Self {
        Self(raw.to_owned())
    }

    fn local() -> Self {
        Self(LOCAL_SOURCE.to_owned())
    }

    pub(crate) fn label(&self) -> String {
        sanitize_text(&self.0)
    }
}

impl std::fmt::Debug for LogSourceKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("LogSourceKey(<redacted>)")
    }
}

pub(crate) struct ParsedLogRecord {
    pub entry: LogEntry,
    pub source: LogSourceKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogsView {
    Loaded(Vec<LogEntry>),
    Failed(String),
}

/// The largest tail the log page reads before splitting lines.
const MAX_LOG_BYTES: u64 = 256 * 1024;
/// The number of newest lines the log page shows.
const MAX_LOG_LINES: usize = 400;

pub fn parse_log_line(line: &str) -> LogEntry {
    parse_log_record(line).entry
}

pub(crate) fn parse_log_record(line: &str) -> ParsedLogRecord {
    let line = line.trim();
    let Ok(body) = serde_json::from_str::<Value>(line) else {
        return ParsedLogRecord {
            entry: LogEntry {
                at: None,
                level: "raw".to_string(),
                text: sanitize_text(line),
            },
            source: LogSourceKey::local(),
        };
    };
    let event = body.get("event").and_then(Value::as_str);
    let source = body
        .get("source")
        .or_else(|| body.get("category"))
        .or_else(|| body.get("event"))
        .and_then(Value::as_str)
        .map(LogSourceKey::new)
        .unwrap_or_else(LogSourceKey::local);
    let at = body.get("time").and_then(|time| {
        time.as_i64().or_else(|| {
            time.as_str()
                .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
                .map(|time| time.timestamp_millis())
        })
    });
    let level = match body.get("level").and_then(Value::as_str) {
        Some(level) => sanitize_text(level),
        None if event == Some("request_summary") => "error".to_string(),
        None => "info".to_string(),
    };
    let text = format_json_event_summary(&body)
        .map(|summary| sanitize_text(&summary))
        .unwrap_or_else(|| sanitize_text(line));
    ParsedLogRecord {
        entry: LogEntry { at, level, text },
        source,
    }
}

fn truncate_request_id(id: &str) -> String {
    let trimmed = id.trim();
    if trimmed.chars().count() > 12 {
        let prefix: String = trimmed.chars().take(8).collect();
        format!("{prefix}…")
    } else {
        trimmed.to_string()
    }
}

fn format_protocol_label(protocol: &str) -> String {
    match protocol.trim().to_ascii_lowercase().as_str() {
        "chat" => "对话请求".to_string(),
        "responses" => "响应请求".to_string(),
        "messages" => "消息请求".to_string(),
        "embeddings" => "向量请求".to_string(),
        "" | "?" => "模型请求".to_string(),
        _ => format!("{} 请求", protocol.trim()),
    }
}

enum FinalOutcome {
    Succeeded(Option<String>),
    Failed(Option<String>),
    Cancelled,
    ClientDisconnected,
}

fn format_final_status(raw: &str) -> FinalOutcome {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower == "ok" {
        return FinalOutcome::Succeeded(None);
    }
    if let Some(code) = lower
        .strip_prefix("http")
        .map(str::trim)
        .filter(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_digit()))
    {
        return if code == "200" {
            FinalOutcome::Succeeded(Some("HTTP 200".to_string()))
        } else {
            FinalOutcome::Failed(Some(format!("HTTP {code}")))
        };
    }
    if trimmed.len() == 3 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return if trimmed == "200" {
            FinalOutcome::Succeeded(Some("HTTP 200".to_string()))
        } else {
            FinalOutcome::Failed(Some(format!("HTTP {trimmed}")))
        };
    }
    match lower.as_str() {
        "" | "?" | "failed" => FinalOutcome::Failed(None),
        "timeout" | "idle_timeout" => FinalOutcome::Failed(Some("超时".to_string())),
        "connect_error" => FinalOutcome::Failed(Some("连接失败".to_string())),
        "stream_error" => FinalOutcome::Failed(Some("流式响应中断".to_string())),
        "client_disconnect" | "client_disconnected" => FinalOutcome::ClientDisconnected,
        "cancelled" | "canceled" => FinalOutcome::Cancelled,
        _ => FinalOutcome::Failed(Some(
            crate::ledger_query::request_failure(&lower)
                .map_or(trimmed, |reason| reason.title)
                .to_string(),
        )),
    }
}

fn format_attempt_reason(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "upstream_unavailable" => "上游不可用".to_string(),
        "timeout" | "idle_timeout" => "超时".to_string(),
        "connect_error" => "连接失败".to_string(),
        "stream_error" => "流式响应中断".to_string(),
        "auth_rejected" | "unauthorized" => "鉴权被拒".to_string(),
        "rate_limited" => "触发限流".to_string(),
        "bad_status" | "http_5xx" => "上游异常响应".to_string(),
        _ => trimmed.to_string(),
    }
}

fn format_request_summary(
    request_id: &str,
    protocol: &str,
    final_status: &str,
    tries: u64,
) -> String {
    let proto = format_protocol_label(protocol);
    let (headline, status_detail) = match format_final_status(final_status) {
        FinalOutcome::Succeeded(detail) => (format!("{proto}完成"), detail),
        FinalOutcome::Failed(detail) => (format!("{proto}失败"), detail),
        FinalOutcome::Cancelled => (format!("{proto}已取消"), None),
        FinalOutcome::ClientDisconnected => (format!("{proto}客户端断开"), None),
    };
    let mut parts = vec![headline];
    if let Some(detail) = status_detail {
        parts.push(detail);
    }
    if tries > 1 {
        parts.push(format!("重试 {tries} 次"));
    } else if tries == 1 {
        parts.push("尝试 1 次".to_string());
    }
    let id = request_id.trim();
    if !id.is_empty() && id != "?" {
        parts.push(truncate_request_id(id));
    }
    parts.join(" · ")
}

/// Parses gateway-formatted `request_summary <id> <protocol> final=<status> tries=<n>`
/// history lines into the same Chinese summary used for live JSON events (#224).
pub(crate) fn format_request_summary_line(line: &str) -> Option<String> {
    let mut parts = line.split_whitespace();
    if parts.next()? != "request_summary" {
        return None;
    }
    let request_id = parts.next()?;
    let protocol = parts.next()?;
    let mut final_status = "?";
    let mut tries = 0u64;
    for token in parts {
        if let Some(value) = token.strip_prefix("final=") {
            final_status = value;
        } else if let Some(value) = token.strip_prefix("tries=") {
            tries = value.parse().unwrap_or(0);
        }
    }
    Some(format_request_summary(
        request_id,
        protocol,
        final_status,
        tries,
    ))
}

/// Formats known structured gateway events into concise single-line summaries
/// for the log list while preserving the full sanitized JSON in row details.
pub(crate) fn format_json_event_summary(body: &Value) -> Option<String> {
    let event = body.get("event").and_then(Value::as_str)?;
    match event {
        "request_summary" => Some(format_request_summary(
            body.get("request_id")
                .and_then(Value::as_str)
                .unwrap_or("?"),
            body.get("protocol").and_then(Value::as_str).unwrap_or("?"),
            body.get("final").and_then(Value::as_str).unwrap_or("?"),
            body.get("tries").and_then(Value::as_u64).unwrap_or(0),
        )),
        "um_credential_first_rejected" => {
            let mut parts = vec!["UM 凭据首次被拒".to_string()];
            if let Some(round) = body.get("round").and_then(Value::as_u64) {
                parts.push(format!("第 {round} 轮"));
            }
            if let Some(status) = body.get("upstream_status").and_then(Value::as_u64) {
                parts.push(format!("HTTP {status}"));
            }
            Some(parts.join(" · "))
        }
        "um_credential_verified" => {
            let mut parts = vec!["UM 凭据核验通过".to_string()];
            if let Some(round) = body.get("round").and_then(Value::as_u64) {
                parts.push(format!("第 {round} 轮"));
            }
            if let Some(status) = body.get("upstream_status").and_then(Value::as_u64) {
                parts.push(format!("HTTP {status}"));
            }
            Some(parts.join(" · "))
        }
        "upstream_chat_attempt" => {
            let mut parts = Vec::new();
            match body.get("attempt").and_then(Value::as_u64) {
                Some(attempt) => parts.push(format!("上游尝试 #{attempt}")),
                None => parts.push("上游尝试".to_string()),
            }
            if let Some(protocol) = body.get("protocol").and_then(Value::as_str) {
                parts.push(format_protocol_label(protocol));
            }
            if let Some(id) = body.get("request_id").and_then(Value::as_str) {
                parts.push(truncate_request_id(id));
            }
            if let Some(reason) = body
                .get("reason")
                .and_then(Value::as_str)
                .filter(|r| !r.is_empty() && *r != "unknown")
            {
                parts.push(format_attempt_reason(reason));
            }
            Some(parts.join(" · "))
        }
        _ => None,
    }
}

/// Escapes control characters and redacts credential-looking values before the
/// text reaches a Slint label or a log line. The raw service log is never
/// modified; this only sanitizes the displayed text.
pub fn sanitize_text(text: &str) -> String {
    if !may_contain_secret_bytes(text.as_bytes()) {
        return escape_control_chars(text);
    }
    let redacted = redact_secrets(text);
    if !needs_control_escape(&redacted) {
        return redacted;
    }
    escape_control_chars(&redacted)
}

fn needs_control_escape(text: &str) -> bool {
    if text.is_ascii() {
        text.bytes().any(|b| b < 0x20 || b == 0x7f)
    } else {
        text.chars().any(|ch| ch == '\t' || ch.is_control())
    }
}

fn escape_control_chars(text: &str) -> String {
    if !needs_control_escape(text) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\t' => out.push(' '),
            ch if ch.is_control() => {
                out.push_str(&format!("\\u{{{:04x}}}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out
}

/// Zero-allocation case-insensitive prefilter covering every key in `SECRET_KEYS`,
/// `bearer`, `sk-`, and JSON `\uXXXX` escapes. A `false` result guarantees
/// `redact_secrets` cannot modify any byte of the input.
fn may_contain_secret_bytes(bytes: &[u8]) -> bool {
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        match bytes[i].to_ascii_lowercase() {
            b'\\' => {
                if i + 1 < len && matches!(bytes[i + 1], b'u' | b'U') {
                    return true;
                }
            }
            b't' => {
                if i + 5 <= len && bytes[i..i + 5].eq_ignore_ascii_case(b"token") {
                    return true;
                }
            }
            b's' => {
                if (i + 3 <= len && bytes[i..i + 3].eq_ignore_ascii_case(b"sk-"))
                    || (i + 6 <= len && bytes[i..i + 6].eq_ignore_ascii_case(b"secret"))
                {
                    return true;
                }
            }
            b'p' => {
                if i + 4 <= len && bytes[i..i + 4].eq_ignore_ascii_case(b"pass") {
                    return true;
                }
            }
            b'a' => {
                if (i + 3 <= len && bytes[i..i + 3].eq_ignore_ascii_case(b"api"))
                    || (i + 4 <= len && bytes[i..i + 4].eq_ignore_ascii_case(b"auth"))
                {
                    return true;
                }
            }
            b'c' => {
                if i + 7 <= len && bytes[i..i + 7].eq_ignore_ascii_case(b"control") {
                    return true;
                }
            }
            b'b' => {
                if i + 6 <= len && bytes[i..i + 6].eq_ignore_ascii_case(b"bearer") {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

const SECRET_KEYS: &[&str] = &[
    "authorization",
    "x-admin-control",
    "x_admin_control",
    "control_token",
    "x-api-key",
    "x_api_key",
    "access_token",
    "refresh_token",
    "client_secret",
    "api_key",
    "api-key",
    "apikey",
    "password",
    "passwd",
    "secret",
    "token",
];
const MAX_SERIALIZED_SECRET_DEPTH: usize = 4;

fn redact_secrets(text: &str) -> String {
    redact_secrets_with_depth(text, 0)
}

fn redact_secrets_with_depth(text: &str, depth: usize) -> String {
    if !may_contain_secret_bytes(text.as_bytes()) {
        return text.to_string();
    }
    let json_redacted = redact_json_secret_values(text, depth);
    if !may_contain_secret_bytes(json_redacted.as_bytes()) {
        return json_redacted;
    }
    redact_inline_secrets_mode(&json_redacted, false)
}

fn redact_json_string_content(text: &str, depth: usize) -> String {
    if !may_contain_secret_bytes(text.as_bytes()) {
        return text.to_string();
    }
    let json_redacted = redact_json_secret_values(text, depth);
    if !may_contain_secret_bytes(json_redacted.as_bytes()) {
        return json_redacted;
    }
    redact_inline_secrets_mode(&json_redacted, true)
}

fn redact_json_secret_values(text: &str, depth: usize) -> String {
    let bytes = text.as_bytes();
    let mut json = JsonStructure::new(bytes);
    let mut cursor = 0usize;
    let mut copied_until = 0usize;
    let mut out: Option<String> = None;
    while cursor < bytes.len() {
        if bytes[cursor] == b'\'' {
            if let Some(end) = single_quoted_management_end(bytes, cursor) {
                cursor = end;
                continue;
            }
        }
        if bytes[cursor] != b'"' {
            let ch = text[cursor..].chars().next().expect("valid utf-8 boundary");
            cursor += ch.len_utf8();
            continue;
        }
        let Some(key_end) = json_string_end(bytes, cursor) else {
            if serialized_string_may_contain_secret(&text[cursor..]) {
                let output = out.get_or_insert_with(|| String::with_capacity(text.len()));
                output.push_str(&text[copied_until..cursor]);
                output.push_str("\"[redacted]\"");
                copied_until = bytes.len();
            }
            break;
        };
        let colon = skip_json_whitespace(bytes, key_end);
        if bytes.get(colon) == Some(&b':') {
            if let Some((key, _)) = json_secret_key(&text[cursor..key_end]) {
                let value_start = skip_json_whitespace(bytes, colon + 1);
                if value_start >= bytes.len() {
                    break;
                }
                let value_end =
                    json_secret_value_end(bytes, value_start, key, json.containers_at(cursor));
                if value_end <= value_start {
                    cursor = key_end;
                    continue;
                }
                let output = out.get_or_insert_with(|| String::with_capacity(text.len()));
                output.push_str(&text[copied_until..value_start]);
                output.push_str("\"[redacted]\"");
                copied_until = value_end;
                cursor = value_end;
                continue;
            }
        }
        if let Some(redacted) = redact_json_string_token(&text[cursor..key_end], depth) {
            let output = out.get_or_insert_with(|| String::with_capacity(text.len()));
            output.push_str(&text[copied_until..cursor]);
            output.push_str(&redacted);
            copied_until = key_end;
        }
        cursor = key_end;
    }
    match out {
        Some(mut output) => {
            output.push_str(&text[copied_until..]);
            output
        }
        None => text.to_string(),
    }
}

fn redact_json_string_token(token: &str, depth: usize) -> Option<String> {
    if !serialized_string_may_contain_secret(token) {
        return None;
    }
    let Ok(decoded) = serde_json::from_str::<String>(token) else {
        return serialized_string_may_contain_secret(token).then(|| "\"[redacted]\"".to_string());
    };
    if depth >= MAX_SERIALIZED_SECRET_DEPTH {
        return serialized_string_may_contain_secret(&decoded)
            .then(|| "\"[redacted]\"".to_string());
    }
    let redacted = redact_json_string_content(&decoded, depth + 1);
    if redacted == decoded {
        return None;
    }
    serde_json::to_string(&redacted)
        .ok()
        .or_else(|| Some("\"[redacted]\"".to_string()))
}

fn is_management_secret_key(key: &str) -> bool {
    matches!(
        key,
        "x-admin-control" | "x_admin_control" | "control_token" | "x-api-key" | "x_api_key"
    )
}

fn serialized_string_may_contain_secret(text: &str) -> bool {
    may_contain_secret_bytes(text.as_bytes())
}

fn json_secret_key(token: &str) -> Option<(&'static str, bool)> {
    let raw = token
        .strip_prefix('"')
        .and_then(|token| token.strip_suffix('"'))
        .unwrap_or(token);
    let decoded = raw
        .contains('\\')
        .then(|| serde_json::from_str::<String>(token).ok())
        .flatten();
    let key = decoded.as_deref().unwrap_or(raw);
    if let Some(secret) = SECRET_KEYS
        .iter()
        .copied()
        .find(|secret| key.eq_ignore_ascii_case(secret))
    {
        return Some((secret, true));
    }
    management_key_suffix(key.as_bytes()).map(|secret| (secret, false))
}

fn management_key_suffix(key: &[u8]) -> Option<&'static str> {
    SECRET_KEYS.iter().copied().find(|name| {
        is_management_secret_key(name)
            && key.len() >= name.len()
            && is_secret_key_boundary(key, key.len() - name.len(), name.len())
            && key[key.len() - name.len()..].eq_ignore_ascii_case(name.as_bytes())
    })
}

// Both passes visit keys from left to right. Track only nesting depth,
// even if a single line contains a large serialized request.
struct JsonStructure<'a> {
    bytes: &'a [u8],
    cursor: usize,
    stack: Vec<u8>,
}

impl<'a> JsonStructure<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            cursor: 0,
            stack: Vec::new(),
        }
    }

    fn containers_at(&mut self, offset: usize) -> &[u8] {
        while self.cursor < offset {
            let byte = self.bytes[self.cursor];
            let string_end = match byte {
                b'"' => Some(json_string_end_or_len(self.bytes, self.cursor)),
                b'\'' => single_quoted_json_string_end(self.bytes, self.cursor),
                _ => None,
            };
            if let Some(end) = string_end {
                self.cursor = end;
                continue;
            }
            match byte {
                b'{' => self.stack.push(b'}'),
                b'[' => self.stack.push(b']'),
                b'}' | b']' if self.stack.last() == Some(&byte) => {
                    self.stack.pop();
                }
                _ => {}
            }
            self.cursor += 1;
        }
        &self.stack
    }
}

fn quoted_string_end(bytes: &[u8], start: usize, quote: u8) -> Option<usize> {
    if bytes.get(start) != Some(&quote) {
        return None;
    }
    let mut cursor = start + 1;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'\\' => {
                cursor += 1;
                if cursor < bytes.len() {
                    cursor += 1;
                }
            }
            byte if byte == quote => return Some(cursor + 1),
            _ => cursor += 1,
        }
    }
    None
}

fn json_string_end(bytes: &[u8], start: usize) -> Option<usize> {
    quoted_string_end(bytes, start, b'"')
}

fn single_quoted_json_string_end(bytes: &[u8], start: usize) -> Option<usize> {
    if start > 0 {
        let previous = bytes[start - 1];
        if previous.is_ascii_alphanumeric() || previous == b'\\' {
            return None;
        }
    }
    quoted_string_end(bytes, start, b'\'')
}

// Both passes must agree on an escaped key before skipping quotes in the value.
fn single_quoted_management_key(bytes: &[u8], start: usize) -> Option<(&'static str, usize, bool)> {
    // Text such as "info9'key':'value'" is valid inline log data.
    if start > 0 && bytes[start - 1] == b'\\' {
        return None;
    }
    let end = quoted_string_end(bytes, start, b'\'')?;
    let colon = skip_spaces(bytes, end);
    if !matches!(bytes.get(colon), Some(b':' | b'=')) {
        return None;
    }
    let raw = &bytes[start + 1..end - 1];
    let decoded = if raw.contains(&b'\\') {
        let raw = std::str::from_utf8(raw).ok()?;
        decode_single_quoted_json_string(raw)
    } else {
        None
    };
    let key = decoded.as_ref().map_or(raw, |name| name.as_bytes());
    let name = management_key_suffix(key)?;
    Some((name, skip_spaces(bytes, colon + 1), name.len() == key.len()))
}

fn decode_single_quoted_json_string(raw: &str) -> Option<String> {
    let mut escaped = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next()? {
                '\'' => escaped.push('\''),
                '\\' => escaped.push_str("\\\\"),
                '"' => escaped.push_str("\\\""),
                other => {
                    escaped.push('\\');
                    escaped.push(other);
                }
            },
            '"' => escaped.push_str("\\\""),
            other => escaped.push(other),
        }
    }
    serde_json::from_str::<String>(&format!("\"{escaped}\"")).ok()
}

fn single_quoted_management_end(bytes: &[u8], start: usize) -> Option<usize> {
    let (_, value, _) = single_quoted_management_key(bytes, start)?;
    quoted_string_end(bytes, value, b'\'')
}

fn json_string_end_or_len(bytes: &[u8], start: usize) -> usize {
    json_string_end(bytes, start).unwrap_or(bytes.len())
}

fn json_secret_value_end(bytes: &[u8], start: usize, key: &str, json_container: &[u8]) -> usize {
    if is_management_secret_key(key) {
        return match bytes[start] {
            b'"' | b'\'' => management_quoted_value_end(bytes, start, json_container),
            _ => management_value_end(bytes, start, json_container),
        };
    }
    match bytes[start] {
        b'"' => json_string_end_or_len(bytes, start),
        b'\'' => quoted_value_end(bytes, start),
        b'{' => json_container_end(bytes, start, b'}'),
        b'[' => json_container_end(bytes, start, b']'),
        _ if key == "authorization"
            || (starts_with_ignore_case(bytes, start, b"bearer")
                && is_word_boundary(bytes, start, 6)) =>
        {
            authorization_scheme_value_end(bytes, start)
        }
        _ => authorization_value_end(bytes, start),
    }
}

fn json_container_end(bytes: &[u8], start: usize, close: u8) -> usize {
    let mut expected = vec![close];
    let mut cursor = start + 1;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'"' => cursor = json_string_end_or_len(bytes, cursor),
            b'\'' => cursor = quoted_value_end(bytes, cursor),
            b'{' => {
                expected.push(b'}');
                cursor += 1;
            }
            b'[' => {
                expected.push(b']');
                cursor += 1;
            }
            byte @ (b'}' | b']') if expected.last() == Some(&byte) => {
                expected.pop();
                cursor += 1;
                if expected.is_empty() {
                    return cursor;
                }
            }
            _ => cursor += 1,
        }
    }
    bytes.len()
}

fn redact_inline_secrets_mode(text: &str, in_json_string: bool) -> String {
    let bytes = text.as_bytes();
    let mut json = JsonStructure::new(bytes);
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        if let Some(secret) =
            secret_key_match(bytes, cursor, in_json_string, json.containers_at(cursor))
        {
            out.push_str(&text[cursor..secret.value_start]);
            let value = &text[secret.value_start..secret.value_end];
            if matches!(value, "[redacted]" | "\"[redacted]\"" | "'[redacted]'") {
                out.push_str(value);
            } else if value.starts_with('\'')
                && value.ends_with('\'')
                && is_management_secret_key(secret.key)
                && is_valid_json_value_terminator(
                    bytes,
                    secret.value_end,
                    json.containers_at(cursor),
                )
            {
                out.push_str("'[redacted]'");
            } else {
                out.push_str("[redacted]");
            }
            cursor = secret.value_end;
            continue;
        }
        if starts_with_ignore_case(bytes, cursor, b"bearer") && is_word_boundary(bytes, cursor, 6) {
            out.push_str(&text[cursor..cursor + 6]);
            let value_start = skip_spaces(bytes, cursor + 6);
            out.push_str(&text[cursor + 6..value_start]);
            if text[value_start..].starts_with("[redacted]") {
                out.push_str("[redacted]");
                cursor = value_start + "[redacted]".len();
                continue;
            }
            let value_end = authorization_scheme_value_end(bytes, cursor);
            if value_end > value_start {
                out.push_str("[redacted]");
            }
            cursor = value_end;
            continue;
        }
        if starts_with_ignore_case(bytes, cursor, b"sk-") && is_prefix_boundary(bytes, cursor) {
            out.push_str(&text[cursor..cursor + 3]);
            let value_start = cursor + 3;
            if text[value_start..].starts_with("[redacted]") {
                out.push_str("[redacted]");
                cursor = value_start + "[redacted]".len();
                continue;
            }
            let value_end = value_end(bytes, value_start);
            if value_end > value_start {
                out.push_str("[redacted]");
            }
            cursor = value_end;
            continue;
        }
        let ch = text[cursor..].chars().next().expect("valid utf-8 boundary");
        out.push(ch);
        cursor += ch.len_utf8();
    }
    out
}

struct InlineSecret {
    prefixed: bool,
    key: &'static str,
    value_start: usize,
    value_end: usize,
}

fn secret_key_match(
    bytes: &[u8],
    cursor: usize,
    in_json_string: bool,
    json_container: &[u8],
) -> Option<InlineSecret> {
    let first = bytes[cursor].to_ascii_lowercase();
    if first == b'\'' {
        if let Some((key, value_start, exact)) = single_quoted_management_key(bytes, cursor) {
            if value_start < bytes.len() {
                return Some(InlineSecret {
                    key,
                    prefixed: !exact,
                    value_start,
                    value_end: json_secret_value_end(bytes, value_start, key, json_container),
                });
            }
        }
        return None;
    }
    if !matches!(first, b'a' | b'x' | b'c' | b'r' | b'p' | b's' | b't') {
        return None;
    }
    for key in SECRET_KEYS {
        let key_bytes = key.as_bytes();
        if key_bytes[0] != first {
            continue;
        }
        if !starts_with_ignore_case(bytes, cursor, key_bytes)
            || !is_secret_key_boundary(bytes, cursor, key_bytes.len())
        {
            continue;
        }
        let key_end = cursor + key_bytes.len();
        let mut separator = skip_spaces(bytes, key_end);
        if separator < bytes.len() && (bytes[separator] == b'"' || bytes[separator] == b'\'') {
            separator = skip_spaces(bytes, separator + 1);
        }
        if separator >= bytes.len() || (bytes[separator] != b':' && bytes[separator] != b'=') {
            continue;
        }
        let value_start = skip_spaces(bytes, separator + 1);
        let value_end = if value_start >= bytes.len() {
            value_start
        } else if bytes[value_start] == b'"' || bytes[value_start] == b'\'' {
            if is_management_secret_key(key) {
                management_quoted_value_end(bytes, value_start, json_container)
            } else {
                quoted_value_end(bytes, value_start)
            }
        } else if is_management_secret_key(key) {
            management_value_end(bytes, value_start, json_container)
        } else if in_json_string {
            bytes.len()
        } else if bytes
            .get(value_start)
            .is_some_and(|byte| matches!(byte, b'{' | b'['))
        {
            let close = if bytes[value_start] == b'{' {
                b'}'
            } else {
                b']'
            };
            json_container_end(bytes, value_start, close)
        } else if *key == "authorization"
            || (starts_with_ignore_case(bytes, value_start, b"bearer")
                && is_word_boundary(bytes, value_start, 6))
        {
            authorization_scheme_value_end(bytes, value_start)
        } else {
            value_end(bytes, value_start)
        };
        if value_end > value_start {
            return Some(InlineSecret {
                key,
                prefixed: !is_management_boundary(bytes, cursor),
                value_start,
                value_end,
            });
        }
    }
    None
}

// A bare header value can contain punctuation. Preserve only a following known
// safe metric or log field; everything else stays masked through the line.
fn management_value_end(bytes: &[u8], start: usize, json_container: &[u8]) -> usize {
    // Copying already displayed text sees the escaped line break.
    let masked = b"[redacted]";
    if let Some(tail) = bytes[start..].strip_prefix(masked) {
        if tail.starts_with(br"\u{000d}") || tail.starts_with(br"\u{000a}") {
            return start + masked.len();
        }
    }
    if !json_container.is_empty()
        && matches!(
            bytes.get(start),
            Some(b'n' | b't' | b'f' | b'-' | b'0'..=b'9')
        )
    {
        let mut values =
            serde_json::Deserializer::from_slice(&bytes[start..]).into_iter::<serde_json::Value>();
        if let Some(Ok(_)) = values.next() {
            let end = start + values.byte_offset();
            if is_valid_json_value_terminator(bytes, end, json_container) {
                return end;
            }
        }
    }
    let mut cursor = start;
    let mut scan_containers = true;
    let mut scan_quoted_names = true;
    let mut damaged_object_end = false;
    while let Some(&byte) = bytes.get(cursor) {
        if matches!(byte, b'\r' | b'\n') {
            break;
        }
        if scan_containers && matches!(byte, b'{' | b'[') {
            let close = if byte == b'{' { b'}' } else { b']' };
            let end = json_container_end(bytes, cursor, close);
            if end > cursor + 1 && bytes.get(end - 1) == Some(&close) {
                if cursor == start {
                    if is_valid_json_value_terminator(bytes, end, json_container) {
                        return end;
                    }
                    // A complete object or array followed by a damaged suffix is
                    // still one private member of its enclosing object.
                    damaged_object_end = json_container.last() == Some(&b'}');
                }
                cursor = end;
                continue;
            }
            if !json_container.is_empty() {
                return bytes.len();
            }
            scan_containers = false;
        }
        if json_container.last() == Some(&byte) && !previous_non_space_is_comma(bytes, cursor) {
            if is_valid_json_value_terminator(bytes, cursor, json_container) {
                break;
            }
            damaged_object_end = byte == b'}';
        }
        if !matches!(
            byte,
            b' ' | b'\t' | b',' | b';' | b'&' | b'|' | b')' | b'}' | b']'
        ) {
            cursor += 1;
            continue;
        }
        let name_start = skip_spaces(bytes, cursor + 1);
        if scan_quoted_names && matches!(bytes.get(name_start), Some(b'"' | b'\'')) {
            let quote = bytes[name_start];
            let quoted_end = if quote == b'"' {
                json_string_end(bytes, name_start)
            } else {
                quoted_string_end(bytes, name_start, b'\'')
            };
            if let Some(name_end) = quoted_end {
                let separator = skip_spaces(bytes, name_end);
                if matches!(bytes.get(separator), Some(b'=' | b':'))
                    && bytes.get(separator + 1) != Some(&b'=')
                {
                    let value_start = skip_spaces(bytes, separator + 1);
                    // Keep the suffix private until a quoted sibling follows a comma.
                    if (damaged_object_end && byte == b',' && bytes[separator] == b':')
                        || is_safe_management_field_value(bytes, name_start, name_end, value_start)
                    {
                        break;
                    }
                }
                cursor = name_end;
                continue;
            }
            if quote == b'"' {
                scan_quoted_names = false;
            }
        }
        let mut name_end = name_start;
        while bytes
            .get(name_end)
            .is_some_and(|&b| is_word_byte(b) || b == b'-')
        {
            name_end += 1;
        }
        let separator = skip_spaces(bytes, name_end);
        if name_end > name_start
            && matches!(bytes.get(separator), Some(b'=' | b':'))
            && bytes.get(separator + 1) != Some(&b'=')
        {
            let value_start = skip_spaces(bytes, separator + 1);
            if is_safe_management_field_value(bytes, name_start, name_end, value_start) {
                break;
            }
        }
        cursor = name_end.max(name_start);
    }
    cursor
}

fn management_quoted_value_end(bytes: &[u8], start: usize, json_container: &[u8]) -> usize {
    let end = if bytes[start] == b'"' {
        json_string_end_or_len(bytes, start)
    } else {
        quoted_value_end(bytes, start)
    };
    if end >= bytes.len() {
        return end;
    }
    if !json_container.is_empty() && is_valid_json_value_terminator(bytes, end, json_container) {
        return end;
    }
    management_value_end(bytes, end, json_container)
}

// A bare closing brace can also be part of the value. Walk the actual
// enclosing stack until a sibling or the end of the record is reached.
fn is_valid_json_value_terminator(bytes: &[u8], end: usize, containers: &[u8]) -> bool {
    if containers.is_empty() {
        return false;
    }
    let mut next = skip_json_whitespace(bytes, end);
    for &close in containers.iter().rev() {
        let Some(&byte) = bytes.get(next) else {
            return true;
        };
        if byte == close {
            next = skip_json_whitespace(bytes, next + 1);
            continue;
        }
        if byte != b',' {
            return false;
        }
        let start = skip_json_whitespace(bytes, next + 1);
        if bytes.get(start) == Some(&close) {
            next = skip_json_whitespace(bytes, start + 1);
            continue;
        }
        return match bytes.get(start).copied() {
            None => true,
            Some(byte) if close == b']' => matches!(
                byte,
                b'{' | b'[' | b'"' | b'\'' | b'n' | b'f' | b't' | b'-' | b'0'..=b'9'
            ),
            Some(quote @ (b'"' | b'\'')) => {
                quoted_string_end(bytes, start, quote).is_some_and(|key_end| {
                    bytes.get(skip_json_whitespace(bytes, key_end)) == Some(&b':')
                })
            }
            _ => false,
        };
    }
    next == bytes.len()
}

fn previous_non_space_is_comma(bytes: &[u8], cursor: usize) -> bool {
    let mut index = cursor;
    while index > 0 {
        index -= 1;
        match bytes[index] {
            b' ' | b'\t' => {}
            b',' => return true,
            _ => return false,
        }
    }
    false
}

fn is_safe_management_field_value(
    bytes: &[u8],
    name_start: usize,
    name_end: usize,
    value_start: usize,
) -> bool {
    let Ok(token) = std::str::from_utf8(&bytes[name_start..name_end]) else {
        return false;
    };
    let name = token
        .strip_prefix('"')
        .and_then(|token| token.strip_suffix('"'))
        .or_else(|| {
            token
                .strip_prefix('\'')
                .and_then(|token| token.strip_suffix('\''))
        })
        .unwrap_or(token);
    if is_safe_numeric_management_field(name) {
        return safe_management_numeric_value(bytes, value_start);
    }
    is_safe_token_management_field(name) && safe_management_token_value(bytes, value_start)
}

fn is_safe_numeric_management_field(name: &str) -> bool {
    [
        "input_tokens",
        "output_tokens",
        "cached_input_tokens",
        "x-admin-control-count",
        "control_token_age_ms",
        "duration_ms",
        "first_output_ms",
        "last_output_ms",
        "tries",
        "physical_attempts",
        "attempt",
        "round",
        "round_started_epoch",
        "token_iat",
        "verified_epoch",
        "first_rejected_epoch",
        "port",
        "http_status",
        "upstream_status",
    ]
    .iter()
    .any(|field| name.eq_ignore_ascii_case(field))
}

fn is_safe_token_management_field(name: &str) -> bool {
    [
        "request_id",
        "upstream_request_id",
        "event",
        "level",
        "service",
        "protocol",
        "upstream_protocol",
        "final",
        "status",
        "outcome",
    ]
    .iter()
    .any(|field| name.eq_ignore_ascii_case(field))
}

fn safe_management_numeric_value(bytes: &[u8], start: usize) -> bool {
    let mut cursor = start;
    let mut saw_digit = false;
    let mut saw_dot = false;
    while let Some(&byte) = bytes.get(cursor) {
        if byte.is_ascii_digit() {
            saw_digit = true;
            cursor += 1;
        } else if byte == b'.' && !saw_dot {
            saw_dot = true;
            cursor += 1;
        } else {
            break;
        }
    }
    saw_digit && is_management_value_terminator(bytes.get(cursor).copied())
}

fn safe_management_token_value(bytes: &[u8], start: usize) -> bool {
    let (content_start, content_end, after) = match bytes.get(start).copied() {
        Some(quote @ (b'"' | b'\'')) => {
            let end = quoted_value_end(bytes, start);
            if end <= start + 1 || bytes.get(end - 1) != Some(&quote) {
                return false;
            }
            (start + 1, end - 1, end)
        }
        Some(_) => {
            let mut end = start;
            while bytes
                .get(end)
                .is_some_and(|&byte| is_safe_management_token_byte(byte))
            {
                end += 1;
            }
            (start, end, end)
        }
        None => return false,
    };
    if content_end <= content_start
        || content_end - content_start > 64
        || !bytes[content_start..content_end]
            .iter()
            .all(|&byte| is_safe_management_token_byte(byte))
    {
        return false;
    }
    is_management_value_terminator(bytes.get(after).copied())
}

fn is_safe_management_token_byte(byte: u8) -> bool {
    byte.is_ascii_lowercase()
        || byte.is_ascii_digit()
        || matches!(byte, b'_' | b'-' | b'.' | b'/' | b':')
}

fn is_management_value_terminator(byte: Option<u8>) -> bool {
    match byte {
        None => true,
        Some(byte) => {
            byte.is_ascii_whitespace() || matches!(byte, b',' | b';' | b'&' | b'|' | b'}' | b']')
        }
    }
}

fn authorization_value_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < bytes.len()
        && !matches!(bytes[end], b',' | b';' | b'&' | b'}' | b']' | b'\n' | b'\r')
    {
        end += 1;
    }
    end
}

fn authorization_scheme_value_end(bytes: &[u8], start: usize) -> usize {
    let scheme_end = value_end(bytes, start);
    let token_start = if scheme_end < bytes.len() && matches!(bytes[scheme_end], b' ' | b'\t') {
        skip_spaces(bytes, scheme_end)
    } else if scheme_end < bytes.len() && matches!(bytes[scheme_end], b'"' | b'\'' | b'{' | b'[') {
        scheme_end
    } else {
        return authorization_value_end(bytes, start);
    };
    if token_start < bytes.len() {
        match bytes[token_start] {
            b'"' => return json_string_end_or_len(bytes, token_start),
            b'\'' => return quoted_value_end(bytes, token_start),
            b'{' => return json_container_end(bytes, token_start, b'}'),
            b'[' => return json_container_end(bytes, token_start, b']'),
            _ => {}
        }
    }
    authorization_value_end(bytes, start)
}

fn quoted_value_end(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    quoted_string_end(bytes, start, quote).unwrap_or(bytes.len())
}

fn value_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < bytes.len() && !is_value_delimiter(bytes[end]) {
        end += 1;
    }
    end
}

fn skip_spaces(bytes: &[u8], start: usize) -> usize {
    let mut cursor = start;
    while cursor < bytes.len() && (bytes[cursor] == b' ' || bytes[cursor] == b'\t') {
        cursor += 1;
    }
    cursor
}

fn skip_json_whitespace(bytes: &[u8], start: usize) -> usize {
    let mut cursor = start;
    while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
        cursor += 1;
    }
    cursor
}

fn is_value_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(
            byte,
            b',' | b';' | b'&' | b'}' | b']' | b')' | b'"' | b'\'' | b'|'
        )
}

fn starts_with_ignore_case(bytes: &[u8], cursor: usize, needle: &[u8]) -> bool {
    bytes
        .get(cursor..cursor + needle.len())
        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(needle))
}

fn is_word_boundary(bytes: &[u8], cursor: usize, length: usize) -> bool {
    let before = cursor == 0 || !is_word_byte(bytes[cursor - 1]);
    let after = cursor + length >= bytes.len() || !is_word_byte(bytes[cursor + length]);
    before && after
}

fn is_secret_key_boundary(bytes: &[u8], cursor: usize, length: usize) -> bool {
    let before = cursor == 0 || !bytes[cursor - 1].is_ascii_alphanumeric();
    let after = cursor + length >= bytes.len() || !is_word_byte(bytes[cursor + length]);
    before && after
}

/// A prefix such as `sk-` ends in punctuation, so only the character before it
/// must be a boundary; the character after it belongs to the value.
fn is_prefix_boundary(bytes: &[u8], cursor: usize) -> bool {
    cursor == 0 || !bytes[cursor - 1].is_ascii_alphanumeric()
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

pub fn read_log_file(path: &Path) -> LogsView {
    use crate::logstream::LogReadError;

    match crate::logstream::LogStream::open_with_limits(path, MAX_LOG_LINES, MAX_LOG_BYTES) {
        Ok(stream) => LogsView::Loaded(stream.entries()),
        Err(LogReadError::Missing) => LogsView::Loaded(Vec::new()),
        Err(LogReadError::Failed(reason)) => LogsView::Failed(reason),
    }
}

pub fn logs_status(view: &LogsView) -> (String, Tone) {
    match view {
        LogsView::Loaded(rows) if rows.is_empty() => {
            ("暂无日志记录（本实例）".to_string(), Tone::Warn)
        }
        LogsView::Loaded(rows) => (format!("最近 {} 条", rows.len()), Tone::Good),
        LogsView::Failed(reason) => (format!("日志读取失败：{reason}"), Tone::Bad),
    }
}

const DIAGNOSTIC_HIDE_KEYS: &[&str] = &[
    "account",
    "username",
    "user_name",
    "email",
    "cookie",
    "authorization",
    "x-admin-control",
    "x_admin_control",
    "control_token",
    "password",
    "passwd",
    "bearer ",
    "secret",
    "token=",
    "token\"",
    "api_key",
    "x_api_key",
    "apikey",
    "api-key",
    "sk-",
    "prompt",
    "body",
    "content",
    "messages",
    "completion",
    "payload",
    "tool_calls",
    "arguments",
    "response_text",
    "request_text",
    "access_token",
    "refresh_token",
];

fn contains_diagnostic_secret(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    DIAGNOSTIC_HIDE_KEYS.iter().any(|key| {
        let mut offset = 0;
        while let Some(position) = lower[offset..].find(key) {
            let start = offset + position;
            let end = start + key.len();
            if !is_safe_diagnostic_metric(&lower, key, start, end) {
                return true;
            }
            offset = end;
        }
        false
    })
}

fn is_safe_diagnostic_metric(lower: &str, key: &str, start: usize, end: usize) -> bool {
    if start > 0 {
        let before = lower.as_bytes()[start - 1];
        if before.is_ascii_alphanumeric() || matches!(before, b'_' | b'-') {
            return false;
        }
    }
    let suffix = match key {
        "x-admin-control" => "-count",
        "control_token" => "_age_ms",
        _ => return false,
    };
    let Some(after_suffix) = lower[end..].strip_prefix(suffix) else {
        return false;
    };
    let after_suffix = after_suffix
        .strip_prefix('"')
        .or_else(|| after_suffix.strip_prefix('\''))
        .unwrap_or(after_suffix)
        .trim_start_matches([' ', '\t']);
    let Some(value) = after_suffix
        .strip_prefix('=')
        .or_else(|| after_suffix.strip_prefix(':'))
    else {
        return false;
    };
    let value = value.trim_start_matches([' ', '\t']);
    let digits = value.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return false;
    }
    match value.as_bytes().get(digits).copied() {
        None => true,
        Some(byte) => {
            byte.is_ascii_whitespace()
                || matches!(byte, b',' | b';' | b'&' | b'|' | b'}' | b']' | b')')
        }
    }
}

enum TokenDiagnostic {
    Safe,
    Redacted,
    Unsafe,
}

fn diagnostic_residual(text: &str) -> Option<String> {
    let json_residual = diagnostic_json_residual(text, 0)?;
    diagnostic_inline_residual(&json_residual, false)
}

fn diagnostic_json_residual(text: &str, depth: usize) -> Option<String> {
    let bytes = text.as_bytes();
    let mut json = JsonStructure::new(bytes);
    let mut cursor = 0usize;
    let mut copied_until = 0usize;
    let mut out: Option<String> = None;
    while cursor < bytes.len() {
        if bytes[cursor] == b'\'' {
            if let Some(end) = single_quoted_management_end(bytes, cursor) {
                cursor = end;
                continue;
            }
        }
        if bytes[cursor] != b'"' {
            let ch = text[cursor..].chars().next().expect("valid utf-8 boundary");
            cursor += ch.len_utf8();
            continue;
        }
        let Some(key_end) = json_string_end(bytes, cursor) else {
            if serialized_string_may_contain_secret(&text[cursor..]) {
                return None;
            }
            break;
        };
        let colon = skip_json_whitespace(bytes, key_end);
        if bytes.get(colon) == Some(&b':') {
            if let Some((key, exact)) = json_secret_key(&text[cursor..key_end]) {
                if !exact {
                    return None;
                }
                let value_start = skip_json_whitespace(bytes, colon + 1);
                if value_start >= bytes.len() {
                    break;
                }
                let value_end =
                    json_secret_value_end(bytes, value_start, key, json.containers_at(cursor));
                if value_end <= value_start {
                    cursor = key_end;
                    continue;
                }
                if is_management_secret_key(key) {
                    let value = &text[value_start..value_end];
                    if contains_diagnostic_secret(value) || value.contains('@') {
                        return None;
                    }
                    let output = out.get_or_insert_with(|| String::with_capacity(text.len()));
                    output.push_str(&text[copied_until..cursor]);
                    output.push_str("[redacted]");
                    copied_until = value_end;
                    cursor = value_end;
                    continue;
                }
                cursor = value_end;
                continue;
            }
        }
        match diagnostic_json_string_token(&text[cursor..key_end], depth) {
            TokenDiagnostic::Safe => {}
            TokenDiagnostic::Redacted => {
                let output = out.get_or_insert_with(|| String::with_capacity(text.len()));
                output.push_str(&text[copied_until..cursor]);
                output.push_str("[redacted]");
                copied_until = key_end;
            }
            TokenDiagnostic::Unsafe => return None,
        }
        cursor = key_end;
    }
    match out {
        Some(mut output) => {
            output.push_str(&text[copied_until..]);
            Some(output)
        }
        None => Some(text.to_string()),
    }
}

fn diagnostic_json_string_token(token: &str, depth: usize) -> TokenDiagnostic {
    if !serialized_string_may_contain_secret(token) {
        return TokenDiagnostic::Safe;
    }
    if depth >= MAX_SERIALIZED_SECRET_DEPTH {
        return TokenDiagnostic::Unsafe;
    }
    let Ok(decoded) = serde_json::from_str::<String>(token) else {
        return TokenDiagnostic::Unsafe;
    };
    let Some(residual) = diagnostic_json_string_content(&decoded, depth + 1) else {
        return TokenDiagnostic::Unsafe;
    };
    if residual == decoded {
        return TokenDiagnostic::Safe;
    }
    if contains_diagnostic_secret(&residual) || residual.contains('@') {
        return TokenDiagnostic::Unsafe;
    }
    TokenDiagnostic::Redacted
}

fn diagnostic_json_string_content(text: &str, depth: usize) -> Option<String> {
    let json_residual = diagnostic_json_residual(text, depth)?;
    diagnostic_inline_residual(&json_residual, true)
}

fn diagnostic_inline_residual(text: &str, in_json_string: bool) -> Option<String> {
    let bytes = text.as_bytes();
    let mut json = JsonStructure::new(bytes);
    let mut cursor = 0usize;
    let mut copied_until = 0usize;
    let mut out: Option<String> = None;
    while cursor < bytes.len() {
        if let Some(secret) =
            secret_key_match(bytes, cursor, in_json_string, json.containers_at(cursor))
        {
            if is_management_secret_key(secret.key) {
                if secret.prefixed {
                    return None;
                }
                let value = &text[secret.value_start..secret.value_end];
                if contains_diagnostic_secret(value) || value.contains('@') {
                    return None;
                }
                let output = out.get_or_insert_with(|| String::with_capacity(text.len()));
                output.push_str(&text[copied_until..cursor]);
                output.push_str("[redacted]");
                copied_until = secret.value_end;
            }
            cursor = secret.value_end;
            continue;
        }
        if starts_with_ignore_case(bytes, cursor, b"bearer") && is_word_boundary(bytes, cursor, 6) {
            let value_start = skip_spaces(bytes, cursor + 6);
            let value_end = authorization_scheme_value_end(bytes, cursor);
            cursor = value_end.max(value_start);
            continue;
        }
        if starts_with_ignore_case(bytes, cursor, b"sk-") && is_prefix_boundary(bytes, cursor) {
            cursor = value_end(bytes, cursor + 3);
            continue;
        }
        let ch = text[cursor..].chars().next().expect("valid utf-8 boundary");
        cursor += ch.len_utf8();
    }
    match out {
        Some(mut output) => {
            output.push_str(&text[copied_until..]);
            Some(output)
        }
        None => Some(text.to_string()),
    }
}

fn is_management_boundary(bytes: &[u8], cursor: usize) -> bool {
    cursor == 0 || (!is_word_byte(bytes[cursor - 1]) && bytes[cursor - 1] != b'-')
}

/// Copy/export cannot carry raw request bodies or authentication data.
pub fn diagnostic_text(text: &str) -> String {
    match diagnostic_residual(text) {
        Some(residual) => {
            if contains_diagnostic_secret(&residual) {
                return "[敏感字段已隐藏]".into();
            }
            if text.contains('@') {
                return "[账号已隐藏]".into();
            }
            sanitize_text(text)
        }
        None => "[敏感字段已隐藏]".into(),
    }
}
