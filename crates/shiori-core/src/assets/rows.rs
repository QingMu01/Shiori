//! Authoritative asset / version rows, relations, metadata and view loading.

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::Value;
use shiori_api::{
    ActorRef, ApiError, AssetClass, AssetDerivationView, AssetView, ErrorCode, FieldSource,
    FileRefView, FrameMapView, FrameStructureSummary, LifecycleInfo, LifecycleState,
    MetadataChange, MetadataFields, MetadataRevisionEntry, MetadataView, RelationKind, RelationRef,
    SequenceView, TechnicalFacts, VersionOrigin, VersionView,
};

use super::names::{parse_asset_class, parse_lifecycle, parse_origin, parse_role};
use super::not_found_error;

#[derive(Debug, Clone)]
pub struct AssetRow {
    pub asset_id: String,
    pub asset_class: AssetClass,
    pub lifecycle: LifecycleState,
    pub placement_path: String,
    pub current_version_id: Option<String>,
    pub metadata_revision: u64,
    pub metadata: MetadataFields,
    pub created_at: String,
    pub updated_at: String,
    pub trashed_at: Option<String>,
    pub trashed_at_epoch: Option<i64>,
    pub purge_after: Option<String>,
    pub purge_after_epoch: Option<i64>,
}

impl AssetRow {
    pub fn lifecycle_info(&self) -> LifecycleInfo {
        LifecycleInfo {
            status: self.lifecycle,
            trashed_at: self.trashed_at.clone(),
            purge_after: self.purge_after.clone(),
        }
    }

    pub fn active_or_trashed(&self) -> Result<(), ApiError> {
        match self.lifecycle {
            LifecycleState::Purged => Err(not_found_error()),
            LifecycleState::Active => Ok(()),
            LifecycleState::Trashed => Ok(()),
        }
    }
}

const ASSET_COLUMNS: &str = "asset_id, asset_class, lifecycle, placement_path, current_version_id, \
metadata_revision, title, summary, description, category, series, applicable_scenes_json, \
avoid_scenes_json, notes, tags_json, created_at, updated_at, trashed_at, purge_after, \
purge_after_epoch, trashed_at_epoch";

pub fn load_asset(conn: &Connection, asset_id: &str) -> Result<Option<AssetRow>, ApiError> {
    let sql = format!("SELECT {ASSET_COLUMNS} FROM assets WHERE asset_id = ?1");
    let row = crate::storage::db::map_db(
        "asset lookup",
        conn.query_row(&sql, params![asset_id], |row| {
            let asset_class_text: String = row.get(1)?;
            let lifecycle_text: String = row.get(2)?;
            let scenes_a: String = row.get(11)?;
            let scenes_b: String = row.get(12)?;
            let tags_json: String = row.get(14)?;
            Ok((
                row.get::<_, String>(0)?,
                asset_class_text,
                lifecycle_text,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
                scenes_a,
                scenes_b,
                row.get::<_, Option<String>>(13)?,
                tags_json,
                row.get::<_, String>(15)?,
                row.get::<_, String>(16)?,
                row.get::<_, Option<String>>(17)?,
                row.get::<_, Option<String>>(18)?,
                row.get::<_, Option<i64>>(19)?,
                row.get::<_, Option<i64>>(20)?,
            ))
        })
        .optional(),
    )?;
    let Some((
        asset_id,
        asset_class_text,
        lifecycle_text,
        placement_path,
        current_version_id,
        metadata_revision,
        title,
        summary,
        description,
        category,
        series,
        applicable_scenes_json,
        avoid_scenes_json,
        notes,
        tags_json,
        created_at,
        updated_at,
        trashed_at,
        purge_after,
        purge_after_epoch,
        trashed_at_epoch,
    )) = row
    else {
        return Ok(None);
    };
    let Some(asset_class) = parse_asset_class(&asset_class_text) else {
        return Err(ApiError::new(ErrorCode::Internal, "invalid asset class"));
    };
    let Some(lifecycle) = parse_lifecycle(&lifecycle_text) else {
        return Err(ApiError::new(ErrorCode::Internal, "invalid lifecycle"));
    };
    let parse_list = |text: String| -> Result<Vec<String>, ApiError> {
        serde_json::from_str::<Vec<String>>(&text)
            .map_err(|error| crate::storage::db::internal_error("metadata list decode", error))
    };
    let relations = load_relations(conn, &asset_id)?;
    let collections = load_collection_ids(conn, &asset_id)?;
    Ok(Some(AssetRow {
        asset_id,
        asset_class,
        lifecycle,
        placement_path,
        current_version_id,
        metadata_revision: metadata_revision.max(0) as u64,
        metadata: MetadataFields {
            title,
            summary,
            description,
            category,
            series,
            applicable_scenes: parse_list(applicable_scenes_json)?,
            avoid_scenes: parse_list(avoid_scenes_json)?,
            notes,
            tags: parse_list(tags_json)?,
            relations,
            collections,
        },
        created_at,
        updated_at,
        trashed_at,
        trashed_at_epoch,
        purge_after,
        purge_after_epoch,
    }))
}

pub(crate) fn parse_relation_kind(text: &str) -> Result<RelationKind, ApiError> {
    match text {
        "variant_of" => Ok(RelationKind::VariantOf),
        "alternative_to" => Ok(RelationKind::AlternativeTo),
        "references" => Ok(RelationKind::References),
        "derived_from" => Ok(RelationKind::DerivedFrom),
        _ => Err(crate::storage::db::internal_error(
            "relation kind decode",
            text,
        )),
    }
}

/// Relations of an asset ordered by kind name then target id, which is the
/// contract order `alternative_to` < `derived_from` < `references` <
/// `variant_of`.
pub(crate) fn load_relations(
    conn: &Connection,
    asset_id: &str,
) -> Result<Vec<RelationRef>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "asset relations prepare",
        conn.prepare(
            "SELECT kind, target_asset_id FROM asset_relations
             WHERE asset_id = ?1 ORDER BY kind ASC, target_asset_id ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![asset_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let mut relations = Vec::new();
    for (kind_text, target_asset_id) in crate::storage::db::map_db("asset relations query", rows)? {
        relations.push(RelationRef {
            kind: parse_relation_kind(&kind_text)?,
            asset_id: target_asset_id,
        });
    }
    Ok(relations)
}

/// Collection memberships of an asset ordered by collection id. Memberships
/// only change through `collections.update`.
pub(crate) fn load_collection_ids(
    conn: &Connection,
    asset_id: &str,
) -> Result<Vec<String>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "collection members prepare",
        conn.prepare(
            "SELECT collection_id FROM collection_members WHERE asset_id = ?1
             ORDER BY collection_id ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![asset_id], |row| row.get::<_, String>(0))
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    crate::storage::db::map_db("collection members query", rows)
}

#[derive(Debug, Clone)]
pub struct VersionRow {
    pub version_id: String,
    pub asset_id: String,
    pub version_number: u32,
    pub origin: VersionOrigin,
    pub created_at: String,
    pub created_by: ActorRef,
    pub file_refs: Vec<FileRefView>,
    pub technical_facts: TechnicalFacts,
    pub frame_map: FrameMapView,
    pub sequences: Vec<SequenceView>,
    pub default_sequence: Option<String>,
    pub summary: FrameStructureSummary,
}

impl VersionRow {
    pub fn view(&self) -> VersionView {
        VersionView {
            version_id: self.version_id.clone(),
            asset_id: self.asset_id.clone(),
            version_number: self.version_number,
            origin: self.origin,
            created_at: self.created_at.clone(),
            created_by: self.created_by.clone(),
            file_refs: self.file_refs.clone(),
            technical_facts: self.technical_facts.clone(),
            frame_map: self.frame_map.clone(),
            sequences: self.sequences.clone(),
            default_sequence: self.default_sequence.clone(),
            frame_structure_summary: self.summary.clone(),
        }
    }
}

#[allow(clippy::type_complexity)]
pub fn load_version(conn: &Connection, version_id: &str) -> Result<Option<VersionRow>, ApiError> {
    let row: Option<(
        String,
        String,
        i64,
        String,
        String,
        String,
        String,
        String,
        String,
        Option<String>,
        String,
    )> = crate::storage::db::map_db(
        "version lookup",
        conn.query_row(
            "SELECT version_id, asset_id, version_number, origin, created_at,
                    created_by_json, technical_facts_json, frame_map_json, sequences_json,
                    default_sequence, frame_structure_summary_json
             FROM asset_versions WHERE version_id = ?1",
            params![version_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((
        version_id,
        asset_id,
        version_number,
        origin_text,
        created_at,
        created_by_json,
        technical_facts_json,
        frame_map_json,
        sequences_json,
        default_sequence,
        summary_json,
    )) = row
    else {
        return Ok(None);
    };
    let Some(origin) = parse_origin(&origin_text) else {
        return Err(ApiError::new(ErrorCode::Internal, "invalid version origin"));
    };
    let created_by: ActorRef = serde_json::from_str(&created_by_json)
        .map_err(|error| crate::storage::db::internal_error("version created_by decode", error))?;
    let technical_facts: TechnicalFacts = serde_json::from_str(&technical_facts_json)
        .map_err(|error| crate::storage::db::internal_error("version facts decode", error))?;
    let frame_map: FrameMapView = serde_json::from_str(&frame_map_json)
        .map_err(|error| crate::storage::db::internal_error("version frame_map decode", error))?;
    let sequences: Vec<SequenceView> = serde_json::from_str(&sequences_json)
        .map_err(|error| crate::storage::db::internal_error("version sequences decode", error))?;
    let summary: FrameStructureSummary = serde_json::from_str(&summary_json)
        .map_err(|error| crate::storage::db::internal_error("version summary decode", error))?;
    let mut statement = crate::storage::db::map_db(
        "file refs prepare",
        conn.prepare(
            "SELECT role, ordinal, name, mime, blob_sha256, size_bytes, technical_facts_json,
                    relative_path
             FROM version_file_refs WHERE version_id = ?1 ORDER BY position ASC",
        ),
    )?;
    let ref_rows = statement
        .query_map(params![version_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let ref_rows = crate::storage::db::map_db("file refs query", ref_rows)?;
    let mut file_refs = Vec::with_capacity(ref_rows.len());
    for (role_text, ordinal, name, mime, blob_sha256, size_bytes, facts_json, relative_path) in
        ref_rows
    {
        let Some(role) = parse_role(&role_text) else {
            return Err(ApiError::new(ErrorCode::Internal, "invalid file role"));
        };
        let technical_facts =
            match facts_json {
                Some(json) => Some(serde_json::from_str::<TechnicalFacts>(&json).map_err(
                    |error| crate::storage::db::internal_error("file facts decode", error),
                )?),
                None => None,
            };
        file_refs.push(FileRefView {
            role,
            ordinal: ordinal.max(0) as u32,
            name,
            mime,
            blob_sha256,
            size_bytes: size_bytes.max(0) as u64,
            relative_path,
            technical_facts,
        });
    }
    Ok(Some(VersionRow {
        version_id,
        asset_id,
        version_number: version_number.max(0) as u32,
        origin,
        created_at,
        created_by,
        file_refs,
        technical_facts,
        frame_map,
        sequences,
        default_sequence,
        summary,
    }))
}

pub(crate) fn load_history(
    conn: &Connection,
    asset_id: &str,
) -> Result<Vec<MetadataRevisionEntry>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "history prepare",
        conn.prepare(
            "SELECT revision, at, source_json, changes_json FROM metadata_history
             WHERE asset_id = ?1 ORDER BY revision ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![asset_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let mut history = Vec::new();
    for (revision, at, source_json, changes_json) in
        crate::storage::db::map_db("history query", rows)?
    {
        let source: FieldSource = serde_json::from_str(&source_json)
            .map_err(|error| crate::storage::db::internal_error("history source decode", error))?;
        let changes: Vec<MetadataChange> = serde_json::from_str(&changes_json)
            .map_err(|error| crate::storage::db::internal_error("history changes decode", error))?;
        history.push(MetadataRevisionEntry {
            revision: revision.max(0) as u64,
            at,
            source: crate::metadata::with_default_review_status(source),
            changes,
        });
    }
    Ok(history)
}

pub(crate) fn load_metadata_view(
    conn: &Connection,
    asset: &AssetRow,
) -> Result<MetadataView, ApiError> {
    let field_sources = crate::metadata::commands::load_field_sources(conn, &asset.asset_id)?;
    let history = load_history(conn, &asset.asset_id)?;
    Ok(MetadataView {
        revision: asset.metadata_revision,
        fields: asset.metadata.clone(),
        field_sources,
        history,
    })
}

#[allow(clippy::type_complexity)]
pub(crate) fn load_asset_derivation(
    conn: &Connection,
    asset_id: &str,
) -> Result<Option<AssetDerivationView>, ApiError> {
    let row: Option<(
        String,
        String,
        String,
        String,
        String,
        String,
        Option<String>,
        Option<i64>,
        String,
    )> = crate::storage::db::map_db(
        "asset derivation lookup",
        conn.query_row(
            "SELECT source_asset_id, source_version_id, selection_json,
                    processor_id, processor_version, params_json,
                    source_delivery_id, source_delivery_item_index, created_at
             FROM asset_derivations WHERE child_asset_id = ?1",
            params![asset_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((
        source_asset_id,
        source_version_id,
        selection_json,
        processor_id,
        processor_version,
        params_json,
        source_delivery_id,
        source_delivery_item_index,
        created_at,
    )) = row
    else {
        return Ok(None);
    };
    let selection: Value = serde_json::from_str(&selection_json).map_err(|error| {
        crate::storage::db::internal_error("asset derivation selection decode", error)
    })?;
    let params: Value = serde_json::from_str(&params_json).map_err(|error| {
        crate::storage::db::internal_error("asset derivation params decode", error)
    })?;
    Ok(Some(AssetDerivationView {
        source_asset_id,
        source_version_id,
        selection,
        processor: shiori_api::ProcessorRef {
            id: processor_id,
            version: processor_version,
        },
        params,
        source_delivery_id,
        source_delivery_item_index: source_delivery_item_index.map(|value| value.max(0) as u32),
        created_at,
    }))
}

pub(crate) fn load_asset_view(
    conn: &Connection,
    asset: &AssetRow,
    selected_version_id: &str,
) -> Result<AssetView, ApiError> {
    let Some(current_version_id) = &asset.current_version_id else {
        return Err(not_found_error());
    };
    let Some(version) = load_version(conn, selected_version_id)? else {
        return Err(not_found_error());
    };
    if version.asset_id != asset.asset_id {
        return Err(not_found_error());
    }
    let metadata = load_metadata_view(conn, asset)?;
    let derivation = load_asset_derivation(conn, &asset.asset_id)?;
    Ok(AssetView {
        asset_id: asset.asset_id.clone(),
        asset_class: asset.asset_class,
        lifecycle: asset.lifecycle_info(),
        placement: shiori_api::Placement {
            path: asset.placement_path.clone(),
        },
        current_version_id: current_version_id.clone(),
        selected_version_id: selected_version_id.to_string(),
        metadata_revision: asset.metadata_revision,
        metadata,
        version: version.view(),
        derivation,
        created_at: asset.created_at.clone(),
        updated_at: asset.updated_at.clone(),
    })
}
