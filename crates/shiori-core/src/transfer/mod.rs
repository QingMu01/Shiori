//! Cross-library transfer receipts and self-contained asset packages
//! (`admin.transfer.*`, design §16, contract §8.65).
//!
//! A transfer moves an asset in three recorded steps — export at the source
//! library, import at the target, then finalize — each protected by receipts so
//! an interrupted move can be resumed. Sibling files follow those steps:
//! `preflight`, `export`, `import`, `finalize`; `package_*` build and verify the
//! package, `receipts` stores receipts, `paths` and `manifest` hold path safety
//! and the package format. This file keeps the shared limits and error helpers.

mod export;
mod finalize;
mod import;
mod manifest;
mod package_export;
mod package_verify;
mod paths;
mod preflight;
mod receipts;

use serde_json::Value;
use shiori_api::{ApiError, ErrorCode};

pub(crate) use self::export::export;
pub(crate) use self::finalize::{finalize, status};
pub(crate) use self::import::import;
pub(crate) use self::preflight::preflight;

pub const TRANSFER_PACKAGE_SCHEMA_VERSION: u32 = 1;

const MAX_TRANSFER_ID_CHARS: usize = 128;

const MAX_ID_CHARS: usize = 256;

pub(super) const MAX_PACKAGE_DIR_CHARS: usize = 2048;

pub(super) const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;

pub(super) const MAX_RELATIVE_PATH_CHARS: usize = 1024;

// ---------------------------------------------------------------------------
// Error helpers
// ---------------------------------------------------------------------------
pub(super) fn invalid(field: &str, reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

pub(super) fn conflict(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message).with_detail("reason", reason)
}

pub(super) fn not_found(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::NotFound, message).with_detail("reason", reason)
}

pub(super) fn log_io(context: &'static str, error: impl std::fmt::Display) {
    crate::process::log::error(
        "transfer_io_error",
        &[
            ("context", Value::String(context.to_string())),
            ("detail", Value::String(error.to_string())),
        ],
    );
}

pub(super) fn validate_transfer_id(raw: &str, field: &str) -> Result<String, ApiError> {
    let valid = !raw.is_empty()
        && raw.chars().count() <= MAX_TRANSFER_ID_CHARS
        && raw
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | ':' | '-'));
    if !valid {
        return Err(invalid(
            field,
            "invalid_transfer_id",
            "transfer_id must be 1-128 characters of A-Za-z0-9._:-",
        ));
    }
    Ok(raw.to_string())
}

pub(super) fn validate_id(raw: &str, field: &str) -> Result<String, ApiError> {
    if raw.is_empty() || raw.chars().count() > MAX_ID_CHARS || raw.chars().any(char::is_control) {
        return Err(invalid(
            field,
            "invalid_value",
            format!("{field} must be a non-empty identifier"),
        ));
    }
    Ok(raw.to_string())
}

pub(super) fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
