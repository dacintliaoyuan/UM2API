use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};

use super::{
    desktop_trend_value, is_retry, ledger_status, missing_request_summary, model_speeds,
    read_ledger_cached, request_analytics, requests_reading, requests_summary,
    validate_usage_query, window_bounds, CachedLedger, Event, RequestSource, UmQueryError,
};

/// One desktop overview snapshot built from a single cached ledger read.
#[derive(Debug, Clone, PartialEq)]
pub struct DesktopOverview {
    pub trend: Value,
    pub summary: Value,
    pub model_speeds: Value,
    pub today_counts: Value,
    pub today_status: &'static str,
    pub today_note: String,
}

/// The selected range uses `query_ms` and its source filter. The issue
/// counter always uses the actual day at `now_ms` across all sources.
pub fn desktop_overview(
    ledger: &Path,
    range: &str,
    query_ms: f64,
    now_ms: f64,
    source: RequestSource,
) -> Result<DesktopOverview, UmQueryError> {
    desktop_overview_with_reader(range, query_ms, now_ms, source, || {
        read_ledger_cached(ledger)
    })
}

fn desktop_overview_with_reader(
    range: &str,
    query_ms: f64,
    now_ms: f64,
    source: RequestSource,
    mut read: impl FnMut() -> Arc<CachedLedger>,
) -> Result<DesktopOverview, UmQueryError> {
    validate_usage_query(range, query_ms)?;
    if !now_ms.is_finite() {
        return Err(UmQueryError(
            "invalid desktop usage range or time".to_string(),
        ));
    }
    let read = read();
    let (status, note) = ledger_status(&read);
    let trend = desktop_trend_value(&read, source, status, &note, range, query_ms)?;
    let (summary, model_speeds) =
        desktop_request_analytics(&read, range, query_ms, source, status, &note)?;
    let today_counts = desktop_today_counts(&read, now_ms, status)?;
    Ok(DesktopOverview {
        trend,
        summary,
        model_speeds,
        today_counts,
        today_status: status,
        today_note: note,
    })
}

fn desktop_request_analytics(
    read: &CachedLedger,
    range: &str,
    query_ms: f64,
    source: RequestSource,
    status: &'static str,
    note: &str,
) -> Result<(Value, Value), UmQueryError> {
    let (start, end, _) = window_bounds(range, query_ms)?;
    if matches!(status, "missing" | "unavailable") {
        return Ok((missing_request_summary(note), json!([])));
    }
    let slice = read.window_slice(start, end);
    let mut logical = Vec::new();
    let mut retries = Vec::new();
    for event in slice {
        if !source.matches(event) || !event.visible_in_requests() {
            continue;
        }
        if is_retry(event) {
            retries.push(event);
        } else {
            logical.push(event);
        }
    }
    let analytics = request_analytics(logical, &retries);
    Ok((
        requests_summary(&analytics, true),
        model_speeds(&analytics, true),
    ))
}

fn desktop_today_counts(
    read: &CachedLedger,
    now_ms: f64,
    status: &'static str,
) -> Result<Value, UmQueryError> {
    let (start, end, _) = window_bounds("today", now_ms)?;
    if matches!(status, "missing" | "unavailable") {
        return Ok(json!({}));
    }
    let logical: Vec<&Event> = read
        .window_slice(start, end)
        .iter()
        .filter(|event| event.visible_in_requests())
        .filter(|event| !is_retry(event))
        .collect();
    Ok(Value::Object(requests_reading(&logical).2))
}

#[cfg(test)]
mod tests {
    use super::desktop_overview_with_reader;
    use crate::ledger_query::{CachedLedger, DurationState, Event, RequestSource};
    use serde_json::json;
    use std::sync::Arc;

    fn beijing_ms(text: &str) -> f64 {
        chrono::DateTime::parse_from_rfc3339(text)
            .expect("timestamp")
            .timestamp_millis() as f64
    }

    fn event(
        time: &str,
        model: &str,
        input_tokens: i64,
        output_tokens: i64,
        status: &str,
        request_id: &str,
        request_source: &str,
    ) -> Event {
        Event {
            ms: Some(beijing_ms(time)),
            model: model.to_string(),
            input_tokens: Some(input_tokens),
            output_tokens: Some(output_tokens),
            duration_ms: Some(1000),
            duration_state: DurationState::Ok,
            first_token_ms: Some(100),
            stream: Some(true),
            request_source: Some(request_source.to_string()),
            desktop_retained: None,
            desktop_trace: Vec::new(),
            status: Some(json!(status)),
            cache_tokens: Some(0),
            reasoning_tokens: Some(0),
            cache_report_status: Some("reported".to_string()),
            request_id: Some(request_id.to_string()),
            usage_source: Some("upstream".to_string()),
            estimated: false,
        }
    }

    fn sample_read() -> Arc<CachedLedger> {
        let request_id = "a".repeat(32);
        Arc::new(CachedLedger::from_events(
            vec![
                event(
                    "2026-11-17T10:00:00+08:00",
                    "m1",
                    100,
                    20,
                    "ok",
                    &request_id,
                    "daily",
                ),
                event(
                    "2026-11-17T10:00:05+08:00",
                    "m1",
                    5,
                    0,
                    "upstream_transient_retried",
                    &request_id,
                    "daily",
                ),
            ],
            true,
            Vec::new(),
            false,
            true,
        ))
    }

    #[test]
    fn desktop_overview_reads_ledger_exactly_once() {
        let mut calls = 0;
        let overview = desktop_overview_with_reader(
            "today",
            beijing_ms("2026-11-17T12:00:00+08:00"),
            beijing_ms("2026-11-17T12:00:00+08:00"),
            RequestSource::All,
            || {
                calls += 1;
                assert_eq!(calls, 1, "ledger must be read exactly once");
                sample_read()
            },
        )
        .expect("overview");

        assert_eq!(calls, 1);
        assert_eq!(overview.today_status, "ok");
        assert_eq!(overview.today_counts["success"], json!(1));
        assert_eq!(
            overview.summary["requests"]["recorded"],
            json!({"kind": "exact", "value": 1})
        );
        assert_eq!(
            overview.trend["total"]["tokens"],
            json!({"kind": "exact", "value": 125})
        );
    }

    #[test]
    fn invalid_overview_query_does_not_read_ledger() {
        let mut calls = 0;
        let range = desktop_overview_with_reader(
            "90d",
            beijing_ms("2026-11-17T12:00:00+08:00"),
            beijing_ms("2026-11-17T12:00:00+08:00"),
            RequestSource::All,
            || {
                calls += 1;
                sample_read()
            },
        );
        assert!(range.is_err());
        assert_eq!(calls, 0);

        let query_time = desktop_overview_with_reader(
            "today",
            f64::NAN,
            beijing_ms("2026-11-17T12:00:00+08:00"),
            RequestSource::All,
            || {
                calls += 1;
                sample_read()
            },
        );
        assert!(query_time.is_err());
        assert_eq!(calls, 0);

        let today_time = desktop_overview_with_reader(
            "today",
            beijing_ms("2026-11-17T12:00:00+08:00"),
            f64::INFINITY,
            RequestSource::All,
            || {
                calls += 1;
                sample_read()
            },
        );
        assert!(today_time.is_err());
        assert_eq!(calls, 0);
    }
}
