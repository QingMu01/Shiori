//! Real-time collaboration primitives: metadata and playback-semantics merge
//! commands plus conflict decision records (contract §8.69–§8.70).

pub mod candidates;

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, ConflictDecisionKind, ConflictDecisionListResult, ConflictDecisionView, ErrorCode,
    FrameStructureMergeDecision, FrameStructureMergeResult, FrameStructureMergeStatus,
    FrameStructureSpec, IDEMPOTENCY_RETENTION_SECONDS, MergeDecision, MetadataMergeConflict,
    MetadataMergeDecision, MetadataMergeResult, MetadataMergeStatus, VersionOrigin, VersionView,
};

use crate::assets;
use crate::metadata::{METADATA_FIELD_ORDER, ParsedPatch};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

pub(crate) const EVENT_FRAME_STRUCTURE_MERGED: &str = "asset.frame_structure_merged";
const DEFAULT_CONFLICT_DECISION_LIMIT: u32 = 50;
const MAX_CONFLICT_DECISION_LIMIT: u32 = 200;

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn missing_field(field: &str) -> ApiError {
    invalid(format!("missing field `{field}`"), field, "missing_field")
}

fn require_object<'a>(value: &'a Value, context: &str) -> Result<&'a Map<String, Value>, ApiError> {
    value.as_object().ok_or_else(|| {
        crate::process::params::invalid_params(format!("{context} must be an object"))
    })
}

// ---------------------------------------------------------------------------
// Conflict decision records
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn insert_conflict_decision(
    conn: &Connection,
    decision_id: &str,
    asset_id: &str,
    kind: ConflictDecisionKind,
    base_ref: &str,
    expected_ref: &str,
    result_ref: Option<&str>,
    choices: &Value,
    actor: &Value,
    created_at: &str,
    detail: &Value,
) -> Result<(), ApiError> {
    let choices_json = serde_json::to_string(choices)
        .map_err(|error| crate::storage::db::internal_error("conflict choices encode", error))?;
    let actor_json = serde_json::to_string(actor)
        .map_err(|error| crate::storage::db::internal_error("conflict actor encode", error))?;
    let detail_json = serde_json::to_string(detail)
        .map_err(|error| crate::storage::db::internal_error("conflict detail encode", error))?;
    crate::storage::db::map_db(
        "conflict decision insert",
        conn.execute(
            "INSERT INTO conflict_decisions(
                decision_id, asset_id, kind, base_ref, expected_ref, result_ref,
                choices_json, actor_json, created_at, detail_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                decision_id,
                asset_id,
                kind.as_str(),
                base_ref,
                expected_ref,
                result_ref,
                choices_json,
                actor_json,
                created_at,
                detail_json,
            ],
        ),
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// assets.merge_metadata
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(crate) struct ParsedMergeChoice {
    field: String,
    decision: MergeDecision,
    #[allow(dead_code)]
    has_value: bool,
    value: Option<Value>,
}

pub(crate) struct MetadataMergePrep {
    pub(crate) asset_id: String,
    pub(crate) base_revision: u64,
    pub(crate) expected_revision: u64,
    pub(crate) dry_run: bool,
    pub(crate) approval_id: Option<String>,
    pub(crate) patch: ParsedPatch,
    pub(crate) choices: Vec<ParsedMergeChoice>,
}

fn parse_metadata_choices(raw: Option<&Value>) -> Result<Vec<ParsedMergeChoice>, ApiError> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let Some(items) = raw.as_array() else {
        return Err(invalid(
            "choices must be an array",
            "choices",
            "invalid_type",
        ));
    };
    if items.len() > METADATA_FIELD_ORDER.len() {
        return Err(invalid(
            "choices may contain at most 10 entries",
            "choices",
            "too_long",
        ));
    }
    let mut choices: Vec<ParsedMergeChoice> = Vec::with_capacity(items.len());
    for item in items {
        let Some(object) = item.as_object() else {
            return Err(invalid(
                "choice must be an object",
                "choices",
                "invalid_type",
            ));
        };
        for key in object.keys() {
            if !matches!(key.as_str(), "field" | "decision" | "value") {
                return Err(crate::process::params::unknown_field(
                    key,
                    "assets.merge_metadata choice",
                ));
            }
        }
        let field = match object.get("field") {
            Some(Value::String(field)) if !field.is_empty() => field.clone(),
            Some(Value::String(_)) => {
                return Err(invalid(
                    "choice field must not be empty",
                    "field",
                    "invalid_value",
                ));
            }
            Some(_) => {
                return Err(invalid(
                    "choice field must be a string",
                    "field",
                    "invalid_type",
                ));
            }
            None => return Err(missing_field("field")),
        };
        if !METADATA_FIELD_ORDER.contains(&field.as_str()) {
            return Err(
                invalid(format!("unknown field `{field}`"), &field, "unknown_field")
                    .with_detail("value", field),
            );
        }
        if choices.iter().any(|choice| choice.field == field) {
            return Err(invalid(
                format!("duplicate choice for field `{field}`"),
                &field,
                "duplicate_choice",
            ));
        }
        let decision = match object.get("decision") {
            Some(Value::String(text)) => match text.as_str() {
                "local" => MergeDecision::Local,
                "current" => MergeDecision::Current,
                "manual" => MergeDecision::Manual,
                _ => {
                    return Err(invalid(
                        "decision must be local, current or manual",
                        "decision",
                        "invalid_value",
                    )
                    .with_detail("value", text.clone()));
                }
            },
            Some(_) => {
                return Err(invalid(
                    "decision must be a string",
                    "decision",
                    "invalid_type",
                ));
            }
            None => return Err(missing_field("decision")),
        };
        let value_entry = object.get("value");
        let has_value = value_entry.is_some();
        if decision == MergeDecision::Manual && !has_value {
            return Err(invalid(
                format!("manual decision for `{field}` requires a value"),
                &field,
                "missing_value",
            ));
        }
        choices.push(ParsedMergeChoice {
            field,
            decision,
            has_value,
            value: value_entry.cloned(),
        });
    }
    Ok(choices)
}

fn parse_metadata_merge(values: &Value) -> Result<MetadataMergePrep, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &[
            "asset_id",
            "base_revision",
            "expected_revision",
            "patch",
            "choices",
            "dry_run",
            "approval_id",
        ],
        "assets.merge_metadata params",
    )?;
    let object = require_object(values, "params")?;
    let asset_id = match object.get("asset_id") {
        Some(value) => {
            crate::process::params::require_string(value, "asset_id", false)?.to_string()
        }
        None => return Err(missing_field("asset_id")),
    };
    let base_revision = match object.get("base_revision") {
        Some(value) => value.as_u64().ok_or_else(|| {
            invalid(
                "base_revision must be a non-negative integer",
                "base_revision",
                "invalid_type",
            )
        })?,
        None => return Err(missing_field("base_revision")),
    };
    let expected_revision = match object.get("expected_revision") {
        Some(value) => value.as_u64().ok_or_else(|| {
            invalid(
                "expected_revision must be a non-negative integer",
                "expected_revision",
                "invalid_type",
            )
        })?,
        None => return Err(missing_field("expected_revision")),
    };
    let dry_run = crate::process::params::optional_bool(object, "dry_run")?.unwrap_or(false);
    let approval_id = crate::metadata::commands::parse_optional_approval_id(object, dry_run)?;
    let raw_patch = object
        .get("patch")
        .cloned()
        .ok_or_else(|| missing_field("patch"))?;
    let patch = crate::metadata::parse_patch(&raw_patch)?;
    crate::metadata::check_self_relations(&patch, &asset_id)?;
    let choices = parse_metadata_choices(object.get("choices"))?;
    Ok(MetadataMergePrep {
        asset_id,
        base_revision,
        expected_revision,
        dry_run,
        approval_id,
        patch,
        choices,
    })
}

/// Parses action parameters supplied to `approval.request`; transport
/// controls such as `dry_run` and `approval_id` are rejected there.
pub(crate) fn parse_metadata_merge_request(values: &Value) -> Result<MetadataMergePrep, ApiError> {
    let parsed = parse_metadata_merge(values)?;
    if parsed.dry_run {
        return Err(invalid(
            "dry_run is not allowed in approval action params",
            "dry_run",
            "field_not_allowed",
        ));
    }
    Ok(parsed)
}

/// Canonical merge parameters shared by approval requests and bound retries.
/// `approval_id` and `dry_run` are transport controls and never part of the
/// approved payload digest.
pub(crate) fn normalized_metadata_merge_params(values: &Value) -> Result<Value, ApiError> {
    let parsed = parse_metadata_merge(values)?;
    let object = require_object(values, "params")?;
    let patch = object.get("patch").cloned().unwrap_or_else(|| json!({}));
    let mut normalized = Map::new();
    normalized.insert("asset_id".to_string(), Value::String(parsed.asset_id));
    normalized.insert("base_revision".to_string(), json!(parsed.base_revision));
    normalized.insert(
        "expected_revision".to_string(),
        json!(parsed.expected_revision),
    );
    normalized.insert("patch".to_string(), patch);
    if let Some(choices) = object.get("choices") {
        normalized.insert("choices".to_string(), choices.clone());
    }
    Ok(Value::Object(normalized))
}

struct MergePlanEntry {
    field: String,
    decision: MergeDecision,
    selected: Option<Value>,
    base: Value,
    local: Value,
    current: Value,
}

fn all_descriptive_fields() -> Vec<String> {
    METADATA_FIELD_ORDER
        .iter()
        .map(|field| (*field).to_string())
        .collect()
}

fn relation_array_filtered(
    conn: &Connection,
    scope: &crate::access::AccessScope,
    value: &Value,
) -> Result<Value, ApiError> {
    let Some(items) = value.as_array() else {
        return Ok(value.clone());
    };
    let mut visible = Vec::with_capacity(items.len());
    for item in items {
        let Some(asset_id) = item.get("asset_id").and_then(Value::as_str) else {
            continue;
        };
        if !scope.is_restricted() || scope.can_read_asset_by_id(conn, asset_id)? {
            visible.push(item.clone());
        }
    }
    Ok(Value::Array(visible))
}

fn filter_choice_value(
    conn: &Connection,
    scope: &crate::access::AccessScope,
    field: &str,
    value: &mut Value,
) -> Result<(), ApiError> {
    if field == "relations" {
        *value = relation_array_filtered(conn, scope, value)?;
    }
    Ok(())
}

fn sanitize_metadata_merge_replay(
    conn: &Connection,
    auth: &AuthContext,
    stored: Value,
) -> Result<Value, ApiError> {
    let mut result: MetadataMergeResult =
        serde_json::from_value(stored.clone()).map_err(|error| {
            crate::storage::db::internal_error("metadata merge replay decode", error)
        })?;
    if auth.is_admin() {
        return Ok(stored);
    }
    let scope = crate::access::AccessScope::load(conn, auth)?;
    if scope.is_unrestricted() {
        return Ok(stored);
    }
    let asset = assets::load_asset(conn, &result.asset_id)?
        .filter(|asset| asset.lifecycle != shiori_api::LifecycleState::Purged)
        .filter(|asset| scope.can_read_asset(&asset.asset_id, &asset.placement_path));
    let Some(asset) = asset else {
        return Err(assets::not_found_error());
    };
    if let Some(view) = result.metadata.as_mut() {
        scope.filter_metadata_view(conn, &asset.asset_id, &asset.placement_path, view)?;
    }
    result
        .applied_fields
        .retain(|field| scope.can_read_field(&asset.asset_id, &asset.placement_path, field));
    let mut conflicts = Vec::with_capacity(result.conflicts.len());
    for mut conflict in result.conflicts.drain(..) {
        if !scope.can_read_field(&asset.asset_id, &asset.placement_path, &conflict.field) {
            continue;
        }
        filter_choice_value(conn, &scope, &conflict.field, &mut conflict.base)?;
        filter_choice_value(conn, &scope, &conflict.field, &mut conflict.local)?;
        filter_choice_value(conn, &scope, &conflict.field, &mut conflict.current)?;
        conflicts.push(conflict);
    }
    result.conflicts = conflicts;
    let mut decisions = Vec::with_capacity(result.decisions.len());
    for mut decision in result.decisions.drain(..) {
        if !scope.can_read_field(&asset.asset_id, &asset.placement_path, &decision.field) {
            continue;
        }
        if let Some(value) = decision.chosen_value.as_mut() {
            filter_choice_value(conn, &scope, &decision.field, value)?;
        }
        decisions.push(decision);
    }
    result.decisions = decisions;
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("metadata merge replay encode", error))
}

pub(crate) fn merge_metadata(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    let result = merge_metadata_inner(state, auth, values, idempotency_key, request_id);
    let audit_written = result.is_ok();
    (result, audit_written)
}

fn merge_metadata_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "assets.merge_metadata";
    let parsed = parse_metadata_merge(values)?;
    if parsed.approval_id.is_some()
        && let Err(error) = crate::approvals::expire_due(state)
    {
        return Err(error);
    }
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if !parsed.dry_run
        && let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        let value = sanitize_metadata_merge_replay(&tx, auth, replayed)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        return Ok(value);
    }
    let approval_row = match &parsed.approval_id {
        Some(approval_id) => {
            let normalized_params = normalized_metadata_merge_params(values)?;
            let current_preview = crate::approvals::recompute_preview_snapshot(
                &tx,
                crate::approvals::ACTION_MERGE_METADATA,
                &normalized_params,
                now,
            )?;
            Some(crate::approvals::resolve_retry_tx(
                &tx,
                auth,
                crate::approvals::ACTION_MERGE_METADATA,
                approval_id,
                &normalized_params,
                current_preview.as_ref(),
                now,
                &now_text,
            )?)
        }
        None => None,
    };

    let normalizer = crate::metadata::controlled_terms::load_normalizer(&tx)?;
    let resolved_patch = crate::metadata::resolve_patch(&parsed.patch, &normalizer)?;
    let asset = crate::metadata::commands::load_active_asset(&tx, auth, &parsed.asset_id)??;
    crate::metadata::commands::metadata_access_error(&tx, auth, &asset, &[])?;
    if asset.metadata_revision != parsed.expected_revision {
        let error = crate::metadata::commands::stale_revision_error_for_auth(&tx, auth, &asset)?;
        return Err(error);
    }
    if parsed.base_revision < 1 || parsed.base_revision > asset.metadata_revision {
        return Err(invalid(
            "base_revision must be between 1 and the current metadata revision",
            "base_revision",
            "invalid_base_revision",
        )
        .with_detail("current_revision", asset.metadata_revision));
    }
    let touched: Vec<String> = parsed
        .patch
        .touched_fields()
        .into_iter()
        .map(str::to_string)
        .collect();
    crate::metadata::commands::metadata_access_error(&tx, auth, &asset, &touched)?;

    let base_fields = if parsed.base_revision == asset.metadata_revision {
        asset.metadata.clone()
    } else {
        let fields = all_descriptive_fields();
        let mut base = crate::metadata::commands::reconstruct_fields_at(
            &tx,
            &asset.asset_id,
            parsed.base_revision,
            &fields,
        )?;
        // Reconstruction only replays descriptive fields; collections are not
        // part of metadata patches or merge comparisons.
        base.collections = Vec::new();
        base
    };
    let local_fields = crate::metadata::apply_patch(&base_fields, &resolved_patch)?.fields;
    let scope = crate::access::AccessScope::load(&tx, auth)?;

    let choice_map: HashMap<String, &ParsedMergeChoice> = parsed
        .choices
        .iter()
        .map(|choice| (choice.field.clone(), choice))
        .collect();
    let mut conflicts_all: Vec<String> = Vec::new();
    let mut unresolved: Vec<MetadataMergeConflict> = Vec::new();
    let mut plan: Vec<MergePlanEntry> = Vec::new();
    for field in METADATA_FIELD_ORDER {
        let base_val =
            crate::metadata::field_value_json(&base_fields, field).unwrap_or(Value::Null);
        let local_val =
            crate::metadata::field_value_json(&local_fields, field).unwrap_or(Value::Null);
        let current_val =
            crate::metadata::field_value_json(&asset.metadata, field).unwrap_or(Value::Null);
        if local_val == base_val {
            continue;
        }
        if current_val == base_val || local_val == current_val {
            plan.push(MergePlanEntry {
                field: (*field).to_string(),
                decision: MergeDecision::Local,
                selected: Some(local_val.clone()),
                base: base_val,
                local: local_val,
                current: current_val,
            });
            continue;
        }
        conflicts_all.push((*field).to_string());
        match choice_map.get(*field) {
            None => {
                let mut conflict = MetadataMergeConflict {
                    field: (*field).to_string(),
                    base: base_val,
                    local: local_val,
                    current: current_val,
                };
                filter_choice_value(&tx, &scope, &conflict.field, &mut conflict.base)?;
                filter_choice_value(&tx, &scope, &conflict.field, &mut conflict.local)?;
                filter_choice_value(&tx, &scope, &conflict.field, &mut conflict.current)?;
                unresolved.push(conflict);
            }
            Some(choice) => {
                let (decision, final_value) = match choice.decision {
                    MergeDecision::Local => (MergeDecision::Local, local_val.clone()),
                    MergeDecision::Current => (MergeDecision::Current, current_val.clone()),
                    MergeDecision::Manual => {
                        let raw = choice.value.clone().unwrap_or(Value::Null);
                        let normalized = crate::metadata::normalize_field_value(
                            field,
                            &raw,
                            &normalizer,
                            &asset.asset_id,
                        )?;
                        (MergeDecision::Manual, normalized.unwrap_or(Value::Null))
                    }
                };
                plan.push(MergePlanEntry {
                    field: (*field).to_string(),
                    decision,
                    selected: Some(final_value),
                    base: base_val,
                    local: local_val,
                    current: current_val,
                });
            }
        }
    }
    for choice in &parsed.choices {
        if !conflicts_all.iter().any(|field| field == &choice.field) {
            return Err(invalid(
                format!("field `{}` has no conflict to resolve", choice.field),
                &choice.field,
                "field_not_conflicting",
            ));
        }
    }

    if !unresolved.is_empty() {
        let metadata = crate::metadata::commands::load_metadata_view_for_auth(&tx, auth, &asset)?;
        let result = MetadataMergeResult {
            asset_id: asset.asset_id.clone(),
            base_revision: parsed.base_revision,
            expected_revision: parsed.expected_revision,
            dry_run: parsed.dry_run,
            status: MetadataMergeStatus::NeedsResolution,
            conflicts: unresolved,
            applied_fields: Vec::new(),
            decisions: Vec::new(),
            revision: Some(asset.metadata_revision),
            metadata: Some(metadata),
        };
        drop(tx);
        drop(conn);
        return serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error));
    }

    let mut new_fields = asset.metadata.clone();
    for entry in &plan {
        let value = entry.selected.clone().unwrap_or(Value::Null);
        crate::metadata::set_field_from_json(&mut new_fields, &entry.field, &value);
    }
    let diff = crate::metadata::diff_fields(&asset.metadata, &new_fields)?;
    let applied_fields = diff.changed_fields.clone();
    let decisions: Vec<MetadataMergeDecision> = plan
        .iter()
        .map(|entry| {
            let chosen =
                crate::metadata::field_value_json(&new_fields, &entry.field).unwrap_or(Value::Null);
            MetadataMergeDecision {
                field: entry.field.clone(),
                decision: entry.decision,
                chosen_value: Some(chosen),
            }
        })
        .collect();
    let full_metadata = assets::load_metadata_view(&tx, &asset)?;

    if approval_row.is_none()
        && let Err(error) = crate::metadata::field_policy::check_field_policies(&tx, &touched, auth)
    {
        let normalized_params = normalized_metadata_merge_params(values)?;
        let preview = crate::approvals::metadata_preview_snapshot(&tx, &asset, &touched)?;
        let error = crate::approvals::attach_restricted_approval_tx(
            &tx,
            auth,
            crate::approvals::ACTION_MERGE_METADATA,
            &normalized_params,
            &preview,
            parsed.dry_run,
            &now_text,
            request_id,
            error,
        )?;
        if parsed.dry_run {
            drop(tx);
            drop(conn);
        } else {
            // The rejection still commits a newly requested approval row.
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            drop(conn);
        }
        return Err(error);
    }

    if applied_fields.is_empty() {
        let result = MetadataMergeResult {
            asset_id: asset.asset_id.clone(),
            base_revision: parsed.base_revision,
            expected_revision: parsed.expected_revision,
            dry_run: parsed.dry_run,
            status: if parsed.dry_run {
                MetadataMergeStatus::WouldNoChanges
            } else {
                MetadataMergeStatus::NoChanges
            },
            conflicts: Vec::new(),
            applied_fields,
            decisions,
            revision: Some(asset.metadata_revision),
            metadata: Some(full_metadata),
        };
        let full_value = serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
        let response = sanitize_metadata_merge_replay(&tx, auth, full_value.clone())?;
        if parsed.dry_run {
            drop(tx);
        } else {
            if let Some(key) = idempotency_key {
                crate::storage::store::record_idempotency(
                    &tx,
                    &principal,
                    METHOD,
                    key,
                    &hash,
                    &full_value,
                    &now_text,
                    now + IDEMPOTENCY_RETENTION_SECONDS as i64,
                )?;
            }
            if let Some(row) = &approval_row {
                crate::approvals::consume_bound_retry_tx(
                    &tx,
                    row,
                    &full_value,
                    shiori_api::BatchStatus::Succeeded,
                    1,
                    0,
                    &now_text,
                    Some(&auth.event_actor()),
                )?;
            }
            crate::storage::db::map_db("transaction commit", tx.commit())?;
        }
        drop(conn);
        return Ok(response);
    }

    if let Some(error) =
        crate::metadata::commands::human_value_protection(&tx, &asset, &applied_fields, auth)?
    {
        return Err(error);
    }
    let relations_add: Vec<shiori_api::RelationRef> = new_fields
        .relations
        .iter()
        .filter(|relation| !asset.metadata.relations.contains(relation))
        .cloned()
        .collect();
    let relations_remove: Vec<shiori_api::RelationRef> = asset
        .metadata
        .relations
        .iter()
        .filter(|relation| !new_fields.relations.contains(relation))
        .cloned()
        .collect();
    if !relations_add.is_empty() || !relations_remove.is_empty() {
        let relations_patch = ParsedPatch {
            relations_add: (!relations_add.is_empty()).then_some(relations_add),
            relations_remove: (!relations_remove.is_empty()).then_some(relations_remove),
            ..ParsedPatch::default()
        };
        if let Some(error) = assets::check_relation_targets(&tx, &relations_patch)? {
            return Err(error);
        }
    }

    if parsed.dry_run {
        let result = MetadataMergeResult {
            asset_id: asset.asset_id.clone(),
            base_revision: parsed.base_revision,
            expected_revision: parsed.expected_revision,
            dry_run: true,
            status: MetadataMergeStatus::WouldMerge,
            conflicts: Vec::new(),
            applied_fields,
            decisions,
            revision: Some(asset.metadata_revision),
            metadata: Some(full_metadata),
        };
        let full_value = serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
        let response = sanitize_metadata_merge_replay(&tx, auth, full_value)?;
        drop(tx);
        drop(conn);
        return Ok(response);
    }

    let decision_id = uuid::Uuid::new_v4().to_string();
    let actor = auth.event_actor();
    let record_choices: Vec<Value> = plan
        .iter()
        .map(|entry| {
            let final_val =
                crate::metadata::field_value_json(&new_fields, &entry.field).unwrap_or(Value::Null);
            json!({
                "field": entry.field,
                "base": entry.base,
                "local": entry.local,
                "current": entry.current,
                "final": final_val,
                "decision": entry.decision.as_str(),
            })
        })
        .collect();
    let source = auth.field_source(&now_text, asset.current_version_id.as_deref());
    let resource = format!("asset:{}", asset.asset_id);
    let mut audit_detail = Map::new();
    audit_detail.insert("base_revision".to_string(), json!(parsed.base_revision));
    audit_detail.insert(
        "expected_revision".to_string(),
        json!(parsed.expected_revision),
    );
    audit_detail.insert("decision_id".to_string(), json!(decision_id));
    audit_detail.insert("decisions".to_string(), json!(decisions));
    if let Some(approval) = &approval_row {
        audit_detail.insert(
            "approval_id".to_string(),
            Value::String(approval.approval_id.clone()),
        );
    }
    let audit = auth.audit_record(
        &now_text,
        request_id,
        METHOD,
        Some(&resource),
        "ok",
        None,
        Value::Object(audit_detail),
    );
    let mut event_extra = Map::new();
    event_extra.insert("base_revision".to_string(), json!(parsed.base_revision));
    event_extra.insert(
        "expected_revision".to_string(),
        json!(parsed.expected_revision),
    );
    event_extra.insert("decisions".to_string(), json!(decisions));
    let commit = crate::metadata::commands::commit_metadata_change(
        &tx,
        &crate::metadata::commands::MetadataCommitRequest {
            asset: &asset,
            new_fields: &new_fields,
            source: &source,
            audit: Some(audit),
            event_type: crate::metadata::commands::EVENT_METADATA_MERGED,
            event_extra: Some(event_extra),
            actor: Some(actor.clone()),
            now_text: &now_text,
            explicit_tag_rewrite: true,
        },
    )?;
    insert_conflict_decision(
        &tx,
        &decision_id,
        &asset.asset_id,
        ConflictDecisionKind::Metadata,
        &parsed.base_revision.to_string(),
        &parsed.expected_revision.to_string(),
        Some(&commit.revision.to_string()),
        &Value::Array(record_choices.clone()),
        &actor,
        &now_text,
        &json!({
            "asset_id": asset.asset_id,
            "base_revision": parsed.base_revision,
            "expected_revision": parsed.expected_revision,
            "result_revision": commit.revision,
            "changed_fields": commit.changed_fields,
            "decisions": decisions,
        }),
    )?;
    crate::storage::store::bump_index_generation(&tx)?;
    let mut updated = asset.clone();
    updated.metadata = crate::metadata::diff_fields(&asset.metadata, &new_fields)?.fields;
    updated.metadata_revision = commit.revision;
    updated.updated_at = now_text.clone();
    let full_updated_metadata = assets::load_metadata_view(&tx, &updated)?;
    let result = MetadataMergeResult {
        asset_id: asset.asset_id.clone(),
        base_revision: parsed.base_revision,
        expected_revision: parsed.expected_revision,
        dry_run: false,
        status: MetadataMergeStatus::Merged,
        conflicts: Vec::new(),
        applied_fields: commit.changed_fields.clone(),
        decisions,
        revision: Some(commit.revision),
        metadata: Some(full_updated_metadata),
    };
    let full_value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        crate::storage::store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &full_value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    if let Some(row) = &approval_row {
        crate::approvals::consume_bound_retry_tx(
            &tx,
            row,
            &full_value,
            shiori_api::BatchStatus::Succeeded,
            1,
            0,
            &now_text,
            Some(&auth.event_actor()),
        )?;
    }
    let response = sanitize_metadata_merge_replay(&tx, auth, full_value)?;
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(response)
}

// ---------------------------------------------------------------------------
// assets.merge_frame_structure
// ---------------------------------------------------------------------------

struct FrameMergePrep {
    asset_id: String,
    base_version_id: String,
    expected_version_id: String,
    frame_structure: FrameStructureSpec,
    choices: Vec<FrameStructureMergeDecision>,
    dry_run: bool,
}

fn parse_frame_choices(raw: Option<&Value>) -> Result<Vec<FrameStructureMergeDecision>, ApiError> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let Some(items) = raw.as_array() else {
        return Err(invalid(
            "choices must be an array",
            "choices",
            "invalid_type",
        ));
    };
    if items.len() > 64 {
        return Err(invalid(
            "choices may contain at most 64 entries",
            "choices",
            "too_long",
        ));
    }
    let mut choices = Vec::with_capacity(items.len());
    for item in items {
        let Some(object) = item.as_object() else {
            return Err(invalid(
                "choice must be an object",
                "choices",
                "invalid_type",
            ));
        };
        for key in object.keys() {
            if !matches!(key.as_str(), "field" | "decision" | "value") {
                return Err(crate::process::params::unknown_field(
                    key,
                    "assets.merge_frame_structure choice",
                ));
            }
        }
        let field = match object.get("field") {
            None => None,
            Some(Value::String(field)) if !field.is_empty() && field.chars().count() <= 128 => {
                Some(field.clone())
            }
            Some(Value::String(_)) => {
                return Err(invalid(
                    "choice field must be 1 to 128 characters",
                    "field",
                    "invalid_value",
                ));
            }
            Some(_) => {
                return Err(invalid(
                    "choice field must be a string",
                    "field",
                    "invalid_type",
                ));
            }
        };
        let decision = match object.get("decision") {
            None => MergeDecision::Manual,
            Some(Value::String(text)) => match text.as_str() {
                "local" => MergeDecision::Local,
                "current" => MergeDecision::Current,
                "manual" => MergeDecision::Manual,
                _ => {
                    return Err(invalid(
                        "decision must be local, current or manual",
                        "decision",
                        "invalid_value",
                    )
                    .with_detail("value", text.clone()));
                }
            },
            Some(_) => {
                return Err(invalid(
                    "decision must be a string",
                    "decision",
                    "invalid_type",
                ));
            }
        };
        let value = object.get("value").cloned();
        choices.push(FrameStructureMergeDecision {
            field,
            decision,
            value,
        });
    }
    Ok(choices)
}

fn parse_frame_merge(values: &Value) -> Result<FrameMergePrep, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &[
            "asset_id",
            "base_version_id",
            "expected_version_id",
            "frame_structure",
            "choices",
            "dry_run",
        ],
        "assets.merge_frame_structure params",
    )?;
    let object = require_object(values, "params")?;
    let asset_id = match object.get("asset_id") {
        Some(value) => {
            crate::process::params::require_string(value, "asset_id", false)?.to_string()
        }
        None => return Err(missing_field("asset_id")),
    };
    let base_version_id = match object.get("base_version_id") {
        Some(value) => {
            crate::process::params::require_string(value, "base_version_id", false)?.to_string()
        }
        None => return Err(missing_field("base_version_id")),
    };
    let expected_version_id = match object.get("expected_version_id") {
        Some(value) => {
            crate::process::params::require_string(value, "expected_version_id", false)?.to_string()
        }
        None => return Err(missing_field("expected_version_id")),
    };
    let raw_structure = object
        .get("frame_structure")
        .cloned()
        .ok_or_else(|| missing_field("frame_structure"))?;
    let frame_structure: FrameStructureSpec = crate::process::params::deserialize(&raw_structure)?;
    let dry_run = crate::process::params::optional_bool(object, "dry_run")?.unwrap_or(false);
    let choices = parse_frame_choices(object.get("choices"))?;
    Ok(FrameMergePrep {
        asset_id,
        base_version_id,
        expected_version_id,
        frame_structure,
        choices,
        dry_run,
    })
}

fn merge_stale_version_error(
    asset_id: &str,
    current_version: &assets::VersionRow,
    base_version_id: &str,
) -> ApiError {
    ApiError::new(ErrorCode::StaleVersion, "asset version changed")
        .with_detail("base_version_id", base_version_id)
        .with_detail(
            "current",
            json!({
                "asset_id": asset_id,
                "current_version_id": current_version.version_id,
                "version_number": current_version.version_number,
                "frame_structure_summary": current_version.summary,
            }),
        )
}

fn base_version_belongs(
    conn: &Connection,
    asset_id: &str,
    version_id: &str,
) -> Result<bool, ApiError> {
    let count: i64 = crate::storage::db::map_db(
        "merge frame base version lookup",
        conn.query_row(
            "SELECT COUNT(*) FROM asset_versions WHERE version_id = ?1 AND asset_id = ?2",
            params![version_id, asset_id],
            |row| row.get(0),
        ),
    )?;
    Ok(count > 0)
}

fn validate_merge_frame_preconditions(
    conn: &Connection,
    auth: &AuthContext,
    parsed: &FrameMergePrep,
) -> Result<(assets::AssetRow, String, assets::VersionRow), ApiError> {
    let Some(asset) = assets::load_asset(conn, &parsed.asset_id)? else {
        return Err(assets::not_found_error());
    };
    assets::require_access_asset(conn, auth, &asset)?;
    match asset.lifecycle {
        shiori_api::LifecycleState::Purged => {
            return Err(assets::not_found_error().with_detail("reason", "asset_purged"));
        }
        shiori_api::LifecycleState::Trashed => return Err(assets::asset_not_active_error()),
        shiori_api::LifecycleState::Active => {}
    }
    if !base_version_belongs(conn, &asset.asset_id, &parsed.base_version_id)? {
        return Err(invalid(
            "base_version_id must be a historical version of this asset",
            "base_version_id",
            "invalid_base_version",
        ));
    }
    let current_version_id = asset
        .current_version_id
        .clone()
        .ok_or_else(assets::not_found_error)?;
    let current_version = assets::load_version(conn, &current_version_id)?
        .filter(|version| version.asset_id == asset.asset_id)
        .ok_or_else(assets::not_found_error)?;
    if current_version_id != parsed.expected_version_id {
        return Err(merge_stale_version_error(
            &asset.asset_id,
            &current_version,
            &parsed.base_version_id,
        ));
    }
    Ok((asset, current_version_id, current_version))
}

pub(crate) fn merge_frame_structure(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match merge_frame_structure_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn merge_frame_structure_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "assets.merge_frame_structure";
    let parsed = parse_frame_merge(values)?;
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);

    let (current_version_id, current_version) = {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if !parsed.dry_run
            && let Some(key) = idempotency_key
            && let Some(replayed) =
                crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            let value = sanitize_frame_merge_replay(state, &tx, auth, replayed)?;
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Ok(value);
        }
        let (_asset, current_version_id, current_version) =
            validate_merge_frame_preconditions(&tx, auth, &parsed)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        (current_version_id, current_version)
    };

    let file_infos = assets::version_file_infos(state, &current_version)?;
    let normalized = crate::assets::frames::normalize_frame_structure_with_files(
        &parsed.frame_structure,
        &file_infos,
    )?;
    let diff = assets::compute_frame_structure_diff(
        &current_version.frame_map,
        &current_version.sequences,
        &normalized.frame_map,
        &normalized.sequences,
    );
    let changed = diff.changed;

    if parsed.dry_run {
        let result = FrameStructureMergeResult {
            asset_id: parsed.asset_id,
            base_version_id: parsed.base_version_id,
            expected_version_id: parsed.expected_version_id,
            dry_run: true,
            status: if changed {
                FrameStructureMergeStatus::WouldMerge
            } else {
                FrameStructureMergeStatus::WouldNoChanges
            },
            version_id: None,
            version_number: None,
            summary: Some(normalized.summary),
            diff: Some(diff),
            decisions: parsed.choices,
        };
        return serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error));
    }

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        let value = sanitize_frame_merge_replay(state, &tx, auth, replayed)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(value);
    }
    let (asset, persisted_current, current_check) =
        validate_merge_frame_preconditions(&tx, auth, &parsed)?;
    if persisted_current != current_version_id {
        return Err(merge_stale_version_error(
            &asset.asset_id,
            &current_check,
            &parsed.base_version_id,
        ));
    }
    if !changed {
        let result = FrameStructureMergeResult {
            asset_id: parsed.asset_id,
            base_version_id: parsed.base_version_id,
            expected_version_id: parsed.expected_version_id,
            dry_run: false,
            status: FrameStructureMergeStatus::NoChanges,
            version_id: None,
            version_number: None,
            summary: Some(normalized.summary),
            diff: Some(diff),
            decisions: parsed.choices,
        };
        let value = serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
        let mut wrote = false;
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
            wrote = true;
        }
        if wrote {
            crate::process::fault::trigger("tx.after_authority_writes_before_commit");
            crate::storage::db::map_db("transaction commit", tx.commit())?;
        } else {
            drop(tx);
        }
        return Ok(value);
    }

    let next_version_number: i64 = crate::storage::db::map_db(
        "version number query",
        tx.query_row(
            "SELECT COALESCE(MAX(version_number), 0) + 1 FROM asset_versions WHERE asset_id = ?1",
            params![parsed.asset_id],
            |row| row.get(0),
        ),
    )?;
    let version_number = next_version_number.max(1) as u32;
    let version_id = uuid::Uuid::new_v4().to_string();
    let created_by = auth.actor_ref();
    let file_refs = current_version.file_refs.clone();
    let technical_facts = current_version.technical_facts.clone();
    assets::insert_version_row(
        &tx,
        &version_id,
        &parsed.asset_id,
        version_number,
        VersionOrigin::StructureUpdate,
        &now_text,
        &created_by,
        &file_refs,
        &technical_facts,
        &normalized.frame_map,
        &normalized.sequences,
        normalized.default_sequence.as_deref(),
        &normalized.summary,
    )?;
    crate::storage::db::map_db(
        "asset current version update",
        tx.execute(
            "UPDATE assets
             SET asset_class = ?1, current_version_id = ?2, updated_at = ?3
             WHERE asset_id = ?4",
            params![
                assets::asset_class_as_str(normalized.asset_class),
                version_id,
                now_text,
                parsed.asset_id
            ],
        ),
    )?;
    let asset = assets::load_asset(&tx, &parsed.asset_id)?.ok_or_else(assets::not_found_error)?;
    assets::require_access_asset(&tx, auth, &asset)?;
    crate::metadata::commands::invalidate_on_version_change_tx(
        &tx,
        &asset,
        &version_id,
        &now_text,
    )?;
    let version_view: VersionView = assets::VersionRow {
        version_id: version_id.clone(),
        asset_id: parsed.asset_id.clone(),
        version_number,
        origin: VersionOrigin::StructureUpdate,
        created_at: now_text.clone(),
        created_by,
        file_refs,
        technical_facts,
        frame_map: normalized.frame_map.clone(),
        sequences: normalized.sequences.clone(),
        default_sequence: normalized.default_sequence.clone(),
        summary: normalized.summary.clone(),
    }
    .view();
    let actor = auth.event_actor();
    let decision_id = uuid::Uuid::new_v4().to_string();
    let resource = format!("asset:{}", parsed.asset_id);
    let diff_value = serde_json::to_value(&diff)
        .map_err(|error| crate::storage::db::internal_error("diff encode", error))?;
    let summary_value = serde_json::to_value(&normalized.summary)
        .map_err(|error| crate::storage::db::internal_error("summary encode", error))?;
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
                "base_version_id": parsed.base_version_id,
                "expected_version_id": parsed.expected_version_id,
                "previous_version_id": persisted_current,
                "version_id": version_id,
                "version_number": version_number,
                "decision_id": decision_id,
                "slot_count": normalized.summary.slot_count,
                "empty_slot_count": normalized.summary.empty_slot_count,
                "playback_frame_count": normalized.summary.playback_frame_count,
                "asset_class": assets::asset_class_as_str(normalized.asset_class),
                "diff": diff_value,
                "diff_changed": changed,
                "decisions": parsed.choices,
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::analysis::on_version_created_tx(&tx, &parsed.asset_id, &version_id, &now_text)?;
    crate::storage::store::insert_outbox(
        &tx,
        "derived.version_stats",
        &json!({ "asset_id": parsed.asset_id, "version_id": version_id }),
        &now_text,
    )
    .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
    crate::storage::store::insert_outbox(
        &tx,
        "derived.preview",
        &json!({ "asset_id": parsed.asset_id, "version_id": version_id }),
        &now_text,
    )
    .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
    crate::storage::store::insert_event(
        &tx,
        "asset.version_created",
        &now_text,
        &json!({
            "asset_id": parsed.asset_id,
            "version_id": version_id,
            "version_number": version_number,
            "origin": "structure_update",
            "actor": actor,
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    crate::storage::store::insert_event(
        &tx,
        EVENT_FRAME_STRUCTURE_MERGED,
        &now_text,
        &json!({
            "asset_id": parsed.asset_id,
            "version_id": version_id,
            "version_number": version_number,
            "previous_version_id": persisted_current,
            "base_version_id": parsed.base_version_id,
            "expected_version_id": parsed.expected_version_id,
            "summary": summary_value,
            "diff": diff_value,
            "decisions": parsed.choices,
            "actor": actor,
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    insert_conflict_decision(
        &tx,
        &decision_id,
        &parsed.asset_id,
        ConflictDecisionKind::FrameStructure,
        &parsed.base_version_id,
        &parsed.expected_version_id,
        Some(&version_id),
        &json!({
            "summary": summary_value,
            "diff": diff_value,
            "choices": parsed.choices,
        }),
        &actor,
        &now_text,
        &json!({
            "asset_id": parsed.asset_id,
            "version_id": version_id,
            "version_number": version_number,
            "previous_version_id": persisted_current,
            "changed": changed,
            "summary": summary_value,
            "diff": diff_value,
        }),
    )?;
    crate::storage::store::bump_index_generation(&tx)?;
    let result = FrameStructureMergeResult {
        asset_id: parsed.asset_id.clone(),
        base_version_id: parsed.base_version_id,
        expected_version_id: parsed.expected_version_id,
        dry_run: false,
        status: FrameStructureMergeStatus::Merged,
        version_id: Some(version_id.clone()),
        version_number: Some(version_number),
        summary: Some(normalized.summary),
        diff: Some(diff),
        decisions: parsed.choices,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    let _ = version_view;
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

fn sanitize_frame_merge_replay(
    state: &CoreState,
    conn: &Connection,
    auth: &AuthContext,
    stored: Value,
) -> Result<Value, ApiError> {
    if auth.is_admin() {
        return Ok(stored);
    }
    let scope = crate::access::AccessScope::load(conn, auth)?;
    if scope.is_unrestricted() {
        return Ok(stored);
    }
    let Some(asset_id) = stored
        .get("asset_id")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return Ok(stored);
    };
    let readable = assets::load_asset(conn, &asset_id)?
        .filter(|asset| asset.lifecycle != shiori_api::LifecycleState::Purged)
        .is_some_and(|asset| scope.can_read_asset(&asset.asset_id, &asset.placement_path));
    if !readable {
        return Err(assets::not_found_error());
    }
    let _ = state;
    Ok(stored)
}

// ---------------------------------------------------------------------------
// admin.conflict_decisions.list
// ---------------------------------------------------------------------------

fn conflict_decision_choices(raw: &str) -> Vec<Value> {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(items)) => items,
        Ok(Value::Object(object)) => object
            .get("choices")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn conflict_decision_view(row: ConflictDecisionRow) -> ConflictDecisionView {
    ConflictDecisionView {
        decision_id: row.decision_id,
        asset_id: row.asset_id,
        kind: row.kind,
        base_ref: row.base_ref,
        expected_ref: row.expected_ref,
        result_ref: row.result_ref,
        choices: conflict_decision_choices(&row.choices_json),
        actor: serde_json::from_str(&row.actor_json).unwrap_or(Value::Null),
        created_at: row.created_at,
        detail: serde_json::from_str(&row.detail_json).unwrap_or(Value::Null),
    }
}

struct ConflictDecisionRow {
    decision_id: String,
    asset_id: String,
    kind: ConflictDecisionKind,
    base_ref: String,
    expected_ref: String,
    result_ref: Option<String>,
    choices_json: String,
    actor_json: String,
    created_at: String,
    detail_json: String,
}

pub(crate) fn list_conflict_decisions(
    state: &CoreState,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    let result = list_conflict_decisions_inner(state, values);
    (result, false)
}

fn list_conflict_decisions_inner(state: &CoreState, values: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["asset_id", "kind", "limit", "cursor"],
        "admin.conflict_decisions.list params",
    )?;
    let object = require_object(values, "params")?;
    let asset_id =
        crate::process::params::optional_string(object, "asset_id", false)?.map(str::to_string);
    let kind = match object.get("kind") {
        None => None,
        Some(Value::String(text)) => match text.as_str() {
            "metadata" => Some(ConflictDecisionKind::Metadata),
            "frame_structure" => Some(ConflictDecisionKind::FrameStructure),
            _ => {
                return Err(invalid(
                    "kind must be metadata or frame_structure",
                    "kind",
                    "invalid_value",
                )
                .with_detail("value", text.clone()));
            }
        },
        Some(_) => {
            return Err(invalid("kind must be a string", "kind", "invalid_type"));
        }
    };
    let limit = match object.get("limit") {
        None => DEFAULT_CONFLICT_DECISION_LIMIT,
        Some(value) => {
            let Some(raw) = value.as_u64() else {
                return Err(invalid(
                    "limit must be a non-negative integer",
                    "limit",
                    "invalid_type",
                ));
            };
            if raw == 0 || raw > MAX_CONFLICT_DECISION_LIMIT as u64 {
                return Err(
                    invalid("limit must be between 1 and 200", "limit", "out_of_range")
                        .with_detail("min", 1)
                        .with_detail("max", MAX_CONFLICT_DECISION_LIMIT),
                );
            }
            raw as u32
        }
    };
    let cursor = match object.get("cursor") {
        None => None,
        Some(value) => {
            Some(crate::process::params::require_string(value, "cursor", false)?.to_string())
        }
    };
    let conn = state.db.lock();
    let mut sql = String::from(
        "SELECT decision_id, asset_id, kind, base_ref, expected_ref, result_ref,
                choices_json, actor_json, created_at, detail_json
         FROM conflict_decisions WHERE 1 = 1",
    );
    let mut binds: Vec<String> = Vec::new();
    if let Some(asset_id) = &asset_id {
        sql.push_str(" AND asset_id = ?");
        binds.push(asset_id.clone());
    }
    if let Some(kind) = kind {
        sql.push_str(" AND kind = ?");
        binds.push(kind.as_str().to_string());
    }
    if let Some(cursor) = &cursor {
        let created_at: Option<String> = crate::storage::db::map_db(
            "conflict decision cursor lookup",
            conn.query_row(
                "SELECT created_at FROM conflict_decisions WHERE decision_id = ?1",
                params![cursor],
                |row| row.get(0),
            )
            .optional(),
        )?;
        let Some(created_at) = created_at else {
            return Err(invalid(
                "cursor is not a known decision_id",
                "cursor",
                "invalid_cursor",
            ));
        };
        sql.push_str(" AND (created_at < ? OR (created_at = ? AND decision_id < ?))");
        binds.push(created_at.clone());
        binds.push(created_at);
        binds.push(cursor.clone());
    }
    sql.push_str(" ORDER BY created_at DESC, decision_id DESC LIMIT ?");
    let mut statement =
        crate::storage::db::map_db("conflict decision list prepare", conn.prepare(&sql))?;
    let mut all_binds: Vec<String> = binds;
    all_binds.push((limit as u64 + 1).to_string());
    let rows = statement
        .query_map(rusqlite::params_from_iter(all_binds), |row| {
            let kind_text: String = row.get(2)?;
            let kind = if kind_text == "metadata" {
                ConflictDecisionKind::Metadata
            } else {
                ConflictDecisionKind::FrameStructure
            };
            Ok(ConflictDecisionRow {
                decision_id: row.get(0)?,
                asset_id: row.get(1)?,
                kind,
                base_ref: row.get(3)?,
                expected_ref: row.get(4)?,
                result_ref: row.get(5)?,
                choices_json: row.get(6)?,
                actor_json: row.get(7)?,
                created_at: row.get(8)?,
                detail_json: row.get(9)?,
            })
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let mut rows = crate::storage::db::map_db("conflict decision list query", rows)?;
    let has_more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let next_cursor = if has_more {
        rows.last().map(|row| row.decision_id.clone())
    } else {
        None
    };
    let result = ConflictDecisionListResult {
        decisions: rows.into_iter().map(conflict_decision_view).collect(),
        has_more,
        next_cursor,
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}
