//! Structured `ApiError` builders shared by the Core lifecycle commands and
//! their helpers.

use std::path::Path;

use serde_json::Value;
use shiori_api::{ApiError, ClientError, ErrorCode};

pub(crate) fn internal_error(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Internal, message).with_detail("reason", reason)
}
pub(crate) fn invalid_request(reason: &str, field: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}
pub(crate) fn with_start_details(
    mut error: ApiError,
    library: &Path,
    runtime: &Path,
    log_path: &Path,
) -> ApiError {
    error
        .details
        .entry("library_dir".to_string())
        .or_insert_with(|| Value::String(library.display().to_string()));
    error
        .details
        .entry("runtime_dir".to_string())
        .or_insert_with(|| Value::String(runtime.display().to_string()));
    error
        .details
        .entry("log_path".to_string())
        .or_insert_with(|| Value::String(log_path.display().to_string()));
    error
}
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn attach_restart_details(
    error: ApiError,
    stopped: bool,
    library: &Path,
    runtime: &Path,
    log_path: &Path,
) -> ApiError {
    let mut error = with_start_details(error, library, runtime, log_path);
    error
        .details
        .insert("stopped".to_string(), Value::Bool(stopped));
    error
}
pub(crate) fn result_error_reason<T>(result: &Result<T, ApiError>) -> Option<&str> {
    result
        .as_ref()
        .err()
        .and_then(|error| error.details.get("reason"))
        .and_then(Value::as_str)
}

/// Core's own errors pass through untouched. Only failures below the API
/// (socket, token file, protocol) become `internal`, tagged so the UI can tell
/// "Core is unreachable" from a fault inside Core.
pub(crate) fn transport_error(error: ClientError) -> ApiError {
    match error {
        ClientError::Api(api) => api,
        other => ApiError::new(ErrorCode::Internal, other.to_string())
            .with_detail("reason", "transport_error"),
    }
}
pub(crate) fn worker_error(what: &str, error: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        ErrorCode::Internal,
        format!("failed to spawn the task that would {what}: {error}"),
    )
    .with_detail("reason", "worker_failed")
}
