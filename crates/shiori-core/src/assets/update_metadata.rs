//! `assets.update_metadata`: per-item parsing, policy checks and commit.

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ErrorCode, LifecycleState, MetadataFields, MetadataUpdateMode, MetadataView,
    UpdateMetadataItemResult, UpdateMetadataItemStatus, UpdateMetadataResult,
};

use super::rows::load_asset;
use super::{not_found_error, stale_version_error};
use crate::metadata::{ParsedPatch, TagNormalizer};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;

// ---------------------------------------------------------------------------
// assets.update_metadata
// ---------------------------------------------------------------------------
pub(crate) struct UpdateMetadataPrep {
    pub(crate) asset_id: String,
    pub(crate) expected_revision: u64,
    pub(crate) expected_version: Option<String>,
    pub(crate) mode: MetadataUpdateMode,
    /// Structural errors (unknown or read-only keys, types, lengths,
    /// relation kinds, self references) are reported per item.
    pub(crate) patch: Result<ParsedPatch, ApiError>,
    pub(crate) normalized_item: Value,
}

struct UpdateMetadataParsed {
    dry_run: bool,
    atomic: bool,
    approval_id: Option<String>,
    approval_normalized: Option<Value>,
    items: Vec<UpdateMetadataPrep>,
}

pub(crate) fn update_metadata(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    let parsed = match parse_update_metadata(values) {
        Ok(parsed) => parsed,
        Err(error) => return (Err(error), false),
    };
    if parsed.approval_id.is_some()
        && let Err(error) = crate::approvals::expire_due(state)
    {
        return (Err(error), false);
    }
    let normalized_items: Vec<Value> = parsed
        .items
        .iter()
        .map(|item| item.normalized_item.clone())
        .collect();
    let approval_retry =
        parsed
            .approval_id
            .as_ref()
            .map(|approval_id| crate::approvals::BoundRetrySpec {
                action: crate::approvals::ACTION_UPDATE_METADATA,
                approval_id: approval_id.clone(),
                normalized_params: parsed
                    .approval_normalized
                    .clone()
                    .unwrap_or_else(|| json!({"items": []})),
            });
    let mut normalizer: Option<TagNormalizer> = None;
    let result = crate::metadata::commands::run_metadata_batch(
        state,
        auth,
        values,
        "assets.update_metadata",
        idempotency_key,
        parsed.dry_run,
        parsed.atomic,
        true,
        approval_retry.as_ref(),
        parsed.items,
        |item: &UpdateMetadataPrep| item.asset_id.clone(),
        |conn, item, now_text, any_changed, approval| {
            if normalizer.is_none() {
                normalizer = Some(crate::metadata::controlled_terms::load_normalizer(conn)?);
            }
            process_update_metadata_item(
                conn,
                auth,
                item,
                parsed.dry_run,
                normalizer.as_ref(),
                now_text,
                request_id,
                "assets.update_metadata",
                any_changed,
                approval,
                parsed.atomic,
            )
        },
        |items, success_count, failure_count| {
            let result = UpdateMetadataResult {
                dry_run: parsed.dry_run,
                atomic: parsed.atomic,
                items,
                success_count,
                failure_count,
                status: crate::metadata::commands::batch_status(success_count, failure_count),
            };
            serde_json::to_value(&result)
                .map_err(|error| crate::storage::db::internal_error("result encode", error))
        },
    );
    let result = match result {
        Err(mut error) if parsed.atomic && !parsed.dry_run && approval_retry.is_none() => {
            if let Err(patch_error) = crate::approvals::patch_atomic_restricted_failures(
                state,
                auth,
                crate::approvals::ACTION_UPDATE_METADATA,
                &normalized_items,
                request_id,
                &mut error,
            ) {
                return (Err(patch_error), false);
            }
            Err(error)
        }
        other => other,
    };
    let audit_written = result.is_ok();
    (result, audit_written)
}

fn parse_update_metadata(values: &Value) -> Result<UpdateMetadataParsed, ApiError> {
    const METHOD: &str = "assets.update_metadata";
    let (dry_run, atomic, raw_items) = crate::metadata::commands::parse_batch_envelope(
        values,
        METHOD,
        &["dry_run", "atomic", "approval_id", "items"],
        &[
            "asset_id",
            "expected_metadata_revision",
            "expected_version",
            "mode",
            "patch",
        ],
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let approval_id = crate::metadata::commands::parse_optional_approval_id(object, dry_run)?;
    crate::metadata::commands::verify_single_item_approval(&approval_id, raw_items.len())?;
    let approval_normalized = match &approval_id {
        Some(_) => Some(crate::approvals::normalized_update_command_params(values)?),
        None => None,
    };
    let mut items = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        let item = raw.as_object().ok_or_else(|| {
            crate::process::params::invalid_params("item must be an object")
                .with_detail("field", "items")
                .with_detail("reason", "invalid_type")
        })?;
        let asset_id = item
            .get("asset_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let expected_revision = item
            .get("expected_metadata_revision")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let expected_version = match item.get("expected_version") {
            None => None,
            Some(value) => Some(
                crate::process::params::require_string(value, "expected_version", false)?
                    .to_string(),
            ),
        };
        let mode = match item.get("mode") {
            None => MetadataUpdateMode::Merge,
            Some(Value::String(text)) => match text.as_str() {
                "merge" => MetadataUpdateMode::Merge,
                "fill_missing" => MetadataUpdateMode::FillMissing,
                _ => {
                    return Err(crate::process::params::invalid_params(
                        "mode must be merge or fill_missing",
                    )
                    .with_detail("field", "mode")
                    .with_detail("reason", "invalid_value"));
                }
            },
            Some(_) => {
                return Err(
                    crate::process::params::invalid_params("mode must be a string")
                        .with_detail("field", "mode")
                        .with_detail("reason", "invalid_type"),
                );
            }
        };
        let raw_patch = item.get("patch").cloned().unwrap_or(Value::Null);
        let patch = match item.get("patch") {
            None => Err(
                crate::process::params::invalid_params("missing field `patch`")
                    .with_detail("field", "patch")
                    .with_detail("reason", "missing_field"),
            ),
            Some(raw_patch) => crate::metadata::parse_patch(raw_patch).and_then(|patch| {
                crate::metadata::check_self_relations(&patch, &asset_id).map(|()| patch)
            }),
        };
        let normalized_item = crate::approvals::normalized_update_item_value(
            &asset_id,
            expected_revision,
            expected_version.as_deref(),
            mode,
            &raw_patch,
        );
        items.push(UpdateMetadataPrep {
            asset_id,
            expected_revision,
            expected_version,
            mode,
            patch,
            normalized_item,
        });
    }
    Ok(UpdateMetadataParsed {
        dry_run,
        atomic,
        approval_id,
        approval_normalized,
        items,
    })
}

fn update_failed(
    item: &UpdateMetadataPrep,
    error: ApiError,
) -> crate::metadata::commands::BatchItem<UpdateMetadataItemResult> {
    crate::metadata::commands::BatchItem::failed(
        UpdateMetadataItemResult {
            asset_id: item.asset_id.clone(),
            ok: false,
            error: Some(error.clone()),
            applied: false,
            status: UpdateMetadataItemStatus::Failed,
            changed_fields: Vec::new(),
            skipped_fields: Vec::new(),
            metadata_revision: None,
            metadata: None,
        },
        error,
    )
}

#[allow(clippy::too_many_arguments)]
fn update_succeeded(
    item: &UpdateMetadataPrep,
    status: UpdateMetadataItemStatus,
    applied: bool,
    changed_fields: Vec<String>,
    skipped_fields: Vec<String>,
    metadata_revision: u64,
    metadata: MetadataView,
) -> crate::metadata::commands::BatchItem<UpdateMetadataItemResult> {
    crate::metadata::commands::BatchItem::ok(UpdateMetadataItemResult {
        asset_id: item.asset_id.clone(),
        ok: true,
        error: None,
        applied,
        status,
        changed_fields,
        skipped_fields,
        metadata_revision: Some(metadata_revision),
        metadata: Some(metadata),
    })
}

/// Drops the keys of every touched field that already has a value, so only
/// missing fields are written; returns the skipped field names in fixed
/// order.
fn restrict_to_missing(
    patch: &ParsedPatch,
    current: &MetadataFields,
) -> (ParsedPatch, Vec<String>) {
    let mut restricted = patch.clone();
    let mut skipped = Vec::new();
    for field in patch.touched_fields() {
        if !crate::metadata::field_missing(current, field) {
            skipped.push(field.to_string());
            restricted = restricted.without_field(field);
        }
    }
    (restricted, skipped)
}

/// Checks that every relation added by the patch points at an asset that
/// exists and is not purged. A trashed target is allowed.
pub(crate) fn check_relation_targets(
    conn: &Connection,
    patch: &ParsedPatch,
) -> Result<Option<ApiError>, ApiError> {
    for relation in patch
        .relations_add
        .iter()
        .flatten()
        .chain(patch.relations_remove.iter().flatten())
    {
        let target = load_asset(conn, &relation.asset_id)?;
        let exists = target.is_some_and(|target| target.lifecycle != LifecycleState::Purged);
        if !exists {
            return Ok(Some(
                not_found_error().with_detail("target_asset_id", relation.asset_id.clone()),
            ));
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn process_update_metadata_item(
    conn: &Connection,
    auth: &AuthContext,
    item: &UpdateMetadataPrep,
    dry_run: bool,
    normalizer: Option<&TagNormalizer>,
    now_text: &str,
    request_id: &str,
    audit_command: &str,
    any_changed: &mut bool,
    approval: Option<&crate::approvals::ApprovalRow>,
    defer_restricted_approval: bool,
) -> Result<crate::metadata::commands::BatchItem<UpdateMetadataItemResult>, ApiError> {
    // A malformed patch is reported before the asset is looked up, so a
    // caller sees the fixable problem instead of a resource error.
    let parsed = match &item.patch {
        Ok(parsed) => parsed,
        Err(error) => return Ok(update_failed(item, error.clone())),
    };
    let Some(normalizer) = normalizer else {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "tag normalizer unavailable",
        ));
    };
    let resolved = match crate::metadata::resolve_patch(parsed, normalizer) {
        Ok(resolved) => resolved,
        Err(error) => return Ok(update_failed(item, error)),
    };
    let asset = match crate::metadata::commands::load_active_asset(conn, auth, &item.asset_id)? {
        Ok(asset) => asset,
        Err(error) => return Ok(update_failed(item, error)),
    };
    if let Err(error) = crate::metadata::commands::metadata_access_error(conn, auth, &asset, &[]) {
        return Ok(update_failed(item, error));
    }
    if asset.metadata_revision != item.expected_revision {
        return Ok(update_failed(
            item,
            crate::metadata::commands::stale_revision_error_for_auth(conn, auth, &asset)?,
        ));
    }
    if let Some(expected_version) = &item.expected_version
        && expected_version != asset.current_version_id.as_deref().unwrap_or("")
    {
        return Ok(update_failed(
            item,
            stale_version_error(
                conn,
                &asset.asset_id,
                asset.current_version_id.as_deref().unwrap_or(""),
            ),
        ));
    }
    let (patch, skipped_fields) = if item.mode == MetadataUpdateMode::FillMissing {
        restrict_to_missing(&resolved, &asset.metadata)
    } else {
        (resolved.clone(), Vec::new())
    };
    // The policy guards the write attempt itself, even when the new value
    // would equal the old one.
    let touched: Vec<String> = patch
        .touched_fields()
        .iter()
        .map(|field| (*field).to_string())
        .collect();
    if let Err(error) =
        crate::metadata::commands::metadata_access_error(conn, auth, &asset, &touched)
    {
        return Ok(update_failed(item, error));
    }
    if approval.is_none()
        && let Err(error) =
            crate::metadata::field_policy::check_field_policies(conn, &touched, auth)
    {
        let mut error = error;
        if !defer_restricted_approval {
            let preview_fields: Vec<String> = match &item.patch {
                Ok(parsed) => parsed
                    .touched_fields()
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                Err(_) => touched.clone(),
            };
            let preview =
                crate::approvals::metadata_preview_snapshot(conn, &asset, &preview_fields)?;
            let normalized_params = json!({ "items": [item.normalized_item.clone()] });
            error = crate::approvals::attach_restricted_approval_tx(
                conn,
                auth,
                crate::approvals::ACTION_UPDATE_METADATA,
                &normalized_params,
                &preview,
                dry_run,
                now_text,
                request_id,
                error,
            )?;
        }
        return Ok(update_failed(item, error));
    }
    let applied = match crate::metadata::apply_patch(&asset.metadata, &patch) {
        Ok(applied) => applied,
        Err(error) => return Ok(update_failed(item, error)),
    };
    // fill_missing never touches a non-missing value, so it cannot trip the
    // protection; merge mode can.
    if item.mode != MetadataUpdateMode::FillMissing
        && let Some(error) = crate::metadata::commands::human_value_protection(
            conn,
            &asset,
            &applied.changed_fields,
            auth,
        )?
    {
        return Ok(update_failed(item, error));
    }
    if let Some(error) = check_relation_targets(conn, &patch)? {
        return Ok(update_failed(item, error));
    }
    if applied.changes.is_empty() {
        let metadata = crate::metadata::commands::load_metadata_view_for_auth(conn, auth, &asset)?;
        let status = if dry_run {
            UpdateMetadataItemStatus::WouldUnchanged
        } else {
            UpdateMetadataItemStatus::Unchanged
        };
        return Ok(update_succeeded(
            item,
            status,
            false,
            Vec::new(),
            skipped_fields,
            asset.metadata_revision,
            metadata,
        ));
    }
    let dry_metadata = if dry_run {
        Some(crate::metadata::commands::load_metadata_view_for_auth(
            conn, auth, &asset,
        )?)
    } else {
        None
    };
    let source = auth.field_source(now_text, item.expected_version.as_deref());
    let resource = format!("asset:{}", item.asset_id);
    let mut audit_detail = json!({});
    if let Some(approval) = approval
        && let Some(object) = audit_detail.as_object_mut()
    {
        object.insert(
            "approval_id".to_string(),
            Value::String(approval.approval_id.clone()),
        );
    }
    let audit = auth.audit_record(
        now_text,
        request_id,
        audit_command,
        Some(&resource),
        "ok",
        None,
        audit_detail,
    );
    // Dry runs write inside the transaction so later items observe this
    // item's revision and values; the caller rolls the transaction back.
    let commit = crate::metadata::commands::commit_metadata_change(
        conn,
        &crate::metadata::commands::MetadataCommitRequest {
            asset: &asset,
            new_fields: &applied.fields,
            source: &source,
            audit: Some(audit),
            event_type: crate::metadata::commands::EVENT_METADATA_UPDATED,
            event_extra: None,
            actor: Some(auth.event_actor()),
            now_text,
            explicit_tag_rewrite: true,
        },
    )?;
    if dry_run {
        let metadata = dry_metadata
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "dry run metadata unavailable"))?;
        return Ok(update_succeeded(
            item,
            UpdateMetadataItemStatus::WouldUpdate,
            false,
            commit.changed_fields,
            skipped_fields,
            asset.metadata_revision,
            metadata,
        ));
    }
    let mut updated = asset.clone();
    updated.metadata = applied.fields;
    updated.metadata_revision = commit.revision;
    updated.updated_at = now_text.to_string();
    let metadata = crate::metadata::commands::load_metadata_view_for_auth(conn, auth, &updated)?;
    *any_changed = true;
    Ok(update_succeeded(
        item,
        UpdateMetadataItemStatus::Updated,
        true,
        commit.changed_fields,
        skipped_fields,
        commit.revision,
        metadata,
    ))
}
