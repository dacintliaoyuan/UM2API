//! Read-only durable login-round history written by the cloud 8003 gateway (#116).

use std::path::Path;

use serde_json::{json, Value};
use um_gateway::login::history::{read_records, sanitize_reason, LoginRoundRecord};

pub const UM_LOGIN_ROUND_MAX_PAGE: i64 = 400;
const UM_MAX_SEARCH_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginRoundsError(pub String);

pub fn um_login_rounds_scoped(
    path: &Path,
    round: Option<u64>,
    q: Option<&str>,
    limit: i64,
    scope: &str,
) -> Result<Value, LoginRoundsError> {
    let limit = limit.clamp(1, UM_LOGIN_ROUND_MAX_PAGE);
    let search = q
        .unwrap_or("")
        .trim()
        .to_lowercase()
        .chars()
        .take(UM_MAX_SEARCH_CHARS)
        .collect::<String>();
    let records = read_records(path)
        .map_err(|error| LoginRoundsError(format!("login_history_unreadable: {error}")))?;
    let mut rows: Vec<Value> = records
        .iter()
        .filter(|record| round.map_or(true, |round| record.round == round))
        .filter(|record| {
            search.is_empty()
                || record
                    .reason
                    .as_deref()
                    .is_some_and(|reason| reason.to_lowercase().contains(&search))
                || record
                    .outcome
                    .as_deref()
                    .is_some_and(|outcome| outcome.to_lowercase().contains(&search))
                || record
                    .trigger_source
                    .as_deref()
                    .is_some_and(|source| source.to_lowercase().contains(&search))
                || record.rejected_before_expiry_status.is_some_and(|status| {
                    format!("旧凭据尚未到期，已被 UM 拒绝 HTTP {status}")
                        .to_lowercase()
                        .contains(&search)
                })
        })
        .map(login_round_row)
        .collect();
    let truncated = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    Ok(json!({
        "status": "ok",
        "error": null,
        "rounds": rows,
        "count": rows.len(),
        "truncated": truncated,
        "scope": format!(
            "{scope} UM 登录轮次历史（最近 7 天 / 4 MiB）· 只读，不触发探测或登录 · 本页 {} 条",
            rows.len()
        ),
        "coverage": {
            "status": "ok",
            "error": null,
            "source": path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("login-history.jsonl"),
            "bounded": true,
            "note": "读取失败/损坏不是合法空列表",
        },
    }))
}

fn login_round_row(record: &LoginRoundRecord) -> Value {
    let bounded = |value: Option<&str>, max: usize| {
        value.map(|raw| {
            raw.chars()
                .filter(|character| !character.is_control())
                .take(max)
                .collect::<String>()
        })
    };
    json!({
        "key": format!("{}:{}", record.run_id, record.round),
        "runId": record.run_id.chars().take(120).collect::<String>(),
        "round": record.round,
        "state": record.state,
        "triggerSource": bounded(record.trigger_source.as_deref(), 40),
        "driver": bounded(record.driver.as_deref(), 20),
        "visible": record.visible,
        "startedAt": (record.started_epoch * 1000.0).round() as i64,
        "endedAt": record.ended_epoch.map(|epoch| (epoch * 1000.0).round() as i64),
        "submitCount": record.submit_count,
        "outcome": bounded(record.outcome.as_deref(), 40),
        "reason": record.reason.as_deref().map(sanitize_reason),
        "detail": record.detail.as_deref().map(sanitize_reason),
        "upstreamStatus": record.upstream_status,
        "evidenceVerdict": bounded(record.evidence_verdict.as_deref(), 40),
        "rejectedBeforeExpiryStatus": record.rejected_before_expiry_status,
    })
}
