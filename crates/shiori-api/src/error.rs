//! Stable Core API error codes and error envelope.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Stable error codes defined by docs/contracts/core-api.md.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidRequest,
    Unauthenticated,
    CapabilityRequired,
    OutOfScope,
    NotFound,
    StaleRevision,
    StaleVersion,
    Conflict,
    UnsupportedType,
    RateLimited,
    JobFailed,
    Internal,
}

impl ErrorCode {
    /// Whether retrying the exact same request may succeed later.
    ///
    /// Revisions, versions and conflicts require the caller to re-read state
    /// and reapply its intent, so they are not retryable as-is.
    pub fn retryable(self) -> bool {
        matches!(self, ErrorCode::RateLimited)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::InvalidRequest => "invalid_request",
            ErrorCode::Unauthenticated => "unauthenticated",
            ErrorCode::CapabilityRequired => "capability_required",
            ErrorCode::OutOfScope => "out_of_scope",
            ErrorCode::NotFound => "not_found",
            ErrorCode::StaleRevision => "stale_revision",
            ErrorCode::StaleVersion => "stale_version",
            ErrorCode::Conflict => "conflict",
            ErrorCode::UnsupportedType => "unsupported_type",
            ErrorCode::RateLimited => "rate_limited",
            ErrorCode::JobFailed => "job_failed",
            ErrorCode::Internal => "internal",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured error carried in a Core API error envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    #[serde(default)]
    pub details: BTreeMap<String, Value>,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: code.retryable(),
            details: BTreeMap::new(),
        }
    }

    pub fn with_detail(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.details.insert(key.into(), value.into());
        self
    }

    pub fn with_details(mut self, details: BTreeMap<String, Value>) -> Self {
        self.details = details;
        self
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ApiError {}
