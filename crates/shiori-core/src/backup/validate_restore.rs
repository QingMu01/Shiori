//! Authoritative consistency checks over a restored catalog.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self};
use std::path::Path;

use rusqlite::{Connection, params};
use serde_json::Value;

use super::inspect_catalog::{
    SCHEMA_V17_COLUMNS, SCHEMA_V17_TABLES, SCHEMA_V18_ASSET_CLASSES, SCHEMA_V18_COLUMNS,
    SCHEMA_V18_TABLES, SCHEMA_V19_COLUMNS, SCHEMA_V19_TABLES, SCHEMA_V20_COLUMNS,
    SCHEMA_V20_TABLES, SCHEMA_V22_COLUMNS, SCHEMA_V22_TABLES, SCHEMA_V23_COLUMNS,
    SCHEMA_V23_TABLES,
};
use super::validate_rows::{
    FileRefValidation, VersionValidation, parse_file_role, validate_approvals, validate_deliveries,
    validate_tag_promotions, validate_version_structure,
};
use crate::storage::db::CURRENT_SCHEMA_VERSION;

// ---------------------------------------------------------------------------
// Restored catalog validation
// ---------------------------------------------------------------------------
pub(super) struct ValidationFailure {
    pub(super) code: &'static str,
    pub(super) detail: String,
}

pub(super) fn reference_failure(detail: impl Into<String>) -> ValidationFailure {
    ValidationFailure {
        code: "reference_integrity_failed",
        detail: detail.into(),
    }
}

/// Validates transfer receipt rows independently of SQLite CHECK constraints
/// so restored/backup catalogs cannot carry forged state or malformed JSON.
pub(super) fn validate_transfer_receipt_rows(conn: &Connection) -> Result<(), Vec<String>> {
    let mut statement = conn
        .prepare(
            "SELECT transfer_id, direction, peer_library_id, asset_id, source_version_id,
                    metadata_revision, package_digest, state, detail_json, created_at, updated_at
             FROM transfer_receipts ORDER BY transfer_id, direction",
        )
        .map_err(|error| vec![format!("query failed: {error}")])?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|error| vec![format!("query failed: {error}")])?;
    let mut problems = Vec::new();
    for (
        transfer_id,
        direction,
        peer_library_id,
        asset_id,
        source_version_id,
        metadata_revision,
        package_digest,
        state,
        detail_json,
        created_at,
        updated_at,
    ) in rows
    {
        let label = format!("{transfer_id}/{direction}");
        if transfer_id.is_empty()
            || transfer_id.len() > 128
            || transfer_id.chars().any(|ch| ch.is_control())
        {
            problems.push(format!("{label}: invalid transfer_id"));
        }
        if peer_library_id.is_empty() || asset_id.is_empty() {
            problems.push(format!("{label}: empty peer_library_id or asset_id"));
        }
        if source_version_id.as_deref().is_some_and(str::is_empty) {
            problems.push(format!("{label}: empty source_version_id"));
        }
        if metadata_revision.is_some_and(|value| value < 1) {
            problems.push(format!("{label}: invalid metadata_revision"));
        }
        match package_digest.as_deref() {
            Some(digest)
                if digest.len() == 64
                    && digest
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) => {}
            _ => problems.push(format!("{label}: invalid package_digest")),
        }
        let pairing = matches!(
            (direction.as_str(), state.as_str()),
            ("export", "exported") | ("export", "finalized") | ("import", "imported")
        );
        if !pairing {
            problems.push(format!("{label}: invalid direction/state pair"));
        }
        match serde_json::from_str::<Value>(&detail_json) {
            Ok(Value::Object(_)) => {}
            _ => problems.push(format!("{label}: invalid detail_json")),
        }
        if created_at.is_empty() || updated_at.is_empty() {
            problems.push(format!("{label}: empty timestamps"));
        } else if chrono::DateTime::parse_from_rfc3339(&created_at).is_err()
            || chrono::DateTime::parse_from_rfc3339(&updated_at).is_err()
        {
            problems.push(format!("{label}: invalid RFC3339 timestamps"));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// Validates conflict decision rows independently of SQLite CHECK constraints
/// so backup verification and restore cannot accept forged or malformed state.
pub(super) fn validate_conflict_decision_rows(conn: &Connection) -> Result<(), Vec<String>> {
    let mut statement = conn
        .prepare(
            "SELECT decision_id, asset_id, kind, base_ref, expected_ref, result_ref,
                    choices_json, actor_json, created_at, detail_json
             FROM conflict_decisions ORDER BY decision_id",
        )
        .map_err(|error| vec![format!("query failed: {error}")])?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|error| vec![format!("query failed: {error}")])?;
    let mut problems = Vec::new();
    for (
        decision_id,
        asset_id,
        kind,
        base_ref,
        expected_ref,
        result_ref,
        choices_json,
        actor_json,
        created_at,
        detail_json,
    ) in rows
    {
        let label = if decision_id.is_empty() {
            "conflict_decision".to_string()
        } else {
            decision_id.clone()
        };
        if decision_id.is_empty()
            || decision_id.len() > 128
            || decision_id.chars().any(char::is_control)
        {
            problems.push(format!("{label}: invalid decision_id"));
        }
        if asset_id.is_empty() || base_ref.is_empty() || expected_ref.is_empty() {
            problems.push(format!("{label}: empty asset_id, base_ref or expected_ref"));
        }
        if !matches!(kind.as_str(), "metadata" | "frame_structure") {
            problems.push(format!("{label}: invalid kind"));
        }
        if result_ref.as_deref().is_some_and(str::is_empty) {
            problems.push(format!("{label}: empty result_ref"));
        }
        let choices_valid = match serde_json::from_str::<Value>(&choices_json) {
            Ok(Value::Array(items)) => items.iter().all(Value::is_object),
            Ok(Value::Object(object)) => object
                .get("choices")
                .and_then(Value::as_array)
                .is_some_and(|items| items.iter().all(Value::is_object)),
            _ => false,
        };
        if !choices_valid {
            problems.push(format!("{label}: invalid choices_json"));
        }
        match serde_json::from_str::<Value>(&actor_json) {
            Ok(Value::Object(_)) => {}
            _ => problems.push(format!("{label}: invalid actor_json")),
        }
        match serde_json::from_str::<Value>(&detail_json) {
            Ok(Value::Object(_)) => {}
            _ => problems.push(format!("{label}: invalid detail_json")),
        }
        if created_at.is_empty() {
            problems.push(format!("{label}: empty created_at"));
        } else if chrono::DateTime::parse_from_rfc3339(&created_at).is_err() {
            problems.push(format!("{label}: invalid RFC3339 created_at"));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

pub(super) fn validate_restored_catalog(
    conn: &Connection,
    manifest_blobs: &BTreeMap<String, u64>,
    staging_root: &Path,
) -> Result<(), ValidationFailure> {
    let integrity: rusqlite::Result<Vec<String>> =
        conn.prepare("PRAGMA integrity_check")
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| row.get::<_, String>(0))
                    .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            });
    match integrity {
        Ok(rows) if rows.len() == 1 && rows[0] == "ok" => {}
        Ok(rows) => {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: rows.join("; "),
            });
        }
        Err(error) => {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!("integrity_check failed: {error}"),
            });
        }
    }
    let _ = conn.execute_batch("PRAGMA foreign_keys = ON;");
    let fk_rows = conn
        .prepare("PRAGMA foreign_key_check")
        .and_then(|mut statement| {
            statement
                .query_map([], |_row| Ok(()))
                .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        })
        .map_err(|error| ValidationFailure {
            code: "catalog_integrity_failed",
            detail: format!("foreign_key_check failed: {error}"),
        })?;
    if !fk_rows.is_empty() {
        return Err(ValidationFailure {
            code: "foreign_key_violation",
            detail: format!("{} foreign key violations", fk_rows.len()),
        });
    }

    let schema =
        crate::storage::db::applied_schema_version(conn).map_err(|error| ValidationFailure {
            code: "catalog_integrity_failed",
            detail: error.to_string(),
        })?;
    if schema != CURRENT_SCHEMA_VERSION {
        return Err(reference_failure(format!(
            "staged catalog schema {schema} is not current schema {CURRENT_SCHEMA_VERSION}"
        )));
    }
    let table_exists = |name: &str| -> bool {
        conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![name],
            |row| row.get::<_, i64>(0),
        )
        .map(|count| count > 0)
        .unwrap_or(false)
    };
    if schema >= 15 {
        let missing_v15: Vec<&'static str> = ["candidate_sets", "candidate_items", "job_history"]
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        if !missing_v15.is_empty() {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog is missing required schema v15 tables: {}",
                    missing_v15.join(", ")
                ),
            });
        }
    }
    if schema >= 16 {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_table = !table_exists("analysis_index_heads");
        let missing_columns = [
            ("analysis_providers", "deployment"),
            ("analysis_providers", "local_capabilities_json"),
            ("analysis_providers", "shared_image_text_space"),
            ("analysis_units", "provider_pinned"),
            ("analysis_outbound_log", "external"),
            ("analysis_usage", "external"),
        ]
        .into_iter()
        .any(|(table, column)| !column_exists(table, column));
        if missing_table || missing_columns {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: "staged catalog is missing required schema v16 tables/columns".to_string(),
            });
        }
    }
    if schema >= 17 {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_tables: Vec<&'static str> = SCHEMA_V17_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V17_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_tables.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_tables.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog is missing required schema v17 tables/columns: {}",
                    missing_parts.join(", ")
                ),
            });
        }
    }
    if schema >= 18 {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_tables: Vec<&'static str> = SCHEMA_V18_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V18_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_tables.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_tables.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog is missing required schema v18 tables/columns: {}",
                    missing_parts.join(", ")
                ),
            });
        }
        for class_id in SCHEMA_V18_ASSET_CLASSES {
            let exists: bool = conn
                .query_row(
                    "SELECT COUNT(*) > 0 FROM asset_classes WHERE class_id = ?1",
                    params![class_id],
                    |row| row.get::<_, i64>(0).map(|value| value > 0),
                )
                .unwrap_or(false);
            if !exists {
                return Err(ValidationFailure {
                    code: "catalog_integrity_failed",
                    detail: format!("staged catalog is missing required asset class `{class_id}`"),
                });
            }
        }
    }

    if schema >= 19 {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_tables: Vec<&'static str> = SCHEMA_V19_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V19_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_tables.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_tables.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog is missing required schema v19 tables/columns: {}",
                    missing_parts.join(", ")
                ),
            });
        }
    }

    if schema >= 20 {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_tables: Vec<&'static str> = SCHEMA_V20_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V20_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        let transcription_policy: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM analysis_policies WHERE task_kind = 'transcription'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        let mut missing_parts: Vec<String> = Vec::new();
        missing_parts.extend(missing_tables.iter().map(|name| (*name).to_string()));
        missing_parts.extend(missing_columns);
        if transcription_policy == 0 {
            missing_parts.push("analysis_policies.transcription".to_string());
        }
        if !missing_parts.is_empty() {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog is missing required schema v20 tables/columns: {}",
                    missing_parts.join(", ")
                ),
            });
        }
    }

    if schema >= 21 {
        let supported: bool = conn
            .query_row(
                "SELECT COUNT(*) > 0 FROM asset_classes
                 WHERE class_id = 'model' AND support_status = 'supported'",
                [],
                |row| row.get::<_, i64>(0).map(|value| value > 0),
            )
            .unwrap_or(false);
        if !supported {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: "staged catalog is missing required schema v21 model asset class support"
                    .to_string(),
            });
        }
    }

    if schema >= 22 {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_tables: Vec<&'static str> = SCHEMA_V22_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V22_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_tables.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_tables.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog is missing required schema v22 tables/columns: {}",
                    missing_parts.join(", ")
                ),
            });
        }
        if let Err(problems) = validate_transfer_receipt_rows(conn) {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog has invalid transfer_receipts rows: {}",
                    problems.join("; ")
                ),
            });
        }
    }

    if schema >= 23 {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_tables: Vec<&'static str> = SCHEMA_V23_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V23_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_tables.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_tables.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog is missing required schema v23 tables/columns: {}",
                    missing_parts.join(", ")
                ),
            });
        }
        if let Err(problems) = validate_conflict_decision_rows(conn) {
            return Err(ValidationFailure {
                code: "catalog_integrity_failed",
                detail: format!(
                    "staged catalog has invalid conflict_decisions rows: {}",
                    problems.join("; ")
                ),
            });
        }
    }

    let mut asset_ids: BTreeSet<String> = BTreeSet::new();
    let mut assets: Vec<(String, String, Option<String>, u64)> = Vec::new();
    {
        let mut statement = conn
            .prepare(
                "SELECT asset_id, lifecycle, current_version_id, metadata_revision,
                        tags_json, applicable_scenes_json, avoid_scenes_json, created_by_json
                 FROM assets ORDER BY asset_id",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (
            asset_id,
            lifecycle,
            current_version_id,
            metadata_revision,
            tags,
            scenes,
            avoid,
            created_by,
        ) in rows
        {
            for (label, raw) in [
                ("tags_json", &tags),
                ("applicable_scenes_json", &scenes),
                ("avoid_scenes_json", &avoid),
                ("created_by_json", &created_by),
            ] {
                serde_json::from_str::<Value>(raw).map_err(|error| {
                    reference_failure(format!("asset {asset_id} has invalid {label}: {error}"))
                })?;
            }
            if lifecycle != "active" && lifecycle != "trashed" && lifecycle != "purged" {
                return Err(reference_failure(format!(
                    "asset {asset_id} has invalid lifecycle {lifecycle}"
                )));
            }
            if metadata_revision < 1 {
                return Err(reference_failure(format!(
                    "asset {asset_id} has invalid metadata_revision"
                )));
            }
            asset_ids.insert(asset_id.clone());
            assets.push((
                asset_id,
                lifecycle,
                current_version_id,
                metadata_revision.max(0) as u64,
            ));
        }
    }

    let mut versions_by_asset: BTreeMap<String, Vec<VersionValidation>> = BTreeMap::new();
    let mut versions_by_id: BTreeMap<String, String> = BTreeMap::new();
    {
        let mut statement = conn
            .prepare(
                "SELECT version_id, asset_id, version_number, created_by_json,
                        technical_facts_json, frame_map_json, sequences_json,
                        default_sequence, frame_structure_summary_json
                 FROM asset_versions ORDER BY asset_id, version_number",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, String>(8)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (
            version_id,
            asset_id,
            version_number,
            created_by_json,
            technical_facts_json,
            frame_map_json,
            sequences_json,
            default_sequence,
            summary_json,
        ) in rows
        {
            if !asset_ids.contains(&asset_id) {
                return Err(reference_failure(format!(
                    "version {version_id} references missing asset {asset_id}"
                )));
            }
            for (label, raw) in [
                ("created_by_json", &created_by_json),
                ("technical_facts_json", &technical_facts_json),
                ("summary_json", &summary_json),
            ] {
                serde_json::from_str::<Value>(raw).map_err(|error| {
                    reference_failure(format!("version {version_id} invalid {label}: {error}"))
                })?;
            }
            let frame_map: shiori_api::FrameMapView = serde_json::from_str(&frame_map_json)
                .map_err(|error| {
                    reference_failure(format!(
                        "version {version_id} has invalid frame_map_json: {error}"
                    ))
                })?;
            let sequences: Vec<shiori_api::SequenceView> = serde_json::from_str(&sequences_json)
                .map_err(|error| {
                    reference_failure(format!(
                        "version {version_id} has invalid sequences_json: {error}"
                    ))
                })?;
            let facts_value: Value = serde_json::from_str(&technical_facts_json)
                .map_err(|error| reference_failure(error.to_string()))?;
            let version_width = facts_value
                .get("source_width")
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            let version_height = facts_value
                .get("source_height")
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            let validation = VersionValidation {
                version_id: version_id.clone(),
                version_number: version_number.max(0) as u32,
                frame_map,
                sequences,
                default_sequence,
                version_width,
                version_height,
                file_refs: Vec::new(),
            };
            versions_by_id.insert(version_id.clone(), asset_id.clone());
            versions_by_asset
                .entry(asset_id)
                .or_default()
                .push(validation);
        }
    }
    for (asset_id, versions) in &mut versions_by_asset {
        for (index, version) in versions.iter().enumerate() {
            let expected = (index + 1) as u32;
            if version.version_number != expected {
                return Err(reference_failure(format!(
                    "asset {asset_id} version numbers are not contiguous at {expected}"
                )));
            }
        }
    }
    for (asset_id, lifecycle, current_version_id, _) in &assets {
        let has_versions = versions_by_asset
            .get(asset_id)
            .is_some_and(|versions| !versions.is_empty());
        if lifecycle == "active" || lifecycle == "trashed" {
            let Some(current) = current_version_id.as_deref() else {
                return Err(reference_failure(format!(
                    "asset {asset_id} has no current_version_id"
                )));
            };
            match versions_by_id.get(current) {
                Some(owner) if owner == asset_id => {}
                _ => {
                    return Err(reference_failure(format!(
                        "asset {asset_id} current_version_id {current} is missing or belongs to another asset"
                    )));
                }
            }
            if !has_versions {
                return Err(reference_failure(format!(
                    "asset {asset_id} has no versions"
                )));
            }
        } else if has_versions && current_version_id.is_some() {
            let current = current_version_id.as_deref().unwrap_or_default();
            if let Some(owner) = versions_by_id.get(current)
                && owner != asset_id
            {
                return Err(reference_failure(format!(
                    "asset {asset_id} current_version_id belongs to another asset"
                )));
            }
        }
    }

    {
        let mut statement = conn
            .prepare(
                "SELECT version_id, role, ordinal, blob_sha256, size_bytes, technical_facts_json
                 FROM version_file_refs ORDER BY version_id, position",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (version_id, role, ordinal, blob_sha256, size_bytes, facts_json) in rows {
            let Some(asset_id) = versions_by_id.get(&version_id) else {
                return Err(reference_failure(format!(
                    "file reference {version_id} references missing version"
                )));
            };
            let role = parse_file_role(&role).ok_or_else(|| {
                reference_failure(format!("version {version_id} has invalid file role {role}"))
            })?;
            let facts = match facts_json {
                Some(raw) => {
                    let value: Value = serde_json::from_str(&raw).map_err(|error| {
                        reference_failure(format!(
                            "version {version_id} file facts are invalid JSON: {error}"
                        ))
                    })?;
                    Some(value)
                }
                None => None,
            };
            let width = facts
                .as_ref()
                .and_then(|value| value.get("source_width"))
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            let height = facts
                .as_ref()
                .and_then(|value| value.get("source_height"))
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            let ref_info = FileRefValidation {
                role,
                ordinal: ordinal.max(0) as u32,
                blob_sha256,
                size_bytes: size_bytes.max(0) as u64,
                width,
                height,
            };
            versions_by_asset
                .get_mut(asset_id)
                .and_then(|versions| {
                    versions
                        .iter_mut()
                        .find(|version| version.version_id == version_id)
                })
                .ok_or_else(|| reference_failure(format!("missing version {version_id}")))?
                .file_refs
                .push(ref_info);
        }
    }

    let asset_lifecycles: BTreeMap<&str, &str> = assets
        .iter()
        .map(|(id, lifecycle, _, _)| (id.as_str(), lifecycle.as_str()))
        .collect();
    for (asset_id, versions) in &versions_by_asset {
        let lifecycle = asset_lifecycles
            .get(asset_id.as_str())
            .copied()
            .unwrap_or("purged");
        for version in versions {
            if version.file_refs.is_empty() {
                return Err(reference_failure(format!(
                    "version {} has no file references",
                    version.version_id
                )));
            }
            if !version
                .file_refs
                .iter()
                .any(|file_ref| file_ref.role == "primary" && file_ref.ordinal == 0)
            {
                return Err(reference_failure(format!(
                    "version {} is missing a primary file reference",
                    version.version_id
                )));
            }
            validate_version_structure(version)?;
            if lifecycle != "purged" {
                for file_ref in &version.file_refs {
                    let Some(expected_size) = manifest_blobs.get(&file_ref.blob_sha256) else {
                        return Err(reference_failure(format!(
                            "version {} references blob {} that is not in the backup manifest",
                            version.version_id, file_ref.blob_sha256
                        )));
                    };
                    if *expected_size != file_ref.size_bytes {
                        return Err(reference_failure(format!(
                            "version {} file reference blob {} size {} does not match manifest size {}",
                            version.version_id,
                            file_ref.blob_sha256,
                            file_ref.size_bytes,
                            expected_size
                        )));
                    }
                    let staged_blob =
                        crate::storage::blob::blob_path(staging_root, &file_ref.blob_sha256);
                    let meta = fs::symlink_metadata(&staged_blob).map_err(|_| {
                        reference_failure(format!(
                            "version {} references missing staged blob {}",
                            version.version_id, file_ref.blob_sha256
                        ))
                    })?;
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        return Err(reference_failure(format!(
                            "staged blob {} is not a regular file",
                            file_ref.blob_sha256
                        )));
                    }
                    if meta.len() != *expected_size {
                        return Err(reference_failure(format!(
                            "staged blob {} has wrong size",
                            file_ref.blob_sha256
                        )));
                    }
                }
            }
        }
    }

    // Metadata history continuity and JSON integrity.
    let mut metadata_history: BTreeMap<String, Vec<(u64, String, String)>> = BTreeMap::new();
    {
        let mut statement = conn
            .prepare(
                "SELECT asset_id, revision, source_json, changes_json
                 FROM metadata_history ORDER BY asset_id, revision",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (asset_id, revision, source_json, changes_json) in rows {
            serde_json::from_str::<Value>(&source_json).map_err(|error| {
                reference_failure(format!(
                    "metadata history {asset_id} has invalid source_json: {error}"
                ))
            })?;
            let changes: Value = serde_json::from_str(&changes_json).map_err(|error| {
                reference_failure(format!(
                    "metadata history {asset_id} has invalid changes_json: {error}"
                ))
            })?;
            if !changes.is_array() {
                return Err(reference_failure(format!(
                    "metadata history {asset_id} changes_json is not an array"
                )));
            }
            metadata_history.entry(asset_id).or_default().push((
                revision.max(0) as u64,
                source_json,
                changes_json,
            ));
        }
    }
    for (asset_id, _, _, metadata_revision) in &assets {
        let revisions = metadata_history
            .get(asset_id)
            .map(|rows| {
                rows.iter()
                    .map(|(revision, _, _)| *revision)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let expected: Vec<u64> = (1..=*metadata_revision).collect();
        if revisions != expected {
            return Err(reference_failure(format!(
                "asset {asset_id} metadata history revisions do not cover metadata_revision {metadata_revision}"
            )));
        }
    }
    {
        let mut statement = conn
            .prepare("SELECT asset_id, source_json FROM metadata_field_sources")
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (asset_id, source_json) in rows {
            serde_json::from_str::<Value>(&source_json).map_err(|error| {
                reference_failure(format!(
                    "asset {asset_id} field source is invalid JSON: {error}"
                ))
            })?;
        }
    }

    // Relations.
    {
        let mut statement = conn
            .prepare("SELECT asset_id, target_asset_id FROM asset_relations")
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (asset_id, target_asset_id) in rows {
            if !asset_ids.contains(&asset_id) {
                return Err(reference_failure(format!(
                    "relation source asset {asset_id} does not exist"
                )));
            }
            if !asset_ids.contains(&target_asset_id) {
                return Err(reference_failure(format!(
                    "relation target asset {target_asset_id} does not exist"
                )));
            }
        }
    }

    // Derivations.
    {
        let mut statement = conn
            .prepare(
                "SELECT child_asset_id, source_asset_id, source_version_id,
                        selection_json, params_json, source_delivery_id
                 FROM asset_derivations",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (child, source_asset, source_version, selection, params_json, source_delivery) in rows {
            if !asset_ids.contains(&child) {
                return Err(reference_failure(format!(
                    "derivation child asset {child} does not exist"
                )));
            }
            if !asset_ids.contains(&source_asset) {
                return Err(reference_failure(format!(
                    "derivation source asset {source_asset} does not exist"
                )));
            }
            match versions_by_id.get(&source_version) {
                Some(owner) if owner == &source_asset => {}
                _ => {
                    return Err(reference_failure(format!(
                        "derivation source version {source_version} does not exist"
                    )));
                }
            }
            serde_json::from_str::<Value>(&selection).map_err(|error| {
                reference_failure(format!(
                    "derivation {child} has invalid selection_json: {error}"
                ))
            })?;
            serde_json::from_str::<Value>(&params_json).map_err(|error| {
                reference_failure(format!(
                    "derivation {child} has invalid params_json: {error}"
                ))
            })?;
            let _ = source_delivery;
        }
    }

    validate_deliveries(conn)?;
    validate_approvals(conn)?;
    validate_tag_promotions(conn, &asset_ids, &versions_by_id)?;
    Ok(())
}
