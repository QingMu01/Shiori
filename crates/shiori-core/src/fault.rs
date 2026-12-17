//! Test-only crash injection points (contract §7.5).
//!
//! Faults are recognised only in debug builds and only when
//! `SHIORI_ALLOW_TEST_FAULTS=1` is set; release builds ignore all test
//! environment variables. Triggering a point aborts the process immediately
//! without running destructors, which models a power loss while leaving
//! SQLite WAL recovery and file-system artifacts for the restart tests.

use std::time::Duration;

#[cfg(debug_assertions)]
fn test_faults_allowed() -> bool {
    std::env::var("SHIORI_ALLOW_TEST_FAULTS").ok().as_deref() == Some("1")
}

/// Aborts the process when `point` is listed in `SHIORI_TEST_FAULT_POINTS`.
pub fn trigger(point: &str) {
    #[cfg(not(debug_assertions))]
    {
        let _ = point;
    }
    #[cfg(debug_assertions)]
    {
        if !test_faults_allowed() {
            return;
        }
        let Ok(points) = std::env::var("SHIORI_TEST_FAULT_POINTS") else {
            return;
        };
        if points
            .split(',')
            .map(str::trim)
            .any(|candidate| candidate == point)
        {
            std::process::abort();
        }
    }
}

/// Artificial delay for derived processing, only honoured in debug
/// fault-enabled test runs. Used to prove slow work runs outside database
/// transactions.
pub fn derived_delay() -> Duration {
    #[cfg(not(debug_assertions))]
    {
        Duration::ZERO
    }
    #[cfg(debug_assertions)]
    {
        if !test_faults_allowed() {
            return Duration::ZERO;
        }
        std::env::var("SHIORI_TEST_DERIVED_DELAY_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map(Duration::from_millis)
            .unwrap_or(Duration::ZERO)
    }
}

/// Artificial delay after staging copied and closed its temp file, only
/// honoured in debug fault-enabled test runs. Lets tests trigger GC while a
/// staging request is still in flight.
pub fn blob_staging_delay() -> Duration {
    #[cfg(not(debug_assertions))]
    {
        Duration::ZERO
    }
    #[cfg(debug_assertions)]
    {
        if !test_faults_allowed() {
            return Duration::ZERO;
        }
        std::env::var("SHIORI_TEST_BLOB_STAGING_DELAY_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map(Duration::from_millis)
            .unwrap_or(Duration::ZERO)
    }
}

/// Artificial delay after a staged blob is atomically placed but before the
/// authority transaction begins, only honoured in debug fault-enabled test
/// runs. Lets tests trigger GC while the placed blob is still uncommitted.
pub fn blob_finalize_delay() -> Duration {
    #[cfg(not(debug_assertions))]
    {
        Duration::ZERO
    }
    #[cfg(debug_assertions)]
    {
        if !test_faults_allowed() {
            return Duration::ZERO;
        }
        std::env::var("SHIORI_TEST_BLOB_FINALIZE_DELAY_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map(Duration::from_millis)
            .unwrap_or(Duration::ZERO)
    }
}
