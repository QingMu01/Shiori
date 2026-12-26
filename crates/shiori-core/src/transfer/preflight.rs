//! `admin.transfer.preflight`: asset, placement and package-directory checks.

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, LifecycleState, Placement, TransferAssetInfo, TransferBlocker,
    TransferPlacementCheck, TransferPreflightParams, TransferPreflightResult,
};

use super::receipts::{ReceiptRow, latest_receipt_for_asset};
use super::validate_id;
use crate::assets::{self, AssetRow};
use crate::process::state::CoreState;

// ---------------------------------------------------------------------------
// Asset snapshot helpers
// ---------------------------------------------------------------------------
fn asset_file_stats(conn: &Connection, version_id: Option<&str>) -> Result<(u64, u64), ApiError> {
    let Some(version_id) = version_id else {
        return Ok((0, 0));
    };
    let row: Option<(i64, i64)> = crate::storage::db::map_db(
        "transfer file stats",
        conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(size_bytes), 0) FROM version_file_refs
             WHERE version_id = ?1",
            params![version_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional(),
    )?;
    let (count, total) = row.unwrap_or((0, 0));
    Ok((count.max(0) as u64, total.max(0) as u64))
}

fn asset_info(conn: &Connection, asset: &AssetRow) -> Result<TransferAssetInfo, ApiError> {
    let (file_count, total_size_bytes) =
        asset_file_stats(conn, asset.current_version_id.as_deref())?;
    Ok(TransferAssetInfo {
        asset_id: asset.asset_id.clone(),
        asset_class: asset.asset_class,
        lifecycle: asset.lifecycle,
        current_version_id: asset.current_version_id.clone(),
        metadata_revision: asset.metadata_revision,
        placement: Placement {
            path: asset.placement_path.clone(),
        },
        file_count,
        total_size_bytes,
        created_at: asset.created_at.clone(),
        updated_at: asset.updated_at.clone(),
    })
}

// ---------------------------------------------------------------------------
// admin.transfer.preflight
// ---------------------------------------------------------------------------
pub(crate) fn preflight(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    match preflight_inner(state, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn preflight_inner(state: &CoreState, values: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["asset_id", "target_library_id", "target_placement"],
        "transfer preflight params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let asset_id = crate::process::params::require_string(
        object.get("asset_id").ok_or_else(|| {
            crate::process::params::invalid_params("missing field `asset_id`")
                .with_detail("field", "asset_id")
                .with_detail("reason", "missing_field")
        })?,
        "asset_id",
        false,
    )?
    .to_string();
    let asset_id = validate_id(&asset_id, "asset_id")?;
    let target_library_id = match object.get("target_library_id") {
        None => None,
        Some(value) => {
            let text = crate::process::params::require_string(value, "target_library_id", false)?;
            Some(validate_id(text, "target_library_id")?)
        }
    };
    let target_placement = match object.get("target_placement") {
        None => None,
        Some(raw) => Some(crate::assets::placement::parse_placement_value(raw)?),
    };
    let _: TransferPreflightParams = crate::process::params::deserialize(values)?;

    let conn = state.db.lock();
    let asset = assets::load_asset(&conn, &asset_id)?;
    let mut blockers: Vec<TransferBlocker> = Vec::new();
    let mut current_version_exists = false;
    let mut asset_info_value: Option<TransferAssetInfo> = None;
    if let Some(row) = &asset {
        if row.lifecycle == LifecycleState::Active && row.current_version_id.is_some() {
            let current = row.current_version_id.as_deref().unwrap_or_default();
            if assets::load_version(&conn, current)?.is_some() {
                current_version_exists = true;
            } else if row.lifecycle == LifecycleState::Active {
                blockers.push(TransferBlocker {
                    code: "asset_missing_current_version".to_string(),
                    message: "asset current version is missing".to_string(),
                    details: Some(json!({ "current_version_id": current })),
                });
            }
        } else if row.lifecycle == LifecycleState::Active && row.current_version_id.is_none() {
            blockers.push(TransferBlocker {
                code: "asset_missing_current_version".to_string(),
                message: "asset has no current version".to_string(),
                details: None,
            });
        }
        if row.lifecycle != LifecycleState::Active {
            blockers.push(TransferBlocker {
                code: "asset_not_active".to_string(),
                message: "asset lifecycle is not active".to_string(),
                details: Some(json!({ "lifecycle": row.lifecycle })),
            });
        }
        asset_info_value = Some(asset_info(&conn, row)?);
    }
    let asset_exists = asset.is_some();
    if !asset_exists {
        blockers.push(TransferBlocker {
            code: "asset_not_found".to_string(),
            message: "asset does not exist in this library".to_string(),
            details: Some(json!({ "asset_id": asset_id })),
        });
    }
    let can_export = asset_exists
        && asset
            .as_ref()
            .is_some_and(|row| row.lifecycle == LifecycleState::Active)
        && current_version_exists;

    let effective_placement_path = target_placement
        .as_ref()
        .map(|placement| placement.path.clone())
        .or_else(|| asset.as_ref().map(|row| row.placement_path.clone()))
        .unwrap_or_else(|| crate::assets::placement::ROOT_PLACEMENT.to_string());
    crate::assets::placement::validate_placement_path(
        &effective_placement_path,
        "target_placement.path",
    )?;
    let owner = crate::assets::placement::find_active_placement_owner(
        &conn,
        &effective_placement_path,
        asset.as_ref().map(|row| row.asset_id.as_str()),
    )?;
    let placement_available = owner.is_none();
    let placement_check = TransferPlacementCheck {
        path: effective_placement_path.clone(),
        available: placement_available,
        current_asset_id: owner.clone(),
    };

    let mut import_blockers = Vec::new();
    if asset_exists {
        import_blockers.push(TransferBlocker {
            code: "asset_id_exists".to_string(),
            message: "asset_id already exists in this library".to_string(),
            details: Some(json!({ "asset_id": asset_id })),
        });
    }
    if !placement_available {
        import_blockers.push(TransferBlocker {
            code: "placement_conflict".to_string(),
            message: "placement is already occupied by an active asset".to_string(),
            details: Some(json!({
                "placement": { "path": effective_placement_path },
                "current_asset_id": owner,
            })),
        });
    }
    let can_import = !asset_exists && placement_available;

    let existing_export_receipt = latest_receipt_for_asset(&conn, &asset_id, "export")?;
    let existing_import_receipt = latest_receipt_for_asset(&conn, &asset_id, "import")?;

    // Source-oriented callers (target_library_id supplied) see export
    // blockers; target-oriented callers see import blockers.
    let relevant_blockers = if target_library_id.is_some() {
        let mut selected = blockers.clone();
        if target_placement.is_some() && !placement_available {
            selected.push(TransferBlocker {
                code: "placement_conflict".to_string(),
                message: "target placement is already occupied by an active asset".to_string(),
                details: Some(json!({
                    "placement": { "path": effective_placement_path },
                    "current_asset_id": owner,
                })),
            });
        }
        selected
    } else {
        import_blockers
    };

    let result = TransferPreflightResult {
        library_id: state.library_id().to_string(),
        asset_id,
        target_library_id,
        asset_exists,
        asset: asset_info_value,
        can_export,
        can_import,
        transferable: can_export,
        blockers: relevant_blockers,
        placement: placement_check,
        existing_export_receipt: existing_export_receipt.as_ref().map(ReceiptRow::view),
        existing_import_receipt: existing_import_receipt.as_ref().map(ReceiptRow::view),
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}
