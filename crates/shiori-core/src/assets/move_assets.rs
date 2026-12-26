//! `assets.move` between placements.

use rusqlite::params;
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS, LifecycleState, MoveAssetItemResult,
    MoveAssetItemStatus, MoveAssetsResult, Placement,
};

use super::rows::load_asset;
use super::{
    asset_not_active_error, batch_status, not_found_error, require_access_asset,
    require_access_placement, stale_version_error, validate_batch_items,
};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// assets.move
// ---------------------------------------------------------------------------
struct MovePrep {
    asset_id: String,
    expected_version: Option<String>,
    expected_placement: Option<Value>,
    placement: Option<Value>,
}

pub(crate) fn move_assets(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match move_assets_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn move_assets_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "assets.move";
    let raw_items = validate_batch_items(values, &["dry_run", "items"], "assets.move params")?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let dry_run = crate::process::params::optional_bool(object, "dry_run")?.unwrap_or(false);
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
            if !matches!(
                key.as_str(),
                "asset_id" | "expected_version" | "expected_placement" | "placement"
            ) {
                return Err(crate::process::params::unknown_field(
                    key,
                    "assets.move item",
                ));
            }
        }
        let Some(asset_value) = item.get("asset_id") else {
            return Err(
                crate::process::params::invalid_params("missing field `asset_id`")
                    .with_detail("field", "asset_id")
                    .with_detail("reason", "missing_field"),
            );
        };
        let asset_id =
            crate::process::params::require_string(asset_value, "asset_id", false)?.to_string();
        let expected_version = match item.get("expected_version") {
            None => None,
            Some(value) => Some(
                crate::process::params::require_string(value, "expected_version", false)?
                    .to_string(),
            ),
        };
        items.push(MovePrep {
            asset_id,
            expected_version,
            expected_placement: item.get("expected_placement").cloned(),
            placement: item.get("placement").cloned(),
        });
    }

    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if !dry_run
        && let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }

    let mut results = Vec::with_capacity(items.len());
    let mut success_count = 0u32;
    let mut failure_count = 0u32;
    let mut any_changed = false;
    for item in items {
        let failed = |error: ApiError| MoveAssetItemResult {
            asset_id: item.asset_id.clone(),
            ok: false,
            error: Some(error),
            applied: false,
            changed: false,
            status: MoveAssetItemStatus::Failed,
            placement: None,
        };
        let asset = load_asset(&tx, &item.asset_id)?;
        let Some(asset) = asset else {
            failure_count += 1;
            results.push(failed(not_found_error()));
            continue;
        };
        if let Err(error) = require_access_asset(&tx, auth, &asset) {
            failure_count += 1;
            results.push(failed(error));
            continue;
        }
        match asset.lifecycle {
            LifecycleState::Purged => {
                failure_count += 1;
                results.push(failed(
                    not_found_error().with_detail("reason", "asset_purged"),
                ));
                continue;
            }
            LifecycleState::Trashed => {
                failure_count += 1;
                results.push(failed(asset_not_active_error()));
                continue;
            }
            LifecycleState::Active => {}
        }
        if let Some(expected) = &item.expected_version {
            let current = asset.current_version_id.as_deref().unwrap_or("");
            if expected != current {
                failure_count += 1;
                results.push(failed(stale_version_error(&tx, &asset.asset_id, current)));
                continue;
            }
        }
        if let Some(raw_expected_placement) = &item.expected_placement {
            let expected =
                match crate::assets::placement::parse_placement_value(raw_expected_placement) {
                    Ok(placement) => placement,
                    Err(error) => {
                        failure_count += 1;
                        results.push(failed(error));
                        continue;
                    }
                };
            if expected.path != asset.placement_path {
                let error = ApiError::new(ErrorCode::Conflict, "asset placement changed")
                    .with_detail("reason", "placement_changed")
                    .with_detail(
                        "current",
                        json!({
                            "asset_id": asset.asset_id,
                            "placement": { "path": asset.placement_path },
                        }),
                    );
                failure_count += 1;
                results.push(failed(error));
                continue;
            }
        }
        let Some(raw_target) = &item.placement else {
            failure_count += 1;
            results.push(failed(
                crate::process::params::invalid_params("missing field `placement`")
                    .with_detail("field", "placement")
                    .with_detail("reason", "missing_field"),
            ));
            continue;
        };
        let target = match crate::assets::placement::parse_placement_value(raw_target) {
            Ok(placement) => placement,
            Err(error) => {
                failure_count += 1;
                results.push(failed(error));
                continue;
            }
        };
        if let Err(error) = require_access_placement(&tx, auth, &target.path) {
            failure_count += 1;
            results.push(failed(error));
            continue;
        }
        if !crate::assets::placement::is_root(&target.path)
            && let Some(owner) = crate::assets::placement::find_active_placement_owner(
                &tx,
                &target.path,
                Some(&asset.asset_id),
            )?
        {
            failure_count += 1;
            results.push(failed(crate::assets::placement::placement_conflict_error(
                &owner,
                &target.path,
            )));
            continue;
        }
        if target.path == asset.placement_path {
            success_count += 1;
            results.push(MoveAssetItemResult {
                asset_id: item.asset_id.clone(),
                ok: true,
                error: None,
                applied: false,
                changed: false,
                status: if dry_run {
                    MoveAssetItemStatus::WouldUnchanged
                } else {
                    MoveAssetItemStatus::Unchanged
                },
                placement: Some(Placement {
                    path: asset.placement_path.clone(),
                }),
            });
            continue;
        }
        if dry_run {
            crate::storage::db::map_db(
                "asset dry run move update",
                tx.execute(
                    "UPDATE assets SET placement_path = ?1, updated_at = ?2 WHERE asset_id = ?3",
                    params![target.path, now_text, item.asset_id],
                ),
            )?;
            success_count += 1;
            results.push(MoveAssetItemResult {
                asset_id: item.asset_id.clone(),
                ok: true,
                error: None,
                applied: false,
                changed: true,
                status: MoveAssetItemStatus::WouldMove,
                placement: Some(target),
            });
            continue;
        }
        let previous_placement = Placement {
            path: asset.placement_path.clone(),
        };
        crate::storage::db::map_db(
            "asset move update",
            tx.execute(
                "UPDATE assets SET placement_path = ?1, updated_at = ?2 WHERE asset_id = ?3",
                params![target.path, now_text, item.asset_id],
            ),
        )?;
        let resource = format!("asset:{}", item.asset_id);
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
                    "previous_placement": { "path": previous_placement.path },
                    "placement": { "path": target.path },
                }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        crate::storage::store::insert_outbox(
            &tx,
            "derived.metadata_stats",
            &json!({
                "asset_id": item.asset_id,
                "metadata_revision": asset.metadata_revision,
            }),
            &now_text,
        )
        .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
        crate::storage::store::insert_event(
            &tx,
            "asset.moved",
            &now_text,
            &json!({
                "asset_id": item.asset_id,
                "previous_placement": { "path": previous_placement.path },
                "placement": { "path": target.path },
                "actor": auth.event_actor(),
            }),
        )
        .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
        any_changed = true;
        success_count += 1;
        results.push(MoveAssetItemResult {
            asset_id: item.asset_id.clone(),
            ok: true,
            error: None,
            applied: true,
            changed: true,
            status: MoveAssetItemStatus::Moved,
            placement: Some(target),
        });
    }
    let result = MoveAssetsResult {
        dry_run,
        items: results,
        success_count,
        failure_count,
        status: batch_status(success_count, failure_count),
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    if !dry_run {
        if any_changed || idempotency_key.is_some() {
            if any_changed {
                crate::storage::store::bump_index_generation(&tx)?;
            }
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
        } else {
            drop(tx);
        }
    } else {
        drop(tx);
    }
    Ok(value)
}
