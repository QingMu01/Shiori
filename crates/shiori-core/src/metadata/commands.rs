//! Shared metadata commit path plus `assets.revert_metadata` and
//! `assets.review_metadata` (contract §8.25, §8.26).
//!
//! Every authoritative metadata change (`update_metadata`, revert, tag
//! promotion and its rollback/invalidation, later collection membership)
//! goes through [`commit_metadata_change`] so the asset row, field sources,
//! history, audit, outbox and event always change together.

use std::collections::BTreeMap;

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, BatchStatus, ErrorCode, FieldSource, FieldSourceKind, IDEMPOTENCY_RETENTION_SECONDS,
    MetadataFields, PrincipalKind, RevertMetadataParams, ReviewItemStatus,
    ReviewMetadataItemResult, ReviewMetadataParams, ReviewMetadataResult, ReviewStatus,
    UpdateMetadataItemResult, UpdateMetadataItemStatus, UpdateMetadataResult,
};

use crate::assets::{self, AssetRow};
use crate::metadata::METADATA_FIELD_ORDER;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

pub(crate) const EVENT_METADATA_UPDATED: &str = "asset.metadata_updated";
pub(crate) const EVENT_METADATA_REVERTED: &str = "asset.metadata_reverted";
pub(crate) const EVENT_METADATA_REVIEWED: &str = "asset.metadata_reviewed";
pub(crate) const EVENT_METADATA_MERGED: &str = "asset.metadata_merged";

fn encode<T: Serialize>(value: &T, context: &str) -> Result<String, ApiError> {
    serde_json::to_string(value).map_err(|error| crate::storage::db::internal_error(context, error))
}

pub(crate) fn batch_status(success_count: u32, failure_count: u32) -> BatchStatus {
    if failure_count == 0 {
        BatchStatus::Succeeded
    } else if success_count == 0 {
        BatchStatus::Failed
    } else {
        BatchStatus::Partial
    }
}

pub(crate) fn is_descriptive_field(name: &str) -> bool {
    METADATA_FIELD_ORDER.contains(&name)
}

// ---------------------------------------------------------------------------
// Shared commit
// ---------------------------------------------------------------------------

/// One authoritative metadata revision. `audit.detail` is extended with the
/// revision numbers and changed fields; `event_extra` is merged into the
/// event payload.
pub(crate) struct MetadataCommitRequest<'a> {
    pub asset: &'a AssetRow,
    pub new_fields: &'a MetadataFields,
    /// Source recorded for every changed field and for the history entry.
    pub source: &'a FieldSource,
    /// Audit record written with the revision; collections operations write
    /// one operation-level audit themselves and pass `None` per asset.
    pub audit: Option<crate::storage::store::AuditRecord<'a>>,
    pub event_type: &'a str,
    pub event_extra: Option<Map<String, Value>>,
    /// Collaboration actor summary (principal/session/adapter) embedded in the
    /// event payload; audit already carries the same identity columns.
    pub actor: Option<Value>,
    pub now_text: &'a str,
    /// Human, AI or administrator patches rewrite the whole tags field, so
    /// existing promotion ownership becomes explicit and survives version
    /// changes. Promotion/rollback/invalidation paths manage rows themselves.
    pub explicit_tag_rewrite: bool,
}

pub(crate) struct MetadataCommit {
    pub revision: u64,
    pub changed_fields: Vec<String>,
}

/// Writes a new metadata revision for `request.asset` inside the caller's
/// transaction and returns the new revision. `collections` rows are managed
/// by `collections.update` itself; here they only enter history and sources.
/// Index generation is bumped by the command, once per batch.
pub(crate) fn commit_metadata_change(
    conn: &Connection,
    request: &MetadataCommitRequest<'_>,
) -> Result<MetadataCommit, ApiError> {
    let asset = request.asset;
    let diff = crate::metadata::diff_fields(&asset.metadata, request.new_fields)?;
    if diff.changed_fields.is_empty() {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "metadata commit without changes",
        ));
    }
    let new_revision = asset.metadata_revision.saturating_add(1);
    let fields = &diff.fields;
    crate::storage::db::map_db(
        "asset metadata update",
        conn.execute(
            "UPDATE assets SET
                title = ?1, summary = ?2, description = ?3, category = ?4, series = ?5,
                applicable_scenes_json = ?6, avoid_scenes_json = ?7, notes = ?8, tags_json = ?9,
                metadata_revision = ?10, updated_at = ?11
             WHERE asset_id = ?12",
            params![
                fields.title,
                fields.summary,
                fields.description,
                fields.category,
                fields.series,
                encode(&fields.applicable_scenes, "scene encode")?,
                encode(&fields.avoid_scenes, "scene encode")?,
                fields.notes,
                encode(&fields.tags, "tags encode")?,
                new_revision as i64,
                request.now_text,
                asset.asset_id,
            ],
        ),
    )?;
    let source_json = encode(request.source, "field source encode")?;
    if diff.changed_fields.iter().any(|field| field == "relations") {
        crate::storage::db::map_db(
            "asset relations clear",
            conn.execute(
                "DELETE FROM asset_relations WHERE asset_id = ?1",
                params![asset.asset_id],
            ),
        )?;
        for relation in &fields.relations {
            crate::storage::db::map_db(
                "asset relation insert",
                conn.execute(
                    "INSERT INTO asset_relations(asset_id, kind, target_asset_id, source_json)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![
                        asset.asset_id,
                        relation.kind.as_str(),
                        relation.asset_id,
                        source_json
                    ],
                ),
            )?;
        }
    }
    for field in &diff.changed_fields {
        upsert_field_source(conn, &asset.asset_id, field, &source_json)?;
    }
    if request.explicit_tag_rewrite && diff.changed_fields.iter().any(|field| field == "tags") {
        crate::metadata::tag_promotion::mark_explicit_tags_rewrite_tx(
            conn,
            &asset.asset_id,
            request.now_text,
        )?;
    }
    crate::storage::db::map_db(
        "metadata history insert",
        conn.execute(
            "INSERT INTO metadata_history(asset_id, revision, at, source_json, changes_json)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                asset.asset_id,
                new_revision as i64,
                request.now_text,
                source_json,
                encode(&diff.changes, "metadata changes encode")?,
            ],
        ),
    )?;

    if let Some(base) = &request.audit {
        let mut detail = match &base.detail {
            Value::Object(map) => map.clone(),
            _ => Map::new(),
        };
        detail.insert(
            "previous_metadata_revision".to_string(),
            Value::from(asset.metadata_revision),
        );
        detail.insert("metadata_revision".to_string(), Value::from(new_revision));
        detail.insert("changed_fields".to_string(), json!(diff.changed_fields));
        let audit = crate::storage::store::AuditRecord {
            at: base.at,
            principal_kind: base.principal_kind,
            principal_id: base.principal_id,
            session_id: base.session_id,
            adapter: base.adapter,
            request_id: base.request_id,
            command: base.command,
            resource: base.resource,
            result: base.result,
            error_code: base.error_code,
            detail: Value::Object(detail),
        };
        crate::storage::store::insert_audit(conn, &audit)
            .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    }
    crate::storage::store::insert_outbox(
        conn,
        "derived.metadata_stats",
        &json!({ "asset_id": asset.asset_id, "metadata_revision": new_revision }),
        request.now_text,
    )
    .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
    let mut event = Map::new();
    event.insert(
        "asset_id".to_string(),
        Value::String(asset.asset_id.clone()),
    );
    event.insert("metadata_revision".to_string(), Value::from(new_revision));
    event.insert(
        "previous_revision".to_string(),
        Value::from(asset.metadata_revision),
    );
    event.insert("changed_fields".to_string(), json!(diff.changed_fields));
    if let Some(actor) = &request.actor {
        event.insert("actor".to_string(), actor.clone());
    }
    if let Some(extra) = &request.event_extra {
        for (key, value) in extra {
            event.insert(key.clone(), value.clone());
        }
    }
    crate::storage::store::insert_event(
        conn,
        request.event_type,
        request.now_text,
        &Value::Object(event),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    if let Some(version_id) = asset.current_version_id.as_deref() {
        crate::analysis::on_metadata_updated_tx(
            conn,
            &asset.asset_id,
            version_id,
            request.now_text,
        )?;
    }
    Ok(MetadataCommit {
        revision: new_revision,
        changed_fields: diff.changed_fields,
    })
}

pub(crate) fn upsert_field_source(
    conn: &Connection,
    asset_id: &str,
    field: &str,
    source_json: &str,
) -> Result<(), ApiError> {
    crate::storage::db::map_db(
        "field source upsert",
        conn.execute(
            "INSERT INTO metadata_field_sources(asset_id, field, source_json)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(asset_id, field) DO UPDATE SET source_json = excluded.source_json",
            params![asset_id, field, source_json],
        ),
    )?;
    Ok(())
}

pub(crate) fn load_field_sources(
    conn: &Connection,
    asset_id: &str,
) -> Result<BTreeMap<String, FieldSource>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "field sources prepare",
        conn.prepare(
            "SELECT field, source_json FROM metadata_field_sources
             WHERE asset_id = ?1 ORDER BY field ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![asset_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let mut field_sources = BTreeMap::new();
    for (field, source_json) in crate::storage::db::map_db("field sources query", rows)? {
        let source: FieldSource = serde_json::from_str(&source_json)
            .map_err(|error| crate::storage::db::internal_error("field source decode", error))?;
        field_sources.insert(field, crate::metadata::with_default_review_status(source));
    }
    Ok(field_sources)
}

pub(crate) fn is_ai_subject(auth: &AuthContext) -> bool {
    auth.session()
        .is_some_and(|session| session.principal.kind == PrincipalKind::Ai)
}

/// Fields an AI session on the data channel may not change: a human or an
/// administrator wrote the current, non-missing value. Returns the error to
/// report, or `None` when everything is allowed.
pub(crate) fn human_value_protection(
    conn: &Connection,
    asset: &AssetRow,
    changed_fields: &[String],
    auth: &AuthContext,
) -> Result<Option<ApiError>, ApiError> {
    if !is_ai_subject(auth) {
        return Ok(None);
    }
    let sources = load_field_sources(conn, &asset.asset_id)?;
    let mut protected: Vec<&str> = Vec::new();
    for name in METADATA_FIELD_ORDER {
        if !changed_fields.iter().any(|changed| changed == name) {
            continue;
        }
        let Some(source) = sources.get(*name) else {
            continue;
        };
        if matches!(source.kind, FieldSourceKind::Human | FieldSourceKind::Admin)
            && !crate::metadata::field_missing(&asset.metadata, name)
        {
            protected.push(name);
        }
    }
    if protected.is_empty() {
        Ok(None)
    } else {
        Ok(Some(
            ApiError::new(
                ErrorCode::Conflict,
                "field value written by a human cannot be overwritten by an AI session",
            )
            .with_detail("reason", "human_value_protected")
            .with_detail("fields", protected),
        ))
    }
}

/// Outcome of one processed batch item.
pub(crate) struct BatchItem<T> {
    pub value: T,
    pub ok: bool,
    pub error: Option<ApiError>,
}

impl<T> BatchItem<T> {
    pub fn ok(value: T) -> Self {
        Self {
            value,
            ok: true,
            error: None,
        }
    }

    pub fn failed(value: T, error: ApiError) -> Self {
        Self {
            value,
            ok: false,
            error: Some(error),
        }
    }
}

fn atomic_abort_error(failures: Vec<Value>) -> ApiError {
    ApiError::new(ErrorCode::Conflict, "atomic batch aborted")
        .with_detail("reason", "atomic_batch_aborted")
        .with_detail("failures", failures)
}

/// Runs a metadata batch command inside one transaction: idempotent replay,
/// per-item processing, optional all-or-nothing semantics, index generation
/// bump, idempotency record and commit. `process` must not commit.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_metadata_batch<I, T, F, G>(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    method: &str,
    idempotency_key: Option<&str>,
    dry_run: bool,
    atomic: bool,
    bump_index: bool,
    approval_retry: Option<&crate::approvals::BoundRetrySpec>,
    items: Vec<I>,
    asset_id_of: impl Fn(&I) -> String,
    mut process: F,
    finish: G,
) -> Result<Value, ApiError>
where
    T: Serialize,
    F: FnMut(
        &Connection,
        &I,
        &str,
        &mut bool,
        Option<&crate::approvals::ApprovalRow>,
    ) -> Result<BatchItem<T>, ApiError>,
    G: FnOnce(Vec<T>, u32, u32) -> Result<Value, ApiError>,
{
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if !dry_run
        && let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, method, key, &hash, now)?
    {
        let replayed = sanitize_replayed_metadata_result(&tx, auth, replayed)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        return Ok(replayed);
    }

    let approval_row = match approval_retry {
        Some(spec) => {
            let current_preview = crate::approvals::recompute_preview_snapshot(
                &tx,
                spec.action,
                &spec.normalized_params,
                now,
            )?;
            Some(crate::approvals::resolve_retry_tx(
                &tx,
                auth,
                spec.action,
                &spec.approval_id,
                &spec.normalized_params,
                current_preview.as_ref(),
                now,
                &now_text,
            )?)
        }
        None => None,
    };
    let mut outcomes = Vec::with_capacity(items.len());
    let mut failures: Vec<Value> = Vec::new();
    let mut any_changed = false;
    for (index, item) in items.iter().enumerate() {
        let asset_id = asset_id_of(item);
        let outcome = process(
            &tx,
            item,
            &now_text,
            &mut any_changed,
            approval_row.as_ref(),
        )?;
        if !outcome.ok {
            failures.push(json!({
                "item_index": index,
                "asset_id": asset_id,
                "error": outcome.error.clone().unwrap_or_else(assets::not_found_error),
            }));
        }
        outcomes.push(outcome);
    }
    if atomic && !dry_run && !failures.is_empty() {
        // Dropping the transaction undoes every item, including the ones
        // that would have succeeded.
        drop(tx);
        drop(conn);
        return Err(atomic_abort_error(failures));
    }
    let success_count = outcomes.iter().filter(|item| item.ok).count() as u32;
    let failure_count = (outcomes.len() as u32).saturating_sub(success_count);
    let finished = outcomes.into_iter().map(|item| item.value).collect();
    let value = finish(finished, success_count, failure_count)?;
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

    if !dry_run {
        if any_changed && bump_index {
            crate::storage::store::bump_index_generation(&tx)?;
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
        if any_changed || approval_row.is_some() {
            crate::process::fault::trigger("tx.after_authority_writes_before_commit");
        }
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        if any_changed || approval_row.is_some() {
            crate::process::fault::trigger("response.after_commit_before_send");
        }
    } else {
        drop(tx);
    }
    Ok(value)
}

/// Loads the asset behind a metadata item with the shared per-item errors:
/// missing or purged → `not_found`, trashed → `asset_not_active`.
pub(crate) fn load_active_asset(
    conn: &Connection,
    auth: &AuthContext,
    asset_id: &str,
) -> Result<Result<AssetRow, ApiError>, ApiError> {
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return Ok(Err(assets::not_found_error()));
    };
    let scope = crate::access::AccessScope::load(conn, auth)?;
    if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
        return Ok(Err(assets::not_found_error()));
    }
    match asset.lifecycle {
        shiori_api::LifecycleState::Purged => Ok(Err(assets::not_found_error())),
        shiori_api::LifecycleState::Trashed => Ok(Err(assets::asset_not_active_error())),
        shiori_api::LifecycleState::Active => Ok(Ok(asset)),
    }
}

/// Returns the shared per-item access error: hidden assets report not found
/// and explicitly touched hidden fields report `field_out_of_scope`.
pub(crate) fn metadata_access_error(
    conn: &Connection,
    auth: &AuthContext,
    asset: &AssetRow,
    fields: &[String],
) -> Result<(), ApiError> {
    let scope = crate::access::AccessScope::load(conn, auth)?;
    if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
        return Err(assets::not_found_error());
    }
    for field in fields {
        if !scope.can_read_field(&asset.asset_id, &asset.placement_path, field) {
            return Err(crate::access::rights::field_out_of_scope(field));
        }
    }
    Ok(())
}

pub(crate) fn load_metadata_view_for_auth(
    conn: &Connection,
    auth: &AuthContext,
    asset: &AssetRow,
) -> Result<shiori_api::MetadataView, ApiError> {
    let mut view = assets::load_metadata_view(conn, asset)?;
    let scope = crate::access::AccessScope::load(conn, auth)?;
    scope.filter_metadata_view(conn, &asset.asset_id, &asset.placement_path, &mut view)?;
    Ok(view)
}

pub(crate) fn sanitize_replayed_metadata_result(
    conn: &Connection,
    auth: &AuthContext,
    mut value: Value,
) -> Result<Value, ApiError> {
    if auth.is_admin() {
        return Ok(value);
    }
    let scope = crate::access::AccessScope::load(conn, auth)?;
    if scope.is_unrestricted() {
        return Ok(value);
    }
    let Some(items) = value.get_mut("items").and_then(Value::as_array_mut) else {
        return Ok(value);
    };
    let not_found = serde_json::to_value(assets::not_found_error())
        .map_err(|error| crate::storage::db::internal_error("not found encode", error))?;
    for item in items {
        let Some(asset_id) = item
            .get("asset_id")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            continue;
        };
        let asset = assets::load_asset(conn, &asset_id)?;
        let visible_asset = match &asset {
            Some(asset)
                if asset.lifecycle != shiori_api::LifecycleState::Purged
                    && scope.can_read_asset(&asset.asset_id, &asset.placement_path) =>
            {
                Some(asset)
            }
            _ => None,
        };
        let Some(asset) = visible_asset else {
            if let Some(object) = item.as_object_mut() {
                object.remove("metadata");
                object.remove("metadata_revision");
                object.remove("skipped_fields");
                object.insert("changed_fields".to_string(), json!([]));
                object.insert("ok".to_string(), json!(false));
                object.insert("applied".to_string(), json!(false));
                if object.contains_key("status") {
                    object.insert("status".to_string(), json!("failed"));
                }
                object.insert("error".to_string(), not_found.clone());
            }
            continue;
        };
        if let Some(object) = item.as_object_mut()
            && let Some(metadata_value) = object.get("metadata").cloned()
            && let Ok(mut view) = serde_json::from_value::<shiori_api::MetadataView>(metadata_value)
        {
            scope.filter_metadata_view(conn, &asset.asset_id, &asset.placement_path, &mut view)?;
            object.insert(
                "metadata".to_string(),
                serde_json::to_value(view).map_err(|error| {
                    crate::storage::db::internal_error("metadata encode", error)
                })?,
            );
        }
        if let Some(object) = item.as_object_mut() {
            for key in ["changed_fields", "skipped_fields"] {
                let Some(Value::Array(items)) = object.get(key).cloned() else {
                    continue;
                };
                let visible: Vec<Value> = items
                    .into_iter()
                    .filter(|field| {
                        field.as_str().is_some_and(|name| {
                            scope.can_read_field(&asset.asset_id, &asset.placement_path, name)
                        })
                    })
                    .collect();
                object.insert(key.to_string(), Value::Array(visible));
            }
            if let Some(mut error_value) = object.get("error").cloned()
                && let Some(current) = error_value
                    .pointer_mut("/details/current")
                    .and_then(Value::as_object_mut)
                && let Some(metadata_value) = current.get("metadata").cloned()
                && let Ok(mut view) =
                    serde_json::from_value::<shiori_api::MetadataView>(metadata_value)
            {
                scope.filter_metadata_view(
                    conn,
                    &asset.asset_id,
                    &asset.placement_path,
                    &mut view,
                )?;
                current.insert(
                    "metadata".to_string(),
                    serde_json::to_value(view).map_err(|error| {
                        crate::storage::db::internal_error("metadata encode", error)
                    })?,
                );
                object.insert("error".to_string(), error_value);
            }
        }
    }
    Ok(value)
}

pub(crate) fn stale_revision_error_for_auth(
    conn: &Connection,
    auth: &AuthContext,
    asset: &AssetRow,
) -> Result<ApiError, ApiError> {
    let metadata = load_metadata_view_for_auth(conn, auth, asset)?;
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

// ---------------------------------------------------------------------------
// Batch parameter parsing shared by revert and review
// ---------------------------------------------------------------------------

struct BatchParsed<T> {
    dry_run: bool,
    atomic: bool,
    approval_id: Option<String>,
    approval_normalized: Option<Value>,
    items: Vec<T>,
}

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn missing_field(field: &str) -> ApiError {
    invalid(format!("missing field `{field}`"), field, "missing_field")
}

pub(crate) fn verify_single_item_approval(
    approval_id: &Option<String>,
    item_count: usize,
) -> Result<(), ApiError> {
    if approval_id.is_some() && item_count != 1 {
        return Err(invalid(
            "approval_id requires exactly one item",
            "items",
            "single_item_required",
        ));
    }
    Ok(())
}

pub(crate) fn parse_optional_approval_id(
    object: &serde_json::Map<String, Value>,
    dry_run: bool,
) -> Result<Option<String>, ApiError> {
    let value = match object.get("approval_id") {
        None => return Ok(None),
        Some(value) => value,
    };
    let Some(text) = value.as_str() else {
        return Err(invalid(
            "approval_id must be a string",
            "approval_id",
            "invalid_type",
        ));
    };
    if text.is_empty() {
        return Err(invalid(
            "approval_id must not be empty",
            "approval_id",
            "invalid_value",
        ));
    }
    if dry_run {
        return Err(invalid(
            "approval_id is not allowed with dry_run",
            "approval_id",
            "not_allowed_with_dry_run",
        ));
    }
    Ok(Some(text.to_string()))
}

/// Checks the envelope (`dry_run`, `atomic`, `items`) and the keys of every
/// item, and that `asset_id` / `expected_metadata_revision` are well formed.
pub(crate) fn parse_batch_envelope(
    values: &Value,
    method: &str,
    allowed_keys: &[&str],
    item_keys: &[&str],
) -> Result<(bool, bool, Vec<Value>), ApiError> {
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    for key in object.keys() {
        if !allowed_keys.contains(&key.as_str()) {
            return Err(crate::process::params::unknown_field(
                key,
                &format!("{method} params"),
            ));
        }
    }
    let dry_run = crate::process::params::optional_bool(object, "dry_run")?.unwrap_or(false);
    let atomic = crate::process::params::optional_bool(object, "atomic")?.unwrap_or(false);
    let raw_items =
        assets::validate_batch_items(values, allowed_keys, &format!("{method} params"))?;
    for raw in &raw_items {
        let item = raw
            .as_object()
            .ok_or_else(|| invalid("item must be an object", "items", "invalid_type"))?;
        for key in item.keys() {
            if !item_keys.contains(&key.as_str()) {
                return Err(crate::process::params::unknown_field(
                    key,
                    &format!("{method} item"),
                ));
            }
        }
        let asset_id_value = item
            .get("asset_id")
            .ok_or_else(|| missing_field("asset_id"))?;
        crate::process::params::require_string(asset_id_value, "asset_id", false)?;
        let revision_value = item
            .get("expected_metadata_revision")
            .ok_or_else(|| missing_field("expected_metadata_revision"))?;
        if revision_value.as_u64().is_none() {
            return Err(invalid(
                "expected_metadata_revision must be a non-negative integer",
                "expected_metadata_revision",
                "invalid_type",
            ));
        }
    }
    Ok((dry_run, atomic, raw_items))
}

fn item_member<'a>(object: &'a serde_json::Map<String, Value>, key: &str) -> &'a Value {
    object.get(key).unwrap_or(&Value::Null)
}

/// Validates a `fields` list of descriptive field names: non-empty, at most
/// [`MAX_FIELD_NAMES`], every name known, duplicates dropped, fixed order.
pub(crate) fn parse_field_names(raw: &Value) -> Result<Vec<String>, ApiError> {
    let Some(items) = raw.as_array() else {
        return Err(invalid(
            "fields must be an array of strings",
            "fields",
            "invalid_type",
        ));
    };
    let mut names: Vec<&str> = Vec::with_capacity(items.len());
    for item in items {
        let Some(name) = item.as_str() else {
            return Err(invalid(
                "fields must be an array of strings",
                "fields",
                "invalid_type",
            ));
        };
        if !is_descriptive_field(name) {
            return Err(
                invalid(format!("unknown field `{name}`"), "fields", "unknown_field")
                    .with_detail("value", name),
            );
        }
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.is_empty() {
        return Err(invalid(
            "fields must not be empty",
            "fields",
            "empty_fields",
        ));
    }
    if names.len() > 10 {
        return Err(invalid(
            "fields may contain at most 10 entries",
            "fields",
            "too_long",
        ));
    }
    Ok(METADATA_FIELD_ORDER
        .iter()
        .copied()
        .filter(|field| names.contains(field))
        .map(|field| field.to_string())
        .collect())
}

fn all_descriptive_fields() -> Vec<String> {
    METADATA_FIELD_ORDER
        .iter()
        .map(|field| (*field).to_string())
        .collect()
}

// ---------------------------------------------------------------------------
// assets.revert_metadata
// ---------------------------------------------------------------------------

struct RevertPrep {
    asset_id: String,
    expected_revision: u64,
    to_revision: u64,
    /// `Ok(None)` reverts every descriptive field; `Err` is the per-item
    /// `invalid_request` for a bad `fields` list.
    fields: Result<Option<Vec<String>>, ApiError>,
    normalized_item: Value,
}

fn parse_revert(values: &Value) -> Result<BatchParsed<RevertPrep>, ApiError> {
    const METHOD: &str = "assets.revert_metadata";
    let (dry_run, atomic, raw_items) = parse_batch_envelope(
        values,
        METHOD,
        &["dry_run", "atomic", "approval_id", "items"],
        &[
            "asset_id",
            "expected_metadata_revision",
            "to_revision",
            "fields",
        ],
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let approval_id = parse_optional_approval_id(object, dry_run)?;
    verify_single_item_approval(&approval_id, raw_items.len())?;
    let approval_normalized = match &approval_id {
        Some(_) => Some(crate::approvals::normalized_revert_command_params(values)?),
        None => None,
    };
    let mut items = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        let object = raw
            .as_object()
            .ok_or_else(|| invalid("item must be an object", "items", "invalid_type"))?;
        let asset_id = item_member(object, "asset_id")
            .as_str()
            .unwrap_or_default()
            .to_string();
        let expected_revision = item_member(object, "expected_metadata_revision")
            .as_u64()
            .unwrap_or_default();
        let to_revision = match object.get("to_revision") {
            None => return Err(missing_field("to_revision")),
            Some(value) => value.as_u64().ok_or_else(|| {
                invalid(
                    "to_revision must be a non-negative integer",
                    "to_revision",
                    "invalid_type",
                )
            })?,
        };
        let fields = match object.get("fields") {
            None => Ok(None),
            Some(raw_fields) => parse_field_names(raw_fields).map(Some),
        };
        let normalized_fields = fields.as_ref().ok().and_then(|fields| fields.as_deref());
        let normalized_item = crate::approvals::normalized_revert_item_value(
            &asset_id,
            expected_revision,
            to_revision,
            normalized_fields,
        );
        items.push(RevertPrep {
            asset_id,
            expected_revision,
            to_revision,
            fields,
            normalized_item,
        });
    }
    let _: RevertMetadataParams = crate::process::params::deserialize(values)?;
    Ok(BatchParsed {
        dry_run,
        atomic,
        approval_id,
        approval_normalized,
        items,
    })
}

fn revert_failed(item: &RevertPrep, error: ApiError) -> BatchItem<UpdateMetadataItemResult> {
    BatchItem::failed(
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

fn revert_succeeded(
    item: &RevertPrep,
    status: UpdateMetadataItemStatus,
    applied: bool,
    changed_fields: Vec<String>,
    metadata_revision: u64,
    metadata: shiori_api::MetadataView,
) -> BatchItem<UpdateMetadataItemResult> {
    BatchItem::ok(UpdateMetadataItemResult {
        asset_id: item.asset_id.clone(),
        ok: true,
        error: None,
        applied,
        status,
        changed_fields,
        skipped_fields: Vec::new(),
        metadata_revision: Some(metadata_revision),
        metadata: Some(metadata),
    })
}

/// Rebuilds the values `target` fields had at `to_revision` by replaying the
/// history up to that revision; anything never written stays missing.
pub(crate) fn reconstruct_fields_at(
    conn: &Connection,
    asset_id: &str,
    to_revision: u64,
    target: &[String],
) -> Result<MetadataFields, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "revert history prepare",
        conn.prepare(
            "SELECT changes_json FROM metadata_history
             WHERE asset_id = ?1 AND revision <= ?2 ORDER BY revision ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![asset_id, to_revision as i64], |row| {
            row.get::<_, String>(0)
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("revert history query", rows)?;
    let mut state = MetadataFields::default();
    for changes_json in rows {
        let changes: Vec<shiori_api::MetadataChange> = serde_json::from_str(&changes_json)
            .map_err(|error| crate::storage::db::internal_error("history changes decode", error))?;
        for change in changes {
            if target.contains(&change.field) {
                crate::metadata::set_field_from_json(&mut state, &change.field, &change.after);
            }
        }
    }
    Ok(state)
}

#[allow(clippy::too_many_arguments)]
fn process_revert_item(
    conn: &Connection,
    auth: &AuthContext,
    item: &RevertPrep,
    dry_run: bool,
    now_text: &str,
    request_id: &str,
    any_changed: &mut bool,
    approval: Option<&crate::approvals::ApprovalRow>,
    defer_restricted_approval: bool,
) -> Result<BatchItem<UpdateMetadataItemResult>, ApiError> {
    let fields = match &item.fields {
        Ok(fields) => fields.clone().unwrap_or_else(all_descriptive_fields),
        Err(error) => return Ok(revert_failed(item, error.clone())),
    };
    let asset = match load_active_asset(conn, auth, &item.asset_id)? {
        Ok(asset) => asset,
        Err(error) => return Ok(revert_failed(item, error)),
    };
    if let Err(error) = metadata_access_error(conn, auth, &asset, &fields) {
        return Ok(revert_failed(item, error));
    }
    if asset.metadata_revision != item.expected_revision {
        return Ok(revert_failed(
            item,
            stale_revision_error_for_auth(conn, auth, &asset)?,
        ));
    }
    if item.to_revision < 1 || item.to_revision >= asset.metadata_revision {
        return Ok(revert_failed(
            item,
            invalid(
                "to_revision must be between 1 and the current revision minus one",
                "to_revision",
                "invalid_to_revision",
            ),
        ));
    }
    let restored = reconstruct_fields_at(conn, &asset.asset_id, item.to_revision, &fields)?;
    let mut new_fields = asset.metadata.clone();
    for field in &fields {
        let value = crate::metadata::field_value_json(&restored, field).unwrap_or(Value::Null);
        crate::metadata::set_field_from_json(&mut new_fields, field, &value);
    }
    let diff = crate::metadata::diff_fields(&asset.metadata, &new_fields)?;
    if diff.changed_fields.is_empty() {
        let status = if dry_run {
            UpdateMetadataItemStatus::WouldUnchanged
        } else {
            UpdateMetadataItemStatus::Unchanged
        };
        let metadata = load_metadata_view_for_auth(conn, auth, &asset)?;
        return Ok(revert_succeeded(
            item,
            status,
            false,
            Vec::new(),
            asset.metadata_revision,
            metadata,
        ));
    }
    if approval.is_none()
        && let Err(error) =
            crate::metadata::field_policy::check_field_policies(conn, &diff.changed_fields, auth)
    {
        let mut error = error;
        if !defer_restricted_approval {
            let fields: Vec<String> = match &item.fields {
                Ok(Some(fields)) => fields.clone(),
                _ => all_descriptive_fields(),
            };
            let preview = crate::approvals::metadata_preview_snapshot(conn, &asset, &fields)?;
            let normalized_params = json!({ "items": [item.normalized_item.clone()] });
            error = crate::approvals::attach_restricted_approval_tx(
                conn,
                auth,
                crate::approvals::ACTION_REVERT_METADATA,
                &normalized_params,
                &preview,
                dry_run,
                now_text,
                request_id,
                error,
            )?;
        }
        return Ok(revert_failed(item, error));
    }
    if let Some(error) = human_value_protection(conn, &asset, &diff.changed_fields, auth)? {
        return Ok(revert_failed(item, error));
    }
    let dry_metadata = if dry_run {
        Some(load_metadata_view_for_auth(conn, auth, &asset)?)
    } else {
        None
    };
    let source = auth.field_source(now_text, asset.current_version_id.as_deref());
    let resource = format!("asset:{}", asset.asset_id);
    let mut audit_detail = json!({ "to_revision": item.to_revision });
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
        "assets.revert_metadata",
        Some(&resource),
        "ok",
        None,
        audit_detail,
    );
    let commit = commit_metadata_change(
        conn,
        &MetadataCommitRequest {
            asset: &asset,
            new_fields: &diff.fields,
            source: &source,
            audit: Some(audit),
            event_type: EVENT_METADATA_REVERTED,
            event_extra: Some(Map::from_iter([(
                "to_revision".to_string(),
                Value::from(item.to_revision),
            )])),
            actor: Some(auth.event_actor()),
            now_text,
            explicit_tag_rewrite: true,
        },
    )?;
    if dry_run {
        let metadata = dry_metadata
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "dry run metadata unavailable"))?;
        return Ok(revert_succeeded(
            item,
            UpdateMetadataItemStatus::WouldUpdate,
            false,
            commit.changed_fields,
            asset.metadata_revision,
            metadata,
        ));
    }
    let mut updated = asset.clone();
    updated.metadata = diff.fields;
    updated.metadata_revision = commit.revision;
    updated.updated_at = now_text.to_string();
    let metadata = load_metadata_view_for_auth(conn, auth, &updated)?;
    *any_changed = true;
    Ok(revert_succeeded(
        item,
        UpdateMetadataItemStatus::Updated,
        true,
        commit.changed_fields,
        commit.revision,
        metadata,
    ))
}

pub(crate) fn revert_metadata(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    let parsed = match parse_revert(values) {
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
                action: crate::approvals::ACTION_REVERT_METADATA,
                approval_id: approval_id.clone(),
                normalized_params: parsed
                    .approval_normalized
                    .clone()
                    .unwrap_or_else(|| json!({"items": []})),
            });
    let result = run_metadata_batch(
        state,
        auth,
        values,
        "assets.revert_metadata",
        idempotency_key,
        parsed.dry_run,
        parsed.atomic,
        true,
        approval_retry.as_ref(),
        parsed.items,
        |item: &RevertPrep| item.asset_id.clone(),
        |conn, item, now_text, any_changed, approval| {
            process_revert_item(
                conn,
                auth,
                item,
                parsed.dry_run,
                now_text,
                request_id,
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
                status: batch_status(success_count, failure_count),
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
                crate::approvals::ACTION_REVERT_METADATA,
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

// ---------------------------------------------------------------------------
// assets.review_metadata
// ---------------------------------------------------------------------------

struct ReviewPrep {
    asset_id: String,
    expected_revision: u64,
    fields: Vec<String>,
}

fn parse_review(values: &Value) -> Result<BatchParsed<ReviewPrep>, ApiError> {
    const METHOD: &str = "assets.review_metadata";
    let (dry_run, atomic, raw_items) = parse_batch_envelope(
        values,
        METHOD,
        &["dry_run", "atomic", "items"],
        &["asset_id", "expected_metadata_revision", "fields"],
    )?;
    let mut items = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        let object = raw
            .as_object()
            .ok_or_else(|| invalid("item must be an object", "items", "invalid_type"))?;
        let asset_id = item_member(object, "asset_id")
            .as_str()
            .unwrap_or_default()
            .to_string();
        let expected_revision = item_member(object, "expected_metadata_revision")
            .as_u64()
            .unwrap_or_default();
        // Field names are checked for the whole request up front: an item
        // with an unreviewable name is a malformed request, not a per-item
        // failure.
        let raw_fields = object
            .get("fields")
            .ok_or_else(|| missing_field("fields"))?;
        let fields = parse_field_names(raw_fields)?;
        items.push(ReviewPrep {
            asset_id,
            expected_revision,
            fields,
        });
    }
    let _: ReviewMetadataParams = crate::process::params::deserialize(values)?;
    Ok(BatchParsed {
        dry_run,
        atomic,
        approval_id: None,
        approval_normalized: None,
        items,
    })
}

fn review_failed(item: &ReviewPrep, error: ApiError) -> BatchItem<ReviewMetadataItemResult> {
    BatchItem::failed(
        ReviewMetadataItemResult {
            asset_id: item.asset_id.clone(),
            ok: false,
            error: Some(error.clone()),
            applied: false,
            status: ReviewItemStatus::Failed,
            fields: Vec::new(),
            metadata_revision: None,
        },
        error,
    )
}

#[allow(clippy::too_many_arguments)]
fn review_succeeded(
    item: &ReviewPrep,
    status: ReviewItemStatus,
    applied: bool,
    fields: Vec<String>,
    metadata_revision: u64,
) -> BatchItem<ReviewMetadataItemResult> {
    BatchItem::ok(ReviewMetadataItemResult {
        asset_id: item.asset_id.clone(),
        ok: true,
        error: None,
        applied,
        status,
        fields,
        metadata_revision: Some(metadata_revision),
    })
}

fn process_review_item(
    conn: &Connection,
    auth: &AuthContext,
    item: &ReviewPrep,
    dry_run: bool,
    now_text: &str,
    request_id: &str,
    any_changed: &mut bool,
) -> Result<BatchItem<ReviewMetadataItemResult>, ApiError> {
    let asset = match load_active_asset(conn, auth, &item.asset_id)? {
        Ok(asset) => asset,
        Err(error) => return Ok(review_failed(item, error)),
    };
    if let Err(error) = metadata_access_error(conn, auth, &asset, &item.fields) {
        return Ok(review_failed(item, error));
    }
    if asset.metadata_revision != item.expected_revision {
        return Ok(review_failed(
            item,
            stale_revision_error_for_auth(conn, auth, &asset)?,
        ));
    }
    if is_ai_subject(auth) {
        return Ok(review_failed(
            item,
            ApiError::new(
                ErrorCode::OutOfScope,
                "metadata review requires a human session",
            )
            .with_detail("reason", "review_requires_human"),
        ));
    }
    if let Some(missing) = item
        .fields
        .iter()
        .find(|field| crate::metadata::field_missing(&asset.metadata, field))
    {
        return Ok(review_failed(
            item,
            invalid(
                format!("{missing} has no value to review"),
                missing,
                "field_missing",
            ),
        ));
    }
    let sources = load_field_sources(conn, &asset.asset_id)?;
    let to_review: Vec<String> = item
        .fields
        .iter()
        .filter(|field| {
            sources
                .get(field.as_str())
                .is_some_and(|source| source.review_status == Some(ReviewStatus::Unreviewed))
        })
        .cloned()
        .collect();
    let revision = asset.metadata_revision;
    if to_review.is_empty() {
        let status = if dry_run {
            ReviewItemStatus::WouldUnchanged
        } else {
            ReviewItemStatus::Unchanged
        };
        return Ok(review_succeeded(item, status, false, Vec::new(), revision));
    }
    let reviewer_id = auth
        .session()
        .map(|session| session.principal.id.clone())
        .unwrap_or_else(|| crate::process::sessions::ADMIN_PRINCIPAL_ID.to_string());
    for field in &to_review {
        let mut source = sources
            .get(field.as_str())
            .cloned()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "field source disappeared"))?;
        source.review_status = Some(ReviewStatus::Accepted);
        source.reviewed_at = Some(now_text.to_string());
        source.reviewer_id = Some(reviewer_id.clone());
        upsert_field_source(
            conn,
            &asset.asset_id,
            field,
            &encode(&source, "field source encode")?,
        )?;
    }
    if !dry_run {
        let resource = format!("asset:{}", asset.asset_id);
        crate::storage::store::insert_audit(
            conn,
            &auth.audit_record(
                now_text,
                request_id,
                "assets.review_metadata",
                Some(&resource),
                "ok",
                None,
                json!({ "fields": to_review, "metadata_revision": revision }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        crate::storage::store::insert_event(
            conn,
            EVENT_METADATA_REVIEWED,
            now_text,
            &json!({
                "asset_id": asset.asset_id,
                "fields": to_review,
                "metadata_revision": revision,
                "actor": auth.event_actor(),
            }),
        )
        .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
        *any_changed = true;
    }
    Ok(review_succeeded(
        item,
        if dry_run {
            ReviewItemStatus::WouldReview
        } else {
            ReviewItemStatus::Reviewed
        },
        !dry_run,
        to_review,
        revision,
    ))
}

pub(crate) fn review_metadata(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    let parsed = match parse_review(values) {
        Ok(parsed) => parsed,
        Err(error) => return (Err(error), false),
    };
    let result = run_metadata_batch(
        state,
        auth,
        values,
        "assets.review_metadata",
        idempotency_key,
        parsed.dry_run,
        parsed.atomic,
        // Reviewing changes neither indexed text nor vectors.
        false,
        None,
        parsed.items,
        |item: &ReviewPrep| item.asset_id.clone(),
        |conn, item, now_text, any_changed, _approval| {
            process_review_item(
                conn,
                auth,
                item,
                parsed.dry_run,
                now_text,
                request_id,
                any_changed,
            )
        },
        |items, success_count, failure_count| {
            let result = ReviewMetadataResult {
                dry_run: parsed.dry_run,
                atomic: parsed.atomic,
                items,
                success_count,
                failure_count,
                status: batch_status(success_count, failure_count),
            };
            serde_json::to_value(&result)
                .map_err(|error| crate::storage::db::internal_error("result encode", error))
        },
    );
    let audit_written = result.is_ok();
    (result, audit_written)
}

// ---------------------------------------------------------------------------
// Version-change invalidation
// ---------------------------------------------------------------------------

/// Invalidates version-bound machine outputs when an asset gets a new
/// version: promoted tags first, then AI-authored descriptive fields other
/// than tags. Human/admin/import values stay asset-level. Both paths write
/// ordinary metadata revisions inside the caller's transaction.
pub(crate) fn invalidate_on_version_change_tx(
    conn: &Connection,
    asset: &AssetRow,
    new_version_id: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    crate::metadata::tag_promotion::invalidate_on_version_change_tx(
        conn,
        asset,
        new_version_id,
        now_text,
    )?;
    let asset = assets::load_asset(conn, &asset.asset_id)?.ok_or_else(assets::not_found_error)?;
    let sources = load_field_sources(conn, &asset.asset_id)?;
    let mut new_fields = asset.metadata.clone();
    let mut invalidated_fields: Vec<String> = Vec::new();
    for field in METADATA_FIELD_ORDER {
        if *field == "tags" {
            continue;
        }
        let Some(source) = sources.get(*field) else {
            continue;
        };
        if source.kind != FieldSourceKind::Ai {
            continue;
        }
        if source.based_on_version_id.as_deref() == Some(new_version_id) {
            continue;
        }
        if crate::metadata::field_missing(&asset.metadata, field) {
            continue;
        }
        crate::metadata::set_field_from_json(&mut new_fields, field, &Value::Null);
        invalidated_fields.push((*field).to_string());
    }
    if invalidated_fields.is_empty() {
        return Ok(());
    }
    let source = FieldSource {
        kind: FieldSourceKind::System,
        principal_id: None,
        session_id: None,
        adapter: None,
        written_at: now_text.to_string(),
        based_on_version_id: Some(new_version_id.to_string()),
        review_status: Some(ReviewStatus::Accepted),
        reviewed_at: None,
        reviewer_id: None,
        policy: Some("version_invalidate".to_string()),
        promotion_batch: None,
    };
    let resource = format!("asset:{}", asset.asset_id);
    let audit = crate::storage::store::AuditRecord {
        at: now_text,
        principal_kind: Some("system"),
        principal_id: Some("core-version-invalidate"),
        session_id: None,
        adapter: None,
        request_id: None,
        command: "metadata.version_invalidate",
        resource: Some(&resource),
        result: "ok",
        error_code: None,
        detail: json!({
            "asset_id": asset.asset_id,
            "version_id": new_version_id,
            "invalidated_fields": invalidated_fields,
        }),
    };
    let event_extra = [
        ("reason".to_string(), json!("version_changed")),
        ("invalidated_fields".to_string(), json!(invalidated_fields)),
    ]
    .into_iter()
    .collect();
    commit_metadata_change(
        conn,
        &MetadataCommitRequest {
            asset: &asset,
            new_fields: &new_fields,
            source: &source,
            audit: Some(audit),
            event_type: EVENT_METADATA_REVERTED,
            event_extra: Some(event_extra),
            actor: None,
            now_text,
            explicit_tag_rewrite: false,
        },
    )?;
    Ok(())
}
