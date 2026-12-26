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

/// Test-only switch forcing model preview rendering to fail without touching
/// authoritative state.
pub fn model_render_failure() -> bool {
    #[cfg(not(debug_assertions))]
    {
        false
    }
    #[cfg(debug_assertions)]
    {
        test_faults_allowed()
            && std::env::var("SHIORI_TEST_MODEL_RENDER_FAIL")
                .ok()
                .as_deref()
                == Some("1")
    }
}

/// Test-only marker written right before `events.watch` blocks so integration
/// tests can trigger ACL/session/shutdown changes without timing races.
pub fn watch_waiting() {
    #[cfg(debug_assertions)]
    {
        if !test_faults_allowed() {
            return;
        }
        let Ok(path) = std::env::var("SHIORI_TEST_WATCH_MARKER") else {
            return;
        };
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "waiting");
            let _ = file.flush();
        }
    }
}

/// Artificial delay applied inside the media index frame loop so tests can
/// cancel or interrupt a running long task between checkpoints.
pub fn media_index_delay() -> Duration {
    env_ms("SHIORI_TEST_MEDIA_INDEX_DELAY_MS")
}

/// Artificial delay after the final audio waveform stage so tests can cancel
/// between the last stage checkpoint and the terminal state write.
pub fn media_index_audio_delay() -> Duration {
    env_ms("SHIORI_TEST_MEDIA_INDEX_AUDIO_DELAY_MS")
}

/// Artificial delay for derived processing, only honoured in debug
/// fault-enabled test runs. Used to prove slow work runs outside database
/// transactions.
pub fn derived_delay() -> Duration {
    env_ms("SHIORI_TEST_DERIVED_DELAY_MS")
}

fn env_ms(name: &str) -> Duration {
    #[cfg(not(debug_assertions))]
    {
        let _ = name;
        Duration::ZERO
    }
    #[cfg(debug_assertions)]
    {
        if !test_faults_allowed() {
            return Duration::ZERO;
        }
        std::env::var(name)
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map(Duration::from_millis)
            .unwrap_or(Duration::ZERO)
    }
}

#[cfg(debug_assertions)]
fn env_flag(name: &str) -> bool {
    test_faults_allowed() && std::env::var(name).ok().as_deref() == Some("1")
}

/// Delay between reserving an analysis unit and rechecking authority before
/// dispatch, used to exercise dispatch-time configuration changes.
pub fn analysis_dispatch_delay() -> Duration {
    env_ms("SHIORI_TEST_ANALYSIS_DISPATCH_DELAY_MS")
}

/// Delay between the pre-call recheck and input preparation, used to exercise
/// the text digest race.
pub fn analysis_prepare_delay() -> Duration {
    env_ms("SHIORI_TEST_ANALYSIS_PREPARE_DELAY_MS")
}

/// Panics inside the provider call worker before any HTTP request; only
/// honoured in debug fault-enabled test runs.
pub fn analysis_worker_panic() -> bool {
    #[cfg(not(debug_assertions))]
    {
        false
    }
    #[cfg(debug_assertions)]
    {
        env_flag("SHIORI_TEST_ANALYSIS_PANIC")
    }
}

/// Simulates a thread spawn failure in the analysis scheduler.
pub fn analysis_spawn_fail() -> bool {
    #[cfg(not(debug_assertions))]
    {
        false
    }
    #[cfg(debug_assertions)]
    {
        env_flag("SHIORI_TEST_ANALYSIS_SPAWN_FAIL")
    }
}

/// Optional override for the analysis provider HTTP request deadline.
pub fn http_timeout_override() -> Option<Duration> {
    #[cfg(not(debug_assertions))]
    {
        None
    }
    #[cfg(debug_assertions)]
    {
        if !test_faults_allowed() {
            return None;
        }
        std::env::var("SHIORI_TEST_HTTP_TIMEOUT_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .filter(|ms| *ms > 0)
            .map(Duration::from_millis)
    }
}

/// Optional delay between reading a replacement source file and staging its
/// bytes, used by tests to simulate concurrent source changes.
pub fn content_source_delay() -> Duration {
    env_ms("SHIORI_TEST_CONTENT_SOURCE_DELAY_MS")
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

/// Optional override for the export processor execution deadline.
pub fn export_processor_timeout_override() -> Option<Duration> {
    #[cfg(not(debug_assertions))]
    {
        None
    }
    #[cfg(debug_assertions)]
    {
        if !test_faults_allowed() {
            return None;
        }
        std::env::var("SHIORI_TEST_EXPORT_PROCESSOR_TIMEOUT_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .filter(|ms| *ms > 0)
            .map(Duration::from_millis)
    }
}

/// Artificial delay inside export item processing so tests can trigger the
/// processor time limit.
pub fn export_processor_delay() -> Duration {
    env_ms("SHIORI_TEST_EXPORT_PROCESSOR_DELAY_MS")
}

/// Deterministic per-item processor elapsed step for export timeout tests.
/// When set, budget accounting uses this step instead of wall time so tests
/// do not depend on runner filesystem speed.
pub fn export_processor_step_override() -> Option<u64> {
    #[cfg(not(debug_assertions))]
    {
        None
    }
    #[cfg(debug_assertions)]
    {
        if !test_faults_allowed() {
            return None;
        }
        std::env::var("SHIORI_TEST_EXPORT_PROCESSOR_STEP_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .filter(|ms| *ms > 0)
    }
}

/// Delay before staging export outputs so tests can tamper with candidates.
pub fn export_stage_delay() -> Duration {
    env_ms("SHIORI_TEST_EXPORT_STAGE_DELAY_MS")
}

/// Optional job/attempt-scoped gate before staging verification. The job
/// writes `<dir>/<job_id>/ready-<attempt>` and waits for
/// `<dir>/<job_id>/release-<attempt>` so tests can tamper with derived
/// candidates without wall-clock races.
pub fn export_stage_gate(job_id: &str, attempt: u32) {
    #[cfg(debug_assertions)]
    {
        if !test_faults_allowed() {
            return;
        }
        let Ok(dir) = std::env::var("SHIORI_TEST_EXPORT_STAGE_GATE_DIR") else {
            return;
        };
        let job_dir = std::path::PathBuf::from(dir).join(job_id);
        let _ = std::fs::create_dir_all(&job_dir);
        let ready = job_dir.join(format!("ready-{attempt}"));
        let release = job_dir.join(format!("release-{attempt}"));
        let _ = std::fs::write(&ready, b"ready");
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while !release.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = (job_id, attempt);
    }
}

/// Artificial delay during backup/restore staging after snapshot protection
/// is installed (or files copied), only honoured in debug fault-enabled test
/// runs. Lets tests exercise concurrent GC/purge protection windows.
pub fn backup_copy_delay() -> Duration {
    env_ms("SHIORI_TEST_BACKUP_DELAY_MS")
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
