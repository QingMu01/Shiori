//! Garbage collection of terminal delivery staging and job directories.

use std::collections::BTreeSet;
use std::fs::{self};
use std::path::Path;

use shiori_api::{ApiError, DeliveryStatus};

use super::deliveries::parse_delivery_status;
use super::staging::STAGING_PREFIX;
use crate::process::state::CoreState;
use crate::storage::time::now_epoch;

// ---------------------------------------------------------------------------
// Maintenance: remove terminal delivery staging and job directories
// ---------------------------------------------------------------------------
fn dir_age_seconds(path: &Path) -> Option<u64> {
    let modified = fs::symlink_metadata(path).ok()?.modified().ok()?;
    let modified_epoch = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    Some(now_epoch().saturating_sub(modified_epoch).max(0) as u64)
}

fn remove_staging_path(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                fs::remove_dir_all(path).is_ok()
            } else {
                fs::remove_file(path).is_ok()
            }
        }
        Err(_) => false,
    }
}

/// Removes terminal delivery staging directories and terminal export job
/// derived directories.
pub(crate) fn cleanup_staging_for_gc(
    state: &CoreState,
    min_age_seconds: u64,
) -> Result<u64, ApiError> {
    struct DeliveryStage {
        delivery_id: String,
        target_path: String,
        status: DeliveryStatus,
    }
    let (deliveries, terminal_export_jobs, active_export_jobs) = {
        let conn = state.db.lock();
        let mut statement = crate::storage::db::map_db(
            "gc deliveries prepare",
            conn.prepare("SELECT delivery_id, target_path, status FROM export_deliveries"),
        )?;
        let mapped = statement
            .query_map([], |row| {
                let status_text: String = row.get(2)?;
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    parse_delivery_status(&status_text),
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        let deliveries = crate::storage::db::map_db("gc deliveries query", mapped)?
            .into_iter()
            .filter_map(|(delivery_id, target_path, status)| {
                status.map(|status| DeliveryStage {
                    delivery_id,
                    target_path,
                    status,
                })
            })
            .collect::<Vec<_>>();
        let mut statement = crate::storage::db::map_db(
            "gc export jobs prepare",
            conn.prepare("SELECT job_id, status FROM jobs WHERE kind = 'export_assets'"),
        )?;
        let mapped = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        let mut terminal_jobs = BTreeSet::new();
        let mut active_jobs = BTreeSet::new();
        for (job_id, status_text) in crate::storage::db::map_db("gc export jobs query", mapped)? {
            match status_text.as_str() {
                "queued" | "running" => {
                    active_jobs.insert(job_id);
                }
                "succeeded" | "partial" | "failed" | "cancelled" => {
                    terminal_jobs.insert(job_id);
                }
                _ => {}
            }
        }
        (deliveries, terminal_jobs, active_jobs)
    };

    let mut removed = 0u64;
    // Terminal delivery staging directories located from stored target paths.
    for delivery in &deliveries {
        if matches!(
            delivery.status,
            DeliveryStatus::Delivered | DeliveryStatus::Failed
        ) {
            let target = Path::new(&delivery.target_path);
            if let Some(parent) = target.parent() {
                let staging = parent.join(format!("{STAGING_PREFIX}{}.tmp", delivery.delivery_id));
                if remove_staging_path(&staging) {
                    removed = removed.saturating_add(1);
                }
            }
        }
    }

    // Library-side derived export job directories.
    let export_jobs_dir = state
        .library
        .root()
        .join("derived")
        .join("jobs")
        .join("export");
    if let Ok(entries) = fs::read_dir(&export_jobs_dir) {
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() || !file_type.is_dir() {
                continue;
            }
            let job_id = entry.file_name().to_string_lossy().into_owned();
            if active_export_jobs.contains(&job_id) {
                continue;
            }
            let terminal = terminal_export_jobs.contains(&job_id);
            let old_enough =
                dir_age_seconds(&entry.path()).is_some_and(|age| age >= min_age_seconds);
            if terminal || old_enough {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
    Ok(removed)
}
