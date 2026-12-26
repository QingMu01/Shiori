//! Tag auto-promotion from settled semantic suggestions (contract §8.29):
//! the library policy (`admin.tag_promotion.get/set`), promotion records
//! (`list`), batch rollback (`revert`), the promotion hook called from
//! analysis settlement and the invalidation hook called when an asset gets a
//! new version.

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ErrorCode, FieldSource, FieldSourceKind, IDEMPOTENCY_RETENTION_SECONDS, ReviewStatus,
    TagPromotion, TagPromotionListParams, TagPromotionListResult, TagPromotionPolicy,
    TagPromotionRevertItemResult, TagPromotionRevertItemStatus, TagPromotionRevertParams,
    TagPromotionRevertResult, TagPromotionSetParams,
};

use crate::assets::{self, AssetRow};
use crate::metadata::commands::{
    MetadataCommitRequest, commit_metadata_change, load_field_sources,
};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

const POLICY_SETTING: &str = "tag_promotion_policy";
const POLICY_TAG_PROMOTION: &str = "tag_promotion";
const POLICY_TAG_PROMOTION_INVALIDATE: &str = "tag_promotion_invalidate";
const DEFAULT_POLICY_UPDATED_AT: &str = "2026-12-19T00:00:00Z";
/// Batch key of promotions that were not triggered by an analysis job.
pub(crate) const AUTO_BATCH: &str = "auto";
const SYSTEM_PRINCIPAL_ID: &str = "core-tag-promotion";
const MAX_LISTED_PROMOTIONS: usize = 500;

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn system_audit_record<'a>(
    at: &'a str,
    request_id: Option<&'a str>,
    command: &'a str,
    resource: Option<&'a str>,
    detail: Value,
) -> crate::storage::store::AuditRecord<'a> {
    crate::storage::store::AuditRecord {
        at,
        principal_kind: Some("system"),
        principal_id: Some(SYSTEM_PRINCIPAL_ID),
        session_id: None,
        adapter: None,
        request_id,
        command,
        resource,
        result: "ok",
        error_code: None,
        detail,
    }
}

// ---------------------------------------------------------------------------
// Policy
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Policy {
    pub enabled: bool,
    pub min_confidence: f64,
    pub updated_at: String,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            enabled: false,
            min_confidence: 0.8,
            updated_at: DEFAULT_POLICY_UPDATED_AT.to_string(),
        }
    }
}

impl Policy {
    fn view(&self) -> TagPromotionPolicy {
        TagPromotionPolicy {
            enabled: self.enabled,
            min_confidence: self.min_confidence,
            updated_at: self.updated_at.clone(),
        }
    }
}

pub fn load_policy(conn: &Connection) -> Result<Policy, ApiError> {
    let Some(raw) = crate::storage::store::get_setting(conn, POLICY_SETTING)? else {
        return Ok(Policy::default());
    };
    let value: Value = serde_json::from_str(&raw).map_err(|error| {
        crate::storage::db::internal_error("tag promotion policy decode", error)
    })?;
    let mut policy = Policy::default();
    if let Some(enabled) = value.get("enabled").and_then(Value::as_bool) {
        policy.enabled = enabled;
    }
    if let Some(confidence) = value.get("min_confidence").and_then(Value::as_f64)
        && confidence.is_finite()
    {
        policy.min_confidence = confidence.clamp(0.0, 1.0);
    }
    if let Some(updated_at) = value.get("updated_at").and_then(Value::as_str) {
        policy.updated_at = updated_at.to_string();
    }
    Ok(policy)
}

fn save_policy(conn: &Connection, policy: &Policy) -> Result<(), ApiError> {
    crate::storage::store::set_setting(
        conn,
        POLICY_SETTING,
        &serde_json::to_string(&policy.view()).map_err(|error| {
            crate::storage::db::internal_error("tag promotion policy encode", error)
        })?,
    )
}

pub(crate) fn get(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(values, &[], "tag promotion get params")?;
        let _: shiori_api::EmptyParams = crate::process::params::deserialize(values)?;
        let conn = state.db.lock();
        let policy = load_policy(&conn)?;
        serde_json::to_value(policy.view())
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

fn parse_policy_set(values: &Value) -> Result<TagPromotionSetParams, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["enabled", "min_confidence"],
        "tag promotion set params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    if let Some(value) = object.get("min_confidence") {
        let Some(number) = value.as_f64() else {
            return Err(invalid(
                "min_confidence must be a number",
                "min_confidence",
                "invalid_type",
            ));
        };
        if !number.is_finite() || !(0.0..=1.0).contains(&number) {
            return Err(invalid(
                "min_confidence must be between 0 and 1",
                "min_confidence",
                "out_of_range",
            ));
        }
    }
    if let Some(value) = object.get("enabled")
        && value.as_bool().is_none()
    {
        return Err(invalid(
            "enabled must be a boolean",
            "enabled",
            "invalid_type",
        ));
    }
    crate::process::params::deserialize(values)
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

fn set_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.tag_promotion.set";
    let parsed: TagPromotionSetParams = parse_policy_set(values)?;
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
    let current = load_policy(&tx)?;
    let mut next = current.clone();
    if let Some(enabled) = parsed.enabled {
        next.enabled = enabled;
    }
    if let Some(confidence) = parsed.min_confidence {
        next.min_confidence = confidence;
    }
    let unchanged = next == current;
    if !unchanged {
        next.updated_at = now_text.clone();
        save_policy(&tx, &next)?;
        crate::storage::store::insert_audit(
            &tx,
            &auth.audit_record(
                &now_text,
                request_id,
                METHOD,
                Some("tag_promotion_policy"),
                "ok",
                None,
                json!({
                    "enabled": next.enabled,
                    "min_confidence": next.min_confidence,
                    "previous_enabled": current.enabled,
                    "previous_min_confidence": current.min_confidence,
                }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    }
    let value = serde_json::to_value(next.view())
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
    if !unchanged {
        crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    }
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    if !unchanged {
        crate::process::fault::trigger("response.after_commit_before_send");
    }
    Ok(value)
}

// ---------------------------------------------------------------------------
// Records
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct PromotionRecord {
    promotion_id: u64,
    batch_key: String,
    asset_id: String,
    version_id: String,
    from_revision: u64,
    to_revision: u64,
    tags: Vec<String>,
    provider_id: String,
    model: String,
    model_version: String,
    created_at: String,
    reverted_at: Option<String>,
}

impl PromotionRecord {
    fn view(&self) -> TagPromotion {
        TagPromotion {
            promotion_id: self.promotion_id,
            batch_key: self.batch_key.clone(),
            asset_id: self.asset_id.clone(),
            version_id: self.version_id.clone(),
            from_revision: self.from_revision,
            to_revision: self.to_revision,
            tags: self.tags.clone(),
            provider_id: self.provider_id.clone(),
            model: self.model.clone(),
            model_version: self.model_version.clone(),
            created_at: self.created_at.clone(),
            reverted_at: self.reverted_at.clone(),
        }
    }
}

fn decode_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<PromotionRecord> {
    let tags_json: String = row.get(6)?;
    let source_json: String = row.get(7)?;
    Ok(PromotionRecord {
        promotion_id: row.get::<_, i64>(0)?.max(0) as u64,
        batch_key: row.get(1)?,
        asset_id: row.get(2)?,
        version_id: row.get(3)?,
        from_revision: row.get::<_, i64>(4)?.max(0) as u64,
        to_revision: row.get::<_, i64>(5)?.max(0) as u64,
        tags: serde_json::from_str(&tags_json).unwrap_or_default(),
        provider_id: source_json_source(&source_json, "provider_id"),
        model: source_json_source(&source_json, "model"),
        model_version: source_json_source(&source_json, "model_version"),
        created_at: row.get(8)?,
        reverted_at: row.get(9)?,
    })
}

fn source_json_source(raw: &str, key: &str) -> String {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|value| value.get(key).and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default()
}

pub(crate) fn list(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(
            values,
            &["batch_key", "asset_id"],
            "tag promotion list params",
        )?;
        let parsed: TagPromotionListParams = crate::process::params::deserialize(values)?;
        let conn = state.db.lock();
        let promotions = list_records(
            &conn,
            parsed.batch_key.as_deref(),
            parsed.asset_id.as_deref(),
            false,
            Some(MAX_LISTED_PROMOTIONS),
        )?;
        let result = TagPromotionListResult {
            promotions: promotions.iter().map(PromotionRecord::view).collect(),
        };
        serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

/// Lists records by `promotion_id`; `unreverted_only` keeps only records
/// whose rollback has not happened yet.
fn list_records(
    conn: &Connection,
    batch_key: Option<&str>,
    asset_id: Option<&str>,
    unreverted_only: bool,
    limit: Option<usize>,
) -> Result<Vec<PromotionRecord>, ApiError> {
    let mut sql = String::from(
        "SELECT promotion_id, batch_key, asset_id, version_id, from_revision, to_revision,
                tags_json, source_json, created_at, reverted_at
         FROM tag_promotions
         WHERE (?1 IS NULL OR batch_key = ?1)
           AND (?2 IS NULL OR asset_id = ?2)
           AND (?3 = 0 OR reverted_at IS NULL)
         ORDER BY promotion_id ASC",
    );
    if let Some(limit) = limit {
        sql.push_str(&format!(" LIMIT {limit}"));
    }
    let mut statement = crate::storage::db::map_db("tag promotions prepare", conn.prepare(&sql))?;
    let rows = statement
        .query_map(
            params![batch_key, asset_id, if unreverted_only { 1 } else { 0 }],
            decode_record,
        )
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    crate::storage::db::map_db("tag promotions query", rows)
}

// ---------------------------------------------------------------------------
// Batch rollback: admin.tag_promotion.revert
// ---------------------------------------------------------------------------

fn parse_revert(values: &Value) -> Result<TagPromotionRevertParams, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["batch_key", "dry_run"],
        "tag promotion revert params",
    )?;
    let parsed: TagPromotionRevertParams = crate::process::params::deserialize(values)?;
    if parsed.batch_key.trim().is_empty() {
        return Err(invalid(
            "batch_key must not be empty",
            "batch_key",
            "invalid_value",
        ));
    }
    Ok(parsed)
}

/// Records of one batch that were not rolled back yet, grouped per asset in
/// order of the first record of each asset.
fn group_records_by_asset(records: &[PromotionRecord]) -> Vec<(String, Vec<&PromotionRecord>)> {
    let mut groups: Vec<(String, Vec<&PromotionRecord>)> = Vec::new();
    for record in records {
        match groups
            .iter_mut()
            .find(|(asset_id, _)| *asset_id == record.asset_id)
        {
            Some((_, list)) => list.push(record),
            None => groups.push((record.asset_id.clone(), vec![record])),
        }
    }
    groups
}

fn promotion_has_ownership_rows(conn: &Connection, promotion_id: u64) -> Result<bool, ApiError> {
    let count: i64 = crate::storage::db::map_db(
        "tag promotion ownership lookup",
        conn.query_row(
            "SELECT COUNT(*) FROM tag_promotion_tags WHERE promotion_id = ?1",
            params![promotion_id as i64],
            |row| row.get(0),
        ),
    )?;
    Ok(count > 0)
}

/// Tags of one batch that are still attributed to a promotion and have not
/// been taken over by an explicit tags rewrite. Legacy rows written before
/// ownership tracking existed fall back to the record tags when the tags
/// field still carries the matching promotion source.
fn owned_tags_for_batch(
    conn: &Connection,
    asset: &AssetRow,
    records: &[&PromotionRecord],
    batch_key: &str,
    source: Option<&FieldSource>,
) -> Result<Vec<String>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "tag promotion batch ownership prepare",
        conn.prepare(
            "SELECT tag FROM tag_promotion_tags
             WHERE asset_id = ?1 AND batch_key = ?2
               AND taken_over_at IS NULL AND reverted_at IS NULL
             ORDER BY promotion_id ASC, rowid ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![asset.asset_id, batch_key], |row| {
            row.get::<_, String>(0)
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let mut owned = crate::storage::db::map_db("tag promotion batch ownership query", rows)?;
    let legacy_source = source.is_some_and(|source| {
        source.policy.as_deref() == Some(POLICY_TAG_PROMOTION)
            && source.promotion_batch.as_deref() == Some(batch_key)
    });
    for record in records {
        if !promotion_has_ownership_rows(conn, record.promotion_id)? && legacy_source {
            for tag in &record.tags {
                if !owned.contains(tag) {
                    owned.push(tag.clone());
                }
            }
        }
    }
    Ok(asset
        .metadata
        .tags
        .iter()
        .filter(|tag| owned.contains(tag))
        .cloned()
        .collect())
}

/// Tags of promotions for versions other than `new_version_id` that are
/// still owned by a promotion (not taken over by an explicit rewrite).
fn owned_tags_for_old_versions(
    conn: &Connection,
    asset: &AssetRow,
    new_version_id: &str,
    old_records: &[&PromotionRecord],
    source: Option<&FieldSource>,
) -> Result<(Vec<String>, Vec<String>), ApiError> {
    let mut statement = crate::storage::db::map_db(
        "tag promotion version ownership prepare",
        conn.prepare(
            "SELECT t.tag, t.batch_key FROM tag_promotion_tags t
             JOIN tag_promotions p ON p.promotion_id = t.promotion_id
             WHERE t.asset_id = ?1 AND t.version_id != ?2
               AND t.taken_over_at IS NULL AND t.reverted_at IS NULL
               AND p.reverted_at IS NULL
             ORDER BY t.promotion_id ASC, t.rowid ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![asset.asset_id, new_version_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let mut owned = crate::storage::db::map_db("tag promotion version ownership query", rows)?;
    let legacy_source =
        source.is_some_and(|source| source.policy.as_deref() == Some(POLICY_TAG_PROMOTION));
    for record in old_records {
        if !promotion_has_ownership_rows(conn, record.promotion_id)? && legacy_source {
            for tag in &record.tags {
                if !owned.iter().any(|(existing, _)| existing == tag) {
                    owned.push((tag.clone(), record.batch_key.clone()));
                }
            }
        }
    }
    let mut removed = Vec::new();
    let mut batches = Vec::new();
    for tag in &asset.metadata.tags {
        if let Some((_, batch_key)) = owned.iter().find(|(owned_tag, _)| owned_tag == tag) {
            removed.push(tag.clone());
            if !batches.contains(batch_key) {
                batches.push(batch_key.clone());
            }
        }
    }
    batches.sort();
    Ok((removed, batches))
}

/// Marks every still-active promotion tag of the asset as explicitly owned
/// by a non-promotion tags write.
pub(crate) fn mark_explicit_tags_rewrite_tx(
    conn: &Connection,
    asset_id: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    crate::storage::db::map_db(
        "tag promotion explicit rewrite",
        conn.execute(
            "UPDATE tag_promotion_tags SET taken_over_at = ?1
             WHERE asset_id = ?2 AND taken_over_at IS NULL AND reverted_at IS NULL",
            params![now_text, asset_id],
        ),
    )?;
    Ok(())
}

fn revert_failed(asset_id: &str, error: ApiError) -> TagPromotionRevertItemResult {
    TagPromotionRevertItemResult {
        asset_id: asset_id.to_string(),
        ok: false,
        error: Some(error),
        applied: false,
        status: TagPromotionRevertItemStatus::Failed,
        removed_tags: Vec::new(),
        metadata_revision: None,
    }
}

pub(crate) fn revert(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match revert_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn revert_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.tag_promotion.revert";
    let parsed = parse_revert(values)?;
    let dry_run = parsed.dry_run.unwrap_or(false);
    let batch_key = parsed.batch_key.clone();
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
    let records = list_records(&tx, Some(&batch_key), None, true, None)?;
    // A batch without any record is unknown, whether or not it was rolled
    // back before; an all-rolled-back batch yields an empty item list.
    if records.is_empty() {
        let any_record: i64 = crate::storage::db::map_db(
            "tag promotion batch lookup",
            tx.query_row(
                "SELECT COUNT(*) FROM tag_promotions WHERE batch_key = ?1",
                params![batch_key],
                |row| row.get(0),
            ),
        )?;
        if any_record == 0 {
            return Err(assets::not_found_error());
        }
    }

    let mut items = Vec::new();
    let mut any_changed = false;
    for (asset_id, asset_records) in group_records_by_asset(&records) {
        // Trashed assets keep their metadata and are still rolled back;
        // purged assets leave their records untouched.
        let asset = match assets::load_asset(&tx, &asset_id)? {
            None => None,
            Some(asset) if asset.lifecycle == shiori_api::LifecycleState::Purged => None,
            Some(asset) => Some(asset),
        };
        let Some(asset) = asset else {
            items.push(revert_failed(&asset_id, assets::not_found_error()));
            continue;
        };
        let sources = load_field_sources(&tx, &asset_id)?;
        let removable =
            owned_tags_for_batch(&tx, &asset, &asset_records, &batch_key, sources.get("tags"))?;
        let item = if removable.is_empty() {
            TagPromotionRevertItemResult {
                asset_id: asset_id.clone(),
                ok: true,
                error: None,
                applied: false,
                status: TagPromotionRevertItemStatus::Unchanged,
                removed_tags: Vec::new(),
                metadata_revision: Some(asset.metadata_revision),
            }
        } else if dry_run {
            TagPromotionRevertItemResult {
                asset_id: asset_id.clone(),
                ok: true,
                error: None,
                applied: false,
                status: TagPromotionRevertItemStatus::WouldRevert,
                removed_tags: removable,
                metadata_revision: Some(asset.metadata_revision),
            }
        } else {
            let mut new_fields = asset.metadata.clone();
            new_fields.tags.retain(|tag| !removable.contains(tag));
            let source = auth.field_source(&now_text, asset.current_version_id.as_deref());
            let resource = format!("asset:{asset_id}");
            let audit = auth.audit_record(
                &now_text,
                request_id,
                "metadata.tag_promotion_revert",
                Some(&resource),
                "ok",
                None,
                json!({
                    "batch_key": batch_key,
                    "asset_id": asset_id,
                    "removed_tags": removable,
                }),
            );
            let commit = commit_metadata_change(
                &tx,
                &MetadataCommitRequest {
                    asset: &asset,
                    new_fields: &new_fields,
                    source: &source,
                    audit: Some(audit),
                    event_type: crate::metadata::commands::EVENT_METADATA_REVERTED,
                    event_extra: Some(
                        [
                            ("reason".to_string(), json!("promotion_reverted")),
                            ("promotion_batch".to_string(), json!(batch_key)),
                        ]
                        .into_iter()
                        .collect(),
                    ),
                    actor: None,
                    now_text: &now_text,
                    explicit_tag_rewrite: false,
                },
            )?;
            any_changed = true;
            TagPromotionRevertItemResult {
                asset_id: asset_id.clone(),
                ok: true,
                error: None,
                applied: true,
                status: TagPromotionRevertItemStatus::Reverted,
                removed_tags: removable,
                metadata_revision: Some(commit.revision),
            }
        };
        if !dry_run && item.ok {
            crate::storage::db::map_db(
                "tag promotions mark reverted",
                tx.execute(
                    "UPDATE tag_promotions SET reverted_at = ?1
                     WHERE batch_key = ?2 AND asset_id = ?3 AND reverted_at IS NULL",
                    params![now_text, batch_key, asset_id],
                ),
            )?;
            crate::storage::db::map_db(
                "tag promotion tags mark reverted",
                tx.execute(
                    "UPDATE tag_promotion_tags SET reverted_at = ?1
                     WHERE asset_id = ?2 AND batch_key = ?3 AND reverted_at IS NULL",
                    params![now_text, asset_id, batch_key],
                ),
            )?;
        }
        items.push(item);
    }

    let success_count = items.iter().filter(|item| item.ok).count() as u32;
    let failure_count = (items.len() as u32).saturating_sub(success_count);
    let result = TagPromotionRevertResult {
        batch_key: batch_key.clone(),
        dry_run,
        items,
        success_count,
        failure_count,
        status: crate::metadata::commands::batch_status(success_count, failure_count),
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    if dry_run {
        drop(tx);
        return Ok(value);
    }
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
    let authoritative = any_changed
        || result.items.iter().any(|item| {
            matches!(
                item.status,
                TagPromotionRevertItemStatus::Reverted | TagPromotionRevertItemStatus::Unchanged
            )
        });
    if authoritative {
        crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    }
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    if authoritative {
        crate::process::fault::trigger("response.after_commit_before_send");
    }
    Ok(value)
}

// ---------------------------------------------------------------------------
// Automatic promotion (inside the semantic settlement transaction)
// ---------------------------------------------------------------------------

/// Promotes low-risk tags of the asset's current semantic suggestion into
/// authoritative metadata. Returns whether a revision was written; policy
/// off, a non-current/inactive asset or nothing qualifying writes nothing.
pub(crate) fn promote_after_semantic_tx(
    conn: &Connection,
    asset_id: &str,
    version_id: &str,
    job_id: Option<&str>,
    provider: (&str, &str, &str),
    now_text: &str,
) -> Result<bool, ApiError> {
    let policy = load_policy(conn)?;
    if !policy.enabled {
        return Ok(false);
    }
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return Ok(false);
    };
    if asset.lifecycle != shiori_api::LifecycleState::Active
        || asset.current_version_id.as_deref() != Some(version_id)
    {
        return Ok(false);
    }
    let Some(version) = assets::load_version(conn, version_id)? else {
        return Ok(false);
    };
    let Some(evidence) = crate::analysis::current_semantic_evidence(conn, asset_id, &version)?
    else {
        return Ok(false);
    };
    if evidence.provider_id != provider.0
        || evidence.model != provider.1
        || evidence.model_version != provider.2
    {
        return Ok(false);
    }
    let confidence = evidence
        .suggestion
        .get("confidence")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .unwrap_or(1.0);
    if confidence < policy.min_confidence {
        return Ok(false);
    }
    let normalizer = crate::metadata::controlled_terms::load_normalizer(conn)?;
    let existing: Vec<String> = normalizer.normalize_all(&asset.metadata.tags);
    let mut additions: Vec<String> = Vec::new();
    for tag in evidence
        .suggestion
        .get("tags")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let normalized = normalizer.normalize(tag);
        if normalized.is_empty()
            || !normalizer.is_controlled(&normalized)
            || existing.contains(&normalized)
            || additions.contains(&normalized)
        {
            continue;
        }
        additions.push(normalized);
    }
    let room = crate::metadata::MAX_LIST_ENTRIES.saturating_sub(asset.metadata.tags.len());
    additions.truncate(room);
    if additions.is_empty() {
        return Ok(false);
    }

    let batch_key = job_id.unwrap_or(AUTO_BATCH);
    let mut new_fields = asset.metadata.clone();
    new_fields.tags.extend(additions.iter().cloned());
    let source = FieldSource {
        kind: FieldSourceKind::System,
        principal_id: None,
        session_id: None,
        adapter: None,
        written_at: now_text.to_string(),
        based_on_version_id: Some(version_id.to_string()),
        review_status: Some(ReviewStatus::Unreviewed),
        reviewed_at: None,
        reviewer_id: None,
        policy: Some(POLICY_TAG_PROMOTION.to_string()),
        promotion_batch: Some(batch_key.to_string()),
    };
    let resource = format!("asset:{asset_id}");
    let commit = commit_metadata_change(
        conn,
        &MetadataCommitRequest {
            asset: &asset,
            new_fields: &new_fields,
            source: &source,
            audit: Some(system_audit_record(
                now_text,
                job_id,
                "metadata.tag_promotion",
                Some(&resource),
                json!({
                    "promotion_batch": batch_key,
                    "asset_id": asset_id,
                    "version_id": version_id,
                    "added_tags": additions,
                    "provider_id": provider.0,
                    "model": provider.1,
                    "model_version": provider.2,
                }),
            )),
            event_type: crate::metadata::commands::EVENT_METADATA_UPDATED,
            event_extra: Some(
                [("promotion_batch".to_string(), json!(batch_key))]
                    .into_iter()
                    .collect(),
            ),
            actor: None,
            now_text,
            explicit_tag_rewrite: false,
        },
    )?;
    let tags_json = serde_json::to_string(&additions)
        .map_err(|error| crate::storage::db::internal_error("promotion tags encode", error))?;
    let source_json = serde_json::to_string(&json!({
        "provider_id": provider.0,
        "model": provider.1,
        "model_version": provider.2,
    }))
    .map_err(|error| crate::storage::db::internal_error("promotion source encode", error))?;
    crate::storage::db::map_db(
        "tag promotion insert",
        conn.execute(
            "INSERT INTO tag_promotions(
                batch_key, asset_id, version_id, from_revision, to_revision, tags_json,
                source_json, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                batch_key,
                asset_id,
                version_id,
                asset.metadata_revision as i64,
                commit.revision as i64,
                tags_json,
                source_json,
                now_text
            ],
        ),
    )?;
    let promotion_id = conn.last_insert_rowid();
    for tag in &additions {
        crate::storage::db::map_db(
            "tag promotion tag insert",
            conn.execute(
                "INSERT INTO tag_promotion_tags(
                    promotion_id, asset_id, tag, batch_key, version_id, added_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![promotion_id, asset_id, tag, batch_key, version_id, now_text],
            ),
        )?;
    }
    Ok(true)
}

// ---------------------------------------------------------------------------
// Invalidation when the asset gets a new version
// ---------------------------------------------------------------------------

/// Removes tags promoted for an older version and retires that version's
/// records. Tags rewritten explicitly afterwards (source without `policy`)
/// stay; their records are only marked rolled back. `asset` must reflect the
/// row after the new version became current.
pub(crate) fn invalidate_on_version_change_tx(
    conn: &Connection,
    asset: &AssetRow,
    new_version_id: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    let sources = load_field_sources(conn, &asset.asset_id)?;
    let tag_source = sources.get("tags");
    let records = list_records(conn, None, Some(&asset.asset_id), true, None)?;
    let old_records: Vec<&PromotionRecord> = records
        .iter()
        .filter(|record| record.version_id != new_version_id)
        .collect();
    let (removed, batches) =
        owned_tags_for_old_versions(conn, asset, new_version_id, &old_records, tag_source)?;
    if !removed.is_empty() {
        let mut new_fields = asset.metadata.clone();
        new_fields.tags.retain(|tag| !removed.contains(tag));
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
            policy: Some(POLICY_TAG_PROMOTION_INVALIDATE.to_string()),
            promotion_batch: if batches.len() == 1 {
                Some(batches[0].clone())
            } else {
                None
            },
        };
        let resource = format!("asset:{}", asset.asset_id);
        let mut detail = json!({
            "asset_id": asset.asset_id,
            "version_id": new_version_id,
            "promotion_batches": batches,
            "removed_tags": removed,
        });
        if batches.len() == 1
            && let Some(map) = detail.as_object_mut()
        {
            map.insert("promotion_batch".to_string(), json!(batches[0]));
        }
        let mut event_extra = [
            ("reason".to_string(), json!("version_changed")),
            ("promotion_batches".to_string(), json!(batches)),
        ]
        .into_iter()
        .collect::<serde_json::Map<String, Value>>();
        if batches.len() == 1 {
            event_extra.insert("promotion_batch".to_string(), json!(batches[0]));
        }
        commit_metadata_change(
            conn,
            &MetadataCommitRequest {
                asset,
                new_fields: &new_fields,
                source: &source,
                audit: Some(system_audit_record(
                    now_text,
                    None,
                    "metadata.tag_promotion_invalidate",
                    Some(&resource),
                    detail,
                )),
                event_type: crate::metadata::commands::EVENT_METADATA_REVERTED,
                event_extra: Some(event_extra),
                actor: None,
                now_text,
                explicit_tag_rewrite: false,
            },
        )?;
    }
    crate::storage::db::map_db(
        "tag promotions retire old version",
        conn.execute(
            "UPDATE tag_promotions SET reverted_at = ?1
             WHERE asset_id = ?2 AND reverted_at IS NULL AND version_id != ?3",
            params![now_text, asset.asset_id, new_version_id],
        ),
    )?;
    crate::storage::db::map_db(
        "tag promotion tags retire old version",
        conn.execute(
            "UPDATE tag_promotion_tags SET reverted_at = ?1
             WHERE asset_id = ?2 AND reverted_at IS NULL AND version_id != ?3",
            params![now_text, asset.asset_id, new_version_id],
        ),
    )?;
    Ok(())
}
