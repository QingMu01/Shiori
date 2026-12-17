//! UTC RFC 3339 timestamps used on the wire and in SQLite.
//!
//! Tests can pin business time with `SHIORI_TEST_CLOCK_RFC3339`, but only in
//! debug builds when `SHIORI_ALLOW_TEST_FAULTS=1` (contract §7.5).

use chrono::{DateTime, SecondsFormat, Utc};

#[cfg(debug_assertions)]
fn test_clock() -> Option<DateTime<Utc>> {
    if std::env::var("SHIORI_ALLOW_TEST_FAULTS").ok().as_deref() != Some("1") {
        return None;
    }
    let raw = std::env::var("SHIORI_TEST_CLOCK_RFC3339").ok()?;
    DateTime::parse_from_rfc3339(raw.trim())
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

#[cfg(not(debug_assertions))]
fn test_clock() -> Option<DateTime<Utc>> {
    None
}

fn current_utc() -> DateTime<Utc> {
    test_clock().unwrap_or_else(Utc::now)
}

pub fn now_rfc3339() -> String {
    current_utc().to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub fn now_epoch() -> i64 {
    current_utc().timestamp()
}

pub fn now_millis() -> u128 {
    let fixed = test_clock().map(|value| value.timestamp_millis().max(0) as u128);
    fixed.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or(0)
    })
}

pub fn format_epoch(epoch: i64) -> String {
    DateTime::<Utc>::from_timestamp(epoch, 0)
        .map(|value| value.to_rfc3339_opts(SecondsFormat::Secs, true))
        .unwrap_or_else(now_rfc3339)
}

pub fn compact_utc_stamp() -> String {
    current_utc().format("%Y%m%dT%H%M%SZ").to_string()
}
