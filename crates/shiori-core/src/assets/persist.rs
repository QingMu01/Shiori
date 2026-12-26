//! Shared persistence helpers for new versions / assets (also used by import commit).

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ActorRef, ApiError, AssetClass, FieldSource, FileRefView, FrameMapView, FrameStructureSummary,
    MetadataFields, SequenceView, TechnicalFacts, VersionOrigin,
};

use super::names::{asset_class_as_str, origin_as_str, role_as_str};

// ---------------------------------------------------------------------------
// Shared persistence helpers (also used by import commit)
// ---------------------------------------------------------------------------
#[allow(clippy::too_many_arguments)]
pub fn insert_version_row(
    conn: &Connection,
    version_id: &str,
    asset_id: &str,
    version_number: u32,
    origin: VersionOrigin,
    created_at: &str,
    created_by: &ActorRef,
    file_refs: &[FileRefView],
    technical_facts: &TechnicalFacts,
    frame_map: &FrameMapView,
    sequences: &[SequenceView],
    default_sequence: Option<&str>,
    summary: &FrameStructureSummary,
) -> Result<(), ApiError> {
    let created_by_json = serde_json::to_string(created_by)
        .map_err(|error| crate::storage::db::internal_error("created_by encode", error))?;
    let facts_json = serde_json::to_string(technical_facts)
        .map_err(|error| crate::storage::db::internal_error("facts encode", error))?;
    let frame_map_json = serde_json::to_string(frame_map)
        .map_err(|error| crate::storage::db::internal_error("frame map encode", error))?;
    let sequences_json = serde_json::to_string(sequences)
        .map_err(|error| crate::storage::db::internal_error("sequences encode", error))?;
    let summary_json = serde_json::to_string(summary)
        .map_err(|error| crate::storage::db::internal_error("summary encode", error))?;
    crate::storage::db::map_db(
        "version insert",
        conn.execute(
            "INSERT INTO asset_versions(
                version_id, asset_id, version_number, origin, created_at, created_by_json,
                technical_facts_json, frame_map_json, sequences_json, default_sequence,
                frame_structure_summary_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                version_id,
                asset_id,
                version_number as i64,
                origin_as_str(origin),
                created_at,
                created_by_json,
                facts_json,
                frame_map_json,
                sequences_json,
                default_sequence,
                summary_json,
            ],
        ),
    )?;
    for (position, file_ref) in file_refs.iter().enumerate() {
        let facts_json =
            match &file_ref.technical_facts {
                Some(facts) => Some(serde_json::to_string(facts).map_err(|error| {
                    crate::storage::db::internal_error("file facts encode", error)
                })?),
                None => None,
            };
        crate::storage::db::map_db(
            "file ref insert",
            conn.execute(
                "INSERT INTO version_file_refs(
                    version_id, role, ordinal, position, name, mime, blob_sha256, size_bytes,
                    technical_facts_json, relative_path
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    version_id,
                    role_as_str(file_ref.role),
                    file_ref.ordinal as i64,
                    position as i64,
                    file_ref.name,
                    file_ref.mime,
                    file_ref.blob_sha256,
                    file_ref.size_bytes as i64,
                    facts_json,
                    file_ref.relative_path,
                ],
            ),
        )?;
    }
    Ok(())
}

pub fn ensure_blob_row(
    conn: &Connection,
    sha256: &str,
    size_bytes: u64,
    now_text: &str,
) -> Result<(), ApiError> {
    crate::storage::db::map_db(
        "blob metadata upsert",
        conn.execute(
            "INSERT INTO blobs(sha256, size_bytes, created_at, verified_at)
             VALUES (?1, ?2, ?3, ?3)
             ON CONFLICT(sha256) DO UPDATE SET
                size_bytes = excluded.size_bytes,
                verified_at = excluded.verified_at",
            params![sha256, size_bytes as i64, now_text],
        ),
    )?;
    Ok(())
}

/// Inserts an asset and its initial imported version, metadata revision 1 and
/// history. Shared by import commit and fixture seeding.
#[allow(clippy::too_many_arguments)]
pub fn insert_initial_asset(
    conn: &Connection,
    asset_id: &str,
    version_id: &str,
    asset_class: AssetClass,
    placement_path: &str,
    metadata: &MetadataFields,
    now_text: &str,
    created_by: &ActorRef,
    file_refs: &[FileRefView],
    technical_facts: &TechnicalFacts,
    frame_map: &FrameMapView,
    sequences: &[SequenceView],
    default_sequence: Option<&str>,
    summary: &FrameStructureSummary,
    field_source: &FieldSource,
    actor: Option<&Value>,
) -> Result<(), ApiError> {
    crate::assets::placement::validate_placement_path(placement_path, "placement.path")?;
    if let Some(owner) =
        crate::assets::placement::find_active_placement_owner(conn, placement_path, None)?
    {
        return Err(crate::assets::placement::placement_conflict_error(
            &owner,
            placement_path,
        ));
    }
    let created_by_json = serde_json::to_string(created_by)
        .map_err(|error| crate::storage::db::internal_error("created_by encode", error))?;
    let scenes_a = serde_json::to_string(&metadata.applicable_scenes)
        .map_err(|error| crate::storage::db::internal_error("scene encode", error))?;
    let scenes_b = serde_json::to_string(&metadata.avoid_scenes)
        .map_err(|error| crate::storage::db::internal_error("scene encode", error))?;
    let tags_json = serde_json::to_string(&metadata.tags)
        .map_err(|error| crate::storage::db::internal_error("tags encode", error))?;
    crate::storage::db::map_db(
        "asset insert",
        conn.execute(
            "INSERT INTO assets(
                asset_id, asset_class, lifecycle, placement_path, current_version_id,
                metadata_revision, title, summary, description, category, series,
                applicable_scenes_json, avoid_scenes_json, notes, tags_json,
                created_at, updated_at, trashed_at, purge_after, purge_after_epoch,
                created_by_json
             ) VALUES (?1, ?2, 'active', ?15, ?3, 1, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
                       ?13, ?13, NULL, NULL, NULL, ?14)",
            params![
                asset_id,
                asset_class_as_str(asset_class),
                version_id,
                metadata.title,
                metadata.summary,
                metadata.description,
                metadata.category,
                metadata.series,
                scenes_a,
                scenes_b,
                metadata.notes,
                tags_json,
                now_text,
                created_by_json,
                placement_path,
            ],
        ),
    )?;
    insert_version_row(
        conn,
        version_id,
        asset_id,
        1,
        VersionOrigin::Import,
        now_text,
        created_by,
        file_refs,
        technical_facts,
        frame_map,
        sequences,
        default_sequence,
        summary,
    )?;
    for file_ref in file_refs {
        ensure_blob_row(conn, &file_ref.blob_sha256, file_ref.size_bytes, now_text)?;
    }
    let source_json = serde_json::to_string(field_source)
        .map_err(|error| crate::storage::db::internal_error("field source encode", error))?;
    for field in crate::metadata::METADATA_FIELD_ORDER {
        if crate::metadata::field_value_json(metadata, field).is_some() {
            crate::storage::db::map_db(
                "import field source insert",
                conn.execute(
                    "INSERT INTO metadata_field_sources(asset_id, field, source_json)
                     VALUES (?1, ?2, ?3)",
                    params![asset_id, field, source_json],
                ),
            )?;
        }
    }
    let changes = crate::metadata::initial_history_changes(metadata);
    let changes_json = serde_json::to_string(&changes)
        .map_err(|error| crate::storage::db::internal_error("history changes encode", error))?;
    crate::storage::db::map_db(
        "import history insert",
        conn.execute(
            "INSERT INTO metadata_history(asset_id, revision, at, source_json, changes_json)
             VALUES (?1, 1, ?2, ?3, ?4)",
            params![asset_id, now_text, source_json, changes_json],
        ),
    )?;
    crate::access::rights::seed_for_new_asset(conn, asset_id, now_text)?;
    crate::storage::store::insert_outbox(
        conn,
        "derived.version_stats",
        &json!({ "asset_id": asset_id, "version_id": version_id }),
        now_text,
    )
    .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
    crate::storage::store::insert_outbox(
        conn,
        "derived.preview",
        &json!({ "asset_id": asset_id, "version_id": version_id }),
        now_text,
    )
    .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
    let mut event = json!({ "asset_id": asset_id, "version_id": version_id });
    if let Some(actor) = actor {
        event["actor"] = actor.clone();
    }
    crate::storage::store::insert_event(conn, "asset.created", now_text, &event)
        .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    crate::storage::store::bump_index_generation(conn)?;
    Ok(())
}
