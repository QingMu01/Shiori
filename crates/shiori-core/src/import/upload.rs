//! Controlled one-time upload sessions (`admin.upload_session.*`,
//! contract §8.36) and staging-directory helpers used by import, replace and
//! frame-structure detection.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use base64::Engine as _;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, DEFAULT_UPLOAD_SESSION_TTL_SECONDS, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS,
    ListUploadSessionsResult, MAX_UPLOAD_CHUNK_BYTES, MAX_UPLOAD_FILE_BYTES,
    MAX_UPLOAD_FILES_PER_SESSION, MAX_UPLOAD_SESSION_BYTES, MAX_UPLOAD_SESSION_TTL_SECONDS,
    MIN_UPLOAD_SESSION_TTL_SECONDS, Placement, UploadCancelParams, UploadFileInfo, UploadPutParams,
    UploadPutResult, UploadSealParams, UploadSessionInfo, UploadSessionStatus,
};

use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{format_epoch, now_epoch, now_rfc3339};

fn upload_locks() -> &'static Mutex<HashMap<String, Arc<Mutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn upload_lock(upload_id: &str) -> Arc<Mutex<()>> {
    let mut locks = upload_locks()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    locks
        .entry(upload_id.to_string())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

pub fn upload_dir_path(library_root: &Path, upload_id: &str) -> PathBuf {
    library_root.join("tmp").join("uploads").join(upload_id)
}

pub fn remove_upload_dir(library_root: &Path, upload_id: &str) {
    if upload_id.is_empty()
        || upload_id.contains('/')
        || upload_id.contains('\\')
        || upload_id.contains("..")
    {
        return;
    }
    let dir = upload_dir_path(library_root, upload_id);
    let _ = fs::remove_dir_all(&dir);
}

pub fn upload_files_dir(library_root: &Path) -> PathBuf {
    library_root.join("tmp").join("uploads")
}

#[derive(Debug, Clone)]
pub struct UploadRow {
    pub upload_id: String,
    /// Empty DB sentinel for admin-owned sessions is decoded as `None`.
    pub session_id: Option<String>,
    pub target_placement: Placement,
    pub status: UploadSessionStatus,
    pub created_at: String,
    pub expires_at: String,
    pub expires_epoch: i64,
    pub sealed_at: Option<String>,
    pub consumed_at: Option<String>,
    pub consumed_job_id: Option<String>,
    pub cancelled_at: Option<String>,
    pub created_by_json: String,
}

fn session_id_from_db(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

impl UploadRow {
    pub fn is_expired(&self, now: i64, now_text: &str) -> bool {
        self.expires_epoch <= now || self.expires_at.as_str() <= now_text
    }
}

#[derive(Debug, Clone)]
pub struct UploadFileRow {
    pub path: String,
    pub size_bytes: u64,
    pub sha256: Option<String>,
}

impl UploadFileRow {
    pub fn info(&self) -> UploadFileInfo {
        UploadFileInfo {
            path: self.path.clone(),
            size_bytes: self.size_bytes,
            sha256: self.sha256.clone(),
        }
    }
}

fn parse_status(value: &str) -> Option<UploadSessionStatus> {
    match value {
        "open" => Some(UploadSessionStatus::Open),
        "sealed" => Some(UploadSessionStatus::Sealed),
        "consumed" => Some(UploadSessionStatus::Consumed),
        "cancelled" => Some(UploadSessionStatus::Cancelled),
        _ => None,
    }
}

pub fn status_as_str(status: UploadSessionStatus) -> &'static str {
    match status {
        UploadSessionStatus::Open => "open",
        UploadSessionStatus::Sealed => "sealed",
        UploadSessionStatus::Consumed => "consumed",
        UploadSessionStatus::Cancelled => "cancelled",
    }
}

#[allow(clippy::type_complexity)]
pub fn load_upload(conn: &Connection, upload_id: &str) -> Result<Option<UploadRow>, ApiError> {
    let row: Option<(
        String,
        String,
        String,
        String,
        String,
        String,
        i64,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
    )> = crate::storage::db::map_db(
        "upload session lookup",
        conn.query_row(
            "SELECT upload_id, session_id, target_placement, status, created_at,
                    expires_at, expires_epoch, sealed_at, consumed_at, consumed_job_id,
                    cancelled_at, created_by_json
             FROM upload_sessions WHERE upload_id = ?1",
            params![upload_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                    row.get(11)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((
        upload_id,
        session_id,
        target_placement,
        status_text,
        created_at,
        expires_at,
        expires_epoch,
        sealed_at,
        consumed_at,
        consumed_job_id,
        cancelled_at,
        created_by_json,
    )) = row
    else {
        return Ok(None);
    };
    let Some(status) = parse_status(&status_text) else {
        return Err(crate::storage::db::internal_error(
            "upload session status decode",
            status_text,
        ));
    };
    Ok(Some(UploadRow {
        upload_id,
        session_id: session_id_from_db(session_id),
        target_placement: Placement {
            path: target_placement,
        },
        status,
        created_at,
        expires_at,
        expires_epoch,
        sealed_at,
        consumed_at,
        consumed_job_id,
        cancelled_at,
        created_by_json,
    }))
}

pub fn load_upload_files(
    conn: &Connection,
    upload_id: &str,
) -> Result<Vec<UploadFileRow>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "upload files prepare",
        conn.prepare(
            "SELECT path, size_bytes, sha256 FROM upload_files
             WHERE upload_id = ?1 ORDER BY path ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![upload_id], |row| {
            Ok(UploadFileRow {
                path: row.get(0)?,
                size_bytes: row.get::<_, i64>(1)?.max(0) as u64,
                sha256: row.get(2)?,
            })
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    crate::storage::db::map_db("upload files query", rows)
}

pub fn upload_info(conn: &Connection, row: &UploadRow) -> Result<UploadSessionInfo, ApiError> {
    let files = load_upload_files(conn, &row.upload_id)?
        .into_iter()
        .map(|file| file.info())
        .collect();
    Ok(UploadSessionInfo {
        upload_id: row.upload_id.clone(),
        session_id: row.session_id.clone(),
        target_placement: row.target_placement.clone(),
        status: row.status,
        created_at: row.created_at.clone(),
        expires_at: row.expires_at.clone(),
        sealed_at: row.sealed_at.clone(),
        consumed_at: row.consumed_at.clone(),
        files,
    })
}

fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "resource not found")
}

fn conflict(reason: &str, message: &str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message).with_detail("reason", reason)
}

fn invalid(message: &str, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

/// Strict relative upload path validation for `put` (contract §8.36).
pub fn validate_upload_relative_path(path: &str) -> Result<(), ApiError> {
    let invalid_path = || invalid("upload file path is invalid", "path", "invalid_upload_path");
    if path.is_empty()
        || path.contains('\0')
        || path.contains('\\')
        || path.starts_with('/')
        || path.chars().count() > 1024
    {
        return Err(invalid_path());
    }
    let mut segments = 0usize;
    for segment in path.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.contains(':')
            || segment.chars().any(|ch| ch.is_control())
        {
            return Err(invalid_path());
        }
        segments += 1;
        if segments > 64 {
            return Err(invalid_path());
        }
    }
    Ok(())
}

/// Validates a manifest-style relative source path for upload staging reads
/// with the same error mapping as authorized import roots.
pub fn validate_source_relative_path(source: &str) -> Result<(), ApiError> {
    let invalid_source = || {
        ApiError::new(ErrorCode::InvalidRequest, "source path is invalid")
            .with_detail("field", "source")
            .with_detail("reason", "invalid_source")
    };
    let outside_root = || {
        ApiError::new(
            ErrorCode::OutOfScope,
            "source is outside the authorized import root",
        )
        .with_detail("reason", "source_outside_root")
    };
    if source.is_empty() || source.contains('\0') {
        return Err(invalid_source());
    }
    if source.starts_with('/') || source.contains('\\') {
        return Err(outside_root());
    }
    for segment in source.split('/') {
        if segment == ".." || segment.contains(':') {
            return Err(outside_root());
        }
        if segment.is_empty() || segment == "." {
            return Err(invalid_source());
        }
    }
    Ok(())
}

/// Resolves a relative path inside an upload staging directory, rejecting
/// traversal and symlink escapes.
pub fn resolve_upload_source_path(base_dir: &Path, source: &str) -> Result<PathBuf, ApiError> {
    validate_source_relative_path(source)?;
    let canonical_base = fs::canonicalize(base_dir).map_err(|_| not_found())?;
    let mut candidate = canonical_base.clone();
    for segment in source.split('/') {
        candidate.push(segment);
    }
    let canonical = match fs::canonicalize(&candidate) {
        Ok(path) => path,
        Err(_) => return Err(not_found()),
    };
    if !canonical.starts_with(&canonical_base) {
        return Err(ApiError::new(
            ErrorCode::OutOfScope,
            "source is outside the authorized import root",
        )
        .with_detail("reason", "source_outside_root"));
    }
    let metadata = fs::metadata(&canonical).map_err(|_| not_found())?;
    if !metadata.is_file() {
        return Err(not_found());
    }
    Ok(canonical)
}

/// Builds the on-disk path for a `put` inside staging, ensuring no symlink or
/// non-directory component interferes.
fn prepare_upload_file_path(
    library_root: &Path,
    upload_id: &str,
    relative: &str,
) -> Result<PathBuf, ApiError> {
    let base = upload_dir_path(library_root, upload_id);
    ensure_dir(&base)?;
    let canonical_base = fs::canonicalize(&base)
        .map_err(|error| crate::storage::db::internal_error("upload staging dir", error))?;
    let mut current = canonical_base.clone();
    let segments: Vec<&str> = relative.split('/').collect();
    let Some((file_name, dir_segments)) = segments.split_last() else {
        return Err(invalid(
            "upload file path is invalid",
            "path",
            "invalid_upload_path",
        ));
    };
    for segment in dir_segments {
        current.push(segment);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(invalid(
                        "upload file path conflicts with an existing file",
                        "path",
                        "upload_path_conflict",
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(|create| {
                    crate::storage::db::internal_error("upload staging dir create", create)
                })?;
                set_private_dir(&current);
            }
            Err(error) => {
                return Err(crate::storage::db::internal_error(
                    "upload staging inspect",
                    error,
                ));
            }
        }
    }
    let path = current.join(file_name);
    if let Ok(meta) = fs::symlink_metadata(&path)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        return Err(invalid(
            "upload file path conflicts with a directory",
            "path",
            "upload_path_conflict",
        ));
    }
    if !path.starts_with(&canonical_base) {
        return Err(invalid(
            "upload file path is invalid",
            "path",
            "invalid_upload_path",
        ));
    }
    Ok(path)
}

fn ensure_dir(path: &Path) -> Result<(), ApiError> {
    if path.exists() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder
            .create(path)
            .map_err(|error| crate::storage::db::internal_error("upload dir create", error))
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(path)
            .map_err(|error| crate::storage::db::internal_error("upload dir create", error))
    }
}

fn set_private_dir(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn check_path_conflict(files: &[UploadFileRow], path: &str) -> bool {
    files.iter().any(|file| {
        file.path != path
            && (file.path.starts_with(&format!("{path}/"))
                || path.starts_with(&format!("{}/", file.path)))
    })
}

fn upload_expired_error(upload_id: &str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, "upload session has expired")
        .with_detail("reason", "upload_expired")
        .with_detail("upload_id", upload_id)
}

fn upload_not_open_error(upload_id: &str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, "upload session is not open")
        .with_detail("reason", "upload_not_open")
        .with_detail("upload_id", upload_id)
}

pub(crate) fn upload_consumed_error(upload_id: &str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, "upload session was already consumed")
        .with_detail("reason", "upload_consumed")
        .with_detail("upload_id", upload_id)
}

// ---------------------------------------------------------------------------
// admin.upload_session.create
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

fn create_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.upload_session.create";
    crate::process::params::check_known_keys(
        values,
        &["session_id", "target_placement", "ttl_seconds"],
        "upload session create params",
    )?;
    let parsed: shiori_api::CreateUploadSessionParams =
        crate::process::params::deserialize(values)?;
    if let Some(session_id) = &parsed.session_id
        && session_id.trim().is_empty()
    {
        return Err(invalid(
            "session_id must not be empty",
            "session_id",
            "invalid_value",
        ));
    }
    let target_placement = parsed.target_placement.clone().unwrap_or_default();
    crate::assets::placement::validate_placement(&target_placement, "target_placement.path")?;
    let ttl = parsed
        .ttl_seconds
        .unwrap_or(DEFAULT_UPLOAD_SESSION_TTL_SECONDS);
    if !(MIN_UPLOAD_SESSION_TTL_SECONDS..=MAX_UPLOAD_SESSION_TTL_SECONDS).contains(&ttl) {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            format!(
                "ttl_seconds must be between {MIN_UPLOAD_SESSION_TTL_SECONDS} and {MAX_UPLOAD_SESSION_TTL_SECONDS}"
            ),
        )
        .with_detail("field", "ttl_seconds")
        .with_detail("reason", "out_of_range")
        .with_detail("min", MIN_UPLOAD_SESSION_TTL_SECONDS)
        .with_detail("max", MAX_UPLOAD_SESSION_TTL_SECONDS));
    }
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    if let Some(session_id) = &parsed.session_id {
        let Some(session) = crate::process::sessions::find_session_by_id(&tx, session_id)? else {
            return Err(not_found());
        };
        if session.revoked_at.is_some() || session.is_expired_at(now) {
            return Err(conflict(
                "session_not_active",
                "upload session must bind an active data session",
            ));
        }
    }
    let upload_id = uuid::Uuid::new_v4().to_string();
    let expires_epoch = now.saturating_add(ttl as i64);
    let expires_at = format_epoch(expires_epoch);
    let created_by_json = serde_json::to_string(&auth.actor_ref())
        .map_err(|error| crate::storage::db::internal_error("upload created_by encode", error))?;
    crate::storage::db::map_db(
        "upload session insert",
        tx.execute(
            "INSERT INTO upload_sessions(
                upload_id, session_id, target_placement, status, created_at,
                expires_at, expires_epoch, sealed_at, consumed_at, consumed_job_id,
                cancelled_at, created_by_json
             ) VALUES (?1, ?2, ?3, 'open', ?4, ?5, ?6, NULL, NULL, NULL, NULL, ?7)",
            params![
                upload_id,
                parsed.session_id.as_deref().unwrap_or(""),
                target_placement.path,
                now_text,
                expires_at,
                expires_epoch,
                created_by_json,
            ],
        ),
    )?;
    let resource = format!("upload:{upload_id}");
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
                "upload_id": upload_id,
                "session_id": parsed.session_id.clone(),
                "status": "open",
                "target_placement": target_placement.path,
                "target_placement_path": target_placement.path,
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    let info = UploadSessionInfo {
        upload_id: upload_id.clone(),
        session_id: parsed.session_id.clone(),
        target_placement,
        status: UploadSessionStatus::Open,
        created_at: now_text.clone(),
        expires_at,
        sealed_at: None,
        consumed_at: None,
        files: Vec::new(),
    };
    let value = serde_json::to_value(&info)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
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
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

// ---------------------------------------------------------------------------
// admin.upload_session.list
// ---------------------------------------------------------------------------

pub(crate) fn list(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    match list_inner(state, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn list_inner(state: &CoreState, values: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["session_id", "status"],
        "upload session list params",
    )?;
    let parsed: shiori_api::ListUploadSessionsParams = crate::process::params::deserialize(values)?;
    if let Some(session_id) = &parsed.session_id
        && session_id.is_empty()
    {
        return Err(invalid(
            "session_id must not be empty",
            "session_id",
            "invalid_value",
        ));
    }
    let now = now_epoch();
    let now_text = now_rfc3339();
    let conn = state.db.lock();
    let mut statement = crate::storage::db::map_db(
        "upload session list prepare",
        conn.prepare(
            "SELECT upload_id, session_id, target_placement, status, created_at,
                    expires_at, expires_epoch, sealed_at, consumed_at, consumed_job_id,
                    cancelled_at, created_by_json
             FROM upload_sessions
             WHERE (?1 IS NULL OR session_id = ?1)
               AND (?2 IS NULL OR status = ?2)
             ORDER BY created_at DESC, rowid DESC",
        ),
    )?;
    let session_filter = parsed.session_id.clone();
    let status_filter = parsed.status.map(status_as_str);
    let rows = statement
        .query_map(params![session_filter, status_filter], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, String>(11)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("upload session list query", rows)?;
    let mut sessions = Vec::new();
    for (
        upload_id,
        session_id,
        target_placement,
        status_text,
        created_at,
        expires_at,
        expires_epoch,
        sealed_at,
        consumed_at,
        consumed_job_id,
        cancelled_at,
        created_by_json,
    ) in rows
    {
        let Some(status) = parse_status(&status_text) else {
            return Err(crate::storage::db::internal_error(
                "upload session status decode",
                status_text,
            ));
        };
        let row = UploadRow {
            upload_id,
            session_id: session_id_from_db(session_id),
            target_placement: Placement {
                path: target_placement,
            },
            status,
            created_at,
            expires_at,
            expires_epoch,
            sealed_at,
            consumed_at,
            consumed_job_id,
            cancelled_at,
            created_by_json,
        };
        if row.is_expired(now, &now_text) {
            continue;
        }
        sessions.push(upload_info(&conn, &row)?);
    }
    let result = ListUploadSessionsResult { sessions };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

// ---------------------------------------------------------------------------
// admin.upload_session.put
// ---------------------------------------------------------------------------

pub(crate) fn put(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    let _ = request_id;
    match put_inner(state, auth, values, idempotency_key) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn put_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.upload_session.put";
    crate::process::params::check_known_keys(
        values,
        &["upload_id", "path", "offset", "data_base64"],
        "upload session put params",
    )?;
    let parsed: UploadPutParams = crate::process::params::deserialize(values)?;
    if parsed.upload_id.trim().is_empty() {
        return Err(invalid(
            "upload_id must not be empty",
            "upload_id",
            "invalid_value",
        ));
    }
    validate_upload_relative_path(&parsed.path)?;
    let chunk = base64::engine::general_purpose::STANDARD
        .decode(parsed.data_base64.as_bytes())
        .map_err(|_| {
            invalid(
                "data_base64 is not valid base64",
                "data_base64",
                "invalid_base64",
            )
        })?;
    if chunk.is_empty() {
        return Err(invalid(
            "uploaded data must not be empty",
            "data_base64",
            "invalid_value",
        ));
    }
    if chunk.len() as u64 > MAX_UPLOAD_CHUNK_BYTES {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "upload chunk exceeds 2 MiB limit",
        )
        .with_detail("field", "data_base64")
        .with_detail("reason", "chunk_too_large")
        .with_detail("max_bytes", MAX_UPLOAD_CHUNK_BYTES));
    }

    let lock = upload_lock(&parsed.upload_id);
    let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);

    // Idempotency replay is checked before any filesystem or state checks.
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

    let (expected_offset, new_size) = {
        let conn = state.db.lock();
        let Some(row) = load_upload(&conn, &parsed.upload_id)? else {
            return Err(not_found());
        };
        if row.is_expired(now, &now_text) {
            return Err(upload_expired_error(&parsed.upload_id));
        }
        if row.status != UploadSessionStatus::Open {
            return Err(upload_not_open_error(&parsed.upload_id));
        }
        let files = load_upload_files(&conn, &parsed.upload_id)?;
        if check_path_conflict(&files, &parsed.path) {
            return Err(invalid(
                "upload file path conflicts with an existing directory",
                "path",
                "upload_path_conflict",
            ));
        }
        let existing = files.iter().find(|file| file.path == parsed.path);
        let current_size = existing.map(|file| file.size_bytes).unwrap_or(0);
        if parsed.offset != current_size {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "upload offset does not match received bytes",
            )
            .with_detail("reason", "upload_offset_mismatch")
            .with_detail("expected_offset", current_size));
        }
        if existing.is_none() && files.len() >= MAX_UPLOAD_FILES_PER_SESSION {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "upload session file count limit exceeded",
            )
            .with_detail("reason", "upload_limit_exceeded")
            .with_detail("max_files", MAX_UPLOAD_FILES_PER_SESSION)
            .with_detail("field", "path"));
        }
        let new_size = current_size.saturating_add(chunk.len() as u64);
        if new_size > MAX_UPLOAD_FILE_BYTES {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                format!(
                    "upload file exceeds {} MiB limit",
                    MAX_UPLOAD_FILE_BYTES / (1024 * 1024)
                ),
            )
            .with_detail("reason", "upload_file_too_large")
            .with_detail("field", "path")
            .with_detail("max_bytes", MAX_UPLOAD_FILE_BYTES));
        }
        let other_total: u64 = files
            .iter()
            .filter(|file| file.path != parsed.path)
            .map(|file| file.size_bytes)
            .sum();
        if other_total.saturating_add(new_size) > MAX_UPLOAD_SESSION_BYTES {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "upload session total size limit exceeded",
            )
            .with_detail("reason", "upload_limit_exceeded")
            .with_detail("field", "data_base64")
            .with_detail("max_bytes", MAX_UPLOAD_SESSION_BYTES));
        }
        (current_size, new_size)
    };

    // Filesystem append happens outside the database lock and transaction.
    let path = prepare_upload_file_path(state.library.root(), &parsed.upload_id, &parsed.path)?;
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file: File = options
        .open(&path)
        .map_err(|error| crate::storage::db::internal_error("upload staging open", error))?;
    let actual_len = file
        .metadata()
        .map_err(|error| crate::storage::db::internal_error("upload staging metadata", error))?
        .len();
    if actual_len < expected_offset {
        return Err(crate::storage::db::internal_error(
            "upload staging file is truncated",
            format!("expected {expected_offset} bytes, found {actual_len}"),
        ));
    }
    file.set_len(expected_offset)
        .map_err(|error| crate::storage::db::internal_error("upload staging truncate", error))?;
    file.seek(SeekFrom::Start(expected_offset))
        .map_err(|error| crate::storage::db::internal_error("upload staging seek", error))?;
    file.write_all(&chunk)
        .map_err(|error| crate::storage::db::internal_error("upload staging write", error))?;
    let _ = file.sync_all();
    drop(file);

    // Short transaction records the received size.
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let Some(row) = load_upload(&tx, &parsed.upload_id)? else {
        return Err(not_found());
    };
    if row.is_expired(now, &now_text) {
        return Err(upload_expired_error(&parsed.upload_id));
    }
    if row.status != UploadSessionStatus::Open {
        return Err(upload_not_open_error(&parsed.upload_id));
    }
    let files = load_upload_files(&tx, &parsed.upload_id)?;
    let recorded = files
        .iter()
        .find(|file| file.path == parsed.path)
        .map(|file| file.size_bytes)
        .unwrap_or(0);
    if recorded != expected_offset {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "upload offset does not match received bytes",
        )
        .with_detail("reason", "upload_offset_mismatch")
        .with_detail("expected_offset", recorded));
    }
    crate::storage::db::map_db(
        "upload file upsert",
        tx.execute(
            "INSERT INTO upload_files(upload_id, path, size_bytes, sha256, updated_at)
             VALUES (?1, ?2, ?3, NULL, ?4)
             ON CONFLICT(upload_id, path) DO UPDATE SET
                size_bytes = excluded.size_bytes,
                sha256 = NULL,
                updated_at = excluded.updated_at",
            params![parsed.upload_id, parsed.path, new_size as i64, now_text],
        ),
    )?;
    let result = UploadPutResult {
        upload_id: parsed.upload_id.clone(),
        path: parsed.path.clone(),
        size_bytes: new_size,
        received_offset: new_size,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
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
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(value)
}

// ---------------------------------------------------------------------------
// admin.upload_session.seal
// ---------------------------------------------------------------------------

pub(crate) fn seal(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match seal_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn seal_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.upload_session.seal";
    crate::process::params::check_known_keys(values, &["upload_id"], "upload session seal params")?;
    let parsed: UploadSealParams = crate::process::params::deserialize(values)?;
    if parsed.upload_id.trim().is_empty() {
        return Err(invalid(
            "upload_id must not be empty",
            "upload_id",
            "invalid_value",
        ));
    }
    let lock = upload_lock(&parsed.upload_id);
    let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);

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

    let (_row, files) = {
        let conn = state.db.lock();
        let Some(row) = load_upload(&conn, &parsed.upload_id)? else {
            return Err(not_found());
        };
        if row.is_expired(now, &now_text) {
            return Err(upload_expired_error(&parsed.upload_id));
        }
        match row.status {
            UploadSessionStatus::Sealed => {
                let info = upload_info(&conn, &row)?;
                drop(conn);
                return finish_seal_noop(state, auth, info, idempotency_key, &hash, now, &now_text);
            }
            UploadSessionStatus::Consumed => {
                return Err(upload_consumed_error(&parsed.upload_id));
            }
            UploadSessionStatus::Cancelled => {
                return Err(upload_not_open_error(&parsed.upload_id));
            }
            UploadSessionStatus::Open => {}
        }
        let files = load_upload_files(&conn, &parsed.upload_id)?;
        if files.is_empty() {
            return Err(invalid(
                "upload session has no files to seal",
                "upload_id",
                "upload_empty",
            ));
        }
        (row, files)
    };

    // Hash each staged file outside the database lock.
    let base_dir = upload_dir_path(state.library.root(), &parsed.upload_id);
    let mut sealed_files = Vec::with_capacity(files.len());
    for file in &files {
        let path = resolve_upload_source_path(&base_dir, &file.path)?;
        let (sha256, actual_size) = crate::preview::media::file_sha256(&path)
            .map_err(|error| crate::storage::db::internal_error("upload seal hash", error))?;
        if actual_size != file.size_bytes {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "uploaded file size changed before seal",
            )
            .with_detail("reason", "upload_file_changed")
            .with_detail("path", file.path.clone()));
        }
        sealed_files.push((file.path.clone(), actual_size, sha256));
    }

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let Some(row) = load_upload(&tx, &parsed.upload_id)? else {
        return Err(not_found());
    };
    if row.is_expired(now, &now_text) {
        return Err(upload_expired_error(&parsed.upload_id));
    }
    match row.status {
        UploadSessionStatus::Open => {}
        UploadSessionStatus::Sealed => {
            let info = upload_info(&tx, &row)?;
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            drop(conn);
            return finish_seal_noop(state, auth, info, idempotency_key, &hash, now, &now_text);
        }
        UploadSessionStatus::Consumed => return Err(upload_consumed_error(&parsed.upload_id)),
        UploadSessionStatus::Cancelled => return Err(upload_not_open_error(&parsed.upload_id)),
    }
    for (path, size_bytes, sha256) in &sealed_files {
        crate::storage::db::map_db(
            "upload file seal update",
            tx.execute(
                "UPDATE upload_files SET size_bytes = ?1, sha256 = ?2, updated_at = ?3
                 WHERE upload_id = ?4 AND path = ?5",
                params![*size_bytes as i64, sha256, now_text, parsed.upload_id, path],
            ),
        )?;
    }
    crate::storage::db::map_db(
        "upload session seal update",
        tx.execute(
            "UPDATE upload_sessions SET status = 'sealed', sealed_at = ?1
             WHERE upload_id = ?2 AND status = 'open'",
            params![now_text, parsed.upload_id],
        ),
    )?;
    let sealed_row = load_upload(&tx, &parsed.upload_id)?.ok_or_else(not_found)?;
    let info = upload_info(&tx, &sealed_row)?;
    let resource = format!("upload:{}", parsed.upload_id);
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
                "upload_id": parsed.upload_id,
                "session_id": sealed_row.session_id.clone(),
                "status": "sealed",
                "target_placement": sealed_row.target_placement.path,
                "target_placement_path": sealed_row.target_placement.path,
                "file_count": info.files.len(),
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    let value = serde_json::to_value(&info)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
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
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

fn finish_seal_noop(
    state: &CoreState,
    auth: &AuthContext,
    info: UploadSessionInfo,
    idempotency_key: Option<&str>,
    hash: &str,
    now: i64,
    now_text: &str,
) -> Result<Value, ApiError> {
    let principal = auth.idempotency_principal();
    let value = serde_json::to_value(&info)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        crate::storage::store::record_idempotency(
            &tx,
            &principal,
            "admin.upload_session.seal",
            key,
            hash,
            &value,
            now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
    }
    Ok(value)
}

// ---------------------------------------------------------------------------
// admin.upload_session.cancel
// ---------------------------------------------------------------------------

pub(crate) fn cancel(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match cancel_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn cancel_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.upload_session.cancel";
    crate::process::params::check_known_keys(
        values,
        &["upload_id"],
        "upload session cancel params",
    )?;
    let parsed: UploadCancelParams = crate::process::params::deserialize(values)?;
    if parsed.upload_id.trim().is_empty() {
        return Err(invalid(
            "upload_id must not be empty",
            "upload_id",
            "invalid_value",
        ));
    }
    let lock = upload_lock(&parsed.upload_id);
    let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);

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

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    let Some(row) = load_upload(&tx, &parsed.upload_id)? else {
        return Err(not_found());
    };
    match row.status {
        UploadSessionStatus::Consumed => return Err(upload_consumed_error(&parsed.upload_id)),
        UploadSessionStatus::Cancelled => {
            let info = upload_info(&tx, &row)?;
            let value = serde_json::to_value(&info)
                .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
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
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Ok(value);
        }
        UploadSessionStatus::Open | UploadSessionStatus::Sealed => {}
    }
    crate::storage::db::map_db(
        "upload session cancel update",
        tx.execute(
            "UPDATE upload_sessions
             SET status = 'cancelled', cancelled_at = ?1
             WHERE upload_id = ?2 AND status IN ('open', 'sealed')",
            params![now_text, parsed.upload_id],
        ),
    )?;
    let cancelled_row = load_upload(&tx, &parsed.upload_id)?.ok_or_else(not_found)?;
    let info = upload_info(&tx, &cancelled_row)?;
    let resource = format!("upload:{}", parsed.upload_id);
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
                "upload_id": parsed.upload_id,
                "session_id": cancelled_row.session_id.clone(),
                "status": "cancelled",
                "target_placement": cancelled_row.target_placement.path,
                "target_placement_path": cancelled_row.target_placement.path,
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    let value = serde_json::to_value(&info)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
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
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    remove_upload_dir(state.library.root(), &parsed.upload_id);
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

// ---------------------------------------------------------------------------
// Shared resolution / consumption / maintenance cleanup
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ResolvedUpload {
    pub upload_id: String,
    pub session_id: Option<String>,
    pub target_placement: Placement,
    pub base_dir: PathBuf,
    pub files: Vec<UploadFileRow>,
}

/// Resolves an upload session for use as a controlled source in import plan,
/// replace-content and frame-structure detection (contract §8.8/§8.12/§8.32).
pub(crate) fn resolve_for_use(
    conn: &Connection,
    library_root: &Path,
    upload_id: &str,
    auth: &AuthContext,
    now: i64,
    now_text: &str,
) -> Result<ResolvedUpload, ApiError> {
    let Some(row) = load_upload(conn, upload_id)? else {
        return Err(not_found());
    };
    if let Some(session) = auth.session()
        && row.session_id.as_deref() != Some(session.session_id.as_str())
    {
        return Err(not_found());
    }
    if row.status == UploadSessionStatus::Cancelled {
        return Err(not_found());
    }
    if row.is_expired(now, now_text) {
        return Err(upload_expired_error(upload_id));
    }
    match row.status {
        UploadSessionStatus::Open => {
            return Err(
                ApiError::new(ErrorCode::Conflict, "upload session is not sealed")
                    .with_detail("reason", "upload_not_sealed")
                    .with_detail("upload_id", upload_id),
            );
        }
        UploadSessionStatus::Consumed => return Err(upload_consumed_error(upload_id)),
        UploadSessionStatus::Cancelled => return Err(not_found()),
        UploadSessionStatus::Sealed => {}
    }
    let files = load_upload_files(conn, upload_id)?;
    if files.iter().any(|file| file.sha256.is_none()) {
        return Err(crate::storage::db::internal_error(
            "sealed upload file missing sha256",
            upload_id,
        ));
    }
    Ok(ResolvedUpload {
        upload_id: row.upload_id.clone(),
        session_id: row.session_id.clone(),
        target_placement: row.target_placement.clone(),
        base_dir: upload_dir_path(library_root, upload_id),
        files,
    })
}

/// Marks a sealed upload consumed inside the caller's authority transaction.
pub fn consume_in_tx(
    conn: &Connection,
    upload_id: &str,
    consumed_job_id: Option<&str>,
    now_text: &str,
) -> Result<(), ApiError> {
    let updated = crate::storage::db::map_db(
        "upload consume update",
        conn.execute(
            "UPDATE upload_sessions
             SET status = 'consumed', consumed_at = ?1, consumed_job_id = ?2
             WHERE upload_id = ?3 AND status = 'sealed'",
            params![now_text, consumed_job_id, upload_id],
        ),
    )?;
    if updated == 0 {
        return Err(
            ApiError::new(ErrorCode::Conflict, "upload session is unavailable")
                .with_detail("reason", "upload_unavailable")
                .with_detail("upload_id", upload_id),
        );
    }
    Ok(())
}

/// Deletes upload session rows eligible for cleanup and returns upload ids
/// whose staging directories must be removed after the transaction commits.
/// Open/sealed expired rows, cancelled rows, and consumed rows whose import
/// job is terminal (or absent) or whose session expired are purged.
pub(crate) fn purge_uploads_tx(
    conn: &Connection,
    now: i64,
    now_text: &str,
) -> Result<Vec<String>, ApiError> {
    let eligible: Vec<String> = {
        let mut statement = crate::storage::db::map_db(
            "upload purge select prepare",
            conn.prepare(
                "SELECT u.upload_id FROM upload_sessions u
                 WHERE (
                     u.status IN ('open', 'sealed', 'cancelled')
                     AND (
                         u.status = 'cancelled'
                         OR u.expires_epoch <= ?1 OR u.expires_at <= ?2
                     )
                 ) OR (
                     u.status = 'consumed'
                     AND (
                         u.expires_epoch <= ?1 OR u.expires_at <= ?2
                         OR u.consumed_job_id IS NULL
                         OR NOT EXISTS (
                             SELECT 1 FROM jobs j
                             WHERE j.job_id = u.consumed_job_id
                               AND j.status IN ('queued', 'running')
                         )
                     )
                 )
                 ORDER BY u.upload_id ASC",
            ),
        )?;
        let rows = statement
            .query_map(params![now, now_text], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("upload purge select", rows)?
    };
    for upload_id in &eligible {
        crate::storage::db::map_db(
            "upload purge delete",
            conn.execute(
                "DELETE FROM upload_sessions WHERE upload_id = ?1",
                params![upload_id],
            ),
        )?;
    }
    Ok(eligible)
}

/// Removes staging directories for purged upload ids and orphan directories
/// left by interrupted sessions.
pub(crate) fn cleanup_upload_dirs(
    state: &CoreState,
    purged_ids: &[String],
) -> Result<(), ApiError> {
    for upload_id in purged_ids {
        remove_upload_dir(state.library.root(), upload_id);
    }
    let active_ids: std::collections::HashSet<String> = {
        let conn = state.db.lock();
        let mut statement = crate::storage::db::map_db(
            "upload active ids prepare",
            conn.prepare("SELECT upload_id FROM upload_sessions"),
        )?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("upload active ids query", rows)?
            .into_iter()
            .collect()
    };
    let uploads_dir = upload_files_dir(state.library.root());
    let Ok(entries) = fs::read_dir(&uploads_dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !active_ids.contains(name) && path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        }
    }
    Ok(())
}

// Utility retained for callers that need a bounded read from a resolved path.
pub fn read_bounded_file(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() > max_bytes {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        if bytes.len() as u64 + read as u64 > max_bytes {
            return None;
        }
        bytes.extend_from_slice(&buffer[..read]);
    }
    Some(bytes)
}
