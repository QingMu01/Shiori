//! Job payload types, stale / access rechecks at execution time.

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{ActorRef, ApiError, ErrorCode, FieldSourceKind, MetadataFields};

use crate::assets::{self, VersionRow};
use crate::jobs::ClaimedJob;

// ---------------------------------------------------------------------------
// Save-as job runner
// ---------------------------------------------------------------------------
#[derive(Debug, Clone)]
pub(super) struct SaveAsActorPayload {
    pub(super) field_source_kind: FieldSourceKind,
    pub(super) created_by: ActorRef,
    pub(super) session_id: Option<String>,
    pub(super) adapter: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct SaveAsPlanPayload {
    pub(super) source_asset_id: String,
    pub(super) source_version_id: String,
    pub(super) bind_current: bool,
    pub(super) selection: Value,
    pub(super) placement_path: String,
    pub(super) metadata: MetadataFields,
    pub(super) metadata_provided: bool,
    pub(super) actor: SaveAsActorPayload,
    pub(super) delivery_id: Option<String>,
    pub(super) delivery_item_index: Option<u32>,
}

fn parse_actor_payload(raw: &Value) -> Result<SaveAsActorPayload, ApiError> {
    let kind_text = raw
        .get("field_source_kind")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as actor kind is missing"))?;
    let field_source_kind = match kind_text {
        "ai" => FieldSourceKind::Ai,
        "human" => FieldSourceKind::Human,
        "admin" => FieldSourceKind::Admin,
        _ => {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "save_as actor kind is invalid",
            ));
        }
    };
    let actor_ref_value = raw
        .get("actor_ref")
        .cloned()
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as actor_ref is missing"))?;
    let created_by: ActorRef = serde_json::from_value(actor_ref_value)
        .map_err(|error| crate::storage::db::internal_error("save_as actor decode", error))?;
    let session_id = raw
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    let adapter = raw
        .get("adapter")
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(SaveAsActorPayload {
        field_source_kind,
        created_by,
        session_id,
        adapter,
    })
}

pub(super) fn parse_plan_payload(job: &ClaimedJob) -> Result<SaveAsPlanPayload, ApiError> {
    let payload = &job.payload;
    let source_asset_id = payload
        .get("source_asset_id")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as payload missing asset"))?
        .to_string();
    let source_version_id = payload
        .get("source_version_id")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as payload missing version"))?
        .to_string();
    let bind_current = payload
        .get("bind_current")
        .and_then(Value::as_bool)
        .ok_or_else(|| {
            ApiError::new(ErrorCode::Internal, "save_as payload missing bind_current")
        })?;
    let selection = payload
        .get("selection")
        .cloned()
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as payload missing selection"))?;
    let placement_path = payload
        .get("placement_path")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as payload missing placement"))?
        .to_string();
    let metadata_value = payload
        .get("metadata")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let metadata: MetadataFields = serde_json::from_value(metadata_value)
        .map_err(|error| crate::storage::db::internal_error("save_as metadata decode", error))?;
    let metadata_provided = payload
        .get("metadata_provided")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let actor_raw = payload
        .get("actor")
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as payload missing actor"))?;
    let actor = parse_actor_payload(actor_raw)?;
    let delivery_id = payload
        .get("delivery_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    let delivery_item_index = payload
        .get("delivery_item_index")
        .and_then(Value::as_u64)
        .map(|value| value as u32);
    Ok(SaveAsPlanPayload {
        source_asset_id,
        source_version_id,
        bind_current,
        selection,
        placement_path,
        metadata,
        metadata_provided,
        actor,
        delivery_id,
        delivery_item_index,
    })
}

pub(super) fn save_as_stale_error(
    conn: &Connection,
    asset_id: &str,
    current_version_id: &str,
) -> ApiError {
    let version_number: i64 = crate::storage::db::map_db(
        "save_as stale version read",
        conn.query_row(
            "SELECT version_number FROM asset_versions WHERE version_id = ?1",
            params![current_version_id],
            |row| row.get(0),
        )
        .optional(),
    )
    .ok()
    .flatten()
    .unwrap_or(0);
    ApiError::new(ErrorCode::StaleVersion, "asset version changed").with_detail(
        "current",
        json!({
            "asset_id": asset_id,
            "current_version_id": current_version_id,
            "version": {
                "version_id": current_version_id,
                "version_number": version_number.max(0),
            },
            "version_number": version_number.max(0),
        }),
    )
}

fn save_as_access_scope(
    conn: &Connection,
    actor: &SaveAsActorPayload,
) -> Result<crate::access::AccessScope, ApiError> {
    if matches!(actor.field_source_kind, FieldSourceKind::Admin) {
        return Ok(crate::access::AccessScope::admin());
    }
    let kind = match actor.created_by.kind {
        shiori_api::ActorKind::Ai => shiori_api::PrincipalKind::Ai,
        _ => shiori_api::PrincipalKind::Human,
    };
    match actor.created_by.principal_id.as_deref() {
        Some(principal_id) => {
            crate::access::AccessScope::load_for_principal(conn, kind, principal_id)
        }
        None => Ok(crate::access::AccessScope::unrestricted()),
    }
}

pub(super) fn save_as_access_reason(
    conn: &Connection,
    actor: &SaveAsActorPayload,
    source_asset_id: &str,
    placement_path: &str,
) -> Result<Option<String>, ApiError> {
    let scope = save_as_access_scope(conn, actor)?;
    if scope.is_unrestricted() {
        return Ok(None);
    }
    let Some(asset) = assets::load_asset(conn, source_asset_id)? else {
        return Ok(None);
    };
    if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
        return Ok(Some("asset_out_of_scope".to_string()));
    }
    if !scope.can_access_placement(placement_path) {
        return Ok(Some("placement_out_of_scope".to_string()));
    }
    Ok(None)
}

pub(super) fn recheck_source_version(
    conn: &Connection,
    source_asset_id: &str,
    source_version_id: &str,
    bind_current: bool,
) -> Result<VersionRow, ApiError> {
    let asset = assets::load_asset(conn, source_asset_id)?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    match asset.lifecycle {
        shiori_api::LifecycleState::Active => {}
        shiori_api::LifecycleState::Trashed => {
            return Err(ApiError::new(ErrorCode::Conflict, "asset is not active")
                .with_detail("reason", "asset_not_active"));
        }
        shiori_api::LifecycleState::Purged => {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found")
                .with_detail("reason", "asset_purged"));
        }
    }
    if bind_current {
        match asset.current_version_id.as_deref() {
            Some(current) if current == source_version_id => {}
            Some(current) => {
                return Err(save_as_stale_error(conn, source_asset_id, current));
            }
            None => {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            }
        }
    }
    assets::load_version(conn, source_version_id)?
        .filter(|version| version.asset_id == source_asset_id)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))
}
