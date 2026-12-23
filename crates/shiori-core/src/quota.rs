//! In-memory session quota enforcement for the data channel.
//!
//! Quotas are tracked per session inside the Core process and reset on
//! restart, as documented in docs/contracts/core-api.md §6.4.

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::Value;
use shiori_api::{ApiError, DEFAULT_CONTENT_READ_BYTES, ErrorCode, SessionQuota};

#[derive(Default)]
pub struct QuotaTracker {
    sessions: Mutex<HashMap<String, SessionUsage>>,
}

#[derive(Default, Clone)]
struct SessionUsage {
    minute_window: i64,
    minute_count: u32,
    day_window: i64,
    day_count: u32,
}

impl QuotaTracker {
    pub fn check_request(
        &self,
        session_id: &str,
        quota: &SessionQuota,
        now_millis: u128,
    ) -> Result<(), ApiError> {
        let minute_window = (now_millis / 60_000) as i64;
        let day_window = (now_millis / 86_400_000) as i64;
        let minute_retry_ms = (60_000 - (now_millis % 60_000)).max(1) as u64;
        let day_retry_ms = (86_400_000 - (now_millis % 86_400_000)).max(1) as u64;

        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if sessions.len() > 4096 {
            sessions.retain(|_, usage| usage.day_window == day_window);
        }
        let usage = sessions.entry(session_id.to_string()).or_default();
        if usage.minute_window != minute_window {
            usage.minute_window = minute_window;
            usage.minute_count = 0;
        }
        if usage.day_window != day_window {
            usage.day_window = day_window;
            usage.day_count = 0;
        }
        if let Some(limit) = quota.max_requests_per_minute
            && usage.minute_count >= limit
        {
            return Err(rate_limited("max_requests_per_minute", minute_retry_ms));
        }
        if let Some(limit) = quota.max_requests_per_day
            && usage.day_count >= limit
        {
            return Err(rate_limited("max_requests_per_day", day_retry_ms));
        }
        usage.minute_count = usage.minute_count.saturating_add(1);
        usage.day_count = usage.day_count.saturating_add(1);
        Ok(())
    }
}

fn rate_limited(limit: &str, retry_after_ms: u64) -> ApiError {
    ApiError::new(ErrorCode::RateLimited, "session quota exceeded")
        .with_detail("limit", limit)
        .with_detail("retry_after_ms", retry_after_ms)
}

pub fn enforce_batch_quota(
    method: &str,
    params: &Value,
    quota: &SessionQuota,
) -> Result<(), ApiError> {
    let Some(limit) = quota.max_batch_size else {
        return Ok(());
    };
    let items = match method {
        "assets.import.plan" => params
            .get("manifest")
            .and_then(|manifest| manifest.get("items"))
            .and_then(Value::as_array),
        "assets.get"
        | "assets.update_metadata"
        | "assets.revert_metadata"
        | "assets.review_metadata"
        | "assets.trash"
        | "assets.restore"
        | "assets.move"
        | "assets.export"
        | "candidates.update_metadata"
        | "admin.retention.purge" => params.get("items").and_then(Value::as_array),
        "collections.update" => params.get("operations").and_then(Value::as_array),
        _ => None,
    };
    if let Some(items) = items
        && items.len() > limit as usize
    {
        return Err(rate_limited("max_batch_size", 0));
    }
    Ok(())
}

pub fn enforce_content_quota(params: &Value, quota: &SessionQuota) -> Result<(), ApiError> {
    let Some(limit) = quota.max_content_bytes else {
        return Ok(());
    };
    let requested = match params.get("max_bytes") {
        None => DEFAULT_CONTENT_READ_BYTES,
        Some(value) => match value.as_u64() {
            Some(value) => value,
            // Let normal parameter validation report invalid types/ranges.
            None => return Ok(()),
        },
    };
    if requested > limit {
        return Err(rate_limited("max_content_bytes", 0));
    }
    Ok(())
}
