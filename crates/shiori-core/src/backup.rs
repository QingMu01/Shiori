//! Consistent backup, read-only verification and restore to a new library
//! path (`admin.backup.*`, contract §8.42).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, BackupCreateParams, BackupInfo, BackupIssue, BackupRestoreParams, BackupVerifyParams,
    BackupVerifyResult, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS, RestoreResult,
};

use crate::auth::sha256_hex;
use crate::blob;
use crate::canonical_json::canonical_json_bytes;
use crate::db::{self, CURRENT_SCHEMA_VERSION};
use crate::dispatch::AuthContext;
use crate::fault;
use crate::fsutil;
use crate::params;
use crate::state::CoreState;
use crate::store;
use crate::time::{now_epoch, now_rfc3339};

const BACKUP_PREFIX: &str = ".shiori-backup-";
const RESTORE_PREFIX: &str = ".shiori-restore-";
const STAGING_SUFFIX: &str = ".tmp";
const STAGING_MARKER_SUFFIX: &str = ".stage";
const PENDING_PUBLICATION_SETTING_PREFIX: &str = "backup_pending_publication:";
const STALE_ORPHAN_MARKER_AGE_SECONDS: u64 = 86_400;
const EXCLUDES: &[&str] = &["backups", "core.lock", "derived", "tmp"];
const SCHEMA_V17_TABLES: [&str; 3] = ["asset_rights", "asset_rights_history", "access_rules"];
const SCHEMA_V18_TABLES: [&str; 3] = ["asset_classes", "content_profiles", "content_units"];
const SCHEMA_V18_COLUMNS: &[(&str, &str)] = &[
    ("assets", "asset_class"),
    ("version_file_refs", "relative_path"),
    ("asset_classes", "class_id"),
    ("asset_classes", "label"),
    ("asset_classes", "support_status"),
    ("asset_classes", "frame_based"),
    ("asset_classes", "description"),
    ("asset_classes", "introduced_schema"),
    ("content_profiles", "version_id"),
    ("content_profiles", "asset_id"),
    ("content_profiles", "format_id"),
    ("content_profiles", "format_version"),
    ("content_profiles", "subtype"),
    ("content_profiles", "parser_id"),
    ("content_profiles", "parser_version"),
    ("content_profiles", "parse_state"),
    ("content_profiles", "preview_state"),
    ("content_profiles", "statistics_json"),
    ("content_profiles", "warnings_json"),
    ("content_profiles", "dependencies_json"),
    ("content_profiles", "tools_json"),
    ("content_profiles", "limitations_json"),
    ("content_profiles", "created_at"),
    ("content_profiles", "updated_at"),
    ("content_units", "unit_id"),
    ("content_units", "version_id"),
    ("content_units", "asset_id"),
    ("content_units", "file_role"),
    ("content_units", "ordinal"),
    ("content_units", "relative_path"),
    ("content_units", "unit_kind"),
    ("content_units", "locator_json"),
    ("content_units", "text"),
    ("content_units", "text_sha256"),
    ("content_units", "order_index"),
    ("content_units", "metadata_json"),
    ("content_units", "created_at"),
    ("search_documents", "content_json"),
];
const SCHEMA_V19_TABLES: [&str; 3] = ["timed_tracks", "media_frames", "media_checkpoints"];
const SCHEMA_V20_TABLES: [&str; 1] = ["media_index_state"];
const SCHEMA_V22_TABLES: [&str; 1] = ["transfer_receipts"];
const SCHEMA_V23_TABLES: [&str; 1] = ["conflict_decisions"];
const SCHEMA_V23_COLUMNS: &[(&str, &str)] = &[
    ("conflict_decisions", "decision_id"),
    ("conflict_decisions", "asset_id"),
    ("conflict_decisions", "kind"),
    ("conflict_decisions", "base_ref"),
    ("conflict_decisions", "expected_ref"),
    ("conflict_decisions", "result_ref"),
    ("conflict_decisions", "choices_json"),
    ("conflict_decisions", "actor_json"),
    ("conflict_decisions", "created_at"),
    ("conflict_decisions", "detail_json"),
];
const SCHEMA_V22_COLUMNS: &[(&str, &str)] = &[
    ("transfer_receipts", "transfer_id"),
    ("transfer_receipts", "direction"),
    ("transfer_receipts", "peer_library_id"),
    ("transfer_receipts", "asset_id"),
    ("transfer_receipts", "source_version_id"),
    ("transfer_receipts", "metadata_revision"),
    ("transfer_receipts", "package_digest"),
    ("transfer_receipts", "state"),
    ("transfer_receipts", "detail_json"),
    ("transfer_receipts", "created_at"),
    ("transfer_receipts", "updated_at"),
];
const SCHEMA_V20_COLUMNS: &[(&str, &str)] = &[
    ("media_index_state", "version_id"),
    ("media_index_state", "asset_id"),
    ("media_index_state", "source_digest"),
    ("media_index_state", "status"),
    ("media_index_state", "statistics_json"),
    ("media_index_state", "warnings_json"),
    ("media_index_state", "tools_json"),
    ("media_index_state", "job_id"),
    ("media_index_state", "updated_at"),
];
const SCHEMA_V19_COLUMNS: &[(&str, &str)] = &[
    ("timed_tracks", "version_id"),
    ("timed_tracks", "track_id"),
    ("timed_tracks", "stream_index"),
    ("timed_tracks", "kind"),
    ("timed_tracks", "codec"),
    ("timed_tracks", "codec_tag"),
    ("timed_tracks", "time_base_num"),
    ("timed_tracks", "time_base_den"),
    ("timed_tracks", "start_pts"),
    ("timed_tracks", "duration_pts"),
    ("timed_tracks", "duration_ms"),
    ("timed_tracks", "frame_rate_num"),
    ("timed_tracks", "frame_rate_den"),
    ("timed_tracks", "width"),
    ("timed_tracks", "height"),
    ("timed_tracks", "sar_num"),
    ("timed_tracks", "sar_den"),
    ("timed_tracks", "rotation"),
    ("timed_tracks", "display_width"),
    ("timed_tracks", "display_height"),
    ("timed_tracks", "language"),
    ("timed_tracks", "metadata_json"),
    ("timed_tracks", "created_at"),
    ("media_frames", "version_id"),
    ("media_frames", "track_id"),
    ("media_frames", "frame_key"),
    ("media_frames", "decode_index"),
    ("media_frames", "source_pts_ticks"),
    ("media_frames", "duration_ticks"),
    ("media_frames", "keyframe"),
    ("media_frames", "sample_roles_json"),
    ("media_frames", "width"),
    ("media_frames", "height"),
    ("media_frames", "display_width"),
    ("media_frames", "display_height"),
    ("media_frames", "rotation"),
    ("media_frames", "sar_num"),
    ("media_frames", "sar_den"),
    ("media_frames", "pixel_sha256"),
    ("media_frames", "png_cache_key"),
    ("media_frames", "created_at"),
    ("media_checkpoints", "checkpoint_key"),
    ("media_checkpoints", "version_id"),
    ("media_checkpoints", "track_id"),
    ("media_checkpoints", "stage"),
    ("media_checkpoints", "range_start_ms"),
    ("media_checkpoints", "range_end_ms"),
    ("media_checkpoints", "status"),
    ("media_checkpoints", "cursor_json"),
    ("media_checkpoints", "output_digest"),
    ("media_checkpoints", "updated_at"),
    ("content_units", "track_id"),
    ("content_units", "start_ms"),
    ("content_units", "end_ms"),
];
const SCHEMA_V18_ASSET_CLASSES: [&str; 7] = [
    "static_image",
    "frame_sequence",
    "document",
    "timed_media",
    "model",
    "bundle",
    "opaque",
];
const SCHEMA_V17_COLUMNS: &[(&str, &str)] = &[
    ("asset_rights", "source_credential_known"),
    ("asset_rights", "source_credential"),
    ("asset_rights", "license_scope_known"),
    ("asset_rights", "license_scope"),
    ("asset_rights", "valid_from_known"),
    ("asset_rights", "valid_from"),
    ("asset_rights", "valid_from_epoch"),
    ("asset_rights", "valid_until_known"),
    ("asset_rights", "valid_until"),
    ("asset_rights", "valid_until_epoch"),
    ("asset_rights", "responsible_party_known"),
    ("asset_rights", "responsible_party"),
    ("asset_rights", "review_status_known"),
    ("asset_rights", "review_status"),
    ("asset_rights", "note_known"),
    ("asset_rights", "note"),
    ("asset_rights", "revision"),
    ("asset_rights", "updated_at"),
    ("asset_rights", "updated_by_json"),
    ("asset_rights_history", "asset_id"),
    ("asset_rights_history", "revision"),
    ("asset_rights_history", "at"),
    ("asset_rights_history", "source_json"),
    ("asset_rights_history", "changes_json"),
    ("asset_rights_history", "batch_id"),
    ("access_rules", "rule_id"),
    ("access_rules", "principal_kind"),
    ("access_rules", "principal_id"),
    ("access_rules", "effect"),
    ("access_rules", "resource_scope"),
    ("access_rules", "resource_json"),
    ("access_rules", "field_scope"),
    ("access_rules", "fields_json"),
    ("access_rules", "collection_scope"),
    ("access_rules", "collection_ids_json"),
    ("access_rules", "revision"),
    ("access_rules", "created_at"),
    ("access_rules", "updated_at"),
    ("access_rules", "updated_by_json"),
];

fn ops_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LibraryMeta {
    library_id: String,
    schema_version: u32,
    created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupManifestBlob {
    sha256: String,
    size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupManifestCounts {
    assets: u64,
    versions: u64,
    file_refs: u64,
    blobs: u64,
    blob_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupManifest {
    schema: String,
    backup_id: String,
    created_at: String,
    library_id: String,
    library_schema_version: u32,
    catalog_sha256: String,
    library_meta_sha256: String,
    blobs: Vec<BackupManifestBlob>,
    counts: BackupManifestCounts,
    excludes: Vec<String>,
}

impl BackupManifest {
    fn canonical_bytes(&self) -> Result<Vec<u8>, ApiError> {
        let value = serde_json::to_value(self)
            .map_err(|error| db::internal_error("backup manifest encode", error))?;
        canonical_json_bytes(&value)
    }
}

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
struct StagingGuard {
    path: PathBuf,
    parent: PathBuf,
    marker_path: PathBuf,
    marker_file: Option<File>,
    remove_staging_on_drop: bool,
    remove_marker_on_drop: bool,
}

impl StagingGuard {
    fn begin(parent: &Path, prefix: &str, operation: &str, token: &str) -> Result<Self, ApiError> {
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
            let locked = crate::lock::try_lock_exclusive(file).map_err(|error| {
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
            let bytes = serde_json::to_vec(&marker)
                .map_err(|error| db::internal_error("staging marker encode", error))?;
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

    fn path(&self) -> &Path {
        &self.path
    }

    fn marker_path(&self) -> &Path {
        &self.marker_path
    }

    fn disarm_after_rename(&mut self) {
        self.remove_staging_on_drop = false;
        self.remove_marker_on_drop = false;
    }

    fn finish(mut self) {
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
struct PendingPublication {
    version: u32,
    method: String,
    params_hash: String,
    operation: String,
    token: String,
    destination: String,
    marker_path: String,
    catalog_sha256: Option<String>,
    library_meta_sha256: Option<String>,
    previous_schema_version: Option<u32>,
    request_at: String,
    request_epoch: i64,
    result: Value,
}

fn invalid(field: &str, reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn conflict(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message).with_detail("reason", reason)
}

fn log_io_error(context: &'static str, error: impl std::fmt::Display) {
    crate::log::error(
        "backup_io_error",
        &[
            ("context", Value::String(context.to_string())),
            ("detail", Value::String(error.to_string())),
        ],
    );
}

fn ensure_private_dir(path: &Path) -> Result<(), ApiError> {
    fsutil::ensure_private_dir(path).map_err(|error| {
        log_io_error("ensure_private_dir", error);
        ApiError::new(ErrorCode::Internal, "failed to prepare directory")
    })
}

fn set_private_file(path: &Path) -> Result<(), ApiError> {
    fsutil::set_file_private(path).map_err(|error| {
        log_io_error("set_private_file", error);
        ApiError::new(ErrorCode::Internal, "failed to secure file")
    })
}

fn sync_file(path: &Path) -> Result<(), ApiError> {
    // Windows FlushFileBuffers requires a handle opened with write access.
    OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|file| file.sync_all())
        .map_err(|error| {
            log_io_error("sync_file", error);
            ApiError::new(ErrorCode::Internal, "failed to sync file")
        })
}

fn sync_dir(path: &Path) {
    #[cfg(unix)]
    {
        if let Ok(dir) = File::open(path) {
            let _ = dir.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn write_bytes_synced(path: &Path, bytes: &[u8]) -> Result<(), ApiError> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|error| {
        log_io_error("write_staging_file", error);
        ApiError::new(ErrorCode::Internal, "failed to write backup file")
    })?;
    file.write_all(bytes).map_err(|error| {
        log_io_error("write_staging_file", error);
        ApiError::new(ErrorCode::Internal, "failed to write backup file")
    })?;
    file.sync_all().map_err(|error| {
        log_io_error("sync_staging_file", error);
        ApiError::new(ErrorCode::Internal, "failed to sync backup file")
    })?;
    drop(file);
    set_private_file(path)?;
    Ok(())
}

fn hash_file(path: &Path) -> io::Result<(String, u64)> {
    use sha2::{Digest, Sha256};
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        size += read as u64;
        hasher.update(&buffer[..read]);
    }
    Ok((hex::encode(hasher.finalize()), size))
}

#[derive(Debug)]
enum CopyFailure {
    Missing,
    NotRegular,
    SizeMismatch { actual: u64, expected: u64 },
    HashMismatch { actual: String, expected: String },
    Io(io::Error),
}

fn copy_file_verified(
    source: &Path,
    destination: &Path,
    expected_size: Option<u64>,
    expected_sha: Option<&str>,
) -> Result<u64, CopyFailure> {
    use sha2::{Digest, Sha256};
    let metadata = match fs::symlink_metadata(source) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(CopyFailure::Missing);
        }
        Err(error) => return Err(CopyFailure::Io(error)),
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(CopyFailure::NotRegular);
    }
    if let Some(expected) = expected_size
        && metadata.len() != expected
    {
        return Err(CopyFailure::SizeMismatch {
            actual: metadata.len(),
            expected,
        });
    }
    if let Some(parent) = destination.parent() {
        ensure_private_dir(parent).map_err(|_| {
            CopyFailure::Io(io::Error::other("failed to create destination directory"))
        })?;
    }
    let mut input = File::open(source).map_err(CopyFailure::Io)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut output = options.open(destination).map_err(CopyFailure::Io)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let read = input.read(&mut buffer).map_err(CopyFailure::Io)?;
        if read == 0 {
            break;
        }
        size += read as u64;
        hasher.update(&buffer[..read]);
        output.write_all(&buffer[..read]).map_err(CopyFailure::Io)?;
    }
    if let Some(expected) = expected_size
        && size != expected
    {
        return Err(CopyFailure::SizeMismatch {
            actual: size,
            expected,
        });
    }
    if let Some(expected) = expected_sha {
        let actual = hex::encode(hasher.finalize());
        if actual != expected {
            return Err(CopyFailure::HashMismatch {
                actual,
                expected: expected.to_string(),
            });
        }
    }
    output.sync_all().map_err(CopyFailure::Io)?;
    drop(output);
    fsutil::set_file_private(destination).map_err(CopyFailure::Io)?;
    Ok(size)
}

fn probe_writable(parent: &Path, field: &str) -> Result<(), ApiError> {
    let probe_path = parent.join(format!(
        ".shiori-write-probe-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let result = (|| -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&probe_path)?;
        file.write_all(b"shiori-backup-probe")?;
        file.sync_all()?;
        drop(file);
        fs::remove_file(&probe_path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&probe_path);
        return Err(invalid(
            field,
            "not_writable",
            "destination parent directory is not writable",
        ));
    }
    Ok(())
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
    match crate::lock::try_lock_exclusive(&file).ok()? {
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

fn cleanup_stale_staging(parent: &Path, prefix: &str, operation: &str) {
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

fn pending_setting_key(principal: &str, method: &str, key: &str) -> String {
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
        store::get_setting(&conn, setting_key)?
    };
    let Some(raw) = raw else {
        return Ok(None);
    };
    let pending: PendingPublication = serde_json::from_str(&raw)
        .map_err(|error| db::internal_error("pending publication decode", error))?;
    if pending.version != 1 {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "unsupported pending publication record",
        ));
    }
    Ok(Some(pending))
}

fn save_pending_publication(
    state: &CoreState,
    setting_key: &str,
    pending: &PendingPublication,
) -> Result<(), ApiError> {
    let raw = serde_json::to_string(pending)
        .map_err(|error| db::internal_error("pending publication encode", error))?;
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    store::set_setting(&tx, setting_key, &raw)?;
    db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

fn clear_pending_publication(state: &CoreState, setting_key: &str) {
    let outcome = (|| -> Result<(), ApiError> {
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        store::delete_setting(&tx, setting_key)?;
        db::map_db("transaction commit", tx.commit())?;
        Ok(())
    })();
    if let Err(error) = outcome {
        crate::log::error(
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
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(
            &tx,
            &principal,
            &pending.method,
            key,
            &pending.params_hash,
            now,
        )?
    {
        store::delete_setting(&tx, setting_key)?;
        db::map_db("transaction commit", tx.commit())?;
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
    store::insert_audit(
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
    .map_err(|error| db::internal_error("audit insert", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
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
    store::delete_setting(&tx, setting_key)?;
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    fault::trigger("response.after_commit_before_send");
    Ok(result.clone())
}

#[allow(clippy::too_many_arguments)]
fn recover_pending_publication(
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

fn overlaps(path: &Path, other: &Path) -> Result<bool, ApiError> {
    fsutil::paths_overlap(path, other).map_err(|error| {
        log_io_error("paths_overlap", error);
        ApiError::new(ErrorCode::Internal, "failed to compare paths")
    })
}

struct ValidatedTarget {
    target: PathBuf,
    parent: PathBuf,
}

fn invalid_absolute_path_component(path: &Path) -> bool {
    path.components().any(|component| match component {
        Component::Normal(part) => part.to_str().is_none_or(|text| {
            fsutil::portable_segment_invalid(text) || fsutil::reserved_shiori_prefix(text)
        }),
        _ => false,
    })
}

fn validate_backup_destination(
    raw: &str,
    library_root: &Path,
    runtime_dir: &Path,
) -> Result<ValidatedTarget, ApiError> {
    if raw.contains('\0') || !Path::new(raw).is_absolute() {
        return Err(invalid(
            "destination",
            "path_not_allowed",
            "destination must be an absolute path",
        ));
    }
    let parsed = Path::new(raw);
    if invalid_absolute_path_component(parsed) {
        return Err(invalid(
            "destination",
            "path_not_allowed",
            "destination path is not portable",
        ));
    }
    let Some(file_name) = parsed.file_name() else {
        return Err(invalid(
            "destination",
            "path_not_allowed",
            "destination must not be a filesystem root",
        ));
    };
    let Some(raw_parent) = parsed.parent() else {
        return Err(invalid(
            "destination",
            "path_not_allowed",
            "destination must not be a filesystem root",
        ));
    };
    let parent_meta = match fs::metadata(raw_parent) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(invalid(
                "destination",
                "parent_not_found",
                "destination parent directory does not exist",
            ));
        }
        Err(error) => {
            log_io_error("backup destination parent", error);
            return Err(invalid(
                "destination",
                "not_writable",
                "destination parent directory is not accessible",
            ));
        }
    };
    if !parent_meta.is_dir() {
        return Err(invalid(
            "destination",
            "parent_not_found",
            "destination parent is not a directory",
        ));
    }
    let parent = fs::canonicalize(raw_parent).map_err(|error| {
        log_io_error("backup destination parent canonicalize", error);
        invalid(
            "destination",
            "not_writable",
            "destination parent directory is not accessible",
        )
    })?;
    if parent.parent().is_none() {
        // The parent of a filesystem root has no parent; a new child of the
        // root is still a normal destination, so only reject when the target
        // itself has no name (handled above).
    }
    let target = parent.join(file_name);
    if fs::symlink_metadata(&target).is_ok() {
        return Err(conflict(
            "backup_destination_exists",
            "backup destination already exists",
        ));
    }
    if overlaps(&target, library_root)? || overlaps(&target, runtime_dir)? {
        return Err(invalid(
            "destination",
            "path_not_allowed",
            "backup destination must not overlap the library or runtime directory",
        ));
    }
    probe_writable(&parent, "destination")?;
    Ok(ValidatedTarget { target, parent })
}

fn validate_restore_target(
    raw: &str,
    library_root: &Path,
    runtime_dir: &Path,
    backup_path: &Path,
) -> Result<ValidatedTarget, ApiError> {
    let invalid_path = || invalid("target_path", "invalid_path", "target path is invalid");
    if raw.contains('\0') {
        return Err(invalid_path());
    }
    let parsed = Path::new(raw);
    if !parsed.is_absolute() {
        return Err(invalid_path());
    }
    let Some(file_name) = parsed.file_name() else {
        return Err(invalid_path());
    };
    let components: Vec<Component<'_>> = parsed.components().collect();
    let mut current = PathBuf::new();
    let mut last_normal_seen = false;
    for (index, component) in components.iter().enumerate() {
        if matches!(component, Component::CurDir | Component::ParentDir) {
            return Err(invalid_path());
        }
        if let Component::Normal(part) = component {
            let Some(text) = part.to_str() else {
                return Err(invalid_path());
            };
            if fsutil::portable_segment_invalid(text) || fsutil::reserved_shiori_prefix(text) {
                return Err(invalid_path());
            }
        }
        current.push(component.as_os_str());
        if matches!(component, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        last_normal_seen = index + 1 == components.len();
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(invalid(
                        "target_path",
                        "symlink_not_allowed",
                        "target path must not contain symbolic links",
                    ));
                }
                if last_normal_seen {
                    return Err(conflict("target_exists", "restore target already exists"));
                }
                if !meta.is_dir() {
                    return Err(invalid(
                        "target_path",
                        "parent_not_found",
                        "target parent path component is not a directory",
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if !last_normal_seen {
                    return Err(invalid(
                        "target_path",
                        "parent_not_found",
                        "target parent directory does not exist",
                    ));
                }
            }
            Err(error) => {
                log_io_error("restore target inspect", error);
                return Err(invalid(
                    "target_path",
                    "not_writable",
                    "target path is not accessible",
                ));
            }
        }
    }
    if !last_normal_seen {
        return Err(invalid_path());
    }
    let raw_parent = parsed.parent().ok_or_else(invalid_path)?;
    let parent_meta = fs::metadata(raw_parent).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            invalid(
                "target_path",
                "parent_not_found",
                "target parent directory does not exist",
            )
        } else {
            log_io_error("restore target parent", error);
            invalid(
                "target_path",
                "not_writable",
                "target parent directory is not accessible",
            )
        }
    })?;
    if !parent_meta.is_dir() {
        return Err(invalid(
            "target_path",
            "parent_not_found",
            "target parent is not a directory",
        ));
    }
    let parent = fs::canonicalize(raw_parent).map_err(|error| {
        log_io_error("restore target parent canonicalize", error);
        invalid(
            "target_path",
            "not_writable",
            "target parent directory is not accessible",
        )
    })?;
    if parent.parent().is_none() && file_name.is_empty() {
        return Err(invalid_path());
    }
    let target = parent.join(file_name);
    match fs::symlink_metadata(&target) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(invalid(
                "target_path",
                "symlink_not_allowed",
                "target path must not be a symbolic link",
            ));
        }
        Ok(_) => return Err(conflict("target_exists", "restore target already exists")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            log_io_error("restore target inspect", error);
            return Err(invalid(
                "target_path",
                "not_writable",
                "target path is not accessible",
            ));
        }
    }
    if overlaps(&target, library_root)?
        || overlaps(&target, runtime_dir)?
        || overlaps(&target, backup_path)?
    {
        return Err(invalid(
            "target_path",
            "path_not_allowed",
            "restore target must not overlap the library, runtime or backup directory",
        ));
    }
    probe_writable(&parent, "target_path")?;
    Ok(ValidatedTarget { target, parent })
}

fn parse_params<P>(values: &Value, allowed: &[&str], context: &str) -> Result<P, ApiError>
where
    P: serde::de::DeserializeOwned,
{
    params::check_known_keys(values, allowed, context)?;
    params::deserialize(values)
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
    crate::log::error(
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
    let hash = store::params_hash(values);

    let pending_key = idempotency_key.map(|key| pending_setting_key(&principal, METHOD, key));
    if let Some(key) = idempotency_key {
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        if let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            db::map_db("transaction commit", tx.commit())?;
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

    let snapshot_outcome = blob::with_gc_lock(|registry| -> Result<_, ApiError> {
        {
            let conn = state.db.lock();
            db::map_db(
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
        .map_err(|error| db::internal_error("backup snapshot open", error))?;
        let counts = snapshot_counts(&snapshot)?;
        let blob_refs = snapshot_blob_refs(&snapshot)?;
        drop(snapshot);
        let hashes: Vec<String> = blob_refs.iter().map(|(sha, _)| sha.clone()).collect();
        let protection = blob::protect_in_registry(registry, &hashes);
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

    let delay = fault::backup_copy_delay();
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
        .map_err(|error| db::internal_error("backup result encode", error))?;
    fault::trigger("backup.after_staging_before_rename");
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
    fault::trigger("backup.after_pending_before_rename");
    if let Err(error) = fsutil::rename_dir_noreplace(&staging_path, &destination.target) {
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
    fault::trigger("backup.after_rename_before_commit");

    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        if let Some(setting_key) = pending_key.as_deref() {
            store::delete_setting(&tx, setting_key)?;
        }
        db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        staging.finish();
        return Ok(replayed);
    }
    let resource = format!("backup:{backup_id}");
    store::insert_audit(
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
    .map_err(|error| db::internal_error("audit insert", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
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
        store::delete_setting(&tx, setting_key)?;
    }
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    staging.finish();
    fault::trigger("response.after_commit_before_send");
    Ok(value)
}

fn blob_file_path(library_root: &Path, sha256: &str) -> PathBuf {
    crate::blob::blob_path(library_root, sha256)
}

struct SnapshotCounts {
    assets: u64,
    versions: u64,
    file_refs: u64,
}

fn snapshot_counts(conn: &Connection) -> Result<SnapshotCounts, ApiError> {
    let count = |sql: &str| -> Result<u64, ApiError> {
        let value: i64 = db::map_db(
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
    let mut statement = db::map_db(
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
    let rows = db::map_db("backup snapshot blob refs query", rows)?;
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

// ---------------------------------------------------------------------------
// admin.backup.verify
// ---------------------------------------------------------------------------

pub(crate) fn verify(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let _ = state;
    match verify_inner(values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn verify_inner(values: &Value) -> Result<Value, ApiError> {
    let parsed: BackupVerifyParams = parse_params(values, &["path"], "backup verify params")?;
    if parsed.path.is_empty() {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    let path = Path::new(&parsed.path);
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
        Err(error) => {
            log_io_error("backup verify path", error);
            return Err(invalid(
                "path",
                "not_readable",
                "backup path is not readable",
            ));
        }
    };
    if metadata.file_type().is_symlink() {
        // The backup directory itself may be reached through a symlink on
        // platforms where callers mount it; verify its target as a directory.
        match fs::metadata(path) {
            Ok(target_meta) if target_meta.is_dir() => {}
            _ => {
                return Err(invalid(
                    "path",
                    "not_directory",
                    "backup path must be a directory",
                ));
            }
        }
    } else if !metadata.is_dir() {
        return Err(invalid(
            "path",
            "not_directory",
            "backup path must be a directory",
        ));
    }
    if fs::read_dir(path).is_err() {
        return Err(invalid(
            "path",
            "not_readable",
            "backup path is not readable",
        ));
    }
    let inspection = inspect_backup(path)?;
    serde_json::to_value(&inspection.result)
        .map_err(|error| db::internal_error("backup verify result encode", error))
}

struct BackupInspection {
    result: BackupVerifyResult,
    manifest: Option<BackupManifest>,
    library_meta: Option<LibraryMeta>,
}

enum ReadFileError {
    Missing,
    Unreadable,
}

fn read_regular_file(path: &Path) -> Result<Vec<u8>, ReadFileError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(ReadFileError::Unreadable);
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(ReadFileError::Missing);
        }
        Err(_) => return Err(ReadFileError::Unreadable),
    }
    fs::read(path).map_err(|_| ReadFileError::Unreadable)
}

fn push_issue(issues: &mut Vec<BackupIssue>, code: &str, detail: Option<String>) {
    let issue = BackupIssue {
        code: code.to_string(),
        detail,
    };
    if !issues.iter().any(|existing| existing == &issue) {
        issues.push(issue);
    }
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn inspect_backup(path: &Path) -> Result<BackupInspection, ApiError> {
    let mut issues: Vec<BackupIssue> = Vec::new();
    let mut snapshot_sha: Option<String> = None;
    let mut manifest: Option<BackupManifest> = None;

    let manifest_bytes = match read_regular_file(&path.join("backup.json")) {
        Ok(bytes) => Some(bytes),
        Err(ReadFileError::Missing) => {
            push_issue(&mut issues, "manifest_missing", None);
            None
        }
        Err(ReadFileError::Unreadable) => {
            push_issue(&mut issues, "manifest_unreadable", None);
            None
        }
    };
    if let Some(bytes) = manifest_bytes {
        snapshot_sha = Some(sha256_hex(&bytes));
        match serde_json::from_slice::<Value>(&bytes) {
            Err(error) => {
                push_issue(
                    &mut issues,
                    "manifest_invalid_json",
                    Some(error.to_string()),
                );
            }
            Ok(value) => {
                let canonical = canonical_json_bytes(&value).ok();
                if canonical.as_deref() != Some(bytes.as_slice()) {
                    push_issue(&mut issues, "manifest_not_canonical", None);
                }
                match value.get("schema") {
                    Some(Value::String(schema)) if schema == shiori_api::BACKUP_MANIFEST_SCHEMA => {
                        match serde_json::from_value::<BackupManifest>(value) {
                            Ok(parsed) => {
                                validate_manifest_shape(&parsed, &mut issues);
                                manifest = Some(parsed);
                            }
                            Err(error) => {
                                push_issue(
                                    &mut issues,
                                    "manifest_invalid_json",
                                    Some(error.to_string()),
                                );
                            }
                        }
                    }
                    Some(Value::String(_)) => {
                        push_issue(&mut issues, "manifest_schema_unsupported", None);
                    }
                    _ => {
                        push_issue(
                            &mut issues,
                            "manifest_invalid_json",
                            Some("manifest schema field is missing or invalid".to_string()),
                        );
                    }
                }
            }
        }
    }

    let mut library_meta: Option<LibraryMeta> = None;
    let library_meta_path = path.join("library.json");
    match read_regular_file(&library_meta_path) {
        Ok(bytes) => {
            let meta_sha = sha256_hex(&bytes);
            if let Some(manifest) = &manifest
                && manifest.library_meta_sha256 != meta_sha
            {
                push_issue(&mut issues, "library_meta_sha256_mismatch", None);
            }
            match serde_json::from_slice::<LibraryMeta>(&bytes) {
                Ok(meta) => {
                    let valid = uuid::Uuid::parse_str(&meta.library_id).is_ok()
                        && meta.schema_version >= 1
                        && !meta.created_at.is_empty();
                    if !valid {
                        push_issue(
                            &mut issues,
                            "library_meta_mismatch",
                            Some("library.json fields are invalid".to_string()),
                        );
                    } else {
                        if meta.schema_version > CURRENT_SCHEMA_VERSION {
                            push_issue(&mut issues, "schema_newer_than_supported", None);
                        }
                        if let Some(manifest) = &manifest
                            && (manifest.library_id != meta.library_id
                                || manifest.library_schema_version != meta.schema_version)
                        {
                            push_issue(
                                &mut issues,
                                "library_meta_mismatch",
                                Some("library.json does not match backup manifest".to_string()),
                            );
                        }
                        library_meta = Some(meta);
                    }
                }
                Err(error) => {
                    push_issue(
                        &mut issues,
                        "library_meta_mismatch",
                        Some(format!("library.json is invalid: {error}")),
                    );
                }
            }
        }
        Err(ReadFileError::Missing) => {
            push_issue(&mut issues, "library_meta_missing", None);
        }
        Err(ReadFileError::Unreadable) => {
            push_issue(
                &mut issues,
                "library_meta_mismatch",
                Some("library.json is not a regular readable file".to_string()),
            );
        }
    }

    let catalog_path = path.join("catalog.db");
    let catalog_meta = fs::symlink_metadata(&catalog_path);
    match catalog_meta {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            push_issue(&mut issues, "catalog_missing", None);
        }
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            push_issue(
                &mut issues,
                "catalog_integrity_failed",
                Some("catalog.db is not a regular file".to_string()),
            );
        }
        Ok(_) => {
            match hash_file(&catalog_path) {
                Ok((sha, _)) => {
                    if let Some(manifest) = &manifest
                        && manifest.catalog_sha256 != sha
                    {
                        push_issue(&mut issues, "catalog_sha256_mismatch", None);
                    }
                }
                Err(error) => {
                    log_io_error("backup verify catalog hash", error);
                    push_issue(
                        &mut issues,
                        "catalog_integrity_failed",
                        Some("failed to read catalog.db".to_string()),
                    );
                }
            }
            match Connection::open_with_flags(
                &catalog_path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            ) {
                Ok(conn) => {
                    inspect_catalog(&conn, manifest.as_ref(), library_meta.as_ref(), &mut issues);
                }
                Err(error) => {
                    push_issue(
                        &mut issues,
                        "catalog_integrity_failed",
                        Some(format!("failed to open catalog.db: {error}")),
                    );
                }
            }
        }
        Err(error) => {
            log_io_error("backup verify catalog inspect", error);
            push_issue(
                &mut issues,
                "catalog_integrity_failed",
                Some("failed to inspect catalog.db".to_string()),
            );
        }
    }

    if let Some(manifest) = &manifest {
        inspect_blobs(path, manifest, &mut issues);
        inspect_counts(&mut issues, manifest, &path.join("catalog.db"));
    }

    let result = BackupVerifyResult {
        valid: issues.is_empty(),
        backup_id: manifest.as_ref().map(|m| m.backup_id.clone()),
        library_id: manifest.as_ref().map(|m| m.library_id.clone()),
        library_schema_version: manifest.as_ref().map(|m| m.library_schema_version),
        snapshot_sha256: snapshot_sha,
        blob_count: manifest.as_ref().map(|m| m.blobs.len() as u64),
        issues,
    };
    Ok(BackupInspection {
        result,
        manifest,
        library_meta,
    })
}

fn validate_manifest_shape(manifest: &BackupManifest, issues: &mut Vec<BackupIssue>) {
    if uuid::Uuid::parse_str(&manifest.backup_id).is_err() {
        push_issue(
            issues,
            "manifest_invalid_json",
            Some("backup_id must be a lowercase UUID".to_string()),
        );
    }
    if uuid::Uuid::parse_str(&manifest.library_id).is_err() {
        push_issue(
            issues,
            "manifest_invalid_json",
            Some("library_id must be a lowercase UUID".to_string()),
        );
    }
    if manifest.library_schema_version < 1 {
        push_issue(
            issues,
            "manifest_invalid_json",
            Some("library_schema_version must be positive".to_string()),
        );
    }
    if manifest.library_schema_version > CURRENT_SCHEMA_VERSION {
        push_issue(issues, "schema_newer_than_supported", None);
    }
    let expected: Vec<String> = EXCLUDES.iter().map(|v| v.to_string()).collect();
    if manifest.excludes != expected {
        push_issue(
            issues,
            "manifest_invalid_json",
            Some("excludes must match the backup layout".to_string()),
        );
    }
    let mut previous: Option<&str> = None;
    let mut seen = BTreeSet::new();
    for blob in &manifest.blobs {
        if !is_sha256_hex(&blob.sha256) {
            push_issue(
                issues,
                "blob_list_mismatch",
                Some(format!("invalid blob hash `{}`", blob.sha256)),
            );
        }
        if !seen.insert(blob.sha256.as_str()) {
            push_issue(
                issues,
                "blob_list_mismatch",
                Some(format!("duplicate blob hash `{}`", blob.sha256)),
            );
        }
        if let Some(prev) = previous
            && blob.sha256.as_str() <= prev
        {
            push_issue(
                issues,
                "blob_list_mismatch",
                Some("blob list is not sorted by sha256 ascending".to_string()),
            );
        }
        previous = Some(&blob.sha256);
    }
}

fn inspect_catalog(
    conn: &Connection,
    manifest: Option<&BackupManifest>,
    library_meta: Option<&LibraryMeta>,
    issues: &mut Vec<BackupIssue>,
) {
    let integrity: rusqlite::Result<Vec<String>> =
        conn.prepare("PRAGMA integrity_check")
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| row.get::<_, String>(0))
                    .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            });
    match integrity {
        Ok(rows) if rows.len() == 1 && rows[0] == "ok" => {}
        Ok(rows) => push_issue(issues, "catalog_integrity_failed", Some(rows.join("; "))),
        Err(error) => push_issue(
            issues,
            "catalog_integrity_failed",
            Some(format!("integrity_check failed: {error}")),
        ),
    }
    let _ = conn.execute_batch("PRAGMA foreign_keys = ON;");
    let fk_rows: rusqlite::Result<Vec<()>> =
        conn.prepare("PRAGMA foreign_key_check")
            .and_then(|mut statement| {
                statement
                    .query_map([], |_row| Ok(()))
                    .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            });
    match fk_rows {
        Ok(rows) if rows.is_empty() => {}
        Ok(_) => push_issue(issues, "foreign_key_violation", None),
        Err(error) => push_issue(
            issues,
            "catalog_integrity_failed",
            Some(format!("foreign_key_check failed: {error}")),
        ),
    }
    let schema: rusqlite::Result<i64> = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    );
    let mut db_schema: Option<u32> = None;
    match schema {
        Ok(version) => {
            let version = version.max(0) as u32;
            db_schema = Some(version);
            if version > CURRENT_SCHEMA_VERSION {
                push_issue(issues, "schema_newer_than_supported", None);
            }
            if let Some(manifest) = manifest
                && manifest.library_schema_version != version
            {
                push_issue(
                    issues,
                    "library_meta_mismatch",
                    Some(format!(
                        "catalog schema version {version} does not match manifest {}",
                        manifest.library_schema_version
                    )),
                );
            }
            if let Some(meta) = library_meta
                && meta.schema_version != version
            {
                push_issue(
                    issues,
                    "library_meta_mismatch",
                    Some(format!(
                        "catalog schema version {version} does not match library.json {}",
                        meta.schema_version
                    )),
                );
            }
        }
        Err(error) => {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!("schema_migrations is unreadable: {error}")),
            );
        }
    }
    let table_exists = |name: &str| -> bool {
        conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![name],
            |row| row.get::<_, i64>(0),
        )
        .map(|count| count > 0)
        .unwrap_or(false)
    };
    let missing: Vec<&'static str> = ["assets", "asset_versions", "version_file_refs"]
        .into_iter()
        .filter(|name| !table_exists(name))
        .collect();
    // Schema v1 predates the asset tables; only a genuinely empty v1 catalog
    // may omit them. Any newer supported schema missing them is corrupt.
    let legacy_v1 = db_schema == Some(1)
        && manifest.is_none_or(|manifest| {
            manifest.library_schema_version == 1
                && manifest.counts.assets == 0
                && manifest.counts.versions == 0
                && manifest.counts.file_refs == 0
        });
    if !missing.is_empty() && !legacy_v1 {
        push_issue(
            issues,
            "catalog_integrity_failed",
            Some(format!(
                "catalog is missing required tables: {}",
                missing.join(", ")
            )),
        );
    }
    if db_schema.is_some_and(|version| version >= 15) {
        let missing_v15: Vec<&'static str> = ["candidate_sets", "candidate_items", "job_history"]
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        if !missing_v15.is_empty() {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v15 tables: {}",
                    missing_v15.join(", ")
                )),
            );
        }
    }
    if db_schema.is_some_and(|version| version >= 16) {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_v16: Vec<&'static str> = ["analysis_index_heads"]
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<&'static str> = [
            ("analysis_providers", "deployment"),
            ("analysis_providers", "local_capabilities_json"),
            ("analysis_providers", "shared_image_text_space"),
            ("analysis_units", "provider_pinned"),
            ("analysis_outbound_log", "external"),
            ("analysis_usage", "external"),
        ]
        .into_iter()
        .filter(|(table, column)| !column_exists(table, column))
        .map(|(table, column)| {
            if table == "analysis_providers" {
                match column {
                    "deployment" => "analysis_providers.deployment",
                    "local_capabilities_json" => "analysis_providers.local_capabilities_json",
                    _ => "analysis_providers.shared_image_text_space",
                }
            } else if table == "analysis_units" {
                "analysis_units.provider_pinned"
            } else if table == "analysis_outbound_log" {
                "analysis_outbound_log.external"
            } else {
                "analysis_usage.external"
            }
        })
        .collect();
        if !missing_v16.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_v16.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns.iter().map(|name| (*name).to_string()));
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v16 tables/columns: {}",
                    missing_parts.join(", ")
                )),
            );
        }
    }
    if db_schema.is_some_and(|version| version >= 17) {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_v17: Vec<&'static str> = SCHEMA_V17_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V17_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_v17.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_v17.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns.iter().map(|name| (*name).to_string()));
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v17 tables/columns: {}",
                    missing_parts.join(", ")
                )),
            );
        }
    }

    if db_schema.is_some_and(|version| version >= 18) {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_v18: Vec<&'static str> = SCHEMA_V18_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V18_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_v18.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_v18.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v18 tables/columns: {}",
                    missing_parts.join(", ")
                )),
            );
        } else {
            for class_id in SCHEMA_V18_ASSET_CLASSES {
                let exists: bool = conn
                    .query_row(
                        "SELECT COUNT(*) > 0 FROM asset_classes WHERE class_id = ?1",
                        params![class_id],
                        |row| row.get::<_, i64>(0).map(|value| value > 0),
                    )
                    .unwrap_or(false);
                if !exists {
                    push_issue(
                        issues,
                        "catalog_integrity_failed",
                        Some(format!(
                            "catalog is missing required asset class `{class_id}`"
                        )),
                    );
                }
            }
        }
    }

    if db_schema.is_some_and(|version| version >= 20) {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_v20: Vec<&'static str> = SCHEMA_V20_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_v20_columns: Vec<String> = SCHEMA_V20_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        let transcription_policy: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM analysis_policies WHERE task_kind = 'transcription'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        let mut missing_parts: Vec<String> = Vec::new();
        missing_parts.extend(missing_v20.iter().map(|name| (*name).to_string()));
        missing_parts.extend(missing_v20_columns);
        if transcription_policy == 0 {
            missing_parts.push("analysis_policies.transcription".to_string());
        }
        if !missing_parts.is_empty() {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v20 tables/columns: {}",
                    missing_parts.join(", ")
                )),
            );
        }
    }

    if db_schema.is_some_and(|version| version >= 21) {
        let supported: bool = conn
            .query_row(
                "SELECT COUNT(*) > 0 FROM asset_classes
                 WHERE class_id = 'model' AND support_status = 'supported'",
                [],
                |row| row.get::<_, i64>(0).map(|value| value > 0),
            )
            .unwrap_or(false);
        if !supported {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(
                    "catalog is missing required schema v21 model asset class support".to_string(),
                ),
            );
        }
    }

    if db_schema.is_some_and(|version| version >= 22) {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_tables: Vec<&'static str> = SCHEMA_V22_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V22_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_tables.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_tables.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v22 tables/columns: {}",
                    missing_parts.join(", ")
                )),
            );
        } else if let Err(problems) = validate_transfer_receipt_rows(conn) {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog has invalid transfer_receipts rows: {}",
                    problems.join("; ")
                )),
            );
        }
    }

    if db_schema.is_some_and(|version| version >= 23) {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_tables: Vec<&'static str> = SCHEMA_V23_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V23_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_tables.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_tables.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v23 tables/columns: {}",
                    missing_parts.join(", ")
                )),
            );
        } else if let Err(problems) = validate_conflict_decision_rows(conn) {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog has invalid conflict_decisions rows: {}",
                    problems.join("; ")
                )),
            );
        }
    }

    if db_schema.is_some_and(|version| version >= 19) {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_v19: Vec<&'static str> = SCHEMA_V19_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V19_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_v19.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_v19.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v19 tables/columns: {}",
                    missing_parts.join(", ")
                )),
            );
        }
    }

    if let Some(manifest) = manifest
        && (missing.is_empty() || !legacy_v1)
    {
        inspect_catalog_references(conn, manifest, &missing, issues);
    }
}

fn inspect_catalog_references(
    conn: &Connection,
    manifest: &BackupManifest,
    missing_tables: &[&str],
    issues: &mut Vec<BackupIssue>,
) {
    if !missing_tables.is_empty() {
        push_issue(
            issues,
            "reference_integrity_failed",
            Some(format!(
                "catalog is missing required tables for reference checks: {}",
                missing_tables.join(", ")
            )),
        );
        return;
    }
    let counts: rusqlite::Result<u32> = conn.query_row(
        "SELECT
            (SELECT COUNT(*) FROM asset_versions v
             LEFT JOIN assets a ON a.asset_id = v.asset_id
             WHERE a.asset_id IS NULL)
            + (SELECT COUNT(*) FROM version_file_refs f
               LEFT JOIN asset_versions v ON v.version_id = f.version_id
               WHERE v.version_id IS NULL)
            + (SELECT COUNT(*) FROM assets a
               LEFT JOIN asset_versions v ON v.version_id = a.current_version_id
               WHERE a.lifecycle IN ('active', 'trashed')
                 AND (a.current_version_id IS NULL OR v.asset_id IS NULL OR v.asset_id != a.asset_id))",
        [],
        |row| row.get(0),
    );
    match counts {
        Ok(0) => {}
        Ok(_) => push_issue(issues, "reference_integrity_failed", None),
        Err(error) => {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!("reference query failed: {error}")),
            );
            return;
        }
    }
    let mut blob_sizes: BTreeMap<&str, u64> = BTreeMap::new();
    for blob in &manifest.blobs {
        blob_sizes.entry(&blob.sha256).or_insert(blob.size_bytes);
    }
    let mut statement = match conn.prepare(
        "SELECT DISTINCT f.blob_sha256, f.size_bytes
         FROM version_file_refs f
         JOIN asset_versions v ON v.version_id = f.version_id
         JOIN assets a ON a.asset_id = v.asset_id
         WHERE a.lifecycle IN ('active', 'trashed')",
    ) {
        Ok(statement) => statement,
        Err(error) => {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!("reference query failed: {error}")),
            );
            return;
        }
    };
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    match rows {
        Ok(rows) => {
            for (sha, size) in rows {
                let size = size.max(0) as u64;
                match blob_sizes.get(sha.as_str()) {
                    None => push_issue(
                        issues,
                        "reference_integrity_failed",
                        Some(format!(
                            "blob {sha} referenced by a non-purged asset is not in the manifest"
                        )),
                    ),
                    Some(manifest_size) if *manifest_size != size => push_issue(
                        issues,
                        "reference_integrity_failed",
                        Some(format!(
                            "blob {sha} size {size} does not match manifest size {manifest_size}"
                        )),
                    ),
                    Some(_) => {}
                }
            }
        }
        Err(error) => push_issue(
            issues,
            "catalog_integrity_failed",
            Some(format!("reference query failed: {error}")),
        ),
    }
}

fn inspect_counts(issues: &mut Vec<BackupIssue>, manifest: &BackupManifest, catalog_path: &Path) {
    if manifest.counts.blobs != manifest.blobs.len() as u64 {
        push_issue(
            issues,
            "count_mismatch",
            Some(format!(
                "manifest counts.blobs {} does not match blob entries {}",
                manifest.counts.blobs,
                manifest.blobs.len()
            )),
        );
    }
    let total: u64 = manifest.blobs.iter().map(|blob| blob.size_bytes).sum();
    if manifest.counts.blob_bytes != total {
        push_issue(
            issues,
            "count_mismatch",
            Some(format!(
                "manifest counts.blob_bytes {} does not match blob sizes {total}",
                manifest.counts.blob_bytes
            )),
        );
    }
    let Ok(conn) = Connection::open_with_flags(
        catalog_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return;
    };
    let table_count = |table: &str| -> Option<u64> {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get::<_, i64>(0)
        })
        .ok()
        .map(|value| value.max(0) as u64)
    };
    for (label, table, expected) in [
        ("assets", "assets", manifest.counts.assets),
        ("versions", "asset_versions", manifest.counts.versions),
        ("file_refs", "version_file_refs", manifest.counts.file_refs),
    ] {
        match table_count(table) {
            Some(actual) if expected != actual => push_issue(
                issues,
                "count_mismatch",
                Some(format!(
                    "counts.{label} {expected} does not match catalog rows {actual}"
                )),
            ),
            Some(_) => {}
            None if expected != 0 => push_issue(
                issues,
                "count_mismatch",
                Some(format!(
                    "counts.{label} {expected} cannot be verified because table {table} is missing"
                )),
            ),
            None => {}
        }
    }
}

fn inspect_blobs(path: &Path, manifest: &BackupManifest, issues: &mut Vec<BackupIssue>) {
    let blobs_root = path.join("blobs");
    let mut expected_paths: BTreeSet<String> = BTreeSet::new();
    let mut expected_dirs: BTreeSet<String> = BTreeSet::new();
    for blob in &manifest.blobs {
        if !is_sha256_hex(&blob.sha256) {
            continue;
        }
        let relative = format!(
            "{}/{}/{}",
            &blob.sha256[..2],
            &blob.sha256[2..4],
            blob.sha256
        );
        expected_paths.insert(relative);
        expected_dirs.insert(blob.sha256[..2].to_string());
        expected_dirs.insert(format!("{}/{}", &blob.sha256[..2], &blob.sha256[2..4]));
    }

    let root_meta = fs::symlink_metadata(&blobs_root);
    let mut actual_files = 0u64;
    let mut actual_bytes = 0u64;
    match root_meta {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => push_issue(
            issues,
            "blob_list_mismatch",
            Some("blobs directory is not readable".to_string()),
        ),
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            push_issue(
                issues,
                "blob_list_mismatch",
                Some("blobs path is not a directory".to_string()),
            );
        }
        Ok(_) => {
            scan_blob_tree(
                &blobs_root,
                "",
                &expected_paths,
                &expected_dirs,
                &mut actual_files,
                &mut actual_bytes,
                issues,
            );
        }
    }
    if actual_files != manifest.counts.blobs || actual_bytes != manifest.counts.blob_bytes {
        push_issue(
            issues,
            "count_mismatch",
            Some(format!(
                "catalog blobs contain {actual_files} files / {actual_bytes} bytes, manifest expects {} / {}",
                manifest.counts.blobs, manifest.counts.blob_bytes
            )),
        );
    }
    for blob in &manifest.blobs {
        if !is_sha256_hex(&blob.sha256) {
            continue;
        }
        let relative = format!(
            "{}/{}/{}",
            &blob.sha256[..2],
            &blob.sha256[2..4],
            blob.sha256
        );
        let blob_path = blobs_root
            .join(&blob.sha256[..2])
            .join(&blob.sha256[2..4])
            .join(&blob.sha256);
        let meta = match fs::symlink_metadata(&blob_path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                push_issue(issues, "blob_missing", Some(relative.clone()));
                continue;
            }
            Err(_) => {
                push_issue(issues, "blob_missing", Some(relative.clone()));
                continue;
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            push_issue(
                issues,
                "blob_list_mismatch",
                Some(format!("blob {relative} is not a regular file")),
            );
            continue;
        }
        if meta.len() != blob.size_bytes {
            push_issue(
                issues,
                "blob_size_mismatch",
                Some(format!(
                    "blob {} size {} does not match manifest {}",
                    blob.sha256,
                    meta.len(),
                    blob.size_bytes
                )),
            );
        }
        match hash_file(&blob_path) {
            Ok((sha, _)) if sha == blob.sha256 => {}
            Ok((sha, _)) => push_issue(
                issues,
                "blob_sha256_mismatch",
                Some(format!("blob {} hashed to {sha}", blob.sha256)),
            ),
            Err(_) => push_issue(
                issues,
                "blob_sha256_mismatch",
                Some(format!("blob {} is unreadable", blob.sha256)),
            ),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_blob_tree(
    dir: &Path,
    relative_dir: &str,
    expected_paths: &BTreeSet<String>,
    expected_dirs: &BTreeSet<String>,
    actual_files: &mut u64,
    actual_bytes: &mut u64,
    issues: &mut Vec<BackupIssue>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        push_issue(
            issues,
            "blob_list_mismatch",
            Some(format!("directory blobs/{relative_dir} is unreadable")),
        );
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = if relative_dir.is_empty() {
            name.clone()
        } else {
            format!("{relative_dir}/{name}")
        };
        let Ok(file_type) = entry.file_type() else {
            push_issue(
                issues,
                "blob_list_mismatch",
                Some(format!("path blobs/{relative} is unreadable")),
            );
            continue;
        };
        if file_type.is_symlink() {
            push_issue(
                issues,
                "blob_list_mismatch",
                Some(format!("path blobs/{relative} is a symbolic link")),
            );
            continue;
        }
        if file_type.is_dir() {
            if !expected_dirs.contains(&relative) {
                push_issue(
                    issues,
                    "blob_list_mismatch",
                    Some(format!("unexpected directory blobs/{relative}")),
                );
            }
            scan_blob_tree(
                &entry.path(),
                &relative,
                expected_paths,
                expected_dirs,
                actual_files,
                actual_bytes,
                issues,
            );
            continue;
        }
        if file_type.is_file() {
            if !expected_paths.contains(&relative) {
                push_issue(
                    issues,
                    "blob_list_mismatch",
                    Some(format!("unexpected file blobs/{relative}")),
                );
            }
            *actual_files += 1;
            *actual_bytes =
                actual_bytes.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
            continue;
        }
        push_issue(
            issues,
            "blob_list_mismatch",
            Some(format!("unexpected entry blobs/{relative}")),
        );
    }
}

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
    let hash = store::params_hash(values);
    let pending_key = idempotency_key.map(|key| pending_setting_key(&principal, METHOD, key));
    if let Some(key) = idempotency_key {
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        if let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            db::map_db("transaction commit", tx.commit())?;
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
            .map_err(|error| db::internal_error("issues encode", error))?;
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
                let outcome = db::migrate(&mut migrate_conn);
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
                        crate::log::error(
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
        let applied = db::applied_schema_version(&conn).map_err(|error| {
            crate::log::error(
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
            let mut bytes = serde_json::to_vec_pretty(&updated)
                .map_err(|error| db::internal_error("library meta encode", error))?;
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
            let count: i64 = db::map_db(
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
            .map_err(|error| db::internal_error("restore result encode", error))?;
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
        fault::trigger("restore.after_staging_before_rename");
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
        fault::trigger("restore.after_pending_before_rename");
        if let Err(error) = fsutil::rename_dir_noreplace(&staging_path, &target.target) {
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
        fault::trigger("restore.after_rename_before_commit");

        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        if let Some(key) = idempotency_key
            && let Some(replayed) =
                store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            if let Some(setting_key) = pending_key.as_deref() {
                store::delete_setting(&tx, setting_key)?;
            }
            db::map_db("transaction commit", tx.commit())?;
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
        store::insert_audit(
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
        .map_err(|error| db::internal_error("audit insert", error))?;
        if let Some(key) = idempotency_key {
            store::record_idempotency(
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
            store::delete_setting(&tx, setting_key)?;
        }
        fault::trigger("tx.after_authority_writes_before_commit");
        db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        staging.finish();
        fault::trigger("response.after_commit_before_send");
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
    let tx = db::map_db("restore transaction begin", conn.transaction())?;
    let sessions_revoked = db::map_db(
        "restore sessions revoke",
        tx.execute(
            "UPDATE sessions SET revoked_at = ?1 WHERE revoked_at IS NULL",
            params![now_text],
        ),
    )? as u64;
    db::map_db(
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
        db::map_db(
            "restore clear table",
            tx.execute(&format!("DELETE FROM {table}"), []),
        )?;
    }
    db::map_db(
        "restore upload files clear",
        tx.execute("DELETE FROM upload_files", []),
    )?;
    db::map_db(
        "restore upload sessions clear",
        tx.execute("DELETE FROM upload_sessions", []),
    )?;
    db::map_db(
        "restore draft previews clear",
        tx.execute("DELETE FROM draft_previews", []),
    )?;
    db::map_db(
        "restore drafts clear",
        tx.execute("DELETE FROM import_drafts", []),
    )?;
    db::map_db(
        "restore outbox clear",
        tx.execute("DELETE FROM outbox WHERE acknowledged_at IS NULL", []),
    )?;

    let active_jobs: Vec<String> = {
        let mut statement = db::map_db(
            "restore active jobs select",
            tx.prepare(
                "SELECT job_id FROM jobs WHERE status IN ('queued', 'running') ORDER BY job_id",
            ),
        )?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("restore active jobs query", rows)?
    };
    for job_id in &active_jobs {
        let error = ApiError::new(ErrorCode::JobFailed, "job interrupted by library restore")
            .with_detail("job_id", job_id.clone())
            .with_detail("reason", "library_restored");
        let error_json = serde_json::to_string(&error)
            .map_err(|error| db::internal_error("job error encode", error))?;
        db::map_db(
            "restore job fail",
            tx.execute(
                "UPDATE jobs
                 SET status = 'failed', error_json = ?1, finished_at = ?2, updated_at = ?2
                 WHERE job_id = ?3 AND status IN ('queued', 'running')",
                params![error_json, now_text, job_id],
            ),
        )?;
        db::map_db(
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
        let mut statement = db::map_db(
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
        db::map_db("restore deliveries query", rows)?
    };
    for (delivery_id, job_id) in &active_deliveries {
        let error = ApiError::new(ErrorCode::JobFailed, "job interrupted by library restore")
            .with_detail("job_id", job_id.clone())
            .with_detail("reason", "library_restored");
        let error_json = serde_json::to_string(&error)
            .map_err(|error| db::internal_error("delivery error encode", error))?;
        db::map_db(
            "restore delivery fail",
            tx.execute(
                "UPDATE export_deliveries
                 SET status = 'failed', failed_at = ?1, error_json = ?2
                 WHERE delivery_id = ?3",
                params![now_text, error_json, delivery_id],
            ),
        )?;
        db::map_db(
            "restore delivery items fail",
            tx.execute(
                "UPDATE export_delivery_items
                 SET status = 'failed', error_json = ?1
                 WHERE delivery_id = ?2",
                params![error_json, delivery_id],
            ),
        )?;
    }

    store::set_setting(&tx, "search_documents_reconcile", "true")?;
    let stream_epoch = store::get_setting(&tx, "event_stream_epoch")?
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    store::set_setting(
        &tx,
        "event_stream_epoch",
        &stream_epoch.saturating_add(1).to_string(),
    )?;
    store::bump_index_generation(&tx)?;

    let detail = restore_audit_detail(
        &manifest.backup_id,
        snapshot_sha256,
        blobs_verified,
        sessions_revoked,
        previous_schema_version,
        restore_schema_version,
    );
    let resource = format!("library:{library_id}");
    store::insert_audit(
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
    .map_err(|error| db::internal_error("audit insert", error))?;
    store::insert_event(
        &tx,
        "library.restored",
        now_text,
        &json!({
            "library_id": library_id,
            "backup_id": manifest.backup_id,
            "snapshot_sha256": snapshot_sha256,
        }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("restore transaction commit", tx.commit())?;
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

// ---------------------------------------------------------------------------
// Restored catalog validation
// ---------------------------------------------------------------------------

struct ValidationFailure {
    code: &'static str,
    detail: String,
}

fn reference_failure(detail: impl Into<String>) -> ValidationFailure {
    ValidationFailure {
        code: "reference_integrity_failed",
        detail: detail.into(),
    }
}

/// Validates transfer receipt rows independently of SQLite CHECK constraints
/// so restored/backup catalogs cannot carry forged state or malformed JSON.
fn validate_transfer_receipt_rows(conn: &Connection) -> Result<(), Vec<String>> {
    let mut statement = conn
        .prepare(
            "SELECT transfer_id, direction, peer_library_id, asset_id, source_version_id,
                    metadata_revision, package_digest, state, detail_json, created_at, updated_at
             FROM transfer_receipts ORDER BY transfer_id, direction",
        )
        .map_err(|error| vec![format!("query failed: {error}")])?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|error| vec![format!("query failed: {error}")])?;
    let mut problems = Vec::new();
    for (
        transfer_id,
        direction,
        peer_library_id,
        asset_id,
        source_version_id,
        metadata_revision,
        package_digest,
        state,
        detail_json,
        created_at,
        updated_at,
    ) in rows
    {
        let label = format!("{transfer_id}/{direction}");
        if transfer_id.is_empty()
            || transfer_id.len() > 128
            || transfer_id.chars().any(|ch| ch.is_control())
        {
            problems.push(format!("{label}: invalid transfer_id"));
        }
        if peer_library_id.is_empty() || asset_id.is_empty() {
            problems.push(format!("{label}: empty peer_library_id or asset_id"));
        }
        if source_version_id.as_deref().is_some_and(str::is_empty) {
            problems.push(format!("{label}: empty source_version_id"));
        }
        if metadata_revision.is_some_and(|value| value < 1) {
            problems.push(format!("{label}: invalid metadata_revision"));
        }
        match package_digest.as_deref() {
            Some(digest)
                if digest.len() == 64
                    && digest
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) => {}
            _ => problems.push(format!("{label}: invalid package_digest")),
        }
        let pairing = matches!(
            (direction.as_str(), state.as_str()),
            ("export", "exported") | ("export", "finalized") | ("import", "imported")
        );
        if !pairing {
            problems.push(format!("{label}: invalid direction/state pair"));
        }
        match serde_json::from_str::<Value>(&detail_json) {
            Ok(Value::Object(_)) => {}
            _ => problems.push(format!("{label}: invalid detail_json")),
        }
        if created_at.is_empty() || updated_at.is_empty() {
            problems.push(format!("{label}: empty timestamps"));
        } else if chrono::DateTime::parse_from_rfc3339(&created_at).is_err()
            || chrono::DateTime::parse_from_rfc3339(&updated_at).is_err()
        {
            problems.push(format!("{label}: invalid RFC3339 timestamps"));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// Validates conflict decision rows independently of SQLite CHECK constraints
/// so backup verification and restore cannot accept forged or malformed state.
fn validate_conflict_decision_rows(conn: &Connection) -> Result<(), Vec<String>> {
    let mut statement = conn
        .prepare(
            "SELECT decision_id, asset_id, kind, base_ref, expected_ref, result_ref,
                    choices_json, actor_json, created_at, detail_json
             FROM conflict_decisions ORDER BY decision_id",
        )
        .map_err(|error| vec![format!("query failed: {error}")])?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|error| vec![format!("query failed: {error}")])?;
    let mut problems = Vec::new();
    for (
        decision_id,
        asset_id,
        kind,
        base_ref,
        expected_ref,
        result_ref,
        choices_json,
        actor_json,
        created_at,
        detail_json,
    ) in rows
    {
        let label = if decision_id.is_empty() {
            "conflict_decision".to_string()
        } else {
            decision_id.clone()
        };
        if decision_id.is_empty()
            || decision_id.len() > 128
            || decision_id.chars().any(char::is_control)
        {
            problems.push(format!("{label}: invalid decision_id"));
        }
        if asset_id.is_empty() || base_ref.is_empty() || expected_ref.is_empty() {
            problems.push(format!("{label}: empty asset_id, base_ref or expected_ref"));
        }
        if !matches!(kind.as_str(), "metadata" | "frame_structure") {
            problems.push(format!("{label}: invalid kind"));
        }
        if result_ref.as_deref().is_some_and(str::is_empty) {
            problems.push(format!("{label}: empty result_ref"));
        }
        let choices_valid = match serde_json::from_str::<Value>(&choices_json) {
            Ok(Value::Array(items)) => items.iter().all(Value::is_object),
            Ok(Value::Object(object)) => object
                .get("choices")
                .and_then(Value::as_array)
                .is_some_and(|items| items.iter().all(Value::is_object)),
            _ => false,
        };
        if !choices_valid {
            problems.push(format!("{label}: invalid choices_json"));
        }
        match serde_json::from_str::<Value>(&actor_json) {
            Ok(Value::Object(_)) => {}
            _ => problems.push(format!("{label}: invalid actor_json")),
        }
        match serde_json::from_str::<Value>(&detail_json) {
            Ok(Value::Object(_)) => {}
            _ => problems.push(format!("{label}: invalid detail_json")),
        }
        if created_at.is_empty() {
            problems.push(format!("{label}: empty created_at"));
        } else if chrono::DateTime::parse_from_rfc3339(&created_at).is_err() {
            problems.push(format!("{label}: invalid RFC3339 created_at"));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

fn validate_restored_catalog(
    conn: &Connection,
    manifest_blobs: &BTreeMap<String, u64>,
    staging_root: &Path,
) -> Result<(), ValidationFailure> {
    let integrity: rusqlite::Result<Vec<String>> =
        conn.prepare("PRAGMA integrity_check")
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| row.get::<_, String>(0))
                    .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            });
    match integrity {
        Ok(rows) if rows.len() == 1 && rows[0] == "ok" => {}
        Ok(rows) => {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: rows.join("; "),
            });
        }
        Err(error) => {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!("integrity_check failed: {error}"),
            });
        }
    }
    let _ = conn.execute_batch("PRAGMA foreign_keys = ON;");
    let fk_rows = conn
        .prepare("PRAGMA foreign_key_check")
        .and_then(|mut statement| {
            statement
                .query_map([], |_row| Ok(()))
                .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        })
        .map_err(|error| ValidationFailure {
            code: "catalog_integrity_failed",
            detail: format!("foreign_key_check failed: {error}"),
        })?;
    if !fk_rows.is_empty() {
        return Err(ValidationFailure {
            code: "foreign_key_violation",
            detail: format!("{} foreign key violations", fk_rows.len()),
        });
    }

    let schema = db::applied_schema_version(conn).map_err(|error| ValidationFailure {
        code: "catalog_integrity_failed",
        detail: error.to_string(),
    })?;
    if schema != CURRENT_SCHEMA_VERSION {
        return Err(reference_failure(format!(
            "staged catalog schema {schema} is not current schema {CURRENT_SCHEMA_VERSION}"
        )));
    }
    let table_exists = |name: &str| -> bool {
        conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![name],
            |row| row.get::<_, i64>(0),
        )
        .map(|count| count > 0)
        .unwrap_or(false)
    };
    if schema >= 15 {
        let missing_v15: Vec<&'static str> = ["candidate_sets", "candidate_items", "job_history"]
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        if !missing_v15.is_empty() {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog is missing required schema v15 tables: {}",
                    missing_v15.join(", ")
                ),
            });
        }
    }
    if schema >= 16 {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_table = !table_exists("analysis_index_heads");
        let missing_columns = [
            ("analysis_providers", "deployment"),
            ("analysis_providers", "local_capabilities_json"),
            ("analysis_providers", "shared_image_text_space"),
            ("analysis_units", "provider_pinned"),
            ("analysis_outbound_log", "external"),
            ("analysis_usage", "external"),
        ]
        .into_iter()
        .any(|(table, column)| !column_exists(table, column));
        if missing_table || missing_columns {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: "staged catalog is missing required schema v16 tables/columns".to_string(),
            });
        }
    }
    if schema >= 17 {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_tables: Vec<&'static str> = SCHEMA_V17_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V17_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_tables.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_tables.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog is missing required schema v17 tables/columns: {}",
                    missing_parts.join(", ")
                ),
            });
        }
    }
    if schema >= 18 {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_tables: Vec<&'static str> = SCHEMA_V18_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V18_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_tables.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_tables.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog is missing required schema v18 tables/columns: {}",
                    missing_parts.join(", ")
                ),
            });
        }
        for class_id in SCHEMA_V18_ASSET_CLASSES {
            let exists: bool = conn
                .query_row(
                    "SELECT COUNT(*) > 0 FROM asset_classes WHERE class_id = ?1",
                    params![class_id],
                    |row| row.get::<_, i64>(0).map(|value| value > 0),
                )
                .unwrap_or(false);
            if !exists {
                return Err(ValidationFailure {
                    code: "catalog_integrity_failed",
                    detail: format!("staged catalog is missing required asset class `{class_id}`"),
                });
            }
        }
    }

    if schema >= 19 {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_tables: Vec<&'static str> = SCHEMA_V19_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V19_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_tables.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_tables.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog is missing required schema v19 tables/columns: {}",
                    missing_parts.join(", ")
                ),
            });
        }
    }

    if schema >= 20 {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_tables: Vec<&'static str> = SCHEMA_V20_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V20_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        let transcription_policy: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM analysis_policies WHERE task_kind = 'transcription'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        let mut missing_parts: Vec<String> = Vec::new();
        missing_parts.extend(missing_tables.iter().map(|name| (*name).to_string()));
        missing_parts.extend(missing_columns);
        if transcription_policy == 0 {
            missing_parts.push("analysis_policies.transcription".to_string());
        }
        if !missing_parts.is_empty() {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog is missing required schema v20 tables/columns: {}",
                    missing_parts.join(", ")
                ),
            });
        }
    }

    if schema >= 21 {
        let supported: bool = conn
            .query_row(
                "SELECT COUNT(*) > 0 FROM asset_classes
                 WHERE class_id = 'model' AND support_status = 'supported'",
                [],
                |row| row.get::<_, i64>(0).map(|value| value > 0),
            )
            .unwrap_or(false);
        if !supported {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: "staged catalog is missing required schema v21 model asset class support"
                    .to_string(),
            });
        }
    }

    if schema >= 22 {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_tables: Vec<&'static str> = SCHEMA_V22_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V22_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_tables.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_tables.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog is missing required schema v22 tables/columns: {}",
                    missing_parts.join(", ")
                ),
            });
        }
        if let Err(problems) = validate_transfer_receipt_rows(conn) {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog has invalid transfer_receipts rows: {}",
                    problems.join("; ")
                ),
            });
        }
    }

    if schema >= 23 {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_tables: Vec<&'static str> = SCHEMA_V23_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V23_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_tables.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_tables.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog is missing required schema v23 tables/columns: {}",
                    missing_parts.join(", ")
                ),
            });
        }
        if let Err(problems) = validate_conflict_decision_rows(conn) {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog has invalid conflict_decisions rows: {}",
                    problems.join("; ")
                ),
            });
        }
    }

    let mut asset_ids: BTreeSet<String> = BTreeSet::new();
    let mut assets: Vec<(String, String, Option<String>, u64)> = Vec::new();
    {
        let mut statement = conn
            .prepare(
                "SELECT asset_id, lifecycle, current_version_id, metadata_revision,
                        tags_json, applicable_scenes_json, avoid_scenes_json, created_by_json
                 FROM assets ORDER BY asset_id",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (
            asset_id,
            lifecycle,
            current_version_id,
            metadata_revision,
            tags,
            scenes,
            avoid,
            created_by,
        ) in rows
        {
            for (label, raw) in [
                ("tags_json", &tags),
                ("applicable_scenes_json", &scenes),
                ("avoid_scenes_json", &avoid),
                ("created_by_json", &created_by),
            ] {
                serde_json::from_str::<Value>(raw).map_err(|error| {
                    reference_failure(format!("asset {asset_id} has invalid {label}: {error}"))
                })?;
            }
            if lifecycle != "active" && lifecycle != "trashed" && lifecycle != "purged" {
                return Err(reference_failure(format!(
                    "asset {asset_id} has invalid lifecycle {lifecycle}"
                )));
            }
            if metadata_revision < 1 {
                return Err(reference_failure(format!(
                    "asset {asset_id} has invalid metadata_revision"
                )));
            }
            asset_ids.insert(asset_id.clone());
            assets.push((
                asset_id,
                lifecycle,
                current_version_id,
                metadata_revision.max(0) as u64,
            ));
        }
    }

    let mut versions_by_asset: BTreeMap<String, Vec<VersionValidation>> = BTreeMap::new();
    let mut versions_by_id: BTreeMap<String, String> = BTreeMap::new();
    {
        let mut statement = conn
            .prepare(
                "SELECT version_id, asset_id, version_number, created_by_json,
                        technical_facts_json, frame_map_json, sequences_json,
                        default_sequence, frame_structure_summary_json
                 FROM asset_versions ORDER BY asset_id, version_number",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, String>(8)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (
            version_id,
            asset_id,
            version_number,
            created_by_json,
            technical_facts_json,
            frame_map_json,
            sequences_json,
            default_sequence,
            summary_json,
        ) in rows
        {
            if !asset_ids.contains(&asset_id) {
                return Err(reference_failure(format!(
                    "version {version_id} references missing asset {asset_id}"
                )));
            }
            for (label, raw) in [
                ("created_by_json", &created_by_json),
                ("technical_facts_json", &technical_facts_json),
                ("summary_json", &summary_json),
            ] {
                serde_json::from_str::<Value>(raw).map_err(|error| {
                    reference_failure(format!("version {version_id} invalid {label}: {error}"))
                })?;
            }
            let frame_map: shiori_api::FrameMapView = serde_json::from_str(&frame_map_json)
                .map_err(|error| {
                    reference_failure(format!(
                        "version {version_id} has invalid frame_map_json: {error}"
                    ))
                })?;
            let sequences: Vec<shiori_api::SequenceView> = serde_json::from_str(&sequences_json)
                .map_err(|error| {
                    reference_failure(format!(
                        "version {version_id} has invalid sequences_json: {error}"
                    ))
                })?;
            let facts_value: Value = serde_json::from_str(&technical_facts_json)
                .map_err(|error| reference_failure(error.to_string()))?;
            let version_width = facts_value
                .get("source_width")
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            let version_height = facts_value
                .get("source_height")
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            let validation = VersionValidation {
                version_id: version_id.clone(),
                version_number: version_number.max(0) as u32,
                frame_map,
                sequences,
                default_sequence,
                version_width,
                version_height,
                file_refs: Vec::new(),
            };
            versions_by_id.insert(version_id.clone(), asset_id.clone());
            versions_by_asset
                .entry(asset_id)
                .or_default()
                .push(validation);
        }
    }
    for (asset_id, versions) in &mut versions_by_asset {
        for (index, version) in versions.iter().enumerate() {
            let expected = (index + 1) as u32;
            if version.version_number != expected {
                return Err(reference_failure(format!(
                    "asset {asset_id} version numbers are not contiguous at {expected}"
                )));
            }
        }
    }
    for (asset_id, lifecycle, current_version_id, _) in &assets {
        let has_versions = versions_by_asset
            .get(asset_id)
            .is_some_and(|versions| !versions.is_empty());
        if lifecycle == "active" || lifecycle == "trashed" {
            let Some(current) = current_version_id.as_deref() else {
                return Err(reference_failure(format!(
                    "asset {asset_id} has no current_version_id"
                )));
            };
            match versions_by_id.get(current) {
                Some(owner) if owner == asset_id => {}
                _ => {
                    return Err(reference_failure(format!(
                        "asset {asset_id} current_version_id {current} is missing or belongs to another asset"
                    )));
                }
            }
            if !has_versions {
                return Err(reference_failure(format!(
                    "asset {asset_id} has no versions"
                )));
            }
        } else if has_versions && current_version_id.is_some() {
            let current = current_version_id.as_deref().unwrap_or_default();
            if let Some(owner) = versions_by_id.get(current)
                && owner != asset_id
            {
                return Err(reference_failure(format!(
                    "asset {asset_id} current_version_id belongs to another asset"
                )));
            }
        }
    }

    {
        let mut statement = conn
            .prepare(
                "SELECT version_id, role, ordinal, blob_sha256, size_bytes, technical_facts_json
                 FROM version_file_refs ORDER BY version_id, position",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (version_id, role, ordinal, blob_sha256, size_bytes, facts_json) in rows {
            let Some(asset_id) = versions_by_id.get(&version_id) else {
                return Err(reference_failure(format!(
                    "file reference {version_id} references missing version"
                )));
            };
            let role = parse_file_role(&role).ok_or_else(|| {
                reference_failure(format!("version {version_id} has invalid file role {role}"))
            })?;
            let facts = match facts_json {
                Some(raw) => {
                    let value: Value = serde_json::from_str(&raw).map_err(|error| {
                        reference_failure(format!(
                            "version {version_id} file facts are invalid JSON: {error}"
                        ))
                    })?;
                    Some(value)
                }
                None => None,
            };
            let width = facts
                .as_ref()
                .and_then(|value| value.get("source_width"))
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            let height = facts
                .as_ref()
                .and_then(|value| value.get("source_height"))
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            let ref_info = FileRefValidation {
                role,
                ordinal: ordinal.max(0) as u32,
                blob_sha256,
                size_bytes: size_bytes.max(0) as u64,
                width,
                height,
            };
            versions_by_asset
                .get_mut(asset_id)
                .and_then(|versions| {
                    versions
                        .iter_mut()
                        .find(|version| version.version_id == version_id)
                })
                .ok_or_else(|| reference_failure(format!("missing version {version_id}")))?
                .file_refs
                .push(ref_info);
        }
    }

    let asset_lifecycles: BTreeMap<&str, &str> = assets
        .iter()
        .map(|(id, lifecycle, _, _)| (id.as_str(), lifecycle.as_str()))
        .collect();
    for (asset_id, versions) in &versions_by_asset {
        let lifecycle = asset_lifecycles
            .get(asset_id.as_str())
            .copied()
            .unwrap_or("purged");
        for version in versions {
            if version.file_refs.is_empty() {
                return Err(reference_failure(format!(
                    "version {} has no file references",
                    version.version_id
                )));
            }
            if !version
                .file_refs
                .iter()
                .any(|file_ref| file_ref.role == "primary" && file_ref.ordinal == 0)
            {
                return Err(reference_failure(format!(
                    "version {} is missing a primary file reference",
                    version.version_id
                )));
            }
            validate_version_structure(version)?;
            if lifecycle != "purged" {
                for file_ref in &version.file_refs {
                    let Some(expected_size) = manifest_blobs.get(&file_ref.blob_sha256) else {
                        return Err(reference_failure(format!(
                            "version {} references blob {} that is not in the backup manifest",
                            version.version_id, file_ref.blob_sha256
                        )));
                    };
                    if *expected_size != file_ref.size_bytes {
                        return Err(reference_failure(format!(
                            "version {} file reference blob {} size {} does not match manifest size {}",
                            version.version_id,
                            file_ref.blob_sha256,
                            file_ref.size_bytes,
                            expected_size
                        )));
                    }
                    let staged_blob = crate::blob::blob_path(staging_root, &file_ref.blob_sha256);
                    let meta = fs::symlink_metadata(&staged_blob).map_err(|_| {
                        reference_failure(format!(
                            "version {} references missing staged blob {}",
                            version.version_id, file_ref.blob_sha256
                        ))
                    })?;
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        return Err(reference_failure(format!(
                            "staged blob {} is not a regular file",
                            file_ref.blob_sha256
                        )));
                    }
                    if meta.len() != *expected_size {
                        return Err(reference_failure(format!(
                            "staged blob {} has wrong size",
                            file_ref.blob_sha256
                        )));
                    }
                }
            }
        }
    }

    // Metadata history continuity and JSON integrity.
    let mut metadata_history: BTreeMap<String, Vec<(u64, String, String)>> = BTreeMap::new();
    {
        let mut statement = conn
            .prepare(
                "SELECT asset_id, revision, source_json, changes_json
                 FROM metadata_history ORDER BY asset_id, revision",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (asset_id, revision, source_json, changes_json) in rows {
            serde_json::from_str::<Value>(&source_json).map_err(|error| {
                reference_failure(format!(
                    "metadata history {asset_id} has invalid source_json: {error}"
                ))
            })?;
            let changes: Value = serde_json::from_str(&changes_json).map_err(|error| {
                reference_failure(format!(
                    "metadata history {asset_id} has invalid changes_json: {error}"
                ))
            })?;
            if !changes.is_array() {
                return Err(reference_failure(format!(
                    "metadata history {asset_id} changes_json is not an array"
                )));
            }
            metadata_history.entry(asset_id).or_default().push((
                revision.max(0) as u64,
                source_json,
                changes_json,
            ));
        }
    }
    for (asset_id, _, _, metadata_revision) in &assets {
        let revisions = metadata_history
            .get(asset_id)
            .map(|rows| {
                rows.iter()
                    .map(|(revision, _, _)| *revision)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let expected: Vec<u64> = (1..=*metadata_revision).collect();
        if revisions != expected {
            return Err(reference_failure(format!(
                "asset {asset_id} metadata history revisions do not cover metadata_revision {metadata_revision}"
            )));
        }
    }
    {
        let mut statement = conn
            .prepare("SELECT asset_id, source_json FROM metadata_field_sources")
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (asset_id, source_json) in rows {
            serde_json::from_str::<Value>(&source_json).map_err(|error| {
                reference_failure(format!(
                    "asset {asset_id} field source is invalid JSON: {error}"
                ))
            })?;
        }
    }

    // Relations.
    {
        let mut statement = conn
            .prepare("SELECT asset_id, target_asset_id FROM asset_relations")
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (asset_id, target_asset_id) in rows {
            if !asset_ids.contains(&asset_id) {
                return Err(reference_failure(format!(
                    "relation source asset {asset_id} does not exist"
                )));
            }
            if !asset_ids.contains(&target_asset_id) {
                return Err(reference_failure(format!(
                    "relation target asset {target_asset_id} does not exist"
                )));
            }
        }
    }

    // Derivations.
    {
        let mut statement = conn
            .prepare(
                "SELECT child_asset_id, source_asset_id, source_version_id,
                        selection_json, params_json, source_delivery_id
                 FROM asset_derivations",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (child, source_asset, source_version, selection, params_json, source_delivery) in rows {
            if !asset_ids.contains(&child) {
                return Err(reference_failure(format!(
                    "derivation child asset {child} does not exist"
                )));
            }
            if !asset_ids.contains(&source_asset) {
                return Err(reference_failure(format!(
                    "derivation source asset {source_asset} does not exist"
                )));
            }
            match versions_by_id.get(&source_version) {
                Some(owner) if owner == &source_asset => {}
                _ => {
                    return Err(reference_failure(format!(
                        "derivation source version {source_version} does not exist"
                    )));
                }
            }
            serde_json::from_str::<Value>(&selection).map_err(|error| {
                reference_failure(format!(
                    "derivation {child} has invalid selection_json: {error}"
                ))
            })?;
            serde_json::from_str::<Value>(&params_json).map_err(|error| {
                reference_failure(format!(
                    "derivation {child} has invalid params_json: {error}"
                ))
            })?;
            let _ = source_delivery;
        }
    }

    validate_deliveries(conn)?;
    validate_approvals(conn)?;
    validate_tag_promotions(conn, &asset_ids, &versions_by_id)?;
    Ok(())
}

struct FileRefValidation {
    role: String,
    ordinal: u32,
    blob_sha256: String,
    size_bytes: u64,
    width: Option<u32>,
    height: Option<u32>,
}

struct VersionValidation {
    version_id: String,
    version_number: u32,
    frame_map: shiori_api::FrameMapView,
    sequences: Vec<shiori_api::SequenceView>,
    default_sequence: Option<String>,
    version_width: Option<u32>,
    version_height: Option<u32>,
    file_refs: Vec<FileRefValidation>,
}

fn parse_file_role(value: &str) -> Option<String> {
    match value {
        "primary" | "attachment" | "atlas_metadata" | "texture" | "skeleton" | "other"
        | "manifest" | "subtitle" | "model" | "material" | "animation" | "motion"
        | "expression" => Some(value.to_string()),
        _ => None,
    }
}

fn file_role_as_str(role: shiori_api::FileRole) -> &'static str {
    match role {
        shiori_api::FileRole::Primary => "primary",
        shiori_api::FileRole::Attachment => "attachment",
        shiori_api::FileRole::AtlasMetadata => "atlas_metadata",
        shiori_api::FileRole::Texture => "texture",
        shiori_api::FileRole::Skeleton => "skeleton",
        shiori_api::FileRole::Other => "other",
        shiori_api::FileRole::Manifest => "manifest",
        shiori_api::FileRole::Subtitle => "subtitle",
        shiori_api::FileRole::Model => "model",
        shiori_api::FileRole::Material => "material",
        shiori_api::FileRole::Animation => "animation",
        shiori_api::FileRole::Motion => "motion",
        shiori_api::FileRole::Expression => "expression",
    }
}

fn validate_version_structure(version: &VersionValidation) -> Result<(), ValidationFailure> {
    let mut frame_keys = BTreeSet::new();
    for frame in &version.frame_map.frames {
        if frame.key.is_empty() || !frame_keys.insert(frame.key.as_str()) {
            return Err(reference_failure(format!(
                "version {} has duplicate or empty frame key `{}`",
                version.version_id, frame.key
            )));
        }
        let role = file_role_as_str(frame.source_file);
        let file_ref = version.file_refs.iter().find(|file_ref| {
            file_ref.role == role && file_ref.ordinal == frame.source_file_ordinal
        });
        let Some(file_ref) = file_ref else {
            return Err(reference_failure(format!(
                "version {} frame {} references missing file {}",
                version.version_id, frame.key, role
            )));
        };
        let width = file_ref.width.or_else(|| {
            if role == "primary" {
                version.version_width
            } else {
                None
            }
        });
        let height = file_ref.height.or_else(|| {
            if role == "primary" {
                version.version_height
            } else {
                None
            }
        });
        if let (Some(width), Some(height)) = (width, height)
            && (frame.rect.x as u64 + frame.rect.width as u64 > width as u64
                || frame.rect.y as u64 + frame.rect.height as u64 > height as u64)
        {
            return Err(reference_failure(format!(
                "version {} frame {} rect is outside source file bounds",
                version.version_id, frame.key
            )));
        }
        let _ = &file_ref.blob_sha256;
        let _ = file_ref.size_bytes;
    }
    let mut names = BTreeSet::new();
    for sequence in &version.sequences {
        if sequence.name.is_empty() || !names.insert(sequence.name.as_str()) {
            return Err(reference_failure(format!(
                "version {} has duplicate or empty sequence name",
                version.version_id
            )));
        }
        for frame_key in &sequence.frames {
            if !frame_keys.contains(frame_key.as_str()) {
                return Err(reference_failure(format!(
                    "version {} sequence {} references missing frame {}",
                    version.version_id, sequence.name, frame_key
                )));
            }
        }
        let has_fps = sequence.fps.is_some();
        let has_durations = sequence.frame_durations_ms.is_some();
        if has_fps == has_durations {
            return Err(reference_failure(format!(
                "version {} sequence {} must provide exactly one timing mode",
                version.version_id, sequence.name
            )));
        }
        if let Some(fps) = sequence.fps
            && (!fps.is_finite() || fps <= 0.0 || fps > 1000.0)
        {
            return Err(reference_failure(format!(
                "version {} sequence {} has invalid fps",
                version.version_id, sequence.name
            )));
        }
        if let Some(durations) = &sequence.frame_durations_ms
            && (durations.len() != sequence.frames.len() || durations.contains(&0))
        {
            return Err(reference_failure(format!(
                "version {} sequence {} has invalid frame_durations_ms",
                version.version_id, sequence.name
            )));
        }
    }
    if let Some(default_sequence) = &version.default_sequence
        && !names.contains(default_sequence.as_str())
    {
        return Err(reference_failure(format!(
            "version {} default sequence {} does not exist",
            version.version_id, default_sequence
        )));
    }
    Ok(())
}

fn validate_deliveries(conn: &Connection) -> Result<(), ValidationFailure> {
    let mut unique_targets: BTreeSet<(String, String)> = BTreeSet::new();
    let mut unique_jobs: BTreeSet<String> = BTreeSet::new();
    let mut delivery_ids: BTreeSet<String> = BTreeSet::new();
    {
        let mut statement = conn
            .prepare(
                "SELECT delivery_id, job_id, root_id, target_relative_path, status,
                        manifest_schema, manifest_sha256, manifest_size_bytes, manifest_json,
                        item_count, output_count, total_bytes, created_at, started_at,
                        delivered_at, failed_at, error_json
                 FROM export_deliveries",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, i64>(9)?,
                    row.get::<_, i64>(10)?,
                    row.get::<_, i64>(11)?,
                    row.get::<_, String>(12)?,
                    row.get::<_, Option<String>>(13)?,
                    row.get::<_, Option<String>>(14)?,
                    row.get::<_, Option<String>>(15)?,
                    row.get::<_, Option<String>>(16)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (
            delivery_id,
            job_id,
            root_id,
            target_relative_path,
            status,
            manifest_schema,
            manifest_sha256,
            manifest_size_bytes,
            manifest_json,
            item_count,
            output_count,
            total_bytes,
            created_at,
            started_at,
            delivered_at,
            failed_at,
            error_json,
        ) in rows
        {
            if !unique_targets.insert((root_id.clone(), target_relative_path.clone())) {
                return Err(reference_failure(format!(
                    "export delivery target ({root_id}, {target_relative_path}) is not unique"
                )));
            }
            if !unique_jobs.insert(job_id.clone()) {
                return Err(reference_failure(format!(
                    "export delivery job {job_id} is referenced by multiple deliveries"
                )));
            }
            if created_at.is_empty() || item_count < 0 || output_count < 0 || total_bytes < 0 {
                return Err(reference_failure(format!(
                    "export delivery {delivery_id} has invalid fields"
                )));
            }
            if let Some(raw) = &manifest_json {
                serde_json::from_str::<Value>(raw).map_err(|error| {
                    reference_failure(format!(
                        "export delivery {delivery_id} has invalid manifest_json: {error}"
                    ))
                })?;
            }
            if let Some(raw) = &error_json {
                serde_json::from_str::<Value>(raw).map_err(|error| {
                    reference_failure(format!(
                        "export delivery {delivery_id} has invalid error_json: {error}"
                    ))
                })?;
            }
            match status.as_str() {
                "queued" => {
                    if delivered_at.is_some() || failed_at.is_some() {
                        return Err(reference_failure(format!(
                            "export delivery {delivery_id} queued state has terminal timestamps"
                        )));
                    }
                }
                "running" => {
                    if started_at.is_none() || delivered_at.is_some() || failed_at.is_some() {
                        return Err(reference_failure(format!(
                            "export delivery {delivery_id} running state is inconsistent"
                        )));
                    }
                }
                "delivered" => {
                    let manifest_ok = manifest_json.is_some()
                        && manifest_sha256
                            .as_deref()
                            .is_some_and(|value| !value.is_empty())
                        && manifest_schema
                            .as_deref()
                            .is_some_and(|value| !value.is_empty())
                        && manifest_size_bytes.is_some_and(|value| value >= 0)
                        && delivered_at.is_some()
                        && failed_at.is_none()
                        && error_json.is_none();
                    if !manifest_ok {
                        return Err(reference_failure(format!(
                            "export delivery {delivery_id} delivered state is inconsistent"
                        )));
                    }
                }
                "failed" => {
                    if failed_at.is_none() || error_json.is_none() {
                        return Err(reference_failure(format!(
                            "export delivery {delivery_id} failed state is inconsistent"
                        )));
                    }
                }
                _ => {
                    return Err(reference_failure(format!(
                        "export delivery {delivery_id} has invalid status {status}"
                    )));
                }
            }
            delivery_ids.insert(delivery_id);
        }
    }
    {
        let mut statement = conn
            .prepare(
                "SELECT delivery_id, status, selection_json, error_json
                 FROM export_delivery_items",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (delivery_id, status, selection_json, error_json) in rows {
            if !delivery_ids.contains(&delivery_id) {
                return Err(reference_failure(format!(
                    "delivery item references missing delivery {delivery_id}"
                )));
            }
            if !matches!(
                status.as_str(),
                "queued" | "running" | "succeeded" | "failed"
            ) {
                return Err(reference_failure(format!(
                    "delivery item for {delivery_id} has invalid status {status}"
                )));
            }
            serde_json::from_str::<Value>(&selection_json).map_err(|error| {
                reference_failure(format!(
                    "delivery item for {delivery_id} has invalid selection_json: {error}"
                ))
            })?;
            if let Some(raw) = error_json {
                serde_json::from_str::<Value>(&raw).map_err(|error| {
                    reference_failure(format!(
                        "delivery item for {delivery_id} has invalid error_json: {error}"
                    ))
                })?;
            }
        }
    }
    Ok(())
}

fn validate_approvals(conn: &Connection) -> Result<(), ValidationFailure> {
    let mut statement = conn
        .prepare(
            "SELECT approval_id, status, params_json, payload_digest, preview_digest,
                    execution_result_json, execution_error_json, decided_by_json
             FROM approvals",
        )
        .map_err(|error| reference_failure(error.to_string()))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|error| reference_failure(error.to_string()))?;
    for (
        approval_id,
        status,
        params_json,
        payload_digest,
        preview_digest,
        execution_result,
        execution_error,
        decided_by,
    ) in rows
    {
        if !matches!(
            status.as_str(),
            "pending" | "approved" | "denied" | "expired" | "revoked" | "consumed"
        ) {
            return Err(reference_failure(format!(
                "approval {approval_id} has invalid status {status}"
            )));
        }
        serde_json::from_str::<Value>(&params_json).map_err(|error| {
            reference_failure(format!(
                "approval {approval_id} has invalid params_json: {error}"
            ))
        })?;
        if payload_digest.is_empty() || preview_digest.is_empty() {
            return Err(reference_failure(format!(
                "approval {approval_id} has an empty digest"
            )));
        }
        for (label, raw) in [
            ("execution_result_json", execution_result.as_deref()),
            ("execution_error_json", execution_error.as_deref()),
            ("decided_by_json", decided_by.as_deref()),
        ] {
            if let Some(raw) = raw {
                serde_json::from_str::<Value>(raw).map_err(|error| {
                    reference_failure(format!(
                        "approval {approval_id} has invalid {label}: {error}"
                    ))
                })?;
            }
        }
    }
    Ok(())
}

fn validate_tag_promotions(
    conn: &Connection,
    asset_ids: &BTreeSet<String>,
    versions_by_id: &BTreeMap<String, String>,
) -> Result<(), ValidationFailure> {
    let promotions: Vec<(i64, String, String, String, Vec<String>)> = {
        let mut statement = conn
            .prepare(
                "SELECT promotion_id, batch_key, asset_id, version_id, tags_json
                 FROM tag_promotions",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        let mut output = Vec::new();
        for (promotion_id, batch_key, asset_id, version_id, tags_json) in rows {
            let tags: Vec<String> = serde_json::from_str(&tags_json).map_err(|error| {
                reference_failure(format!(
                    "tag promotion {promotion_id} has invalid tags_json: {error}"
                ))
            })?;
            output.push((promotion_id, batch_key, asset_id, version_id, tags));
        }
        output
    };
    let promotion_map: BTreeMap<i64, (&str, &str, &str, &[String])> = promotions
        .iter()
        .map(|(id, batch, asset, version, tags)| {
            (
                *id,
                (
                    batch.as_str(),
                    asset.as_str(),
                    version.as_str(),
                    tags.as_slice(),
                ),
            )
        })
        .collect();
    let mut ownership: BTreeSet<(i64, String)> = BTreeSet::new();
    let mut statement = conn
        .prepare(
            "SELECT promotion_id, asset_id, tag, batch_key, version_id
             FROM tag_promotion_tags",
        )
        .map_err(|error| reference_failure(error.to_string()))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|error| reference_failure(error.to_string()))?;
    for (promotion_id, asset_id, tag, batch_key, version_id) in rows {
        let Some((promo_batch, promo_asset, promo_version, promo_tags)) =
            promotion_map.get(&promotion_id)
        else {
            return Err(reference_failure(format!(
                "tag promotion ownership references missing promotion {promotion_id}"
            )));
        };
        if promo_batch != &batch_key
            || promo_asset != &asset_id
            || promo_version != &version_id
            || !promo_tags.contains(&tag)
        {
            return Err(reference_failure(format!(
                "tag promotion ownership for promotion {promotion_id} tag {tag} is inconsistent"
            )));
        }
        if !asset_ids.contains(&asset_id) {
            return Err(reference_failure(format!(
                "tag promotion ownership references missing asset {asset_id}"
            )));
        }
        match versions_by_id.get(&version_id) {
            Some(owner) if owner == &asset_id => {}
            _ => {
                return Err(reference_failure(format!(
                    "tag promotion ownership references missing version {version_id}"
                )));
            }
        }
        if !ownership.insert((promotion_id, tag)) {
            return Err(reference_failure(format!(
                "duplicate tag promotion ownership for promotion {promotion_id}"
            )));
        }
    }
    for (promotion_id, _, _, _, tags) in &promotions {
        for tag in tags {
            if !ownership.contains(&(*promotion_id, tag.clone())) {
                return Err(reference_failure(format!(
                    "tag promotion {promotion_id} missing ownership row for tag {tag}"
                )));
            }
        }
    }
    Ok(())
}
