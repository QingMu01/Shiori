//! Persistence of content profiles and units plus their loaders.

use std::collections::HashMap;

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ContentDependency, ContentParseState, ContentPreviewState, ContentProfileView,
    ContentToolView, ContentWarning, ErrorCode, FileRole,
};

use super::{MAX_CONTENT_UNITS, ParsedContent};
use crate::assets;
use crate::process::auth::sha256_hex;

#[derive(Debug, Clone)]
pub(crate) struct StoredContentProfile {
    pub profile: ContentProfileView,
    pub limitations: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ContentUnitRow {
    pub unit_id: String,
    pub kind: String,
    pub order_index: u32,
    pub file_role: FileRole,
    pub ordinal: u32,
    pub relative_path: Option<String>,
    pub locator: Value,
    pub text: Option<String>,
    pub text_sha256: Option<String>,
    pub track_id: Option<String>,
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
    pub metadata: Value,
}

pub(super) fn canonical_json_string(value: &Value) -> String {
    crate::storage::store::canonical_json(value)
}

pub(crate) fn deterministic_unit_id(
    version_id: &str,
    order_index: u32,
    kind: &str,
    locator_json: &str,
) -> String {
    let digest = sha256_hex(format!("{version_id}|{order_index}|{kind}|{locator_json}"));
    format!("cu_{}", &digest[..24])
}

pub(crate) fn delete_content_for_asset_except(
    conn: &Connection,
    asset_id: &str,
    keep_version_id: &str,
) -> Result<u32, ApiError> {
    let removed = crate::storage::db::map_db(
        "content units cleanup",
        conn.execute(
            "DELETE FROM content_units WHERE asset_id = ?1 AND version_id != ?2",
            params![asset_id, keep_version_id],
        ),
    )?;
    crate::storage::db::map_db(
        "content profiles cleanup",
        conn.execute(
            "DELETE FROM content_profiles WHERE asset_id = ?1 AND version_id != ?2",
            params![asset_id, keep_version_id],
        ),
    )?;
    crate::storage::db::map_db(
        "timed frames cleanup",
        conn.execute(
            "DELETE FROM media_frames WHERE version_id IN (
                SELECT version_id FROM asset_versions
                WHERE asset_id = ?1 AND version_id != ?2
             )",
            params![asset_id, keep_version_id],
        ),
    )?;
    crate::storage::db::map_db(
        "timed tracks cleanup",
        conn.execute(
            "DELETE FROM timed_tracks WHERE version_id IN (
                SELECT version_id FROM asset_versions
                WHERE asset_id = ?1 AND version_id != ?2
             )",
            params![asset_id, keep_version_id],
        ),
    )?;
    crate::storage::db::map_db(
        "timed checkpoints cleanup",
        conn.execute(
            "DELETE FROM media_checkpoints WHERE version_id IN (
                SELECT version_id FROM asset_versions
                WHERE asset_id = ?1 AND version_id != ?2
             )",
            params![asset_id, keep_version_id],
        ),
    )?;
    crate::storage::db::map_db(
        "media index state cleanup",
        conn.execute(
            "DELETE FROM media_index_state WHERE version_id IN (
                SELECT version_id FROM asset_versions
                WHERE asset_id = ?1 AND version_id != ?2
             )",
            params![asset_id, keep_version_id],
        ),
    )?;
    Ok(removed as u32)
}

pub(crate) fn insert_parsed_content_tx(
    conn: &Connection,
    version_id: &str,
    asset_id: &str,
    parsed: &ParsedContent,
    now_text: &str,
) -> Result<(), ApiError> {
    let statistics_json = canonical_json_string(&parsed.statistics);
    let warnings_json = serde_json::to_string(&parsed.warnings)
        .map_err(|error| crate::storage::db::internal_error("content warnings encode", error))?;
    let dependencies_json = serde_json::to_string(&parsed.dependencies).map_err(|error| {
        crate::storage::db::internal_error("content dependencies encode", error)
    })?;
    let tools_json = serde_json::to_string(&parsed.tools)
        .map_err(|error| crate::storage::db::internal_error("content tools encode", error))?;
    let limitations_json = serde_json::to_string(&parsed.limitations)
        .map_err(|error| crate::storage::db::internal_error("content limitations encode", error))?;
    crate::storage::db::map_db(
        "content profile upsert",
        conn.execute(
            "INSERT INTO content_profiles(
                version_id, asset_id, format_id, format_version, subtype, parser_id,
                parser_version, parse_state, preview_state, statistics_json, warnings_json,
                dependencies_json, tools_json, limitations_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15)
             ON CONFLICT(version_id) DO UPDATE SET
                asset_id = excluded.asset_id,
                format_id = excluded.format_id,
                format_version = excluded.format_version,
                subtype = excluded.subtype,
                parser_id = excluded.parser_id,
                parser_version = excluded.parser_version,
                parse_state = excluded.parse_state,
                preview_state = excluded.preview_state,
                statistics_json = excluded.statistics_json,
                warnings_json = excluded.warnings_json,
                dependencies_json = excluded.dependencies_json,
                tools_json = excluded.tools_json,
                limitations_json = excluded.limitations_json,
                updated_at = excluded.updated_at",
            params![
                version_id,
                asset_id,
                parsed.format_id,
                parsed.format_version,
                parsed.subtype,
                parsed.parser_id,
                parsed.parser_version,
                parsed.parse_state.as_str(),
                parsed.preview_state.as_str(),
                statistics_json,
                warnings_json,
                dependencies_json,
                tools_json,
                limitations_json,
                now_text,
            ],
        ),
    )?;
    crate::storage::db::map_db(
        "content units delete",
        conn.execute(
            "DELETE FROM content_units WHERE version_id = ?1",
            params![version_id],
        ),
    )?;
    for (order_index, parsed_unit) in parsed.units.iter().enumerate() {
        if order_index >= MAX_CONTENT_UNITS {
            break;
        }
        let locator_json = canonical_json_string(&parsed_unit.locator);
        let unit_id = deterministic_unit_id(
            version_id,
            order_index as u32,
            &parsed_unit.kind,
            &locator_json,
        );
        let metadata_json = canonical_json_string(&parsed_unit.metadata);
        let text_sha256 = parsed_unit
            .text
            .as_ref()
            .map(|text| sha256_hex(text.as_bytes()));
        crate::storage::db::map_db(
            "content unit insert",
            conn.execute(
                "INSERT INTO content_units(
                    unit_id, version_id, asset_id, file_role, ordinal, relative_path,
                    unit_kind, locator_json, text, text_sha256, order_index, metadata_json,
                    created_at, track_id, start_ms, end_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                params![
                    unit_id,
                    version_id,
                    asset_id,
                    assets::role_as_str(parsed_unit.file_role),
                    parsed_unit.ordinal as i64,
                    parsed_unit.relative_path,
                    parsed_unit.kind,
                    locator_json,
                    parsed_unit.text,
                    text_sha256,
                    order_index as i64,
                    metadata_json,
                    now_text,
                    parsed_unit.track_id,
                    parsed_unit.start_ms.map(|value| value as i64),
                    parsed_unit.end_ms.map(|value| value as i64),
                ],
            ),
        )?;
    }
    crate::timed::insert_timed_derived_tx(
        conn,
        version_id,
        &parsed.tracks,
        &parsed.media_frames,
        now_text,
    )?;
    Ok(())
}

fn decode_terms_json<T: serde::de::DeserializeOwned>(
    context: &str,
    raw: &str,
    fallback: T,
) -> Result<T, ApiError> {
    if raw.trim().is_empty() {
        return Ok(fallback);
    }
    serde_json::from_str(raw).map_err(|error| crate::storage::db::internal_error(context, error))
}

type ProfileRaw = (
    String,
    Option<String>,
    Option<String>,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
);

fn profile_raw_from_row(row: &rusqlite::Row<'_>, offset: usize) -> rusqlite::Result<ProfileRaw> {
    Ok((
        row.get(offset)?,
        row.get(offset + 1)?,
        row.get(offset + 2)?,
        row.get(offset + 3)?,
        row.get(offset + 4)?,
        row.get(offset + 5)?,
        row.get(offset + 6)?,
        row.get(offset + 7)?,
        row.get(offset + 8)?,
        row.get(offset + 9)?,
        row.get(offset + 10)?,
        row.get(offset + 11)?,
        row.get(offset + 12)?,
        row.get(offset + 13)?,
    ))
}

fn finish_profile_raw(
    (
        format_id,
        format_version,
        subtype,
        parser_id,
        parser_version,
        parse_state,
        preview_state,
        statistics_json,
        warnings_json,
        dependencies_json,
        tools_json,
        limitations_json,
        created_at,
        updated_at,
    ): ProfileRaw,
) -> Result<StoredContentProfile, ApiError> {
    let parse_state = match parse_state.as_str() {
        "parsed" => ContentParseState::Parsed,
        "partial" => ContentParseState::Partial,
        "unsupported" => ContentParseState::Unsupported,
        "tool_missing" => ContentParseState::ToolMissing,
        _ => ContentParseState::Failed,
    };
    let preview_state = match preview_state.as_str() {
        "ready" => ContentPreviewState::Ready,
        "partial" => ContentPreviewState::Partial,
        "unsupported" => ContentPreviewState::Unsupported,
        "tool_missing" => ContentPreviewState::ToolMissing,
        _ => ContentPreviewState::Failed,
    };
    let statistics: Value =
        decode_terms_json("content statistics decode", &statistics_json, json!({}))?;
    let warnings: Vec<ContentWarning> =
        decode_terms_json("content warnings decode", &warnings_json, Vec::new())?;
    let dependencies: Vec<ContentDependency> = decode_terms_json(
        "content dependencies decode",
        &dependencies_json,
        Vec::new(),
    )?;
    let tools: Vec<ContentToolView> =
        decode_terms_json("content tools decode", &tools_json, Vec::new())?;
    let limitations: Vec<String> =
        decode_terms_json("content limitations decode", &limitations_json, Vec::new())?;
    Ok(StoredContentProfile {
        profile: ContentProfileView {
            format_id,
            format_version,
            subtype,
            parser_id,
            parser_version,
            parse_state,
            preview_state,
            statistics,
            warnings,
            dependencies,
            tools,
            created_at,
            updated_at,
        },
        limitations,
    })
}

pub(crate) fn load_profile_view(
    conn: &Connection,
    version_id: &str,
) -> Result<Option<StoredContentProfile>, ApiError> {
    let row = crate::storage::db::map_db(
        "content profile query",
        conn.query_row(
            "SELECT format_id, format_version, subtype, parser_id, parser_version,
                    parse_state, preview_state, statistics_json, warnings_json,
                    dependencies_json, tools_json, limitations_json, created_at, updated_at
             FROM content_profiles WHERE version_id = ?1",
            params![version_id],
            |row| profile_raw_from_row(row, 0),
        )
        .optional(),
    )?;
    let Some(raw) = row else {
        return Ok(None);
    };
    Ok(Some(finish_profile_raw(raw)?))
}

/// Loads the stored content profiles of all active current versions in one
/// query keyed by version id.
pub(crate) fn load_active_profile_views(
    conn: &Connection,
) -> Result<HashMap<String, StoredContentProfile>, ApiError> {
    let rows: Vec<(String, ProfileRaw)> = {
        let mut statement = crate::storage::db::map_db(
            "content profiles prepare",
            conn.prepare(
                "SELECT cp.version_id, cp.format_id, cp.format_version, cp.subtype,
                        cp.parser_id, cp.parser_version, cp.parse_state, cp.preview_state,
                        cp.statistics_json, cp.warnings_json, cp.dependencies_json,
                        cp.tools_json, cp.limitations_json, cp.created_at, cp.updated_at
                 FROM content_profiles cp
                 JOIN assets a ON a.current_version_id = cp.version_id
                 WHERE a.lifecycle = 'active' AND a.current_version_id IS NOT NULL",
            ),
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, profile_raw_from_row(row, 1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("content profiles query", rows)?
    };
    let mut profiles = HashMap::with_capacity(rows.len());
    for (version_id, raw) in rows {
        profiles.insert(version_id, finish_profile_raw(raw)?);
    }
    Ok(profiles)
}

type UnitRaw = (
    String,
    String,
    i64,
    String,
    i64,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    String,
);

fn unit_raw_from_row(row: &rusqlite::Row<'_>, offset: usize) -> rusqlite::Result<UnitRaw> {
    Ok((
        row.get(offset)?,
        row.get(offset + 1)?,
        row.get(offset + 2)?,
        row.get(offset + 3)?,
        row.get(offset + 4)?,
        row.get(offset + 5)?,
        row.get(offset + 6)?,
        row.get(offset + 7)?,
        row.get(offset + 8)?,
        row.get(offset + 9)?,
        row.get(offset + 10)?,
        row.get(offset + 11)?,
        row.get(offset + 12)?,
    ))
}

fn finish_unit_raw(
    raw: UnitRaw,
    kind_filter: Option<&str>,
) -> Result<Option<ContentUnitRow>, ApiError> {
    let (
        unit_id,
        kind,
        order_index,
        role_text,
        ordinal,
        relative_path,
        locator_json,
        text,
        text_sha256,
        track_id,
        start_ms,
        end_ms,
        metadata_json,
    ) = raw;
    if let Some(filter) = kind_filter
        && kind != filter
    {
        return Ok(None);
    }
    let Some(file_role) = assets::parse_role(&role_text) else {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "invalid content unit file role",
        ));
    };
    let locator: Value = decode_terms_json("content locator decode", &locator_json, json!({}))?;
    let metadata: Value = decode_terms_json("content metadata decode", &metadata_json, json!({}))?;
    Ok(Some(ContentUnitRow {
        unit_id,
        kind,
        order_index: order_index.max(0) as u32,
        file_role,
        ordinal: ordinal.max(0) as u32,
        relative_path,
        locator,
        text,
        text_sha256,
        track_id,
        start_ms: start_ms.map(|value| value.max(0) as u64),
        end_ms: end_ms.map(|value| value.max(0) as u64),
        metadata,
    }))
}

pub(crate) fn load_units(
    conn: &Connection,
    version_id: &str,
    kind_filter: Option<&str>,
) -> Result<Vec<ContentUnitRow>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "content units prepare",
        conn.prepare(
            "SELECT unit_id, unit_kind, order_index, file_role, ordinal, relative_path,
                    locator_json, text, text_sha256, track_id, start_ms, end_ms, metadata_json
             FROM content_units WHERE version_id = ?1
             ORDER BY order_index ASC, unit_id ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![version_id], |row| unit_raw_from_row(row, 0))
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("content units query", rows)?;
    let mut units = Vec::with_capacity(rows.len());
    for raw in rows {
        if let Some(unit) = finish_unit_raw(raw, kind_filter)? {
            units.push(unit);
        }
    }
    Ok(units)
}

/// Loads all content units of active current versions in one query, grouped by
/// version id and preserving per-version `order_index`/`unit_id` order.
pub(crate) fn load_active_units(
    conn: &Connection,
) -> Result<HashMap<String, Vec<ContentUnitRow>>, ApiError> {
    let rows: Vec<(String, UnitRaw)> = {
        let mut statement = crate::storage::db::map_db(
            "active content units prepare",
            conn.prepare(
                "SELECT cu.version_id, cu.unit_id, cu.unit_kind, cu.order_index, cu.file_role,
                        cu.ordinal, cu.relative_path, cu.locator_json, cu.text,
                        cu.text_sha256, cu.track_id, cu.start_ms, cu.end_ms, cu.metadata_json
                 FROM content_units cu
                 JOIN assets a ON a.current_version_id = cu.version_id
                 WHERE a.lifecycle = 'active' AND a.current_version_id IS NOT NULL
                 ORDER BY cu.version_id ASC, cu.order_index ASC, cu.unit_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, unit_raw_from_row(row, 1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("active content units query", rows)?
    };
    let mut units: HashMap<String, Vec<ContentUnitRow>> = HashMap::new();
    for (version_id, raw) in rows {
        if let Some(unit) = finish_unit_raw(raw, None)? {
            units.entry(version_id).or_default().push(unit);
        }
    }
    Ok(units)
}

fn unit_provider_matches(
    metadata: &Value,
    identity: Option<&crate::analysis::ProviderIdentity>,
) -> bool {
    let Some(identity) = identity else {
        return false;
    };
    metadata.get("provider_id").and_then(Value::as_str) == Some(identity.0.as_str())
        && metadata.get("model").and_then(Value::as_str) == Some(identity.1.as_str())
        && metadata.get("model_version").and_then(Value::as_str) == Some(identity.2.as_str())
}

pub(crate) fn unit_is_visible(
    unit: &ContentUnitRow,
    transcription_identity: Option<&crate::analysis::ProviderIdentity>,
    ocr_identity: Option<&crate::analysis::ProviderIdentity>,
) -> bool {
    match unit.kind.as_str() {
        "transcript_segment" => unit_provider_matches(&unit.metadata, transcription_identity),
        "ocr_frame" => unit_provider_matches(&unit.metadata, ocr_identity),
        _ => true,
    }
}

/// Loads content units that are current for querying: transcript and OCR
/// frame units only remain visible while their provider identity is the
/// effective provider, so switching providers never exposes stale transcripts.
pub(crate) fn load_units_visible(
    conn: &Connection,
    version_id: &str,
    kind_filter: Option<&str>,
) -> Result<Vec<ContentUnitRow>, ApiError> {
    let units = load_units(conn, version_id, kind_filter)?;
    let transcription_identity =
        crate::analysis::effective_provider_view(conn, shiori_api::TaskKind::Transcription)?
            .identity;
    let ocr_identity =
        crate::analysis::effective_provider_view(conn, shiori_api::TaskKind::Ocr)?.identity;
    Ok(units
        .into_iter()
        .filter(|unit| {
            unit_is_visible(unit, transcription_identity.as_ref(), ocr_identity.as_ref())
        })
        .collect())
}

pub(crate) fn load_unit_by_id(
    conn: &Connection,
    version_id: &str,
    unit_id: &str,
) -> Result<Option<ContentUnitRow>, ApiError> {
    let units = load_units_visible(conn, version_id, None)?;
    Ok(units.into_iter().find(|unit| unit.unit_id == unit_id))
}

/// One timed-media content unit pending storage.
#[derive(Debug, Clone)]
pub(crate) struct TimedUnitInput {
    pub kind: String,
    pub file_role: FileRole,
    pub ordinal: u32,
    pub relative_path: Option<String>,
    pub locator: Value,
    pub text: Option<String>,
    pub metadata: Value,
    pub track_id: Option<String>,
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
}

/// Replaces matching timed content units (same kind and optional track and
/// locator key) while keeping every timed unit of the version deterministically
/// ordered and identified. Re-running a stage (or `force`) therefore produces
/// the same `unit_id`/`order_index` values instead of appending forever.
pub(super) fn timed_unit_kind_order(kind: &str) -> u8 {
    match kind {
        "subtitle_cue" => 0,
        "transcript_segment" => 1,
        "ocr_frame" => 2,
        _ => 3,
    }
}

pub(super) fn timed_unit_from_row(unit: ContentUnitRow) -> TimedUnitInput {
    TimedUnitInput {
        kind: unit.kind,
        file_role: unit.file_role,
        ordinal: unit.ordinal,
        relative_path: unit.relative_path,
        locator: unit.locator,
        text: unit.text,
        metadata: unit.metadata,
        track_id: unit.track_id,
        start_ms: unit.start_ms,
        end_ms: unit.end_ms,
    }
}
