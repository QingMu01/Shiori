//! Virtual collections and membership (`collections.list` / `collections.update`,
//! contract §8.28).
//!
//! Membership changes are metadata: each asset whose membership actually
//! changes gets a new metadata revision through the shared commit path, while
//! the collection itself tracks its own revision.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, BatchStatus, CollectionMemberFailure, CollectionOperationKind,
    CollectionOperationResult, CollectionOperationStatus, CollectionView, CollectionsListParams,
    CollectionsListResult, CollectionsUpdateParams, CollectionsUpdateResult, ErrorCode,
    FieldSource, IDEMPOTENCY_RETENTION_SECONDS, LifecycleState, MAX_BATCH_ITEMS, ReviewStatus,
};

use crate::assets::{self, AssetRow};
use crate::metadata::commands::{MetadataCommitRequest, commit_metadata_change};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

const MAX_NAME_CHARS: usize = 128;
const MAX_DESCRIPTION_CHARS: usize = 1024;
const MAX_LISTED_COLLECTIONS: usize = 100;

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn missing_field(field: &str) -> ApiError {
    invalid(format!("missing field `{field}`"), field, "missing_field")
}

#[derive(Debug, Clone)]
struct CollectionRow {
    collection_id: String,
    name: String,
    description: Option<String>,
    revision: u64,
}

impl CollectionRow {
    fn current_json(&self) -> Value {
        let mut object = Map::new();
        object.insert(
            "collection_id".to_string(),
            Value::String(self.collection_id.clone()),
        );
        object.insert("revision".to_string(), Value::from(self.revision));
        object.insert("name".to_string(), Value::String(self.name.clone()));
        if let Some(description) = &self.description {
            object.insert(
                "description".to_string(),
                Value::String(description.clone()),
            );
        }
        Value::Object(object)
    }
}

fn load_collection(
    conn: &Connection,
    collection_id: &str,
) -> Result<Option<CollectionRow>, ApiError> {
    crate::storage::db::map_db(
        "collection lookup",
        conn.query_row(
            "SELECT collection_id, name, description, revision
             FROM collections WHERE collection_id = ?1",
            params![collection_id],
            |row| {
                Ok(CollectionRow {
                    collection_id: row.get(0)?,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    revision: row.get::<_, i64>(3)?.max(0) as u64,
                })
            },
        )
        .optional(),
    )
}

fn load_collection_by_name(
    conn: &Connection,
    name: &str,
) -> Result<Option<CollectionRow>, ApiError> {
    crate::storage::db::map_db(
        "collection name lookup",
        conn.query_row(
            "SELECT collection_id, name, description, revision
             FROM collections WHERE name = ?1",
            params![name],
            |row| {
                Ok(CollectionRow {
                    collection_id: row.get(0)?,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    revision: row.get::<_, i64>(3)?.max(0) as u64,
                })
            },
        )
        .optional(),
    )
}

fn collection_name_exists_error(current: &CollectionRow) -> ApiError {
    ApiError::new(ErrorCode::Conflict, "collection name already exists")
        .with_detail("reason", "collection_name_exists")
        .with_detail("current", current.current_json())
}

fn stale_collection_revision_error(current: &CollectionRow) -> ApiError {
    ApiError::new(ErrorCode::StaleRevision, "collection revision changed")
        .with_detail("current", current.current_json())
}

fn load_member_ids(conn: &Connection, collection_id: &str) -> Result<Vec<String>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "collection members prepare",
        conn.prepare(
            "SELECT asset_id FROM collection_members
             WHERE collection_id = ?1 ORDER BY asset_id ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![collection_id], |row| row.get::<_, String>(0))
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    crate::storage::db::map_db("collection members query", rows)
}

pub(crate) fn list(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(
            values,
            &["collection_ids"],
            "collections.list params",
        )?;
        let object = values
            .as_object()
            .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
        let requested: Option<Vec<String>> = match object.get("collection_ids") {
            None => None,
            Some(Value::Array(items)) => {
                if items.len() > MAX_LISTED_COLLECTIONS {
                    return Err(invalid(
                        format!(
                            "collection_ids may contain at most {MAX_LISTED_COLLECTIONS} entries"
                        ),
                        "collection_ids",
                        "too_long",
                    ));
                }
                let mut ids = Vec::with_capacity(items.len());
                for item in items {
                    let Some(text) = item.as_str() else {
                        return Err(invalid(
                            "collection_ids must be an array of strings",
                            "collection_ids",
                            "invalid_type",
                        ));
                    };
                    ids.push(text.to_string());
                }
                Some(ids)
            }
            Some(_) => {
                return Err(invalid(
                    "collection_ids must be an array of strings",
                    "collection_ids",
                    "invalid_type",
                ));
            }
        };
        let _: CollectionsListParams = crate::process::params::deserialize(values)?;
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        let mut statement = crate::storage::db::map_db(
            "collections list prepare",
            conn.prepare(
                "SELECT c.collection_id, c.name, c.description, c.revision,
                        c.created_at, c.updated_at,
                        (SELECT COUNT(*) FROM collection_members m
                         JOIN assets a ON a.asset_id = m.asset_id
                         WHERE m.collection_id = c.collection_id AND a.lifecycle = 'active')
                 FROM collections c
                 ORDER BY c.name ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok(CollectionView {
                    collection_id: row.get(0)?,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    revision: row.get::<_, i64>(3)?.max(0) as u64,
                    member_count: row.get::<_, i64>(6)?.max(0) as u64,
                    created_at: row.get(4)?,
                    updated_at: row.get(5)?,
                })
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        let mut collections = crate::storage::db::map_db("collections list query", rows)?;
        if let Some(ids) = &requested {
            let wanted: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
            collections.retain(|collection| wanted.contains(collection.collection_id.as_str()));
        }
        if scope.is_restricted() {
            let mut visible = Vec::with_capacity(collections.len());
            for mut collection in collections {
                if !scope.can_read_collection(&collection.collection_id) {
                    continue;
                }
                let member_ids: Vec<(String, String)> = {
                    let mut statement = crate::storage::db::map_db(
                        "collection visible members prepare",
                        conn.prepare(
                            "SELECT m.asset_id, a.placement_path
                             FROM collection_members m
                             JOIN assets a ON a.asset_id = m.asset_id
                             WHERE m.collection_id = ?1 AND a.lifecycle = 'active'",
                        ),
                    )?;
                    let mapped = statement
                        .query_map(params![collection.collection_id], |row| {
                            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                        })
                        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
                    crate::storage::db::map_db("collection visible members query", mapped)?
                };
                collection.member_count = member_ids
                    .iter()
                    .filter(|(asset_id, placement)| scope.can_read_asset(asset_id, placement))
                    .count() as u64;
                visible.push(collection);
            }
            collections = visible;
        }
        let result = CollectionsListResult { collections };
        serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

// ---------------------------------------------------------------------------
// collections.update parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum CollectionOp {
    Create {
        name: String,
        description: Option<String>,
    },
    Rename {
        collection_id: String,
        expected_revision: Option<u64>,
        name: Option<String>,
        /// `Some(None)` clears the description, `Some(Some(text))` sets it,
        /// `None` keeps it.
        description: Option<Option<String>>,
    },
    Delete {
        collection_id: String,
        expected_revision: Option<u64>,
    },
    AddMembers {
        collection_id: String,
        asset_ids: Vec<String>,
    },
    RemoveMembers {
        collection_id: String,
        asset_ids: Vec<String>,
    },
}

impl CollectionOp {
    fn collection_id(&self) -> Option<&str> {
        match self {
            CollectionOp::Create { .. } => None,
            CollectionOp::Rename { collection_id, .. }
            | CollectionOp::Delete { collection_id, .. }
            | CollectionOp::AddMembers { collection_id, .. }
            | CollectionOp::RemoveMembers { collection_id, .. } => Some(collection_id),
        }
    }
}

struct ParsedUpdate {
    dry_run: bool,
    atomic: bool,
    operations: Vec<CollectionOp>,
}

fn parse_name(value: &Value) -> Result<String, ApiError> {
    let Some(text) = value.as_str() else {
        return Err(invalid("name must be a string", "name", "invalid_type"));
    };
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_NAME_CHARS {
        return Err(invalid(
            "name must be 1-128 characters",
            "name",
            "invalid_name",
        ));
    }
    Ok(trimmed.to_string())
}

fn parse_description(value: &Value) -> Result<Option<String>, ApiError> {
    let Some(text) = value.as_str() else {
        return Err(invalid(
            "description must be a string",
            "description",
            "invalid_type",
        ));
    };
    if text.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(invalid(
            "description exceeds 1024 characters",
            "description",
            "too_long",
        ));
    }
    Ok((!text.is_empty()).then_some(text.to_string()))
}

fn parse_optional_expected_revision(
    object: &serde_json::Map<String, Value>,
) -> Result<Option<u64>, ApiError> {
    match object.get("expected_revision") {
        None => Ok(None),
        Some(value) => value.as_u64().map(Some).ok_or_else(|| {
            invalid(
                "expected_revision must be a non-negative integer",
                "expected_revision",
                "invalid_type",
            )
        }),
    }
}

fn required_string(
    object: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<String, ApiError> {
    let value = object.get(field).ok_or_else(|| missing_field(field))?;
    let text = crate::process::params::require_string(value, field, false)?;
    Ok(text.to_string())
}

fn parse_asset_ids(object: &serde_json::Map<String, Value>) -> Result<Vec<String>, ApiError> {
    let value = object
        .get("asset_ids")
        .ok_or_else(|| missing_field("asset_ids"))?;
    let Some(items) = value.as_array() else {
        return Err(invalid(
            "asset_ids must be an array of strings",
            "asset_ids",
            "invalid_type",
        ));
    };
    if items.is_empty() {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "asset_ids must not be empty")
                .with_detail("field", "asset_ids")
                .with_detail("reason", "empty_batch"),
        );
    }
    if items.len() > MAX_BATCH_ITEMS {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "asset_ids exceeds maximum item count",
        )
        .with_detail("field", "asset_ids")
        .with_detail("reason", "batch_too_large")
        .with_detail("max_items", MAX_BATCH_ITEMS));
    }
    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        let Some(text) = item.as_str() else {
            return Err(invalid(
                "asset_ids must be an array of strings",
                "asset_ids",
                "invalid_type",
            ));
        };
        if !ids.iter().any(|existing| existing == text) {
            ids.push(text.to_string());
        }
    }
    Ok(ids)
}

fn parse_update(values: &Value) -> Result<ParsedUpdate, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["dry_run", "atomic", "operations"],
        "collections.update params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let dry_run = crate::process::params::optional_bool(object, "dry_run")?.unwrap_or(false);
    let atomic = crate::process::params::optional_bool(object, "atomic")?.unwrap_or(false);
    let raw_operations = object.get("operations").ok_or_else(|| {
        crate::process::params::invalid_params("missing field `operations`")
            .with_detail("field", "operations")
            .with_detail("reason", "missing_field")
    })?;
    let Some(items) = raw_operations.as_array() else {
        return Err(invalid(
            "operations must be an array",
            "operations",
            "invalid_type",
        ));
    };
    if items.is_empty() {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "operations must not be empty")
                .with_detail("field", "operations")
                .with_detail("reason", "empty_batch"),
        );
    }
    if items.len() > MAX_BATCH_ITEMS {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "operations exceeds maximum item count",
        )
        .with_detail("field", "operations")
        .with_detail("reason", "batch_too_large")
        .with_detail("max_items", MAX_BATCH_ITEMS));
    }
    let mut operations = Vec::with_capacity(items.len());
    for raw in items {
        let Some(op_object) = raw.as_object() else {
            return Err(invalid(
                "operation must be an object",
                "operations",
                "invalid_type",
            ));
        };
        let Some(op_value) = op_object.get("op") else {
            return Err(missing_field("op"));
        };
        let Some(op) = op_value.as_str() else {
            return Err(invalid("op must be a string", "op", "invalid_type"));
        };
        let allowed: &[&str] = match op {
            "create" => &["op", "name", "description"],
            "rename" => &[
                "op",
                "collection_id",
                "expected_revision",
                "name",
                "description",
            ],
            "delete" => &["op", "collection_id", "expected_revision"],
            "add_members" | "remove_members" => &["op", "collection_id", "asset_ids"],
            _ => {
                return Err(invalid(
                    "unknown collection operation",
                    "op",
                    "invalid_value",
                ));
            }
        };
        for key in op_object.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(crate::process::params::unknown_field(
                    key,
                    "collections.update operation",
                ));
            }
        }
        let operation = match op {
            "create" => {
                let name_value = op_object.get("name").ok_or_else(|| missing_field("name"))?;
                let name = parse_name(name_value)?;
                let description = match op_object.get("description") {
                    None => None,
                    Some(value) => parse_description(value)?,
                };
                CollectionOp::Create { name, description }
            }
            "rename" => {
                let collection_id = required_string(op_object, "collection_id")?;
                let expected_revision = parse_optional_expected_revision(op_object)?;
                let name = match op_object.get("name") {
                    None => None,
                    Some(value) => Some(parse_name(value)?),
                };
                let description = match op_object.get("description") {
                    None => None,
                    Some(value) => Some(parse_description(value)?),
                };
                if name.is_none() && description.is_none() {
                    return Err(invalid(
                        "rename requires name or description",
                        "rename",
                        "missing_field",
                    ));
                }
                CollectionOp::Rename {
                    collection_id,
                    expected_revision,
                    name,
                    description,
                }
            }
            "delete" => {
                let collection_id = required_string(op_object, "collection_id")?;
                let expected_revision = parse_optional_expected_revision(op_object)?;
                CollectionOp::Delete {
                    collection_id,
                    expected_revision,
                }
            }
            "add_members" => CollectionOp::AddMembers {
                collection_id: required_string(op_object, "collection_id")?,
                asset_ids: parse_asset_ids(op_object)?,
            },
            "remove_members" => CollectionOp::RemoveMembers {
                collection_id: required_string(op_object, "collection_id")?,
                asset_ids: parse_asset_ids(op_object)?,
            },
            _ => {
                return Err(invalid(
                    "unknown collection operation",
                    "op",
                    "invalid_value",
                ));
            }
        };
        operations.push(operation);
    }
    // Validate the envelope and operation shapes against the shared DTOs so
    // the API contract types stay authoritative.
    let _: CollectionsUpdateParams = crate::process::params::deserialize(values)?;
    Ok(ParsedUpdate {
        dry_run,
        atomic,
        operations,
    })
}

// ---------------------------------------------------------------------------
// collections.update execution
// ---------------------------------------------------------------------------

fn collection_field_source(auth: &AuthContext, now_text: &str) -> FieldSource {
    let mut source = auth.field_source(now_text, None);
    source.review_status = Some(ReviewStatus::Accepted);
    source
}

fn actor_json(auth: &AuthContext) -> String {
    serde_json::to_string(&auth.actor_ref()).unwrap_or_else(|_| "{}".to_string())
}

fn collection_audit<'a>(
    auth: &'a AuthContext,
    now_text: &'a str,
    request_id: &'a str,
    resource: &'a str,
    detail: Value,
) -> crate::storage::store::AuditRecord<'a> {
    auth.audit_record(
        now_text,
        request_id,
        "collections.update",
        Some(resource),
        "ok",
        None,
        detail,
    )
}

fn result_failed(
    index: u32,
    op: CollectionOperationKind,
    collection_id: Option<String>,
    error: ApiError,
) -> CollectionOperationResult {
    CollectionOperationResult {
        index,
        op,
        ok: false,
        error: Some(error),
        collection_id,
        name: None,
        revision: None,
        status: CollectionOperationStatus::Failed,
        added: Vec::new(),
        removed: Vec::new(),
        unchanged: Vec::new(),
        failed: Vec::new(),
    }
}

fn update_asset_collections(
    conn: &Connection,
    asset: &AssetRow,
    new_collections: Vec<String>,
    source: &FieldSource,
    actor: Option<Value>,
    now_text: &str,
) -> Result<u64, ApiError> {
    let mut new_fields = asset.metadata.clone();
    new_fields.collections = new_collections;
    let mut changes = new_fields.clone();
    changes.collections.sort();
    changes.collections.dedup();
    let commit = commit_metadata_change(
        conn,
        &MetadataCommitRequest {
            asset,
            new_fields: &changes,
            source,
            audit: None,
            event_type: crate::metadata::commands::EVENT_METADATA_UPDATED,
            event_extra: None,
            actor,
            now_text,
            explicit_tag_rewrite: false,
        },
    )?;
    Ok(commit.revision)
}

#[allow(clippy::too_many_arguments)]
fn process_create(
    conn: &Connection,
    auth: &AuthContext,
    index: u32,
    name: &str,
    description: &Option<String>,
    dry_run: bool,
    now_text: &str,
    request_id: &str,
    any_changed: &mut bool,
) -> Result<CollectionOperationResult, ApiError> {
    if let Some(existing) = load_collection_by_name(conn, name)? {
        return Ok(result_failed(
            index,
            CollectionOperationKind::Create,
            None,
            collection_name_exists_error(&existing),
        ));
    }
    let collection_id = uuid::Uuid::new_v4().to_string();
    crate::storage::db::map_db(
        "collection insert",
        conn.execute(
            "INSERT INTO collections(
                collection_id, name, description, revision, created_at, updated_at, created_by_json
             ) VALUES (?1, ?2, ?3, 1, ?4, ?4, ?5)",
            params![collection_id, name, description, now_text, actor_json(auth)],
        ),
    )?;
    if !dry_run {
        crate::storage::store::insert_event(
            conn,
            "collection.created",
            now_text,
            &json!({ "collection_id": collection_id, "name": name, "actor": auth.event_actor() }),
        )
        .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
        let resource = format!("collection:{collection_id}");
        let mut detail = Map::new();
        detail.insert("op".to_string(), json!("create"));
        detail.insert("collection_id".to_string(), json!(collection_id));
        detail.insert("name".to_string(), json!(name));
        if let Some(description) = description {
            detail.insert("description".to_string(), json!(description));
        }
        crate::storage::store::insert_audit(
            conn,
            &collection_audit(auth, now_text, request_id, &resource, Value::Object(detail)),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        *any_changed = true;
    }
    Ok(CollectionOperationResult {
        index,
        op: CollectionOperationKind::Create,
        ok: true,
        error: None,
        collection_id: (!dry_run).then_some(collection_id),
        name: Some(name.to_string()),
        revision: (!dry_run).then_some(1),
        status: if dry_run {
            CollectionOperationStatus::WouldApply
        } else {
            CollectionOperationStatus::Applied
        },
        added: Vec::new(),
        removed: Vec::new(),
        unchanged: Vec::new(),
        failed: Vec::new(),
    })
}

#[allow(clippy::too_many_arguments)]
fn process_rename(
    conn: &Connection,
    auth: &AuthContext,
    index: u32,
    collection_id: &str,
    expected_revision: Option<u64>,
    new_name: &Option<String>,
    new_description: &Option<Option<String>>,
    dry_run: bool,
    now_text: &str,
    request_id: &str,
    any_changed: &mut bool,
) -> Result<CollectionOperationResult, ApiError> {
    let scope = crate::access::AccessScope::load(conn, auth)?;
    if !scope.can_read_collection(collection_id) {
        return Ok(result_failed(
            index,
            CollectionOperationKind::Rename,
            Some(collection_id.to_string()),
            assets::not_found_error(),
        ));
    }
    let Some(current) = load_collection(conn, collection_id)? else {
        return Ok(result_failed(
            index,
            CollectionOperationKind::Rename,
            Some(collection_id.to_string()),
            assets::not_found_error(),
        ));
    };
    if let Some(expected) = expected_revision
        && expected != current.revision
    {
        return Ok(result_failed(
            index,
            CollectionOperationKind::Rename,
            Some(collection_id.to_string()),
            stale_collection_revision_error(&current),
        ));
    }
    let target_name = match new_name {
        Some(name) if name != &current.name => {
            if let Some(existing) = load_collection_by_name(conn, name)?
                && existing.collection_id != collection_id
            {
                return Ok(result_failed(
                    index,
                    CollectionOperationKind::Rename,
                    Some(collection_id.to_string()),
                    collection_name_exists_error(&existing),
                ));
            }
            Some(name.clone())
        }
        _ => None,
    };
    let target_description = match new_description {
        Some(description) if description != &current.description => Some(description.clone()),
        _ => None,
    };
    if target_name.is_none() && target_description.is_none() {
        return Ok(CollectionOperationResult {
            index,
            op: CollectionOperationKind::Rename,
            ok: true,
            error: None,
            collection_id: Some(collection_id.to_string()),
            name: Some(current.name.clone()),
            revision: Some(current.revision),
            status: if dry_run {
                CollectionOperationStatus::WouldUnchanged
            } else {
                CollectionOperationStatus::Unchanged
            },
            added: Vec::new(),
            removed: Vec::new(),
            unchanged: Vec::new(),
            failed: Vec::new(),
        });
    }
    let final_name = target_name.as_deref().unwrap_or(&current.name);
    let final_description = match &target_description {
        Some(description) => description.clone(),
        None => current.description.clone(),
    };
    let next_revision = current.revision.saturating_add(1);
    crate::storage::db::map_db(
        "collection rename",
        conn.execute(
            "UPDATE collections
             SET name = ?1, description = ?2, revision = ?3, updated_at = ?4
             WHERE collection_id = ?5",
            params![
                final_name,
                final_description,
                next_revision as i64,
                now_text,
                collection_id
            ],
        ),
    )?;
    if !dry_run {
        let mut changed = Vec::new();
        if target_name.is_some() {
            changed.push("name");
        }
        if target_description.is_some() {
            changed.push("description");
        }
        crate::storage::store::insert_event(
            conn,
            "collection.updated",
            now_text,
            &json!({
                "collection_id": collection_id,
                "name": final_name,
                "changed_fields": changed,
                "actor": auth.event_actor(),
            }),
        )
        .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
        let resource = format!("collection:{collection_id}");
        crate::storage::store::insert_audit(
            conn,
            &collection_audit(
                auth,
                now_text,
                request_id,
                &resource,
                json!({
                    "op": "rename",
                    "collection_id": collection_id,
                    "previous_name": current.name,
                    "name": final_name,
                    "previous_description": current.description,
                    "description": final_description,
                }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        *any_changed = true;
    }
    Ok(CollectionOperationResult {
        index,
        op: CollectionOperationKind::Rename,
        ok: true,
        error: None,
        collection_id: Some(collection_id.to_string()),
        name: Some(final_name.to_string()),
        revision: Some(if dry_run {
            current.revision
        } else {
            next_revision
        }),
        status: if dry_run {
            CollectionOperationStatus::WouldApply
        } else {
            CollectionOperationStatus::Applied
        },
        added: Vec::new(),
        removed: Vec::new(),
        unchanged: Vec::new(),
        failed: Vec::new(),
    })
}

#[allow(clippy::too_many_arguments)]
fn process_delete(
    conn: &Connection,
    auth: &AuthContext,
    index: u32,
    collection_id: &str,
    expected_revision: Option<u64>,
    dry_run: bool,
    now_text: &str,
    request_id: &str,
    any_changed: &mut bool,
) -> Result<CollectionOperationResult, ApiError> {
    let scope = crate::access::AccessScope::load(conn, auth)?;
    if !scope.can_read_collection(collection_id) {
        return Ok(result_failed(
            index,
            CollectionOperationKind::Delete,
            Some(collection_id.to_string()),
            assets::not_found_error(),
        ));
    }
    let Some(current) = load_collection(conn, collection_id)? else {
        return Ok(result_failed(
            index,
            CollectionOperationKind::Delete,
            Some(collection_id.to_string()),
            assets::not_found_error(),
        ));
    };
    if let Some(expected) = expected_revision
        && expected != current.revision
    {
        return Ok(result_failed(
            index,
            CollectionOperationKind::Delete,
            Some(collection_id.to_string()),
            stale_collection_revision_error(&current),
        ));
    }
    let member_ids = load_member_ids(conn, collection_id)?;
    let mut old_assets: Vec<AssetRow> = Vec::new();
    for asset_id in &member_ids {
        if let Some(asset) = assets::load_asset(conn, asset_id)?
            && asset.lifecycle != LifecycleState::Purged
        {
            old_assets.push(asset);
        }
    }
    crate::storage::db::map_db(
        "collection members delete all",
        conn.execute(
            "DELETE FROM collection_members WHERE collection_id = ?1",
            params![collection_id],
        ),
    )?;
    let source = collection_field_source(auth, now_text);
    for asset in &old_assets {
        let new_collections: Vec<String> = asset
            .metadata
            .collections
            .iter()
            .filter(|id| id.as_str() != collection_id)
            .cloned()
            .collect();
        update_asset_collections(
            conn,
            asset,
            new_collections,
            &source,
            Some(auth.event_actor()),
            now_text,
        )?;
        if !dry_run {
            *any_changed = true;
        }
    }
    crate::storage::db::map_db(
        "collection delete",
        conn.execute(
            "DELETE FROM collections WHERE collection_id = ?1",
            params![collection_id],
        ),
    )?;
    if !dry_run {
        crate::storage::store::insert_event(
            conn,
            "collection.deleted",
            now_text,
            &json!({ "collection_id": collection_id, "name": current.name, "actor": auth.event_actor() }),
        )
        .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
        let resource = format!("collection:{collection_id}");
        crate::storage::store::insert_audit(
            conn,
            &collection_audit(
                auth,
                now_text,
                request_id,
                &resource,
                json!({
                    "op": "delete",
                    "collection_id": collection_id,
                    "name": current.name,
                    "removed": member_ids,
                }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        *any_changed = true;
    }
    let visible_removed: Vec<String> = if scope.is_unrestricted() {
        member_ids
    } else {
        member_ids
            .into_iter()
            .filter(|asset_id| {
                assets::load_asset(conn, asset_id)
                    .ok()
                    .flatten()
                    .is_some_and(|asset| {
                        scope.can_read_asset(&asset.asset_id, &asset.placement_path)
                    })
            })
            .collect()
    };
    Ok(CollectionOperationResult {
        index,
        op: CollectionOperationKind::Delete,
        ok: true,
        error: None,
        collection_id: Some(collection_id.to_string()),
        name: None,
        revision: None,
        status: if dry_run {
            CollectionOperationStatus::WouldApply
        } else {
            CollectionOperationStatus::Applied
        },
        added: Vec::new(),
        removed: visible_removed,
        unchanged: Vec::new(),
        failed: Vec::new(),
    })
}

#[allow(clippy::too_many_arguments)]
fn process_members(
    conn: &Connection,
    auth: &AuthContext,
    index: u32,
    op: CollectionOperationKind,
    collection_id: &str,
    asset_ids: &[String],
    dry_run: bool,
    now_text: &str,
    request_id: &str,
    any_changed: &mut bool,
) -> Result<CollectionOperationResult, ApiError> {
    let adding = matches!(op, CollectionOperationKind::AddMembers);
    let scope = crate::access::AccessScope::load(conn, auth)?;
    if !scope.can_read_collection(collection_id) {
        return Ok(result_failed(
            index,
            op,
            Some(collection_id.to_string()),
            assets::not_found_error(),
        ));
    }
    let Some(current) = load_collection(conn, collection_id)? else {
        return Ok(result_failed(
            index,
            op,
            Some(collection_id.to_string()),
            assets::not_found_error(),
        ));
    };
    let source = collection_field_source(auth, now_text);
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut unchanged = Vec::new();
    let mut failed: Vec<CollectionMemberFailure> = Vec::new();

    for asset_id in asset_ids {
        let asset = match assets::load_asset(conn, asset_id)? {
            None => {
                failed.push(CollectionMemberFailure {
                    asset_id: asset_id.clone(),
                    error: assets::not_found_error(),
                });
                continue;
            }
            Some(asset) if asset.lifecycle == LifecycleState::Purged => {
                failed.push(CollectionMemberFailure {
                    asset_id: asset_id.clone(),
                    error: assets::not_found_error(),
                });
                continue;
            }
            Some(asset) if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) => {
                failed.push(CollectionMemberFailure {
                    asset_id: asset_id.clone(),
                    error: assets::not_found_error(),
                });
                continue;
            }
            Some(asset) if adding && asset.lifecycle == LifecycleState::Trashed => {
                failed.push(CollectionMemberFailure {
                    asset_id: asset_id.clone(),
                    error: assets::asset_not_active_error(),
                });
                continue;
            }
            Some(asset)
                if !scope.can_read_field(&asset.asset_id, &asset.placement_path, "collections") =>
            {
                failed.push(CollectionMemberFailure {
                    asset_id: asset_id.clone(),
                    error: crate::access::rights::field_out_of_scope("collections"),
                });
                continue;
            }
            Some(asset) => asset,
        };
        let is_member: bool = crate::storage::db::map_db(
            "collection membership lookup",
            conn.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM collection_members
                    WHERE collection_id = ?1 AND asset_id = ?2
                 )",
                params![collection_id, asset_id],
                |row| row.get::<_, i64>(0),
            )
            .map(|value| value != 0),
        )?;
        if adding {
            if is_member {
                unchanged.push(asset_id.clone());
                continue;
            }
            crate::storage::db::map_db(
                "collection member insert",
                conn.execute(
                    "INSERT INTO collection_members(collection_id, asset_id, added_at, added_by_json)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![collection_id, asset_id, now_text, actor_json(auth)],
                ),
            )?;
            let mut new_collections = asset.metadata.collections.clone();
            new_collections.push(collection_id.to_string());
            update_asset_collections(
                conn,
                &asset,
                new_collections,
                &source,
                Some(auth.event_actor()),
                now_text,
            )?;
            added.push(asset_id.clone());
            if !dry_run {
                *any_changed = true;
            }
        } else {
            if !is_member {
                unchanged.push(asset_id.clone());
                continue;
            }
            crate::storage::db::map_db(
                "collection member delete",
                conn.execute(
                    "DELETE FROM collection_members WHERE collection_id = ?1 AND asset_id = ?2",
                    params![collection_id, asset_id],
                ),
            )?;
            let new_collections: Vec<String> = asset
                .metadata
                .collections
                .iter()
                .filter(|id| id.as_str() != collection_id)
                .cloned()
                .collect();
            update_asset_collections(
                conn,
                &asset,
                new_collections,
                &source,
                Some(auth.event_actor()),
                now_text,
            )?;
            removed.push(asset_id.clone());
            if !dry_run {
                *any_changed = true;
            }
        }
    }

    if failed.len() == asset_ids.len() {
        let error = failed
            .first()
            .map(|failure| failure.error.clone())
            .unwrap_or_else(assets::not_found_error);
        return Ok(CollectionOperationResult {
            index,
            op,
            ok: false,
            error: Some(error),
            collection_id: Some(collection_id.to_string()),
            name: None,
            revision: None,
            status: CollectionOperationStatus::Failed,
            added,
            removed,
            unchanged,
            failed,
        });
    }
    let member_changed = !added.is_empty() || !removed.is_empty();
    let status = if !failed.is_empty() {
        CollectionOperationStatus::Partial
    } else if member_changed {
        if dry_run {
            CollectionOperationStatus::WouldApply
        } else {
            CollectionOperationStatus::Applied
        }
    } else if dry_run {
        CollectionOperationStatus::WouldUnchanged
    } else {
        CollectionOperationStatus::Unchanged
    };
    let next_revision = current.revision.saturating_add(1);
    if member_changed {
        crate::storage::db::map_db(
            "collection revision bump",
            conn.execute(
                "UPDATE collections SET revision = ?1, updated_at = ?2 WHERE collection_id = ?3",
                params![next_revision as i64, now_text, collection_id],
            ),
        )?;
        if !dry_run {
            let op_name = if adding {
                "add_members"
            } else {
                "remove_members"
            };
            crate::storage::store::insert_event(
                conn,
                "collection.updated",
                now_text,
                &json!({
                    "collection_id": collection_id,
                    "revision": next_revision,
                    "added": added,
                    "removed": removed,
                    "actor": auth.event_actor(),
                }),
            )
            .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
            let resource = format!("collection:{collection_id}");
            crate::storage::store::insert_audit(
                conn,
                &collection_audit(
                    auth,
                    now_text,
                    request_id,
                    &resource,
                    json!({
                        "op": op_name,
                        "collection_id": collection_id,
                        "added": added,
                        "removed": removed,
                    }),
                ),
            )
            .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
            *any_changed = true;
        }
    }
    Ok(CollectionOperationResult {
        index,
        op,
        ok: true,
        error: None,
        collection_id: Some(collection_id.to_string()),
        name: None,
        revision: Some(if dry_run || !member_changed {
            current.revision
        } else {
            next_revision
        }),
        status,
        added,
        removed,
        unchanged,
        failed,
    })
}

#[allow(clippy::too_many_arguments)]
fn process_operation(
    conn: &Connection,
    auth: &AuthContext,
    index: u32,
    operation: &CollectionOp,
    dry_run: bool,
    now_text: &str,
    request_id: &str,
    any_changed: &mut bool,
) -> Result<CollectionOperationResult, ApiError> {
    match operation {
        CollectionOp::Create { name, description } => process_create(
            conn,
            auth,
            index,
            name,
            description,
            dry_run,
            now_text,
            request_id,
            any_changed,
        ),
        CollectionOp::Rename {
            collection_id,
            expected_revision,
            name,
            description,
        } => process_rename(
            conn,
            auth,
            index,
            collection_id,
            *expected_revision,
            name,
            description,
            dry_run,
            now_text,
            request_id,
            any_changed,
        ),
        CollectionOp::Delete {
            collection_id,
            expected_revision,
        } => process_delete(
            conn,
            auth,
            index,
            collection_id,
            *expected_revision,
            dry_run,
            now_text,
            request_id,
            any_changed,
        ),
        CollectionOp::AddMembers {
            collection_id,
            asset_ids,
        } => process_members(
            conn,
            auth,
            index,
            CollectionOperationKind::AddMembers,
            collection_id,
            asset_ids,
            dry_run,
            now_text,
            request_id,
            any_changed,
        ),
        CollectionOp::RemoveMembers {
            collection_id,
            asset_ids,
        } => process_members(
            conn,
            auth,
            index,
            CollectionOperationKind::RemoveMembers,
            collection_id,
            asset_ids,
            dry_run,
            now_text,
            request_id,
            any_changed,
        ),
    }
}

fn sanitize_replayed_update_result(
    conn: &Connection,
    auth: &AuthContext,
    value: Value,
) -> Result<Value, ApiError> {
    if auth.is_admin() {
        return Ok(value);
    }
    let scope = crate::access::AccessScope::load(conn, auth)?;
    if scope.is_unrestricted() {
        return Ok(value);
    }
    let Ok(mut result) = serde_json::from_value::<CollectionsUpdateResult>(value.clone()) else {
        return Ok(value);
    };
    for operation in &mut result.operations {
        if let Some(collection_id) = operation.collection_id.as_deref()
            && !scope.can_read_collection(collection_id)
        {
            operation.collection_id = None;
            operation.name = None;
            operation.revision = None;
            operation.added.clear();
            operation.removed.clear();
            operation.unchanged.clear();
            operation.failed.clear();
            operation.ok = false;
            operation.status = CollectionOperationStatus::Failed;
            operation.error = Some(assets::not_found_error());
            continue;
        }
        let keep_assets = |asset_ids: &mut Vec<String>| -> Result<(), ApiError> {
            let mut visible = Vec::with_capacity(asset_ids.len());
            for asset_id in asset_ids.drain(..) {
                if scope.can_read_asset_by_id(conn, &asset_id)? {
                    visible.push(asset_id);
                }
            }
            *asset_ids = visible;
            Ok(())
        };
        keep_assets(&mut operation.added)?;
        keep_assets(&mut operation.removed)?;
        keep_assets(&mut operation.unchanged)?;
        let had_failed = !operation.failed.is_empty();
        let mut visible_failed = Vec::with_capacity(operation.failed.len());
        for failure in operation.failed.drain(..) {
            if scope.can_read_asset_by_id(conn, &failure.asset_id)? {
                visible_failed.push(failure);
            }
        }
        operation.failed = visible_failed;
        if had_failed {
            operation.error = match operation.failed.first() {
                Some(failure) => Some(failure.error.clone()),
                None => Some(assets::not_found_error()),
            };
        }
    }
    let success_count = result.operations.iter().filter(|op| op.ok).count() as u32;
    let failure_count = (result.operations.len() as u32).saturating_sub(success_count);
    result.success_count = success_count;
    result.failure_count = failure_count;
    result.status = if failure_count == 0 {
        BatchStatus::Succeeded
    } else if success_count == 0 {
        BatchStatus::Failed
    } else {
        BatchStatus::Partial
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

pub(crate) fn update(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match update_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn update_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "collections.update";
    let parsed = parse_update(values)?;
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
        let replayed = sanitize_replayed_update_result(&tx, auth, replayed)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }

    let mut any_changed = false;
    let mut operations = Vec::with_capacity(parsed.operations.len());
    let mut failures: Vec<Value> = Vec::new();
    for (index, operation) in parsed.operations.iter().enumerate() {
        let outcome = process_operation(
            &tx,
            auth,
            index as u32,
            operation,
            parsed.dry_run,
            &now_text,
            request_id,
            &mut any_changed,
        )?;
        if !outcome.ok {
            let mut failure = Map::new();
            failure.insert("item_index".to_string(), Value::from(index as u32));
            if let Some(collection_id) = operation.collection_id() {
                failure.insert(
                    "collection_id".to_string(),
                    Value::String(collection_id.to_string()),
                );
            }
            failure.insert(
                "error".to_string(),
                outcome
                    .error
                    .clone()
                    .map(|error| serde_json::to_value(&error).unwrap_or(Value::Null))
                    .unwrap_or(Value::Null),
            );
            failures.push(Value::Object(failure));
        }
        operations.push(outcome);
    }
    if parsed.atomic && !parsed.dry_run && !failures.is_empty() {
        drop(tx);
        drop(conn);
        return Err(ApiError::new(ErrorCode::Conflict, "atomic batch aborted")
            .with_detail("reason", "atomic_batch_aborted")
            .with_detail("failures", failures));
    }

    let success_count = operations.iter().filter(|op| op.ok).count() as u32;
    let failure_count = (operations.len() as u32).saturating_sub(success_count);
    let status = if failure_count == 0 {
        BatchStatus::Succeeded
    } else if success_count == 0 {
        BatchStatus::Failed
    } else {
        BatchStatus::Partial
    };
    let result = CollectionsUpdateResult {
        dry_run: parsed.dry_run,
        atomic: parsed.atomic,
        status,
        success_count,
        failure_count,
        operations,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    if parsed.dry_run {
        drop(tx);
        return Ok(value);
    }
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
        if any_changed {
            crate::process::fault::trigger("tx.after_authority_writes_before_commit");
        }
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        if any_changed {
            crate::process::fault::trigger("response.after_commit_before_send");
        }
    } else {
        drop(tx);
    }
    Ok(value)
}
