//! Action parameter validation for `approval.request`.

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::{
    ApiError, CapabilityTier, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS, LifecycleState,
};

use super::create::{CreateOutcome, create_or_reuse_tx};
use super::normalize::{
    normalize_revert_item_strict, normalize_trash_item_strict, normalize_update_item_strict,
    normalized_purge_params, normalized_trash_items, parse_batch_items_values, parse_field_string,
};
use super::policy::load_policy;
use super::rows::{expire_due, requester_from_auth};
use super::simulate::{retention_purge_preview_items, simulate_trash_normalized};
use super::snapshot::{metadata_preview_snapshot, restricted_fields_for};
use super::{
    ACTION_ASSETS_TRASH, ACTION_MERGE_METADATA, ACTION_RETENTION_PURGE, ACTION_REVERT_METADATA,
    ACTION_SESSION_SET_TIER, ACTION_UPDATE_METADATA, ALL_ACTIONS, invalid, is_admin_only_action,
    is_session_action, not_found,
};
use crate::assets::{self};
use crate::process::auth::{
    self as auth_mod, capability_error, parse_tier, tier_as_str, tier_rank,
};
use crate::process::dispatch::AuthContext;
use crate::process::sessions::SessionRow;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// Action request validation for approval.request
// ---------------------------------------------------------------------------
struct ValidatedAction {
    normalized_params: Value,
    preview_snapshot: Value,
    target_session_id: Option<String>,
}

fn active_session(conn: &Connection, session_id: &str, now: i64) -> Result<SessionRow, ApiError> {
    let row =
        crate::process::sessions::find_session_by_id(conn, session_id)?.ok_or_else(not_found)?;
    match row.status_at(now) {
        shiori_api::SessionStatus::Active => Ok(row),
        shiori_api::SessionStatus::Revoked => {
            Err(ApiError::new(ErrorCode::Conflict, "session is revoked")
                .with_detail("reason", "session_revoked"))
        }
        shiori_api::SessionStatus::Expired => {
            Err(ApiError::new(ErrorCode::Conflict, "session is expired")
                .with_detail("reason", "session_expired"))
        }
    }
}

/// Status string used in previews for session-bearing actions.
pub(super) fn session_status_text(row: &SessionRow, now: i64) -> &'static str {
    crate::process::sessions::status_as_str(row.status_at(now))
}

fn validate_action_params(
    _state: &CoreState,
    conn: &Connection,
    auth: &AuthContext,
    action: &str,
    action_params: &Value,
    now: i64,
) -> Result<ValidatedAction, ApiError> {
    let Some(object) = action_params.as_object() else {
        return Err(invalid(
            "action params must be an object",
            "params",
            "invalid_type",
        ));
    };
    match action {
        ACTION_SESSION_SET_TIER => {
            crate::process::params::check_known_keys(
                action_params,
                &["session_id", "tier"],
                "session.set_tier action params",
            )?;
            let session_id = parse_field_string(object, "session_id")?.to_string();
            let tier_text = parse_field_string(object, "tier")?;
            let Some(requested) = parse_tier(tier_text) else {
                return Err(invalid(
                    "tier must be read_only, metadata_write or full_content_write",
                    "tier",
                    "invalid_value",
                ));
            };
            if let AuthContext::Session(session) = auth
                && session.session_id != session_id
            {
                return Err(ApiError::new(
                    ErrorCode::OutOfScope,
                    "data session can only request its own tier change",
                )
                .with_detail("reason", "target_session_mismatch"));
            }
            let row = active_session(conn, &session_id, now)?;
            if tier_rank(requested) <= tier_rank(row.tier) {
                return Err(invalid(
                    "requested tier must be higher than the current tier",
                    "tier",
                    "approval_not_required",
                ));
            }
            let normalized = json!({
                "session_id": session_id,
                "tier": tier_as_str(requested),
            });
            let preview = json!({
                "session_id": session_id,
                "status": session_status_text(&row, now),
                "current_tier": tier_as_str(row.tier),
                "requested_tier": tier_as_str(requested),
            });
            Ok(ValidatedAction {
                normalized_params: normalized,
                preview_snapshot: preview,
                target_session_id: Some(session_id),
            })
        }
        ACTION_RETENTION_PURGE => {
            crate::process::params::check_known_keys(
                action_params,
                &["items"],
                "retention purge action params",
            )?;
            let raw_items = parse_batch_items_values(object, "retention purge action params")?;
            let mut items = Vec::with_capacity(raw_items.len());
            for raw in raw_items {
                let Some(item) = raw.as_object() else {
                    return Err(invalid("item must be an object", "items", "invalid_type"));
                };
                for key in item.keys() {
                    if !matches!(key.as_str(), "asset_id" | "expected_version") {
                        return Err(crate::process::params::unknown_field(
                            key,
                            "retention purge item",
                        ));
                    }
                }
                let asset_id = parse_field_string(item, "asset_id")?.to_string();
                let expected_version = match item.get("expected_version") {
                    None => None,
                    Some(value) => Some(
                        value
                            .as_str()
                            .filter(|text| !text.is_empty())
                            .ok_or_else(|| {
                                invalid(
                                    "expected_version must be a string",
                                    "expected_version",
                                    "invalid_type",
                                )
                            })?
                            .to_string(),
                    ),
                };
                items.push((asset_id, expected_version));
            }
            let (preview_items, error) = retention_purge_preview_items(conn, &items, true)?;
            if let Some(error) = error {
                return Err(error);
            }
            let normalized = normalized_purge_params(&items);
            let preview = json!({ "items": preview_items });
            Ok(ValidatedAction {
                normalized_params: normalized,
                preview_snapshot: preview,
                target_session_id: None,
            })
        }
        ACTION_ASSETS_TRASH => {
            crate::process::params::check_known_keys(
                action_params,
                &["items"],
                "assets.trash action params",
            )?;
            let raw_items = parse_batch_items_values(object, "assets.trash action params")?;
            let mut items = Vec::new();
            for raw in raw_items {
                let (asset_id, expected) = normalize_trash_item_strict(raw)?;
                items.push((asset_id, expected));
            }
            let scope = crate::access::AccessScope::load(conn, auth)?;
            for (asset_id, _) in &items {
                if let Some(asset) = assets::load_asset(conn, asset_id)?
                    && asset.lifecycle != LifecycleState::Purged
                    && !scope.can_read_asset(&asset.asset_id, &asset.placement_path)
                {
                    return Err(not_found());
                }
            }
            let policy = load_policy(conn)?;
            let simulation = simulate_trash_normalized(conn, &normalized_trash_items(&items))?;
            if simulation.planned_changes <= policy.bulk_delete_threshold {
                return Err(invalid(
                    "planned trash changes do not exceed the bulk delete threshold",
                    "items",
                    "approval_not_required",
                ));
            }
            Ok(ValidatedAction {
                normalized_params: normalized_trash_items(&items),
                preview_snapshot: simulation.preview_snapshot,
                target_session_id: None,
            })
        }
        ACTION_UPDATE_METADATA => {
            crate::process::params::check_known_keys(
                action_params,
                &["items"],
                "assets.update_metadata action params",
            )?;
            let raw_items =
                parse_batch_items_values(object, "assets.update_metadata action params")?;
            if raw_items.len() != 1 {
                return Err(invalid(
                    "approval action requires exactly one metadata item",
                    "items",
                    "single_item_required",
                ));
            }
            let item = normalize_update_item_strict(&raw_items[0])?;
            let scope = crate::access::AccessScope::load(conn, auth)?;
            let Some(asset) = assets::load_asset(conn, &item.asset_id)? else {
                return Err(not_found());
            };
            if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
                return Err(not_found());
            }
            if asset.lifecycle == LifecycleState::Purged {
                return Err(not_found());
            }
            if asset.lifecycle == LifecycleState::Trashed {
                return Err(assets::asset_not_active_error());
            }
            let touched: Vec<String> = item
                .parsed_patch
                .touched_fields()
                .into_iter()
                .map(str::to_string)
                .collect();
            for field in &touched {
                if !scope.can_read_field(&asset.asset_id, &asset.placement_path, field) {
                    return Err(crate::access::rights::field_out_of_scope(field));
                }
            }
            if asset.metadata_revision != item.expected_revision {
                return Err(assets::stale_revision_error(conn, &asset)?);
            }
            if let Some(expected) = &item.expected_version
                && expected.as_str() != asset.current_version_id.as_deref().unwrap_or("")
            {
                return Err(assets::stale_version_error(
                    conn,
                    &asset.asset_id,
                    asset.current_version_id.as_deref().unwrap_or(""),
                ));
            }
            let requester = requester_from_auth(auth);
            let restricted = restricted_fields_for(conn, &touched, requester.kind.as_str())?;
            if restricted.is_empty() {
                return Err(invalid(
                    "request does not touch a field restricted for this requester",
                    "items",
                    "approval_not_required",
                ));
            }
            let preview = metadata_preview_snapshot(conn, &asset, &touched)?;
            Ok(ValidatedAction {
                normalized_params: json!({ "items": [item.normalized] }),
                preview_snapshot: preview,
                target_session_id: None,
            })
        }
        ACTION_MERGE_METADATA => {
            crate::process::params::check_known_keys(
                action_params,
                &[
                    "asset_id",
                    "base_revision",
                    "expected_revision",
                    "patch",
                    "choices",
                ],
                "assets.merge_metadata action params",
            )?;
            let prep = crate::collab::parse_metadata_merge_request(action_params)?;
            let scope = crate::access::AccessScope::load(conn, auth)?;
            let Some(asset) = assets::load_asset(conn, &prep.asset_id)? else {
                return Err(not_found());
            };
            if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
                return Err(not_found());
            }
            if asset.lifecycle == LifecycleState::Purged {
                return Err(not_found());
            }
            if asset.lifecycle == LifecycleState::Trashed {
                return Err(assets::asset_not_active_error());
            }
            if asset.metadata_revision != prep.expected_revision {
                return Err(assets::stale_revision_error(conn, &asset)?);
            }
            if prep.base_revision < 1 || prep.base_revision > asset.metadata_revision {
                return Err(invalid(
                    "base_revision must be between 1 and the current metadata revision",
                    "base_revision",
                    "invalid_base_revision",
                )
                .with_detail("current_revision", asset.metadata_revision));
            }
            let touched: Vec<String> = prep
                .patch
                .touched_fields()
                .into_iter()
                .map(str::to_string)
                .collect();
            for field in &touched {
                if !scope.can_read_field(&asset.asset_id, &asset.placement_path, field) {
                    return Err(crate::access::rights::field_out_of_scope(field));
                }
            }
            let requester = requester_from_auth(auth);
            let restricted = restricted_fields_for(conn, &touched, requester.kind.as_str())?;
            if restricted.is_empty() {
                return Err(invalid(
                    "request does not touch a field restricted for this requester",
                    "items",
                    "approval_not_required",
                ));
            }
            let preview = metadata_preview_snapshot(conn, &asset, &touched)?;
            Ok(ValidatedAction {
                normalized_params: crate::collab::normalized_metadata_merge_params(action_params)?,
                preview_snapshot: preview,
                target_session_id: None,
            })
        }
        ACTION_REVERT_METADATA => {
            crate::process::params::check_known_keys(
                action_params,
                &["items"],
                "assets.revert_metadata action params",
            )?;
            let raw_items =
                parse_batch_items_values(object, "assets.revert_metadata action params")?;
            if raw_items.len() != 1 {
                return Err(invalid(
                    "approval action requires exactly one metadata item",
                    "items",
                    "single_item_required",
                ));
            }
            let item = normalize_revert_item_strict(&raw_items[0])?;
            let scope = crate::access::AccessScope::load(conn, auth)?;
            let Some(asset) = assets::load_asset(conn, &item.asset_id)? else {
                return Err(not_found());
            };
            if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
                return Err(not_found());
            }
            if asset.lifecycle == LifecycleState::Purged {
                return Err(not_found());
            }
            if asset.lifecycle == LifecycleState::Trashed {
                return Err(assets::asset_not_active_error());
            }
            let fields: Vec<String> = match &item.fields {
                Some(fields) => fields.clone(),
                None => crate::metadata::METADATA_FIELD_ORDER
                    .iter()
                    .map(|field| (*field).to_string())
                    .collect(),
            };
            for field in &fields {
                if !scope.can_read_field(&asset.asset_id, &asset.placement_path, field) {
                    return Err(crate::access::rights::field_out_of_scope(field));
                }
            }
            if asset.metadata_revision != item.expected_revision {
                return Err(assets::stale_revision_error(conn, &asset)?);
            }
            if item.to_revision < 1 || item.to_revision >= asset.metadata_revision {
                return Err(invalid(
                    "to_revision must be between 1 and the current revision minus one",
                    "to_revision",
                    "invalid_to_revision",
                ));
            }
            let requester = requester_from_auth(auth);
            let restricted = restricted_fields_for(conn, &fields, requester.kind.as_str())?;
            if restricted.is_empty() {
                return Err(invalid(
                    "request does not touch a field restricted for this requester",
                    "items",
                    "approval_not_required",
                ));
            }
            let preview = metadata_preview_snapshot(conn, &asset, &fields)?;
            Ok(ValidatedAction {
                normalized_params: json!({ "items": [item.normalized] }),
                preview_snapshot: preview,
                target_session_id: None,
            })
        }
        _ => Err(invalid(
            "unsupported approval action",
            "action",
            "invalid_value",
        )),
    }
}

fn check_action_identity(
    auth: &AuthContext,
    action: &str,
    target_session_id: Option<&str>,
    session_action_id: Option<&str>,
) -> Result<(), ApiError> {
    if is_admin_only_action(action) && !auth.is_admin() {
        return Err(ApiError::new(
            ErrorCode::CapabilityRequired,
            "action requires the admin channel",
        )
        .with_detail("required_channel", "admin")
        .with_detail("action", action)
        .with_detail("method", "approval.request"));
    }
    if let Some(target) = target_session_id {
        if is_session_action(action) {
            match session_action_id {
                Some(session_id) if target == session_id => {}
                _ => {
                    return Err(invalid(
                        "target_session_id must equal params.session_id for session actions",
                        "target_session_id",
                        "invalid_value",
                    ));
                }
            }
        } else {
            return Err(invalid(
                "target_session_id is only allowed for session actions",
                "target_session_id",
                "field_not_allowed",
            ));
        }
    }
    if is_admin_only_action(action) {
        return Ok(());
    }
    if auth.is_admin()
        && matches!(
            action,
            ACTION_ASSETS_TRASH
                | ACTION_UPDATE_METADATA
                | ACTION_REVERT_METADATA
                | ACTION_MERGE_METADATA
        )
    {
        return Err(invalid(
            "administrators can execute this action directly without approval",
            "action",
            "approval_not_required",
        ));
    }
    if let AuthContext::Session(session) = auth {
        let required = match action {
            ACTION_ASSETS_TRASH => Some(CapabilityTier::FullContentWrite),
            ACTION_UPDATE_METADATA | ACTION_REVERT_METADATA | ACTION_MERGE_METADATA => {
                Some(CapabilityTier::MetadataWrite)
            }
            _ => None,
        };
        if let Some(required) = required
            && !auth_mod::tier_allows(session.tier, required)
        {
            let mut error = capability_error(required, session.tier, "approval.request");
            error
                .details
                .insert("action".to_string(), Value::String(action.to_string()));
            return Err(error);
        }
    }
    Ok(())
}

fn session_action_id(action_params: &Value) -> Option<&str> {
    action_params
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

pub(crate) fn request(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match request_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn request_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "approval.request";
    crate::process::params::check_known_keys(
        values,
        &["action", "params", "target_session_id"],
        "approval request params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let action = parse_field_string(object, "action")?.to_string();
    if !ALL_ACTIONS.contains(&action.as_str()) {
        return Err(invalid(
            format!("unsupported approval action `{action}`"),
            "action",
            "invalid_value",
        ));
    }
    let action_params = object
        .get("params")
        .cloned()
        .ok_or_else(|| invalid("missing field `params`", "params", "missing_field"))?;
    if !action_params.is_object() {
        return Err(invalid(
            "params must be an object",
            "params",
            "invalid_type",
        ));
    }
    let target_session_id = match object.get("target_session_id") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .filter(|text| !text.is_empty())
                .ok_or_else(|| {
                    invalid(
                        "target_session_id must be a string",
                        "target_session_id",
                        "invalid_type",
                    )
                })?
                .to_string(),
        ),
    };
    let target_ref = target_session_id.as_deref();
    check_action_identity(auth, &action, target_ref, session_action_id(&action_params))?;

    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    // Same-key replay must precede filesystem validation (contract §6.1).
    if let Some(key) = idempotency_key {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Ok(replayed);
        }
        crate::storage::db::map_db("transaction commit", tx.commit())?;
    }

    let _ = expire_due(state)?;

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let validated = validate_action_params(state, &tx, auth, &action, &action_params, now)?;
    let outcome = create_or_reuse_tx(
        &tx,
        auth,
        &action,
        validated.target_session_id.as_deref(),
        &validated.normalized_params,
        &validated.preview_snapshot,
        request_id,
        now,
        &now_text,
    )?;
    let row = match outcome {
        CreateOutcome::Created(row) | CreateOutcome::Reused(row) => row,
        CreateOutcome::PendingLimit => {
            let policy = load_policy(&tx)?;
            return Err(
                ApiError::new(ErrorCode::Conflict, "too many pending approvals")
                    .with_detail("reason", "approval_pending_limit")
                    .with_detail("max_pending", policy.max_pending_per_session),
            );
        }
    };
    let value = serde_json::to_value(row.view()?)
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
