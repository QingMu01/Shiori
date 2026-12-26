//! Staging directories and crash-safe publication of backup / restore targets.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::io::Write;
use std::io::{self};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::{ApiError, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS};

use super::io::{
    conflict, ensure_private_dir, hash_file, log_io_error, set_private_file, sync_dir,
};
use super::{
    BackupManifest, LibraryMeta, PENDING_PUBLICATION_SETTING_PREFIX, STAGING_MARKER_SUFFIX,
    STAGING_SUFFIX, STALE_ORPHAN_MARKER_AGE_SECONDS,
};
use crate::process::auth::sha256_hex;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::now_epoch;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct StagingMarker {
    version: u32,
    operation: String,
    staging_id: String,
    created_at_epoch: i64,
    pid: u32,
}

/// A crossing-process publication marker stored beside the staging directory.
/// The creating Core holds an exclusive lock on this file for the lifetime of
/// the staging/publication, so another process's cleanup can tell a live
/// operation from a crashed one. The marker stays outside the staging tree so
/// the published backup/restored library layout is never polluted.
pub(super) struct StagingGuard {
    path: PathBuf,
    parent: PathBuf,
    marker_path: PathBuf,
    marker_file: Option<File>,
    remove_staging_on_drop: bool,
    remove_marker_on_drop: bool,
}

impl StagingGuard {
    pub(super) fn begin(
        parent: &Path,
        prefix: &str,
        operation: &str,
        token: &str,
    ) -> Result<Self, ApiError> {
        let marker_path = parent.join(format!("{prefix}{token}{STAGING_MARKER_SUFFIX}"));
        let staging_path = parent.join(format!("{prefix}{token}{STAGING_SUFFIX}"));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&marker_path).map_err(|error| {
            log_io_error("staging marker create", &error);
            if error.kind() == io::ErrorKind::AlreadyExists {
                conflict("staging_conflict", "staging marker already exists")
            } else {
                ApiError::new(ErrorCode::Internal, "failed to prepare staging directory")
            }
        })?;
        let mut guard = Self {
            path: staging_path.clone(),
            parent: parent.to_path_buf(),
            marker_path,
            marker_file: Some(file),
            remove_staging_on_drop: true,
            remove_marker_on_drop: true,
        };
        {
            let file = guard
                .marker_file
                .as_mut()
                .expect("marker file present during creation");
            let locked = crate::process::lock::try_lock_exclusive(file).map_err(|error| {
                log_io_error("staging marker lock", error);
                ApiError::new(ErrorCode::Internal, "failed to lock staging marker")
            })?;
            if !locked {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "staging marker is already locked",
                ));
            }
            let marker = StagingMarker {
                version: 1,
                operation: operation.to_string(),
                staging_id: token.to_string(),
                created_at_epoch: now_epoch(),
                pid: std::process::id(),
            };
            let bytes = serde_json::to_vec(&marker).map_err(|error| {
                crate::storage::db::internal_error("staging marker encode", error)
            })?;
            file.write_all(&bytes).map_err(|error| {
                log_io_error("staging marker write", error);
                ApiError::new(ErrorCode::Internal, "failed to write staging marker")
            })?;
            file.sync_all().map_err(|error| {
                log_io_error("staging marker sync", error);
                ApiError::new(ErrorCode::Internal, "failed to sync staging marker")
            })?;
        }
        set_private_file(&guard.marker_path)?;
        ensure_private_dir(&staging_path)?;
        Ok(guard)
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn marker_path(&self) -> &Path {
        &self.marker_path
    }

    pub(super) fn disarm_after_rename(&mut self) {
        self.remove_staging_on_drop = false;
        self.remove_marker_on_drop = false;
    }

    pub(super) fn finish(mut self) {
        self.marker_file.take();
        let _ = fs::remove_file(&self.marker_path);
        sync_dir(&self.parent);
        self.remove_staging_on_drop = false;
        self.remove_marker_on_drop = false;
    }
}

impl Drop for StagingGuard {
    fn drop(&mut self) {
        if self.remove_staging_on_drop
            && let Ok(meta) = fs::symlink_metadata(&self.path)
            && meta.is_dir()
            && !meta.file_type().is_symlink()
        {
            let _ = fs::remove_dir_all(&self.path);
            sync_dir(&self.parent);
        }
        if self.remove_marker_on_drop {
            self.marker_file.take();
            let _ = fs::remove_file(&self.marker_path);
            sync_dir(&self.parent);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PendingPublication {
    pub(super) version: u32,
    pub(super) method: String,
    pub(super) params_hash: String,
    pub(super) operation: String,
    pub(super) token: String,
    pub(super) destination: String,
    pub(super) marker_path: String,
    pub(super) catalog_sha256: Option<String>,
    pub(super) library_meta_sha256: Option<String>,
    pub(super) previous_schema_version: Option<u32>,
    pub(super) request_at: String,
    pub(super) request_epoch: i64,
    pub(super) result: Value,
}

fn parse_uuid_suffix(name: &str, prefix: &str, suffix: &str) -> Option<String> {
    let rest = name.strip_prefix(prefix)?;
    let id = rest.strip_suffix(suffix)?;
    let parsed = uuid::Uuid::parse_str(id).ok()?;
    (parsed.to_string() == id).then_some(id.to_string())
}

fn parse_staging_id(name: &str, prefix: &str) -> Option<String> {
    parse_uuid_suffix(name, prefix, STAGING_SUFFIX)
}

fn parse_marker_id(name: &str, prefix: &str) -> Option<String> {
    parse_uuid_suffix(name, prefix, STAGING_MARKER_SUFFIX)
}

/// Opens and exclusively locks a marker written by this implementation. Only
/// a valid marker matching the expected operation and staging ID is accepted;
/// holding the returned file keeps cleanup from racing the owner.
fn claim_staging_marker(path: &Path, operation: &str, staging_id: &str) -> Option<File> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    let mut file = options.open(path).ok()?;
    match crate::process::lock::try_lock_exclusive(&file).ok()? {
        true => {}
        false => return None,
    }
    let mut content = Vec::new();
    (&mut file).take(4096).read_to_end(&mut content).ok()?;
    let marker: StagingMarker = serde_json::from_slice(&content).ok()?;
    if marker.version != 1 || marker.operation != operation || marker.staging_id != staging_id {
        return None;
    }
    Some(file)
}

pub(super) fn cleanup_stale_staging(parent: &Path, prefix: &str, operation: &str) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    let mut staging_ids: BTreeSet<String> = BTreeSet::new();
    let mut marker_ids: BTreeSet<String> = BTreeSet::new();
    let mut stale_dirs: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if file_type.is_dir() {
            if let Some(id) = parse_staging_id(name, prefix) {
                staging_ids.insert(id.clone());
                stale_dirs.push((id, entry.path()));
            }
        } else if file_type.is_file()
            && let Some(id) = parse_marker_id(name, prefix)
        {
            marker_ids.insert(id);
        }
    }
    for (id, path) in stale_dirs {
        let marker_path = parent.join(format!("{prefix}{id}{STAGING_MARKER_SUFFIX}"));
        let Some(guard) = claim_staging_marker(&marker_path, operation, &id) else {
            continue;
        };
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.is_dir()
            && !meta.file_type().is_symlink()
        {
            let _ = fs::remove_dir_all(&path);
        }
        drop(guard);
        let _ = fs::remove_file(&marker_path);
        sync_dir(parent);
    }
    // Orphan markers left by a crash after publication are only removed once
    // old enough that a recovery retry can no longer need them.
    for id in marker_ids {
        if staging_ids.contains(&id) {
            continue;
        }
        let marker_path = parent.join(format!("{prefix}{id}{STAGING_MARKER_SUFFIX}"));
        let old_enough = fs::symlink_metadata(&marker_path)
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .is_some_and(|age| {
                (now_epoch().max(0) as u64).saturating_sub(age.as_secs())
                    >= STALE_ORPHAN_MARKER_AGE_SECONDS
            });
        if !old_enough {
            continue;
        }
        let Some(guard) = claim_staging_marker(&marker_path, operation, &id) else {
            continue;
        };
        let staging_path = parent.join(format!("{prefix}{id}{STAGING_SUFFIX}"));
        let staging_absent = fs::symlink_metadata(&staging_path).is_err();
        drop(guard);
        if staging_absent {
            let _ = fs::remove_file(&marker_path);
            sync_dir(parent);
        }
    }
}

pub(super) fn pending_setting_key(principal: &str, method: &str, key: &str) -> String {
    format!(
        "{PENDING_PUBLICATION_SETTING_PREFIX}{}",
        sha256_hex(format!("{principal}\n{method}\n{key}"))
    )
}

fn load_pending_publication(
    state: &CoreState,
    setting_key: &str,
) -> Result<Option<PendingPublication>, ApiError> {
    let raw = {
        let conn = state.db.lock();
        crate::storage::store::get_setting(&conn, setting_key)?
    };
    let Some(raw) = raw else {
        return Ok(None);
    };
    let pending: PendingPublication = serde_json::from_str(&raw)
        .map_err(|error| crate::storage::db::internal_error("pending publication decode", error))?;
    if pending.version != 1 {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "unsupported pending publication record",
        ));
    }
    Ok(Some(pending))
}

pub(super) fn save_pending_publication(
    state: &CoreState,
    setting_key: &str,
    pending: &PendingPublication,
) -> Result<(), ApiError> {
    let raw = serde_json::to_string(pending)
        .map_err(|error| crate::storage::db::internal_error("pending publication encode", error))?;
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    crate::storage::store::set_setting(&tx, setting_key, &raw)?;
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

pub(super) fn clear_pending_publication(state: &CoreState, setting_key: &str) {
    let outcome = (|| -> Result<(), ApiError> {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        crate::storage::store::delete_setting(&tx, setting_key)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        Ok(())
    })();
    if let Err(error) = outcome {
        crate::process::log::error(
            "pending_publication_clear_failed",
            &[
                ("code", Value::String(error.code.as_str().to_string())),
                ("detail", Value::String(error.to_string())),
            ],
        );
    }
}

fn verify_regular_hash(path: &Path, expected: &str) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    hash_file(path)
        .map(|(sha, _)| sha == expected)
        .unwrap_or(false)
}

fn verify_pending_publication(pending: &PendingPublication) -> bool {
    let destination = Path::new(&pending.destination);
    let marker = Path::new(&pending.marker_path);
    if marker.parent() != destination.parent() {
        return false;
    }
    let Ok(destination_meta) = fs::symlink_metadata(destination) else {
        return false;
    };
    if destination_meta.file_type().is_symlink() || !destination_meta.is_dir() {
        return false;
    }
    let Some(_marker_guard) = claim_staging_marker(marker, &pending.operation, &pending.token)
    else {
        return false;
    };
    let result = &pending.result;
    match pending.operation.as_str() {
        "backup" => {
            let manifest_path = destination.join("backup.json");
            let Ok(meta) = fs::symlink_metadata(&manifest_path) else {
                return false;
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                return false;
            }
            let Ok(bytes) = fs::read(&manifest_path) else {
                return false;
            };
            let Some(expected_snapshot) = result.get("snapshot_sha256").and_then(Value::as_str)
            else {
                return false;
            };
            if sha256_hex(&bytes) != expected_snapshot {
                return false;
            }
            let Ok(manifest) = serde_json::from_slice::<BackupManifest>(&bytes) else {
                return false;
            };
            if manifest.schema != shiori_api::BACKUP_MANIFEST_SCHEMA {
                return false;
            }
            if Some(manifest.backup_id.as_str()) != result.get("backup_id").and_then(Value::as_str)
            {
                return false;
            }
            if Some(manifest.catalog_sha256.as_str())
                != result.get("catalog_sha256").and_then(Value::as_str)
            {
                return false;
            }
            if Some(manifest.library_meta_sha256.as_str())
                != result.get("library_meta_sha256").and_then(Value::as_str)
            {
                return false;
            }
            if Some(manifest.library_schema_version as u64)
                != result.get("library_schema_version").and_then(Value::as_u64)
            {
                return false;
            }
            verify_regular_hash(&destination.join("catalog.db"), &manifest.catalog_sha256)
                && verify_regular_hash(
                    &destination.join("library.json"),
                    &manifest.library_meta_sha256,
                )
        }
        "restore" => {
            let Some(expected_catalog) = pending.catalog_sha256.as_deref() else {
                return false;
            };
            let Some(expected_meta) = pending.library_meta_sha256.as_deref() else {
                return false;
            };
            if !verify_regular_hash(&destination.join("catalog.db"), expected_catalog)
                || !verify_regular_hash(&destination.join("library.json"), expected_meta)
            {
                return false;
            }
            let Ok(meta_bytes) = fs::read(destination.join("library.json")) else {
                return false;
            };
            let Ok(meta) = serde_json::from_slice::<LibraryMeta>(&meta_bytes) else {
                return false;
            };
            if Some(meta.library_id.as_str()) != result.get("library_id").and_then(Value::as_str) {
                return false;
            }
            Some(meta.schema_version as u64)
                == result.get("library_schema_version").and_then(Value::as_u64)
        }
        _ => false,
    }
}

fn finalize_pending_publication(
    state: &CoreState,
    auth: &AuthContext,
    pending: &PendingPublication,
    setting_key: &str,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    let principal = auth.idempotency_principal();
    let now_text = pending.request_at.clone();
    let now = now_epoch().max(pending.request_epoch);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = crate::storage::store::check_idempotency(
            &tx,
            &principal,
            &pending.method,
            key,
            &pending.params_hash,
            now,
        )?
    {
        crate::storage::store::delete_setting(&tx, setting_key)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let result = &pending.result;
    let (resource, detail) = match pending.operation.as_str() {
        "backup" => (
            format!(
                "backup:{}",
                result
                    .get("backup_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            ),
            json!({
                "path": result.get("path").cloned().unwrap_or(Value::Null),
                "snapshot_sha256": result.get("snapshot_sha256").cloned().unwrap_or(Value::Null),
                "blob_count": result.get("blob_count").cloned().unwrap_or(Value::Null),
                "blob_bytes": result.get("blob_bytes").cloned().unwrap_or(Value::Null),
                "library_schema_version": result
                    .get("library_schema_version")
                    .cloned()
                    .unwrap_or(Value::Null),
            }),
        ),
        "restore" => (
            format!(
                "library:{}",
                result
                    .get("library_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            ),
            json!({
                "backup_id": result.get("backup_id").cloned().unwrap_or(Value::Null),
                "snapshot_sha256": result.get("snapshot_sha256").cloned().unwrap_or(Value::Null),
                "blobs_verified": result.get("blobs_verified").cloned().unwrap_or(Value::Null),
                "sessions_revoked": result.get("sessions_revoked").cloned().unwrap_or(Value::Null),
                "derived_cleared": true,
                "rebuild_required": true,
                "previous_schema_version": pending
                    .previous_schema_version
                    .map(Value::from)
                    .unwrap_or(Value::Null),
                "library_schema_version": result
                    .get("library_schema_version")
                    .cloned()
                    .unwrap_or(Value::Null),
            }),
        ),
        _ => {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "unsupported pending publication operation",
            ));
        }
    };
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            &pending.method,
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
            &pending.method,
            key,
            &pending.params_hash,
            result,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    crate::storage::store::delete_setting(&tx, setting_key)?;
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(result.clone())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn recover_pending_publication(
    state: &CoreState,
    auth: &AuthContext,
    method: &str,
    operation: &str,
    setting_key: &str,
    params_hash: &str,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Option<Value>, ApiError> {
    let Some(pending) = load_pending_publication(state, setting_key)? else {
        return Ok(None);
    };
    if pending.method != method
        || pending.operation != operation
        || pending.params_hash != params_hash
    {
        return Err(conflict(
            "idempotency_key_reused_with_different_params",
            "idempotency key was reused with different parameters",
        ));
    }
    let destination = PathBuf::from(&pending.destination);
    match fs::symlink_metadata(&destination) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            clear_pending_publication(state, setting_key);
            Ok(None)
        }
        Err(error) => {
            log_io_error("pending publication destination inspect", error);
            Err(ApiError::new(
                ErrorCode::Internal,
                "failed to inspect pending publication destination",
            ))
        }
        Ok(_) => {
            if !verify_pending_publication(&pending) {
                clear_pending_publication(state, setting_key);
                let reason = if operation == "backup" {
                    "backup_destination_exists"
                } else {
                    "target_exists"
                };
                let message = if operation == "backup" {
                    "backup destination already exists"
                } else {
                    "restore target already exists"
                };
                return Err(conflict(reason, message));
            }
            let value = finalize_pending_publication(
                state,
                auth,
                &pending,
                setting_key,
                idempotency_key,
                request_id,
            )?;
            let marker_path = Path::new(&pending.marker_path);
            let _ = fs::remove_file(marker_path);
            if let Some(parent) = marker_path.parent() {
                sync_dir(parent);
            }
            Ok(Some(value))
        }
    }
}
