//! `admin.audit.read` (contract §8.31): paginated, filtered access to the
//! append-only audit log. The read itself is audited by the dispatcher, which
//! records only the filters and the number of returned events.

use serde_json::Value;
use shiori_api::{
    ApiError, AuditEventView, AuditOutcome, AuditPrincipal, AuditReadParams, AuditReadResult,
    DEFAULT_AUDIT_READ_LIMIT, ErrorCode, MAX_AUDIT_READ_LIMIT,
};

use crate::process::state::CoreState;

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

/// Outcomes that count as successful when filtering by `result = "ok"`;
/// provider-call audits record `succeeded` instead of `ok`.
const SUCCESS_RESULTS: [&str; 2] = ["ok", "succeeded"];

fn parse(values: &Value) -> Result<AuditReadParams, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &[
            "after_seq",
            "limit",
            "asset_id",
            "session_id",
            "command",
            "result",
        ],
        "audit read params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    crate::process::params::optional_u64(object, "after_seq")?;
    let limit = match object.get("limit") {
        None => DEFAULT_AUDIT_READ_LIMIT,
        Some(value) => {
            let Some(raw) = value.as_u64() else {
                return Err(invalid("limit must be an integer", "limit", "invalid_type"));
            };
            if raw == 0 || raw > MAX_AUDIT_READ_LIMIT as u64 {
                return Err(invalid(
                    format!("limit must be between 1 and {MAX_AUDIT_READ_LIMIT}"),
                    "limit",
                    "out_of_range",
                ));
            }
            raw as u32
        }
    };
    let _ = limit;
    for field in ["asset_id", "session_id"] {
        if let Some(value) = object.get(field) {
            let Some(text) = value.as_str() else {
                return Err(invalid(
                    format!("{field} must be a string"),
                    field,
                    "invalid_type",
                ));
            };
            if uuid::Uuid::parse_str(text).is_err() {
                return Err(invalid(
                    format!("{field} must be a UUID"),
                    field,
                    "invalid_value",
                ));
            }
        }
    }
    if let Some(value) = object.get("command")
        && value.as_str().is_none_or(|text| text.is_empty())
    {
        return Err(invalid(
            "command must be a non-empty string",
            "command",
            "invalid_value",
        ));
    }
    if let Some(value) = object.get("result") {
        match value.as_str() {
            Some("ok" | "error") => {}
            Some(_) => {
                return Err(invalid(
                    "result must be ok or error",
                    "result",
                    "invalid_value",
                ));
            }
            None => return Err(invalid("result must be a string", "result", "invalid_type")),
        }
    }
    crate::process::params::deserialize(values)
}

fn parse_actor_kind(text: Option<&str>) -> Option<shiori_api::ActorKind> {
    match text {
        Some("ai") => Some(shiori_api::ActorKind::Ai),
        Some("human") => Some(shiori_api::ActorKind::Human),
        Some("admin") => Some(shiori_api::ActorKind::Admin),
        Some("system") => Some(shiori_api::ActorKind::System),
        _ => None,
    }
}

pub(crate) fn read(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        let parsed = parse(values)?;
        let limit = match values.get("limit").and_then(Value::as_u64) {
            Some(raw) => raw as usize,
            None => DEFAULT_AUDIT_READ_LIMIT as usize,
        };
        let resource = parsed
            .asset_id
            .as_deref()
            .map(|asset_id| format!("asset:{asset_id}"));
        // The provider-call audits spell success `succeeded`, so both spellings
        // answer to the `ok` filter and neither to `error`.
        let (success_filter, error_filter) = match resource {
            Some(_) => (" AND ?2 IS NOT NULL", " AND 0"),
            None => ("", ""),
        };
        let _ = (success_filter, error_filter);
        let result_sql = match parsed.result {
            None => String::new(),
            Some(AuditOutcome::Ok) => format!(
                " AND result IN ({})",
                SUCCESS_RESULTS
                    .iter()
                    .map(|_| "?")
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Some(_) => format!(
                " AND result NOT IN ({})",
                SUCCESS_RESULTS
                    .iter()
                    .map(|_| "?")
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        let mut sql = String::from(
            "SELECT seq, at, principal_kind, principal_id, session_id, adapter, request_id,
                    command, resource, result, error_code, detail_json
             FROM audit_events
             WHERE seq > ?1
               AND (?2 IS NULL OR resource = ?2)
               AND (?3 IS NULL OR session_id = ?3)
               AND (?4 IS NULL OR command = ?4)",
        );
        sql.push_str(&result_sql);
        sql.push_str(" ORDER BY seq ASC LIMIT ?");
        let mut binds: Vec<rusqlite::types::Value> = vec![
            rusqlite::types::Value::Integer(parsed.after_seq.unwrap_or(0) as i64),
            resource
                .map(rusqlite::types::Value::Text)
                .unwrap_or(rusqlite::types::Value::Null),
            parsed
                .session_id
                .clone()
                .map(rusqlite::types::Value::Text)
                .unwrap_or(rusqlite::types::Value::Null),
            parsed
                .command
                .clone()
                .map(rusqlite::types::Value::Text)
                .unwrap_or(rusqlite::types::Value::Null),
        ];
        if parsed.result.is_some() {
            for outcome in SUCCESS_RESULTS {
                binds.push(rusqlite::types::Value::Text(outcome.to_string()));
            }
        }
        binds.push(rusqlite::types::Value::Integer(limit as i64 + 1));

        let conn = state.db.lock();
        let mut statement = crate::storage::db::map_db("audit read prepare", conn.prepare(&sql))?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(binds), |row| {
                Ok(AuditRow {
                    seq: row.get::<_, i64>(0)?,
                    at: row.get(1)?,
                    principal_kind: row.get(2)?,
                    principal_id: row.get(3)?,
                    session_id: row.get(4)?,
                    adapter: row.get(5)?,
                    request_id: row.get(6)?,
                    command: row.get(7)?,
                    resource: row.get(8)?,
                    result: row.get(9)?,
                    error_code: row.get(10)?,
                    detail_json: row.get(11)?,
                })
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        let rows = crate::storage::db::map_db("audit read query", rows)?;
        drop(statement);
        drop(conn);

        let has_more = rows.len() > limit;
        let events: Vec<AuditEventView> = rows
            .into_iter()
            .take(limit)
            .map(|row| AuditEventView {
                seq: row.seq.max(0) as u64,
                at: row.at,
                principal: match (
                    parse_actor_kind(row.principal_kind.as_deref()),
                    row.principal_id,
                ) {
                    (Some(kind), Some(id)) => Some(AuditPrincipal { kind, id }),
                    _ => None,
                },
                session_id: row.session_id,
                adapter: row.adapter,
                request_id: row.request_id,
                command: row.command,
                resource: row.resource,
                result: if SUCCESS_RESULTS.contains(&row.result.as_str()) {
                    AuditOutcome::Ok
                } else {
                    AuditOutcome::Error
                },
                error_code: row
                    .error_code
                    .as_deref()
                    .and_then(|code| serde_json::from_str(&format!("\"{code}\"")).ok()),
                detail: row
                    .detail_json
                    .as_deref()
                    .and_then(|text| serde_json::from_str::<Value>(text).ok())
                    .unwrap_or_else(|| Value::Object(serde_json::Map::new())),
            })
            .collect();
        let next_seq = events
            .last()
            .map(|event| event.seq)
            .unwrap_or(parsed.after_seq.unwrap_or(0));
        let result = AuditReadResult {
            events,
            next_seq,
            has_more,
        };
        serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

struct AuditRow {
    seq: i64,
    at: String,
    principal_kind: Option<String>,
    principal_id: Option<String>,
    session_id: Option<String>,
    adapter: Option<String>,
    request_id: Option<String>,
    command: String,
    resource: Option<String>,
    result: String,
    error_code: Option<String>,
    detail_json: Option<String>,
}
