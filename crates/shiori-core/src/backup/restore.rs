//! `admin.backup.restore` into a new library path with forward migration and post-processing.

use std::collections::BTreeMap;
use std::fs::{self};
use std::io::{self};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, BackupIssue, BackupRestoreParams, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS,
    RestoreResult,
};

use super::create::parse_params;
use super::inspect::{inspect_backup, read_regular_file};
use super::io::{
    CopyFailure, conflict, copy_file_verified, ensure_private_dir, hash_file, invalid,
    log_io_error, ops_lock, set_private_file, sync_dir, sync_file, write_bytes_synced,
};
use super::staging::{
    PendingPublication, StagingGuard, cleanup_stale_staging, clear_pending_publication,
    pending_setting_key, recover_pending_publication, save_pending_publication,
};
use super::targets::validate_restore_target;
use super::validate_restore::validate_restored_catalog;
use super::{BackupManifest, LibraryMeta, RESTORE_PREFIX};
use crate::process::auth::sha256_hex;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::db::CURRENT_SCHEMA_VERSION;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// admin.backup.restore
// ---------------------------------------------------------------------------
pub(crate) fn restore(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match restore_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn restore_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.backup.restore";
    let parsed: BackupRestoreParams = parse_params(
        values,
        &["backup_path", "target_path", "expected_snapshot_sha256"],
        "backup restore params",
    )?;
    if parsed.backup_path.is_empty() {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    if parsed.target_path.is_empty() {
        return Err(invalid(
            "target_path",
            "invalid_path",
            "target path is invalid",
        ));
    }
    let _lock = ops_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    let pending_key = idempotency_key.map(|key| pending_setting_key(&principal, METHOD, key));
    if let Some(key) = idempotency_key {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Ok(replayed);
        }
        drop(tx);
    }
    if let Some(setting_key) = pending_key.as_deref()
        && let Some(value) = recover_pending_publication(
            state,
            auth,
            METHOD,
            "restore",
            setting_key,
            &hash,
            idempotency_key,
            request_id,
        )?
    {
        return Ok(value);
    }

    let backup_path_raw = Path::new(&parsed.backup_path);
    let backup_meta = match fs::metadata(backup_path_raw) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
        Err(error) => {
            log_io_error("restore backup inspect", error);
            return Err(invalid(
                "backup_path",
                "backup_invalid",
                "backup path is not readable",
            )
            .with_detail("issues", json!([])));
        }
    };
    if !backup_meta.is_dir() || fs::read_dir(backup_path_raw).is_err() {
        return Err(invalid(
            "backup_path",
            "backup_invalid",
            "backup path is not a readable directory",
        )
        .with_detail("issues", json!([])));
    }
    let inspection = inspect_backup(backup_path_raw)?;
    if let Some(manifest) = &inspection.manifest
        && manifest.library_schema_version > CURRENT_SCHEMA_VERSION
    {
        return Err(invalid(
            "backup_path",
            "backup_schema_too_new",
            "backup schema version is newer than supported",
        ));
    }
    if !inspection.result.valid {
        let details_value = serde_json::to_value(&inspection.result.issues)
            .map_err(|error| crate::storage::db::internal_error("issues encode", error))?;
        let codes: Vec<String> = inspection
            .result
            .issues
            .iter()
            .map(|issue| issue.code.clone())
            .collect();
        return Err(invalid(
            "backup_path",
            "backup_invalid",
            "backup verification failed",
        )
        .with_detail("issues", json!(codes))
        .with_detail("issue_details", details_value));
    }
    let actual_snapshot_sha = inspection.result.snapshot_sha256.clone().ok_or_else(|| {
        invalid(
            "backup_path",
            "backup_invalid",
            "backup manifest is missing",
        )
    })?;
    if let Some(expected) = parsed.expected_snapshot_sha256.as_deref()
        && expected != actual_snapshot_sha
    {
        return Err(invalid(
            "expected_snapshot_sha256",
            "snapshot_sha256_mismatch",
            "backup snapshot hash does not match expected value",
        )
        .with_detail("actual", actual_snapshot_sha.clone()));
    }
    let manifest = inspection.manifest.ok_or_else(|| {
        invalid(
            "backup_path",
            "backup_invalid",
            "backup manifest is missing",
        )
    })?;
    let library_meta = inspection.library_meta.ok_or_else(|| {
        invalid(
            "backup_path",
            "backup_invalid",
            "backup library metadata is missing",
        )
    })?;
    let previous_schema_version = manifest.library_schema_version;
    let restore_schema_version = CURRENT_SCHEMA_VERSION;

    let target = validate_restore_target(
        &parsed.target_path,
        state.library.root(),
        &state.runtime_dir,
        &fs::canonicalize(backup_path_raw).unwrap_or_else(|_| backup_path_raw.to_path_buf()),
    )?;
    cleanup_stale_staging(&target.parent, RESTORE_PREFIX, "restore");
    let staging_id = uuid::Uuid::new_v4().to_string();
    let mut staging = StagingGuard::begin(&target.parent, RESTORE_PREFIX, "restore", &staging_id)?;
    let staging_path = staging.path().to_path_buf();
    let marker_path = staging.marker_path().to_path_buf();

    let copy_failure = |code: &str, detail: Option<String>| -> ApiError {
        invalid(
            "backup_path",
            "backup_invalid",
            "failed to copy backup content",
        )
        .with_detail(
            "issues",
            json!([BackupIssue {
                code: code.to_string(),
                detail,
            }]),
        )
    };

    let backup_catalog = backup_path_raw.join("catalog.db");
    let staging_catalog = staging_path.join("catalog.db");
    if let Err(failure) = copy_file_verified(
        &backup_catalog,
        &staging_catalog,
        None,
        Some(&manifest.catalog_sha256),
    ) {
        return Err(match failure {
            CopyFailure::Missing => copy_failure("catalog_missing", None),
            CopyFailure::HashMismatch { actual, expected } => copy_failure(
                "catalog_sha256_mismatch",
                Some(format!("expected {expected}, got {actual}")),
            ),
            CopyFailure::SizeMismatch { .. } | CopyFailure::NotRegular => {
                copy_failure("catalog_integrity_failed", None)
            }
            CopyFailure::Io(error) => {
                log_io_error("restore catalog copy", error);
                ApiError::new(ErrorCode::Internal, "failed to copy backup catalog")
            }
        });
    }
    let backup_library_meta = backup_path_raw.join("library.json");
    let staging_library_meta = staging_path.join("library.json");
    let meta_bytes = match read_regular_file(&backup_library_meta) {
        Ok(bytes) => bytes,
        Err(_) => return Err(copy_failure("library_meta_missing", None)),
    };
    if sha256_hex(&meta_bytes) != manifest.library_meta_sha256 {
        return Err(copy_failure("library_meta_sha256_mismatch", None));
    }
    write_bytes_synced(&staging_library_meta, &meta_bytes)?;

    ensure_private_dir(&staging_path.join("blobs"))?;
    let mut blobs_verified = 0u64;
    for blob in &manifest.blobs {
        let relative = join_blob_segments(&blob.sha256);
        let source = backup_path_raw.join("blobs").join(&relative);
        let destination = staging_path.join("blobs").join(&relative);
        match copy_file_verified(
            &source,
            &destination,
            Some(blob.size_bytes),
            Some(&blob.sha256),
        ) {
            Ok(_) => blobs_verified += 1,
            Err(failure) => {
                return Err(match failure {
                    CopyFailure::Missing => copy_failure("blob_missing", Some(blob.sha256.clone())),
                    CopyFailure::SizeMismatch { actual, expected } => copy_failure(
                        "blob_size_mismatch",
                        Some(format!(
                            "blob {} expected {expected} bytes, got {actual}",
                            blob.sha256
                        )),
                    ),
                    CopyFailure::HashMismatch { actual, .. } => copy_failure(
                        "blob_sha256_mismatch",
                        Some(format!("blob {} hashed to {actual}", blob.sha256)),
                    ),
                    CopyFailure::NotRegular => copy_failure(
                        "blob_list_mismatch",
                        Some(format!("blob {} is not a regular file", blob.sha256)),
                    ),
                    CopyFailure::Io(error) => {
                        log_io_error("restore blob copy", error);
                        ApiError::new(ErrorCode::Internal, "failed to copy backup content")
                    }
                });
            }
        }
    }

    // Migration on the staged catalog uses the same forward-only single
    // transaction as Core startup, without creating an extra library backup.
    {
        let mut conn = Connection::open(&staging_catalog).map_err(|error| {
            log_io_error("restore catalog open", error);
            invalid(
                "backup_path",
                "backup_inconsistent",
                "failed to open staged catalog",
            )
            .with_detail("issue", "catalog_integrity_failed")
        })?;
        let _ = conn.busy_timeout(Duration::from_secs(5));
        let _ = conn.execute_batch("PRAGMA foreign_keys = ON;");
        if manifest.library_schema_version < restore_schema_version {
            let migration = {
                let mut migrate_conn = conn;
                let outcome = crate::storage::db::migrate(&mut migrate_conn);
                match outcome {
                    Ok(version) => {
                        if version != restore_schema_version {
                            Err(invalid(
                                "backup_path",
                                "backup_inconsistent",
                                "failed to migrate staged library",
                            )
                            .with_detail("issue", "migration_failed"))
                        } else {
                            Ok(migrate_conn)
                        }
                    }
                    Err(error) => {
                        crate::process::log::error(
                            "restore_migration_failed",
                            &[("detail", Value::String(error.to_string()))],
                        );
                        Err(invalid(
                            "backup_path",
                            "backup_inconsistent",
                            "failed to migrate staged library",
                        )
                        .with_detail("issue", "migration_failed"))
                    }
                }
            };
            conn = migration?;
        }
        let applied = crate::storage::db::applied_schema_version(&conn).map_err(|error| {
            crate::process::log::error(
                "restore_schema_inspect_failed",
                &[("detail", Value::String(error.to_string()))],
            );
            invalid(
                "backup_path",
                "backup_inconsistent",
                "failed to inspect staged library schema",
            )
            .with_detail("issue", "migration_failed")
        })?;
        if applied != restore_schema_version {
            return Err(invalid(
                "backup_path",
                "backup_inconsistent",
                "staged library schema does not match supported version",
            )
            .with_detail("issue", "migration_failed"));
        }
        if library_meta.schema_version < restore_schema_version {
            let updated = LibraryMeta {
                library_id: library_meta.library_id.clone(),
                schema_version: restore_schema_version,
                created_at: library_meta.created_at.clone(),
            };
            let mut bytes = serde_json::to_vec_pretty(&updated).map_err(|error| {
                crate::storage::db::internal_error("library meta encode", error)
            })?;
            bytes.push(b'\n');
            fs::write(&staging_library_meta, &bytes).map_err(|error| {
                log_io_error("restore library meta write", error);
                ApiError::new(
                    ErrorCode::Internal,
                    "failed to update staged library metadata",
                )
            })?;
            set_private_file(&staging_library_meta)?;
            sync_file(&staging_library_meta)?;
        }
        let manifest_sizes: BTreeMap<String, u64> = manifest
            .blobs
            .iter()
            .map(|blob| (blob.sha256.clone(), blob.size_bytes))
            .collect();
        if let Err(failure) = validate_restored_catalog(&conn, &manifest_sizes, &staging_path) {
            drop(conn);
            drop(staging);
            return Err(invalid(
                "backup_path",
                "backup_inconsistent",
                "restored library validation failed",
            )
            .with_detail("issue", failure.code)
            .with_detail("detail", failure.detail));
        }

        let purged_count: u64 = {
            let count: i64 = crate::storage::db::map_db(
                "restore purged count",
                conn.query_row(
                    "SELECT COUNT(*) FROM assets WHERE lifecycle = 'purged'",
                    [],
                    |row| row.get(0),
                ),
            )?;
            count.max(0) as u64
        };

        let sessions_revoked = apply_restore_postprocessing(
            &mut conn,
            auth,
            request_id,
            &now_text,
            &library_meta.library_id,
            &manifest,
            &actual_snapshot_sha,
            blobs_verified,
            previous_schema_version,
            restore_schema_version,
        )?;

        let mut warnings = Vec::new();
        if purged_count > 0 {
            warnings.push("backup contains purged assets".to_string());
        }
        if previous_schema_version < restore_schema_version {
            warnings.push(format!(
                "library schema migrated from v{previous_schema_version} to v{restore_schema_version}"
            ));
        }

        drop(conn);
        prepare_empty_restored_dirs(&staging_path)?;
        sync_file(&staging_catalog)?;
        sync_file(&staging_library_meta)?;
        sync_dir(&staging_path);
        let result = RestoreResult {
            library_id: library_meta.library_id.clone(),
            library_path: target.target.to_string_lossy().into_owned(),
            library_schema_version: restore_schema_version,
            backup_id: manifest.backup_id.clone(),
            snapshot_sha256: actual_snapshot_sha.clone(),
            blobs_verified,
            sessions_revoked,
            derived_cleared: true,
            rebuild_required: true,
            requires_session_reissue: true,
            warnings,
        };
        let value = serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("restore result encode", error))?;
        let staging_catalog_sha256 =
            hash_file(&staging_catalog)
                .map(|(sha, _)| sha)
                .map_err(|error| {
                    log_io_error("restore staged catalog hash", error);
                    ApiError::new(ErrorCode::Internal, "failed to hash staged library catalog")
                })?;
        let staging_meta_sha256 = hash_file(&staging_library_meta)
            .map(|(sha, _)| sha)
            .map_err(|error| {
                log_io_error("restore staged metadata hash", error);
                ApiError::new(
                    ErrorCode::Internal,
                    "failed to hash staged library metadata",
                )
            })?;
        crate::process::fault::trigger("restore.after_staging_before_rename");
        if let Some(setting_key) = pending_key.as_deref() {
            let pending = PendingPublication {
                version: 1,
                method: METHOD.to_string(),
                params_hash: hash.clone(),
                operation: "restore".to_string(),
                token: staging_id.clone(),
                destination: target.target.to_string_lossy().into_owned(),
                marker_path: marker_path.to_string_lossy().into_owned(),
                catalog_sha256: Some(staging_catalog_sha256),
                library_meta_sha256: Some(staging_meta_sha256),
                previous_schema_version: Some(previous_schema_version),
                request_at: now_text.clone(),
                request_epoch: now,
                result: value.clone(),
            };
            save_pending_publication(state, setting_key, &pending)?;
        }
        crate::process::fault::trigger("restore.after_pending_before_rename");
        if let Err(error) =
            crate::storage::fsutil::rename_dir_noreplace(&staging_path, &target.target)
        {
            if let Some(setting_key) = pending_key.as_deref() {
                clear_pending_publication(state, setting_key);
            }
            if error.kind() == io::ErrorKind::AlreadyExists {
                return Err(conflict("target_exists", "restore target already exists"));
            }
            log_io_error("restore rename", error);
            return Err(ApiError::new(
                ErrorCode::Internal,
                "failed to publish restored library",
            ));
        }
        staging.disarm_after_rename();
        sync_dir(&target.parent);
        crate::process::fault::trigger("restore.after_rename_before_commit");

        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if let Some(key) = idempotency_key
            && let Some(replayed) =
                crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            if let Some(setting_key) = pending_key.as_deref() {
                crate::storage::store::delete_setting(&tx, setting_key)?;
            }
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            drop(conn);
            staging.finish();
            return Ok(replayed);
        }
        let detail = restore_audit_detail(
            &manifest.backup_id,
            &actual_snapshot_sha,
            blobs_verified,
            sessions_revoked,
            previous_schema_version,
            restore_schema_version,
        );
        let resource = format!("library:{}", library_meta.library_id);
        crate::storage::store::insert_audit(
            &tx,
            &auth.audit_record(
                &now_text,
                request_id,
                METHOD,
                Some(&resource),
                "ok",
                None,
                detail,
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        if let Some(key) = idempotency_key {
            crate::storage::store::record_idempotency(
                &tx,
                &principal,
                METHOD,
                key,
                &hash,
                &value,
                &now_text,
                now + IDEMPOTENCY_RETENTION_SECONDS as i64,
            )?;
        }
        if let Some(setting_key) = pending_key.as_deref() {
            crate::storage::store::delete_setting(&tx, setting_key)?;
        }
        crate::process::fault::trigger("tx.after_authority_writes_before_commit");
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        staging.finish();
        crate::process::fault::trigger("response.after_commit_before_send");
        Ok(value)
    }
}

fn join_blob_segments(sha256: &str) -> PathBuf {
    Path::new(&sha256[..2]).join(&sha256[2..4]).join(sha256)
}

fn restore_audit_detail(
    backup_id: &str,
    snapshot_sha256: &str,
    blobs_verified: u64,
    sessions_revoked: u64,
    previous_schema_version: u32,
    library_schema_version: u32,
) -> Value {
    json!({
        "backup_id": backup_id,
        "snapshot_sha256": snapshot_sha256,
        "blobs_verified": blobs_verified,
        "sessions_revoked": sessions_revoked,
        "derived_cleared": true,
        "rebuild_required": true,
        "previous_schema_version": previous_schema_version,
        "library_schema_version": library_schema_version,
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_restore_postprocessing(
    conn: &mut Connection,
    auth: &AuthContext,
    request_id: &str,
    now_text: &str,
    library_id: &str,
    manifest: &BackupManifest,
    snapshot_sha256: &str,
    blobs_verified: u64,
    previous_schema_version: u32,
    restore_schema_version: u32,
) -> Result<u64, ApiError> {
    let tx = crate::storage::db::map_db("restore transaction begin", conn.transaction())?;
    let sessions_revoked = crate::storage::db::map_db(
        "restore sessions revoke",
        tx.execute(
            "UPDATE sessions SET revoked_at = ?1 WHERE revoked_at IS NULL",
            params![now_text],
        ),
    )? as u64;
    crate::storage::db::map_db(
        "restore approvals revoke",
        tx.execute(
            "UPDATE approvals
             SET status = 'revoked', revoked_at = ?1, revoked_reason = 'library_restored'
             WHERE status IN ('pending', 'approved')",
            params![now_text],
        ),
    )?;
    for table in [
        "idempotency",
        "search_documents",
        "derived_outputs",
        "analysis_units",
        "analysis_results",
        "analysis_vectors",
        "candidate_items",
        "candidate_sets",
        "content_units",
        "content_profiles",
        "media_frames",
        "timed_tracks",
        "media_checkpoints",
        "media_index_state",
    ] {
        crate::storage::db::map_db(
            "restore clear table",
            tx.execute(&format!("DELETE FROM {table}"), []),
        )?;
    }
    crate::storage::db::map_db(
        "restore upload files clear",
        tx.execute("DELETE FROM upload_files", []),
    )?;
    crate::storage::db::map_db(
        "restore upload sessions clear",
        tx.execute("DELETE FROM upload_sessions", []),
    )?;
    crate::storage::db::map_db(
        "restore draft previews clear",
        tx.execute("DELETE FROM draft_previews", []),
    )?;
    crate::storage::db::map_db(
        "restore drafts clear",
        tx.execute("DELETE FROM import_drafts", []),
    )?;
    crate::storage::db::map_db(
        "restore outbox clear",
        tx.execute("DELETE FROM outbox WHERE acknowledged_at IS NULL", []),
    )?;

    let active_jobs: Vec<String> = {
        let mut statement = crate::storage::db::map_db(
            "restore active jobs select",
            tx.prepare(
                "SELECT job_id FROM jobs WHERE status IN ('queued', 'running') ORDER BY job_id",
            ),
        )?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("restore active jobs query", rows)?
    };
    for job_id in &active_jobs {
        let error = ApiError::new(ErrorCode::JobFailed, "job interrupted by library restore")
            .with_detail("job_id", job_id.clone())
            .with_detail("reason", "library_restored");
        let error_json = serde_json::to_string(&error)
            .map_err(|error| crate::storage::db::internal_error("job error encode", error))?;
        crate::storage::db::map_db(
            "restore job fail",
            tx.execute(
                "UPDATE jobs
                 SET status = 'failed', error_json = ?1, finished_at = ?2, updated_at = ?2
                 WHERE job_id = ?3 AND status IN ('queued', 'running')",
                params![error_json, now_text, job_id],
            ),
        )?;
        crate::storage::db::map_db(
            "restore job items fail",
            tx.execute(
                "UPDATE job_items SET status = 'failed', updated_at = ?1
                 WHERE job_id = ?2 AND status = 'pending'",
                params![now_text, job_id],
            ),
        )?;
        crate::jobs::record_job_history(
            &tx,
            job_id,
            now_text,
            "failed",
            &serde_json::json!({ "reason": "library_restored" }),
        )?;
    }

    let active_deliveries: Vec<(String, String)> = {
        let mut statement = crate::storage::db::map_db(
            "restore deliveries select",
            tx.prepare(
                "SELECT delivery_id, job_id FROM export_deliveries
                 WHERE status IN ('queued', 'running') ORDER BY delivery_id",
            ),
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("restore deliveries query", rows)?
    };
    for (delivery_id, job_id) in &active_deliveries {
        let error = ApiError::new(ErrorCode::JobFailed, "job interrupted by library restore")
            .with_detail("job_id", job_id.clone())
            .with_detail("reason", "library_restored");
        let error_json = serde_json::to_string(&error)
            .map_err(|error| crate::storage::db::internal_error("delivery error encode", error))?;
        crate::storage::db::map_db(
            "restore delivery fail",
            tx.execute(
                "UPDATE export_deliveries
                 SET status = 'failed', failed_at = ?1, error_json = ?2
                 WHERE delivery_id = ?3",
                params![now_text, error_json, delivery_id],
            ),
        )?;
        crate::storage::db::map_db(
            "restore delivery items fail",
            tx.execute(
                "UPDATE export_delivery_items
                 SET status = 'failed', error_json = ?1
                 WHERE delivery_id = ?2",
                params![error_json, delivery_id],
            ),
        )?;
    }

    crate::storage::store::set_setting(&tx, "search_documents_reconcile", "true")?;
    let stream_epoch = crate::storage::store::get_setting(&tx, "event_stream_epoch")?
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    crate::storage::store::set_setting(
        &tx,
        "event_stream_epoch",
        &stream_epoch.saturating_add(1).to_string(),
    )?;
    crate::storage::store::bump_index_generation(&tx)?;

    let detail = restore_audit_detail(
        &manifest.backup_id,
        snapshot_sha256,
        blobs_verified,
        sessions_revoked,
        previous_schema_version,
        restore_schema_version,
    );
    let resource = format!("library:{library_id}");
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            now_text,
            request_id,
            "admin.backup.restore",
            Some(&resource),
            "ok",
            None,
            detail,
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::insert_event(
        &tx,
        "library.restored",
        now_text,
        &json!({
            "library_id": library_id,
            "backup_id": manifest.backup_id,
            "snapshot_sha256": snapshot_sha256,
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("restore transaction commit", tx.commit())?;
    Ok(sessions_revoked)
}

fn prepare_empty_restored_dirs(staging_root: &Path) -> Result<(), ApiError> {
    for name in ["derived", "tmp", "backups"] {
        let path = staging_root.join(name);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                let _ = fs::remove_file(&path);
            }
            Ok(_) => {
                let _ = fs::remove_dir_all(&path);
            }
            Err(_) => {}
        }
        ensure_private_dir(&path)?;
    }
    ensure_private_dir(&staging_root.join("blobs"))?;
    sync_dir(staging_root);
    Ok(())
}
