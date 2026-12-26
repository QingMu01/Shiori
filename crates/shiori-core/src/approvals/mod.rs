//! Human approval workflow: policy, request reuse/limits, decisions,
//! bound retries and one-shot execution (contract §8.41).
//!
//! Operations beyond a session's tier or policy threshold must be approved by
//! a human; the AI cannot approve. Sibling files follow the lifecycle:
//! `policy`, `request` / `create` (asking), `admin` / `decide` (human side),
//! `execute` and `retry` (consumption), with `rows`, `snapshot`, `normalize` and
//! `simulate` as shared machinery. This file keeps the action constants and
//! error helpers.

mod admin;
mod create;
mod decide;
mod execute;
mod normalize;
mod policy;
mod request;
mod retry;
mod rows;
mod simulate;
mod snapshot;

use shiori_api::{ApiError, ErrorCode};

pub(crate) use self::admin::{admin_get, admin_list};
pub(crate) use self::create::{capability_approval_error, try_create_or_reuse_tx};
pub(crate) use self::decide::{decide, patch_atomic_restricted_failures, revoke};
pub(crate) use self::execute::{execute, recompute_preview_snapshot};
pub(crate) use self::normalize::{
    normalized_revert_command_params, normalized_revert_item_value,
    normalized_trash_command_params, normalized_update_command_params,
    normalized_update_item_value,
};
pub(crate) use self::policy::{load_policy, policy_get, policy_set};
pub(crate) use self::request::request;
pub(crate) use self::retry::{consume_bound_retry_tx, resolve_retry_tx};
pub(crate) use self::rows::{ApprovalRow, expire_due, expire_due_tx, preview_digest};
pub(crate) use self::simulate::{TrashSimulation, simulate_trash};
pub(crate) use self::snapshot::{
    BoundRetrySpec, attach_restricted_approval_tx, metadata_preview_snapshot,
};

pub(super) const POLICY_SETTING: &str = "approval_policy";

pub(super) const POLICY_UPDATED_SETTING: &str = "approval_policy_updated_at";

pub(super) const DEFAULT_BULK_DELETE_THRESHOLD: u32 = 10;

pub(super) const DEFAULT_APPROVAL_TTL_SECONDS: u64 = 3600;

pub(super) const DEFAULT_RESTRICTED_FIELD_APPROVAL: bool = true;

pub(super) const DEFAULT_MAX_PENDING_PER_SESSION: u32 = 20;

pub(super) const MAX_REASON_CHARS: usize = 512;

pub(crate) const ACTION_SESSION_SET_TIER: &str = "session.set_tier";

pub(crate) const ACTION_RETENTION_PURGE: &str = "admin.retention.purge";

pub(crate) const ACTION_ASSETS_TRASH: &str = "assets.trash";

pub(crate) const ACTION_UPDATE_METADATA: &str = "assets.update_metadata";

pub(crate) const ACTION_REVERT_METADATA: &str = "assets.revert_metadata";

pub(crate) const ACTION_MERGE_METADATA: &str = "assets.merge_metadata";

pub(super) const ALL_ACTIONS: &[&str] = &[
    ACTION_SESSION_SET_TIER,
    ACTION_RETENTION_PURGE,
    ACTION_ASSETS_TRASH,
    ACTION_UPDATE_METADATA,
    ACTION_REVERT_METADATA,
    ACTION_MERGE_METADATA,
];

const EXECUTABLE_ACTIONS: &[&str] = &[ACTION_SESSION_SET_TIER, ACTION_RETENTION_PURGE];

pub(super) fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

pub(super) fn conflict(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message).with_detail("reason", reason)
}

pub(super) fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "resource not found")
}

pub(super) fn is_executable_action(action: &str) -> bool {
    EXECUTABLE_ACTIONS.contains(&action)
}

pub(super) fn is_session_action(action: &str) -> bool {
    action == ACTION_SESSION_SET_TIER
}

pub(super) fn is_admin_only_action(action: &str) -> bool {
    action == ACTION_RETENTION_PURGE
}
