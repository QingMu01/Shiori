//! `admin.transfer.finalize` and `admin.transfer.status`.

use rusqlite::params;
use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, IDEMPOTENCY_RETENTION_SECONDS, LifecycleInfo, LifecycleState, TransferFinalizeParams,
    TransferFinalizeResult, TransferStatusParams, TransferStatusResult,
};

use super::receipts::{ReceiptRow, load_receipt, update_receipt_state};
use super::{conflict, invalid, is_digest, not_found, validate_id, validate_transfer_id};
use crate::assets::{self};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// admin.transfer.finalize
// ---------------------------------------------------------------------------
pub(crate) fn finalize(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match finalize_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn finalize_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.transfer.finalize";
    crate::process::params::check_known_keys(
        values,
        &["transfer_id", "target_library_id", "package_digest"],
        "transfer finalize params",
    )?;
    let parsed: TransferFinalizeParams = crate::process::params::deserialize(values)?;
    let transfer_id = validate_transfer_id(&parsed.transfer_id, "transfer_id")?;
    let target_library_id = validate_id(&parsed.target_library_id, "target_library_id")?;
    if !is_digest(&parsed.package_digest) {
        return Err(invalid(
            "package_digest",
            "invalid_value",
            "package_digest must be 64 lowercase hex characters",
        ));
    }
    if target_library_id == state.library_id() {
        return Err(conflict(
            "same_library",
            "source and target library must be different",
        ));
    }
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let Some(receipt) = load_receipt(&tx, &transfer_id, "export")? else {
        return Err(not_found(
            "transfer_not_found",
            "export receipt for transfer_id was not found",
        ));
    };
    if receipt.peer_library_id != target_library_id {
        return Err(conflict(
            "target_library_mismatch",
            "export receipt is for a different target library",
        )
        .with_detail("expected_target_library_id", receipt.peer_library_id)
        .with_detail("target_library_id", target_library_id));
    }
    if receipt.package_digest.as_deref() != Some(parsed.package_digest.as_str()) {
        return Err(conflict(
            "package_digest_mismatch",
            "export receipt package_digest does not match",
        )
        .with_detail("expected_package_digest", receipt.package_digest)
        .with_detail("package_digest", parsed.package_digest));
    }
    let detail = receipt.detail_value();
    if receipt.state == "finalized" {
        let lifecycle = finalize_lifecycle_from_detail(&detail);
        let result = TransferFinalizeResult {
            transfer_id: transfer_id.clone(),
            asset_id: receipt.asset_id.clone(),
            target_library_id: target_library_id.clone(),
            lifecycle,
            finalized: true,
            already_finalized: true,
        };
        let value = serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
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
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(value);
    }
    let Some(asset) = assets::load_asset(&tx, &receipt.asset_id)? else {
        return Err(not_found(
            "asset_not_found",
            "source asset for transfer no longer exists",
        ));
    };
    if asset.lifecycle == LifecycleState::Purged {
        return Err(not_found(
            "asset_not_found",
            "source asset has already been purged",
        ));
    }
    if asset.lifecycle == LifecycleState::Trashed {
        return Err(conflict(
            "asset_not_active",
            "source asset was trashed by another operation",
        )
        .with_detail("current_lifecycle", json!(asset.lifecycle)));
    }
    let expected_version = receipt.source_version_id.clone().unwrap_or_default();
    let expected_revision = receipt.metadata_revision.unwrap_or_default();
    let current_version = asset.current_version_id.clone().unwrap_or_default();
    if current_version != expected_version || asset.metadata_revision != expected_revision {
        return Err(conflict(
            "source_changed",
            "source asset changed after export; finalize refused",
        )
        .with_detail(
            "expected",
            json!({
                "source_version_id": expected_version,
                "metadata_revision": expected_revision,
            }),
        )
        .with_detail(
            "current",
            json!({
                "current_version_id": current_version,
                "metadata_revision": asset.metadata_revision,
            }),
        ));
    }
    let retention = crate::assets::retention::retention_seconds(&tx)?;
    let purge_epoch = now.saturating_add(retention as i64);
    let purge_after = crate::storage::time::format_epoch(purge_epoch);
    crate::storage::db::map_db(
        "transfer finalize asset trash",
        tx.execute(
            "UPDATE assets
             SET lifecycle = 'trashed', trashed_at = ?1, trashed_at_epoch = ?2,
                 purge_after = ?3, purge_after_epoch = ?4, updated_at = ?1
             WHERE asset_id = ?5",
            params![now_text, now, purge_after, purge_epoch, receipt.asset_id],
        ),
    )?;
    let mut new_detail = match detail {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    new_detail.insert("finalized_at".to_string(), Value::String(now_text.clone()));
    new_detail.insert(
        "lifecycle".to_string(),
        json!({
            "status": "trashed",
            "trashed_at": now_text,
            "purge_after": purge_after,
        }),
    );
    new_detail.insert("auto_trashed".to_string(), Value::Bool(true));
    let detail_value = Value::Object(new_detail);
    update_receipt_state(
        &tx,
        &transfer_id,
        "export",
        "finalized",
        &detail_value,
        &now_text,
    )?;
    let resource = format!("asset:{}", receipt.asset_id);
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
                "action": "transfer.finalized",
                "transfer_id": transfer_id,
                "asset_id": receipt.asset_id,
                "target_library_id": target_library_id,
                "package_digest": parsed.package_digest,
                "lifecycle": "trashed",
                "purge_after": purge_after,
                "source_version_id": expected_version,
                "metadata_revision": expected_revision,
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::insert_outbox(
        &tx,
        "derived.lifecycle_stats",
        &json!({ "asset_id": receipt.asset_id, "lifecycle": "trashed" }),
        &now_text,
    )
    .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
    crate::storage::store::insert_event(
        &tx,
        "asset.trashed",
        &now_text,
        &json!({
            "asset_id": receipt.asset_id,
            "trashed_at": now_text,
            "purge_after": purge_after,
            "transfer_id": transfer_id,
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    crate::storage::store::bump_index_generation(&tx)?;
    let result = TransferFinalizeResult {
        transfer_id: transfer_id.clone(),
        asset_id: receipt.asset_id.clone(),
        target_library_id: target_library_id.clone(),
        lifecycle: LifecycleInfo {
            status: LifecycleState::Trashed,
            trashed_at: Some(now_text.clone()),
            purge_after: Some(purge_after),
        },
        finalized: true,
        already_finalized: false,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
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
    Ok(value)
}

fn finalize_lifecycle_from_detail(detail: &Value) -> LifecycleInfo {
    let Some(lifecycle) = detail.get("lifecycle") else {
        return LifecycleInfo {
            status: LifecycleState::Trashed,
            trashed_at: detail
                .get("finalized_at")
                .and_then(Value::as_str)
                .map(str::to_string),
            purge_after: None,
        };
    };
    let status = lifecycle
        .get("status")
        .and_then(Value::as_str)
        .and_then(assets::parse_lifecycle)
        .unwrap_or(LifecycleState::Trashed);
    LifecycleInfo {
        status,
        trashed_at: lifecycle
            .get("trashed_at")
            .and_then(Value::as_str)
            .map(str::to_string),
        purge_after: lifecycle
            .get("purge_after")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

// ---------------------------------------------------------------------------
// admin.transfer.status
// ---------------------------------------------------------------------------
pub(crate) fn status(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    match status_inner(state, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn status_inner(state: &CoreState, values: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(values, &["transfer_id"], "transfer status params")?;
    let parsed: TransferStatusParams = crate::process::params::deserialize(values)?;
    let transfer_id = validate_transfer_id(&parsed.transfer_id, "transfer_id")?;
    let conn = state.db.lock();
    let export = load_receipt(&conn, &transfer_id, "export")?;
    let import = load_receipt(&conn, &transfer_id, "import")?;
    let mut receipts = Vec::new();
    if let Some(receipt) = &export {
        receipts.push(receipt.view());
    }
    if let Some(receipt) = &import {
        receipts.push(receipt.view());
    }
    let result = TransferStatusResult {
        transfer_id,
        receipts,
        export: export.as_ref().map(ReceiptRow::view),
        import: import.as_ref().map(ReceiptRow::view),
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}
