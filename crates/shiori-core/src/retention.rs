//! Trash retention policy and explicit early purge (`admin.retention.*`,
//! contract §8.37).

use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, BatchStatus, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS, LifecycleInfo, LifecycleState,
    MAX_BATCH_ITEMS, MAX_TRASH_RETENTION_SECONDS, MIN_TRASH_RETENTION_SECONDS, PurgeBatchResult,
    PurgeItemResult, PurgeItemStatus, PurgeRetentionItem, PurgeRetentionParams, RetentionPolicy,
    SetRetentionPolicyParams, TRASH_RETENTION_SECONDS,
};

use crate::assets::{self, LifecycleOp};
use crate::db;
use crate::dispatch::AuthContext;
use crate::fault;
use crate::params;
use crate::state::CoreState;
use crate::store;
use crate::time::{format_epoch, now_epoch, now_rfc3339};

const RETENTION_SETTING: &str = "trash_retention_seconds";
const UPDATED_AT_SETTING: &str = "retention_updated_at";

pub fn retention_seconds(conn: &Connection) -> Result<u64, ApiError> {
    let raw = store::get_setting(conn, RETENTION_SETTING)?;
    Ok(raw
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(|value| value.min(MAX_TRASH_RETENTION_SECONDS))
        .unwrap_or(TRASH_RETENTION_SECONDS))
}

pub(crate) fn get(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    match get_inner(state, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn get_inner(state: &CoreState, values: &Value) -> Result<Value, ApiError> {
    params::check_known_keys(values, &[], "retention get params")?;
    let conn = state.db.lock();
    let policy = RetentionPolicy {
        trash_retention_seconds: retention_seconds(&conn)?,
        updated_at: store::get_setting(&conn, UPDATED_AT_SETTING)?,
    };
    serde_json::to_value(&policy).map_err(|error| db::internal_error("result encode", error))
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

fn parse_trashed_epoch(trashed_at: Option<&str>, existing: Option<i64>) -> Option<i64> {
    if let Some(epoch) = existing {
        return Some(epoch);
    }
    let text = trashed_at?;
    if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(text) {
        return Some(parsed.timestamp());
    }
    // SQLite's strftime can produce "YYYY-MM-DD HH:MM:SS" for legacy rows.
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S") {
        return Some(naive.and_utc().timestamp());
    }
    None
}

fn set_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.retention.set";
    params::check_known_keys(values, &["trash_retention_seconds"], "retention set params")?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let Some(raw_seconds) = object.get("trash_retention_seconds") else {
        return Err(
            params::invalid_params("missing field `trash_retention_seconds`")
                .with_detail("field", "trash_retention_seconds")
                .with_detail("reason", "missing_field"),
        );
    };
    let Some(seconds) = raw_seconds.as_u64() else {
        return Err(params::invalid_params(
            "trash_retention_seconds must be a non-negative integer",
        )
        .with_detail("field", "trash_retention_seconds")
        .with_detail("reason", "invalid_type"));
    };
    if !(MIN_TRASH_RETENTION_SECONDS..=MAX_TRASH_RETENTION_SECONDS).contains(&seconds) {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            format!(
                "trash_retention_seconds must be between {MIN_TRASH_RETENTION_SECONDS} and {MAX_TRASH_RETENTION_SECONDS}"
            ),
        )
        .with_detail("field", "trash_retention_seconds")
        .with_detail("reason", "out_of_range")
        .with_detail("min", MIN_TRASH_RETENTION_SECONDS)
        .with_detail("max", MAX_TRASH_RETENTION_SECONDS));
    }
    let _parsed: SetRetentionPolicyParams = params::deserialize(values)?;

    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let previous = retention_seconds(&tx)?;
    if previous == seconds {
        let policy = RetentionPolicy {
            trash_retention_seconds: seconds,
            updated_at: store::get_setting(&tx, UPDATED_AT_SETTING)?,
        };
        let value = serde_json::to_value(&policy)
            .map_err(|error| db::internal_error("result encode", error))?;
        if let Some(key) = idempotency_key {
            store::record_idempotency(
                &tx,
                &principal,
                METHOD,
                key,
                &hash,
                &value,
                &now_text,
                now + IDEMPOTENCY_RETENTION_SECONDS as i64,
            )?;
            db::map_db("transaction commit", tx.commit())?;
        }
        return Ok(value);
    }

    store::set_setting(&tx, RETENTION_SETTING, &seconds.to_string())?;
    store::set_setting(&tx, UPDATED_AT_SETTING, &now_text)?;
    let trashed: Vec<(String, Option<String>, Option<i64>)> = {
        let mut statement = db::map_db(
            "retention recompute prepare",
            tx.prepare(
                "SELECT asset_id, trashed_at, trashed_at_epoch FROM assets
                 WHERE lifecycle = 'trashed' ORDER BY asset_id",
            ),
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("retention recompute query", rows)?
    };
    let mut updated_assets = 0u64;
    for (asset_id, trashed_at, existing_epoch) in trashed {
        let Some(epoch) = parse_trashed_epoch(trashed_at.as_deref(), existing_epoch) else {
            continue;
        };
        let purge_epoch = epoch.saturating_add(seconds as i64);
        let purge_after = format_epoch(purge_epoch);
        db::map_db(
            "retention recompute update",
            tx.execute(
                "UPDATE assets
                 SET trashed_at_epoch = ?1, purge_after = ?2, purge_after_epoch = ?3
                 WHERE asset_id = ?4",
                params![epoch, purge_after, purge_epoch, asset_id],
            ),
        )?;
        updated_assets += 1;
    }
    store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some("retention:policy"),
            "ok",
            None,
            json!({
                "previous": previous,
                "new": seconds,
                "updated_assets": updated_assets,
            }),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    let policy = RetentionPolicy {
        trash_retention_seconds: seconds,
        updated_at: Some(now_text.clone()),
    };
    let value = serde_json::to_value(&policy)
        .map_err(|error| db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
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
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    fault::trigger("response.after_commit_before_send");
    Ok(value)
}

pub(crate) struct PurgeApplyOutcome {
    pub value: Value,
    pub any_changed: bool,
}

/// Applies purge items inside the caller's transaction (including dry-run
/// simulation writes that the caller rolls back).
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_purge_tx(
    tx: &Connection,
    auth: &AuthContext,
    items: &[(String, Option<String>)],
    dry_run: bool,
    request_id: &str,
    _now: i64,
    now_text: &str,
    approval_id: Option<&str>,
) -> Result<PurgeApplyOutcome, ApiError> {
    const METHOD: &str = "admin.retention.purge";
    let mut results = Vec::with_capacity(items.len());
    let mut success_count = 0u32;
    let mut failure_count = 0u32;
    let mut any_changed = false;
    for (asset_id, expected_version) in items {
        let failed = |error: ApiError| PurgeItemResult {
            asset_id: asset_id.clone(),
            ok: false,
            error: Some(error),
            applied: false,
            changed: false,
            status: PurgeItemStatus::Failed,
            lifecycle: None,
        };
        let Some(asset) = assets::load_asset(tx, asset_id)? else {
            failure_count += 1;
            results.push(failed(assets::not_found_error()));
            continue;
        };
        if asset.lifecycle == LifecycleState::Purged {
            failure_count += 1;
            results.push(failed(
                assets::not_found_error().with_detail("reason", "asset_purged"),
            ));
            continue;
        }
        if let Some(expected) = &expected_version {
            let current = asset.current_version_id.as_deref().unwrap_or("");
            if expected != current {
                failure_count += 1;
                results.push(failed(assets::stale_version_error(
                    tx,
                    &asset.asset_id,
                    current,
                )));
                continue;
            }
        }
        if dry_run {
            db::map_db(
                "retention dry run purge update",
                tx.execute(
                    "UPDATE assets
                     SET lifecycle = 'purged', trashed_at = NULL, trashed_at_epoch = NULL,
                         purge_after = NULL, purge_after_epoch = NULL, updated_at = ?1
                     WHERE asset_id = ?2 AND lifecycle IN ('active', 'trashed')",
                    params![now_text, asset_id],
                ),
            )?;
            db::map_db(
                "retention dry run memberships delete",
                tx.execute(
                    "DELETE FROM collection_members WHERE asset_id = ?1",
                    params![asset_id],
                ),
            )?;
            success_count += 1;
            results.push(PurgeItemResult {
                asset_id: asset_id.clone(),
                ok: true,
                error: None,
                applied: false,
                changed: true,
                status: PurgeItemStatus::WouldPurge,
                lifecycle: Some(asset.lifecycle_info()),
            });
            continue;
        }
        let previous_lifecycle = assets::lifecycle_as_str(asset.lifecycle).to_string();
        let previous_purge_after = asset.purge_after.clone();
        db::map_db(
            "retention purge update",
            tx.execute(
                "UPDATE assets
                 SET lifecycle = 'purged', trashed_at = NULL, trashed_at_epoch = NULL,
                     purge_after = NULL, purge_after_epoch = NULL, updated_at = ?1
                 WHERE asset_id = ?2 AND lifecycle IN ('active', 'trashed')",
                params![now_text, asset_id],
            ),
        )?;
        db::map_db(
            "retention purge memberships delete",
            tx.execute(
                "DELETE FROM collection_members WHERE asset_id = ?1",
                params![asset_id],
            ),
        )?;
        let mut detail = Map::new();
        detail.insert("asset_id".to_string(), Value::String(asset_id.clone()));
        detail.insert(
            "previous_lifecycle".to_string(),
            Value::String(previous_lifecycle),
        );
        if let Some(purge_after) = previous_purge_after {
            detail.insert("purge_after".to_string(), Value::String(purge_after));
        }
        if let Some(approval_id) = approval_id {
            detail.insert(
                "approval_id".to_string(),
                Value::String(approval_id.to_string()),
            );
        }
        let resource = format!("asset:{asset_id}");
        store::insert_audit(
            tx,
            &auth.audit_record(
                now_text,
                request_id,
                METHOD,
                Some(&resource),
                "ok",
                None,
                Value::Object(detail),
            ),
        )
        .map_err(|error| db::internal_error("audit insert", error))?;
        store::insert_outbox(
            tx,
            "derived.lifecycle_stats",
            &json!({ "asset_id": asset_id, "lifecycle": "purged" }),
            now_text,
        )
        .map_err(|error| db::internal_error("outbox insert", error))?;
        store::insert_event(
            tx,
            "asset.purged",
            now_text,
            &json!({ "asset_id": asset_id, "reason": "admin_purge" }),
        )
        .map_err(|error| db::internal_error("event insert", error))?;
        any_changed = true;
        success_count += 1;
        results.push(PurgeItemResult {
            asset_id: asset_id.clone(),
            ok: true,
            error: None,
            applied: true,
            changed: true,
            status: PurgeItemStatus::Purged,
            lifecycle: Some(LifecycleInfo {
                status: LifecycleState::Purged,
                trashed_at: None,
                purge_after: None,
            }),
        });
    }
    let result = PurgeBatchResult {
        dry_run,
        items: results,
        success_count,
        failure_count,
        status: if failure_count == 0 {
            BatchStatus::Succeeded
        } else if success_count == 0 {
            BatchStatus::Failed
        } else {
            BatchStatus::Partial
        },
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| db::internal_error("result encode", error))?;
    Ok(PurgeApplyOutcome { value, any_changed })
}

pub(crate) fn purge(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match purge_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn purge_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.retention.purge";
    let raw_items =
        assets::validate_batch_items(values, &["dry_run", "items"], "retention purge params")?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let dry_run = params::optional_bool(object, "dry_run")?.unwrap_or(false);
    let mut items = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        let Some(item) = raw.as_object() else {
            return Err(params::invalid_params("item must be an object")
                .with_detail("field", "items")
                .with_detail("reason", "invalid_type"));
        };
        for key in item.keys() {
            if !matches!(key.as_str(), "asset_id" | "expected_version") {
                return Err(params::unknown_field(key, "retention purge item"));
            }
        }
        let Some(asset_value) = item.get("asset_id") else {
            return Err(params::invalid_params("missing field `asset_id`")
                .with_detail("field", "asset_id")
                .with_detail("reason", "missing_field"));
        };
        let asset_id = params::require_string(asset_value, "asset_id", false)?.to_string();
        let expected_version = match item.get("expected_version") {
            None => None,
            Some(value) => {
                Some(params::require_string(value, "expected_version", false)?.to_string())
            }
        };
        let _: PurgeRetentionItem = params::deserialize(&raw)?;
        items.push((asset_id, expected_version));
    }
    let _: PurgeRetentionParams = params::deserialize(values)?;
    if items.len() > MAX_BATCH_ITEMS {
        return Err(params::invalid_params("batch exceeds maximum item count")
            .with_detail("field", "items")
            .with_detail("reason", "batch_too_large")
            .with_detail("max_items", MAX_BATCH_ITEMS));
    }

    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if !dry_run
        && let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }

    let outcome = apply_purge_tx(&tx, auth, &items, dry_run, request_id, now, &now_text, None)?;
    let value = outcome.value;
    let any_changed = outcome.any_changed;
    let wrote = !dry_run && (any_changed || idempotency_key.is_some());
    if wrote {
        if any_changed {
            store::bump_index_generation(&tx)?;
        }
        if let Some(key) = idempotency_key {
            store::record_idempotency(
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
        fault::trigger("tx.after_authority_writes_before_commit");
        db::map_db("transaction commit", tx.commit())?;
    } else {
        drop(tx);
    }
    drop(conn);
    if !dry_run
        && any_changed
        && let Err(error) = crate::maintenance::automatic_gc(state, 0)
    {
        crate::log::error(
            "retention_purge_gc_failed",
            &[("detail", Value::String(error.to_string()))],
        );
    }
    fault::trigger("response.after_commit_before_send");
    Ok(value)
}

// Keep unused-import silence for helpers shared conceptually with maintenance.
#[allow(dead_code)]
fn _touch(_: LifecycleOp) {}
