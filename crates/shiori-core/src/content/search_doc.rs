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
use super::store::{
    ContentUnitRow, StoredContentProfile, insert_parsed_content_tx, load_units_visible,
    unit_is_visible,
};
use crate::assets::{self, VersionRow};
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

/// Returns the content format identity used by search snapshot/facets.
pub(crate) fn search_format_identity_from_profile(
    version: &VersionRow,
    stored: Option<&StoredContentProfile>,
) -> (Option<String>, Option<String>) {
    if let Some(stored) = stored {
        return (
            Some(stored.profile.format_id.clone()),
            stored.profile.subtype.clone(),
        );
    }
    let primary_still_image = version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .and_then(|file_ref| crate::content::still_image_format_id(&file_ref.mime));
    if let Some(format_id) = primary_still_image {
        let subtype = match version.frame_map.mode {
            FrameStructureMode::Single => "single",
            FrameStructureMode::Grid => "grid",
            FrameStructureMode::Explicit => "explicit",
            FrameStructureMode::Files => "files",
            FrameStructureMode::None => "none",
        };
        return (Some(format_id.to_string()), Some(subtype.to_string()));
    }
    (None, None)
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

pub(crate) fn model_search_facts_from_profile(
    stored: Option<&StoredContentProfile>,
) -> Option<ModelSearchFacts> {
    let stored = stored?;
    let descriptor = format_descriptor(&stored.profile.format_id)?;
    if descriptor.asset_class != AssetClass::Model {
        return None;
    }
    let statistics = &stored.profile.statistics;
    let family = statistics
        .get("family")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| model::family_for_format_id(&stored.profile.format_id).to_string());
    Some(ModelSearchFacts {
        family,
        actions: model::strings_from_statistics(statistics, "action_names"),
        skins: model::strings_from_statistics(statistics, "skin_names"),
        expressions: model::strings_from_statistics(statistics, "expression_names"),
        materials: model::strings_from_statistics(statistics, "material_names"),
        motion_groups: model::strings_from_statistics(statistics, "motion_group_names"),
    })
}

fn content_doc_json_for_refs<'a, I>(units: I) -> Result<String, ApiError>
where
    I: IntoIterator<Item = &'a ContentUnitRow>,
{
    let payload: Vec<Value> = units
        .into_iter()
        .filter_map(|unit| {
            let text = unit.text.as_ref()?;
            if text.is_empty() {
                return None;
            }
            Some(json!({
                "unit_id": &unit.unit_id,
                "order_index": unit.order_index,
                "kind": &unit.kind,
                "file_role": assets::role_as_str(unit.file_role),
                "ordinal": unit.ordinal,
                "relative_path": &unit.relative_path,
                "locator": &unit.locator,
                "text": text,
                "text_sha256": &unit.text_sha256,
                "track_id": &unit.track_id,
                "start_ms": unit.start_ms,
                "end_ms": unit.end_ms,
            }))
        })
        .collect();
    Ok(crate::storage::store::canonical_json(&Value::Array(
        payload,
    )))
}

/// Serializes content units for the derived lexical search document.
pub(crate) fn content_doc_json(conn: &Connection, version_id: &str) -> Result<String, ApiError> {
    let units = load_units_visible(conn, version_id, None)?;
    content_doc_json_for_refs(units.iter())
}

/// Batch variant of `content_doc_json` that reuses provider identities already
/// resolved for a snapshot.
pub(crate) fn content_doc_json_from_units(
    units: &[ContentUnitRow],
    transcription_identity: Option<&crate::analysis::ProviderIdentity>,
    ocr_identity: Option<&crate::analysis::ProviderIdentity>,
) -> Result<String, ApiError> {
    content_doc_json_for_refs(
        units
            .iter()
            .filter(|unit| unit_is_visible(unit, transcription_identity, ocr_identity)),
    )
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

/// Active non-PNG current versions that have no derived content profile yet.
/// PNG-backed versions are handled by their frame map alone; excluding them in
/// SQL keeps the read-path repair from loading every image asset on each
/// search/facet request.
fn missing_content_versions(conn: &Connection) -> Result<Vec<(String, String)>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "content repair active prepare",
        conn.prepare(
            "SELECT a.asset_id, a.current_version_id
             FROM assets a JOIN asset_versions v ON v.version_id = a.current_version_id
             WHERE a.lifecycle = 'active' AND a.current_version_id IS NOT NULL
               AND NOT EXISTS (
                 SELECT 1 FROM content_profiles cp WHERE cp.version_id = a.current_version_id
               )
               AND NOT EXISTS (
                 SELECT 1 FROM version_file_refs f
                 WHERE f.version_id = a.current_version_id
                   AND f.role = 'primary'
                   AND f.mime IN ('image/png', 'image/jpeg', 'image/vnd.adobe.photoshop')
               )
             ORDER BY a.asset_id ASC",
        ),
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    crate::storage::db::map_db("content repair active query", rows)
}

/// Re-derives content profiles/units for active non-PNG versions whose
/// derived content rows are missing (for example after manual derived
/// cleanup). Runs parsing outside any database lock.
pub(crate) fn repair_missing_content(state: &CoreState) -> Result<u64, ApiError> {
    let active: Vec<(String, String)> = {
        let conn = state.db.lock();
        missing_content_versions(&conn)?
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
        let primary_is_still_image = version
            .file_refs
            .iter()
            .find(|file_ref| file_ref.role == FileRole::Primary)
            .is_some_and(|file_ref| crate::content::is_still_image_mime(&file_ref.mime));
        if primary_is_still_image {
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

#[cfg(test)]
mod tests {
    use super::missing_content_versions;
    use crate::library::Library;
    use rusqlite::Connection;

    fn insert_asset(conn: &Connection, asset_id: &str, version_id: &str, refs: &[(&str, &str)]) {
        let now = "2026-12-26T00:00:00Z";
        conn.execute(
            "INSERT INTO assets(
                asset_id, asset_class, lifecycle, placement_path, current_version_id,
                metadata_revision, created_at, updated_at
             ) VALUES (?1, 'static_image', 'active', ?2, ?3, 1, ?4, ?4)",
            rusqlite::params![asset_id, format!("/{asset_id}"), version_id, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO asset_versions(
                version_id, asset_id, version_number, origin, created_at, created_by_json,
                technical_facts_json, frame_map_json, sequences_json,
                frame_structure_summary_json
             ) VALUES (?1, ?2, 1, 'import', ?3, '{}', '{}', '{\"mode\":\"single\"}', '[]', '{}')",
            rusqlite::params![version_id, asset_id, now],
        )
        .unwrap();
        for (ordinal, (role, mime)) in refs.iter().enumerate() {
            conn.execute(
                "INSERT INTO version_file_refs(
                    version_id, role, ordinal, position, name, mime, blob_sha256, size_bytes
                 ) VALUES (?1, ?2, ?3, ?3, ?4, ?5, ?6, 1)",
                rusqlite::params![
                    version_id,
                    role,
                    ordinal as i64,
                    format!("{asset_id}-{ordinal}.bin"),
                    mime,
                    format!("{asset_id}{ordinal}").repeat(8),
                ],
            )
            .unwrap();
        }
    }

    #[test]
    fn missing_content_candidates_skip_primary_png_versions() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (_library, database) =
            Library::open_or_init(&tmp.path().join("library")).expect("open library");
        let conn = database.lock();
        insert_asset(&conn, "a-png", "v-png", &[("primary", "image/png")]);
        insert_asset(&conn, "b-text", "v-text", &[("primary", "text/markdown")]);
        insert_asset(
            &conn,
            "c-model",
            "v-model",
            &[("primary", "model/gltf+json"), ("texture", "image/png")],
        );
        assert_eq!(
            missing_content_versions(&conn).expect("missing candidates"),
            vec![
                ("b-text".to_string(), "v-text".to_string()),
                ("c-model".to_string(), "v-model".to_string()),
            ]
        );
        conn.execute(
            "INSERT INTO content_profiles(
                version_id, asset_id, format_id, parser_id, parser_version,
                parse_state, preview_state, created_at, updated_at
             ) VALUES ('v-text', 'b-text', 'text', 'test', '1', 'parsed', 'unsupported',
                       '2026-12-26T00:00:00Z', '2026-12-26T00:00:00Z')",
            [],
        )
        .unwrap();
        assert_eq!(
            missing_content_versions(&conn).expect("missing after profile"),
            vec![("c-model".to_string(), "v-model".to_string())]
        );
    }
}
