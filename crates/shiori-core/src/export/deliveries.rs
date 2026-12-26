//! Delivery records: `deliveries.list` / `deliveries.get` with visibility filtering.

use base64::Engine as _;
use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, DEFAULT_DELIVERIES_LIST_LIMIT, DeliveriesGetParams, DeliveriesListParams,
    DeliveriesListResult, DeliveryStatus, DeliverySummary, DeliveryView, ErrorCode,
    MAX_DELIVERIES_LIST_LIMIT, ProcessorRef,
};

use super::job_items::load_delivery_items;
use crate::process::auth::sha256_hex;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;

// ---------------------------------------------------------------------------
// Delivery records: deliveries.list / deliveries.get
// ---------------------------------------------------------------------------
#[derive(Debug, Clone)]
pub(super) struct DeliveryRow {
    pub(super) delivery_id: String,
    job_id: String,
    pub(super) owner_kind: String,
    pub(super) owner_session_id: Option<String>,
    library_visible: bool,
    pub(super) target_path: String,
    pub(super) status: DeliveryStatus,
    pub(super) manifest_schema: Option<String>,
    pub(super) manifest_sha256: Option<String>,
    pub(super) manifest_size_bytes: Option<i64>,
    pub(super) manifest_json: Option<String>,
    processor_id: String,
    processor_version: String,
    pub(super) item_count: i64,
    output_count: i64,
    total_bytes: i64,
    created_at: String,
    started_at: Option<String>,
    delivered_at: Option<String>,
    failed_at: Option<String>,
    error_json: Option<String>,
}

const DELIVERY_COLUMNS: &str = "delivery_id, job_id, owner_kind, owner_session_id, \
library_visible, target_path, status, manifest_schema, manifest_sha256, manifest_size_bytes, \
manifest_json, processor_id, processor_version, item_count, output_count, total_bytes, \
created_at, started_at, delivered_at, failed_at, error_json";

pub(super) fn parse_delivery_status(text: &str) -> Option<DeliveryStatus> {
    match text {
        "queued" => Some(DeliveryStatus::Queued),
        "running" => Some(DeliveryStatus::Running),
        "delivered" => Some(DeliveryStatus::Delivered),
        "failed" => Some(DeliveryStatus::Failed),
        _ => None,
    }
}

fn delivery_row_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeliveryRow> {
    let status_text: String = row.get(6)?;
    let status = parse_delivery_status(&status_text).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            6,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::other(format!(
                "invalid delivery status {status_text}"
            ))),
        )
    })?;
    Ok(DeliveryRow {
        delivery_id: row.get(0)?,
        job_id: row.get(1)?,
        owner_kind: row.get(2)?,
        owner_session_id: row.get(3)?,
        library_visible: row.get::<_, i64>(4)? != 0,
        target_path: row.get(5)?,
        status,
        manifest_schema: row.get(7)?,
        manifest_sha256: row.get(8)?,
        manifest_size_bytes: row.get(9)?,
        manifest_json: row.get(10)?,
        processor_id: row.get(11)?,
        processor_version: row.get(12)?,
        item_count: row.get(13)?,
        output_count: row.get(14)?,
        total_bytes: row.get(15)?,
        created_at: row.get(16)?,
        started_at: row.get(17)?,
        delivered_at: row.get(18)?,
        failed_at: row.get(19)?,
        error_json: row.get(20)?,
    })
}

fn load_delivery(conn: &Connection, delivery_id: &str) -> Result<Option<DeliveryRow>, ApiError> {
    let sql = format!("SELECT {DELIVERY_COLUMNS} FROM export_deliveries WHERE delivery_id = ?1");
    crate::storage::db::map_db(
        "delivery lookup",
        conn.query_row(&sql, params![delivery_id], delivery_row_from_row)
            .optional(),
    )
}

pub(super) fn load_delivery_by_job(
    conn: &Connection,
    job_id: &str,
) -> Result<Option<DeliveryRow>, ApiError> {
    let sql = format!("SELECT {DELIVERY_COLUMNS} FROM export_deliveries WHERE job_id = ?1");
    crate::storage::db::map_db(
        "delivery lookup by job",
        conn.query_row(&sql, params![job_id], delivery_row_from_row)
            .optional(),
    )
}

fn delivery_visible(auth: &AuthContext, row: &DeliveryRow) -> bool {
    if auth.is_admin() {
        return true;
    }
    let Some(session) = auth.session() else {
        return false;
    };
    if row.owner_kind == "session" && row.owner_session_id.as_deref() == Some(&session.session_id) {
        return true;
    }
    row.library_visible
}

/// Whether an `export.*` event's delivery may be shown to a restricted
/// viewer. Delivery items are checked so hidden assets are not counted.
pub(crate) fn event_delivery_visible(
    conn: &Connection,
    auth: &AuthContext,
    scope: &crate::access::AccessScope,
    delivery_id: &str,
) -> Result<bool, ApiError> {
    let Some(row) = load_delivery(conn, delivery_id)? else {
        return Ok(false);
    };
    if !delivery_visible(auth, &row) {
        return Ok(false);
    }
    if scope.is_unrestricted() {
        return Ok(true);
    }
    let items = load_delivery_items(conn, delivery_id)?;
    for item in &items {
        if !scope.can_read_asset_by_id(conn, &item.asset_id)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn parse_error_json(text: &str) -> Result<ApiError, ApiError> {
    serde_json::from_str::<ApiError>(text)
        .map_err(|error| crate::storage::db::internal_error("delivery error decode", error))
}

fn delivery_summary(row: &DeliveryRow) -> Result<DeliverySummary, ApiError> {
    let delivered = row.status == DeliveryStatus::Delivered;
    let error = match (&row.error_json, row.status) {
        (Some(text), DeliveryStatus::Failed) => Some(parse_error_json(text)?),
        _ => None,
    };
    Ok(DeliverySummary {
        delivery_id: row.delivery_id.clone(),
        job_id: row.job_id.clone(),
        status: row.status,
        target_path: row.target_path.clone(),
        manifest_schema: if delivered {
            row.manifest_schema.clone()
        } else {
            None
        },
        manifest_sha256: if delivered {
            row.manifest_sha256.clone()
        } else {
            None
        },
        manifest_size_bytes: if delivered {
            row.manifest_size_bytes.map(|value| value.max(0) as u64)
        } else {
            None
        },
        processor: ProcessorRef {
            id: row.processor_id.clone(),
            version: row.processor_version.clone(),
        },
        item_count: row.item_count.max(0) as u32,
        output_count: row.output_count.max(0) as u64,
        total_bytes: row.total_bytes.max(0) as u64,
        created_at: row.created_at.clone(),
        started_at: row.started_at.clone(),
        delivered_at: row.delivered_at.clone(),
        failed_at: row.failed_at.clone(),
        error,
    })
}

/// Returns `(status, item_count)` when the delivery exists and is visible to
/// the caller; `None` otherwise (indistinguishable not-found/not-visible).
pub(crate) fn delivery_visibility_info(
    conn: &Connection,
    auth: &AuthContext,
    delivery_id: &str,
) -> Result<Option<(DeliveryStatus, u32)>, ApiError> {
    let Some(row) = load_delivery(conn, delivery_id)? else {
        return Ok(None);
    };
    if !delivery_visible(auth, &row) {
        return Ok(None);
    }
    Ok(Some((row.status, row.item_count.max(0) as u32)))
}

pub(crate) fn delivery_item_identity(
    conn: &Connection,
    delivery_id: &str,
    item_index: u32,
) -> Result<Option<(String, String)>, ApiError> {
    crate::storage::db::map_db(
        "delivery item identity",
        conn.query_row(
            "SELECT asset_id, version_id FROM export_delivery_items
             WHERE delivery_id = ?1 AND item_index = ?2",
            params![delivery_id, item_index as i64],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional(),
    )
}

fn visible_delivery_summary(
    conn: &Connection,
    _auth: &AuthContext,
    scope: &crate::access::AccessScope,
    row: &DeliveryRow,
) -> Result<Option<DeliverySummary>, ApiError> {
    if scope.is_unrestricted() {
        return delivery_summary(row).map(Some);
    }
    let items = load_delivery_items(conn, &row.delivery_id)?;
    let mut visible_count = 0u64;
    let mut output_count = 0u64;
    let mut total_bytes = 0u64;
    let mut filtered = false;
    for item in &items {
        if scope.can_read_asset_by_id(conn, &item.asset_id)? {
            visible_count += 1;
            output_count = output_count.saturating_add(item.output_count.max(0) as u64);
            total_bytes = total_bytes.saturating_add(item.output_bytes.max(0) as u64);
        } else {
            filtered = true;
        }
    }
    if visible_count == 0 {
        return Ok(None);
    }
    if !filtered {
        return delivery_summary(row).map(Some);
    }
    let mut summary = delivery_summary(row)?;
    summary.item_count = visible_count as u32;
    summary.output_count = output_count;
    summary.total_bytes = total_bytes;
    summary.manifest_sha256 = None;
    summary.manifest_size_bytes = None;
    Ok(Some(summary))
}

fn filtered_manifest_json(
    conn: &Connection,
    scope: &crate::access::AccessScope,
    raw: &str,
) -> Result<(String, bool), ApiError> {
    if scope.is_unrestricted() {
        return Ok((raw.to_string(), false));
    }
    let mut value: Value = serde_json::from_str(raw)
        .map_err(|error| crate::storage::db::internal_error("manifest decode", error))?;
    let mut filtered = false;
    if let Some(items) = value.get_mut("items").and_then(Value::as_array_mut) {
        let before = items.len();
        let mut kept = Vec::with_capacity(before);
        for item in items.drain(..) {
            let asset_id = item
                .get("source")
                .and_then(|source| source.get("asset_id"))
                .and_then(Value::as_str);
            match asset_id {
                Some(asset_id) if scope.can_read_asset_by_id(conn, asset_id)? => {
                    kept.push(item);
                }
                Some(_) => {
                    filtered = true;
                }
                None => kept.push(item),
            }
        }
        *items = kept;
    }
    let text = serde_json::to_string(&value)
        .map_err(|error| crate::storage::db::internal_error("manifest encode", error))?;
    Ok((text, filtered))
}

pub(crate) fn deliveries_list(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    match deliveries_list_inner(state, auth, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn deliveries_invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn encode_deliveries_cursor(library_id: &str, payload: &Value) -> String {
    let envelope = json!({
        "d": payload,
        "c": sha256_hex(format!(
            "shiori-deliveries-cursor-v1\n{library_id}\n{}",
            crate::storage::store::canonical_json(payload)
        )),
    });
    let bytes = serde_json::to_vec(&envelope).unwrap_or_default();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn decode_deliveries_cursor(
    library_id: &str,
    cursor: &str,
    status: Option<DeliveryStatus>,
    limit: u32,
) -> Result<u64, ApiError> {
    let invalid_cursor = || deliveries_invalid("invalid cursor", "cursor", "invalid_cursor");
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cursor.as_bytes())
        .map_err(|_| invalid_cursor())?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid_cursor())?;
    let payload = value.get("d").ok_or_else(invalid_cursor)?;
    let expected = sha256_hex(format!(
        "shiori-deliveries-cursor-v1\n{library_id}\n{}",
        crate::storage::store::canonical_json(payload)
    ));
    if value.get("c").and_then(Value::as_str) != Some(expected.as_str()) {
        return Err(invalid_cursor());
    }
    if payload.get("v").and_then(Value::as_u64) != Some(1) {
        return Err(invalid_cursor());
    }
    if payload.get("l").and_then(Value::as_u64) != Some(limit as u64) {
        return Err(invalid_cursor());
    }
    if payload.get("s").and_then(Value::as_str) != status.map(DeliveryStatus::as_str) {
        return Err(invalid_cursor());
    }
    payload
        .get("o")
        .and_then(Value::as_u64)
        .ok_or_else(invalid_cursor)
}

fn deliveries_list_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["status", "limit", "cursor"],
        "deliveries.list params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    if let Some(value) = object.get("status") {
        let Some(text) = value.as_str() else {
            return Err(deliveries_invalid(
                "status must be a string",
                "status",
                "invalid_type",
            ));
        };
        if parse_delivery_status(text).is_none() {
            return Err(deliveries_invalid(
                "unsupported delivery status",
                "status",
                "invalid_value",
            ));
        }
    }
    if let Some(value) = object.get("cursor")
        && value.as_str().is_none()
    {
        return Err(deliveries_invalid(
            "cursor must be a string",
            "cursor",
            "invalid_type",
        ));
    }
    let parsed: DeliveriesListParams = crate::process::params::deserialize(values)?;
    let limit = match parsed.limit {
        None => DEFAULT_DELIVERIES_LIST_LIMIT,
        Some(raw) if !(1..=MAX_DELIVERIES_LIST_LIMIT).contains(&raw) => {
            return Err(deliveries_invalid(
                format!("limit must be between 1 and {MAX_DELIVERIES_LIST_LIMIT}"),
                "limit",
                "out_of_range",
            ));
        }
        Some(raw) => raw,
    };
    let offset = match parsed.cursor.as_deref() {
        Some(cursor) => decode_deliveries_cursor(state.library_id(), cursor, parsed.status, limit)?,
        None => 0,
    };
    let mut sql = format!("SELECT {DELIVERY_COLUMNS} FROM export_deliveries WHERE 1 = 1");
    let mut binds: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(status) = parsed.status {
        sql.push_str(" AND status = ?");
        binds.push(rusqlite::types::Value::Text(status.as_str().to_string()));
    }
    if !auth.is_admin() {
        match auth.session() {
            Some(session) => {
                sql.push_str(
                    " AND ((owner_kind = 'session' AND owner_session_id = ?) OR library_visible = 1)",
                );
                binds.push(rusqlite::types::Value::Text(session.session_id.clone()));
            }
            None => sql.push_str(" AND 0"),
        }
    }
    let conn = state.db.lock();
    let scope = crate::access::AccessScope::load(&conn, auth)?;
    let restricted = scope.is_restricted();
    if restricted {
        sql.push_str(" ORDER BY created_at DESC, delivery_id ASC");
    } else {
        sql.push_str(" ORDER BY created_at DESC, delivery_id ASC LIMIT ? OFFSET ?");
        binds.push(rusqlite::types::Value::Integer(limit as i64 + 1));
        binds.push(rusqlite::types::Value::Integer(offset as i64));
    }
    let rows = {
        let mut statement =
            crate::storage::db::map_db("deliveries list prepare", conn.prepare(&sql))?;
        let mapped = statement
            .query_map(rusqlite::params_from_iter(binds), delivery_row_from_row)
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("deliveries list query", mapped)?
    };
    let (deliveries, has_more) = if restricted {
        let mut visible = Vec::new();
        for row in &rows {
            if let Some(summary) = visible_delivery_summary(&conn, auth, &scope, row)? {
                visible.push(summary);
            }
        }
        let start = (offset as usize).min(visible.len());
        let end = (start + limit as usize).min(visible.len());
        let has_more = end < visible.len();
        (visible[start..end].to_vec(), has_more)
    } else {
        let has_more = rows.len() > limit as usize;
        let deliveries = rows
            .iter()
            .take(limit as usize)
            .map(delivery_summary)
            .collect::<Result<Vec<_>, ApiError>>()?;
        (deliveries, has_more)
    };
    let next_cursor = if has_more {
        Some(encode_deliveries_cursor(
            state.library_id(),
            &json!({
                "v": 1,
                "o": offset + deliveries.len() as u64,
                "s": parsed.status.map(DeliveryStatus::as_str),
                "l": limit,
            }),
        ))
    } else {
        None
    };
    let result = DeliveriesListResult {
        deliveries,
        next_cursor,
        has_more,
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

pub(crate) fn deliveries_get(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    match deliveries_get_inner(state, auth, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn deliveries_get_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["delivery_id", "include_manifest"],
        "deliveries.get params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let delivery_id_value = object.get("delivery_id").ok_or_else(|| {
        crate::process::params::invalid_params("missing field `delivery_id`")
            .with_detail("field", "delivery_id")
            .with_detail("reason", "missing_field")
    })?;
    let delivery_id =
        crate::process::params::require_string(delivery_id_value, "delivery_id", false)?;
    if let Some(value) = object.get("include_manifest")
        && !value.is_boolean()
    {
        return Err(deliveries_invalid(
            "include_manifest must be a boolean",
            "include_manifest",
            "invalid_type",
        ));
    }
    let parsed: DeliveriesGetParams = crate::process::params::deserialize(values)?;
    let conn = state.db.lock();
    let Some(row) = load_delivery(&conn, delivery_id)? else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    if !delivery_visible(auth, &row) {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    let scope = crate::access::AccessScope::load(&conn, auth)?;
    let Some(mut summary) = visible_delivery_summary(&conn, auth, &scope, &row)? else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    let manifest_json =
        if parsed.include_manifest.unwrap_or(false) && row.status == DeliveryStatus::Delivered {
            match &row.manifest_json {
                Some(raw) => {
                    let (filtered, changed) = filtered_manifest_json(&conn, &scope, raw)?;
                    if changed {
                        summary.manifest_sha256 = None;
                        summary.manifest_size_bytes = None;
                    }
                    Some(filtered)
                }
                None => None,
            }
        } else {
            None
        };
    let view = DeliveryView {
        delivery: summary,
        manifest_json,
    };
    serde_json::to_value(&view)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}
