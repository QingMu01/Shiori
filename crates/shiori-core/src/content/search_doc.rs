//! `search_documents.content_json` construction and repair.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::{ApiError, AssetClass, FileRefView, FileRole, FrameStructureMode};

use super::detect::parse_package;
use super::model;
use super::profile::package_files_for_version;
use super::registry::format_descriptor;
use super::store::{insert_parsed_content_tx, load_profile_view, load_units_visible};
use crate::assets::{self, VersionRow};
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

/// Returns the content format identity used by search snapshot/facets.
pub(crate) fn search_format_identity(
    conn: &Connection,
    version: &VersionRow,
) -> Result<(Option<String>, Option<String>), ApiError> {
    if let Some(stored) = load_profile_view(conn, &version.version_id)? {
        return Ok((Some(stored.profile.format_id), stored.profile.subtype));
    }
    let primary_png = version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .is_some_and(|file_ref| file_ref.mime == "image/png");
    if primary_png {
        let subtype = match version.frame_map.mode {
            FrameStructureMode::Single => "single",
            FrameStructureMode::Grid => "grid",
            FrameStructureMode::Explicit => "explicit",
            FrameStructureMode::Files => "files",
            FrameStructureMode::None => "none",
        };
        return Ok((Some("png".to_string()), Some(subtype.to_string())));
    }
    Ok((None, None))
}

/// Structural model facts used by search filters and facets.
#[derive(Debug, Clone, Default)]
pub(crate) struct ModelSearchFacts {
    pub family: String,
    pub actions: Vec<String>,
    pub skins: Vec<String>,
    pub expressions: Vec<String>,
    pub materials: Vec<String>,
    pub motion_groups: Vec<String>,
}

pub(crate) fn load_model_search_facts(
    conn: &Connection,
    version_id: &str,
) -> Result<Option<ModelSearchFacts>, ApiError> {
    let Some(stored) = load_profile_view(conn, version_id)? else {
        return Ok(None);
    };
    let Some(descriptor) = format_descriptor(&stored.profile.format_id) else {
        return Ok(None);
    };
    if descriptor.asset_class != AssetClass::Model {
        return Ok(None);
    }
    let statistics = &stored.profile.statistics;
    let family = statistics
        .get("family")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| model::family_for_format_id(&stored.profile.format_id).to_string());
    Ok(Some(ModelSearchFacts {
        family,
        actions: model::strings_from_statistics(statistics, "action_names"),
        skins: model::strings_from_statistics(statistics, "skin_names"),
        expressions: model::strings_from_statistics(statistics, "expression_names"),
        materials: model::strings_from_statistics(statistics, "material_names"),
        motion_groups: model::strings_from_statistics(statistics, "motion_group_names"),
    }))
}

/// Serializes content units for the derived lexical search document.
pub(crate) fn content_doc_json(conn: &Connection, version_id: &str) -> Result<String, ApiError> {
    let units = load_units_visible(conn, version_id, None)?;
    let payload: Vec<Value> = units
        .into_iter()
        .filter_map(|unit| {
            let text = unit.text?;
            if text.is_empty() {
                return None;
            }
            Some(json!({
                "unit_id": unit.unit_id,
                "order_index": unit.order_index,
                "kind": unit.kind,
                "file_role": assets::role_as_str(unit.file_role),
                "ordinal": unit.ordinal,
                "relative_path": unit.relative_path,
                "locator": unit.locator,
                "text": text,
                "text_sha256": unit.text_sha256,
                "track_id": unit.track_id,
                "start_ms": unit.start_ms,
                "end_ms": unit.end_ms,
            }))
        })
        .collect();
    Ok(crate::storage::store::canonical_json(&Value::Array(
        payload,
    )))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContentDocEntry {
    pub unit_id: String,
    pub order_index: u32,
    pub kind: String,
    pub file_role: FileRole,
    pub ordinal: u32,
    pub relative_path: Option<String>,
    pub locator: Value,
    pub text: String,
    pub text_sha256: Option<String>,
    pub track_id: Option<String>,
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
}

pub(crate) fn parse_content_doc_json(raw: &str) -> Result<Vec<ContentDocEntry>, ApiError> {
    if raw.trim().is_empty() || raw.trim() == "[]" {
        return Ok(Vec::new());
    }
    let value: Value = serde_json::from_str(raw)
        .map_err(|error| crate::storage::db::internal_error("search content_json decode", error))?;
    let Some(items) = value.as_array() else {
        return Ok(Vec::new());
    };
    let mut entries = Vec::new();
    for item in items {
        let Some(unit_id) = item.get("unit_id").and_then(Value::as_str) else {
            continue;
        };
        let text = item
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if text.is_empty() {
            continue;
        }
        let file_role = item
            .get("file_role")
            .and_then(Value::as_str)
            .and_then(assets::parse_role)
            .unwrap_or(FileRole::Primary);
        entries.push(ContentDocEntry {
            unit_id: unit_id.to_string(),
            order_index: item.get("order_index").and_then(Value::as_u64).unwrap_or(0) as u32,
            kind: item
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("text")
                .to_string(),
            file_role,
            ordinal: item.get("ordinal").and_then(Value::as_u64).unwrap_or(0) as u32,
            relative_path: item
                .get("relative_path")
                .and_then(Value::as_str)
                .map(str::to_string),
            locator: item.get("locator").cloned().unwrap_or(json!({})),
            text,
            text_sha256: item
                .get("text_sha256")
                .and_then(Value::as_str)
                .map(str::to_string),
            track_id: item
                .get("track_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            start_ms: item.get("start_ms").and_then(Value::as_u64).or_else(|| {
                item.get("locator")
                    .and_then(|l| l.get("start_ms"))
                    .and_then(Value::as_u64)
            }),
            end_ms: item.get("end_ms").and_then(Value::as_u64).or_else(|| {
                item.get("locator")
                    .and_then(|l| l.get("end_ms"))
                    .and_then(Value::as_u64)
            }),
        });
    }
    Ok(entries)
}

#[allow(dead_code)]
fn _content_placeholder(_: HashMap<String, String>, _: FileRefView, _: &Path) {}

/// Re-derives missing content profiles/units before read paths that
/// synthesize search snapshots or facets. Runs entirely outside any database
/// lock and is a no-op while derived processing is paused.
pub(crate) fn repair_missing_content_for_read(state: &CoreState) -> Result<u64, ApiError> {
    {
        let conn = state.db.lock();
        if crate::jobs::derived::derived_paused_conn(&conn)? {
            return Ok(0);
        }
    }
    match repair_missing_content(state) {
        Ok(count) => Ok(count),
        Err(error) => {
            crate::process::log::warn(
                "content_repair_failed",
                &[
                    ("error_code", Value::String(error.code.as_str().to_string())),
                    ("message", Value::String(error.message.clone())),
                ],
            );
            Ok(0)
        }
    }
}

/// Re-derives content profiles/units for active non-PNG versions whose
/// derived content rows are missing (for example after manual derived
/// cleanup). Runs parsing outside any database lock.
pub(crate) fn repair_missing_content(state: &CoreState) -> Result<u64, ApiError> {
    let active: Vec<(String, String)> = {
        let conn = state.db.lock();
        let mut statement = crate::storage::db::map_db(
            "content repair active prepare",
            conn.prepare(
                "SELECT a.asset_id, a.current_version_id
                 FROM assets a JOIN asset_versions v ON v.version_id = a.current_version_id
                 WHERE a.lifecycle = 'active' AND a.current_version_id IS NOT NULL
                   AND NOT EXISTS (
                     SELECT 1 FROM content_profiles cp WHERE cp.version_id = a.current_version_id
                   )
                 ORDER BY a.asset_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("content repair active query", rows)?
    };
    let mut repaired = 0u64;
    for (asset_id, version_id) in active {
        let loaded = {
            let conn = state.db.lock();
            let asset = assets::load_asset(&conn, &asset_id)?;
            let version = assets::load_version(&conn, &version_id)?;
            match (asset, version) {
                (Some(asset), Some(version)) => Some((asset, version)),
                _ => None,
            }
        };
        let Some((asset, version)) = loaded else {
            continue;
        };
        let primary_is_png = version
            .file_refs
            .iter()
            .find(|file_ref| file_ref.role == FileRole::Primary)
            .is_some_and(|file_ref| file_ref.mime == "image/png");
        if primary_is_png {
            continue;
        }
        let files = package_files_for_version(state, &version)?;
        let Some(primary) = files
            .iter()
            .find(|file| file.role == FileRole::Primary)
            .cloned()
        else {
            continue;
        };
        let temp_dir = state.library.root().join("tmp").join("content");
        let parsed = parse_package(&primary, &files, &temp_dir)?;
        let now_text = now_rfc3339();
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        insert_parsed_content_tx(
            &tx,
            &version.version_id,
            &asset.asset_id,
            &parsed,
            &now_text,
        )?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        repaired += 1;
    }
    Ok(repaired)
}
