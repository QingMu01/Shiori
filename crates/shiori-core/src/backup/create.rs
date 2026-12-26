//! `admin.backup.create`: consistent SQLite snapshot and verified blob copy.

use std::collections::BTreeMap;
use std::fs::{self};
use std::io::{self};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, BackupCreateParams, BackupInfo, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS,
};

use super::io::{
    CopyFailure, conflict, copy_file_verified, ensure_private_dir, hash_file, invalid,
    log_io_error, ops_lock, set_private_file, sync_dir, sync_file, write_bytes_synced,
};
use super::staging::{
    PendingPublication, StagingGuard, cleanup_stale_staging, clear_pending_publication,
    pending_setting_key, recover_pending_publication, save_pending_publication,
};
use super::targets::validate_backup_destination;
use super::{BACKUP_PREFIX, BackupManifest, BackupManifestBlob, BackupManifestCounts, EXCLUDES};
use crate::process::auth::sha256_hex;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

pub(super) fn parse_params<P>(
    values: &Value,
    allowed: &[&str],
    context: &str,
) -> Result<P, ApiError>
where
    P: serde::de::DeserializeOwned,
{
    crate::process::params::check_known_keys(values, allowed, context)?;
    crate::process::params::deserialize(values)
}

// ---------------------------------------------------------------------------
// admin.backup.create
// ---------------------------------------------------------------------------
pub(crate) fn create(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match create_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn source_blob_failure(reason: &str, sha256: &str) -> ApiError {
    crate::process::log::error(
        "backup_source_blob_invalid",
        &[
            ("reason", Value::String(reason.to_string())),
            ("sha256", Value::String(sha256.to_string())),
        ],
    );
    ApiError::new(ErrorCode::Internal, "backup source content is incomplete")
        .with_detail("reason", reason)
}

fn create_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.backup.create";
    let parsed: BackupCreateParams =
        parse_params(values, &["destination"], "backup create params")?;
    if parsed.destination.is_empty() {
        return Err(invalid(
            "destination",
            "path_not_allowed",
            "destination must not be empty",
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
            "backup",
            setting_key,
            &hash,
            idempotency_key,
            request_id,
        )?
    {
        return Ok(value);
    }

    let destination = validate_backup_destination(
        &parsed.destination,
        state.library.root(),
        &state.runtime_dir,
    )?;
    let backup_id = uuid::Uuid::new_v4().to_string();
    cleanup_stale_staging(&destination.parent, BACKUP_PREFIX, "backup");
    let mut staging =
        StagingGuard::begin(&destination.parent, BACKUP_PREFIX, "backup", &backup_id)?;
    let staging_path = staging.path().to_path_buf();
    let marker_path = staging.marker_path().to_path_buf();
    let catalog_dest = staging_path.join("catalog.db");
    let catalog_dest_str = catalog_dest.to_str().ok_or_else(|| {
        ApiError::new(
            ErrorCode::Internal,
            "library path is not valid UTF-8 for backup snapshot",
        )
    })?;

    let snapshot_outcome = crate::storage::blob::with_gc_lock(|registry| -> Result<_, ApiError> {
        {
            let conn = state.db.lock();
            crate::storage::db::map_db(
                "backup snapshot",
                conn.execute("VACUUM INTO ?1", params![catalog_dest_str]),
            )?;
        }
        set_private_file(&catalog_dest)?;
        sync_file(&catalog_dest)?;
        let snapshot = Connection::open_with_flags(
            &catalog_dest,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|error| crate::storage::db::internal_error("backup snapshot open", error))?;
        let counts = snapshot_counts(&snapshot)?;
        let blob_refs = snapshot_blob_refs(&snapshot)?;
        drop(snapshot);
        let hashes: Vec<String> = blob_refs.iter().map(|(sha, _)| sha.clone()).collect();
        let protection = crate::storage::blob::protect_in_registry(registry, &hashes);
        Ok((blob_refs, counts, protection))
    })?;
    let (blob_refs, counts, _protection) = snapshot_outcome;

    let library_meta_path = state.library.root().join("library.json");
    let library_meta_bytes = fs::read(&library_meta_path).map_err(|error| {
        log_io_error("backup library meta read", error);
        ApiError::new(ErrorCode::Internal, "failed to read library metadata")
    })?;
    let library_meta_sha256 = sha256_hex(&library_meta_bytes);
    write_bytes_synced(&staging_path.join("library.json"), &library_meta_bytes)?;

    let delay = crate::process::fault::backup_copy_delay();
    if !delay.is_zero() {
        std::thread::sleep(delay);
    }

    let blob_root = staging_path.join("blobs");
    ensure_private_dir(&blob_root)?;
    let mut blob_bytes = 0u64;
    let mut manifest_blobs = Vec::with_capacity(blob_refs.len());
    for (sha256, expected_size) in &blob_refs {
        let source = blob_file_path(state.library.root(), sha256);
        let destination_path = blob_file_path(&staging_path, sha256);
        match copy_file_verified(
            &source,
            &destination_path,
            Some(*expected_size),
            Some(sha256),
        ) {
            Ok(_) => {}
            Err(CopyFailure::Missing) => {
                return Err(source_blob_failure("backup_source_blob_missing", sha256));
            }
            Err(CopyFailure::NotRegular) => {
                return Err(source_blob_failure("backup_source_blob_invalid", sha256));
            }
            Err(CopyFailure::SizeMismatch { .. }) => {
                return Err(source_blob_failure(
                    "backup_source_blob_size_mismatch",
                    sha256,
                ));
            }
            Err(CopyFailure::HashMismatch { .. }) => {
                return Err(source_blob_failure(
                    "backup_source_blob_hash_mismatch",
                    sha256,
                ));
            }
            Err(CopyFailure::Io(error)) => {
                log_io_error("backup blob copy", error);
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "failed to copy backup content",
                ));
            }
        }
        blob_bytes = blob_bytes.saturating_add(*expected_size);
        manifest_blobs.push(BackupManifestBlob {
            sha256: sha256.to_string(),
            size_bytes: *expected_size,
        });
    }
    // Ensure every blob directory entry is flushed before the manifest.
    for blob in &manifest_blobs {
        let path = blob_file_path(&staging_path, &blob.sha256);
        if let Some(parent) = path.parent() {
            sync_dir(parent);
        }
    }
    sync_dir(&blob_root);

    let catalog_sha256 = {
        let (sha, _) = hash_file(&catalog_dest).map_err(|error| {
            log_io_error("backup catalog hash", error);
            ApiError::new(ErrorCode::Internal, "failed to hash backup catalog")
        })?;
        sha
    };
    let manifest = BackupManifest {
        schema: shiori_api::BACKUP_MANIFEST_SCHEMA.to_string(),
        backup_id: backup_id.clone(),
        created_at: now_text.clone(),
        library_id: state.library_id().to_string(),
        library_schema_version: state.library.schema_version(),
        catalog_sha256: catalog_sha256.clone(),
        library_meta_sha256: library_meta_sha256.clone(),
        blobs: manifest_blobs,
        counts: BackupManifestCounts {
            assets: counts.assets,
            versions: counts.versions,
            file_refs: counts.file_refs,
            blobs: blob_refs.len() as u64,
            blob_bytes,
        },
        excludes: EXCLUDES.iter().map(|value| value.to_string()).collect(),
    };
    let manifest_bytes = manifest.canonical_bytes()?;
    write_bytes_synced(&staging_path.join("backup.json"), &manifest_bytes)?;
    sync_dir(&staging_path);
    let snapshot_sha256 = sha256_hex(&manifest_bytes);

    let paths = destination.target.to_string_lossy().into_owned();
    let result = BackupInfo {
        backup_id: backup_id.clone(),
        path: paths.clone(),
        created_at: now_text.clone(),
        library_id: state.library_id().to_string(),
        library_schema_version: state.library.schema_version(),
        snapshot_sha256: snapshot_sha256.clone(),
        catalog_sha256: catalog_sha256.clone(),
        library_meta_sha256: library_meta_sha256.clone(),
        blob_count: blob_refs.len() as u64,
        blob_bytes,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("backup result encode", error))?;
    crate::process::fault::trigger("backup.after_staging_before_rename");
    if let Some(setting_key) = pending_key.as_deref() {
        let pending = PendingPublication {
            version: 1,
            method: METHOD.to_string(),
            params_hash: hash.clone(),
            operation: "backup".to_string(),
            token: backup_id.clone(),
            destination: paths.clone(),
            marker_path: marker_path.to_string_lossy().into_owned(),
            catalog_sha256: Some(catalog_sha256.clone()),
            library_meta_sha256: Some(library_meta_sha256.clone()),
            previous_schema_version: None,
            request_at: now_text.clone(),
            request_epoch: now,
            result: value.clone(),
        };
        save_pending_publication(state, setting_key, &pending)?;
    }
    crate::process::fault::trigger("backup.after_pending_before_rename");
    if let Err(error) =
        crate::storage::fsutil::rename_dir_noreplace(&staging_path, &destination.target)
    {
        if let Some(setting_key) = pending_key.as_deref() {
            clear_pending_publication(state, setting_key);
        }
        if error.kind() == io::ErrorKind::AlreadyExists {
            return Err(conflict(
                "backup_destination_exists",
                "backup destination already exists",
            ));
        }
        log_io_error("backup rename", error);
        return Err(ApiError::new(
            ErrorCode::Internal,
            "failed to publish backup directory",
        ));
    }
    staging.disarm_after_rename();
    sync_dir(&destination.parent);
    drop(_protection);
    crate::process::fault::trigger("backup.after_rename_before_commit");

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
    let resource = format!("backup:{backup_id}");
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            json!({
                "path": paths,
                "snapshot_sha256": snapshot_sha256,
                "blob_count": result.blob_count,
                "blob_bytes": result.blob_bytes,
                "library_schema_version": result.library_schema_version,
            }),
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

fn blob_file_path(library_root: &Path, sha256: &str) -> PathBuf {
    crate::storage::blob::blob_path(library_root, sha256)
}

struct SnapshotCounts {
    assets: u64,
    versions: u64,
    file_refs: u64,
}

fn snapshot_counts(conn: &Connection) -> Result<SnapshotCounts, ApiError> {
    let count = |sql: &str| -> Result<u64, ApiError> {
        let value: i64 = crate::storage::db::map_db(
            "backup snapshot count",
            conn.query_row(sql, [], |row| row.get(0)),
        )?;
        Ok(value.max(0) as u64)
    };
    Ok(SnapshotCounts {
        assets: count("SELECT COUNT(*) FROM assets")?,
        versions: count("SELECT COUNT(*) FROM asset_versions")?,
        file_refs: count("SELECT COUNT(*) FROM version_file_refs")?,
    })
}

fn snapshot_blob_refs(conn: &Connection) -> Result<Vec<(String, u64)>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "backup snapshot blob refs prepare",
        conn.prepare(
            "SELECT DISTINCT f.blob_sha256, f.size_bytes
             FROM version_file_refs f
             JOIN asset_versions v ON v.version_id = f.version_id
             JOIN assets a ON a.asset_id = v.asset_id
             WHERE a.lifecycle IN ('active', 'trashed')
             ORDER BY f.blob_sha256 ASC",
        ),
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("backup snapshot blob refs query", rows)?;
    let mut sizes: BTreeMap<String, u64> = BTreeMap::new();
    for (sha, size_bytes) in rows {
        let size = size_bytes.max(0) as u64;
        match sizes.get(&sha) {
            Some(existing) if *existing != size => {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "backup source metadata is inconsistent",
                ));
            }
            _ => {
                sizes.insert(sha, size);
            }
        }
    }
    Ok(sizes.into_iter().collect())
}
