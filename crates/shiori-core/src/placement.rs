//! Placement path validation, namespace containment and active-holder
//! uniqueness checks (contract §7.1, §8.8, §8.34).

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use shiori_api::{ApiError, ErrorCode, Placement};

use crate::db;

pub const ROOT_PLACEMENT: &str = "/";
pub const MAX_PLACEMENT_CHARS: usize = 1024;
pub const MAX_PLACEMENT_SEGMENTS: usize = 64;

pub fn invalid_placement_path_error(field: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, "placement path is invalid")
        .with_detail("field", field)
        .with_detail("reason", "invalid_placement_path")
}

/// Validates a canonical absolute library placement path per contract §7.1.
pub fn validate_placement_path(path: &str, field: &str) -> Result<(), ApiError> {
    let invalid = || invalid_placement_path_error(field);
    if path.is_empty() || path.chars().count() > MAX_PLACEMENT_CHARS {
        return Err(invalid());
    }
    if !path.starts_with('/') {
        return Err(invalid());
    }
    if path
        .chars()
        .any(|ch| ch == '\\' || ch == '\0' || ch.is_control())
    {
        return Err(invalid());
    }
    if path == ROOT_PLACEMENT {
        return Ok(());
    }
    if path.ends_with('/') {
        return Err(invalid());
    }
    let mut segments = 0usize;
    for segment in path[1..].split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(invalid());
        }
        segments += 1;
        if segments > MAX_PLACEMENT_SEGMENTS {
            return Err(invalid());
        }
    }
    Ok(())
}

pub fn validate_placement(placement: &Placement, field: &str) -> Result<(), ApiError> {
    validate_placement_path(&placement.path, field)
}

/// Parses and validates a `{"path": "..."}` request value.
pub fn parse_placement_value(value: &Value) -> Result<Placement, ApiError> {
    let Some(object) = value.as_object() else {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "placement must be an object")
                .with_detail("field", "placement")
                .with_detail("reason", "invalid_type"),
        );
    };
    for key in object.keys() {
        if key != "path" {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                format!("unknown field `{key}` in placement"),
            )
            .with_detail("field", key.as_str())
            .with_detail("reason", "unknown_field"));
        }
    }
    let Some(path_value) = object.get("path") else {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "missing field `path` in placement",
        )
        .with_detail("field", "placement.path")
        .with_detail("reason", "missing_field"));
    };
    let Some(path) = path_value.as_str() else {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "placement.path must be a string")
                .with_detail("field", "placement.path")
                .with_detail("reason", "invalid_type"),
        );
    };
    validate_placement_path(path, "placement.path")?;
    Ok(Placement {
        path: path.to_string(),
    })
}

pub fn is_root(path: &str) -> bool {
    path == ROOT_PLACEMENT
}

/// True when `path` is the upload target itself or lives beneath its
/// namespace. Root allows everything.
pub fn placement_within_target(path: &str, target: &str) -> bool {
    if target == ROOT_PLACEMENT {
        return true;
    }
    if path == target {
        return true;
    }
    path.len() > target.len()
        && path.starts_with(target)
        && path.as_bytes().get(target.len()) == Some(&b'/')
}

/// Returns the active asset currently holding a non-root placement path.
pub fn find_active_placement_owner(
    conn: &Connection,
    path: &str,
    exclude_asset_id: Option<&str>,
) -> Result<Option<String>, ApiError> {
    if is_root(path) {
        return Ok(None);
    }
    db::map_db(
        "placement owner lookup",
        conn.query_row(
            "SELECT asset_id FROM assets
             WHERE lifecycle = 'active' AND placement_path = ?1
               AND (?2 IS NULL OR asset_id != ?2)
             ORDER BY asset_id ASC LIMIT 1",
            params![path, exclude_asset_id],
            |row| row.get::<_, String>(0),
        )
        .optional(),
    )
}

pub fn placement_conflict_error(current_asset_id: &str, path: &str) -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "placement is already occupied by an active asset",
    )
    .with_detail("reason", "placement_conflict")
    .with_detail("current_asset_id", current_asset_id)
    .with_detail("placement", json!({ "path": path }))
}
