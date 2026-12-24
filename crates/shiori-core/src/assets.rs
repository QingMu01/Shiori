//! Authoritative asset commands and queries: `assets.get`,
//! `assets.update_metadata`, `assets.replace_content`, `assets.trash`,
//! `assets.restore` and `content.read`.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

use base64::Engine as _;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use shiori_api::{
    ActorRef, ApiError, AssetClass, AssetDerivationView, AssetGetItemResult, AssetGetRequest,
    AssetView, AssetsGetResult, BatchStatus, ContentReadParams, ContentReadResult,
    DEFAULT_CONTENT_READ_BYTES, ErrorCode, FieldSource, FileRefView, FileRole, FileSpec,
    FrameMapView, FrameStructureDiff, FrameStructureFrameChange, FrameStructureMode,
    FrameStructureSequenceChange, FrameStructureSpec, FrameStructureSummary,
    IDEMPOTENCY_RETENTION_SECONDS, ImportWarning, LifecycleBatchResult, LifecycleInfo,
    LifecycleItemResult, LifecycleItemStatus, LifecycleState, MAX_BATCH_ITEMS,
    MAX_CONTENT_READ_BYTES, MachineSuggestions, MetadataChange, MetadataFields,
    MetadataRevisionEntry, MetadataUpdateMode, MetadataView, MoveAssetItemResult,
    MoveAssetItemStatus, MoveAssetsResult, Placement, PlannedVersion, RelationKind, RelationRef,
    ReplaceContentResult, RestoreVersionParams, RestoreVersionResult, RestoreVersionStatus,
    SemanticSuggestion, SequenceView, SetFrameStructureParams, SetFrameStructureResult,
    SetFrameStructureStatus, SuggestionCoverageState, SuggestionSource, TechnicalFacts,
    UpdateMetadataItemResult, UpdateMetadataItemStatus, UpdateMetadataResult, VersionOrigin,
    VersionView,
};

use crate::blob::{self, PlacedBlob};
use crate::controlled_terms;
use crate::db;
use crate::dispatch::AuthContext;
use crate::fault;
use crate::field_policy;
use crate::frames::{self, NormalizedFrameStructure};
use crate::media;
use crate::metadata::{self, ParsedPatch, TagNormalizer};
use crate::metadata_commands;
use crate::params;
use crate::placement;
use crate::state::CoreState;
use crate::store;
use crate::time::{format_epoch, now_epoch, now_rfc3339};

pub fn not_found_error() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "resource not found")
}

pub(crate) fn require_access_asset(
    conn: &Connection,
    auth: &AuthContext,
    asset: &AssetRow,
) -> Result<(), ApiError> {
    let scope = crate::access::AccessScope::load(conn, auth)?;
    if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
        return Err(not_found_error());
    }
    Ok(())
}

pub(crate) fn require_access_placement(
    conn: &Connection,
    auth: &AuthContext,
    placement_path: &str,
) -> Result<(), ApiError> {
    let scope = crate::access::AccessScope::load(conn, auth)?;
    if scope.is_restricted() && !scope.can_access_placement(placement_path) {
        return Err(ApiError::new(
            ErrorCode::OutOfScope,
            "placement is outside the allowed read scope",
        )
        .with_detail("field", "placement.path")
        .with_detail("reason", "placement_out_of_scope")
        .with_detail("placement", placement_path));
    }
    Ok(())
}

pub(crate) fn asset_not_active_error() -> ApiError {
    ApiError::new(ErrorCode::Conflict, "asset is not active")
        .with_detail("reason", "asset_not_active")
}

pub fn role_as_str(role: FileRole) -> &'static str {
    match role {
        FileRole::Primary => "primary",
        FileRole::Attachment => "attachment",
        FileRole::AtlasMetadata => "atlas_metadata",
        FileRole::Texture => "texture",
        FileRole::Skeleton => "skeleton",
        FileRole::Other => "other",
        FileRole::Manifest => "manifest",
        FileRole::Subtitle => "subtitle",
        FileRole::Model => "model",
        FileRole::Material => "material",
        FileRole::Animation => "animation",
        FileRole::Motion => "motion",
        FileRole::Expression => "expression",
    }
}

pub fn parse_role(value: &str) -> Option<FileRole> {
    match value {
        "primary" => Some(FileRole::Primary),
        "attachment" => Some(FileRole::Attachment),
        "atlas_metadata" => Some(FileRole::AtlasMetadata),
        "texture" => Some(FileRole::Texture),
        "skeleton" => Some(FileRole::Skeleton),
        "other" => Some(FileRole::Other),
        "manifest" => Some(FileRole::Manifest),
        "subtitle" => Some(FileRole::Subtitle),
        "model" => Some(FileRole::Model),
        "material" => Some(FileRole::Material),
        "animation" => Some(FileRole::Animation),
        "motion" => Some(FileRole::Motion),
        "expression" => Some(FileRole::Expression),
        _ => None,
    }
}

pub fn asset_class_as_str(class: AssetClass) -> &'static str {
    match class {
        AssetClass::StaticImage => "static_image",
        AssetClass::FrameSequence => "frame_sequence",
        AssetClass::Document => "document",
        AssetClass::TimedMedia => "timed_media",
        AssetClass::Model => "model",
        AssetClass::Bundle => "bundle",
        AssetClass::Opaque => "opaque",
    }
}

pub fn parse_asset_class(value: &str) -> Option<AssetClass> {
    match value {
        "static_image" => Some(AssetClass::StaticImage),
        "frame_sequence" => Some(AssetClass::FrameSequence),
        "document" => Some(AssetClass::Document),
        "timed_media" => Some(AssetClass::TimedMedia),
        "model" => Some(AssetClass::Model),
        "bundle" => Some(AssetClass::Bundle),
        "opaque" => Some(AssetClass::Opaque),
        _ => None,
    }
}

pub fn origin_as_str(origin: VersionOrigin) -> &'static str {
    match origin {
        VersionOrigin::Import => "import",
        VersionOrigin::ReplaceContent => "replace_content",
        VersionOrigin::Restore => "restore",
        VersionOrigin::StructureUpdate => "structure_update",
    }
}

pub fn parse_origin(value: &str) -> Option<VersionOrigin> {
    match value {
        "import" => Some(VersionOrigin::Import),
        "replace_content" => Some(VersionOrigin::ReplaceContent),
        "restore" => Some(VersionOrigin::Restore),
        "structure_update" => Some(VersionOrigin::StructureUpdate),
        _ => None,
    }
}

pub fn lifecycle_as_str(state: LifecycleState) -> &'static str {
    match state {
        LifecycleState::Active => "active",
        LifecycleState::Trashed => "trashed",
        LifecycleState::Purged => "purged",
    }
}

pub fn parse_lifecycle(value: &str) -> Option<LifecycleState> {
    match value {
        "active" => Some(LifecycleState::Active),
        "trashed" => Some(LifecycleState::Trashed),
        "purged" => Some(LifecycleState::Purged),
        _ => None,
    }
}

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
    let row = db::map_db(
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
            .map_err(|error| db::internal_error("metadata list decode", error))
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
        _ => Err(db::internal_error("relation kind decode", text)),
    }
}

/// Relations of an asset ordered by kind name then target id, which is the
/// contract order `alternative_to` < `derived_from` < `references` <
/// `variant_of`.
pub(crate) fn load_relations(
    conn: &Connection,
    asset_id: &str,
) -> Result<Vec<RelationRef>, ApiError> {
    let mut statement = db::map_db(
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
    for (kind_text, target_asset_id) in db::map_db("asset relations query", rows)? {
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
    let mut statement = db::map_db(
        "collection members prepare",
        conn.prepare(
            "SELECT collection_id FROM collection_members WHERE asset_id = ?1
             ORDER BY collection_id ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![asset_id], |row| row.get::<_, String>(0))
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    db::map_db("collection members query", rows)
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
    )> = db::map_db(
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
        .map_err(|error| db::internal_error("version created_by decode", error))?;
    let technical_facts: TechnicalFacts = serde_json::from_str(&technical_facts_json)
        .map_err(|error| db::internal_error("version facts decode", error))?;
    let frame_map: FrameMapView = serde_json::from_str(&frame_map_json)
        .map_err(|error| db::internal_error("version frame_map decode", error))?;
    let sequences: Vec<SequenceView> = serde_json::from_str(&sequences_json)
        .map_err(|error| db::internal_error("version sequences decode", error))?;
    let summary: FrameStructureSummary = serde_json::from_str(&summary_json)
        .map_err(|error| db::internal_error("version summary decode", error))?;
    let mut statement = db::map_db(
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
    let ref_rows = db::map_db("file refs query", ref_rows)?;
    let mut file_refs = Vec::with_capacity(ref_rows.len());
    for (role_text, ordinal, name, mime, blob_sha256, size_bytes, facts_json, relative_path) in
        ref_rows
    {
        let Some(role) = parse_role(&role_text) else {
            return Err(ApiError::new(ErrorCode::Internal, "invalid file role"));
        };
        let technical_facts = match facts_json {
            Some(json) => Some(
                serde_json::from_str::<TechnicalFacts>(&json)
                    .map_err(|error| db::internal_error("file facts decode", error))?,
            ),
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
    let mut statement = db::map_db(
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
    for (revision, at, source_json, changes_json) in db::map_db("history query", rows)? {
        let source: FieldSource = serde_json::from_str(&source_json)
            .map_err(|error| db::internal_error("history source decode", error))?;
        let changes: Vec<MetadataChange> = serde_json::from_str(&changes_json)
            .map_err(|error| db::internal_error("history changes decode", error))?;
        history.push(MetadataRevisionEntry {
            revision: revision.max(0) as u64,
            at,
            source: metadata::with_default_review_status(source),
            changes,
        });
    }
    Ok(history)
}

pub(crate) fn load_metadata_view(
    conn: &Connection,
    asset: &AssetRow,
) -> Result<MetadataView, ApiError> {
    let field_sources = metadata_commands::load_field_sources(conn, &asset.asset_id)?;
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
    )> = db::map_db(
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
    let selection: Value = serde_json::from_str(&selection_json)
        .map_err(|error| db::internal_error("asset derivation selection decode", error))?;
    let params: Value = serde_json::from_str(&params_json)
        .map_err(|error| db::internal_error("asset derivation params decode", error))?;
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

pub(crate) fn stale_version_error(
    conn: &Connection,
    asset_id: &str,
    current_version_id: &str,
) -> ApiError {
    let version_number: i64 = conn
        .query_row(
            "SELECT version_number FROM asset_versions WHERE version_id = ?1",
            params![current_version_id],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten()
        .unwrap_or(0);
    ApiError::new(ErrorCode::StaleVersion, "asset version changed").with_detail(
        "current",
        json!({
            "asset_id": asset_id,
            "current_version_id": current_version_id,
            "version_number": version_number.max(0),
        }),
    )
}

pub(crate) fn stale_revision_error(
    conn: &Connection,
    asset: &AssetRow,
) -> Result<ApiError, ApiError> {
    let metadata = load_metadata_view(conn, asset)?;
    let metadata_value = serde_json::to_value(&metadata)
        .map_err(|error| db::internal_error("metadata encode", error))?;
    Ok(
        ApiError::new(ErrorCode::StaleRevision, "metadata revision changed").with_detail(
            "current",
            json!({
                "metadata_revision": asset.metadata_revision,
                "metadata": metadata_value,
            }),
        ),
    )
}

pub(crate) fn validate_batch_items(
    values: &Value,
    allowed_keys: &[&str],
    context: &str,
) -> Result<Vec<Value>, ApiError> {
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    for key in object.keys() {
        if !allowed_keys.contains(&key.as_str()) {
            return Err(params::unknown_field(key, context));
        }
    }
    let Some(items_value) = object.get("items") else {
        return Err(params::invalid_params("missing field `items`")
            .with_detail("field", "items")
            .with_detail("reason", "missing_field"));
    };
    let Value::Array(items) = items_value else {
        return Err(params::invalid_params("items must be an array")
            .with_detail("field", "items")
            .with_detail("reason", "invalid_type"));
    };
    if items.is_empty() {
        return Err(params::invalid_params("items must not be empty")
            .with_detail("field", "items")
            .with_detail("reason", "empty_batch"));
    }
    if items.len() > MAX_BATCH_ITEMS {
        return Err(params::invalid_params("batch exceeds maximum item count")
            .with_detail("field", "items")
            .with_detail("reason", "batch_too_large")
            .with_detail("max_items", MAX_BATCH_ITEMS));
    }
    Ok(items.clone())
}

fn batch_status(success_count: u32, failure_count: u32) -> BatchStatus {
    if failure_count == 0 {
        BatchStatus::Succeeded
    } else if success_count == 0 {
        BatchStatus::Failed
    } else {
        BatchStatus::Partial
    }
}

// ---------------------------------------------------------------------------
// assets.get
// ---------------------------------------------------------------------------

pub(crate) fn get(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    match get_inner(state, auth, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

#[allow(clippy::type_complexity)]
fn get_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    let items_raw = validate_batch_items(
        values,
        &["items", "include_suggestions"],
        "assets.get params",
    )?;
    let include_suggestions = {
        let object = values
            .as_object()
            .ok_or_else(|| params::invalid_params("params must be an object"))?;
        params::optional_bool(object, "include_suggestions")?.unwrap_or(false)
    };
    let mut requests: Vec<(String, Result<(String, Option<String>), ApiError>)> =
        Vec::with_capacity(items_raw.len());
    for raw in &items_raw {
        let Some(object) = raw.as_object() else {
            let error = params::invalid_params("item must be an object")
                .with_detail("field", "items")
                .with_detail("reason", "invalid_type");
            requests.push((String::new(), Err(error)));
            continue;
        };
        for key in object.keys() {
            if !matches!(key.as_str(), "asset_id" | "version_id") {
                return Err(params::unknown_field(key, "assets.get item"));
            }
        }
        let display_id = object
            .get("asset_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let parsed_item = (|| -> Result<(String, Option<String>), ApiError> {
            let asset_id_value = object.get("asset_id").ok_or_else(|| {
                params::invalid_params("missing field `asset_id`")
                    .with_detail("field", "asset_id")
                    .with_detail("reason", "missing_field")
            })?;
            let asset_id = params::require_string(asset_id_value, "asset_id", false)?.to_string();
            let version_id = match object.get("version_id") {
                None => None,
                Some(value) => {
                    Some(params::require_string(value, "version_id", false)?.to_string())
                }
            };
            let _: AssetGetRequest = params::deserialize(raw)?;
            Ok((asset_id, version_id))
        })();
        requests.push((display_id, parsed_item));
    }

    let mut results = Vec::with_capacity(requests.len());
    let mut success_count = 0u32;
    let mut failure_count = 0u32;
    {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        for (display_id, parsed_item) in requests {
            let outcome = match parsed_item {
                Err(error) => Err(error),
                Ok((asset_id, version_id)) => (|| -> Result<AssetView, ApiError> {
                    let asset = load_asset(&conn, &asset_id)?.ok_or_else(not_found_error)?;
                    if asset.lifecycle == LifecycleState::Purged {
                        return Err(not_found_error());
                    }
                    if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
                        return Err(not_found_error());
                    }
                    let selected = match version_id {
                        Some(id) => id,
                        None => asset
                            .current_version_id
                            .clone()
                            .ok_or_else(not_found_error)?,
                    };
                    let mut view = load_asset_view(&conn, &asset, &selected)?;
                    scope.filter_metadata_view(
                        &conn,
                        &asset.asset_id,
                        &asset.placement_path,
                        &mut view.metadata,
                    )?;
                    if let Some(derivation) = &view.derivation
                        && !scope.can_read_asset_by_id(&conn, &derivation.source_asset_id)?
                    {
                        view.derivation = None;
                    } else if let Some(derivation) = &mut view.derivation
                        && let Some(delivery_id) = &derivation.source_delivery_id
                        && !crate::export::event_delivery_visible(&conn, auth, &scope, delivery_id)?
                    {
                        derivation.source_delivery_id = None;
                        derivation.source_delivery_item_index = None;
                    }
                    Ok(view)
                })(),
            };
            match outcome {
                Ok(asset) => {
                    let suggestions = if include_suggestions {
                        machine_suggestions(&conn, &asset)?.and_then(|suggestions| {
                            scope.filter_suggestions(
                                &asset.asset_id,
                                &asset.placement.path,
                                Some(suggestions),
                            )
                        })
                    } else {
                        None
                    };
                    success_count += 1;
                    results.push(AssetGetItemResult {
                        asset_id: display_id,
                        ok: true,
                        error: None,
                        asset: Some(asset),
                        suggestions,
                    });
                }
                Err(error) => {
                    failure_count += 1;
                    results.push(AssetGetItemResult {
                        asset_id: display_id,
                        ok: false,
                        error: Some(error),
                        asset: None,
                        suggestions: None,
                    });
                }
            }
        }
    }
    let result = AssetsGetResult {
        items: results,
        success_count,
        failure_count,
        status: batch_status(success_count, failure_count),
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

// ---------------------------------------------------------------------------
// Machine suggestions (assets.get?include_suggestions=true)
// ---------------------------------------------------------------------------

fn suggestion_text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|text| !text.is_empty())
}

fn suggestion_list(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn stage_hints(value: Option<&Value>) -> Option<shiori_api::StageHints> {
    let hints = value?.as_object()?;
    let hint = |key: &str| -> Option<shiori_api::StageHint> {
        match hints.get(key)? {
            Value::String(text) => Some(shiori_api::StageHint::FrameKey(text.clone())),
            Value::Number(number) => number
                .as_u64()
                .and_then(|label| u32::try_from(label).ok())
                .map(shiori_api::StageHint::Label),
            _ => None,
        }
    };
    let start_frame = hint("start_frame");
    let peak_frame = hint("peak_frame");
    let fade_frame = hint("fade_frame");
    (start_frame.is_some() || peak_frame.is_some() || fade_frame.is_some()).then_some(
        shiori_api::StageHints {
            start_frame,
            peak_frame,
            fade_frame,
        },
    )
}

/// Derived suggestions of the current version: the effective semantic
/// suggestion (including partial aggregations) and the number of frames with
/// a valid OCR result. `None` when there is nothing to show.
fn machine_suggestions(
    conn: &Connection,
    view: &AssetView,
) -> Result<Option<MachineSuggestions>, ApiError> {
    let Some(version) = load_version(conn, &view.current_version_id)? else {
        return Ok(None);
    };
    let semantic = crate::analysis::current_semantic_evidence(conn, &view.asset_id, &version)?;
    let ocr_frame_count = crate::analysis::current_ocr_frame_count(conn, &view.asset_id, &version)?;
    if semantic.is_none() && ocr_frame_count == 0 {
        return Ok(None);
    }
    Ok(Some(MachineSuggestions {
        semantic: semantic.as_ref().map(|evidence| SemanticSuggestion {
            summary: suggestion_text(&evidence.suggestion, "summary"),
            description: suggestion_text(&evidence.suggestion, "description"),
            tags: suggestion_list(&evidence.suggestion, "tags"),
            applicable_scenes: suggestion_list(&evidence.suggestion, "applicable_scenes"),
            avoid_scenes: suggestion_list(&evidence.suggestion, "avoid_scenes"),
            stage_hints: stage_hints(evidence.suggestion.get("stage_hints")),
            confidence: evidence
                .suggestion
                .get("confidence")
                .and_then(Value::as_f64),
            coverage: if evidence.coverage_complete {
                SuggestionCoverageState::Full
            } else {
                SuggestionCoverageState::Partial
            },
            frames_seen: suggestion_list(&evidence.suggestion, "frames_seen"),
        }),
        source: semantic.as_ref().map(|evidence| SuggestionSource {
            provider_id: evidence.provider_id.clone(),
            model: evidence.model.clone(),
            model_version: evidence.model_version.clone(),
            input_digest: evidence.input_digest.clone(),
        }),
        ocr_frame_count: (ocr_frame_count > 0).then_some(ocr_frame_count),
    }))
}

// ---------------------------------------------------------------------------
// assets.update_metadata
// ---------------------------------------------------------------------------

pub(crate) struct UpdateMetadataPrep {
    pub(crate) asset_id: String,
    pub(crate) expected_revision: u64,
    pub(crate) expected_version: Option<String>,
    pub(crate) mode: MetadataUpdateMode,
    /// Structural errors (unknown or read-only keys, types, lengths,
    /// relation kinds, self references) are reported per item.
    pub(crate) patch: Result<ParsedPatch, ApiError>,
    pub(crate) normalized_item: Value,
}

struct UpdateMetadataParsed {
    dry_run: bool,
    atomic: bool,
    approval_id: Option<String>,
    approval_normalized: Option<Value>,
    items: Vec<UpdateMetadataPrep>,
}

pub(crate) fn update_metadata(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    let parsed = match parse_update_metadata(values) {
        Ok(parsed) => parsed,
        Err(error) => return (Err(error), false),
    };
    if parsed.approval_id.is_some()
        && let Err(error) = crate::approvals::expire_due(state)
    {
        return (Err(error), false);
    }
    let normalized_items: Vec<Value> = parsed
        .items
        .iter()
        .map(|item| item.normalized_item.clone())
        .collect();
    let approval_retry =
        parsed
            .approval_id
            .as_ref()
            .map(|approval_id| crate::approvals::BoundRetrySpec {
                action: crate::approvals::ACTION_UPDATE_METADATA,
                approval_id: approval_id.clone(),
                normalized_params: parsed
                    .approval_normalized
                    .clone()
                    .unwrap_or_else(|| json!({"items": []})),
            });
    let mut normalizer: Option<TagNormalizer> = None;
    let result = metadata_commands::run_metadata_batch(
        state,
        auth,
        values,
        "assets.update_metadata",
        idempotency_key,
        parsed.dry_run,
        parsed.atomic,
        true,
        approval_retry.as_ref(),
        parsed.items,
        |item: &UpdateMetadataPrep| item.asset_id.clone(),
        |conn, item, now_text, any_changed, approval| {
            if normalizer.is_none() {
                normalizer = Some(controlled_terms::load_normalizer(conn)?);
            }
            process_update_metadata_item(
                conn,
                auth,
                item,
                parsed.dry_run,
                normalizer.as_ref(),
                now_text,
                request_id,
                "assets.update_metadata",
                any_changed,
                approval,
                parsed.atomic,
            )
        },
        |items, success_count, failure_count| {
            let result = UpdateMetadataResult {
                dry_run: parsed.dry_run,
                atomic: parsed.atomic,
                items,
                success_count,
                failure_count,
                status: metadata_commands::batch_status(success_count, failure_count),
            };
            serde_json::to_value(&result)
                .map_err(|error| db::internal_error("result encode", error))
        },
    );
    let result = match result {
        Err(mut error) if parsed.atomic && !parsed.dry_run && approval_retry.is_none() => {
            if let Err(patch_error) = crate::approvals::patch_atomic_restricted_failures(
                state,
                auth,
                crate::approvals::ACTION_UPDATE_METADATA,
                &normalized_items,
                request_id,
                &mut error,
            ) {
                return (Err(patch_error), false);
            }
            Err(error)
        }
        other => other,
    };
    let audit_written = result.is_ok();
    (result, audit_written)
}

fn parse_update_metadata(values: &Value) -> Result<UpdateMetadataParsed, ApiError> {
    const METHOD: &str = "assets.update_metadata";
    let (dry_run, atomic, raw_items) = metadata_commands::parse_batch_envelope(
        values,
        METHOD,
        &["dry_run", "atomic", "approval_id", "items"],
        &[
            "asset_id",
            "expected_metadata_revision",
            "expected_version",
            "mode",
            "patch",
        ],
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let approval_id = metadata_commands::parse_optional_approval_id(object, dry_run)?;
    metadata_commands::verify_single_item_approval(&approval_id, raw_items.len())?;
    let approval_normalized = match &approval_id {
        Some(_) => Some(crate::approvals::normalized_update_command_params(values)?),
        None => None,
    };
    let mut items = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        let item = raw.as_object().ok_or_else(|| {
            params::invalid_params("item must be an object")
                .with_detail("field", "items")
                .with_detail("reason", "invalid_type")
        })?;
        let asset_id = item
            .get("asset_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let expected_revision = item
            .get("expected_metadata_revision")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let expected_version = match item.get("expected_version") {
            None => None,
            Some(value) => {
                Some(params::require_string(value, "expected_version", false)?.to_string())
            }
        };
        let mode = match item.get("mode") {
            None => MetadataUpdateMode::Merge,
            Some(Value::String(text)) => match text.as_str() {
                "merge" => MetadataUpdateMode::Merge,
                "fill_missing" => MetadataUpdateMode::FillMissing,
                _ => {
                    return Err(params::invalid_params("mode must be merge or fill_missing")
                        .with_detail("field", "mode")
                        .with_detail("reason", "invalid_value"));
                }
            },
            Some(_) => {
                return Err(params::invalid_params("mode must be a string")
                    .with_detail("field", "mode")
                    .with_detail("reason", "invalid_type"));
            }
        };
        let raw_patch = item.get("patch").cloned().unwrap_or(Value::Null);
        let patch = match item.get("patch") {
            None => Err(params::invalid_params("missing field `patch`")
                .with_detail("field", "patch")
                .with_detail("reason", "missing_field")),
            Some(raw_patch) => metadata::parse_patch(raw_patch).and_then(|patch| {
                metadata::check_self_relations(&patch, &asset_id).map(|()| patch)
            }),
        };
        let normalized_item = crate::approvals::normalized_update_item_value(
            &asset_id,
            expected_revision,
            expected_version.as_deref(),
            mode,
            &raw_patch,
        );
        items.push(UpdateMetadataPrep {
            asset_id,
            expected_revision,
            expected_version,
            mode,
            patch,
            normalized_item,
        });
    }
    Ok(UpdateMetadataParsed {
        dry_run,
        atomic,
        approval_id,
        approval_normalized,
        items,
    })
}

fn update_failed(
    item: &UpdateMetadataPrep,
    error: ApiError,
) -> metadata_commands::BatchItem<UpdateMetadataItemResult> {
    metadata_commands::BatchItem::failed(
        UpdateMetadataItemResult {
            asset_id: item.asset_id.clone(),
            ok: false,
            error: Some(error.clone()),
            applied: false,
            status: UpdateMetadataItemStatus::Failed,
            changed_fields: Vec::new(),
            skipped_fields: Vec::new(),
            metadata_revision: None,
            metadata: None,
        },
        error,
    )
}

#[allow(clippy::too_many_arguments)]
fn update_succeeded(
    item: &UpdateMetadataPrep,
    status: UpdateMetadataItemStatus,
    applied: bool,
    changed_fields: Vec<String>,
    skipped_fields: Vec<String>,
    metadata_revision: u64,
    metadata: MetadataView,
) -> metadata_commands::BatchItem<UpdateMetadataItemResult> {
    metadata_commands::BatchItem::ok(UpdateMetadataItemResult {
        asset_id: item.asset_id.clone(),
        ok: true,
        error: None,
        applied,
        status,
        changed_fields,
        skipped_fields,
        metadata_revision: Some(metadata_revision),
        metadata: Some(metadata),
    })
}

/// Drops the keys of every touched field that already has a value, so only
/// missing fields are written; returns the skipped field names in fixed
/// order.
fn restrict_to_missing(
    patch: &ParsedPatch,
    current: &MetadataFields,
) -> (ParsedPatch, Vec<String>) {
    let mut restricted = patch.clone();
    let mut skipped = Vec::new();
    for field in patch.touched_fields() {
        if !metadata::field_missing(current, field) {
            skipped.push(field.to_string());
            restricted = restricted.without_field(field);
        }
    }
    (restricted, skipped)
}

/// Checks that every relation added by the patch points at an asset that
/// exists and is not purged. A trashed target is allowed.
pub(crate) fn check_relation_targets(
    conn: &Connection,
    patch: &ParsedPatch,
) -> Result<Option<ApiError>, ApiError> {
    for relation in patch
        .relations_add
        .iter()
        .flatten()
        .chain(patch.relations_remove.iter().flatten())
    {
        let target = load_asset(conn, &relation.asset_id)?;
        let exists = target.is_some_and(|target| target.lifecycle != LifecycleState::Purged);
        if !exists {
            return Ok(Some(
                not_found_error().with_detail("target_asset_id", relation.asset_id.clone()),
            ));
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn process_update_metadata_item(
    conn: &Connection,
    auth: &AuthContext,
    item: &UpdateMetadataPrep,
    dry_run: bool,
    normalizer: Option<&TagNormalizer>,
    now_text: &str,
    request_id: &str,
    audit_command: &str,
    any_changed: &mut bool,
    approval: Option<&crate::approvals::ApprovalRow>,
    defer_restricted_approval: bool,
) -> Result<metadata_commands::BatchItem<UpdateMetadataItemResult>, ApiError> {
    // A malformed patch is reported before the asset is looked up, so a
    // caller sees the fixable problem instead of a resource error.
    let parsed = match &item.patch {
        Ok(parsed) => parsed,
        Err(error) => return Ok(update_failed(item, error.clone())),
    };
    let Some(normalizer) = normalizer else {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "tag normalizer unavailable",
        ));
    };
    let resolved = match metadata::resolve_patch(parsed, normalizer) {
        Ok(resolved) => resolved,
        Err(error) => return Ok(update_failed(item, error)),
    };
    let asset = match metadata_commands::load_active_asset(conn, auth, &item.asset_id)? {
        Ok(asset) => asset,
        Err(error) => return Ok(update_failed(item, error)),
    };
    if let Err(error) = metadata_commands::metadata_access_error(conn, auth, &asset, &[]) {
        return Ok(update_failed(item, error));
    }
    if asset.metadata_revision != item.expected_revision {
        return Ok(update_failed(
            item,
            metadata_commands::stale_revision_error_for_auth(conn, auth, &asset)?,
        ));
    }
    if let Some(expected_version) = &item.expected_version
        && expected_version != asset.current_version_id.as_deref().unwrap_or("")
    {
        return Ok(update_failed(
            item,
            stale_version_error(
                conn,
                &asset.asset_id,
                asset.current_version_id.as_deref().unwrap_or(""),
            ),
        ));
    }
    let (patch, skipped_fields) = if item.mode == MetadataUpdateMode::FillMissing {
        restrict_to_missing(&resolved, &asset.metadata)
    } else {
        (resolved.clone(), Vec::new())
    };
    // The policy guards the write attempt itself, even when the new value
    // would equal the old one.
    let touched: Vec<String> = patch
        .touched_fields()
        .iter()
        .map(|field| (*field).to_string())
        .collect();
    if let Err(error) = metadata_commands::metadata_access_error(conn, auth, &asset, &touched) {
        return Ok(update_failed(item, error));
    }
    if approval.is_none()
        && let Err(error) = field_policy::check_field_policies(conn, &touched, auth)
    {
        let mut error = error;
        if !defer_restricted_approval {
            let preview_fields: Vec<String> = match &item.patch {
                Ok(parsed) => parsed
                    .touched_fields()
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                Err(_) => touched.clone(),
            };
            let preview =
                crate::approvals::metadata_preview_snapshot(conn, &asset, &preview_fields)?;
            let normalized_params = json!({ "items": [item.normalized_item.clone()] });
            error = crate::approvals::attach_restricted_approval_tx(
                conn,
                auth,
                crate::approvals::ACTION_UPDATE_METADATA,
                &normalized_params,
                &preview,
                dry_run,
                now_text,
                request_id,
                error,
            )?;
        }
        return Ok(update_failed(item, error));
    }
    let applied = match metadata::apply_patch(&asset.metadata, &patch) {
        Ok(applied) => applied,
        Err(error) => return Ok(update_failed(item, error)),
    };
    // fill_missing never touches a non-missing value, so it cannot trip the
    // protection; merge mode can.
    if item.mode != MetadataUpdateMode::FillMissing
        && let Some(error) =
            metadata_commands::human_value_protection(conn, &asset, &applied.changed_fields, auth)?
    {
        return Ok(update_failed(item, error));
    }
    if let Some(error) = check_relation_targets(conn, &patch)? {
        return Ok(update_failed(item, error));
    }
    if applied.changes.is_empty() {
        let metadata = metadata_commands::load_metadata_view_for_auth(conn, auth, &asset)?;
        let status = if dry_run {
            UpdateMetadataItemStatus::WouldUnchanged
        } else {
            UpdateMetadataItemStatus::Unchanged
        };
        return Ok(update_succeeded(
            item,
            status,
            false,
            Vec::new(),
            skipped_fields,
            asset.metadata_revision,
            metadata,
        ));
    }
    let dry_metadata = if dry_run {
        Some(metadata_commands::load_metadata_view_for_auth(
            conn, auth, &asset,
        )?)
    } else {
        None
    };
    let source = auth.field_source(now_text, item.expected_version.as_deref());
    let resource = format!("asset:{}", item.asset_id);
    let mut audit_detail = json!({});
    if let Some(approval) = approval
        && let Some(object) = audit_detail.as_object_mut()
    {
        object.insert(
            "approval_id".to_string(),
            Value::String(approval.approval_id.clone()),
        );
    }
    let audit = auth.audit_record(
        now_text,
        request_id,
        audit_command,
        Some(&resource),
        "ok",
        None,
        audit_detail,
    );
    // Dry runs write inside the transaction so later items observe this
    // item's revision and values; the caller rolls the transaction back.
    let commit = metadata_commands::commit_metadata_change(
        conn,
        &metadata_commands::MetadataCommitRequest {
            asset: &asset,
            new_fields: &applied.fields,
            source: &source,
            audit: Some(audit),
            event_type: metadata_commands::EVENT_METADATA_UPDATED,
            event_extra: None,
            actor: Some(auth.event_actor()),
            now_text,
            explicit_tag_rewrite: true,
        },
    )?;
    if dry_run {
        let metadata = dry_metadata
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "dry run metadata unavailable"))?;
        return Ok(update_succeeded(
            item,
            UpdateMetadataItemStatus::WouldUpdate,
            false,
            commit.changed_fields,
            skipped_fields,
            asset.metadata_revision,
            metadata,
        ));
    }
    let mut updated = asset.clone();
    updated.metadata = applied.fields;
    updated.metadata_revision = commit.revision;
    updated.updated_at = now_text.to_string();
    let metadata = metadata_commands::load_metadata_view_for_auth(conn, auth, &updated)?;
    *any_changed = true;
    Ok(update_succeeded(
        item,
        UpdateMetadataItemStatus::Updated,
        true,
        commit.changed_fields,
        skipped_fields,
        commit.revision,
        metadata,
    ))
}

// ---------------------------------------------------------------------------
// assets.replace_content
// ---------------------------------------------------------------------------

pub(crate) fn replace_content(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match replace_content_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

struct ReplacePrecheck {
    current_version_id: String,
    current_version: VersionRow,
    context: crate::import::SourceContext,
}

enum ReplaceStaged {
    Png(blob::StagedBlob),
    Raw(blob::RawStagedBlob),
}

impl ReplaceStaged {
    fn sha256(&self) -> &str {
        match self {
            ReplaceStaged::Png(staged) => &staged.sha256,
            ReplaceStaged::Raw(staged) => &staged.sha256,
        }
    }

    fn size_bytes(&self) -> u64 {
        match self {
            ReplaceStaged::Png(staged) => staged.size_bytes,
            ReplaceStaged::Raw(staged) => staged.size_bytes,
        }
    }

    fn finalize(self) -> Result<PlacedBlob, ApiError> {
        match self {
            ReplaceStaged::Png(staged) => staged.finalize(),
            ReplaceStaged::Raw(staged) => staged.finalize(),
        }
    }
}

struct ReplaceFileInput {
    role: FileRole,
    ordinal: u32,
    name: String,
    mime: String,
    relative_path: Option<String>,
    technical_facts: TechnicalFacts,
    staged: ReplaceStaged,
}

struct PlacedReplaceFile {
    role: FileRole,
    ordinal: u32,
    name: String,
    mime: String,
    relative_path: Option<String>,
    technical_facts: TechnicalFacts,
    placed: PlacedBlob,
}

fn replace_content_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "assets.replace_content";
    let parsed = parse_replace_content(values)?;
    let dry_run = parsed.dry_run;
    let now = now_epoch();
    let now_text = now_rfc3339();

    // Short pre-check: idempotency replay and fast conflict reporting before
    // expensive file copies and decoding.
    let precheck: ReplacePrecheck = {
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        if !dry_run
            && let Some(key) = idempotency_key
            && let Some(replayed) = store::check_idempotency(
                &tx,
                &auth.idempotency_principal(),
                METHOD,
                key,
                &store::params_hash(values),
                now,
            )?
        {
            db::map_db("transaction commit", tx.commit())?;
            return Ok(replayed);
        }
        let asset = load_asset(&tx, &parsed.asset_id)?.ok_or_else(not_found_error)?;
        require_access_asset(&tx, auth, &asset)?;
        match asset.lifecycle {
            LifecycleState::Purged => return Err(not_found_error()),
            LifecycleState::Trashed => return Err(asset_not_active_error()),
            LifecycleState::Active => {}
        }
        let current_version_id = asset
            .current_version_id
            .clone()
            .ok_or_else(not_found_error)?;
        if current_version_id != parsed.expected_version {
            return Err(stale_version_error(
                &tx,
                &asset.asset_id,
                &current_version_id,
            ));
        }
        let current_version =
            load_version(&tx, &current_version_id)?.ok_or_else(not_found_error)?;
        let context = match (&parsed.root_id, &parsed.upload_id) {
            (Some(root_id), None) => {
                let Some(root) = crate::import_roots::find_root(&tx, root_id)? else {
                    return Err(not_found_error());
                };
                crate::import::SourceContext::root(root_id.clone(), root.path)
            }
            (None, Some(upload_id)) => {
                let resolved = crate::upload::resolve_for_use(
                    &tx,
                    state.library.root(),
                    upload_id,
                    auth,
                    now,
                    &now_text,
                )?;
                crate::import::SourceContext::upload(resolved)
            }
            _ => unreachable!("source selector was validated"),
        };
        let precheck = ReplacePrecheck {
            current_version_id,
            current_version,
            context,
        };
        db::map_db("transaction commit", tx.commit())?;
        precheck
    };

    let validated_files = crate::import::validate_file_specs(parsed.files.as_deref())?;
    let source_name = crate::import::basename_or_default(&parsed.source);
    let source_path = precheck.context.resolve(state, &parsed.source)?;
    precheck
        .context
        .verify_existing_file(&source_path, &parsed.source, FileRole::Primary, 0)?;
    let (primary_peek, primary_peek_sha, primary_peek_size) =
        media::read_source_bytes(&source_path)?;
    let primary_mime = crate::content::mime_for_path_and_bytes(&parsed.source, &primary_peek);
    let primary_is_png = primary_mime == "image/png";

    let mut replace_files: Vec<ReplaceFileInput> = Vec::with_capacity(1 + validated_files.len());
    let normalized_asset_class: AssetClass;
    let normalized_frame_map: FrameMapView;
    let normalized_sequences: Vec<SequenceView>;
    let normalized_default_sequence: Option<String>;
    let normalized_summary: FrameStructureSummary;
    let warnings: Vec<ImportWarning>;
    let mut content: Option<crate::content::ParsedContent> = None;

    if primary_is_png {
        let primary_staged =
            blob::stage_source_file(state.library.root(), &source_path, source_name.clone())?;
        check_upload_staged(
            &precheck.context,
            &parsed.source,
            &primary_staged,
            FileRole::Primary,
            0,
        )?;
        let primary_facts = primary_staged.technical_facts();
        replace_files.push(ReplaceFileInput {
            role: FileRole::Primary,
            ordinal: 0,
            name: source_name.clone(),
            mime: "image/png".to_string(),
            relative_path: None,
            technical_facts: primary_facts,
            staged: ReplaceStaged::Png(primary_staged),
        });
        for spec in validated_files {
            let path = precheck
                .context
                .resolve(state, &spec.source)
                .map_err(|error| {
                    crate::import::with_file_context(error, &spec.source, spec.role, spec.ordinal)
                })?;
            precheck
                .context
                .verify_existing_file(&path, &spec.source, spec.role, spec.ordinal)
                .map_err(|error| {
                    crate::import::with_file_context(error, &spec.source, spec.role, spec.ordinal)
                })?;
            let staged = blob::stage_source_file(state.library.root(), &path, spec.name.clone())
                .map_err(|error| {
                    crate::import::with_file_context(error, &spec.source, spec.role, spec.ordinal)
                })?;
            check_upload_staged(
                &precheck.context,
                &spec.source,
                &staged,
                spec.role,
                spec.ordinal,
            )?;
            let facts = staged.technical_facts();
            replace_files.push(ReplaceFileInput {
                role: spec.role,
                ordinal: spec.ordinal,
                name: spec.name.clone(),
                mime: "image/png".to_string(),
                relative_path: None,
                technical_facts: facts,
                staged: ReplaceStaged::Png(staged),
            });
        }
        let file_infos: Vec<frames::SourceFileInfo> = replace_files
            .iter()
            .map(|file| match &file.staged {
                ReplaceStaged::Png(staged) => frames::SourceFileInfo {
                    role: file.role,
                    ordinal: file.ordinal,
                    width: staged.decoded.width,
                    height: staged.decoded.height,
                },
                ReplaceStaged::Raw(_) => unreachable!("png package"),
            })
            .collect();
        let normalized: NormalizedFrameStructure = if parsed.reuse_frame_structure {
            let spec = frames::frame_structure_from_normalized(
                &precheck.current_version.frame_map,
                &precheck.current_version.sequences,
            )?;
            frames::normalize_frame_structure_with_files(&spec, &file_infos)?
        } else {
            let spec = parsed
                .frame_structure
                .clone()
                .unwrap_or(FrameStructureSpec {
                    mode: FrameStructureMode::Single,
                    grid: None,
                    empty_keys: None,
                    frames: None,
                    sequences: None,
                });
            frames::normalize_frame_structure_with_files(&spec, &file_infos)?
        };
        normalized_asset_class = normalized.asset_class;
        normalized_frame_map = normalized.frame_map;
        normalized_sequences = normalized.sequences;
        normalized_default_sequence = normalized.default_sequence;
        normalized_summary = normalized.summary;
        warnings = normalized.warnings;
    } else {
        if parsed.reuse_frame_structure {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "reuse_frame_structure is not applicable to non-PNG packages",
            )
            .with_detail("field", "reuse_frame_structure")
            .with_detail("reason", "frame_structure_not_applicable"));
        }
        if let Some(spec) = &parsed.frame_structure
            && spec.mode != FrameStructureMode::None
        {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "explicit frame_structure is not applicable to non-PNG packages",
            )
            .with_detail("field", "frame_structure")
            .with_detail("reason", "frame_structure_not_applicable"));
        }
        if 1 + validated_files.len() > crate::content::MAX_CONTENT_PACKAGE_FILES {
            return Err(crate::content::limit_error(
                "package_files",
                "file package exceeds the file count limit",
                crate::content::MAX_CONTENT_PACKAGE_FILES,
            ));
        }
        let source_delay = crate::fault::content_source_delay();
        if !source_delay.is_zero() {
            std::thread::sleep(source_delay);
        }
        let primary_staged = blob::stage_raw_bytes(
            state.library.root(),
            &primary_peek,
            source_name.clone(),
            primary_mime.clone(),
        )?;
        let primary_sha256 = primary_staged.sha256.clone();
        let primary_size_bytes = primary_staged.size_bytes;
        if primary_sha256 != primary_peek_sha || primary_size_bytes != primary_peek_size {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "staged source digest does not match read snapshot",
            ));
        }
        precheck.context.check_upload_content(
            &parsed.source,
            &primary_sha256,
            primary_size_bytes,
            FileRole::Primary,
            0,
        )?;
        let primary_relative = crate::content::normalize_reference(&parsed.source)
            .unwrap_or_else(|| parsed.source.clone());
        let model_package = crate::content::model::primary_indicates_model_package(
            &primary_relative,
            &primary_mime,
            &primary_peek,
        );
        let primary_facts = crate::content::neutral_facts(
            primary_mime.clone(),
            primary_size_bytes,
            primary_sha256.clone(),
        );
        let mut package_files: Vec<crate::content::PackageFile> =
            Vec::with_capacity(1 + validated_files.len());
        package_files.push(crate::content::PackageFile {
            role: FileRole::Primary,
            ordinal: 0,
            relative_path: primary_relative.clone(),
            name: source_name.clone(),
            mime: primary_mime.clone(),
            bytes: primary_peek,
            sha256: primary_sha256.clone(),
            size_bytes: primary_size_bytes,
            technical_facts: primary_facts.clone(),
            pixels: None,
        });
        let mut texture_budget = crate::content::model::TextureBudget::new();
        let mut extra_inputs = Vec::with_capacity(validated_files.len());
        for spec in validated_files {
            let path = precheck
                .context
                .resolve(state, &spec.source)
                .map_err(|error| {
                    crate::import::with_file_context(error, &spec.source, spec.role, spec.ordinal)
                })?;
            precheck
                .context
                .verify_existing_file(&path, &spec.source, spec.role, spec.ordinal)
                .map_err(|error| {
                    crate::import::with_file_context(error, &spec.source, spec.role, spec.ordinal)
                })?;
            let (bytes, _, _) = media::read_source_bytes(&path).map_err(|error| {
                crate::import::with_file_context(error, &spec.source, spec.role, spec.ordinal)
            })?;
            let source_delay = crate::fault::content_source_delay();
            if !source_delay.is_zero() {
                std::thread::sleep(source_delay);
            }
            let mime = crate::content::mime_for_path_and_bytes(&spec.source, &bytes);
            if mime == "image/png"
                && model_package
                && let Err(error) = texture_budget.reserve_png_bytes(&bytes)
            {
                return Err(crate::import::with_file_context(
                    error,
                    &spec.source,
                    spec.role,
                    spec.ordinal,
                ));
            }
            let staged = blob::stage_raw_bytes(
                state.library.root(),
                &bytes,
                spec.name.clone(),
                mime.clone(),
            )
            .map_err(|error| {
                crate::import::with_file_context(error, &spec.source, spec.role, spec.ordinal)
            })?;
            let sha256 = staged.sha256.clone();
            let size_bytes = staged.size_bytes;
            precheck.context.check_upload_content(
                &spec.source,
                &sha256,
                size_bytes,
                spec.role,
                spec.ordinal,
            )?;
            let pixels = if mime == "image/png" {
                Some(media::decode_png_bytes(&bytes).map_err(|error| {
                    crate::import::with_file_context(error, &spec.source, spec.role, spec.ordinal)
                })?)
            } else {
                None
            };
            let facts = match &pixels {
                Some(pixels) => pixels.image().technical_facts(sha256.clone(), size_bytes),
                None => crate::content::neutral_facts(mime.clone(), size_bytes, sha256.clone()),
            };
            let relative_path = crate::content::normalize_reference(&spec.source)
                .unwrap_or_else(|| spec.source.clone());
            package_files.push(crate::content::PackageFile {
                role: spec.role,
                ordinal: spec.ordinal,
                relative_path: relative_path.clone(),
                name: spec.name.clone(),
                mime: mime.clone(),
                bytes,
                sha256: sha256.clone(),
                size_bytes,
                technical_facts: facts.clone(),
                pixels,
            });
            extra_inputs.push(ReplaceFileInput {
                role: spec.role,
                ordinal: spec.ordinal,
                name: spec.name,
                mime,
                relative_path: Some(relative_path),
                technical_facts: facts,
                staged: ReplaceStaged::Raw(staged),
            });
        }
        let temp_dir = state.library.root().join("tmp").join("content");
        let parsed_content =
            crate::content::parse_package(&package_files[0], &package_files[1..], &temp_dir)?;
        normalized_asset_class = parsed_content.asset_class;
        normalized_frame_map = parsed_content.frame_map.clone();
        normalized_sequences = parsed_content.sequences.clone();
        normalized_default_sequence = parsed_content.default_sequence.clone();
        normalized_summary = parsed_content.frame_structure_summary.clone();
        warnings = parsed_content
            .warnings
            .iter()
            .map(|warning| ImportWarning {
                code: warning.code.clone(),
                message: warning.message.clone(),
                details: warning.details.clone(),
            })
            .collect();
        content = Some(parsed_content);
        replace_files.push(ReplaceFileInput {
            role: FileRole::Primary,
            ordinal: 0,
            name: source_name,
            mime: primary_mime,
            relative_path: Some(primary_relative),
            technical_facts: primary_facts,
            staged: ReplaceStaged::Raw(primary_staged),
        });
        replace_files.extend(extra_inputs);
    }

    if dry_run {
        let file_refs: Vec<FileRefView> = replace_files
            .iter()
            .map(|file| FileRefView {
                role: file.role,
                ordinal: file.ordinal,
                name: file.name.clone(),
                mime: file.mime.clone(),
                blob_sha256: file.staged.sha256().to_string(),
                size_bytes: file.staged.size_bytes(),
                relative_path: file.relative_path.clone(),
                technical_facts: Some(file.technical_facts.clone()),
            })
            .collect();
        let technical_facts = replace_files[0].technical_facts.clone();
        let plan = PlannedVersion {
            asset_class: normalized_asset_class,
            technical_facts,
            file_refs,
            frame_map: normalized_frame_map,
            sequences: normalized_sequences,
            frame_structure_summary: normalized_summary,
        };
        let result = ReplaceContentResult {
            asset_id: parsed.asset_id,
            dry_run: true,
            applied: false,
            previous_version_id: precheck.current_version_id.clone(),
            current_version_id: precheck.current_version_id,
            new_version_id: None,
            version: None,
            plan: Some(plan),
            warnings,
        };
        let value = serde_json::to_value(&result)
            .map_err(|error| db::internal_error("result encode", error))?;
        return Ok(value);
    }

    let mut placed_files: Vec<PlacedReplaceFile> = Vec::with_capacity(replace_files.len());
    for file in replace_files {
        let placed = file.staged.finalize()?;
        placed_files.push(PlacedReplaceFile {
            role: file.role,
            ordinal: file.ordinal,
            name: file.name,
            mime: file.mime,
            relative_path: file.relative_path,
            technical_facts: file.technical_facts,
            placed,
        });
    }

    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let asset = load_asset(&tx, &parsed.asset_id)?.ok_or_else(not_found_error)?;
    require_access_asset(&tx, auth, &asset)?;
    match asset.lifecycle {
        LifecycleState::Purged => return Err(not_found_error()),
        LifecycleState::Trashed => return Err(asset_not_active_error()),
        LifecycleState::Active => {}
    }
    let current_version_id = asset
        .current_version_id
        .clone()
        .ok_or_else(not_found_error)?;
    if current_version_id != parsed.expected_version {
        return Err(stale_version_error(
            &tx,
            &asset.asset_id,
            &current_version_id,
        ));
    }
    let upload_to_consume = if let Some(upload_id) = &parsed.upload_id {
        crate::upload::resolve_for_use(&tx, state.library.root(), upload_id, auth, now, &now_text)?;
        Some(upload_id.clone())
    } else {
        None
    };
    let next_version_number: i64 = db::map_db(
        "version number query",
        tx.query_row(
            "SELECT COALESCE(MAX(version_number), 0) + 1 FROM asset_versions WHERE asset_id = ?1",
            params![parsed.asset_id],
            |row| row.get(0),
        ),
    )?;
    let version_number = next_version_number.max(1) as u32;
    let version_id = uuid::Uuid::new_v4().to_string();
    let created_by = auth.actor_ref();
    let technical_facts = placed_files[0].technical_facts.clone();
    let file_refs: Vec<FileRefView> = placed_files
        .iter()
        .map(|file| FileRefView {
            role: file.role,
            ordinal: file.ordinal,
            name: file.name.clone(),
            mime: file.mime.clone(),
            blob_sha256: file.placed.sha256.clone(),
            size_bytes: file.placed.size_bytes,
            relative_path: file.relative_path.clone(),
            technical_facts: Some(file.technical_facts.clone()),
        })
        .collect();
    let primary_blob_sha256 = placed_files[0].placed.sha256.clone();
    insert_version_row(
        &tx,
        &version_id,
        &parsed.asset_id,
        version_number,
        VersionOrigin::ReplaceContent,
        &now_text,
        &created_by,
        &file_refs,
        &technical_facts,
        &normalized_frame_map,
        &normalized_sequences,
        normalized_default_sequence.as_deref(),
        &normalized_summary,
    )?;
    db::map_db(
        "asset current version update",
        tx.execute(
            "UPDATE assets
             SET asset_class = ?1, current_version_id = ?2, updated_at = ?3
             WHERE asset_id = ?4",
            params![
                asset_class_as_str(normalized_asset_class),
                version_id,
                now_text,
                parsed.asset_id
            ],
        ),
    )?;
    if let Some(upload_id) = &upload_to_consume {
        crate::upload::consume_in_tx(&tx, upload_id, None, &now_text)?;
    }
    // Invalidation reads the row as it is now so a revision it writes is
    // based on the new current version.
    let asset = load_asset(&tx, &parsed.asset_id)?.ok_or_else(not_found_error)?;
    metadata_commands::invalidate_on_version_change_tx(&tx, &asset, &version_id, &now_text)?;
    for file in &placed_files {
        ensure_blob_row(&tx, &file.placed.sha256, file.placed.size_bytes, &now_text)?;
    }
    // Old versions' content profiles/units are derived data and are cleaned
    // on content replacement; new content is stored with the new version.
    crate::content::delete_content_for_asset_except(&tx, &parsed.asset_id, &version_id)?;
    if let Some(parsed_content) = &content {
        crate::content::insert_parsed_content_tx(
            &tx,
            &version_id,
            &parsed.asset_id,
            parsed_content,
            &now_text,
        )?;
    }
    let version_view = VersionRow {
        version_id: version_id.clone(),
        asset_id: parsed.asset_id.clone(),
        version_number,
        origin: VersionOrigin::ReplaceContent,
        created_at: now_text.clone(),
        created_by,
        file_refs,
        technical_facts,
        frame_map: normalized_frame_map.clone(),
        sequences: normalized_sequences.clone(),
        default_sequence: normalized_default_sequence.clone(),
        summary: normalized_summary.clone(),
    }
    .view();
    let resource = format!("asset:{}", parsed.asset_id);
    let mut audit_detail = serde_json::Map::new();
    audit_detail.insert("previous_version_id".to_string(), json!(current_version_id));
    audit_detail.insert("version_id".to_string(), json!(version_id));
    audit_detail.insert("version_number".to_string(), json!(version_number));
    audit_detail.insert("blob_sha256".to_string(), json!(primary_blob_sha256));
    audit_detail.insert(
        "asset_class".to_string(),
        json!(asset_class_as_str(normalized_asset_class)),
    );
    if let Some(parsed_content) = &content {
        audit_detail.insert(
            "content_format".to_string(),
            json!(parsed_content.format_id),
        );
    }
    if parsed.reuse_frame_structure {
        audit_detail.insert("reused_frame_structure".to_string(), json!(true));
    }
    store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            Value::Object(audit_detail),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    crate::analysis::on_version_created_tx(&tx, &parsed.asset_id, &version_id, &now_text)?;
    store::insert_outbox(
        &tx,
        "derived.version_stats",
        &json!({ "asset_id": parsed.asset_id, "version_id": version_id }),
        &now_text,
    )
    .map_err(|error| db::internal_error("outbox insert", error))?;
    store::insert_outbox(
        &tx,
        "derived.preview",
        &json!({ "asset_id": parsed.asset_id, "version_id": version_id }),
        &now_text,
    )
    .map_err(|error| db::internal_error("outbox insert", error))?;
    store::insert_event(
        &tx,
        "asset.version_created",
        &now_text,
        &json!({
            "asset_id": parsed.asset_id,
            "version_id": version_id,
            "version_number": version_number,
            "origin": "replace_content",
            "actor": auth.event_actor(),
        }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
    store::bump_index_generation(&tx)?;

    let result = ReplaceContentResult {
        asset_id: parsed.asset_id.clone(),
        dry_run: false,
        applied: true,
        previous_version_id: current_version_id,
        current_version_id: version_id.clone(),
        new_version_id: Some(version_id),
        version: Some(version_view),
        plan: None,
        warnings,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    drop(placed_files);
    if let Some(upload_id) = &upload_to_consume {
        crate::upload::remove_upload_dir(state.library.root(), upload_id);
    }
    fault::trigger("response.after_commit_before_send");
    Ok(value)
}

fn check_upload_staged(
    context: &crate::import::SourceContext,
    source: &str,
    staged: &blob::StagedBlob,
    role: FileRole,
    ordinal: u32,
) -> Result<(), ApiError> {
    let Some((expected_sha, expected_size)) = context.expected_upload_file(source) else {
        return Ok(());
    };
    if expected_sha != staged.sha256 || expected_size != staged.size_bytes {
        return Err(crate::import::conflict_source_changed_with_role(
            source,
            Some(&staged.sha256),
            Some(staged.size_bytes),
            role,
            ordinal,
        ));
    }
    Ok(())
}

struct ParsedReplace {
    asset_id: String,
    expected_version: String,
    root_id: Option<String>,
    upload_id: Option<String>,
    source: String,
    files: Option<Vec<FileSpec>>,
    frame_structure: Option<FrameStructureSpec>,
    reuse_frame_structure: bool,
    dry_run: bool,
}

fn parse_replace_content(values: &Value) -> Result<ParsedReplace, ApiError> {
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "asset_id"
                | "expected_version"
                | "root_id"
                | "upload_id"
                | "source"
                | "files"
                | "frame_structure"
                | "reuse_frame_structure"
                | "dry_run"
        ) {
            return Err(params::unknown_field(key, "assets.replace_content params"));
        }
    }
    let required_string = |field: &str| -> Result<String, ApiError> {
        let value = object.get(field).ok_or_else(|| {
            params::invalid_params(format!("missing field `{field}`"))
                .with_detail("field", field)
                .with_detail("reason", "missing_field")
        })?;
        Ok(params::require_string(value, field, false)?.to_string())
    };
    let optional_string = |field: &str| -> Result<Option<String>, ApiError> {
        match object.get(field) {
            None => Ok(None),
            Some(value) => Ok(Some(
                params::require_string(value, field, false)?.to_string(),
            )),
        }
    };
    let asset_id = required_string("asset_id")?;
    let expected_version = required_string("expected_version")?;
    let root_id = optional_string("root_id")?;
    let upload_id = optional_string("upload_id")?;
    let (root_id, upload_id) = match (root_id, upload_id) {
        (Some(root_id), None) => (Some(root_id), None),
        (None, Some(upload_id)) => (None, Some(upload_id)),
        (Some(_), Some(_)) => {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "root_id and upload_id are mutually exclusive",
            )
            .with_detail("field", "upload_id")
            .with_detail("reason", "conflicting_source"));
        }
        (None, None) => {
            return Err(
                params::invalid_params("exactly one of root_id or upload_id is required")
                    .with_detail("field", "root_id")
                    .with_detail("reason", "missing_field"),
            );
        }
    };
    let source = required_string("source")?;
    let files = match object.get("files") {
        None => None,
        Some(raw) => Some(
            serde_json::from_value::<Vec<FileSpec>>(raw.clone())
                .map_err(params::map_serde_error)?,
        ),
    };
    let dry_run = params::optional_bool(object, "dry_run")?.unwrap_or(false);
    let frame_structure = match object.get("frame_structure") {
        None => None,
        Some(raw) => Some(
            serde_json::from_value::<FrameStructureSpec>(raw.clone())
                .map_err(params::map_serde_error)?,
        ),
    };
    let reuse_frame_structure =
        params::optional_bool(object, "reuse_frame_structure")?.unwrap_or(false);
    if reuse_frame_structure && frame_structure.is_some() {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "reuse_frame_structure and frame_structure are mutually exclusive",
        )
        .with_detail("field", "reuse_frame_structure")
        .with_detail("reason", "conflicting_frame_structure_options"));
    }
    Ok(ParsedReplace {
        asset_id,
        expected_version,
        root_id,
        upload_id,
        source,
        files,
        frame_structure,
        reuse_frame_structure,
        dry_run,
    })
}

// ---------------------------------------------------------------------------
// assets.trash / assets.restore
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleOp {
    Trash,
    Restore,
}

pub(crate) fn lifecycle_batch(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
    op: LifecycleOp,
) -> (Result<Value, ApiError>, bool) {
    match lifecycle_batch_inner(state, auth, values, idempotency_key, request_id, op) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

struct LifecyclePrep {
    asset_id: String,
    expected_version: Option<String>,
    placement: Result<Option<Placement>, ApiError>,
}

fn lifecycle_batch_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
    op: LifecycleOp,
) -> Result<Value, ApiError> {
    let method = match op {
        LifecycleOp::Trash => "assets.trash",
        LifecycleOp::Restore => "assets.restore",
    };
    let (dry_run, approval_id, items) = parse_lifecycle_params(values, method, op)?;
    if approval_id.is_some() {
        let _ = crate::approvals::expire_due(state)?;
    }
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);
    let is_data = matches!(auth, AuthContext::Session(_));
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if !dry_run
        && let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, method, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        return Ok(replayed);
    }

    let normalized_params = if op == LifecycleOp::Trash {
        crate::approvals::normalized_trash_command_params(values)?
    } else {
        json!({ "items": [] })
    };
    let need_simulation = op == LifecycleOp::Trash && (approval_id.is_some() || is_data);
    let simulation = if need_simulation {
        Some(simulate_trash_preps(&tx, &items)?)
    } else {
        None
    };
    let policy = if op == LifecycleOp::Trash && is_data {
        Some(crate::approvals::load_policy(&tx)?)
    } else {
        None
    };
    let mut approval_row = None;
    if let Some(approval_id) = &approval_id {
        let simulation = simulation
            .as_ref()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "trash simulation unavailable"))?;
        approval_row = Some(crate::approvals::resolve_retry_tx(
            &tx,
            auth,
            crate::approvals::ACTION_ASSETS_TRASH,
            approval_id,
            &normalized_params,
            Some(&simulation.preview_snapshot),
            now,
            &now_text,
        )?);
    }
    if op == LifecycleOp::Trash && is_data && !dry_run && approval_row.is_none() {
        let simulation = simulation
            .as_ref()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "trash simulation unavailable"))?;
        let policy = policy
            .as_ref()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "approval policy unavailable"))?;
        if simulation.planned_changes > policy.bulk_delete_threshold {
            let attachment = crate::approvals::try_create_or_reuse_tx(
                &tx,
                auth,
                crate::approvals::ACTION_ASSETS_TRASH,
                None,
                &normalized_params,
                &simulation.preview_snapshot,
                request_id,
                now,
                &now_text,
            );
            let digest = crate::approvals::preview_digest(
                crate::approvals::ACTION_ASSETS_TRASH,
                &simulation.preview_snapshot,
            )?;
            let mut error = ApiError::new(
                ErrorCode::OutOfScope,
                "approval is required for bulk deletion",
            )
            .with_detail("reason", "approval_required")
            .with_detail("policy", "bulk_delete_threshold")
            .with_detail("threshold", policy.bulk_delete_threshold)
            .with_detail("planned_changes", simulation.planned_changes)
            .with_detail("preview_digest", digest);
            attachment.augment_error(&mut error);
            db::map_db("transaction commit", tx.commit())?;
            drop(conn);
            return Err(error);
        }
    }

    let approval_id_text = approval_row.as_ref().map(|row| row.approval_id.as_str());
    let mut results = Vec::with_capacity(items.len());
    let mut success_count = 0u32;
    let mut failure_count = 0u32;
    let mut any_changed = false;
    for item in &items {
        let result = process_lifecycle_item(
            &tx,
            auth,
            item,
            op,
            dry_run,
            now,
            &now_text,
            request_id,
            &mut any_changed,
            approval_id_text,
        )?;
        if result.ok {
            success_count += 1;
        } else {
            failure_count += 1;
        }
        results.push(result);
    }
    let mut result = LifecycleBatchResult {
        dry_run,
        items: results,
        success_count,
        failure_count,
        status: batch_status(success_count, failure_count),
        approval_required: None,
        approval_action: None,
        policy: None,
        threshold: None,
        planned_changes: None,
        preview_digest: None,
    };
    if dry_run && op == LifecycleOp::Trash && is_data {
        let simulation = simulation
            .as_ref()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "trash simulation unavailable"))?;
        let policy = policy
            .as_ref()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "approval policy unavailable"))?;
        if simulation.planned_changes > policy.bulk_delete_threshold {
            result.approval_required = Some(true);
            result.approval_action = Some(crate::approvals::ACTION_ASSETS_TRASH.to_string());
            result.policy = Some("bulk_delete_threshold".to_string());
            result.threshold = Some(policy.bulk_delete_threshold);
            result.planned_changes = Some(simulation.planned_changes);
            result.preview_digest = Some(crate::approvals::preview_digest(
                crate::approvals::ACTION_ASSETS_TRASH,
                &simulation.preview_snapshot,
            )?);
        }
    }
    let value = serde_json::to_value(&result)
        .map_err(|error| db::internal_error("result encode", error))?;

    if !dry_run {
        if any_changed || idempotency_key.is_some() || approval_row.is_some() {
            if any_changed {
                store::bump_index_generation(&tx)?;
            }
            if let Some(row) = &approval_row {
                crate::approvals::consume_bound_retry_tx(
                    &tx,
                    row,
                    &value,
                    batch_status(success_count, failure_count),
                    success_count,
                    failure_count,
                    &now_text,
                    Some(&auth.event_actor()),
                )?;
            }
            if let Some(key) = idempotency_key {
                store::record_idempotency(
                    &tx,
                    &principal,
                    method,
                    key,
                    &hash,
                    &value,
                    &now_text,
                    now + IDEMPOTENCY_RETENTION_SECONDS as i64,
                )?;
            }
            fault::trigger("tx.after_authority_writes_before_commit");
            db::map_db("transaction commit", tx.commit())?;
            drop(conn);
            fault::trigger("response.after_commit_before_send");
        } else {
            drop(tx);
        }
    } else {
        drop(tx);
    }
    Ok(value)
}

fn simulate_trash_preps(
    conn: &Connection,
    items: &[LifecyclePrep],
) -> Result<crate::approvals::TrashSimulation, ApiError> {
    let tuples: Vec<(String, Option<String>, bool)> = items
        .iter()
        .map(|item| {
            (
                item.asset_id.clone(),
                item.expected_version.clone(),
                item.placement.is_ok(),
            )
        })
        .collect();
    crate::approvals::simulate_trash(conn, &tuples)
}

fn parse_lifecycle_params(
    values: &Value,
    method: &str,
    op: LifecycleOp,
) -> Result<(bool, Option<String>, Vec<LifecyclePrep>), ApiError> {
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    for key in object.keys() {
        if !matches!(key.as_str(), "dry_run" | "items" | "approval_id") {
            return Err(params::unknown_field(key, &format!("{method} params")));
        }
    }
    let dry_run = params::optional_bool(object, "dry_run")?.unwrap_or(false);
    let approval_id = match object.get("approval_id") {
        None => None,
        Some(_) if op == LifecycleOp::Restore => {
            return Err(
                params::invalid_params("approval_id is not allowed for assets.restore")
                    .with_detail("field", "approval_id")
                    .with_detail("reason", "field_not_allowed"),
            );
        }
        Some(value) => {
            let Some(text) = value.as_str() else {
                return Err(params::invalid_params("approval_id must be a string")
                    .with_detail("field", "approval_id")
                    .with_detail("reason", "invalid_type"));
            };
            if text.is_empty() {
                return Err(params::invalid_params("approval_id must not be empty")
                    .with_detail("field", "approval_id")
                    .with_detail("reason", "invalid_value"));
            }
            if dry_run {
                return Err(
                    params::invalid_params("approval_id is not allowed with dry_run")
                        .with_detail("field", "approval_id")
                        .with_detail("reason", "not_allowed_with_dry_run"),
                );
            }
            Some(text.to_string())
        }
    };
    let raw_items = validate_batch_items(
        values,
        &["dry_run", "items", "approval_id"],
        &format!("{method} params"),
    )?;
    let mut items = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        let Some(item) = raw.as_object() else {
            return Err(params::invalid_params("item must be an object")
                .with_detail("field", "items")
                .with_detail("reason", "invalid_type"));
        };
        for key in item.keys() {
            if !matches!(key.as_str(), "asset_id" | "expected_version" | "placement") {
                return Err(params::unknown_field(key, &format!("{method} item")));
            }
        }
        let asset_id_value = item.get("asset_id").ok_or_else(|| {
            params::invalid_params("missing field `asset_id`")
                .with_detail("field", "asset_id")
                .with_detail("reason", "missing_field")
        })?;
        let asset_id = params::require_string(asset_id_value, "asset_id", false)?.to_string();
        let expected_version = match item.get("expected_version") {
            None => None,
            Some(value) => {
                Some(params::require_string(value, "expected_version", false)?.to_string())
            }
        };
        let placement = match item.get("placement") {
            None => Ok(None),
            Some(_) if op == LifecycleOp::Trash => Err(params::invalid_params(
                "placement is not allowed for assets.trash",
            )
            .with_detail("field", "placement")
            .with_detail("reason", "field_not_allowed")),
            Some(raw_placement) => placement::parse_placement_value(raw_placement).map(Some),
        };
        items.push(LifecyclePrep {
            asset_id,
            expected_version,
            placement,
        });
    }
    Ok((dry_run, approval_id, items))
}

#[allow(clippy::too_many_arguments)]
fn process_lifecycle_item(
    conn: &Connection,
    auth: &AuthContext,
    item: &LifecyclePrep,
    op: LifecycleOp,
    dry_run: bool,
    now: i64,
    now_text: &str,
    request_id: &str,
    any_changed: &mut bool,
    approval_id: Option<&str>,
) -> Result<LifecycleItemResult, ApiError> {
    let failed = |error: ApiError| LifecycleItemResult {
        asset_id: item.asset_id.clone(),
        ok: false,
        error: Some(error),
        applied: false,
        changed: false,
        status: LifecycleItemStatus::Failed,
        lifecycle: None,
        purge_after: None,
        placement: None,
    };
    let placement_override = match &item.placement {
        Ok(placement) => placement.clone(),
        Err(error) => return Ok(failed(error.clone())),
    };
    let Some(asset) = load_asset(conn, &item.asset_id)? else {
        return Ok(failed(not_found_error()));
    };
    if let Err(error) = require_access_asset(conn, auth, &asset) {
        return Ok(failed(error));
    }
    if asset.lifecycle == LifecycleState::Purged {
        return Ok(failed(
            not_found_error().with_detail("reason", "asset_purged"),
        ));
    }
    if op == LifecycleOp::Restore
        && let Some(placement) = &placement_override
        && let Err(error) = require_access_placement(conn, auth, &placement.path)
    {
        return Ok(failed(error));
    }
    if let Some(expected_version) = &item.expected_version {
        let current = asset.current_version_id.as_deref().unwrap_or("");
        if expected_version != current {
            return Ok(failed(stale_version_error(conn, &asset.asset_id, current)));
        }
    }

    match op {
        LifecycleOp::Trash => {
            if asset.lifecycle == LifecycleState::Trashed {
                return Ok(LifecycleItemResult {
                    asset_id: item.asset_id.clone(),
                    ok: true,
                    error: None,
                    applied: false,
                    changed: false,
                    status: LifecycleItemStatus::Unchanged,
                    lifecycle: Some(asset.lifecycle_info()),
                    purge_after: asset.purge_after.clone(),
                    placement: None,
                });
            }
            let retention = crate::retention::retention_seconds(conn)?;
            let purge_epoch = now.saturating_add(retention as i64);
            let purge_after = format_epoch(purge_epoch);
            if dry_run {
                db::map_db(
                    "asset dry run trash update",
                    conn.execute(
                        "UPDATE assets
                         SET lifecycle = 'trashed', trashed_at = ?1, trashed_at_epoch = ?2,
                             purge_after = ?3, purge_after_epoch = ?4, updated_at = ?1
                         WHERE asset_id = ?5",
                        params![now_text, now, purge_after, purge_epoch, item.asset_id],
                    ),
                )?;
                return Ok(LifecycleItemResult {
                    asset_id: item.asset_id.clone(),
                    ok: true,
                    error: None,
                    applied: false,
                    changed: true,
                    status: LifecycleItemStatus::WouldTrash,
                    lifecycle: Some(asset.lifecycle_info()),
                    purge_after: Some(purge_after),
                    placement: None,
                });
            }
            db::map_db(
                "asset trash update",
                conn.execute(
                    "UPDATE assets
                     SET lifecycle = 'trashed', trashed_at = ?1, trashed_at_epoch = ?2,
                         purge_after = ?3, purge_after_epoch = ?4, updated_at = ?1
                     WHERE asset_id = ?5",
                    params![now_text, now, purge_after, purge_epoch, item.asset_id],
                ),
            )?;
            let resource = format!("asset:{}", item.asset_id);
            let mut audit_detail = json!({ "lifecycle": "trashed", "purge_after": purge_after });
            if let Some(approval_id) = approval_id
                && let Some(object) = audit_detail.as_object_mut()
            {
                object.insert(
                    "approval_id".to_string(),
                    Value::String(approval_id.to_string()),
                );
            }
            store::insert_audit(
                conn,
                &auth.audit_record(
                    now_text,
                    request_id,
                    "assets.trash",
                    Some(&resource),
                    "ok",
                    None,
                    audit_detail,
                ),
            )
            .map_err(|error| db::internal_error("audit insert", error))?;
            store::insert_outbox(
                conn,
                "derived.lifecycle_stats",
                &json!({ "asset_id": item.asset_id, "lifecycle": "trashed" }),
                now_text,
            )
            .map_err(|error| db::internal_error("outbox insert", error))?;
            store::insert_event(
                conn,
                "asset.trashed",
                now_text,
                &json!({
                    "asset_id": item.asset_id,
                    "trashed_at": now_text,
                    "purge_after": purge_after,
                    "actor": auth.event_actor(),
                }),
            )
            .map_err(|error| db::internal_error("event insert", error))?;
            *any_changed = true;
            Ok(LifecycleItemResult {
                asset_id: item.asset_id.clone(),
                ok: true,
                error: None,
                applied: true,
                changed: true,
                status: LifecycleItemStatus::Trashed,
                lifecycle: Some(LifecycleInfo {
                    status: LifecycleState::Trashed,
                    trashed_at: Some(now_text.to_string()),
                    purge_after: Some(purge_after.clone()),
                }),
                purge_after: Some(purge_after),
                placement: None,
            })
        }
        LifecycleOp::Restore => {
            let current_placement = Placement {
                path: asset.placement_path.clone(),
            };
            if asset.lifecycle == LifecycleState::Active {
                return Ok(LifecycleItemResult {
                    asset_id: item.asset_id.clone(),
                    ok: true,
                    error: None,
                    applied: false,
                    changed: false,
                    status: LifecycleItemStatus::Unchanged,
                    lifecycle: Some(asset.lifecycle_info()),
                    purge_after: None,
                    placement: Some(current_placement),
                });
            }
            let target_placement = placement_override.unwrap_or(current_placement);
            if !placement::is_root(&target_placement.path) {
                let owner = placement::find_active_placement_owner(
                    conn,
                    &target_placement.path,
                    Some(&asset.asset_id),
                )?;
                if let Some(owner) = owner {
                    return Ok(failed(placement::placement_conflict_error(
                        &owner,
                        &target_placement.path,
                    )));
                }
            }
            if dry_run {
                db::map_db(
                    "asset dry run restore update",
                    conn.execute(
                        "UPDATE assets
                         SET lifecycle = 'active', trashed_at = NULL, trashed_at_epoch = NULL,
                             purge_after = NULL, purge_after_epoch = NULL, placement_path = ?1,
                             updated_at = ?2
                         WHERE asset_id = ?3",
                        params![target_placement.path, now_text, item.asset_id],
                    ),
                )?;
                return Ok(LifecycleItemResult {
                    asset_id: item.asset_id.clone(),
                    ok: true,
                    error: None,
                    applied: false,
                    changed: true,
                    status: LifecycleItemStatus::WouldRestore,
                    lifecycle: Some(asset.lifecycle_info()),
                    purge_after: None,
                    placement: Some(target_placement),
                });
            }
            db::map_db(
                "asset restore update",
                conn.execute(
                    "UPDATE assets
                     SET lifecycle = 'active', trashed_at = NULL, trashed_at_epoch = NULL,
                         purge_after = NULL, purge_after_epoch = NULL, placement_path = ?1,
                         updated_at = ?2
                     WHERE asset_id = ?3",
                    params![target_placement.path, now_text, item.asset_id],
                ),
            )?;
            let resource = format!("asset:{}", item.asset_id);
            store::insert_audit(
                conn,
                &auth.audit_record(
                    now_text,
                    request_id,
                    "assets.restore",
                    Some(&resource),
                    "ok",
                    None,
                    json!({
                        "lifecycle": "active",
                        "placement": target_placement.path,
                    }),
                ),
            )
            .map_err(|error| db::internal_error("audit insert", error))?;
            store::insert_outbox(
                conn,
                "derived.metadata_stats",
                &json!({
                    "asset_id": item.asset_id,
                    "metadata_revision": asset.metadata_revision,
                }),
                now_text,
            )
            .map_err(|error| db::internal_error("outbox insert", error))?;
            if let Some(version_id) = &asset.current_version_id {
                store::insert_outbox(
                    conn,
                    "derived.version_stats",
                    &json!({ "asset_id": item.asset_id, "version_id": version_id }),
                    now_text,
                )
                .map_err(|error| db::internal_error("outbox insert", error))?;
                store::insert_outbox(
                    conn,
                    "derived.preview",
                    &json!({ "asset_id": item.asset_id, "version_id": version_id }),
                    now_text,
                )
                .map_err(|error| db::internal_error("outbox insert", error))?;
            }
            store::insert_event(
                conn,
                "asset.restored",
                now_text,
                &json!({ "asset_id": item.asset_id, "actor": auth.event_actor() }),
            )
            .map_err(|error| db::internal_error("event insert", error))?;
            *any_changed = true;
            Ok(LifecycleItemResult {
                asset_id: item.asset_id.clone(),
                ok: true,
                error: None,
                applied: true,
                changed: true,
                status: LifecycleItemStatus::Restored,
                lifecycle: Some(LifecycleInfo::active()),
                purge_after: None,
                placement: Some(target_placement),
            })
        }
    }
}

// ---------------------------------------------------------------------------
// content.read
// ---------------------------------------------------------------------------

pub(crate) fn content_read(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    match content_read_inner(state, auth, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn content_read_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> Result<Value, ApiError> {
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "asset_id" | "version_id" | "file_role" | "ordinal" | "offset" | "max_bytes"
        ) {
            return Err(params::unknown_field(key, "content.read params"));
        }
    }
    let asset_id_value = object.get("asset_id").ok_or_else(|| {
        params::invalid_params("missing field `asset_id`")
            .with_detail("field", "asset_id")
            .with_detail("reason", "missing_field")
    })?;
    let asset_id = params::require_string(asset_id_value, "asset_id", false)?.to_string();
    let version_id = match object.get("version_id") {
        None => None,
        Some(value) => Some(params::require_string(value, "version_id", false)?.to_string()),
    };
    let file_role = match object.get("file_role") {
        None => FileRole::Primary,
        Some(Value::String(text)) => parse_role(text).ok_or_else(|| {
            params::invalid_params("file_role is not a valid role")
                .with_detail("field", "file_role")
                .with_detail("reason", "invalid_value")
        })?,
        Some(_) => {
            return Err(params::invalid_params("file_role must be a string")
                .with_detail("field", "file_role")
                .with_detail("reason", "invalid_type"));
        }
    };
    let ordinal = match object.get("ordinal") {
        None => 0u32,
        Some(value) => match value.as_u64() {
            Some(raw) if raw <= u32::MAX as u64 => raw as u32,
            _ => {
                return Err(
                    params::invalid_params("ordinal must be a non-negative integer")
                        .with_detail("field", "ordinal")
                        .with_detail("reason", "invalid_type"),
                );
            }
        },
    };
    let offset = match object.get("offset") {
        None => 0u64,
        Some(value) => value.as_u64().ok_or_else(|| {
            params::invalid_params("offset must be a non-negative integer")
                .with_detail("field", "offset")
                .with_detail("reason", "invalid_type")
        })?,
    };
    let max_bytes = match object.get("max_bytes") {
        None => DEFAULT_CONTENT_READ_BYTES,
        Some(value) => {
            let Some(raw) = value.as_u64() else {
                return Err(
                    params::invalid_params("max_bytes must be a non-negative integer")
                        .with_detail("field", "max_bytes")
                        .with_detail("reason", "invalid_type"),
                );
            };
            if !(1..=MAX_CONTENT_READ_BYTES).contains(&raw) {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    format!("max_bytes must be between 1 and {MAX_CONTENT_READ_BYTES}"),
                )
                .with_detail("field", "max_bytes")
                .with_detail("reason", "out_of_range")
                .with_detail("max", MAX_CONTENT_READ_BYTES));
            }
            raw
        }
    };
    let _: ContentReadParams = params::deserialize(values)?;

    let (version_id, file_ref) = {
        let conn = state.db.lock();
        let Some(asset) = load_asset(&conn, &asset_id)? else {
            return Err(not_found_error());
        };
        if asset.lifecycle == LifecycleState::Purged {
            return Err(not_found_error());
        }
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
            return Err(not_found_error());
        }
        let selected_version = match version_id {
            Some(id) => id,
            None => asset
                .current_version_id
                .clone()
                .ok_or_else(not_found_error)?,
        };
        let Some(version) = load_version(&conn, &selected_version)? else {
            return Err(not_found_error());
        };
        if version.asset_id != asset.asset_id {
            return Err(not_found_error());
        }
        let Some(file_ref) = version
            .file_refs
            .iter()
            .find(|file_ref| file_ref.role == file_role && file_ref.ordinal == ordinal)
            .cloned()
        else {
            return Err(not_found_error());
        };
        (version.version_id, file_ref)
    };

    let total_size = file_ref.size_bytes;
    if offset > total_size {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "offset exceeds file size")
                .with_detail("field", "offset")
                .with_detail("reason", "out_of_range")
                .with_detail("max", total_size),
        );
    }
    let mut bytes = Vec::new();
    if offset < total_size {
        let path = blob::blob_path(state.library.root(), &file_ref.blob_sha256);
        let mut file = File::open(&path).map_err(|error| {
            crate::log::error(
                "content_blob_open_failed",
                &[("detail", Value::String(error.to_string()))],
            );
            ApiError::new(ErrorCode::Internal, "failed to read content")
        })?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|error| db::internal_error("content seek", error))?;
        let remaining = total_size - offset;
        let to_read = remaining.min(max_bytes);
        bytes.resize(to_read as usize, 0);
        file.read_exact(&mut bytes)
            .map_err(|error| db::internal_error("content read", error))?;
    }
    let bytes_returned = bytes.len() as u64;
    let truncated = offset + bytes_returned < total_size;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let result = ContentReadResult {
        asset_id,
        version_id,
        file_role,
        ordinal,
        name: file_ref.name,
        mime: file_ref.mime,
        sha256: file_ref.blob_sha256,
        total_size,
        offset,
        bytes_returned,
        truncated,
        encoding: "base64".to_string(),
        data_base64: encoded,
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

// ---------------------------------------------------------------------------
// Frame structure diff and assets.set_frame_structure
// ---------------------------------------------------------------------------

pub(crate) fn compute_frame_structure_diff(
    old_map: &FrameMapView,
    old_sequences: &[SequenceView],
    new_map: &FrameMapView,
    new_sequences: &[SequenceView],
) -> FrameStructureDiff {
    use std::collections::{BTreeMap, BTreeSet};
    let old_frames: BTreeMap<&str, &shiori_api::FrameView> = old_map
        .frames
        .iter()
        .map(|frame| (frame.key.as_str(), frame))
        .collect();
    let new_frames: BTreeMap<&str, &shiori_api::FrameView> = new_map
        .frames
        .iter()
        .map(|frame| (frame.key.as_str(), frame))
        .collect();
    let mut all_frame_keys: BTreeSet<&str> = BTreeSet::new();
    all_frame_keys.extend(old_frames.keys().copied());
    all_frame_keys.extend(new_frames.keys().copied());
    let mut frame_keys_added = Vec::new();
    let mut frame_keys_removed = Vec::new();
    let mut frames_changed = Vec::new();
    for key in &all_frame_keys {
        match (old_frames.get(key), new_frames.get(key)) {
            (None, Some(_)) => frame_keys_added.push((*key).to_string()),
            (Some(_), None) => frame_keys_removed.push((*key).to_string()),
            (Some(old), Some(new)) => {
                let mut fields = Vec::new();
                if old.source_file != new.source_file
                    || old.source_file_ordinal != new.source_file_ordinal
                {
                    fields.push("source_file".to_string());
                }
                if old.rect != new.rect {
                    fields.push("rect".to_string());
                }
                if old.empty != new.empty {
                    fields.push("empty".to_string());
                }
                if old.rotated != new.rotated {
                    fields.push("rotated".to_string());
                }
                if old.trim != new.trim {
                    fields.push("trim".to_string());
                }
                if old.source_size != new.source_size {
                    fields.push("source_size".to_string());
                }
                if old.pivot != new.pivot {
                    fields.push("pivot".to_string());
                }
                if !fields.is_empty() {
                    frames_changed.push(FrameStructureFrameChange {
                        frame_key: (*key).to_string(),
                        fields,
                    });
                }
            }
            (None, None) => {}
        }
    }
    let old_order: Vec<&str> = old_map
        .frames
        .iter()
        .map(|frame| frame.key.as_str())
        .filter(|key| new_frames.contains_key(key))
        .collect();
    let new_order: Vec<&str> = new_map
        .frames
        .iter()
        .map(|frame| frame.key.as_str())
        .filter(|key| old_frames.contains_key(key))
        .collect();
    let frames_reordered = old_order != new_order;

    let old_seqs: BTreeMap<&str, &SequenceView> = old_sequences
        .iter()
        .map(|sequence| (sequence.name.as_str(), sequence))
        .collect();
    let new_seqs: BTreeMap<&str, &SequenceView> = new_sequences
        .iter()
        .map(|sequence| (sequence.name.as_str(), sequence))
        .collect();
    let mut all_seq_names: BTreeSet<&str> = BTreeSet::new();
    all_seq_names.extend(old_seqs.keys().copied());
    all_seq_names.extend(new_seqs.keys().copied());
    let mut sequences_added = Vec::new();
    let mut sequences_removed = Vec::new();
    let mut sequences_changed = Vec::new();
    for name in &all_seq_names {
        match (old_seqs.get(name), new_seqs.get(name)) {
            (None, Some(_)) => sequences_added.push((*name).to_string()),
            (Some(_), None) => sequences_removed.push((*name).to_string()),
            (Some(old), Some(new)) => {
                let mut fields = Vec::new();
                if old.frames != new.frames {
                    fields.push("frames".to_string());
                }
                if old.fps != new.fps {
                    fields.push("fps".to_string());
                }
                if old.frame_durations_ms != new.frame_durations_ms {
                    fields.push("frame_durations_ms".to_string());
                }
                if old.loop_play != new.loop_play {
                    fields.push("loop".to_string());
                }
                if old.pivot != new.pivot {
                    fields.push("pivot".to_string());
                }
                if !fields.is_empty() {
                    sequences_changed.push(FrameStructureSequenceChange {
                        name: (*name).to_string(),
                        fields,
                    });
                }
            }
            (None, None) => {}
        }
    }
    let mode_changed = old_map.mode != new_map.mode;
    let grid_changed = old_map.grid != new_map.grid;
    let changed = mode_changed
        || grid_changed
        || !frame_keys_added.is_empty()
        || !frame_keys_removed.is_empty()
        || !frames_changed.is_empty()
        || frames_reordered
        || !sequences_added.is_empty()
        || !sequences_removed.is_empty()
        || !sequences_changed.is_empty();
    FrameStructureDiff {
        changed,
        mode_changed,
        grid_changed,
        frame_keys_added,
        frame_keys_removed,
        frames_changed,
        frames_reordered,
        sequences_added,
        sequences_removed,
        sequences_changed,
    }
}

pub(crate) fn version_file_infos(
    state: &CoreState,
    version: &VersionRow,
) -> Result<Vec<frames::SourceFileInfo>, ApiError> {
    let mut infos = Vec::with_capacity(version.file_refs.len());
    for file_ref in &version.file_refs {
        let (width, height) = if let Some(facts) = &file_ref.technical_facts {
            (facts.source_width, facts.source_height)
        } else if file_ref.role == FileRole::Primary && file_ref.ordinal == 0 {
            (
                version.technical_facts.source_width,
                version.technical_facts.source_height,
            )
        } else {
            let path = blob::blob_path(state.library.root(), &file_ref.blob_sha256);
            let decoded = media::decode_blob_png(&path)?;
            (decoded.width, decoded.height)
        };
        infos.push(frames::SourceFileInfo {
            role: file_ref.role,
            ordinal: file_ref.ordinal,
            width,
            height,
        });
    }
    Ok(infos)
}

pub(crate) fn set_frame_structure(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match set_frame_structure_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn set_frame_structure_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "assets.set_frame_structure";
    params::check_known_keys(
        values,
        &["asset_id", "expected_version", "frame_structure", "dry_run"],
        "set_frame_structure params",
    )?;
    let parsed: SetFrameStructureParams = params::deserialize(values)?;
    if parsed.asset_id.is_empty() {
        return Err(params::invalid_params("asset_id must not be empty")
            .with_detail("field", "asset_id")
            .with_detail("reason", "invalid_value"));
    }
    if parsed.expected_version.is_empty() {
        return Err(params::invalid_params("expected_version must not be empty")
            .with_detail("field", "expected_version")
            .with_detail("reason", "invalid_value"));
    }
    let dry_run = parsed.dry_run.unwrap_or(false);
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);

    let (current_version_id, current_version) = {
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        if !dry_run
            && let Some(key) = idempotency_key
            && let Some(replayed) =
                store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            db::map_db("transaction commit", tx.commit())?;
            return Ok(replayed);
        }
        let asset = load_asset(&tx, &parsed.asset_id)?;
        let Some(asset) = asset else {
            return Err(not_found_error());
        };
        require_access_asset(&tx, auth, &asset)?;
        match asset.lifecycle {
            LifecycleState::Purged => {
                return Err(not_found_error().with_detail("reason", "asset_purged"));
            }
            LifecycleState::Trashed => return Err(asset_not_active_error()),
            LifecycleState::Active => {}
        }
        let current_version_id = asset
            .current_version_id
            .clone()
            .ok_or_else(not_found_error)?;
        if current_version_id != parsed.expected_version {
            return Err(stale_version_error(
                &tx,
                &asset.asset_id,
                &current_version_id,
            ));
        }
        let version = load_version(&tx, &current_version_id)?.ok_or_else(not_found_error)?;
        db::map_db("transaction commit", tx.commit())?;
        (current_version_id, version)
    };

    let file_infos = version_file_infos(state, &current_version)?;
    let normalized =
        frames::normalize_frame_structure_with_files(&parsed.frame_structure, &file_infos)?;
    let diff = compute_frame_structure_diff(
        &current_version.frame_map,
        &current_version.sequences,
        &normalized.frame_map,
        &normalized.sequences,
    );
    let changed = diff.changed;

    if dry_run {
        let (status, plan) = if changed {
            (
                SetFrameStructureStatus::WouldUpdate,
                Some(PlannedVersion {
                    asset_class: normalized.asset_class,
                    technical_facts: current_version.technical_facts.clone(),
                    file_refs: current_version.file_refs.clone(),
                    frame_map: normalized.frame_map,
                    sequences: normalized.sequences,
                    frame_structure_summary: normalized.summary,
                }),
            )
        } else {
            (SetFrameStructureStatus::WouldUnchanged, None)
        };
        let result = SetFrameStructureResult {
            asset_id: parsed.asset_id,
            dry_run: true,
            applied: false,
            changed,
            status,
            previous_version_id: current_version_id.clone(),
            current_version_id,
            new_version_id: None,
            version: None,
            plan,
            diff,
            warnings: normalized.warnings,
        };
        return serde_json::to_value(&result)
            .map_err(|error| db::internal_error("result encode", error));
    }

    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let asset = load_asset(&tx, &parsed.asset_id)?;
    match &asset {
        None => return Err(not_found_error()),
        Some(asset) if asset.lifecycle == LifecycleState::Purged => {
            return Err(not_found_error().with_detail("reason", "asset_purged"));
        }
        Some(asset) if asset.lifecycle == LifecycleState::Trashed => {
            return Err(asset_not_active_error());
        }
        Some(_) => {}
    }
    let asset = asset.ok_or_else(not_found_error)?;
    let persisted_current = asset
        .current_version_id
        .clone()
        .ok_or_else(not_found_error)?;
    if persisted_current != parsed.expected_version {
        return Err(stale_version_error(
            &tx,
            &asset.asset_id,
            &persisted_current,
        ));
    }
    if !changed {
        let result = SetFrameStructureResult {
            asset_id: parsed.asset_id,
            dry_run: false,
            applied: false,
            changed: false,
            status: SetFrameStructureStatus::Unchanged,
            previous_version_id: persisted_current.clone(),
            current_version_id: persisted_current,
            new_version_id: None,
            version: None,
            plan: None,
            diff,
            warnings: normalized.warnings,
        };
        let value = serde_json::to_value(&result)
            .map_err(|error| db::internal_error("result encode", error))?;
        let mut wrote = false;
        if let Some(key) = idempotency_key {
            store::record_idempotency(
                &tx,
                &principal,
                METHOD,
                key,
                &hash,
                &value,
                &now_text,
                now + IDEMPOTENCY_RETENTION_SECONDS as i64,
            )?;
            wrote = true;
        }
        if wrote {
            fault::trigger("tx.after_authority_writes_before_commit");
            db::map_db("transaction commit", tx.commit())?;
        } else {
            drop(tx);
        }
        return Ok(value);
    }

    let next_version_number: i64 = db::map_db(
        "version number query",
        tx.query_row(
            "SELECT COALESCE(MAX(version_number), 0) + 1 FROM asset_versions WHERE asset_id = ?1",
            params![parsed.asset_id],
            |row| row.get(0),
        ),
    )?;
    let version_number = next_version_number.max(1) as u32;
    let version_id = uuid::Uuid::new_v4().to_string();
    let created_by = auth.actor_ref();
    let file_refs = current_version.file_refs.clone();
    let technical_facts = current_version.technical_facts.clone();
    insert_version_row(
        &tx,
        &version_id,
        &parsed.asset_id,
        version_number,
        VersionOrigin::StructureUpdate,
        &now_text,
        &created_by,
        &file_refs,
        &technical_facts,
        &normalized.frame_map,
        &normalized.sequences,
        normalized.default_sequence.as_deref(),
        &normalized.summary,
    )?;
    db::map_db(
        "asset current version update",
        tx.execute(
            "UPDATE assets
             SET asset_class = ?1, current_version_id = ?2, updated_at = ?3
             WHERE asset_id = ?4",
            params![
                asset_class_as_str(normalized.asset_class),
                version_id,
                now_text,
                parsed.asset_id
            ],
        ),
    )?;
    let asset = load_asset(&tx, &parsed.asset_id)?.ok_or_else(not_found_error)?;
    require_access_asset(&tx, auth, &asset)?;
    metadata_commands::invalidate_on_version_change_tx(&tx, &asset, &version_id, &now_text)?;
    let version_view = VersionRow {
        version_id: version_id.clone(),
        asset_id: parsed.asset_id.clone(),
        version_number,
        origin: VersionOrigin::StructureUpdate,
        created_at: now_text.clone(),
        created_by,
        file_refs,
        technical_facts,
        frame_map: normalized.frame_map.clone(),
        sequences: normalized.sequences.clone(),
        default_sequence: normalized.default_sequence.clone(),
        summary: normalized.summary.clone(),
    }
    .view();
    let resource = format!("asset:{}", parsed.asset_id);
    let diff_value =
        serde_json::to_value(&diff).map_err(|error| db::internal_error("diff encode", error))?;
    store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            json!({
                "previous_version_id": persisted_current,
                "version_id": version_id,
                "version_number": version_number,
                "slot_count": normalized.summary.slot_count,
                "empty_slot_count": normalized.summary.empty_slot_count,
                "playback_frame_count": normalized.summary.playback_frame_count,
                "asset_class": asset_class_as_str(normalized.asset_class),
                "diff": diff_value,
                "diff_changed": changed,
            }),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    crate::analysis::on_version_created_tx(&tx, &parsed.asset_id, &version_id, &now_text)?;
    store::insert_outbox(
        &tx,
        "derived.version_stats",
        &json!({ "asset_id": parsed.asset_id, "version_id": version_id }),
        &now_text,
    )
    .map_err(|error| db::internal_error("outbox insert", error))?;
    store::insert_outbox(
        &tx,
        "derived.preview",
        &json!({ "asset_id": parsed.asset_id, "version_id": version_id }),
        &now_text,
    )
    .map_err(|error| db::internal_error("outbox insert", error))?;
    store::insert_event(
        &tx,
        "asset.version_created",
        &now_text,
        &json!({
            "asset_id": parsed.asset_id,
            "version_id": version_id,
            "version_number": version_number,
            "origin": "structure_update",
            "actor": auth.event_actor(),
        }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
    store::bump_index_generation(&tx)?;
    let result = SetFrameStructureResult {
        asset_id: parsed.asset_id.clone(),
        dry_run: false,
        applied: true,
        changed: true,
        status: SetFrameStructureStatus::Updated,
        previous_version_id: persisted_current,
        current_version_id: version_id.clone(),
        new_version_id: Some(version_id),
        version: Some(version_view),
        plan: None,
        diff,
        warnings: normalized.warnings,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    fault::trigger("response.after_commit_before_send");
    Ok(value)
}

// ---------------------------------------------------------------------------
// assets.move
// ---------------------------------------------------------------------------

struct MovePrep {
    asset_id: String,
    expected_version: Option<String>,
    expected_placement: Option<Value>,
    placement: Option<Value>,
}

pub(crate) fn move_assets(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match move_assets_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn move_assets_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "assets.move";
    let raw_items = validate_batch_items(values, &["dry_run", "items"], "assets.move params")?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let dry_run = params::optional_bool(object, "dry_run")?.unwrap_or(false);
    let mut items = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        let Some(item) = raw.as_object() else {
            return Err(params::invalid_params("item must be an object")
                .with_detail("field", "items")
                .with_detail("reason", "invalid_type"));
        };
        for key in item.keys() {
            if !matches!(
                key.as_str(),
                "asset_id" | "expected_version" | "expected_placement" | "placement"
            ) {
                return Err(params::unknown_field(key, "assets.move item"));
            }
        }
        let Some(asset_value) = item.get("asset_id") else {
            return Err(params::invalid_params("missing field `asset_id`")
                .with_detail("field", "asset_id")
                .with_detail("reason", "missing_field"));
        };
        let asset_id = params::require_string(asset_value, "asset_id", false)?.to_string();
        let expected_version = match item.get("expected_version") {
            None => None,
            Some(value) => {
                Some(params::require_string(value, "expected_version", false)?.to_string())
            }
        };
        items.push(MovePrep {
            asset_id,
            expected_version,
            expected_placement: item.get("expected_placement").cloned(),
            placement: item.get("placement").cloned(),
        });
    }

    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if !dry_run
        && let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }

    let mut results = Vec::with_capacity(items.len());
    let mut success_count = 0u32;
    let mut failure_count = 0u32;
    let mut any_changed = false;
    for item in items {
        let failed = |error: ApiError| MoveAssetItemResult {
            asset_id: item.asset_id.clone(),
            ok: false,
            error: Some(error),
            applied: false,
            changed: false,
            status: MoveAssetItemStatus::Failed,
            placement: None,
        };
        let asset = load_asset(&tx, &item.asset_id)?;
        let Some(asset) = asset else {
            failure_count += 1;
            results.push(failed(not_found_error()));
            continue;
        };
        if let Err(error) = require_access_asset(&tx, auth, &asset) {
            failure_count += 1;
            results.push(failed(error));
            continue;
        }
        match asset.lifecycle {
            LifecycleState::Purged => {
                failure_count += 1;
                results.push(failed(
                    not_found_error().with_detail("reason", "asset_purged"),
                ));
                continue;
            }
            LifecycleState::Trashed => {
                failure_count += 1;
                results.push(failed(asset_not_active_error()));
                continue;
            }
            LifecycleState::Active => {}
        }
        if let Some(expected) = &item.expected_version {
            let current = asset.current_version_id.as_deref().unwrap_or("");
            if expected != current {
                failure_count += 1;
                results.push(failed(stale_version_error(&tx, &asset.asset_id, current)));
                continue;
            }
        }
        if let Some(raw_expected_placement) = &item.expected_placement {
            let expected = match placement::parse_placement_value(raw_expected_placement) {
                Ok(placement) => placement,
                Err(error) => {
                    failure_count += 1;
                    results.push(failed(error));
                    continue;
                }
            };
            if expected.path != asset.placement_path {
                let error = ApiError::new(ErrorCode::Conflict, "asset placement changed")
                    .with_detail("reason", "placement_changed")
                    .with_detail(
                        "current",
                        json!({
                            "asset_id": asset.asset_id,
                            "placement": { "path": asset.placement_path },
                        }),
                    );
                failure_count += 1;
                results.push(failed(error));
                continue;
            }
        }
        let Some(raw_target) = &item.placement else {
            failure_count += 1;
            results.push(failed(
                params::invalid_params("missing field `placement`")
                    .with_detail("field", "placement")
                    .with_detail("reason", "missing_field"),
            ));
            continue;
        };
        let target = match placement::parse_placement_value(raw_target) {
            Ok(placement) => placement,
            Err(error) => {
                failure_count += 1;
                results.push(failed(error));
                continue;
            }
        };
        if let Err(error) = require_access_placement(&tx, auth, &target.path) {
            failure_count += 1;
            results.push(failed(error));
            continue;
        }
        if !placement::is_root(&target.path)
            && let Some(owner) =
                placement::find_active_placement_owner(&tx, &target.path, Some(&asset.asset_id))?
        {
            failure_count += 1;
            results.push(failed(placement::placement_conflict_error(
                &owner,
                &target.path,
            )));
            continue;
        }
        if target.path == asset.placement_path {
            success_count += 1;
            results.push(MoveAssetItemResult {
                asset_id: item.asset_id.clone(),
                ok: true,
                error: None,
                applied: false,
                changed: false,
                status: if dry_run {
                    MoveAssetItemStatus::WouldUnchanged
                } else {
                    MoveAssetItemStatus::Unchanged
                },
                placement: Some(Placement {
                    path: asset.placement_path.clone(),
                }),
            });
            continue;
        }
        if dry_run {
            db::map_db(
                "asset dry run move update",
                tx.execute(
                    "UPDATE assets SET placement_path = ?1, updated_at = ?2 WHERE asset_id = ?3",
                    params![target.path, now_text, item.asset_id],
                ),
            )?;
            success_count += 1;
            results.push(MoveAssetItemResult {
                asset_id: item.asset_id.clone(),
                ok: true,
                error: None,
                applied: false,
                changed: true,
                status: MoveAssetItemStatus::WouldMove,
                placement: Some(target),
            });
            continue;
        }
        let previous_placement = Placement {
            path: asset.placement_path.clone(),
        };
        db::map_db(
            "asset move update",
            tx.execute(
                "UPDATE assets SET placement_path = ?1, updated_at = ?2 WHERE asset_id = ?3",
                params![target.path, now_text, item.asset_id],
            ),
        )?;
        let resource = format!("asset:{}", item.asset_id);
        store::insert_audit(
            &tx,
            &auth.audit_record(
                &now_text,
                request_id,
                METHOD,
                Some(&resource),
                "ok",
                None,
                json!({
                    "previous_placement": { "path": previous_placement.path },
                    "placement": { "path": target.path },
                }),
            ),
        )
        .map_err(|error| db::internal_error("audit insert", error))?;
        store::insert_outbox(
            &tx,
            "derived.metadata_stats",
            &json!({
                "asset_id": item.asset_id,
                "metadata_revision": asset.metadata_revision,
            }),
            &now_text,
        )
        .map_err(|error| db::internal_error("outbox insert", error))?;
        store::insert_event(
            &tx,
            "asset.moved",
            &now_text,
            &json!({
                "asset_id": item.asset_id,
                "previous_placement": { "path": previous_placement.path },
                "placement": { "path": target.path },
                "actor": auth.event_actor(),
            }),
        )
        .map_err(|error| db::internal_error("event insert", error))?;
        any_changed = true;
        success_count += 1;
        results.push(MoveAssetItemResult {
            asset_id: item.asset_id.clone(),
            ok: true,
            error: None,
            applied: true,
            changed: true,
            status: MoveAssetItemStatus::Moved,
            placement: Some(target),
        });
    }
    let result = MoveAssetsResult {
        dry_run,
        items: results,
        success_count,
        failure_count,
        status: batch_status(success_count, failure_count),
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| db::internal_error("result encode", error))?;
    if !dry_run {
        if any_changed || idempotency_key.is_some() {
            if any_changed {
                store::bump_index_generation(&tx)?;
            }
            if let Some(key) = idempotency_key {
                store::record_idempotency(
                    &tx,
                    &principal,
                    METHOD,
                    key,
                    &hash,
                    &value,
                    &now_text,
                    now + IDEMPOTENCY_RETENTION_SECONDS as i64,
                )?;
            }
            fault::trigger("tx.after_authority_writes_before_commit");
            db::map_db("transaction commit", tx.commit())?;
            drop(conn);
            fault::trigger("response.after_commit_before_send");
        } else {
            drop(tx);
        }
    } else {
        drop(tx);
    }
    Ok(value)
}

// ---------------------------------------------------------------------------
// assets.restore_version
// ---------------------------------------------------------------------------

pub(crate) fn restore_version(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match restore_version_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

pub(crate) fn asset_class_for_frame_map(frame_map: &FrameMapView) -> AssetClass {
    match frame_map.mode {
        FrameStructureMode::Single => AssetClass::StaticImage,
        FrameStructureMode::None => AssetClass::Opaque,
        _ => AssetClass::FrameSequence,
    }
}

/// Resolves the asset class of an immutable version. Frame mappings remain
/// authoritative for frame assets; non-frame versions use their content
/// profile when present and otherwise their primary file identity so restoring
/// or exporting a historical version does not collapse timed/document/bundle
/// versions into `opaque`.
pub(crate) fn asset_class_for_version(
    conn: &Connection,
    version: &VersionRow,
) -> Result<AssetClass, ApiError> {
    if version.frame_map.mode != FrameStructureMode::None {
        return Ok(asset_class_for_frame_map(&version.frame_map));
    }
    if let Some(stored) = crate::content::load_profile_view(conn, &version.version_id)?
        && let Some(class) = crate::content::asset_class_for_format_id(&stored.profile.format_id)
    {
        return Ok(class);
    }
    let class = version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .map(|file_ref| {
            crate::content::asset_class_for_file_ref(
                &file_ref.name,
                file_ref.relative_path.as_deref(),
                &file_ref.mime,
            )
        })
        .unwrap_or(AssetClass::Opaque);
    Ok(class)
}

fn restore_version_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "assets.restore_version";
    params::check_known_keys(
        values,
        &["asset_id", "expected_version", "version_id", "dry_run"],
        "restore_version params",
    )?;
    let parsed: RestoreVersionParams = params::deserialize(values)?;
    if parsed.asset_id.is_empty() {
        return Err(params::invalid_params("asset_id must not be empty")
            .with_detail("field", "asset_id")
            .with_detail("reason", "invalid_value"));
    }
    if parsed.expected_version.is_empty() {
        return Err(params::invalid_params("expected_version must not be empty")
            .with_detail("field", "expected_version")
            .with_detail("reason", "invalid_value"));
    }
    if parsed.version_id.is_empty() {
        return Err(params::invalid_params("version_id must not be empty")
            .with_detail("field", "version_id")
            .with_detail("reason", "invalid_value"));
    }
    let dry_run = parsed.dry_run.unwrap_or(false);
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);

    let (current_version_id, target_version, target_asset_class) = {
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        if !dry_run
            && let Some(key) = idempotency_key
            && let Some(replayed) =
                store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            db::map_db("transaction commit", tx.commit())?;
            return Ok(replayed);
        }
        let Some(asset) = load_asset(&tx, &parsed.asset_id)? else {
            return Err(not_found_error());
        };
        require_access_asset(&tx, auth, &asset)?;
        match asset.lifecycle {
            LifecycleState::Purged => {
                return Err(not_found_error().with_detail("reason", "asset_purged"));
            }
            LifecycleState::Trashed => return Err(asset_not_active_error()),
            LifecycleState::Active => {}
        }
        let current_version_id = asset
            .current_version_id
            .clone()
            .ok_or_else(not_found_error)?;
        if current_version_id != parsed.expected_version {
            return Err(stale_version_error(
                &tx,
                &asset.asset_id,
                &current_version_id,
            ));
        }
        let Some(target) = load_version(&tx, &parsed.version_id)? else {
            return Err(not_found_error());
        };
        if target.asset_id != asset.asset_id {
            return Err(not_found_error());
        }
        let target_asset_class = asset_class_for_version(&tx, &target)?;
        db::map_db("transaction commit", tx.commit())?;
        (current_version_id, target, target_asset_class)
    };
    let changed = current_version_id != target_version.version_id;

    if dry_run {
        let (status, plan) = if changed {
            (
                RestoreVersionStatus::WouldRestore,
                Some(PlannedVersion {
                    asset_class: target_asset_class,
                    technical_facts: target_version.technical_facts.clone(),
                    file_refs: target_version.file_refs.clone(),
                    frame_map: target_version.frame_map.clone(),
                    sequences: target_version.sequences.clone(),
                    frame_structure_summary: target_version.summary.clone(),
                }),
            )
        } else {
            (RestoreVersionStatus::WouldUnchanged, None)
        };
        let result = RestoreVersionResult {
            asset_id: parsed.asset_id,
            dry_run: true,
            applied: false,
            changed,
            status,
            previous_version_id: current_version_id.clone(),
            current_version_id,
            new_version_id: None,
            version: None,
            plan,
            restored_from_version_id: target_version.version_id,
            warnings: Vec::new(),
        };
        return serde_json::to_value(&result)
            .map_err(|error| db::internal_error("result encode", error));
    }

    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let asset = load_asset(&tx, &parsed.asset_id)?;
    match &asset {
        None => return Err(not_found_error()),
        Some(asset) if asset.lifecycle == LifecycleState::Purged => {
            return Err(not_found_error().with_detail("reason", "asset_purged"));
        }
        Some(asset) if asset.lifecycle == LifecycleState::Trashed => {
            return Err(asset_not_active_error());
        }
        Some(_) => {}
    }
    let asset = asset.ok_or_else(not_found_error)?;
    let persisted_current = asset
        .current_version_id
        .clone()
        .ok_or_else(not_found_error)?;
    if persisted_current != parsed.expected_version {
        return Err(stale_version_error(
            &tx,
            &asset.asset_id,
            &persisted_current,
        ));
    }
    let Some(target) = load_version(&tx, &parsed.version_id)? else {
        return Err(not_found_error());
    };
    if target.asset_id != asset.asset_id {
        return Err(not_found_error());
    }
    if persisted_current == target.version_id {
        let result = RestoreVersionResult {
            asset_id: parsed.asset_id,
            dry_run: false,
            applied: false,
            changed: false,
            status: RestoreVersionStatus::Unchanged,
            previous_version_id: persisted_current.clone(),
            current_version_id: persisted_current,
            new_version_id: None,
            version: None,
            plan: None,
            restored_from_version_id: target.version_id,
            warnings: Vec::new(),
        };
        let value = serde_json::to_value(&result)
            .map_err(|error| db::internal_error("result encode", error))?;
        let mut wrote = false;
        if let Some(key) = idempotency_key {
            store::record_idempotency(
                &tx,
                &principal,
                METHOD,
                key,
                &hash,
                &value,
                &now_text,
                now + IDEMPOTENCY_RETENTION_SECONDS as i64,
            )?;
            wrote = true;
        }
        if wrote {
            fault::trigger("tx.after_authority_writes_before_commit");
            db::map_db("transaction commit", tx.commit())?;
        } else {
            drop(tx);
        }
        return Ok(value);
    }

    let next_version_number: i64 = db::map_db(
        "version number query",
        tx.query_row(
            "SELECT COALESCE(MAX(version_number), 0) + 1 FROM asset_versions WHERE asset_id = ?1",
            params![parsed.asset_id],
            |row| row.get(0),
        ),
    )?;
    let version_number = next_version_number.max(1) as u32;
    let version_id = uuid::Uuid::new_v4().to_string();
    let created_by = auth.actor_ref();
    let asset_class = asset_class_for_version(&tx, &target)?;
    insert_version_row(
        &tx,
        &version_id,
        &parsed.asset_id,
        version_number,
        VersionOrigin::Restore,
        &now_text,
        &created_by,
        &target.file_refs,
        &target.technical_facts,
        &target.frame_map,
        &target.sequences,
        target.default_sequence.as_deref(),
        &target.summary,
    )?;
    for file_ref in &target.file_refs {
        ensure_blob_row(&tx, &file_ref.blob_sha256, file_ref.size_bytes, &now_text)?;
    }
    db::map_db(
        "asset current version update",
        tx.execute(
            "UPDATE assets
             SET asset_class = ?1, current_version_id = ?2, updated_at = ?3
             WHERE asset_id = ?4",
            params![
                asset_class_as_str(asset_class),
                version_id,
                now_text,
                parsed.asset_id
            ],
        ),
    )?;
    let asset = load_asset(&tx, &parsed.asset_id)?.ok_or_else(not_found_error)?;
    require_access_asset(&tx, auth, &asset)?;
    metadata_commands::invalidate_on_version_change_tx(&tx, &asset, &version_id, &now_text)?;
    let version_view = VersionRow {
        version_id: version_id.clone(),
        asset_id: parsed.asset_id.clone(),
        version_number,
        origin: VersionOrigin::Restore,
        created_at: now_text.clone(),
        created_by,
        file_refs: target.file_refs.clone(),
        technical_facts: target.technical_facts.clone(),
        frame_map: target.frame_map.clone(),
        sequences: target.sequences.clone(),
        default_sequence: target.default_sequence.clone(),
        summary: target.summary.clone(),
    }
    .view();
    let resource = format!("asset:{}", parsed.asset_id);
    store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            json!({
                "previous_version_id": persisted_current,
                "restored_from_version_id": target.version_id,
                "version_id": version_id,
                "version_number": version_number,
            }),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    crate::analysis::on_version_created_tx(&tx, &parsed.asset_id, &version_id, &now_text)?;
    store::insert_outbox(
        &tx,
        "derived.version_stats",
        &json!({ "asset_id": parsed.asset_id, "version_id": version_id }),
        &now_text,
    )
    .map_err(|error| db::internal_error("outbox insert", error))?;
    store::insert_outbox(
        &tx,
        "derived.preview",
        &json!({ "asset_id": parsed.asset_id, "version_id": version_id }),
        &now_text,
    )
    .map_err(|error| db::internal_error("outbox insert", error))?;
    store::insert_event(
        &tx,
        "asset.version_created",
        &now_text,
        &json!({
            "asset_id": parsed.asset_id,
            "version_id": version_id,
            "version_number": version_number,
            "origin": "restore",
            "restored_from_version_id": target.version_id,
            "actor": auth.event_actor(),
        }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
    store::bump_index_generation(&tx)?;
    let result = RestoreVersionResult {
        asset_id: parsed.asset_id.clone(),
        dry_run: false,
        applied: true,
        changed: true,
        status: RestoreVersionStatus::Restored,
        previous_version_id: persisted_current,
        current_version_id: version_id.clone(),
        new_version_id: Some(version_id),
        version: Some(version_view),
        plan: None,
        restored_from_version_id: target.version_id,
        warnings: Vec::new(),
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    fault::trigger("response.after_commit_before_send");
    Ok(value)
}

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
        .map_err(|error| db::internal_error("created_by encode", error))?;
    let facts_json = serde_json::to_string(technical_facts)
        .map_err(|error| db::internal_error("facts encode", error))?;
    let frame_map_json = serde_json::to_string(frame_map)
        .map_err(|error| db::internal_error("frame map encode", error))?;
    let sequences_json = serde_json::to_string(sequences)
        .map_err(|error| db::internal_error("sequences encode", error))?;
    let summary_json = serde_json::to_string(summary)
        .map_err(|error| db::internal_error("summary encode", error))?;
    db::map_db(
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
        let facts_json = match &file_ref.technical_facts {
            Some(facts) => Some(
                serde_json::to_string(facts)
                    .map_err(|error| db::internal_error("file facts encode", error))?,
            ),
            None => None,
        };
        db::map_db(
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
    db::map_db(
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
    crate::placement::validate_placement_path(placement_path, "placement.path")?;
    if let Some(owner) = crate::placement::find_active_placement_owner(conn, placement_path, None)?
    {
        return Err(crate::placement::placement_conflict_error(
            &owner,
            placement_path,
        ));
    }
    let created_by_json = serde_json::to_string(created_by)
        .map_err(|error| db::internal_error("created_by encode", error))?;
    let scenes_a = serde_json::to_string(&metadata.applicable_scenes)
        .map_err(|error| db::internal_error("scene encode", error))?;
    let scenes_b = serde_json::to_string(&metadata.avoid_scenes)
        .map_err(|error| db::internal_error("scene encode", error))?;
    let tags_json = serde_json::to_string(&metadata.tags)
        .map_err(|error| db::internal_error("tags encode", error))?;
    db::map_db(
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
        .map_err(|error| db::internal_error("field source encode", error))?;
    for field in metadata::METADATA_FIELD_ORDER {
        if metadata::field_value_json(metadata, field).is_some() {
            db::map_db(
                "import field source insert",
                conn.execute(
                    "INSERT INTO metadata_field_sources(asset_id, field, source_json)
                     VALUES (?1, ?2, ?3)",
                    params![asset_id, field, source_json],
                ),
            )?;
        }
    }
    let changes = metadata::initial_history_changes(metadata);
    let changes_json = serde_json::to_string(&changes)
        .map_err(|error| db::internal_error("history changes encode", error))?;
    db::map_db(
        "import history insert",
        conn.execute(
            "INSERT INTO metadata_history(asset_id, revision, at, source_json, changes_json)
             VALUES (?1, 1, ?2, ?3, ?4)",
            params![asset_id, now_text, source_json, changes_json],
        ),
    )?;
    crate::rights::seed_for_new_asset(conn, asset_id, now_text)?;
    store::insert_outbox(
        conn,
        "derived.version_stats",
        &json!({ "asset_id": asset_id, "version_id": version_id }),
        now_text,
    )
    .map_err(|error| db::internal_error("outbox insert", error))?;
    store::insert_outbox(
        conn,
        "derived.preview",
        &json!({ "asset_id": asset_id, "version_id": version_id }),
        now_text,
    )
    .map_err(|error| db::internal_error("outbox insert", error))?;
    let mut event = json!({ "asset_id": asset_id, "version_id": version_id });
    if let Some(actor) = actor {
        event["actor"] = actor.clone();
    }
    store::insert_event(conn, "asset.created", now_text, &event)
        .map_err(|error| db::internal_error("event insert", error))?;
    store::bump_index_generation(conn)?;
    Ok(())
}
