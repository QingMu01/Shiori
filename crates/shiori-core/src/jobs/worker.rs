//! Background worker: job runner loop and outbox-derived consumer loop.
//!
//! All slow work (I/O, decoding, derived computation, delays) happens outside
//! database locks. Database access is limited to short claim/commit
//! transactions.

use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use shiori_api::{ApiError, JobKind, JobStatus};

use crate::process::shutdown::Shutdown;
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

pub fn spawn(state: Arc<CoreState>) -> std::io::Result<JoinHandle<()>> {
    if crate::jobs::find_runner("import_commit").is_none() {
        crate::import::register_default_runner();
    }
    if crate::jobs::find_runner("export_assets").is_none() {
        crate::export::register_default_runner();
    }
    if crate::jobs::find_runner("save_as").is_none() {
        crate::save_as::register_default_runner();
    }
    if crate::jobs::find_runner("media_index").is_none() {
        crate::timed::media_index::register_default_runner();
    }
    thread::Builder::new()
        .name("shiori-worker".to_string())
        .spawn(move || run_loop(state))
}

const IDLE_SLEEP: Duration = Duration::from_millis(100);
const PURGE_INTERVAL: Duration = Duration::from_secs(1);
const GC_INTERVAL: Duration = Duration::from_secs(5);
const VERSION_STATS_RECONCILE_INTERVAL: Duration = Duration::from_secs(2);
const PREVIEW_RECONCILE_INTERVAL: Duration = Duration::from_secs(2);
const MEDIA_REPAIR_INTERVAL: Duration = Duration::from_secs(2);
// Comparing every stored document against authoritative metadata, aliases,
// semantic evidence and content units is expensive; the lightweight count
// check still runs each pass.
const SEARCH_DRIFT_SCAN_INTERVAL: Duration = Duration::from_secs(10);

fn run_loop(state: Arc<CoreState>) {
    recover_interrupted(&state);
    let mut last_purge = Instant::now() - PURGE_INTERVAL;
    let mut last_gc = Instant::now() - GC_INTERVAL;
    let mut last_version_stats = Instant::now() - VERSION_STATS_RECONCILE_INTERVAL;
    let mut last_preview_reconcile = Instant::now() - PREVIEW_RECONCILE_INTERVAL;
    let mut last_media_repair = Instant::now() - MEDIA_REPAIR_INTERVAL;
    let mut last_search_drift: Option<Instant> = None;
    loop {
        if state.shutdown.is_requested() {
            break;
        }
        let mut did_work = false;

        if last_purge.elapsed() >= PURGE_INTERVAL {
            last_purge = Instant::now();
            let mut purged = 0usize;
            match crate::library::maintenance::purge_expired(&state) {
                Ok(count) => purged = count,
                Err(error) => log_worker_error("purge", &error),
            }
            if purged > 0 {
                did_work = true;
            }
            if purged > 0 || last_gc.elapsed() >= GC_INTERVAL {
                last_gc = Instant::now();
                match crate::library::maintenance::automatic_gc(&state, 0) {
                    Ok(outcome)
                        if !outcome.removed_hashes.is_empty()
                            || outcome.removed_tmp_files > 0
                            || outcome.removed_export_staging > 0 =>
                    {
                        did_work = true;
                    }
                    Ok(_) => {}
                    Err(error) => log_worker_error("gc", &error),
                }
            }
        }

        match process_one_job(&state) {
            Ok(true) => did_work = true,
            Ok(false) => {}
            Err(error) => log_worker_error("job", &error),
        }

        if last_version_stats.elapsed() >= VERSION_STATS_RECONCILE_INTERVAL {
            last_version_stats = Instant::now();
            match crate::jobs::derived::reconcile_version_stats(&state) {
                Ok(true) => did_work = true,
                Ok(false) => {}
                Err(error) => log_worker_error("derived_reconcile", &error),
            }
        }
        if last_media_repair.elapsed() >= MEDIA_REPAIR_INTERVAL {
            last_media_repair = Instant::now();
            match crate::timed::media_index::repair_missing_media_index(&state) {
                Ok(count) if count > 0 => did_work = true,
                Ok(_) => {}
                Err(error) => log_worker_error("media_index_repair", &error),
            }
        }
        if last_preview_reconcile.elapsed() >= PREVIEW_RECONCILE_INTERVAL {
            last_preview_reconcile = Instant::now();
            match crate::jobs::derived::reconcile_previews(&state) {
                Ok(true) => did_work = true,
                Ok(false) => {}
                Err(error) => log_worker_error("preview_reconcile", &error),
            }
        }
        let derived_outcome = crate::jobs::derived::process_next(&state, &state.shutdown);
        match &derived_outcome {
            Ok(true) => did_work = true,
            Ok(false) => {}
            Err(error) => log_worker_error("derived", error),
        }
        let drift_due = match last_search_drift {
            None => true,
            Some(last) => last.elapsed() >= SEARCH_DRIFT_SCAN_INTERVAL,
        };
        let search_outcome = if drift_due {
            last_search_drift = Some(Instant::now());
            crate::search::reconcile_search_index_full(&state)
        } else {
            crate::search::reconcile_search_index(&state)
        };
        match search_outcome {
            Ok(true) => did_work = true,
            Ok(false) => {}
            Err(error) => log_worker_error("search_index", &error),
        }

        if !did_work && !sleep_interruptible(IDLE_SLEEP, &state.shutdown) {
            break;
        }
    }
}

fn recover_interrupted(state: &CoreState) {
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let Ok(tx) = conn.transaction() else {
        return;
    };
    if let Err(error) = crate::jobs::recover_interrupted(&tx, &now_text) {
        log_worker_error("job_recovery", &error);
        return;
    }
    let _ = tx.commit();
}

fn process_one_job(state: &CoreState) -> Result<bool, ApiError> {
    let now_text = now_rfc3339();
    let claimed = {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        let queued = crate::jobs::queued_jobs(&tx)?;
        let mut selected = None;
        for (job_id, kind) in queued {
            if crate::jobs::find_runner(&kind).is_some() {
                selected = Some((job_id, kind));
                break;
            }
        }
        let Some((job_id, _kind)) = selected else {
            drop(tx);
            return Ok(false);
        };
        let Some(claimed) = crate::jobs::claim_job_in_tx(&tx, &job_id, &now_text)? else {
            drop(tx);
            return Ok(false);
        };
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        claimed
    };
    let Some(runner) = crate::jobs::find_runner(crate::jobs::kind_as_str(claimed.kind)) else {
        // A queued job whose runner disappeared stays queued; claim_job_in_tx
        // only selects registered kinds, so this is defensive.
        return Ok(false);
    };
    let outcome = runner.run(state, &claimed);
    let finish_now = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if crate::jobs::is_cancel_requested_in_tx(&tx, &claimed.job_id)? {
        let result_value = match outcome.as_ref() {
            Ok(result) => Some(result.clone()),
            Err(_) => match claimed.kind {
                JobKind::ImportCommit => Some(crate::import::finalize_cancelled_import_job_tx(
                    &tx,
                    &claimed.job_id,
                    &finish_now,
                )?),
                JobKind::SaveAs => crate::save_as::finalize_cancelled_save_as_job_tx(
                    &tx,
                    &claimed.job_id,
                    &finish_now,
                )?,
                JobKind::MediaIndex => {
                    // A cancelled media index job must not leave its derived
                    // state marked done (for example if cancellation lands
                    // between the runner's terminal write and job finish).
                    crate::storage::db::map_db(
                        "media index cancel state revert",
                        tx.execute(
                            "UPDATE media_index_state
                             SET status = 'pending', updated_at = ?1
                             WHERE job_id = ?2 AND status = 'done'",
                            rusqlite::params![finish_now, claimed.job_id],
                        ),
                    )?;
                    None
                }
                _ => None,
            },
        };
        crate::jobs::mark_job_cancelled(&tx, &claimed.job_id, result_value.as_ref(), &finish_now)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(true);
    }
    match outcome {
        Ok(result) => {
            crate::jobs::finish_job(&tx, &claimed.job_id, Some(&result), None, &finish_now)?;
        }
        Err(error) => {
            let status = crate::jobs::requeue_or_fail(
                &tx,
                &claimed.job_id,
                claimed.attempts,
                &error,
                &finish_now,
            )?;
            if matches!(status, JobStatus::Queued) {
                let _ = tx.commit();
                drop(conn);
                let backoff = crate::process::fault::derived_delay().max(Duration::from_millis(50));
                let _ = sleep_interruptible(backoff, &state.shutdown);
                return Ok(true);
            }
        }
    }
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(true)
}

/// Sleeps in small slices so shutdown is prompt. Returns `false` when
/// shutdown interrupted the delay.
pub fn sleep_interruptible(duration: Duration, shutdown: &Shutdown) -> bool {
    let deadline = Instant::now() + duration;
    loop {
        if shutdown.is_requested() {
            return false;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return true;
        };
        if remaining.is_zero() {
            return true;
        }
        thread::sleep(remaining.min(Duration::from_millis(5)));
    }
}

fn log_worker_error(context: &str, error: &ApiError) {
    crate::process::log::error(
        "worker_error",
        &[
            ("context", serde_json::Value::String(context.to_string())),
            (
                "error_code",
                serde_json::Value::String(error.code.as_str().to_string()),
            ),
            ("detail", serde_json::Value::String(error.to_string())),
        ],
    );
}
