//! Authoritative asset commands and queries: `assets.get`,
//! `assets.update_metadata`, content replacement, frame structure, lifecycle,
//! placement and version restore.
//!
//! Each command family lives in its own sibling file; `rows` loads the
//! authoritative rows every command starts from, `names` holds the wire-text
//! conversions and `persist` the helpers shared with import. This file keeps the
//! access / stale-version errors and re-exports the entry points
//! (`crate::assets::X`).

pub mod detect;
mod frame_structure;
pub mod frames;
mod get;
mod lifecycle;
mod move_assets;
mod names;
mod persist;
pub mod placement;
mod replace_content;
mod restore_version;
pub mod retention;
mod rows;
mod update_metadata;

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{ApiError, BatchStatus, ErrorCode, MAX_BATCH_ITEMS};

use crate::process::dispatch::AuthContext;

pub(crate) use self::frame_structure::{
    compute_frame_structure_diff, set_frame_structure, version_file_infos,
};
pub(crate) use self::get::{content_read, get};
pub use self::lifecycle::LifecycleOp;
pub(crate) use self::lifecycle::lifecycle_batch;
pub(crate) use self::move_assets::move_assets;
pub use self::names::{
    asset_class_as_str, lifecycle_as_str, origin_as_str, parse_asset_class, parse_lifecycle,
    parse_origin, parse_role, role_as_str,
};
pub use self::persist::{ensure_blob_row, insert_initial_asset, insert_version_row};
pub(crate) use self::replace_content::replace_content;
pub(crate) use self::restore_version::{
    asset_class_for_frame_map, asset_class_for_version, restore_version,
};
pub use self::rows::{AssetRow, VersionRow, load_asset, load_version};
pub(crate) use self::rows::{
    load_active_assets, load_active_current_versions, load_asset_derivation, load_asset_view,
    load_history, load_metadata_view, load_relations,
};
pub(crate) use self::update_metadata::{
    UpdateMetadataPrep, check_relation_targets, process_update_metadata_item, update_metadata,
};

pub fn not_found_error() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "resource not found")
}

pub(crate) fn require_access_asset(
    conn: &Connection,
    auth: &AuthContext,
    asset: &AssetRow,
) -> Result<(), ApiError> {
    let scope = crate::access::AccessScope::load(conn, auth)?;
    if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
        return Err(not_found_error());
    }
    Ok(())
}

pub(crate) fn require_access_placement(
    conn: &Connection,
    auth: &AuthContext,
    placement_path: &str,
) -> Result<(), ApiError> {
    let scope = crate::access::AccessScope::load(conn, auth)?;
    if scope.is_restricted() && !scope.can_access_placement(placement_path) {
        return Err(ApiError::new(
            ErrorCode::OutOfScope,
            "placement is outside the allowed read scope",
        )
        .with_detail("field", "placement.path")
        .with_detail("reason", "placement_out_of_scope")
        .with_detail("placement", placement_path));
    }
    Ok(())
}

pub(crate) fn asset_not_active_error() -> ApiError {
    ApiError::new(ErrorCode::Conflict, "asset is not active")
        .with_detail("reason", "asset_not_active")
}

pub(crate) fn stale_version_error(
    conn: &Connection,
    asset_id: &str,
    current_version_id: &str,
) -> ApiError {
    let version_number: i64 = conn
        .query_row(
            "SELECT version_number FROM asset_versions WHERE version_id = ?1",
            params![current_version_id],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten()
        .unwrap_or(0);
    ApiError::new(ErrorCode::StaleVersion, "asset version changed").with_detail(
        "current",
        json!({
            "asset_id": asset_id,
            "current_version_id": current_version_id,
            "version_number": version_number.max(0),
        }),
    )
}

pub(crate) fn stale_revision_error(
    conn: &Connection,
    asset: &AssetRow,
) -> Result<ApiError, ApiError> {
    let metadata = load_metadata_view(conn, asset)?;
    let metadata_value = serde_json::to_value(&metadata)
        .map_err(|error| crate::storage::db::internal_error("metadata encode", error))?;
    Ok(
        ApiError::new(ErrorCode::StaleRevision, "metadata revision changed").with_detail(
            "current",
            json!({
                "metadata_revision": asset.metadata_revision,
                "metadata": metadata_value,
            }),
        ),
    )
}

pub(crate) fn validate_batch_items(
    values: &Value,
    allowed_keys: &[&str],
    context: &str,
) -> Result<Vec<Value>, ApiError> {
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    for key in object.keys() {
        if !allowed_keys.contains(&key.as_str()) {
            return Err(crate::process::params::unknown_field(key, context));
        }
    }
    let Some(items_value) = object.get("items") else {
        return Err(
            crate::process::params::invalid_params("missing field `items`")
                .with_detail("field", "items")
                .with_detail("reason", "missing_field"),
        );
    };
    let Value::Array(items) = items_value else {
        return Err(
            crate::process::params::invalid_params("items must be an array")
                .with_detail("field", "items")
                .with_detail("reason", "invalid_type"),
        );
    };
    if items.is_empty() {
        return Err(
            crate::process::params::invalid_params("items must not be empty")
                .with_detail("field", "items")
                .with_detail("reason", "empty_batch"),
        );
    }
    if items.len() > MAX_BATCH_ITEMS {
        return Err(
            crate::process::params::invalid_params("batch exceeds maximum item count")
                .with_detail("field", "items")
                .with_detail("reason", "batch_too_large")
                .with_detail("max_items", MAX_BATCH_ITEMS),
        );
    }
    Ok(items.clone())
}

pub(super) fn batch_status(success_count: u32, failure_count: u32) -> BatchStatus {
    if failure_count == 0 {
        BatchStatus::Succeeded
    } else if success_count == 0 {
        BatchStatus::Failed
    } else {
        BatchStatus::Partial
    }
}
