//! `assets.trash` / `assets.restore` batch processing.

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS, LifecycleBatchResult, LifecycleInfo,
    LifecycleItemResult, LifecycleItemStatus, LifecycleState, Placement,
};

use super::rows::load_asset;
use super::{
    batch_status, not_found_error, require_access_asset, require_access_placement,
    stale_version_error, validate_batch_items,
};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{format_epoch, now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// assets.trash / assets.restore
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleOp {
    Trash,
    Restore,
}

pub(crate) fn lifecycle_batch(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
    op: LifecycleOp,
) -> (Result<Value, ApiError>, bool) {
    match lifecycle_batch_inner(state, auth, values, idempotency_key, request_id, op) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

struct LifecyclePrep {
    asset_id: String,
    expected_version: Option<String>,
    placement: Result<Option<Placement>, ApiError>,
}

fn lifecycle_batch_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
    op: LifecycleOp,
) -> Result<Value, ApiError> {
    let method = match op {
        LifecycleOp::Trash => "assets.trash",
        LifecycleOp::Restore => "assets.restore",
    };
    let (dry_run, approval_id, items) = parse_lifecycle_params(values, method, op)?;
    if approval_id.is_some() {
        let _ = crate::approvals::expire_due(state)?;
    }
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    let is_data = matches!(auth, AuthContext::Session(_));
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if !dry_run
        && let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, method, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        return Ok(replayed);
    }

    let normalized_params = if op == LifecycleOp::Trash {
        crate::approvals::normalized_trash_command_params(values)?
    } else {
        json!({ "items": [] })
    };
    let need_simulation = op == LifecycleOp::Trash && (approval_id.is_some() || is_data);
    let simulation = if need_simulation {
        Some(simulate_trash_preps(&tx, &items)?)
    } else {
        None
    };
    let policy = if op == LifecycleOp::Trash && is_data {
        Some(crate::approvals::load_policy(&tx)?)
    } else {
        None
    };
    let mut approval_row = None;
    if let Some(approval_id) = &approval_id {
        let simulation = simulation
            .as_ref()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "trash simulation unavailable"))?;
        approval_row = Some(crate::approvals::resolve_retry_tx(
            &tx,
            auth,
            crate::approvals::ACTION_ASSETS_TRASH,
            approval_id,
            &normalized_params,
            Some(&simulation.preview_snapshot),
            now,
            &now_text,
        )?);
    }
    if op == LifecycleOp::Trash && is_data && !dry_run && approval_row.is_none() {
        let simulation = simulation
            .as_ref()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "trash simulation unavailable"))?;
        let policy = policy
            .as_ref()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "approval policy unavailable"))?;
        if simulation.planned_changes > policy.bulk_delete_threshold {
            let attachment = crate::approvals::try_create_or_reuse_tx(
                &tx,
                auth,
                crate::approvals::ACTION_ASSETS_TRASH,
                None,
                &normalized_params,
                &simulation.preview_snapshot,
                request_id,
                now,
                &now_text,
            );
            let digest = crate::approvals::preview_digest(
                crate::approvals::ACTION_ASSETS_TRASH,
                &simulation.preview_snapshot,
            )?;
            let mut error = ApiError::new(
                ErrorCode::OutOfScope,
                "approval is required for bulk deletion",
            )
            .with_detail("reason", "approval_required")
            .with_detail("policy", "bulk_delete_threshold")
            .with_detail("threshold", policy.bulk_delete_threshold)
            .with_detail("planned_changes", simulation.planned_changes)
            .with_detail("preview_digest", digest);
            attachment.augment_error(&mut error);
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            drop(conn);
            return Err(error);
        }
    }

    let approval_id_text = approval_row.as_ref().map(|row| row.approval_id.as_str());
    let mut results = Vec::with_capacity(items.len());
    let mut success_count = 0u32;
    let mut failure_count = 0u32;
    let mut any_changed = false;
    for item in &items {
        let result = process_lifecycle_item(
            &tx,
            auth,
            item,
            op,
            dry_run,
            now,
            &now_text,
            request_id,
            &mut any_changed,
            approval_id_text,
        )?;
        if result.ok {
            success_count += 1;
        } else {
            failure_count += 1;
        }
        results.push(result);
    }
    let mut result = LifecycleBatchResult {
        dry_run,
        items: results,
        success_count,
        failure_count,
        status: batch_status(success_count, failure_count),
        approval_required: None,
        approval_action: None,
        policy: None,
        threshold: None,
        planned_changes: None,
        preview_digest: None,
    };
    if dry_run && op == LifecycleOp::Trash && is_data {
        let simulation = simulation
            .as_ref()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "trash simulation unavailable"))?;
        let policy = policy
            .as_ref()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "approval policy unavailable"))?;
        if simulation.planned_changes > policy.bulk_delete_threshold {
            result.approval_required = Some(true);
            result.approval_action = Some(crate::approvals::ACTION_ASSETS_TRASH.to_string());
            result.policy = Some("bulk_delete_threshold".to_string());
            result.threshold = Some(policy.bulk_delete_threshold);
            result.planned_changes = Some(simulation.planned_changes);
            result.preview_digest = Some(crate::approvals::preview_digest(
                crate::approvals::ACTION_ASSETS_TRASH,
                &simulation.preview_snapshot,
            )?);
        }
    }
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;

    if !dry_run {
        if any_changed || idempotency_key.is_some() || approval_row.is_some() {
            if any_changed {
                crate::storage::store::bump_index_generation(&tx)?;
            }
            if let Some(row) = &approval_row {
                crate::approvals::consume_bound_retry_tx(
                    &tx,
                    row,
                    &value,
                    batch_status(success_count, failure_count),
                    success_count,
                    failure_count,
                    &now_text,
                    Some(&auth.event_actor()),
                )?;
            }
            if let Some(key) = idempotency_key {
                crate::storage::store::record_idempotency(
                    &tx,
                    &principal,
                    method,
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
        } else {
            drop(tx);
        }
    } else {
        drop(tx);
    }
    Ok(value)
}

fn simulate_trash_preps(
    conn: &Connection,
    items: &[LifecyclePrep],
) -> Result<crate::approvals::TrashSimulation, ApiError> {
    let tuples: Vec<(String, Option<String>, bool)> = items
        .iter()
        .map(|item| {
            (
                item.asset_id.clone(),
                item.expected_version.clone(),
                item.placement.is_ok(),
            )
        })
        .collect();
    crate::approvals::simulate_trash(conn, &tuples)
}

fn parse_lifecycle_params(
    values: &Value,
    method: &str,
    op: LifecycleOp,
) -> Result<(bool, Option<String>, Vec<LifecyclePrep>), ApiError> {
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    for key in object.keys() {
        if !matches!(key.as_str(), "dry_run" | "items" | "approval_id") {
            return Err(crate::process::params::unknown_field(
                key,
                &format!("{method} params"),
            ));
        }
    }
    let dry_run = crate::process::params::optional_bool(object, "dry_run")?.unwrap_or(false);
    let approval_id = match object.get("approval_id") {
        None => None,
        Some(_) if op == LifecycleOp::Restore => {
            return Err(crate::process::params::invalid_params(
                "approval_id is not allowed for assets.restore",
            )
            .with_detail("field", "approval_id")
            .with_detail("reason", "field_not_allowed"));
        }
        Some(value) => {
            let Some(text) = value.as_str() else {
                return Err(
                    crate::process::params::invalid_params("approval_id must be a string")
                        .with_detail("field", "approval_id")
                        .with_detail("reason", "invalid_type"),
                );
            };
            if text.is_empty() {
                return Err(crate::process::params::invalid_params(
                    "approval_id must not be empty",
                )
                .with_detail("field", "approval_id")
                .with_detail("reason", "invalid_value"));
            }
            if dry_run {
                return Err(crate::process::params::invalid_params(
                    "approval_id is not allowed with dry_run",
                )
                .with_detail("field", "approval_id")
                .with_detail("reason", "not_allowed_with_dry_run"));
            }
            Some(text.to_string())
        }
    };
    let raw_items = validate_batch_items(
        values,
        &["dry_run", "items", "approval_id"],
        &format!("{method} params"),
    )?;
    let mut items = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        let Some(item) = raw.as_object() else {
            return Err(
                crate::process::params::invalid_params("item must be an object")
                    .with_detail("field", "items")
                    .with_detail("reason", "invalid_type"),
            );
        };
        for key in item.keys() {
            if !matches!(key.as_str(), "asset_id" | "expected_version" | "placement") {
                return Err(crate::process::params::unknown_field(
                    key,
                    &format!("{method} item"),
                ));
            }
        }
        let asset_id_value = item.get("asset_id").ok_or_else(|| {
            crate::process::params::invalid_params("missing field `asset_id`")
                .with_detail("field", "asset_id")
                .with_detail("reason", "missing_field")
        })?;
        let asset_id =
            crate::process::params::require_string(asset_id_value, "asset_id", false)?.to_string();
        let expected_version = match item.get("expected_version") {
            None => None,
            Some(value) => Some(
                crate::process::params::require_string(value, "expected_version", false)?
                    .to_string(),
            ),
        };
        let placement = match item.get("placement") {
            None => Ok(None),
            Some(_) if op == LifecycleOp::Trash => Err(crate::process::params::invalid_params(
                "placement is not allowed for assets.trash",
            )
            .with_detail("field", "placement")
            .with_detail("reason", "field_not_allowed")),
            Some(raw_placement) => {
                crate::assets::placement::parse_placement_value(raw_placement).map(Some)
            }
        };
        items.push(LifecyclePrep {
            asset_id,
            expected_version,
            placement,
        });
    }
    Ok((dry_run, approval_id, items))
}

#[allow(clippy::too_many_arguments)]
fn process_lifecycle_item(
    conn: &Connection,
    auth: &AuthContext,
    item: &LifecyclePrep,
    op: LifecycleOp,
    dry_run: bool,
    now: i64,
    now_text: &str,
    request_id: &str,
    any_changed: &mut bool,
    approval_id: Option<&str>,
) -> Result<LifecycleItemResult, ApiError> {
    let failed = |error: ApiError| LifecycleItemResult {
        asset_id: item.asset_id.clone(),
        ok: false,
        error: Some(error),
        applied: false,
        changed: false,
        status: LifecycleItemStatus::Failed,
        lifecycle: None,
        purge_after: None,
        placement: None,
    };
    let placement_override = match &item.placement {
        Ok(placement) => placement.clone(),
        Err(error) => return Ok(failed(error.clone())),
    };
    let Some(asset) = load_asset(conn, &item.asset_id)? else {
        return Ok(failed(not_found_error()));
    };
    if let Err(error) = require_access_asset(conn, auth, &asset) {
        return Ok(failed(error));
    }
    if asset.lifecycle == LifecycleState::Purged {
        return Ok(failed(
            not_found_error().with_detail("reason", "asset_purged"),
        ));
    }
    if op == LifecycleOp::Restore
        && let Some(placement) = &placement_override
        && let Err(error) = require_access_placement(conn, auth, &placement.path)
    {
        return Ok(failed(error));
    }
    if let Some(expected_version) = &item.expected_version {
        let current = asset.current_version_id.as_deref().unwrap_or("");
        if expected_version != current {
            return Ok(failed(stale_version_error(conn, &asset.asset_id, current)));
        }
    }

    match op {
        LifecycleOp::Trash => {
            if asset.lifecycle == LifecycleState::Trashed {
                return Ok(LifecycleItemResult {
                    asset_id: item.asset_id.clone(),
                    ok: true,
                    error: None,
                    applied: false,
                    changed: false,
                    status: LifecycleItemStatus::Unchanged,
                    lifecycle: Some(asset.lifecycle_info()),
                    purge_after: asset.purge_after.clone(),
                    placement: None,
                });
            }
            let retention = crate::assets::retention::retention_seconds(conn)?;
            let purge_epoch = now.saturating_add(retention as i64);
            let purge_after = format_epoch(purge_epoch);
            if dry_run {
                crate::storage::db::map_db(
                    "asset dry run trash update",
                    conn.execute(
                        "UPDATE assets
                         SET lifecycle = 'trashed', trashed_at = ?1, trashed_at_epoch = ?2,
                             purge_after = ?3, purge_after_epoch = ?4, updated_at = ?1
                         WHERE asset_id = ?5",
                        params![now_text, now, purge_after, purge_epoch, item.asset_id],
                    ),
                )?;
                return Ok(LifecycleItemResult {
                    asset_id: item.asset_id.clone(),
                    ok: true,
                    error: None,
                    applied: false,
                    changed: true,
                    status: LifecycleItemStatus::WouldTrash,
                    lifecycle: Some(asset.lifecycle_info()),
                    purge_after: Some(purge_after),
                    placement: None,
                });
            }
            crate::storage::db::map_db(
                "asset trash update",
                conn.execute(
                    "UPDATE assets
                     SET lifecycle = 'trashed', trashed_at = ?1, trashed_at_epoch = ?2,
                         purge_after = ?3, purge_after_epoch = ?4, updated_at = ?1
                     WHERE asset_id = ?5",
                    params![now_text, now, purge_after, purge_epoch, item.asset_id],
                ),
            )?;
            let resource = format!("asset:{}", item.asset_id);
            let mut audit_detail = json!({ "lifecycle": "trashed", "purge_after": purge_after });
            if let Some(approval_id) = approval_id
                && let Some(object) = audit_detail.as_object_mut()
            {
                object.insert(
                    "approval_id".to_string(),
                    Value::String(approval_id.to_string()),
                );
            }
            crate::storage::store::insert_audit(
                conn,
                &auth.audit_record(
                    now_text,
                    request_id,
                    "assets.trash",
                    Some(&resource),
                    "ok",
                    None,
                    audit_detail,
                ),
            )
            .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
            crate::storage::store::insert_outbox(
                conn,
                "derived.lifecycle_stats",
                &json!({ "asset_id": item.asset_id, "lifecycle": "trashed" }),
                now_text,
            )
            .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
            crate::storage::store::insert_event(
                conn,
                "asset.trashed",
                now_text,
                &json!({
                    "asset_id": item.asset_id,
                    "trashed_at": now_text,
                    "purge_after": purge_after,
                    "actor": auth.event_actor(),
                }),
            )
            .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
            *any_changed = true;
            Ok(LifecycleItemResult {
                asset_id: item.asset_id.clone(),
                ok: true,
                error: None,
                applied: true,
                changed: true,
                status: LifecycleItemStatus::Trashed,
                lifecycle: Some(LifecycleInfo {
                    status: LifecycleState::Trashed,
                    trashed_at: Some(now_text.to_string()),
                    purge_after: Some(purge_after.clone()),
                }),
                purge_after: Some(purge_after),
                placement: None,
            })
        }
        LifecycleOp::Restore => {
            let current_placement = Placement {
                path: asset.placement_path.clone(),
            };
            if asset.lifecycle == LifecycleState::Active {
                return Ok(LifecycleItemResult {
                    asset_id: item.asset_id.clone(),
                    ok: true,
                    error: None,
                    applied: false,
                    changed: false,
                    status: LifecycleItemStatus::Unchanged,
                    lifecycle: Some(asset.lifecycle_info()),
                    purge_after: None,
                    placement: Some(current_placement),
                });
            }
            let target_placement = placement_override.unwrap_or(current_placement);
            if !crate::assets::placement::is_root(&target_placement.path) {
                let owner = crate::assets::placement::find_active_placement_owner(
                    conn,
                    &target_placement.path,
                    Some(&asset.asset_id),
                )?;
                if let Some(owner) = owner {
                    return Ok(failed(crate::assets::placement::placement_conflict_error(
                        &owner,
                        &target_placement.path,
                    )));
                }
            }
            if dry_run {
                crate::storage::db::map_db(
                    "asset dry run restore update",
                    conn.execute(
                        "UPDATE assets
                         SET lifecycle = 'active', trashed_at = NULL, trashed_at_epoch = NULL,
                             purge_after = NULL, purge_after_epoch = NULL, placement_path = ?1,
                             updated_at = ?2
                         WHERE asset_id = ?3",
                        params![target_placement.path, now_text, item.asset_id],
                    ),
                )?;
                return Ok(LifecycleItemResult {
                    asset_id: item.asset_id.clone(),
                    ok: true,
                    error: None,
                    applied: false,
                    changed: true,
                    status: LifecycleItemStatus::WouldRestore,
                    lifecycle: Some(asset.lifecycle_info()),
                    purge_after: None,
                    placement: Some(target_placement),
                });
            }
            crate::storage::db::map_db(
                "asset restore update",
                conn.execute(
                    "UPDATE assets
                     SET lifecycle = 'active', trashed_at = NULL, trashed_at_epoch = NULL,
                         purge_after = NULL, purge_after_epoch = NULL, placement_path = ?1,
                         updated_at = ?2
                     WHERE asset_id = ?3",
                    params![target_placement.path, now_text, item.asset_id],
                ),
            )?;
            let resource = format!("asset:{}", item.asset_id);
            crate::storage::store::insert_audit(
                conn,
                &auth.audit_record(
                    now_text,
                    request_id,
                    "assets.restore",
                    Some(&resource),
                    "ok",
                    None,
                    json!({
                        "lifecycle": "active",
                        "placement": target_placement.path,
                    }),
                ),
            )
            .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
            crate::storage::store::insert_outbox(
                conn,
                "derived.metadata_stats",
                &json!({
                    "asset_id": item.asset_id,
                    "metadata_revision": asset.metadata_revision,
                }),
                now_text,
            )
            .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
            if let Some(version_id) = &asset.current_version_id {
                crate::storage::store::insert_outbox(
                    conn,
                    "derived.version_stats",
                    &json!({ "asset_id": item.asset_id, "version_id": version_id }),
                    now_text,
                )
                .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
                crate::storage::store::insert_outbox(
                    conn,
                    "derived.preview",
                    &json!({ "asset_id": item.asset_id, "version_id": version_id }),
                    now_text,
                )
                .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
            }
            crate::storage::store::insert_event(
                conn,
                "asset.restored",
                now_text,
                &json!({ "asset_id": item.asset_id, "actor": auth.event_actor() }),
            )
            .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
            *any_changed = true;
            Ok(LifecycleItemResult {
                asset_id: item.asset_id.clone(),
                ok: true,
                error: None,
                applied: true,
                changed: true,
                status: LifecycleItemStatus::Restored,
                lifecycle: Some(LifecycleInfo::active()),
                purge_after: None,
                placement: Some(target_placement),
            })
        }
    }
}
