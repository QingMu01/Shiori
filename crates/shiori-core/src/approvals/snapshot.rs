//! Field policy and preview snapshots bound into an approval.

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::{ApiError, FieldPolicyMode, FieldSourceKind, LifecycleState};

use super::create::try_create_or_reuse_tx;
use super::policy::load_policy;
use super::{ACTION_MERGE_METADATA, ACTION_UPDATE_METADATA};
use crate::assets::{self, AssetRow};
use crate::metadata::METADATA_FIELD_ORDER;
use crate::process::dispatch::AuthContext;
use crate::storage::time::now_epoch;

// ---------------------------------------------------------------------------
// Field policy and preview snapshots
// ---------------------------------------------------------------------------
fn kind_as_str(kind: FieldSourceKind) -> &'static str {
    match kind {
        FieldSourceKind::Import => "import",
        FieldSourceKind::Ai => "ai",
        FieldSourceKind::Human => "human",
        FieldSourceKind::Admin => "admin",
        FieldSourceKind::System => "system",
    }
}

fn policy_mode_str(mode: FieldPolicyMode) -> &'static str {
    match mode {
        FieldPolicyMode::Open => "open",
        FieldPolicyMode::Restricted => "restricted",
    }
}

fn field_policies_snapshot(conn: &Connection, fields: &[String]) -> Result<Value, ApiError> {
    let mut ordered: Vec<String> = METADATA_FIELD_ORDER
        .iter()
        .filter(|field| fields.iter().any(|name| name == *field))
        .map(|field| (*field).to_string())
        .collect();
    if ordered.is_empty() {
        ordered = fields.to_vec();
    }
    let mut policies = Vec::with_capacity(ordered.len());
    for field in &ordered {
        let policy = crate::metadata::field_policy::load_policy(conn, field)?;
        let allowed_kinds: Vec<&str> = policy
            .allowed_kinds
            .iter()
            .copied()
            .map(kind_as_str)
            .collect();
        policies.push(json!({
            "field": field,
            "mode": policy_mode_str(policy.mode),
            "allowed_kinds": allowed_kinds,
        }));
    }
    Ok(Value::Array(policies))
}

pub(crate) fn restricted_fields_for(
    conn: &Connection,
    fields: &[String],
    requester_kind: &str,
) -> Result<Vec<String>, ApiError> {
    let kind = match requester_kind {
        "ai" => Some(FieldSourceKind::Ai),
        "human" => Some(FieldSourceKind::Human),
        _ => None,
    };
    let Some(kind) = kind else {
        return Ok(Vec::new());
    };
    let mut restricted = Vec::new();
    for field in METADATA_FIELD_ORDER {
        if !fields.iter().any(|name| name == field) {
            continue;
        }
        let policy = crate::metadata::field_policy::load_policy(conn, field)?;
        if policy.mode == FieldPolicyMode::Restricted && !policy.allowed_kinds.contains(&kind) {
            restricted.push((*field).to_string());
        }
    }
    Ok(restricted)
}

pub(crate) fn metadata_preview_snapshot(
    conn: &Connection,
    asset: &AssetRow,
    fields: &[String],
) -> Result<Value, ApiError> {
    let policies = field_policies_snapshot(conn, fields)?;
    Ok(json!({
        "asset_id": asset.asset_id,
        "current_version_id": asset.current_version_id,
        "metadata_revision": asset.metadata_revision,
        "lifecycle": assets::lifecycle_as_str(asset.lifecycle),
        "field_policies": policies,
    }))
}

pub(crate) fn metadata_preview_snapshot_for_normalized(
    conn: &Connection,
    action: &str,
    normalized_params: &Value,
) -> Result<Option<Value>, ApiError> {
    if action == ACTION_MERGE_METADATA {
        let Some(asset_id) = normalized_params.get("asset_id").and_then(Value::as_str) else {
            return Ok(None);
        };
        let Some(asset) = assets::load_asset(conn, asset_id)? else {
            return Ok(None);
        };
        if asset.lifecycle == LifecycleState::Purged {
            return Ok(None);
        }
        let Some(patch) = normalized_params.get("patch") else {
            return Ok(None);
        };
        let Ok(parsed) = crate::metadata::parse_patch(patch) else {
            return Ok(None);
        };
        let fields: Vec<String> = parsed
            .touched_fields()
            .into_iter()
            .map(str::to_string)
            .collect();
        return Ok(Some(metadata_preview_snapshot(conn, &asset, &fields)?));
    }
    let Some(item) = normalized_params
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(Value::as_object)
    else {
        return Ok(None);
    };
    let Some(asset_id) = item.get("asset_id").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return Ok(None);
    };
    if asset.lifecycle == LifecycleState::Purged {
        return Ok(None);
    }
    let fields = if action == ACTION_UPDATE_METADATA {
        let Some(patch) = item.get("patch") else {
            return Ok(None);
        };
        let parsed = match crate::metadata::parse_patch(patch) {
            Ok(parsed) => parsed,
            Err(_) => return Ok(None),
        };
        parsed
            .touched_fields()
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
    } else {
        match item.get("fields").and_then(Value::as_array) {
            Some(fields) => {
                let mut names = Vec::new();
                for field in fields {
                    if let Some(name) = field.as_str()
                        && crate::metadata::METADATA_FIELD_ORDER.contains(&name)
                        && !names.contains(&name.to_string())
                    {
                        names.push(name.to_string());
                    }
                }
                crate::metadata::METADATA_FIELD_ORDER
                    .iter()
                    .filter(|field| names.iter().any(|name| name == *field))
                    .map(|field| (*field).to_string())
                    .collect()
            }
            None => crate::metadata::METADATA_FIELD_ORDER
                .iter()
                .map(|field| (*field).to_string())
                .collect(),
        }
    };
    Ok(Some(metadata_preview_snapshot(conn, &asset, &fields)?))
}

#[derive(Debug, Clone)]
pub(crate) struct BoundRetrySpec {
    pub action: &'static str,
    pub approval_id: String,
    pub normalized_params: Value,
}

/// Appends approval fields to a restricted-field item failure when policy
/// allows field approval, the request is not a dry run and no approval was
/// carried. Returns the error unchanged when no approval applies.
#[allow(clippy::too_many_arguments)]
pub(crate) fn attach_restricted_approval_tx(
    conn: &Connection,
    auth: &AuthContext,
    action: &str,
    normalized_params: &Value,
    preview_snapshot: &Value,
    dry_run: bool,
    now_text: &str,
    request_id: &str,
    mut error: ApiError,
) -> Result<ApiError, ApiError> {
    if dry_run || auth.session().is_none() {
        return Ok(error);
    }
    let policy = load_policy(conn)?;
    if !policy.restricted_field_approval {
        return Ok(error);
    }
    let now = now_epoch();
    let attachment = try_create_or_reuse_tx(
        conn,
        auth,
        action,
        None,
        normalized_params,
        preview_snapshot,
        request_id,
        now,
        now_text,
    );
    attachment.augment_error(&mut error);
    Ok(error)
}
