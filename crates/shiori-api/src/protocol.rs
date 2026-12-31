//! Core API wire protocol constants and request/response envelopes.
//!
//! The transport is newline-delimited JSON (one UTF-8 JSON object per line,
//! terminated by `\n`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ApiError;

/// Current protocol version advertised in every envelope.
pub const PROTOCOL_VERSION: &str = "1";

/// Current API contract version advertised in `ServerInfo`.
pub const API_VERSION: &str = "1";

/// Maximum size of one request line, including the terminating newline.
pub const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;

/// Maximum size of one response line, including the terminating newline.
pub const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// Default `max_bytes` for `content.read` and the hard upper bound.
pub const DEFAULT_CONTENT_READ_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_CONTENT_READ_BYTES: u64 = 16 * 1024 * 1024;

/// Default and maximum page sizes for list-like requests.
pub const DEFAULT_SEARCH_LIMIT: u32 = 10;
pub const MAX_SEARCH_LIMIT: u32 = 50;
pub const DEFAULT_EVENTS_LIMIT: u32 = 100;
pub const MAX_EVENTS_LIMIT: u32 = 500;
pub const DEFAULT_EVENTS_WATCH_TIMEOUT_MS: u64 = 5000;
pub const MAX_EVENTS_WATCH_TIMEOUT_MS: u64 = 30000;
pub const DEFAULT_JOBS_LIST_LIMIT: u32 = 50;
pub const MAX_JOBS_LIST_LIMIT: u32 = 200;
pub const DEFAULT_DELIVERIES_LIST_LIMIT: u32 = 50;
pub const MAX_DELIVERIES_LIST_LIMIT: u32 = 200;
pub const DEFAULT_APPROVAL_LIST_LIMIT: u32 = 50;
pub const MAX_APPROVAL_LIST_LIMIT: u32 = 200;
pub const DEFAULT_AUDIT_READ_LIMIT: u32 = 100;
pub const MAX_AUDIT_READ_LIMIT: u32 = 500;
pub const MAX_BATCH_ITEMS: usize = 100;

/// Controlled export limits from contract §8.38–§8.39.
pub const MAX_EXPORT_FRAMES_PER_ITEM: usize = 1024;
pub const MAX_EXPORT_OUTPUTS: usize = 4096;
pub const MAX_EXPORT_OUTPUT_FILE_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_EXPORT_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_RELATIVE_DIR_CHARS: usize = 256;
pub const MAX_RELATIVE_DIR_SEGMENTS: usize = 16;
pub const MAX_RELATIVE_DIR_SEGMENT_CHARS: usize = 64;
pub const EXPORT_MANIFEST_SCHEMA: &str = "shiori-export-manifest-v1";
pub const EXPORT_PROCESSOR_ID: &str = "shiori-export-frames";
pub const EXPORT_PROCESSOR_VERSION: &str = "1";
pub const SAVE_AS_PROCESSOR_ID: &str = "shiori-save-as";
pub const SAVE_AS_PROCESSOR_VERSION: &str = "1";

/// Default approval policy written by schema v14 (used by the approval stage).
pub const DEFAULT_APPROVAL_POLICY_JSON: &str = "{\"bulk_delete_threshold\":10,\"approval_ttl_seconds\":3600,\"restricted_field_approval\":true,\"max_pending_per_session\":20}";

/// Backup manifest schema identifier (contract §8.42).
pub const BACKUP_MANIFEST_SCHEMA: &str = "shiori-backup-manifest-v1";

/// Defaults and bounds for `admin.jobs.diagnose` (contract §8.44).
pub const DEFAULT_DIAGNOSE_STALE_AFTER_SECONDS: u64 = 300;
pub const MIN_DIAGNOSE_STALE_AFTER_SECONDS: u64 = 1;
pub const MAX_DIAGNOSE_STALE_AFTER_SECONDS: u64 = 86_400;
pub const DEFAULT_DIAGNOSE_LIMIT: u32 = 50;
pub const MAX_DIAGNOSE_LIMIT: u32 = 200;

/// Retention windows defined by the contract.
pub const TRASH_RETENTION_SECONDS: u64 = 7 * 24 * 60 * 60;
pub const MIN_TRASH_RETENTION_SECONDS: u64 = 0;
pub const MAX_TRASH_RETENTION_SECONDS: u64 = 365 * 24 * 60 * 60;

/// Session candidate-set limits (contract §8.47).
pub const MAX_CANDIDATE_SETS_PER_OWNER: u32 = 16;
pub const MIN_CANDIDATE_CAPACITY: u32 = 1;
pub const MAX_CANDIDATE_CAPACITY: u32 = 200;
pub const DEFAULT_CANDIDATE_CAPACITY: u32 = 200;
pub const MIN_CANDIDATE_TTL_SECONDS: u64 = 60;
pub const MAX_CANDIDATE_TTL_SECONDS: u64 = 604800;
pub const DEFAULT_CANDIDATE_TTL_SECONDS: u64 = 86400;
pub const MAX_CANDIDATE_NAME_CHARS: usize = 120;

/// Defaults and bounds for `admin.trash.list` (contract §8.45).
pub const DEFAULT_TRASH_LIST_LIMIT: u32 = 50;
pub const MAX_TRASH_LIST_LIMIT: u32 = 100;
pub const IDEMPOTENCY_RETENTION_SECONDS: u64 = 24 * 60 * 60;
pub const IMPORT_DRAFT_RETENTION_SECONDS: u64 = 60 * 60;
pub const DEFAULT_SESSION_TTL_SECONDS: u64 = 24 * 60 * 60;
pub const MIN_SESSION_TTL_SECONDS: u64 = 60;
pub const MAX_SESSION_TTL_SECONDS: u64 = 30 * 24 * 60 * 60;

/// Controlled upload-session limits from contract §8.36.
pub const DEFAULT_UPLOAD_SESSION_TTL_SECONDS: u64 = 60 * 60;
pub const MIN_UPLOAD_SESSION_TTL_SECONDS: u64 = 60;
pub const MAX_UPLOAD_SESSION_TTL_SECONDS: u64 = 24 * 60 * 60;
pub const MAX_UPLOAD_CHUNK_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_UPLOAD_FILE_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_UPLOAD_FILES_PER_SESSION: usize = 256;
pub const MAX_UPLOAD_SESSION_BYTES: u64 = 512 * 1024 * 1024;

/// Preview layout limits shared by `previews.get` and draft preview options.
pub const MIN_PREVIEW_COLUMNS: u32 = 1;
pub const MAX_PREVIEW_COLUMNS: u32 = 16;

/// Empty parameter/result object serialized as `{}`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmptyParams {}

fn default_protocol_version() -> String {
    PROTOCOL_VERSION.to_string()
}

fn default_params() -> Value {
    Value::Object(serde_json::Map::new())
}

/// Request envelope. `token` carries either a session token on the data
/// channel or the admin token on the admin channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiRequest {
    #[serde(default = "default_protocol_version")]
    pub protocol_version: String,
    pub id: String,
    pub method: String,
    #[serde(default = "default_params")]
    pub params: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

impl ApiRequest {
    pub fn new(
        id: impl Into<String>,
        method: impl Into<String>,
        params: Value,
        token: Option<String>,
    ) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION.to_string(),
            id: id.into(),
            method: method.into(),
            params,
            token,
            idempotency_key: None,
        }
    }

    pub fn with_idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }
}

/// Response envelope. On success `result` is present and `error` is absent; on
/// failure `error` is present and `result` is absent. `id` echoes the request
/// id, or is `null` if the request could not be parsed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiResponse {
    #[serde(default = "default_protocol_version")]
    pub protocol_version: String,
    pub id: Option<String>,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
}

impl ApiResponse {
    pub fn success(id: Option<String>, result: Value) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION.to_string(),
            id,
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn failure(id: Option<String>, error: ApiError) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION.to_string(),
            id,
            ok: false,
            result: None,
            error: Some(error),
        }
    }

    /// Convert into the result value or the structured error.
    pub fn into_result(self) -> Result<Value, ApiError> {
        if self.ok {
            self.result.ok_or_else(|| {
                ApiError::new(
                    crate::error::ErrorCode::Internal,
                    "success response is missing result",
                )
            })
        } else {
            Err(self.error.unwrap_or_else(|| {
                ApiError::new(
                    crate::error::ErrorCode::Internal,
                    "error response is missing error",
                )
            }))
        }
    }
}
