//! Core-side configuration, snapshot synchronization and client for the
//! independent read-only search service (contract §8.68).

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS, SearchServiceSetParams,
    SearchServiceSetResult, SearchServiceStatus, SearchServiceSyncResult,
};

use crate::process::auth::sha256_hex;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::search::search_service::{
    CLIENT_CONNECT_TIMEOUT, CLIENT_TOTAL_TIMEOUT, FileFingerprint, MAX_MATCHED_TERMS,
    MAX_SERVICE_ID_CHARS, MAX_SERVICE_LIMIT, MAX_SERVICE_REQUEST_BYTES, MAX_SERVICE_RESPONSE_BYTES,
    MAX_SERVICE_TERM_CHARS, MAX_SERVICE_TERMS, MAX_SNAPSHOT_BYTES, MAX_SNAPSHOT_DOCUMENTS,
    ParsedServiceResponse, SNAPSHOT_SCHEMA_VERSION, SearchServiceCandidateRef,
    SearchServiceRequest, SearchServiceSuccessResponse, SnapshotFile, file_fingerprint,
    load_snapshot_with_bytes, normalize_text, parse_service_response, read_snapshot_header,
    validate_snapshot,
};
use crate::storage::time::{now_epoch, now_rfc3339};

pub(crate) const SEARCH_SERVICE_SETTING: &str = "search_service";
pub(crate) const SNAPSHOT_DIR_NAME: &str = "search_service";
pub(crate) const SNAPSHOT_FILE_NAME: &str = "snapshot.json";
pub(crate) const ALLOW_REMOTE_ENV: &str = "SHIORI_ALLOW_REMOTE_SEARCH_SERVICE";

fn sync_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct SearchServiceConfig {
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) endpoint: Option<String>,
}

pub(crate) fn snapshot_path(library_root: &Path) -> PathBuf {
    library_root
        .join("derived")
        .join(SNAPSHOT_DIR_NAME)
        .join(SNAPSHOT_FILE_NAME)
}

pub(crate) fn read_config(conn: &rusqlite::Connection) -> Result<SearchServiceConfig, ApiError> {
    let Some(raw) = crate::storage::store::get_setting(conn, SEARCH_SERVICE_SETTING)? else {
        return Ok(SearchServiceConfig::default());
    };
    Ok(serde_json::from_str(&raw).unwrap_or_default())
}

fn invalid_endpoint(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", "endpoint")
        .with_detail("reason", reason)
}

fn remote_service_allowed() -> bool {
    std::env::var(ALLOW_REMOTE_ENV)
        .map(|value| value == "1")
        .unwrap_or(false)
}

fn validate_endpoint(raw: &str) -> Result<String, ApiError> {
    if raw.is_empty() || raw.trim() != raw || raw.chars().any(char::is_control) {
        return Err(invalid_endpoint(
            "invalid_endpoint",
            "endpoint must be an IP:PORT literal address",
        ));
    }
    let address: SocketAddr = raw.parse().map_err(|_| {
        invalid_endpoint(
            "invalid_endpoint",
            "endpoint must be an IP:PORT literal address",
        )
    })?;
    if address.port() == 0 {
        return Err(invalid_endpoint(
            "invalid_endpoint",
            "endpoint port must not be zero",
        ));
    }
    if !address.ip().is_loopback() && !remote_service_allowed() {
        return Err(invalid_endpoint(
            "non_loopback_endpoint",
            format!(
                "refusing non-loopback search service endpoint: set {ALLOW_REMOTE_ENV}=1 only when an equivalent protected transport is in place"
            ),
        ));
    }
    Ok(address.to_string())
}

fn service_address(raw: &str) -> Result<SocketAddr, FallbackReason> {
    let address: SocketAddr = raw.parse().map_err(|_| FallbackReason::InvalidResponse)?;
    if address.port() == 0 {
        return Err(FallbackReason::InvalidResponse);
    }
    if !address.ip().is_loopback() && !remote_service_allowed() {
        return Err(FallbackReason::EndpointNotAllowed);
    }
    Ok(address)
}

pub(crate) fn get(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = get_inner(state, values);
    (result, false)
}

fn get_inner(state: &CoreState, values: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(values, &[], "search_service get params")?;
    let (config, current_generation) = {
        let conn = state.db.lock();
        let config = read_config(&conn)?;
        let generation = crate::storage::store::index_generation(&conn)?;
        (config, generation)
    };
    let path = snapshot_path(state.library.root());
    let snapshot_path_text = path.to_string_lossy().into_owned();
    let exists = fs::metadata(&path).is_ok();
    let mut status = SearchServiceStatus {
        enabled: config.enabled,
        endpoint: config.endpoint,
        snapshot_path: snapshot_path_text,
        snapshot_exists: exists,
        snapshot_valid: false,
        snapshot_library_id: None,
        snapshot_index_generation: None,
        snapshot_generated_at: None,
        snapshot_sha256: None,
        snapshot_document_count: 0,
        current_index_generation: current_generation,
        snapshot_in_sync: false,
    };
    if exists && let Ok((snapshot, bytes)) = load_snapshot_with_bytes(&path) {
        status.snapshot_valid = true;
        status.snapshot_library_id = Some(snapshot.library_id.clone());
        status.snapshot_index_generation = Some(snapshot.index_generation);
        status.snapshot_generated_at = Some(snapshot.generated_at.clone());
        status.snapshot_sha256 = Some(sha256_hex(&bytes));
        status.snapshot_document_count = snapshot.documents.len() as u64;
        status.snapshot_in_sync = snapshot.library_id == state.library_id()
            && snapshot.index_generation == current_generation;
    }
    serde_json::to_value(&status)
        .map_err(|error| crate::storage::db::internal_error("status encode", error))
}

pub(crate) fn set(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match set_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn set_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.search_service.set";
    crate::process::params::check_known_keys(
        values,
        &["enabled", "endpoint"],
        "search_service set params",
    )?;
    let parsed: SearchServiceSetParams = crate::process::params::deserialize(values)?;
    let endpoint = match &parsed.endpoint {
        Some(endpoint) => Some(validate_endpoint(endpoint)?),
        None => None,
    };
    if parsed.enabled && endpoint.is_none() {
        return Err(invalid_endpoint(
            "endpoint_required",
            "endpoint is required when the search service is enabled",
        ));
    }
    let next = SearchServiceConfig {
        enabled: parsed.enabled,
        endpoint,
    };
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
    let previous = read_config(&tx)?;
    let changed = previous != next;
    if changed {
        let stored = serde_json::to_string(&next).map_err(|error| {
            crate::storage::db::internal_error("search service config encode", error)
        })?;
        crate::storage::store::set_setting(&tx, SEARCH_SERVICE_SETTING, &stored)?;
        let detail = json!({
            "enabled": next.enabled,
            "endpoint": next.endpoint,
            "previous": {
                "enabled": previous.enabled,
                "endpoint": previous.endpoint,
            },
            "changed": true,
        });
        crate::storage::store::insert_event(&tx, "search_service.changed", &now_text, &detail)
            .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
        crate::storage::store::insert_audit(
            &tx,
            &auth.audit_record(
                &now_text,
                request_id,
                METHOD,
                Some("search_service:config"),
                "ok",
                None,
                detail,
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    }
    let result = SearchServiceSetResult {
        enabled: next.enabled,
        endpoint: next.endpoint,
        changed,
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
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(value)
}

struct SyncOutcome {
    library_id: String,
    index_generation: u64,
    document_count: u64,
    snapshot_sha256: String,
    generated_at: String,
    snapshot_path: String,
}

fn snapshot_limit_error(reason: &str, limit: u64, actual: u64) -> ApiError {
    ApiError::new(
        ErrorCode::InvalidRequest,
        "library exceeds the search service snapshot limits",
    )
    .with_detail("reason", reason)
    .with_detail("limit", limit)
    .with_detail("actual", actual)
}

pub(crate) fn enforce_snapshot_limits(
    document_count: usize,
    byte_len: usize,
) -> Result<(), ApiError> {
    if document_count > MAX_SNAPSHOT_DOCUMENTS {
        return Err(snapshot_limit_error(
            "snapshot_documents_exceeded",
            MAX_SNAPSHOT_DOCUMENTS as u64,
            document_count as u64,
        ));
    }
    if byte_len as u64 > MAX_SNAPSHOT_BYTES {
        return Err(snapshot_limit_error(
            "snapshot_bytes_exceeded",
            MAX_SNAPSHOT_BYTES,
            byte_len as u64,
        ));
    }
    Ok(())
}

fn build_and_write_snapshot(state: &CoreState) -> Result<SyncOutcome, ApiError> {
    // Content profiles/units may be lazily rebuilt after restore; repair them
    // outside any database lock before constructing derived search documents.
    crate::content::repair_missing_content_for_read(state)?;
    let (library_id, index_generation, documents) = {
        let conn = state.db.lock();
        let snapshot = crate::search::load_snapshot(&conn)?;
        let documents = crate::search::snapshot_documents_from_snapshot(&snapshot);
        (
            state.library_id().to_string(),
            snapshot.index_generation,
            documents,
        )
    };
    enforce_snapshot_limits(documents.len(), 0)?;
    let generated_at = now_rfc3339();
    let file = SnapshotFile {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        library_id: library_id.clone(),
        index_generation,
        generated_at: generated_at.clone(),
        documents,
    };
    validate_snapshot(&file).map_err(|_| {
        ApiError::new(
            ErrorCode::Internal,
            "failed to build a valid search service snapshot",
        )
    })?;
    let document_count = file.documents.len() as u64;
    let bytes = serde_json::to_vec(&file)
        .map_err(|error| crate::storage::db::internal_error("snapshot encode", error))?;
    enforce_snapshot_limits(file.documents.len(), bytes.len())?;
    let path = snapshot_path(state.library.root());
    if let Some(parent) = path.parent() {
        crate::storage::fsutil::ensure_private_dir(parent).map_err(|error| {
            ApiError::new(
                ErrorCode::Internal,
                format!("failed to prepare search snapshot directory: {error}"),
            )
        })?;
    }
    crate::storage::fsutil::write_atomic_private(&path, &bytes)
        .map_err(|error| crate::storage::db::internal_error("snapshot write", error))?;
    let snapshot_sha256 = sha256_hex(&bytes);
    cache_snapshot_digest(
        &path,
        &library_id,
        index_generation,
        snapshot_sha256.clone(),
    );
    Ok(SyncOutcome {
        library_id,
        index_generation,
        document_count,
        snapshot_sha256,
        generated_at,
        snapshot_path: path.to_string_lossy().into_owned(),
    })
}

pub(crate) fn sync(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match sync_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn sync_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.search_service.sync";
    crate::process::params::check_known_keys(values, &[], "search_service sync params")?;
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    if let Some(key) = idempotency_key {
        let conn = state.db.lock();
        if let Some(replayed) =
            crate::storage::store::check_idempotency(&conn, &principal, METHOD, key, &hash, now)?
        {
            return Ok(replayed);
        }
    }
    let _guard = sync_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(key) = idempotency_key {
        let conn = state.db.lock();
        if let Some(replayed) =
            crate::storage::store::check_idempotency(&conn, &principal, METHOD, key, &hash, now)?
        {
            return Ok(replayed);
        }
    }
    {
        let conn = state.db.lock();
        let config = read_config(&conn)?;
        if config.enabled {
            let Some(endpoint) = config.endpoint.as_deref() else {
                return Err(invalid_endpoint(
                    "endpoint_required",
                    "endpoint is required when the search service is enabled",
                ));
            };
            validate_endpoint(endpoint)?;
        }
    }
    let outcome = build_and_write_snapshot(state)?;
    let result = SearchServiceSyncResult {
        library_id: outcome.library_id.clone(),
        index_generation: outcome.index_generation,
        document_count: outcome.document_count,
        snapshot_sha256: outcome.snapshot_sha256.clone(),
        generated_at: outcome.generated_at.clone(),
        snapshot_path: outcome.snapshot_path.clone(),
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    let detail = json!({
        "library_id": outcome.library_id,
        "index_generation": outcome.index_generation,
        "document_count": outcome.document_count,
        "snapshot_sha256": outcome.snapshot_sha256,
        "generated_at": outcome.generated_at,
        "snapshot_path": outcome.snapshot_path,
    });
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some("search_service:snapshot"),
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
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(value)
}

// ---------------------------------------------------------------------------
// Query path: ensure snapshot, call service, retry once on stale
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FallbackReason {
    Unavailable,
    Timeout,
    ProtocolError,
    ResponseTooLarge,
    InvalidResponse,
    SnapshotSyncFailed,
    SnapshotStale,
    SnapshotUnavailable,
    GenerationChanged,
    ServiceRejected,
    Truncated,
    ReviewMismatch,
    EndpointNotAllowed,
}

impl FallbackReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            FallbackReason::Unavailable => "unavailable",
            FallbackReason::Timeout => "timeout",
            FallbackReason::ProtocolError => "protocol_error",
            FallbackReason::ResponseTooLarge => "response_too_large",
            FallbackReason::InvalidResponse => "invalid_response",
            FallbackReason::SnapshotSyncFailed => "snapshot_sync_failed",
            FallbackReason::SnapshotStale => "snapshot_stale",
            FallbackReason::SnapshotUnavailable => "snapshot_unavailable",
            FallbackReason::GenerationChanged => "generation_changed",
            FallbackReason::ServiceRejected => "service_rejected",
            FallbackReason::Truncated => "truncated",
            FallbackReason::ReviewMismatch => "review_mismatch",
            FallbackReason::EndpointNotAllowed => "endpoint_not_allowed",
        }
    }
}

pub(crate) struct ServiceUsed {
    pub(crate) index_generation: u64,
    pub(crate) snapshot_sha256: String,
    pub(crate) response: SearchServiceSuccessResponse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncForQueryError {
    Failed,
    GenerationChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallError {
    Unavailable,
    Timeout,
    ResponseTooLarge,
    ProtocolError,
    InvalidResponse,
    SnapshotStale,
    SnapshotUnavailable,
    ServiceRejected,
}

impl CallError {
    fn fallback_reason(self) -> FallbackReason {
        match self {
            CallError::Unavailable => FallbackReason::Unavailable,
            CallError::Timeout => FallbackReason::Timeout,
            CallError::ResponseTooLarge => FallbackReason::ResponseTooLarge,
            CallError::ProtocolError => FallbackReason::ProtocolError,
            CallError::InvalidResponse => FallbackReason::InvalidResponse,
            CallError::SnapshotStale => FallbackReason::SnapshotStale,
            CallError::SnapshotUnavailable => FallbackReason::SnapshotUnavailable,
            CallError::ServiceRejected => FallbackReason::ServiceRejected,
        }
    }
}

fn sync_snapshot_for_query(
    state: &CoreState,
    expected_generation: u64,
    library_id: &str,
) -> Result<String, SyncForQueryError> {
    let _guard = sync_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let outcome = build_and_write_snapshot(state).map_err(|_| SyncForQueryError::Failed)?;
    if outcome.library_id != library_id || outcome.index_generation != expected_generation {
        return Err(SyncForQueryError::GenerationChanged);
    }
    Ok(outcome.snapshot_sha256)
}

#[derive(Clone)]
struct SnapshotDigestEntry {
    library_id: String,
    index_generation: u64,
    fingerprint: FileFingerprint,
    sha256: String,
}

fn digest_cache() -> &'static Mutex<HashMap<PathBuf, SnapshotDigestEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, SnapshotDigestEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_snapshot_digest(path: &Path, library_id: &str, generation: u64, sha256: String) {
    let Ok(fingerprint) = file_fingerprint(path) else {
        return;
    };
    let mut cache = digest_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.insert(
        path.to_path_buf(),
        SnapshotDigestEntry {
            library_id: library_id.to_string(),
            index_generation: generation,
            fingerprint,
            sha256,
        },
    );
}

fn cached_snapshot_digest(path: &Path, library_id: &str, generation: u64) -> Option<String> {
    let fingerprint = file_fingerprint(path).ok()?;
    let cache = digest_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.get(path).and_then(|entry| {
        (entry.library_id == library_id
            && entry.index_generation == generation
            && entry.fingerprint == fingerprint)
            .then_some(entry.sha256.clone())
    })
}

fn stream_file_sha256(path: &Path) -> Result<String, ()> {
    use sha2::{Digest, Sha256};
    let mut file = fs::File::open(path).map_err(|_| ())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|_| ())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn read_snapshot_digest_stable(path: &Path) -> Result<(String, FileFingerprint), ()> {
    for _ in 0..16 {
        let before = file_fingerprint(path).map_err(|_| ())?;
        let sha = stream_file_sha256(path)?;
        let after = file_fingerprint(path).map_err(|_| ())?;
        if before == after {
            return Ok((sha, after));
        }
    }
    Err(())
}

fn snapshot_digest_for_query(path: &Path, library_id: &str, generation: u64) -> Result<String, ()> {
    if let Some(sha) = cached_snapshot_digest(path, library_id, generation) {
        return Ok(sha);
    }
    let (sha, fingerprint) = read_snapshot_digest_stable(path)?;
    let mut cache = digest_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.insert(
        path.to_path_buf(),
        SnapshotDigestEntry {
            library_id: library_id.to_string(),
            index_generation: generation,
            fingerprint,
            sha256: sha.clone(),
        },
    );
    Ok(sha)
}

fn snapshot_matches(path: &Path, library_id: &str, generation: u64) -> bool {
    match read_snapshot_header(path) {
        Ok(header) => {
            header.schema_version == SNAPSHOT_SCHEMA_VERSION
                && header.library_id == library_id
                && header.index_generation == generation
        }
        Err(_) => false,
    }
}

fn probe_service(address: SocketAddr) -> Result<(), CallError> {
    TcpStream::connect_timeout(&address, CLIENT_CONNECT_TIMEOUT)
        .map(|_| ())
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::TimedOut {
                CallError::Timeout
            } else {
                CallError::Unavailable
            }
        })
}

fn read_response_line(stream: &mut TcpStream, deadline: Instant) -> Result<Vec<u8>, CallError> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(CallError::Timeout);
        }
        if stream.set_read_timeout(Some(remaining)).is_err() {
            return Err(CallError::Unavailable);
        }
        let read = match stream.read(&mut chunk) {
            Ok(0) => return Err(CallError::ProtocolError),
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.kind() == std::io::ErrorKind::TimedOut =>
            {
                return Err(CallError::Timeout);
            }
            Err(_) => return Err(CallError::Unavailable),
        };
        let slice = &chunk[..read];
        if let Some(offset) = slice.iter().position(|byte| *byte == b'\n') {
            if buffer.len() + offset > MAX_SERVICE_RESPONSE_BYTES {
                return Err(CallError::ResponseTooLarge);
            }
            buffer.extend_from_slice(&slice[..offset]);
            if buffer.last() == Some(&b'\r') {
                buffer.pop();
            }
            return Ok(buffer);
        }
        if buffer.len() + read > MAX_SERVICE_RESPONSE_BYTES {
            return Err(CallError::ResponseTooLarge);
        }
        buffer.extend_from_slice(slice);
    }
}

fn request_needles(request: &SearchServiceRequest) -> std::collections::HashSet<String> {
    match &request.query_units {
        Some(units) => units
            .iter()
            .map(|unit| normalize_text(&unit.term))
            .collect(),
        None => request
            .terms
            .iter()
            .map(|term| normalize_text(term))
            .collect(),
    }
}

fn validate_success_response(
    response: &SearchServiceSuccessResponse,
    request: &SearchServiceRequest,
) -> Result<(), CallError> {
    if !response.ok {
        return Err(CallError::InvalidResponse);
    }
    if response.library_id != request.library_id {
        return Err(CallError::InvalidResponse);
    }
    if response.index_generation != request.index_generation {
        return Err(CallError::SnapshotStale);
    }
    let limit = request.limit as usize;
    if response.results.len() > limit {
        return Err(CallError::InvalidResponse);
    }
    if response.total_matched < response.results.len() as u64 {
        return Err(CallError::InvalidResponse);
    }
    if response.truncated {
        if response.results.len() != limit
            || response.total_matched <= response.results.len() as u64
        {
            return Err(CallError::InvalidResponse);
        }
    } else if response.total_matched != response.results.len() as u64 {
        return Err(CallError::InvalidResponse);
    }
    let needles = request_needles(request);
    for row in &response.results {
        if row.asset_id.is_empty()
            || row.version_id.is_empty()
            || row.asset_id.chars().count() > MAX_SERVICE_ID_CHARS
            || row.version_id.chars().count() > MAX_SERVICE_ID_CHARS
            || row.score < 0
            || row.matched_terms.len() > MAX_MATCHED_TERMS
        {
            return Err(CallError::InvalidResponse);
        }
        let mut seen = std::collections::HashSet::new();
        for term in &row.matched_terms {
            if term.is_empty()
                || term.chars().count() > MAX_SERVICE_TERM_CHARS
                || term.chars().any(char::is_control)
                || normalize_text(term) != *term
                || !needles.contains(term)
                || !seen.insert(term.as_str())
            {
                return Err(CallError::InvalidResponse);
            }
        }
    }
    Ok(())
}

fn call_service_once(
    address: SocketAddr,
    request: &SearchServiceRequest,
) -> Result<SearchServiceSuccessResponse, CallError> {
    let deadline = Instant::now() + CLIENT_TOTAL_TIMEOUT;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(CallError::Timeout);
    }
    let connect_timeout = remaining.min(CLIENT_CONNECT_TIMEOUT);
    let mut stream = TcpStream::connect_timeout(&address, connect_timeout).map_err(|error| {
        if error.kind() == std::io::ErrorKind::TimedOut {
            CallError::Timeout
        } else {
            CallError::Unavailable
        }
    })?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(CallError::Timeout);
    }
    let _ = stream.set_write_timeout(Some(remaining));
    let _ = stream.set_read_timeout(Some(remaining));
    let _ = stream.set_nodelay(true);
    let mut frame = serde_json::to_vec(request).map_err(|_| CallError::ProtocolError)?;
    frame.push(b'\n');
    if frame.len() > MAX_SERVICE_REQUEST_BYTES {
        return Err(CallError::ProtocolError);
    }
    if let Err(error) = stream.write_all(&frame).and_then(|()| stream.flush()) {
        return Err(
            if error.kind() == std::io::ErrorKind::WouldBlock
                || error.kind() == std::io::ErrorKind::TimedOut
            {
                CallError::Timeout
            } else {
                CallError::Unavailable
            },
        );
    }
    let line = read_response_line(&mut stream, deadline)?;
    match parse_service_response(&line).map_err(|_| CallError::ProtocolError)? {
        ParsedServiceResponse::Success(response) => {
            validate_success_response(&response, request)?;
            Ok(response)
        }
        ParsedServiceResponse::Error(error) => match error.code.as_str() {
            "snapshot_stale" => Err(CallError::SnapshotStale),
            "snapshot_unavailable" => Err(CallError::SnapshotUnavailable),
            "timeout" => Err(CallError::Timeout),
            "invalid_request" | "request_too_large" | "response_too_large" | "server_busy" => {
                Err(CallError::ServiceRejected)
            }
            _ => Err(CallError::ProtocolError),
        },
    }
}

/// Sends a lexical candidate request to the configured service, syncing the
/// derived snapshot first (or after a stale/unavailable response) once.
/// Connection, deadline and protocol failures degrade to the in-process path.
#[allow(clippy::too_many_arguments)]
pub(crate) fn query_with_sync(
    state: &CoreState,
    config: &SearchServiceConfig,
    expected_generation: u64,
    candidates: Vec<SearchServiceCandidateRef>,
    terms: Vec<String>,
    query_units: Option<Vec<crate::search::search_service::SearchServiceQueryUnit>>,
    literal_filename: Option<String>,
    limit: u32,
) -> Result<ServiceUsed, FallbackReason> {
    let Some(endpoint) = config.endpoint.as_deref() else {
        return Err(FallbackReason::InvalidResponse);
    };
    let address = service_address(endpoint)?;
    if terms.len() > MAX_SERVICE_TERMS
        || query_units
            .as_ref()
            .is_some_and(|units| units.len() > MAX_SERVICE_TERMS)
        || limit == 0
        || limit > MAX_SERVICE_LIMIT
    {
        return Err(FallbackReason::ProtocolError);
    }
    let library_id = state.library_id().to_string();
    let path = snapshot_path(state.library.root());
    let request = SearchServiceRequest {
        library_id: library_id.clone(),
        index_generation: expected_generation,
        terms,
        query_units,
        literal_filename,
        candidate_ids: candidates,
        limit,
    };
    let cached_sha = cached_snapshot_digest(&path, &library_id, expected_generation);
    let matches = cached_sha.is_some() || snapshot_matches(&path, &library_id, expected_generation);
    if matches {
        match call_service_once(address, &request) {
            Ok(response) => {
                let sha = match cached_sha {
                    Some(sha) => sha,
                    None => snapshot_digest_for_query(&path, &library_id, expected_generation)
                        .map_err(|_| FallbackReason::SnapshotSyncFailed)?,
                };
                return Ok(ServiceUsed {
                    index_generation: expected_generation,
                    snapshot_sha256: sha,
                    response,
                });
            }
            Err(CallError::SnapshotStale) | Err(CallError::SnapshotUnavailable) => {}
            Err(error) => return Err(error.fallback_reason()),
        }
    } else if let Err(error) = probe_service(address) {
        // Avoid rebuilding a large snapshot locally when the service is down.
        return Err(error.fallback_reason());
    }
    let sha = match sync_snapshot_for_query(state, expected_generation, &library_id) {
        Ok(sha) => sha,
        Err(SyncForQueryError::GenerationChanged) => {
            return Err(FallbackReason::GenerationChanged);
        }
        Err(SyncForQueryError::Failed) => {
            return Err(FallbackReason::SnapshotSyncFailed);
        }
    };
    match call_service_once(address, &request) {
        Ok(response) => Ok(ServiceUsed {
            index_generation: expected_generation,
            snapshot_sha256: sha,
            response,
        }),
        Err(error) => Err(error.fallback_reason()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_limits_reject_before_write() {
        assert!(enforce_snapshot_limits(1, 1).is_ok());
        let docs = enforce_snapshot_limits(MAX_SNAPSHOT_DOCUMENTS + 1, 0).unwrap_err();
        assert_eq!(docs.details["reason"], "snapshot_documents_exceeded");
        assert_eq!(docs.details["limit"], MAX_SNAPSHOT_DOCUMENTS as u64);
        let bytes = enforce_snapshot_limits(1, MAX_SNAPSHOT_BYTES as usize + 1).unwrap_err();
        assert_eq!(bytes.details["reason"], "snapshot_bytes_exceeded");
        assert_eq!(bytes.details["limit"], MAX_SNAPSHOT_BYTES);
    }

    fn sample_request(limit: u32, terms: Vec<&str>) -> SearchServiceRequest {
        SearchServiceRequest {
            library_id: "lib-1".to_string(),
            index_generation: 5,
            terms: terms.into_iter().map(str::to_string).collect(),
            query_units: None,
            literal_filename: None,
            candidate_ids: Vec::new(),
            limit,
        }
    }

    fn sample_response(
        results: Vec<crate::search::search_service::SearchServiceResultRow>,
        total_matched: u64,
        truncated: bool,
    ) -> SearchServiceSuccessResponse {
        SearchServiceSuccessResponse {
            ok: true,
            library_id: "lib-1".to_string(),
            index_generation: 5,
            results,
            total_matched,
            truncated,
        }
    }

    fn row(
        asset_id: &str,
        terms: Vec<&str>,
    ) -> crate::search::search_service::SearchServiceResultRow {
        crate::search::search_service::SearchServiceResultRow {
            asset_id: asset_id.to_string(),
            version_id: "ver-1".to_string(),
            score: 100,
            matched_terms: terms.into_iter().map(str::to_string).collect(),
        }
    }

    #[test]
    fn response_validation_rejects_inconsistent_and_illegal_fields() {
        let request = sample_request(20, vec!["zephyr"]);
        assert!(
            validate_success_response(
                &sample_response(vec![row("a", vec!["zephyr"])], 1, false),
                &request
            )
            .is_ok()
        );
        // matched_terms: duplicate, control, non-normalized, foreign, too many.
        for bad in [
            vec!["zephyr", "zephyr"],
            vec!["zephyr\n"],
            vec!["ZEPHYR"],
            vec!["other"],
        ] {
            let response = sample_response(vec![row("a", bad)], 1, false);
            assert!(matches!(
                validate_success_response(&response, &request),
                Err(CallError::InvalidResponse)
            ));
        }
        let mut terms: Vec<String> = (0..17).map(|index| format!("t{index}")).collect();
        let many_request = sample_request(20, terms.iter().map(String::as_str).collect());
        let response = sample_response(
            vec![row("a", terms.iter().map(String::as_str).collect())],
            1,
            false,
        );
        assert!(matches!(
            validate_success_response(&response, &many_request),
            Err(CallError::InvalidResponse)
        ));
        terms.truncate(16);
        let response = sample_response(
            vec![row("a", terms.iter().map(String::as_str).collect())],
            1,
            false,
        );
        assert!(validate_success_response(&response, &many_request).is_ok());

        // total_matched and truncated consistency.
        let mismatch = sample_response(vec![row("a", vec!["zephyr"])], 2, false);
        assert!(matches!(
            validate_success_response(&mismatch, &request),
            Err(CallError::InvalidResponse)
        ));
        let inconsistent_truncated = sample_response(vec![row("a", vec!["zephyr"])], 2, true);
        assert!(matches!(
            validate_success_response(&inconsistent_truncated, &request),
            Err(CallError::InvalidResponse)
        ));
        let limit_request = sample_request(2, vec!["zephyr"]);
        let rows: Vec<_> = (0..2)
            .map(|index| row(&format!("a{index}"), vec!["zephyr"]))
            .collect();
        let valid_truncated = sample_response(rows.clone(), 3, true);
        assert!(validate_success_response(&valid_truncated, &limit_request).is_ok());
        let invalid_truncated_total = sample_response(rows, 2, true);
        assert!(matches!(
            validate_success_response(&invalid_truncated_total, &limit_request),
            Err(CallError::InvalidResponse)
        ));
    }

    #[test]
    fn digest_cache_hits_unchanged_and_invalidates_on_change() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("snapshot.json");
        fs::write(&path, b"one").unwrap();
        cache_snapshot_digest(&path, "lib-1", 1, "sha-one".to_string());
        assert_eq!(
            cached_snapshot_digest(&path, "lib-1", 1).as_deref(),
            Some("sha-one")
        );
        assert!(cached_snapshot_digest(&path, "lib-1", 2).is_none());
        assert!(cached_snapshot_digest(&path, "lib-2", 1).is_none());
        fs::write(&path, b"two-longer").unwrap();
        assert!(cached_snapshot_digest(&path, "lib-1", 1).is_none());
        let computed = snapshot_digest_for_query(&path, "lib-1", 1).unwrap();
        assert_eq!(computed.len(), 64);
        assert_eq!(
            cached_snapshot_digest(&path, "lib-1", 1).as_deref(),
            Some(computed.as_str())
        );
        fs::remove_file(&path).unwrap();
        assert!(cached_snapshot_digest(&path, "lib-1", 1).is_none());
    }
}
