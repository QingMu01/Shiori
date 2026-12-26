//! Catalog checks against the schema tables / columns expected per library schema version.

use rusqlite::{Connection, params};
use shiori_api::BackupIssue;

use super::inspect::{inspect_catalog_references, push_issue};
use super::validate_restore::{validate_conflict_decision_rows, validate_transfer_receipt_rows};
use super::{BackupManifest, LibraryMeta};
use crate::storage::db::CURRENT_SCHEMA_VERSION;

pub(super) const SCHEMA_V17_TABLES: [&str; 3] =
    ["asset_rights", "asset_rights_history", "access_rules"];

pub(super) const SCHEMA_V18_TABLES: [&str; 3] =
    ["asset_classes", "content_profiles", "content_units"];

pub(super) const SCHEMA_V18_COLUMNS: &[(&str, &str)] = &[
    ("assets", "asset_class"),
    ("version_file_refs", "relative_path"),
    ("asset_classes", "class_id"),
    ("asset_classes", "label"),
    ("asset_classes", "support_status"),
    ("asset_classes", "frame_based"),
    ("asset_classes", "description"),
    ("asset_classes", "introduced_schema"),
    ("content_profiles", "version_id"),
    ("content_profiles", "asset_id"),
    ("content_profiles", "format_id"),
    ("content_profiles", "format_version"),
    ("content_profiles", "subtype"),
    ("content_profiles", "parser_id"),
    ("content_profiles", "parser_version"),
    ("content_profiles", "parse_state"),
    ("content_profiles", "preview_state"),
    ("content_profiles", "statistics_json"),
    ("content_profiles", "warnings_json"),
    ("content_profiles", "dependencies_json"),
    ("content_profiles", "tools_json"),
    ("content_profiles", "limitations_json"),
    ("content_profiles", "created_at"),
    ("content_profiles", "updated_at"),
    ("content_units", "unit_id"),
    ("content_units", "version_id"),
    ("content_units", "asset_id"),
    ("content_units", "file_role"),
    ("content_units", "ordinal"),
    ("content_units", "relative_path"),
    ("content_units", "unit_kind"),
    ("content_units", "locator_json"),
    ("content_units", "text"),
    ("content_units", "text_sha256"),
    ("content_units", "order_index"),
    ("content_units", "metadata_json"),
    ("content_units", "created_at"),
    ("search_documents", "content_json"),
];

pub(super) const SCHEMA_V19_TABLES: [&str; 3] =
    ["timed_tracks", "media_frames", "media_checkpoints"];

pub(super) const SCHEMA_V20_TABLES: [&str; 1] = ["media_index_state"];

pub(super) const SCHEMA_V22_TABLES: [&str; 1] = ["transfer_receipts"];

pub(super) const SCHEMA_V23_TABLES: [&str; 1] = ["conflict_decisions"];

pub(super) const SCHEMA_V23_COLUMNS: &[(&str, &str)] = &[
    ("conflict_decisions", "decision_id"),
    ("conflict_decisions", "asset_id"),
    ("conflict_decisions", "kind"),
    ("conflict_decisions", "base_ref"),
    ("conflict_decisions", "expected_ref"),
    ("conflict_decisions", "result_ref"),
    ("conflict_decisions", "choices_json"),
    ("conflict_decisions", "actor_json"),
    ("conflict_decisions", "created_at"),
    ("conflict_decisions", "detail_json"),
];

pub(super) const SCHEMA_V22_COLUMNS: &[(&str, &str)] = &[
    ("transfer_receipts", "transfer_id"),
    ("transfer_receipts", "direction"),
    ("transfer_receipts", "peer_library_id"),
    ("transfer_receipts", "asset_id"),
    ("transfer_receipts", "source_version_id"),
    ("transfer_receipts", "metadata_revision"),
    ("transfer_receipts", "package_digest"),
    ("transfer_receipts", "state"),
    ("transfer_receipts", "detail_json"),
    ("transfer_receipts", "created_at"),
    ("transfer_receipts", "updated_at"),
];

pub(super) const SCHEMA_V20_COLUMNS: &[(&str, &str)] = &[
    ("media_index_state", "version_id"),
    ("media_index_state", "asset_id"),
    ("media_index_state", "source_digest"),
    ("media_index_state", "status"),
    ("media_index_state", "statistics_json"),
    ("media_index_state", "warnings_json"),
    ("media_index_state", "tools_json"),
    ("media_index_state", "job_id"),
    ("media_index_state", "updated_at"),
];

pub(super) const SCHEMA_V19_COLUMNS: &[(&str, &str)] = &[
    ("timed_tracks", "version_id"),
    ("timed_tracks", "track_id"),
    ("timed_tracks", "stream_index"),
    ("timed_tracks", "kind"),
    ("timed_tracks", "codec"),
    ("timed_tracks", "codec_tag"),
    ("timed_tracks", "time_base_num"),
    ("timed_tracks", "time_base_den"),
    ("timed_tracks", "start_pts"),
    ("timed_tracks", "duration_pts"),
    ("timed_tracks", "duration_ms"),
    ("timed_tracks", "frame_rate_num"),
    ("timed_tracks", "frame_rate_den"),
    ("timed_tracks", "width"),
    ("timed_tracks", "height"),
    ("timed_tracks", "sar_num"),
    ("timed_tracks", "sar_den"),
    ("timed_tracks", "rotation"),
    ("timed_tracks", "display_width"),
    ("timed_tracks", "display_height"),
    ("timed_tracks", "language"),
    ("timed_tracks", "metadata_json"),
    ("timed_tracks", "created_at"),
    ("media_frames", "version_id"),
    ("media_frames", "track_id"),
    ("media_frames", "frame_key"),
    ("media_frames", "decode_index"),
    ("media_frames", "source_pts_ticks"),
    ("media_frames", "duration_ticks"),
    ("media_frames", "keyframe"),
    ("media_frames", "sample_roles_json"),
    ("media_frames", "width"),
    ("media_frames", "height"),
    ("media_frames", "display_width"),
    ("media_frames", "display_height"),
    ("media_frames", "rotation"),
    ("media_frames", "sar_num"),
    ("media_frames", "sar_den"),
    ("media_frames", "pixel_sha256"),
    ("media_frames", "png_cache_key"),
    ("media_frames", "created_at"),
    ("media_checkpoints", "checkpoint_key"),
    ("media_checkpoints", "version_id"),
    ("media_checkpoints", "track_id"),
    ("media_checkpoints", "stage"),
    ("media_checkpoints", "range_start_ms"),
    ("media_checkpoints", "range_end_ms"),
    ("media_checkpoints", "status"),
    ("media_checkpoints", "cursor_json"),
    ("media_checkpoints", "output_digest"),
    ("media_checkpoints", "updated_at"),
    ("content_units", "track_id"),
    ("content_units", "start_ms"),
    ("content_units", "end_ms"),
];

pub(super) const SCHEMA_V18_ASSET_CLASSES: [&str; 7] = [
    "static_image",
    "frame_sequence",
    "document",
    "timed_media",
    "model",
    "bundle",
    "opaque",
];

pub(super) const SCHEMA_V17_COLUMNS: &[(&str, &str)] = &[
    ("asset_rights", "source_credential_known"),
    ("asset_rights", "source_credential"),
    ("asset_rights", "license_scope_known"),
    ("asset_rights", "license_scope"),
    ("asset_rights", "valid_from_known"),
    ("asset_rights", "valid_from"),
    ("asset_rights", "valid_from_epoch"),
    ("asset_rights", "valid_until_known"),
    ("asset_rights", "valid_until"),
    ("asset_rights", "valid_until_epoch"),
    ("asset_rights", "responsible_party_known"),
    ("asset_rights", "responsible_party"),
    ("asset_rights", "review_status_known"),
    ("asset_rights", "review_status"),
    ("asset_rights", "note_known"),
    ("asset_rights", "note"),
    ("asset_rights", "revision"),
    ("asset_rights", "updated_at"),
    ("asset_rights", "updated_by_json"),
    ("asset_rights_history", "asset_id"),
    ("asset_rights_history", "revision"),
    ("asset_rights_history", "at"),
    ("asset_rights_history", "source_json"),
    ("asset_rights_history", "changes_json"),
    ("asset_rights_history", "batch_id"),
    ("access_rules", "rule_id"),
    ("access_rules", "principal_kind"),
    ("access_rules", "principal_id"),
    ("access_rules", "effect"),
    ("access_rules", "resource_scope"),
    ("access_rules", "resource_json"),
    ("access_rules", "field_scope"),
    ("access_rules", "fields_json"),
    ("access_rules", "collection_scope"),
    ("access_rules", "collection_ids_json"),
    ("access_rules", "revision"),
    ("access_rules", "created_at"),
    ("access_rules", "updated_at"),
    ("access_rules", "updated_by_json"),
];

pub(super) fn inspect_catalog(
    conn: &Connection,
    manifest: Option<&BackupManifest>,
    library_meta: Option<&LibraryMeta>,
    issues: &mut Vec<BackupIssue>,
) {
    let integrity: rusqlite::Result<Vec<String>> =
        conn.prepare("PRAGMA integrity_check")
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| row.get::<_, String>(0))
                    .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            });
    match integrity {
        Ok(rows) if rows.len() == 1 && rows[0] == "ok" => {}
        Ok(rows) => push_issue(issues, "catalog_integrity_failed", Some(rows.join("; "))),
        Err(error) => push_issue(
            issues,
            "catalog_integrity_failed",
            Some(format!("integrity_check failed: {error}")),
        ),
    }
    let _ = conn.execute_batch("PRAGMA foreign_keys = ON;");
    let fk_rows: rusqlite::Result<Vec<()>> =
        conn.prepare("PRAGMA foreign_key_check")
            .and_then(|mut statement| {
                statement
                    .query_map([], |_row| Ok(()))
                    .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            });
    match fk_rows {
        Ok(rows) if rows.is_empty() => {}
        Ok(_) => push_issue(issues, "foreign_key_violation", None),
        Err(error) => push_issue(
            issues,
            "catalog_integrity_failed",
            Some(format!("foreign_key_check failed: {error}")),
        ),
    }
    let schema: rusqlite::Result<i64> = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    );
    let mut db_schema: Option<u32> = None;
    match schema {
        Ok(version) => {
            let version = version.max(0) as u32;
            db_schema = Some(version);
            if version > CURRENT_SCHEMA_VERSION {
                push_issue(issues, "schema_newer_than_supported", None);
            }
            if let Some(manifest) = manifest
                && manifest.library_schema_version != version
            {
                push_issue(
                    issues,
                    "library_meta_mismatch",
                    Some(format!(
                        "catalog schema version {version} does not match manifest {}",
                        manifest.library_schema_version
                    )),
                );
            }
            if let Some(meta) = library_meta
                && meta.schema_version != version
            {
                push_issue(
                    issues,
                    "library_meta_mismatch",
                    Some(format!(
                        "catalog schema version {version} does not match library.json {}",
                        meta.schema_version
                    )),
                );
            }
        }
        Err(error) => {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!("schema_migrations is unreadable: {error}")),
            );
        }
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
    let missing: Vec<&'static str> = ["assets", "asset_versions", "version_file_refs"]
        .into_iter()
        .filter(|name| !table_exists(name))
        .collect();
    // Schema v1 predates the asset tables; only a genuinely empty v1 catalog
    // may omit them. Any newer supported schema missing them is corrupt.
    let legacy_v1 = db_schema == Some(1)
        && manifest.is_none_or(|manifest| {
            manifest.library_schema_version == 1
                && manifest.counts.assets == 0
                && manifest.counts.versions == 0
                && manifest.counts.file_refs == 0
        });
    if !missing.is_empty() && !legacy_v1 {
        push_issue(
            issues,
            "catalog_integrity_failed",
            Some(format!(
                "catalog is missing required tables: {}",
                missing.join(", ")
            )),
        );
    }
    if db_schema.is_some_and(|version| version >= 15) {
        let missing_v15: Vec<&'static str> = ["candidate_sets", "candidate_items", "job_history"]
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        if !missing_v15.is_empty() {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v15 tables: {}",
                    missing_v15.join(", ")
                )),
            );
        }
    }
    if db_schema.is_some_and(|version| version >= 16) {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_v16: Vec<&'static str> = ["analysis_index_heads"]
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<&'static str> = [
            ("analysis_providers", "deployment"),
            ("analysis_providers", "local_capabilities_json"),
            ("analysis_providers", "shared_image_text_space"),
            ("analysis_units", "provider_pinned"),
            ("analysis_outbound_log", "external"),
            ("analysis_usage", "external"),
        ]
        .into_iter()
        .filter(|(table, column)| !column_exists(table, column))
        .map(|(table, column)| {
            if table == "analysis_providers" {
                match column {
                    "deployment" => "analysis_providers.deployment",
                    "local_capabilities_json" => "analysis_providers.local_capabilities_json",
                    _ => "analysis_providers.shared_image_text_space",
                }
            } else if table == "analysis_units" {
                "analysis_units.provider_pinned"
            } else if table == "analysis_outbound_log" {
                "analysis_outbound_log.external"
            } else {
                "analysis_usage.external"
            }
        })
        .collect();
        if !missing_v16.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_v16.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns.iter().map(|name| (*name).to_string()));
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v16 tables/columns: {}",
                    missing_parts.join(", ")
                )),
            );
        }
    }
    if db_schema.is_some_and(|version| version >= 17) {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_v17: Vec<&'static str> = SCHEMA_V17_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V17_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_v17.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_v17.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns.iter().map(|name| (*name).to_string()));
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v17 tables/columns: {}",
                    missing_parts.join(", ")
                )),
            );
        }
    }

    if db_schema.is_some_and(|version| version >= 18) {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_v18: Vec<&'static str> = SCHEMA_V18_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V18_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_v18.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_v18.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v18 tables/columns: {}",
                    missing_parts.join(", ")
                )),
            );
        } else {
            for class_id in SCHEMA_V18_ASSET_CLASSES {
                let exists: bool = conn
                    .query_row(
                        "SELECT COUNT(*) > 0 FROM asset_classes WHERE class_id = ?1",
                        params![class_id],
                        |row| row.get::<_, i64>(0).map(|value| value > 0),
                    )
                    .unwrap_or(false);
                if !exists {
                    push_issue(
                        issues,
                        "catalog_integrity_failed",
                        Some(format!(
                            "catalog is missing required asset class `{class_id}`"
                        )),
                    );
                }
            }
        }
    }

    if db_schema.is_some_and(|version| version >= 20) {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_v20: Vec<&'static str> = SCHEMA_V20_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_v20_columns: Vec<String> = SCHEMA_V20_COLUMNS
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
        missing_parts.extend(missing_v20.iter().map(|name| (*name).to_string()));
        missing_parts.extend(missing_v20_columns);
        if transcription_policy == 0 {
            missing_parts.push("analysis_policies.transcription".to_string());
        }
        if !missing_parts.is_empty() {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v20 tables/columns: {}",
                    missing_parts.join(", ")
                )),
            );
        }
    }

    if db_schema.is_some_and(|version| version >= 21) {
        let supported: bool = conn
            .query_row(
                "SELECT COUNT(*) > 0 FROM asset_classes
                 WHERE class_id = 'model' AND support_status = 'supported'",
                [],
                |row| row.get::<_, i64>(0).map(|value| value > 0),
            )
            .unwrap_or(false);
        if !supported {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(
                    "catalog is missing required schema v21 model asset class support".to_string(),
                ),
            );
        }
    }

    if db_schema.is_some_and(|version| version >= 22) {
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
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v22 tables/columns: {}",
                    missing_parts.join(", ")
                )),
            );
        } else if let Err(problems) = validate_transfer_receipt_rows(conn) {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog has invalid transfer_receipts rows: {}",
                    problems.join("; ")
                )),
            );
        }
    }

    if db_schema.is_some_and(|version| version >= 23) {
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
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v23 tables/columns: {}",
                    missing_parts.join(", ")
                )),
            );
        } else if let Err(problems) = validate_conflict_decision_rows(conn) {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog has invalid conflict_decisions rows: {}",
                    problems.join("; ")
                )),
            );
        }
    }

    if db_schema.is_some_and(|version| version >= 19) {
        let column_exists = |table: &str, column: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
        };
        let missing_v19: Vec<&'static str> = SCHEMA_V19_TABLES
            .into_iter()
            .filter(|name| !table_exists(name))
            .collect();
        let missing_columns: Vec<String> = SCHEMA_V19_COLUMNS
            .iter()
            .filter(|(table, column)| !column_exists(table, column))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        if !missing_v19.is_empty() || !missing_columns.is_empty() {
            let mut missing_parts: Vec<String> = Vec::new();
            missing_parts.extend(missing_v19.iter().map(|name| (*name).to_string()));
            missing_parts.extend(missing_columns);
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!(
                    "catalog is missing required schema v19 tables/columns: {}",
                    missing_parts.join(", ")
                )),
            );
        }
    }

    if let Some(manifest) = manifest
        && (missing.is_empty() || !legacy_v1)
    {
        inspect_catalog_references(conn, manifest, &missing, issues);
    }
}
