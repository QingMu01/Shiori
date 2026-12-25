//! Read-only retrieval: `assets.search` and `facets.list` (contract §8.14,
//! §8.15).
//!
//! Authoritative lifecycle/version/metadata rows are loaded first so trashed,
//! purged and superseded versions never enter the candidate set even when the
//! derived lexical index lags or is paused. The index is a rebuildable derived
//! projection; stale or missing rows fall back to the authoritative document
//! constructed on the fly.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::search_service::{MAX_MATCHED_TERMS, MAX_SERVICE_TERMS};
use base64::Engine as _;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use shiori_api::{
    AliasMatch, ApiError, AssetClass, DEFAULT_SEARCH_LIMIT, ErrorCode, FacetField, FacetValue,
    FacetValueType, FacetsListResult, FileRole, FrameStructureMode, FrameView, HitReason,
    HitReasonKind, InlinePreview, LifecycleState, MAX_SEARCH_LIMIT, MetadataFields,
    PreviewBackground, PreviewKind, PreviewManifest, PreviewRef, ProcessingState, ProcessingStatus,
    Rational, RetrievalCoverage, RetrievalInfo, RetrievalMode, RetrievalSearchService, RightsField,
    RightsReviewStatus, RightsStatus, SearchCard, SearchFacts, SearchFilters, SearchInterpretation,
    SearchParams, SearchResult, SearchResultLevel, SequenceView, SoftIntent, TaskKind,
    TimedHitBasis, TimedMatch, TimedTrackKind,
};

use crate::access::AccessScope;
use crate::analysis;
use crate::assets::{self, VersionRow};
use crate::auth::sha256_hex;
use crate::db;
use crate::derived::{self, DerivedFeatures};
use crate::params;
use crate::preview::{self, PreviewIdentityInput, PreviewInput};
use crate::processor;
use crate::rights;
use crate::state::CoreState;
use crate::store;
use crate::time::{now_epoch, now_rfc3339};

const SEARCH_CURSOR_VERSION: u32 = 2;
const RRF_K: f64 = 60.0;
const RERANK_WEIGHT: f64 = 0.05;
const VECTOR_MIN_SIMILARITY: f64 = 0.05;
const ROUTE_TOP_K_MIN: usize = 20;
const ROUTE_TOP_K_MAX: usize = 200;
const MAX_INLINE_PREVIEW_BASE64_BYTES: usize = 16 * 1024 * 1024;
const LOW_CONFIDENCE_SCORE: i64 = 500;
const LOW_CONFIDENCE_FUSED_SCORE: f64 = 0.025;
const LOW_CONFIDENCE_EVIDENCE_SCORE: f64 = 0.30;
const LOW_CONFIDENCE_VECTOR_SIMILARITY: f64 = 0.35;
const MISSING_FIELD_NAMES: &[&str] = &[
    "title",
    "summary",
    "description",
    "category",
    "series",
    "applicable_scenes",
    "avoid_scenes",
    "notes",
    "tags",
    "relations",
    "collections",
];
const FACET_FIELD_NAMES: &[&str] = &[
    "asset_class",
    "mime",
    "format_id",
    "format_subtype",
    "model_family",
    "model_action",
    "model_skin",
    "model_expression",
    "model_material",
    "model_motion_group",
    "frame_structure_mode",
    "transparent",
    "has_alpha_channel",
    "slot_count",
    "playback_frame_count",
    "fps",
    "loop",
    "tags",
    "series",
    "collection",
    "completeness",
    "rights_status",
    "rights_review_status",
    "rights_license_scope",
    "rights_responsible_party",
];
const DEFAULT_FACET_FIELDS: &[&str] = &[
    "asset_class",
    "mime",
    "frame_structure_mode",
    "transparent",
    "has_alpha_channel",
    "slot_count",
    "playback_frame_count",
    "fps",
    "loop",
    "tags",
    "series",
    "collection",
];
const COMPLETENESS_FIELD_ORDER: &[&str] = &[
    "title",
    "summary",
    "description",
    "category",
    "series",
    "applicable_scenes",
    "avoid_scenes",
    "notes",
    "tags",
    "relations",
    "collections",
];

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AliasGroup {
    canonical: String,
    aliases: Vec<String>,
}

impl AliasGroup {
    fn all_forms(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.canonical.as_str()).chain(self.aliases.iter().map(String::as_str))
    }

    fn matches_normalized(&self, needle: &str) -> bool {
        self.all_forms().any(|form| normalize_text(form) == needle)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LexicalDoc {
    filename: String,
    title: String,
    summary: String,
    description: String,
    tags: Vec<String>,
    aliases: Vec<String>,
    semantic_summary: String,
    semantic_description: String,
    semantic_tags: Vec<String>,
    semantic_scenes: Vec<String>,
    ocr: Vec<analysis::OcrTextEntry>,
    content: Vec<crate::content::ContentDocEntry>,
}

#[derive(Debug, Clone)]
pub(crate) struct TimedSearchFrame {
    pub(crate) track_id: String,
    pub(crate) frame_key: String,
    pub(crate) decode_index: u32,
    pub(crate) start_ms: u64,
    pub(crate) end_ms: u64,
    pub(crate) source_pts_ticks: i64,
    pub(crate) time_base: Rational,
    pub(crate) height: u32,
}

impl TimedSearchFrame {
    pub(crate) fn analysis_key(&self) -> String {
        analysis::timed_analysis_frame_key(&self.track_id, &self.frame_key)
    }
}

fn ocr_entry_key(entry: &analysis::OcrTextEntry) -> String {
    match entry.track_id.as_deref() {
        Some(track_id) => analysis::timed_analysis_frame_key(track_id, &entry.frame_key),
        None => entry.frame_key.clone(),
    }
}

fn public_frame_key(candidate: &Candidate, internal_key: &str) -> String {
    candidate
        .timed_frames
        .iter()
        .find(|frame| frame.analysis_key() == internal_key)
        .map(|frame| frame.frame_key.clone())
        .unwrap_or_else(|| internal_key.to_string())
}

#[derive(Debug, Clone)]
pub(crate) struct Candidate {
    pub(crate) asset_id: String,
    pub(crate) asset_class: AssetClass,
    pub(crate) metadata: MetadataFields,
    pub(crate) metadata_revision: u64,
    pub(crate) version: VersionRow,
    pub(crate) doc: LexicalDoc,
    pub(crate) search_index_state: ProcessingState,
    pub(crate) semantic: Option<analysis::SemanticEvidence>,
    pub(crate) derived: Option<DerivedFeatures>,
    pub(crate) text_vector: Option<Vec<f32>>,
    pub(crate) visual_vectors: Vec<(String, Vec<f32>)>,
    pub(crate) timed_frames: Vec<TimedSearchFrame>,
    pub(crate) placement_path: String,
    pub(crate) format_id: Option<String>,
    pub(crate) format_subtype: Option<String>,
    pub(crate) model_facts: Option<crate::content::ModelSearchFacts>,
    pub(crate) rights: rights::RightsState,
    /// `None` when the principal has unrestricted read access; restricted
    /// candidates record exactly which access fields are readable.
    pub(crate) readable_fields: Option<BTreeSet<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CompareSpaceOverride {
    pub(crate) identity: analysis::ProviderIdentity,
    pub(crate) space_id: String,
    pub(crate) head_generation: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SnapshotOverrides {
    pub(crate) text: Option<CompareSpaceOverride>,
    pub(crate) visual: Option<CompareSpaceOverride>,
}

#[derive(PartialEq)]
pub(crate) struct SearchProviders {
    pub(crate) text: Option<analysis::ProviderIdentity>,
    pub(crate) visual: Option<analysis::ProviderIdentity>,
    pub(crate) semantic: Option<analysis::ProviderIdentity>,
    pub(crate) ocr: Option<analysis::ProviderIdentity>,
    pub(crate) rerank: bool,
    pub(crate) text_space_id: Option<String>,
    pub(crate) visual_space_id: Option<String>,
    pub(crate) text_head_generation: Option<u32>,
    pub(crate) visual_head_generation: Option<u32>,
    pub(crate) semantic_space_id: Option<String>,
    pub(crate) semantic_head_generation: Option<u32>,
    pub(crate) ocr_space_id: Option<String>,
    pub(crate) ocr_head_generation: Option<u32>,
    pub(crate) text_explicit: bool,
    pub(crate) visual_explicit: bool,
    pub(crate) text_state: &'static str,
    pub(crate) visual_state: &'static str,
}

impl SearchProviders {
    pub(crate) fn load_with_overrides(
        conn: &Connection,
        overrides: Option<&SnapshotOverrides>,
    ) -> Result<Self, ApiError> {
        let text_view = analysis::effective_provider_view(conn, TaskKind::TextEmbedding)?;
        let visual_view = analysis::effective_provider_view(conn, TaskKind::VisualEmbedding)?;
        let semantic_view = analysis::effective_provider_view(conn, TaskKind::SemanticAnalysis)?;
        let ocr_view = analysis::effective_provider_view(conn, TaskKind::Ocr)?;
        let mut providers = Self {
            text: text_view.identity,
            visual: visual_view.identity,
            semantic: semantic_view.identity,
            ocr: ocr_view.identity,
            rerank: analysis::rerank_enabled(conn)?,
            text_space_id: text_view.space_id,
            visual_space_id: visual_view.space_id,
            text_head_generation: text_view.head_generation,
            visual_head_generation: visual_view.head_generation,
            semantic_space_id: semantic_view.space_id,
            semantic_head_generation: semantic_view.head_generation,
            ocr_space_id: ocr_view.space_id,
            ocr_head_generation: ocr_view.head_generation,
            text_explicit: false,
            visual_explicit: false,
            text_state: text_view.state,
            visual_state: visual_view.state,
        };
        if let Some(overrides) = overrides {
            if let Some(space) = &overrides.text {
                providers.text = Some(space.identity.clone());
                providers.text_space_id = Some(space.space_id.clone());
                providers.text_head_generation = space.head_generation;
                providers.text_explicit = true;
                providers.text_state = analysis::provider_identity_state(
                    conn,
                    TaskKind::TextEmbedding,
                    &space.identity,
                )?;
            }
            if let Some(space) = &overrides.visual {
                providers.visual = Some(space.identity.clone());
                providers.visual_space_id = Some(space.space_id.clone());
                providers.visual_head_generation = space.head_generation;
                providers.visual_explicit = true;
                providers.visual_state = analysis::provider_identity_state(
                    conn,
                    TaskKind::VisualEmbedding,
                    &space.identity,
                )?;
                providers.rerank =
                    analysis::identity_supports(conn, TaskKind::MultimodalRerank, &space.identity)?;
            }
        }
        Ok(providers)
    }
}

pub(crate) type ActiveRevision = (String, String, u64);

pub(crate) fn active_revisions(conn: &Connection) -> Result<Vec<ActiveRevision>, ApiError> {
    let mut statement = db::map_db(
        "active asset revisions prepare",
        conn.prepare(
            "SELECT asset_id, current_version_id, metadata_revision FROM assets
             WHERE lifecycle = 'active' AND current_version_id IS NOT NULL
             ORDER BY asset_id ASC",
        ),
    )?;
    let rows = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    db::map_db("active asset revisions query", rows)
}

pub(crate) struct Snapshot {
    pub(crate) candidates: Vec<Candidate>,
    pub(crate) aliases: Vec<AliasGroup>,
    pub(crate) normalizer: crate::metadata::TagNormalizer,
    pub(crate) derived_paused: bool,
    pub(crate) index_generation: u64,
    pub(crate) total_active: u64,
    pub(crate) lexical_indexed: u64,
    pub(crate) semantic_indexed: u64,
    pub(crate) semantic_partial: u64,
    pub(crate) derived_features_indexed: u64,
    pub(crate) text_vector_indexed: u64,
    pub(crate) visual_vector_indexed: u64,
    pub(crate) providers: SearchProviders,
    pub(crate) heads: Vec<analysis::IndexHeadRow>,
    pub(crate) revisions: Vec<ActiveRevision>,
    pub(crate) access_generation: u64,
    pub(crate) search_service: crate::search_service_core::SearchServiceConfig,
}

/// Checks the authority/head/alias state a snapshot was built from. Unrelated
/// derived generation bumps (for example preview caches) do not invalidate a
/// read-only search snapshot.
pub(crate) fn snapshot_state_matches(
    conn: &Connection,
    snapshot: &Snapshot,
    overrides: Option<&SnapshotOverrides>,
) -> Result<bool, ApiError> {
    Ok(snapshot.revisions == active_revisions(conn)?
        && snapshot.providers == SearchProviders::load_with_overrides(conn, overrides)?
        && snapshot.heads == analysis::list_index_heads(conn)?
        && snapshot.aliases == load_alias_groups(conn)?
        && snapshot.derived_paused == derived::derived_paused_conn(conn)?
        && snapshot.access_generation == store::access_generation(conn)?)
}

struct IndexedSearchDoc {
    version_id: String,
    metadata_revision: u64,
    doc: LexicalDoc,
    aliases_json: String,
    semantic_json: String,
    ocr_json: String,
    content_json: String,
}

fn canonical_json_opt(raw: &str) -> String {
    serde_json::from_str::<Value>(raw)
        .map(|value| store::canonical_json(&value))
        .unwrap_or_else(|_| raw.to_string())
}

fn canonical_list_json<T: serde::Serialize>(items: &[T]) -> String {
    serde_json::to_value(items)
        .map(|value| store::canonical_json(&value))
        .unwrap_or_else(|_| "[]".to_string())
}

fn load_alias_groups(conn: &Connection) -> Result<Vec<AliasGroup>, ApiError> {
    let mut statement = db::map_db(
        "controlled terms prepare",
        conn.prepare("SELECT canonical, aliases_json FROM controlled_terms ORDER BY canonical ASC"),
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = db::map_db("controlled terms query", rows)?;
    let mut groups = Vec::with_capacity(rows.len());
    for (canonical, aliases_json) in rows {
        let aliases: Vec<String> = serde_json::from_str(&aliases_json)
            .map_err(|error| db::internal_error("controlled terms decode", error))?;
        groups.push(AliasGroup { canonical, aliases });
    }
    Ok(groups)
}

fn collect_tag_aliases(tag: &str, groups: &[AliasGroup], output: &mut Vec<String>) {
    let normalized = normalize_text(tag);
    if normalized.is_empty() {
        return;
    }
    for group in groups {
        if group.matches_normalized(&normalized) {
            for form in group.all_forms() {
                let text = form.trim();
                if !text.is_empty() && normalize_text(text) != normalized {
                    output.push(text.to_string());
                }
            }
        }
    }
}

fn build_lexical_doc(
    filename: String,
    metadata: &MetadataFields,
    groups: &[AliasGroup],
) -> LexicalDoc {
    let mut aliases = Vec::new();
    for tag in &metadata.tags {
        collect_tag_aliases(tag, groups, &mut aliases);
    }
    let mut seen = HashSet::new();
    aliases.retain(|alias| seen.insert(normalize_text(alias)));
    LexicalDoc {
        filename,
        title: metadata.title.clone().unwrap_or_default(),
        summary: metadata.summary.clone().unwrap_or_default(),
        description: metadata.description.clone().unwrap_or_default(),
        tags: metadata.tags.clone(),
        aliases,
        semantic_summary: String::new(),
        semantic_description: String::new(),
        semantic_tags: Vec::new(),
        semantic_scenes: Vec::new(),
        ocr: Vec::new(),
        content: Vec::new(),
    }
}

fn apply_ocr_to_doc(mut doc: LexicalDoc, ocr: &[analysis::OcrTextEntry]) -> LexicalDoc {
    doc.ocr = ocr.to_vec();
    doc
}

fn ocr_doc_json(entries: &[analysis::OcrTextEntry]) -> Result<String, ApiError> {
    let payload: Vec<Value> = entries
        .iter()
        .map(|entry| {
            let mut object = json!({
                "frame_key": entry.frame_key,
                "region": entry.region,
                "text": entry.text,
            });
            if let Some(track_id) = &entry.track_id
                && let Some(target) = object.as_object_mut()
            {
                target.insert("track_id".to_string(), json!(track_id));
            }
            if let Some(confidence) = entry.confidence
                && let Some(target) = object.as_object_mut()
            {
                target.insert("confidence".to_string(), json!(confidence));
            }
            object
        })
        .collect();
    Ok(store::canonical_json(&Value::Array(payload)))
}

fn apply_semantic_to_doc(
    mut doc: LexicalDoc,
    semantic: Option<&analysis::SemanticEvidence>,
) -> LexicalDoc {
    if let Some(evidence) = semantic {
        let value = &evidence.suggestion;
        doc.semantic_summary = value
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        doc.semantic_description = value
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        doc.semantic_tags = value
            .get("tags")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        doc.semantic_scenes = value
            .get("applicable_scenes")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
    }
    doc
}

fn semantic_doc_json(semantic: Option<&analysis::SemanticEvidence>) -> Result<String, ApiError> {
    let Some(evidence) = semantic else {
        return Ok("{}".to_string());
    };
    let value = &evidence.suggestion;
    let payload = json!({
        "input_digest": evidence.input_digest,
        "provider_id": evidence.provider_id,
        "model": evidence.model,
        "model_version": evidence.model_version,
        "summary": value.get("summary").cloned().unwrap_or(Value::Null),
        "description": value.get("description").cloned().unwrap_or(Value::Null),
        "tags": value.get("tags").cloned().unwrap_or_else(|| json!([])),
        "applicable_scenes": value.get("applicable_scenes").cloned().unwrap_or_else(|| json!([])),
    });
    Ok(store::canonical_json(&payload))
}

fn load_candidate_derived(
    conn: &Connection,
    version_id: &str,
) -> Result<Option<DerivedFeatures>, ApiError> {
    let raw: Option<String> = db::map_db(
        "derived features lookup",
        conn.query_row(
            "SELECT manifest_json FROM derived_outputs
             WHERE version_id = ?1 AND output_kind = 'version_stats'
               AND processor_id = ?2 AND processor_version = ?3
               AND manifest_json IS NOT NULL
             ORDER BY generated_at DESC, cache_key DESC LIMIT 1",
            params![
                version_id,
                derived::PROCESSOR_ID,
                derived::PROCESSOR_VERSION
            ],
            |row| row.get(0),
        )
        .optional(),
    )?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let Ok(value) = serde_json::from_str::<Value>(&raw) else {
        return Ok(None);
    };
    let Some(derived) = value.get("derived") else {
        return Ok(None);
    };
    Ok(serde_json::from_value::<DerivedFeatures>(derived.clone()).ok())
}

pub(crate) fn load_current_vector(
    conn: &Connection,
    task_kind: &str,
    asset_id: &str,
    version_id: &str,
    frame_key: &str,
    input_digest: &str,
    identity: &(String, String, String),
) -> Result<Option<Vec<f32>>, ApiError> {
    let raw: Option<(i64, String)> = db::map_db(
        "analysis vector lookup",
        conn.query_row(
            "SELECT dimensions, vector_json FROM analysis_vectors
             WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3
               AND frame_key = ?4 AND input_digest = ?5
               AND provider_id = ?6 AND model = ?7 AND model_version = ?8
             ORDER BY created_at DESC LIMIT 1",
            params![
                task_kind,
                asset_id,
                version_id,
                frame_key,
                input_digest,
                identity.0,
                identity.1,
                identity.2
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional(),
    )?;
    let Some((dimensions, text)) = raw else {
        return Ok(None);
    };
    let Ok(vector) = serde_json::from_str::<Vec<f32>>(&text) else {
        return Ok(None);
    };
    if dimensions <= 0 || dimensions as usize != vector.len() || vector.is_empty() {
        return Ok(None);
    }
    if vector.iter().any(|value| !value.is_finite()) {
        return Ok(None);
    }
    Ok(Some(vector))
}

fn primary_filename(version: &VersionRow) -> String {
    version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .map(|file_ref| file_ref.name.clone())
        .unwrap_or_default()
}

#[allow(clippy::type_complexity)]
pub(crate) fn load_snapshot(conn: &Connection) -> Result<Snapshot, ApiError> {
    load_snapshot_with_overrides(conn, None)
}

#[allow(clippy::type_complexity)]
pub(crate) fn load_snapshot_with_overrides(
    conn: &Connection,
    overrides: Option<&SnapshotOverrides>,
) -> Result<Snapshot, ApiError> {
    let aliases = load_alias_groups(conn)?;
    let derived_paused = derived::derived_paused_conn(conn)?;
    let index_generation = store::index_generation(conn)?;
    let access_generation = store::access_generation(conn)?;
    let providers = SearchProviders::load_with_overrides(conn, overrides)?;
    let heads = analysis::list_index_heads(conn)?;
    let search_service = crate::search_service_core::read_config(conn)?;

    let index_rows: Vec<(
        String,
        String,
        i64,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
    )> = {
        let mut statement = db::map_db(
            "search documents prepare",
            conn.prepare(
                "SELECT asset_id, version_id, metadata_revision, filename, title, summary,
                        description, tags_json, aliases_json, semantic_json, ocr_json, content_json
                 FROM search_documents ORDER BY asset_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| {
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
                    row.get(11)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("search documents query", rows)?
    };
    let mut index_docs: HashMap<String, IndexedSearchDoc> =
        HashMap::with_capacity(index_rows.len());
    for (
        asset_id,
        version_id,
        metadata_revision,
        filename,
        title,
        summary,
        description,
        tags_json,
        aliases_json,
        semantic_json,
        ocr_json,
        content_json,
    ) in index_rows
    {
        let tags: Vec<String> = serde_json::from_str(&tags_json)
            .map_err(|error| db::internal_error("search tags decode", error))?;
        let doc_aliases: Vec<String> = serde_json::from_str(&aliases_json)
            .map_err(|error| db::internal_error("search aliases decode", error))?;
        let content_entries = crate::content::parse_content_doc_json(&content_json)?;
        index_docs.insert(
            asset_id,
            IndexedSearchDoc {
                version_id,
                metadata_revision: metadata_revision.max(0) as u64,
                doc: LexicalDoc {
                    filename,
                    title,
                    summary,
                    description,
                    tags,
                    aliases: doc_aliases,
                    semantic_summary: String::new(),
                    semantic_description: String::new(),
                    semantic_tags: Vec::new(),
                    semantic_scenes: Vec::new(),
                    ocr: Vec::new(),
                    content: content_entries,
                },
                aliases_json,
                semantic_json,
                ocr_json,
                content_json,
            },
        );
    }

    let revisions = active_revisions(conn)?;
    let mut candidates = Vec::with_capacity(revisions.len());
    let mut lexical_indexed = 0u64;
    let mut semantic_indexed = 0u64;
    let mut semantic_partial = 0u64;
    let mut derived_features_indexed = 0u64;
    let mut text_vector_indexed = 0u64;
    let mut visual_vector_indexed = 0u64;
    for (asset_id, _, _) in &revisions {
        let Some(asset) = assets::load_asset(conn, asset_id)? else {
            continue;
        };
        if asset.lifecycle != LifecycleState::Active {
            continue;
        }
        let Some(version_id) = asset.current_version_id.clone() else {
            continue;
        };
        let Some(version) = assets::load_version(conn, &version_id)? else {
            continue;
        };
        let filename = primary_filename(&version);
        let authoritative_doc = build_lexical_doc(filename, &asset.metadata, &aliases);
        let semantic = analysis::current_semantic_evidence(conn, asset_id, &version)?;
        if let Some(evidence) = &semantic {
            semantic_indexed += 1;
            if !evidence.coverage_complete {
                semantic_partial += 1;
            }
        }
        let ocr_entries = analysis::current_ocr_entries(conn, asset_id, &version)?;
        let expected_aliases_json = serde_json::to_string(&authoritative_doc.aliases)
            .map_err(|error| db::internal_error("search aliases encode", error))?;
        let expected_semantic_json = semantic_doc_json(semantic.as_ref())?;
        let expected_ocr_json = ocr_doc_json(&ocr_entries)?;
        let expected_content_json = crate::content::content_doc_json(conn, &version.version_id)?;
        let mut fresh_index = false;
        let base_doc = match index_docs.get(asset_id) {
            Some(indexed)
                if indexed.version_id == version.version_id
                    && indexed.metadata_revision == asset.metadata_revision
                    && indexed.doc.filename == authoritative_doc.filename
                    && indexed.doc.title == authoritative_doc.title
                    && indexed.doc.summary == authoritative_doc.summary
                    && indexed.doc.description == authoritative_doc.description
                    && indexed.doc.tags == authoritative_doc.tags
                    && canonical_json_opt(&indexed.aliases_json)
                        == canonical_json_opt(&expected_aliases_json)
                    && canonical_json_opt(&indexed.semantic_json)
                        == canonical_json_opt(&expected_semantic_json)
                    && canonical_json_opt(&indexed.ocr_json)
                        == canonical_json_opt(&expected_ocr_json)
                    && canonical_json_opt(&indexed.content_json)
                        == canonical_json_opt(&expected_content_json) =>
            {
                fresh_index = true;
                indexed.doc.clone()
            }
            _ => authoritative_doc.clone(),
        };
        let mut doc = apply_ocr_to_doc(
            apply_semantic_to_doc(base_doc, semantic.as_ref()),
            &ocr_entries,
        );
        if !fresh_index {
            doc.content = crate::content::parse_content_doc_json(&expected_content_json)?;
        }
        if fresh_index {
            lexical_indexed += 1;
        }
        let search_index_state = if fresh_index {
            ProcessingState::Ready
        } else if index_docs.contains_key(asset_id) || derived_paused {
            ProcessingState::Pending
        } else {
            ProcessingState::Missing
        };
        let rights_state = rights::load_state_or_unknown(conn, asset_id)?;
        let (format_id, format_subtype) = crate::content::search_format_identity(conn, &version)?;
        let model_facts = crate::content::load_model_search_facts(conn, &version.version_id)?;
        let derived_features = load_candidate_derived(conn, &version.version_id)?;
        if derived_features.is_some() {
            derived_features_indexed += 1;
        }
        let text_vector = if let Some(identity) = &providers.text {
            let digest = analysis::text_digest_for(conn, &asset, &version)?;
            load_current_vector(
                conn,
                "text_embedding",
                asset_id,
                &version.version_id,
                "",
                &digest,
                identity,
            )?
        } else {
            None
        };
        if text_vector.is_some() {
            text_vector_indexed += 1;
        }
        let mut visual_vectors = Vec::new();
        let mut timed_frames = Vec::new();
        if asset.asset_class == AssetClass::TimedMedia {
            let analysis_frames = analysis::applicable_timed_frames(conn, &version.version_id)?;
            let mut seen_keys = HashSet::new();
            for timed in &analysis_frames {
                let analysis_key = timed.analysis_key();
                if !seen_keys.insert(analysis_key) {
                    continue;
                }
                timed_frames.push(TimedSearchFrame {
                    track_id: timed.track.track_id.clone(),
                    frame_key: timed.frame.frame_key.clone(),
                    decode_index: timed.frame.decode_index,
                    start_ms: timed.start_ms,
                    end_ms: timed.end_ms,
                    source_pts_ticks: timed.frame.source_pts_ticks,
                    time_base: timed.track.time_base,
                    height: timed
                        .frame
                        .display_height
                        .or(timed.frame.height)
                        .unwrap_or(0),
                });
            }
            if let Some(identity) = &providers.visual {
                for timed in &analysis_frames {
                    let digest = analysis::timed_frame_digest_for(
                        &version.version_id,
                        &timed.track,
                        &timed.frame,
                        identity,
                    );
                    if let Some(vector) = load_current_vector(
                        conn,
                        "visual_embedding",
                        asset_id,
                        &version.version_id,
                        &timed.analysis_key(),
                        &digest,
                        identity,
                    )? {
                        visual_vectors.push((timed.analysis_key(), vector));
                    }
                }
                visual_vectors.dedup_by(|left, right| left.0 == right.0);
            }
        } else if let Some(identity) = &providers.visual {
            for frame in analysis::applicable_frames(&version) {
                let digest = analysis::visual_digest_for(&version, &frame, identity)?;
                if let Some(vector) = load_current_vector(
                    conn,
                    "visual_embedding",
                    asset_id,
                    &version.version_id,
                    &frame.key,
                    &digest,
                    identity,
                )? {
                    visual_vectors.push((frame.key.clone(), vector));
                }
            }
        }
        if !visual_vectors.is_empty() {
            visual_vector_indexed += 1;
        }
        candidates.push(Candidate {
            asset_id: asset_id.clone(),
            asset_class: asset.asset_class,
            placement_path: asset.placement_path.clone(),
            format_id,
            format_subtype,
            model_facts,
            metadata: asset.metadata,
            metadata_revision: asset.metadata_revision,
            version,
            doc,
            search_index_state,
            semantic,
            derived: derived_features,
            text_vector,
            visual_vectors,
            timed_frames,
            rights: rights_state,
            readable_fields: None,
        });
    }
    let total_active = candidates.len() as u64;
    let normalizer = crate::metadata::TagNormalizer::from_terms(
        aliases
            .iter()
            .map(|group| (group.canonical.as_str(), group.aliases.as_slice())),
    );
    Ok(Snapshot {
        candidates,
        aliases,
        normalizer,
        derived_paused,
        index_generation,
        total_active,
        lexical_indexed,
        semantic_indexed,
        semantic_partial,
        derived_features_indexed,
        text_vector_indexed,
        visual_vector_indexed,
        providers,
        heads,
        revisions,
        access_generation,
        search_service,
    })
}

/// Projects active current-version derived documents into the read-only
/// snapshot shape consumed by `shiori-search` (contract §8.68).
pub(crate) fn snapshot_documents_from_snapshot(
    snapshot: &Snapshot,
) -> Vec<crate::search_service::SnapshotDocument> {
    snapshot
        .candidates
        .iter()
        .map(|candidate| {
            let mut content = Vec::new();
            let mut ocr_content = Vec::new();
            for entry in &candidate.doc.content {
                if entry.text.is_empty() {
                    continue;
                }
                if entry.kind == "ocr_frame" {
                    ocr_content.push(entry.text.clone());
                } else {
                    content.push(entry.text.clone());
                }
            }
            crate::search_service::SnapshotDocument {
                asset_id: candidate.asset_id.clone(),
                version_id: candidate.version.version_id.clone(),
                filename: candidate.doc.filename.clone(),
                title: candidate.doc.title.clone(),
                summary: candidate.doc.summary.clone(),
                description: candidate.doc.description.clone(),
                tags: candidate.doc.tags.clone(),
                aliases: candidate.doc.aliases.clone(),
                semantic_summary: candidate.doc.semantic_summary.clone(),
                semantic_description: candidate.doc.semantic_description.clone(),
                semantic_tags: candidate.doc.semantic_tags.clone(),
                semantic_scenes: candidate.doc.semantic_scenes.clone(),
                ocr: candidate
                    .doc
                    .ocr
                    .iter()
                    .filter(|entry| !entry.text.is_empty())
                    .map(|entry| entry.text.clone())
                    .collect(),
                content,
                ocr_content,
            }
        })
        .collect()
}

/// Snapshots the candidate's readable scoring fields as a compact bitmask so
/// hidden metadata, derived suggestions, OCR and OCR-bearing content units do
/// not affect service scoring.
pub(crate) fn service_candidate_fields_mask(candidate: &Candidate) -> u32 {
    use crate::search_service::*;
    let Some(readable) = candidate.readable_fields.as_ref() else {
        return ALL_FIELDS_MASK;
    };
    let mut mask = FIELD_FILENAME | FIELD_CONTENT;
    let mut allow = |field: &str, bits: u32| {
        if readable.contains(field) {
            mask |= bits;
        }
    };
    allow("title", FIELD_TITLE);
    allow("summary", FIELD_SUMMARY);
    allow("description", FIELD_DESCRIPTION);
    allow("tags", FIELD_TAGS | FIELD_ALIASES);
    allow(
        "machine_suggestions",
        FIELD_SEMANTIC_SUMMARY
            | FIELD_SEMANTIC_DESCRIPTION
            | FIELD_SEMANTIC_TAGS
            | FIELD_SEMANTIC_SCENES,
    );
    allow("ocr", FIELD_OCR | FIELD_OCR_CONTENT);
    mask
}

// ---------------------------------------------------------------------------
// Independent read access applied to loaded snapshots
// ---------------------------------------------------------------------------

fn field_out_of_scope(field: &str) -> ApiError {
    ApiError::new(ErrorCode::OutOfScope, "field is not readable")
        .with_detail("field", field)
        .with_detail("reason", "field_out_of_scope")
}

/// Loads a snapshot from authority rows and filters it by the caller's read
/// scope. Hidden assets are removed before any route runs; hidden metadata,
/// derived suggestions and OCR are removed from documents and cards.
pub(crate) fn apply_access_to_snapshot(
    conn: &Connection,
    snapshot: &mut Snapshot,
    scope: &AccessScope,
) -> Result<(), ApiError> {
    snapshot.access_generation = store::access_generation(conn)?;
    if scope.is_unrestricted() {
        for candidate in &mut snapshot.candidates {
            candidate.readable_fields = None;
        }
        return Ok(());
    }
    let aliases = snapshot.aliases.clone();
    let mut kept = Vec::with_capacity(snapshot.candidates.len());
    let mut lexical_indexed = 0u64;
    let mut semantic_indexed = 0u64;
    let mut semantic_partial = 0u64;
    let mut derived_features_indexed = 0u64;
    let mut text_vector_indexed = 0u64;
    let mut visual_vector_indexed = 0u64;
    for mut candidate in snapshot.candidates.drain(..) {
        let asset_id = candidate.asset_id.clone();
        let placement = candidate.placement_path.clone();
        if !scope.can_read_asset(&asset_id, &placement) {
            continue;
        }
        let mut readable = BTreeSet::new();
        for name in crate::access::ACCESS_FIELD_NAMES {
            if scope.can_read_field(&asset_id, &placement, name) {
                readable.insert((*name).to_string());
            }
        }
        scope.filter_metadata_fields(conn, &asset_id, &placement, &mut candidate.metadata)?;
        let original_ocr = std::mem::take(&mut candidate.doc.ocr);
        let original_content = std::mem::take(&mut candidate.doc.content);
        let filename = candidate.doc.filename.clone();
        let mut doc = build_lexical_doc(filename, &candidate.metadata, &aliases);
        // Document/bundle content text is part of the readable resource, not
        // an optional metadata field; OCR frame units follow the `ocr` field
        // gate while subtitles and transcripts stay with the resource.
        doc.content = original_content;
        if !readable.contains("ocr") {
            doc.content.retain(|unit| unit.kind != "ocr_frame");
        }
        if readable.contains("machine_suggestions") {
            doc = apply_semantic_to_doc(doc, candidate.semantic.as_ref());
        } else {
            candidate.semantic = None;
        }
        if readable.contains("ocr") {
            doc = apply_ocr_to_doc(doc, &original_ocr);
        }
        candidate.doc = doc;
        let text_dependencies = [
            "title",
            "summary",
            "description",
            "category",
            "series",
            "applicable_scenes",
            "avoid_scenes",
            "notes",
            "tags",
            "ocr",
            "machine_suggestions",
        ];
        if text_dependencies
            .iter()
            .any(|field| !readable.contains(*field))
        {
            candidate.text_vector = None;
        }
        if candidate.search_index_state == ProcessingState::Ready {
            lexical_indexed += 1;
        }
        if candidate.semantic.is_some() {
            semantic_indexed += 1;
            if candidate
                .semantic
                .as_ref()
                .is_some_and(|evidence| !evidence.coverage_complete)
            {
                semantic_partial += 1;
            }
        }
        if candidate.derived.is_some() {
            derived_features_indexed += 1;
        }
        if candidate.text_vector.is_some() {
            text_vector_indexed += 1;
        }
        if !candidate.visual_vectors.is_empty() {
            visual_vector_indexed += 1;
        }
        candidate.readable_fields = Some(readable);
        kept.push(candidate);
    }
    snapshot.total_active = kept.len() as u64;
    snapshot.lexical_indexed = lexical_indexed;
    snapshot.semantic_indexed = semantic_indexed;
    snapshot.semantic_partial = semantic_partial;
    snapshot.derived_features_indexed = derived_features_indexed;
    snapshot.text_vector_indexed = text_vector_indexed;
    snapshot.visual_vector_indexed = visual_vector_indexed;
    snapshot.candidates = kept;
    Ok(())
}

/// Validates explicit field-scoped filters against the principal's read
/// scope before any retrieval route or provider call runs.
pub(crate) fn validate_search_filters_for_access(
    conn: &Connection,
    scope: &AccessScope,
    filters: &SearchFilters,
) -> Result<(), ApiError> {
    if scope.is_unrestricted() {
        return Ok(());
    }
    let require_field = |field: &str| -> Result<(), ApiError> {
        if scope.field_potentially_readable(field) {
            Ok(())
        } else {
            Err(field_out_of_scope(field))
        }
    };
    if let Some(fields) = &filters.missing_fields {
        for field in fields {
            require_field(field)?;
        }
    }
    if filters.tags.is_some() {
        require_field("tags")?;
    }
    if filters.series.is_some() {
        require_field("series")?;
    }
    if let Some(ids) = &filters.collection_ids {
        if !scope.field_potentially_readable("collections") {
            return Err(field_out_of_scope("collections"));
        }
        for collection_id in ids {
            if !scope.can_read_collection(collection_id) {
                return Err(
                    ApiError::new(ErrorCode::OutOfScope, "collection is not readable")
                        .with_detail("field", "collection_ids")
                        .with_detail("reason", "collection_out_of_scope")
                        .with_detail("collection_id", collection_id.clone()),
                );
            }
        }
    }
    if filters.rights_status.is_some() {
        require_field("valid_until")?;
    }
    if filters.rights_review_status.is_some() {
        require_field("review_status")?;
    }
    if filters.rights_license_scope.is_some() {
        require_field("license_scope")?;
    }
    if filters.rights_responsible_party.is_some() {
        require_field("responsible_party")?;
    }
    if let Some(fields) = &filters.rights_missing_fields {
        for field in fields {
            require_field(field)?;
        }
    }
    let _ = conn;
    Ok(())
}

// ---------------------------------------------------------------------------
// Filter validation and matching
// ---------------------------------------------------------------------------

fn parse_string_list(value: &Value, field: &str) -> Result<Vec<String>, ApiError> {
    let Some(items) = value.as_array() else {
        return Err(invalid(
            format!("{field} must be an array of strings"),
            field,
            "invalid_type",
        ));
    };
    let mut output = Vec::with_capacity(items.len());
    for item in items {
        let Some(text) = item.as_str() else {
            return Err(invalid(
                format!("{field} must be an array of strings"),
                field,
                "invalid_type",
            ));
        };
        output.push(text.to_string());
    }
    Ok(output)
}

fn parse_positive_u32(value: &Value, field: &str) -> Result<u32, ApiError> {
    let Some(number) = value.as_u64() else {
        return Err(invalid(
            format!("{field} must be a positive integer"),
            field,
            "invalid_type",
        ));
    };
    if number == 0 || number > u32::MAX as u64 {
        return Err(invalid(
            format!("{field} must be a positive integer"),
            field,
            "out_of_range",
        ));
    }
    Ok(number as u32)
}

fn parse_enum_string<T>(
    value: &Value,
    field: &str,
    parse: impl Fn(&str) -> Option<T>,
) -> Result<T, ApiError> {
    let Some(text) = value.as_str() else {
        return Err(invalid(
            format!("{field} must be a string"),
            field,
            "invalid_type",
        ));
    };
    parse(text).ok_or_else(|| invalid(format!("invalid value for {field}"), field, "invalid_value"))
}

fn parse_asset_class_text(text: &str) -> Option<AssetClass> {
    assets::parse_asset_class(text)
}

fn parse_mode_text(text: &str) -> Option<FrameStructureMode> {
    match text {
        "single" => Some(FrameStructureMode::Single),
        "grid" => Some(FrameStructureMode::Grid),
        "explicit" => Some(FrameStructureMode::Explicit),
        "files" => Some(FrameStructureMode::Files),
        _ => None,
    }
}

pub(crate) fn parse_filters(raw: &Value) -> Result<SearchFilters, ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid(
            "filters must be an object",
            "filters",
            "invalid_type",
        ));
    };
    let mut filters = SearchFilters::default();
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "asset_class"
                | "mime"
                | "format_id"
                | "format_subtype"
                | "model_family"
                | "model_action"
                | "model_skin"
                | "model_expression"
                | "model_material"
                | "model_motion_group"
                | "width"
                | "height"
                | "cell_size"
                | "transparent"
                | "has_alpha_channel"
                | "frame_structure_mode"
                | "slot_count"
                | "playback_frame_count"
                | "fps"
                | "loop"
                | "missing_fields"
                | "tags"
                | "collection_ids"
                | "series"
                | "rights_status"
                | "rights_review_status"
                | "rights_license_scope"
                | "rights_responsible_party"
                | "rights_missing_fields"
        ) {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                format!("unknown search filter field `{key}`"),
            )
            .with_detail("field", key.as_str())
            .with_detail("reason", "unknown_field"));
        }
    }
    if let Some(value) = object.get("asset_class") {
        filters.asset_class = Some(parse_enum_string(
            value,
            "asset_class",
            parse_asset_class_text,
        )?);
    }
    if let Some(value) = object.get("mime") {
        let Some(text) = value.as_str() else {
            return Err(invalid("mime must be a string", "mime", "invalid_type"));
        };
        if text.is_empty() {
            return Err(invalid("mime must not be empty", "mime", "invalid_value"));
        }
        filters.mime = Some(text.to_string());
    }
    for (key, slot) in [
        ("format_id", &mut filters.format_id),
        ("format_subtype", &mut filters.format_subtype),
        ("model_family", &mut filters.model_family),
        ("model_action", &mut filters.model_action),
        ("model_skin", &mut filters.model_skin),
        ("model_expression", &mut filters.model_expression),
        ("model_material", &mut filters.model_material),
        ("model_motion_group", &mut filters.model_motion_group),
    ] {
        if let Some(value) = object.get(key) {
            let Some(text) = value.as_str() else {
                return Err(invalid(
                    format!("{key} must be a string"),
                    key,
                    "invalid_type",
                ));
            };
            if text.is_empty() {
                return Err(invalid(
                    format!("{key} must not be empty"),
                    key,
                    "invalid_value",
                ));
            }
            *slot = Some(text.to_string());
        }
    }
    if let Some(value) = object.get("width") {
        filters.width = Some(parse_positive_u32(value, "width")?);
    }
    if let Some(value) = object.get("height") {
        filters.height = Some(parse_positive_u32(value, "height")?);
    }
    if let Some(value) = object.get("cell_size") {
        let Some(cell) = value.as_object() else {
            return Err(invalid(
                "cell_size must be an object",
                "cell_size",
                "invalid_type",
            ));
        };
        for key in cell.keys() {
            if !matches!(key.as_str(), "width" | "height") {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    format!("unknown field `{key}` in cell_size"),
                )
                .with_detail("field", format!("cell_size.{key}"))
                .with_detail("reason", "unknown_field"));
            }
        }
        let width_value = cell.get("width").ok_or_else(|| {
            invalid(
                "missing field `width` in cell_size",
                "cell_size.width",
                "missing_field",
            )
        })?;
        let height_value = cell.get("height").ok_or_else(|| {
            invalid(
                "missing field `height` in cell_size",
                "cell_size.height",
                "missing_field",
            )
        })?;
        let width = parse_positive_u32(width_value, "cell_size.width")?;
        let height = parse_positive_u32(height_value, "cell_size.height")?;
        filters.cell_size = Some(shiori_api::Size { width, height });
    }
    if let Some(value) = object.get("transparent") {
        let Some(flag) = value.as_bool() else {
            return Err(invalid(
                "transparent must be a boolean",
                "transparent",
                "invalid_type",
            ));
        };
        filters.transparent = Some(flag);
    }
    if let Some(value) = object.get("has_alpha_channel") {
        let Some(flag) = value.as_bool() else {
            return Err(invalid(
                "has_alpha_channel must be a boolean",
                "has_alpha_channel",
                "invalid_type",
            ));
        };
        filters.has_alpha_channel = Some(flag);
    }
    if let Some(value) = object.get("frame_structure_mode") {
        filters.frame_structure_mode = Some(parse_enum_string(
            value,
            "frame_structure_mode",
            parse_mode_text,
        )?);
    }
    if let Some(value) = object.get("slot_count") {
        filters.slot_count = Some(parse_positive_u32(value, "slot_count")?);
    }
    if let Some(value) = object.get("playback_frame_count") {
        filters.playback_frame_count = Some(parse_positive_u32(value, "playback_frame_count")?);
    }
    if let Some(value) = object.get("fps") {
        let Some(number) = value.as_f64() else {
            return Err(invalid("fps must be a number", "fps", "invalid_type"));
        };
        if !number.is_finite() || number <= 0.0 {
            return Err(invalid("fps must be greater than 0", "fps", "out_of_range"));
        }
        filters.fps = Some(number);
    }
    if let Some(value) = object.get("loop") {
        let Some(flag) = value.as_bool() else {
            return Err(invalid("loop must be a boolean", "loop", "invalid_type"));
        };
        filters.loop_play = Some(flag);
    }
    if let Some(value) = object.get("missing_fields") {
        let names = parse_string_list(value, "missing_fields")?;
        for name in &names {
            if !MISSING_FIELD_NAMES.contains(&name.as_str()) {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    format!("unknown missing_fields field `{name}`"),
                )
                .with_detail("field", "missing_fields")
                .with_detail("reason", "invalid_value")
                .with_detail("value", name.clone()));
            }
        }
        filters.missing_fields = Some(names);
    }
    if let Some(value) = object.get("tags") {
        filters.tags = Some(parse_string_list(value, "tags")?);
    }
    if let Some(value) = object.get("collection_ids") {
        let ids = parse_string_list(value, "collection_ids")?;
        if ids.is_empty() || ids.len() > 50 {
            return Err(invalid(
                "collection_ids must contain between 1 and 50 entries",
                "collection_ids",
                "out_of_range",
            ));
        }
        filters.collection_ids = Some(ids);
    }
    if let Some(value) = object.get("series") {
        let Some(text) = value.as_str() else {
            return Err(invalid("series must be a string", "series", "invalid_type"));
        };
        filters.series = Some(text.to_string());
    }
    if let Some(value) = object.get("rights_status") {
        let Some(text) = value.as_str() else {
            return Err(invalid(
                "rights_status must be a string",
                "rights_status",
                "invalid_type",
            ));
        };
        filters.rights_status = Some(match text {
            "valid" => RightsStatus::Valid,
            "expired" => RightsStatus::Expired,
            "unknown" => RightsStatus::Unknown,
            _ => {
                return Err(invalid(
                    "rights_status must be valid, expired or unknown",
                    "rights_status",
                    "invalid_value",
                ));
            }
        });
    }
    if let Some(value) = object.get("rights_review_status") {
        let Some(text) = value.as_str() else {
            return Err(invalid(
                "rights_review_status must be a string",
                "rights_review_status",
                "invalid_type",
            ));
        };
        filters.rights_review_status = Some(match text {
            "unknown" => RightsReviewStatus::Unknown,
            "unreviewed" => RightsReviewStatus::Unreviewed,
            "accepted" => RightsReviewStatus::Accepted,
            "rejected" => RightsReviewStatus::Rejected,
            _ => {
                return Err(invalid(
                    "rights_review_status must be unknown, unreviewed, accepted or rejected",
                    "rights_review_status",
                    "invalid_value",
                ));
            }
        });
    }
    for (key, slot) in [
        ("rights_license_scope", &mut filters.rights_license_scope),
        (
            "rights_responsible_party",
            &mut filters.rights_responsible_party,
        ),
    ] {
        if let Some(value) = object.get(key) {
            let Some(text) = value.as_str() else {
                return Err(invalid(
                    format!("{key} must be a string"),
                    key,
                    "invalid_type",
                ));
            };
            if text.trim().is_empty() {
                return Err(invalid(
                    format!("{key} must not be empty"),
                    key,
                    "invalid_value",
                ));
            }
            *slot = Some(text.to_string());
        }
    }
    if let Some(value) = object.get("rights_missing_fields") {
        let names = parse_string_list(value, "rights_missing_fields")?;
        for name in &names {
            if RightsField::parse_text(name).is_none() {
                return Err(invalid(
                    format!("unknown rights_missing_fields field `{name}`"),
                    "rights_missing_fields",
                    "invalid_value",
                )
                .with_detail("value", name.clone()));
            }
        }
        filters.rights_missing_fields = Some(names);
    }
    Ok(filters)
}

fn metadata_field_missing(metadata: &MetadataFields, field: &str) -> bool {
    crate::metadata::field_missing(metadata, field)
}

fn has_sequence_filters(filters: &SearchFilters) -> bool {
    filters.playback_frame_count.is_some() || filters.fps.is_some() || filters.loop_play.is_some()
}

fn match_sequence<'a>(
    sequences: &'a [SequenceView],
    filters: &SearchFilters,
) -> Option<&'a SequenceView> {
    sequences.iter().find(|sequence| {
        if let Some(expected) = filters.playback_frame_count
            && sequence.frames.len() as u32 != expected
        {
            return false;
        }
        if let Some(expected) = filters.fps
            && sequence.fps != Some(expected)
        {
            return false;
        }
        if let Some(expected) = filters.loop_play
            && sequence.loop_play != expected
        {
            return false;
        }
        true
    })
}

pub(crate) struct FilterOutcome {
    pub(crate) matched: bool,
    pub(crate) matched_sequence: Option<String>,
    pub(crate) reasons: Vec<HitReason>,
}

fn filter_reason(field: &str, detail: String) -> HitReason {
    HitReason {
        kind: HitReasonKind::Filter,
        field: field.to_string(),
        detail,
    }
}

pub(crate) fn evaluate_filters(
    candidate: &Candidate,
    filters: &SearchFilters,
    normalizer: &crate::metadata::TagNormalizer,
) -> FilterOutcome {
    let facts = &candidate.version.technical_facts;
    let summary = &candidate.version.summary;
    let is_frame_asset = candidate.version.frame_map.mode != FrameStructureMode::None;
    let mut reasons = Vec::new();

    if let Some(expected) = filters.asset_class {
        if candidate.asset_class != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "asset_class",
            format!("asset_class is {}", assets::asset_class_as_str(expected)),
        ));
    }
    if let Some(expected) = &filters.mime {
        if &facts.mime != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason("mime", format!("mime is {expected}")));
    }
    if let Some(expected) = &filters.format_id {
        if candidate.format_id.as_deref() != Some(expected.as_str()) {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "format_id",
            format!("format_id is {expected}"),
        ));
    }
    if let Some(expected) = &filters.format_subtype {
        if candidate.format_subtype.as_deref() != Some(expected.as_str()) {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "format_subtype",
            format!("format_subtype is {expected}"),
        ));
    }
    if let Some(expected) = &filters.model_family
        && !candidate
            .model_facts
            .as_ref()
            .is_some_and(|facts| &facts.family == expected)
    {
        return FilterOutcome {
            matched: false,
            matched_sequence: None,
            reasons,
        };
    }
    if let Some(expected) = &filters.model_family {
        reasons.push(filter_reason(
            "model_family",
            format!("model_family is {expected}"),
        ));
    }
    for (field, expected, facts_values) in [
        (
            "model_action",
            filters.model_action.as_ref(),
            candidate.model_facts.as_ref().map(|facts| &facts.actions),
        ),
        (
            "model_skin",
            filters.model_skin.as_ref(),
            candidate.model_facts.as_ref().map(|facts| &facts.skins),
        ),
        (
            "model_expression",
            filters.model_expression.as_ref(),
            candidate
                .model_facts
                .as_ref()
                .map(|facts| &facts.expressions),
        ),
        (
            "model_material",
            filters.model_material.as_ref(),
            candidate.model_facts.as_ref().map(|facts| &facts.materials),
        ),
        (
            "model_motion_group",
            filters.model_motion_group.as_ref(),
            candidate
                .model_facts
                .as_ref()
                .map(|facts| &facts.motion_groups),
        ),
    ] {
        let Some(expected) = expected else { continue };
        if !facts_values.is_some_and(|values| values.iter().any(|value| value == expected)) {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(field, format!("{field} is {expected}")));
    }
    if let Some(expected) = filters.width {
        if !is_frame_asset || facts.source_width != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "width",
            format!("source width is {expected}"),
        ));
    }
    if let Some(expected) = filters.height {
        if !is_frame_asset || facts.source_height != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "height",
            format!("source height is {expected}"),
        ));
    }
    if let Some(cell) = filters.cell_size {
        if !is_frame_asset
            || summary.cell_width != Some(cell.width)
            || summary.cell_height != Some(cell.height)
        {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "cell_size",
            format!("cell size is {}x{}", cell.width, cell.height),
        ));
    }
    if let Some(expected) = filters.transparent {
        if !is_frame_asset {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let has_transparency = facts.transparent_pixel_count > 0;
        if has_transparency != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let detail = if expected {
            format!(
                "contains {} transparent pixels",
                facts.transparent_pixel_count
            )
        } else {
            "has no transparent pixels".to_string()
        };
        reasons.push(filter_reason("transparent", detail));
    }
    if let Some(expected) = filters.has_alpha_channel {
        if !is_frame_asset || facts.has_alpha_channel != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "has_alpha_channel",
            format!("has_alpha_channel is {expected}"),
        ));
    }
    if let Some(expected) = filters.frame_structure_mode {
        if expected != FrameStructureMode::None && !is_frame_asset {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        if summary.mode != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let mode = match expected {
            FrameStructureMode::Single => "single",
            FrameStructureMode::Grid => "grid",
            FrameStructureMode::Explicit => "explicit",
            FrameStructureMode::Files => "files",
            FrameStructureMode::None => "none",
        };
        reasons.push(filter_reason(
            "frame_structure_mode",
            format!("frame structure mode is {mode}"),
        ));
    }
    if let Some(expected) = filters.slot_count {
        if !is_frame_asset || summary.slot_count != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "slot_count",
            format!("slot count is {expected}"),
        ));
    }
    let mut matched_sequence = None;
    if has_sequence_filters(filters) {
        let Some(sequence) = match_sequence(&candidate.version.sequences, filters) else {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        };
        matched_sequence = Some(sequence.name.clone());
        if let Some(expected) = filters.playback_frame_count {
            reasons.push(filter_reason(
                "playback_frame_count",
                format!("{} sequence has {expected} frames", sequence.name),
            ));
        }
        if let Some(expected) = filters.fps {
            reasons.push(filter_reason(
                "fps",
                format!("{} sequence has fps {expected}", sequence.name),
            ));
        }
        if let Some(expected) = filters.loop_play {
            reasons.push(filter_reason(
                "loop",
                format!("{} sequence loop is {expected}", sequence.name),
            ));
        }
    }
    if let Some(fields) = &filters.missing_fields {
        for field in fields {
            if !candidate_field_readable(candidate, field)
                || !metadata_field_missing(&candidate.metadata, field)
            {
                return FilterOutcome {
                    matched: false,
                    matched_sequence: None,
                    reasons,
                };
            }
        }
        if !fields.is_empty() {
            reasons.push(filter_reason(
                "missing_fields",
                format!("missing metadata fields: {}", fields.join(", ")),
            ));
        }
    }
    if let Some(tags) = &filters.tags {
        if !candidate_field_readable(candidate, "tags") {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let asset_tags: BTreeSet<String> = candidate
            .metadata
            .tags
            .iter()
            .map(|tag| normalizer.normalize(tag))
            .filter(|tag| !tag.is_empty())
            .collect();
        for tag in tags {
            let normalized = normalizer.normalize(tag);
            if !asset_tags.contains(&normalized) {
                return FilterOutcome {
                    matched: false,
                    matched_sequence: None,
                    reasons,
                };
            }
        }
        if !tags.is_empty() {
            let display: Vec<String> = tags.iter().map(|tag| normalizer.normalize(tag)).collect();
            reasons.push(filter_reason(
                "tags",
                format!("has tags: {}", display.join(", ")),
            ));
        }
    }
    if let Some(collection_ids) = &filters.collection_ids {
        if !candidate_field_readable(candidate, "collections") {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        for collection_id in collection_ids {
            if !candidate
                .metadata
                .collections
                .iter()
                .any(|id| id == collection_id)
            {
                return FilterOutcome {
                    matched: false,
                    matched_sequence: None,
                    reasons,
                };
            }
        }
        reasons.push(filter_reason(
            "collection_ids",
            format!("belongs to collections: {}", collection_ids.join(", ")),
        ));
    }
    if let Some(series) = &filters.series {
        if !candidate_field_readable(candidate, "series") {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let expected = series.trim();
        let actual = candidate
            .metadata
            .series
            .as_deref()
            .map(str::trim)
            .unwrap_or("");
        if actual.is_empty() || actual != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason("series", format!("series is {expected}")));
    }
    if let Some(expected) = filters.rights_status {
        if !candidate_field_readable(candidate, "valid_until") {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let actual = candidate.rights.status_at(now_epoch());
        if actual != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "rights_status",
            format!("rights status is {}", actual.as_str()),
        ));
    }
    if let Some(expected) = filters.rights_review_status {
        if !candidate_field_readable(candidate, "review_status") {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        if candidate.rights.review_status() != Some(expected) {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "rights_review_status",
            format!("rights review status is {}", expected.as_str()),
        ));
    }
    if let Some(expected) = &filters.rights_license_scope {
        if !candidate_field_readable(candidate, "license_scope") {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let actual = candidate.rights.field(RightsField::LicenseScope);
        if !actual.known || actual.value.as_deref() != Some(expected.as_str()) {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "rights_license_scope",
            format!("license scope is {expected}"),
        ));
    }
    if let Some(expected) = &filters.rights_responsible_party {
        if !candidate_field_readable(candidate, "responsible_party") {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let actual = candidate.rights.field(RightsField::ResponsibleParty);
        if !actual.known || actual.value.as_deref() != Some(expected.as_str()) {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "rights_responsible_party",
            format!("responsible party is {expected}"),
        ));
    }
    if let Some(fields) = &filters.rights_missing_fields {
        for field_name in fields {
            let Some(field) = RightsField::parse_text(field_name) else {
                return FilterOutcome {
                    matched: false,
                    matched_sequence: None,
                    reasons,
                };
            };
            if !candidate_field_readable(candidate, field.as_str())
                || candidate.rights.field(field).known
            {
                return FilterOutcome {
                    matched: false,
                    matched_sequence: None,
                    reasons,
                };
            }
        }
        if !fields.is_empty() {
            reasons.push(filter_reason(
                "rights_missing_fields",
                format!("rights fields unknown: {}", fields.join(", ")),
            ));
        }
    }
    FilterOutcome {
        matched: true,
        matched_sequence,
        reasons,
    }
}

fn candidate_field_readable(candidate: &Candidate, field: &str) -> bool {
    candidate
        .readable_fields
        .as_ref()
        .is_none_or(|set| set.contains(field))
}

// ---------------------------------------------------------------------------
// Lexical matching
// ---------------------------------------------------------------------------

fn normalize_text(input: &str) -> String {
    crate::search_service::normalize_text(input)
}

fn is_query_delimiter(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            ',' | '，'
                | '.'
                | '。'
                | ';'
                | '；'
                | ':'
                | '：'
                | '/'
                | '\\'
                | '|'
                | '('
                | ')'
                | '（'
                | '）'
                | '['
                | ']'
                | '【'
                | '】'
                | '"'
                | '“'
                | '”'
                | '\''
                | '‘'
                | '’'
                | '!'
                | '！'
                | '?'
                | '？'
                | '<'
                | '>'
        )
}

fn parse_query_terms(query: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut current = String::new();
    for ch in query.chars() {
        if is_query_delimiter(ch) {
            if !current.trim().is_empty() {
                terms.push(current.trim().to_string());
            }
            current.clear();
        } else {
            current.push(ch);
        }
    }
    if !current.trim().is_empty() {
        terms.push(current.trim().to_string());
    }
    let mut seen = HashSet::new();
    terms.retain(|term| seen.insert(term.to_lowercase()));
    terms
}

struct QueryUnit {
    needle: String,
    factor: i64,
}

fn build_query_units(
    query: Option<&str>,
    terms: &[String],
    groups: &[AliasGroup],
) -> Vec<QueryUnit> {
    let mut units: Vec<QueryUnit> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |needle: &str, factor: i64| {
        let normalized = normalize_text(needle);
        if normalized.is_empty() {
            return;
        }
        if seen.insert(normalized.clone()) {
            units.push(QueryUnit {
                needle: normalized,
                factor,
            });
        }
    };
    for term in terms {
        let normalized = normalize_text(term);
        if normalized.is_empty() {
            continue;
        }
        add(&normalized, 100);
        for group in groups {
            if group.matches_normalized(&normalized) {
                for form in group.all_forms() {
                    add(form, 90);
                }
            }
        }
    }
    if let Some(raw) = query {
        let phrase = normalize_text(raw);
        if !phrase.is_empty() && terms.len() > 1 {
            add(&phrase, 120);
        }
        if !phrase.is_empty() {
            for group in groups {
                if group.matches_normalized(&phrase) {
                    for form in group.all_forms() {
                        add(form, 80);
                    }
                }
            }
        }
    }
    units
}

#[derive(Default)]
struct OcrHit {
    score: i64,
    reasons: Vec<HitReason>,
}

#[derive(Default)]
struct LexicalHit {
    score: i64,
    shared_score: i64,
    shared_reasons: Vec<HitReason>,
    ocr_reasons: Vec<HitReason>,
    ocr_by_frame: HashMap<String, OcrHit>,
    best_ocr_frame: Option<String>,
    content_locations: Vec<shiori_api::ContentLocation>,
    timed_matches: Vec<TimedMatch>,
}

fn evaluate_lexical(
    candidate: &Candidate,
    query_phrase: &str,
    terms: &[String],
    groups: &[AliasGroup],
) -> LexicalHit {
    let units = build_query_units(Some(query_phrase), terms, groups);
    if units.is_empty() {
        return LexicalHit::default();
    }
    let doc = &candidate.doc;
    let tags_text = normalize_text(&format!("{} {}", doc.tags.join(" "), doc.aliases.join(" ")));
    let fields: [(&str, String, i64, HitReasonKind); 9] = [
        (
            "title",
            normalize_text(&doc.title),
            10,
            HitReasonKind::Lexical,
        ),
        ("tags", tags_text, 8, HitReasonKind::Lexical),
        (
            "filename",
            normalize_text(&doc.filename),
            6,
            HitReasonKind::Lexical,
        ),
        (
            "summary",
            normalize_text(&doc.summary),
            4,
            HitReasonKind::Lexical,
        ),
        (
            "semantic_tags",
            normalize_text(&doc.semantic_tags.join(" ")),
            5,
            HitReasonKind::Semantic,
        ),
        (
            "description",
            normalize_text(&doc.description),
            2,
            HitReasonKind::Lexical,
        ),
        (
            "semantic_summary",
            normalize_text(&doc.semantic_summary),
            3,
            HitReasonKind::Semantic,
        ),
        (
            "semantic_description",
            normalize_text(&doc.semantic_description),
            2,
            HitReasonKind::Semantic,
        ),
        (
            "semantic_scenes",
            normalize_text(&doc.semantic_scenes.join(" ")),
            3,
            HitReasonKind::Semantic,
        ),
    ];
    let mut matched: Vec<Option<Vec<String>>> = vec![None; fields.len()];
    let mut ocr_matched: Vec<Vec<String>> = vec![Vec::new(); doc.ocr.len()];
    let mut ocr_scores: Vec<i64> = vec![0; doc.ocr.len()];
    let mut content_matched: Vec<Vec<String>> = vec![Vec::new(); doc.content.len()];
    let mut content_scores: Vec<i64> = vec![0; doc.content.len()];
    let mut score: i64 = 0;
    for unit in &units {
        for (index, (_, field_text, weight, _)) in fields.iter().enumerate() {
            if field_text.contains(&unit.needle) {
                let occurrences = field_text.matches(&unit.needle).count() as i64;
                score += weight * unit.factor;
                score += occurrences.min(4) * weight * 10;
                if occurrences > 0 {
                    let entry = matched[index].get_or_insert_with(Vec::new);
                    if !entry.contains(&unit.needle) && entry.len() < 3 {
                        entry.push(unit.needle.clone());
                    }
                }
            }
        }
        for (ocr_index, entry) in doc.ocr.iter().enumerate() {
            let field_text = normalize_text(&entry.text);
            if field_text.is_empty() {
                continue;
            }
            if field_text.contains(&unit.needle) {
                let occurrences = field_text.matches(&unit.needle).count() as i64;
                let entry_score = 7 * unit.factor + occurrences.min(4) * 7 * 10;
                score += entry_score;
                ocr_scores[ocr_index] += entry_score;
                let entry = &mut ocr_matched[ocr_index];
                if !entry.contains(&unit.needle) && entry.len() < 3 {
                    entry.push(unit.needle.clone());
                }
            }
        }
        for (content_index, entry) in doc.content.iter().enumerate() {
            let field_text = normalize_text(&entry.text);
            if field_text.is_empty() {
                continue;
            }
            if field_text.contains(&unit.needle) {
                let occurrences = field_text.matches(&unit.needle).count() as i64;
                let entry_score = 3 * unit.factor + occurrences.min(4) * 3 * 10;
                score += entry_score;
                content_scores[content_index] += entry_score;
                let needles = &mut content_matched[content_index];
                if !needles.contains(&unit.needle) && needles.len() < 3 {
                    needles.push(unit.needle.clone());
                }
            }
        }
    }
    if score <= 0 {
        return LexicalHit::default();
    }
    let mut reasons = Vec::new();
    for (index, (field_name, _, _, kind)) in fields.iter().enumerate() {
        if let Some(needles) = &matched[index]
            && !needles.is_empty()
        {
            reasons.push(HitReason {
                kind: *kind,
                field: (*field_name).to_string(),
                detail: format!("{} matches {}", field_name, needles.join(", ")),
            });
        }
    }
    let mut hit = LexicalHit {
        score,
        shared_score: score - ocr_scores.iter().sum::<i64>(),
        shared_reasons: reasons,
        ..Default::default()
    };
    let mut ocr_order: Vec<usize> = (0..doc.ocr.len())
        .filter(|index| !ocr_matched[*index].is_empty())
        .collect();
    ocr_order.sort_by(|left, right| {
        ocr_scores[*right]
            .cmp(&ocr_scores[*left])
            .then_with(|| doc.ocr[*left].frame_key.cmp(&doc.ocr[*right].frame_key))
            .then_with(|| doc.ocr[*left].region.y.cmp(&doc.ocr[*right].region.y))
            .then_with(|| doc.ocr[*left].region.x.cmp(&doc.ocr[*right].region.x))
            .then_with(|| {
                doc.ocr[*left]
                    .region
                    .width
                    .cmp(&doc.ocr[*right].region.width)
            })
            .then_with(|| {
                doc.ocr[*left]
                    .region
                    .height
                    .cmp(&doc.ocr[*right].region.height)
            })
    });
    for ocr_index in ocr_order {
        let needles = &ocr_matched[ocr_index];
        let entry = &doc.ocr[ocr_index];
        let region = entry.region;
        let frame = hit.ocr_by_frame.entry(ocr_entry_key(entry)).or_default();
        frame.score += ocr_scores[ocr_index];
        if frame.reasons.len() >= 32 {
            continue;
        }
        let reason = HitReason {
            kind: HitReasonKind::Lexical,
            field: format!(
                "ocr:{}@{},{},{},{}",
                entry.frame_key, region.x, region.y, region.width, region.height
            ),
            detail: format!(
                "ocr frame {} region ({},{},{},{}) matches {}",
                entry.frame_key,
                region.x,
                region.y,
                region.width,
                region.height,
                needles.join(", ")
            ),
        };
        if hit.ocr_reasons.len() < 32 {
            hit.ocr_reasons.push(reason.clone());
        }
        frame.reasons.push(reason);
    }
    let mut content_order: Vec<usize> = (0..doc.content.len())
        .filter(|index| !content_matched[*index].is_empty())
        .collect();
    content_order.sort_by(|left, right| {
        content_scores[*right]
            .cmp(&content_scores[*left])
            .then_with(|| {
                doc.content[*left]
                    .order_index
                    .cmp(&doc.content[*right].order_index)
            })
            .then_with(|| doc.content[*left].unit_id.cmp(&doc.content[*right].unit_id))
    });
    for content_index in content_order.into_iter().take(32) {
        let entry = &doc.content[content_index];
        let needles = &content_matched[content_index];
        let snippet = content_snippet(
            &entry.text,
            needles.first().map(String::as_str).unwrap_or(""),
        );
        let timed_track_id = entry.track_id.clone().or_else(|| {
            entry
                .locator
                .get("track_id")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        let timed_start = entry
            .start_ms
            .or_else(|| entry.locator.get("start_ms").and_then(Value::as_u64));
        let timed_end = entry
            .end_ms
            .or_else(|| entry.locator.get("end_ms").and_then(Value::as_u64));
        hit.content_locations.push(shiori_api::ContentLocation {
            unit_id: entry.unit_id.clone(),
            kind: entry.kind.clone(),
            locator: entry.locator.clone(),
            snippet,
            text_sha256: entry.text_sha256.clone(),
            file_role: entry.file_role,
            ordinal: entry.ordinal,
            relative_path: entry.relative_path.clone(),
            track_id: timed_track_id.clone(),
            start_ms: timed_start,
            end_ms: timed_end,
        });
        if let (Some(track_id), Some(start_ms), Some(end_ms)) =
            (timed_track_id, timed_start, timed_end)
        {
            let basis = match entry.kind.as_str() {
                "subtitle_cue" => Some((TimedHitBasis::Subtitle, TimedTrackKind::Subtitle)),
                "transcript_segment" => Some((TimedHitBasis::Transcript, TimedTrackKind::Audio)),
                "ocr_frame" => Some((TimedHitBasis::Ocr, TimedTrackKind::Video)),
                _ => None,
            };
            if let Some((hit_basis, track_kind)) = basis {
                let frame_key = entry
                    .locator
                    .get("frame_key")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if !hit
                    .timed_matches
                    .iter()
                    .any(|existing| existing.unit_id.as_deref() == Some(entry.unit_id.as_str()))
                {
                    hit.timed_matches.push(TimedMatch {
                        track_id,
                        track_kind,
                        start_ms,
                        end_ms,
                        hit_basis,
                        frame_key,
                        source_pts_ticks: None,
                        time_base: None,
                        unit_id: Some(entry.unit_id.clone()),
                        similarity: None,
                    });
                }
            }
        }
        if hit.shared_reasons.len() < 32 {
            hit.shared_reasons.push(HitReason {
                kind: HitReasonKind::Content,
                field: format!("content:{}", entry.kind),
                detail: format!(
                    "content {} at {} matches {}",
                    entry.kind,
                    locator_summary(&entry.locator),
                    needles.join(", ")
                ),
            });
        }
    }
    hit.best_ocr_frame = hit
        .ocr_by_frame
        .iter()
        .max_by(|(key_a, a), (key_b, b)| a.score.cmp(&b.score).then_with(|| key_b.cmp(key_a)))
        .map(|(key, _)| key.clone());
    hit
}

fn locally_matched_terms(candidate: &Candidate, units: &[QueryUnit]) -> Vec<String> {
    let doc = &candidate.doc;
    let tags_text = normalize_text(&format!("{} {}", doc.tags.join(" "), doc.aliases.join(" ")));
    let field_texts = [
        normalize_text(&doc.title),
        tags_text,
        normalize_text(&doc.filename),
        normalize_text(&doc.summary),
        normalize_text(&doc.semantic_tags.join(" ")),
        normalize_text(&doc.description),
        normalize_text(&doc.semantic_summary),
        normalize_text(&doc.semantic_description),
        normalize_text(&doc.semantic_scenes.join(" ")),
    ];
    let ocr_texts: Vec<String> = doc
        .ocr
        .iter()
        .map(|entry| normalize_text(&entry.text))
        .filter(|text| !text.is_empty())
        .collect();
    let content_texts: Vec<String> = doc
        .content
        .iter()
        .map(|entry| normalize_text(&entry.text))
        .filter(|text| !text.is_empty())
        .collect();
    let mut matched_terms = Vec::new();
    for unit in units {
        let needle = &unit.needle;
        let matched = field_texts
            .iter()
            .any(|text| !text.is_empty() && text.contains(needle))
            || ocr_texts.iter().any(|text| text.contains(needle))
            || content_texts.iter().any(|text| text.contains(needle));
        if matched
            && matched_terms.len() < MAX_MATCHED_TERMS
            && !matched_terms.iter().any(|term| term == needle)
        {
            matched_terms.push(needle.clone());
        }
    }
    matched_terms
}

fn locator_summary(locator: &Value) -> String {
    let Some(object) = locator.as_object() else {
        return "{}".to_string();
    };
    let mut parts = Vec::new();
    for key in [
        "kind",
        "page",
        "paragraph",
        "sheet",
        "row",
        "column",
        "cell",
        "index",
        "start_ms",
        "end_ms",
        "track_id",
        "frame_key",
        "path",
        "tag",
        "entry_index",
        "line",
        "line_start",
        "line_end",
        "level",
    ] {
        if let Some(value) = object.get(key) {
            let text = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            let text: String = text.chars().take(48).collect();
            parts.push(format!("{key}={text}"));
        }
    }
    if parts.is_empty() {
        "{}".to_string()
    } else {
        format!("({})", parts.join(", "))
    }
}

/// Finds `needle` case-insensitively and returns the starting Unicode scalar
/// index in the original text. Lowercasing can expand or shrink UTF-8 byte
/// lengths (for example `İ` and `K`), so offsets from the folded text cannot
/// be used to slice the original.
fn find_case_insensitive_char_index(text: &str, needle: &str) -> Option<usize> {
    let needle_lower = needle.to_lowercase();
    if needle_lower.is_empty() {
        return None;
    }
    let mut folded = String::with_capacity(text.len());
    for ch in text.chars() {
        for lower in ch.to_lowercase() {
            folded.push(lower);
        }
    }
    let byte_index = folded.find(&needle_lower)?;
    let mut folded_bytes = 0usize;
    for (orig_index, ch) in text.chars().enumerate() {
        if folded_bytes >= byte_index {
            return Some(orig_index);
        }
        for lower in ch.to_lowercase() {
            let next = folded_bytes + lower.len_utf8();
            if byte_index < next {
                return Some(orig_index);
            }
            folded_bytes = next;
        }
    }
    None
}

fn content_snippet(text: &str, needle: &str) -> String {
    let max_chars = 240usize;
    let total_chars = text.chars().count();
    if total_chars <= max_chars {
        return text.to_string();
    }
    let start_char = match find_case_insensitive_char_index(text, needle) {
        Some(char_index) => char_index.saturating_sub(60),
        None => 0,
    };
    let snippet: String = text.chars().skip(start_char).take(max_chars).collect();
    if start_char > 0 {
        format!("…{snippet}")
    } else if total_chars > max_chars {
        format!("{snippet}…")
    } else {
        snippet
    }
}

// ---------------------------------------------------------------------------
// Deterministic query understanding
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct Understanding {
    terms: Vec<String>,
    explicit_filters: SearchFilters,
    parsed_constraints: SearchFilters,
    effective_filters: SearchFilters,
    soft_intents: Vec<SoftIntent>,
    alias_matches: Vec<AliasMatch>,
    frame_stage: Option<String>,
    frame_direction: Option<String>,
    semantic_query: Option<String>,
}

struct QueryParser {
    chars: Vec<char>,
    masked: Vec<bool>,
    constraints: SearchFilters,
}

fn char_slice(chars: &[char], start: usize, end: usize) -> String {
    chars[start..end].iter().collect()
}

fn is_ascii_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn phrase_chars(phrase: &str) -> Vec<char> {
    phrase.chars().flat_map(|ch| ch.to_lowercase()).collect()
}

const DIMENSION_CELL_KEYWORDS: &[&str] = &[
    "单帧尺寸",
    "单帧大小",
    "每帧尺寸",
    "每帧大小",
    "单格尺寸",
    "单格大小",
    "帧尺寸",
    "帧大小",
    "frame_size",
    "cell size",
    "frame size",
    "单帧",
    "单格",
    "单元",
    "每帧",
    "cell",
    "格子",
    "帧宽",
    "帧高",
];
const DIMENSION_SOURCE_KEYWORDS: &[&str] = &[
    "source dimensions",
    "source dimension",
    "source resolution",
    "source size",
    "image dimensions",
    "image dimension",
    "image size",
    "原图分辨率",
    "原图尺寸",
    "原图大小",
    "源图尺寸",
    "源图大小",
    "画布尺寸",
    "原分辨率",
    "源分辨率",
    "图片尺寸",
    "图片大小",
    "source",
    "原图",
    "源图",
    "原尺寸",
    "源尺寸",
    "分辨率",
];

impl QueryParser {
    fn new(query: &str) -> Self {
        let chars: Vec<char> = query.chars().flat_map(|ch| ch.to_lowercase()).collect();
        let len = chars.len();
        Self {
            chars,
            masked: vec![false; len],
            constraints: SearchFilters::default(),
        }
    }

    fn len(&self) -> usize {
        self.chars.len()
    }

    fn match_at(&self, start: usize, phrase: &str) -> Option<usize> {
        let p = phrase_chars(phrase);
        if p.is_empty() || start + p.len() > self.len() {
            return None;
        }
        for (offset, ch) in p.iter().enumerate() {
            if self.chars[start + offset] != *ch {
                return None;
            }
        }
        Some(start + p.len())
    }

    fn range_unmasked(&self, start: usize, end: usize) -> bool {
        start < end && end <= self.len() && !self.masked[start..end].iter().any(|flag| *flag)
    }

    /// ASCII constraint keywords must stand on word boundaries so words like
    /// `profiles`, `grids` or `explicitly` are not partially consumed. Numeric
    /// unit keywords (e.g. `12fps`) may attach to a preceding ASCII digit.
    fn phrase_boundary_ok(
        &self,
        phrase: &str,
        start: usize,
        end: usize,
        allow_digit_before: bool,
    ) -> bool {
        if !phrase.is_ascii() {
            return true;
        }
        let before_ok = if start == 0 {
            true
        } else {
            let previous = self.chars[start - 1];
            !is_ascii_word_char(previous) || (allow_digit_before && previous.is_ascii_digit())
        };
        let after_ok = end >= self.len() || !is_ascii_word_char(self.chars[end]);
        before_ok && after_ok
    }

    fn collect_phrase_spans(&self, phrases: &[&str]) -> Vec<(usize, usize)> {
        let mut phrases = phrases.to_vec();
        phrases.sort_by(|left, right| {
            right
                .chars()
                .count()
                .cmp(&left.chars().count())
                .then_with(|| left.cmp(right))
        });
        let mut spans = Vec::new();
        let mut i = 0;
        while i < self.len() {
            if self.masked[i] {
                i += 1;
                continue;
            }
            let mut matched_end = None;
            for phrase in &phrases {
                if let Some(end) = self.match_at(i, phrase)
                    && self.range_unmasked(i, end)
                    && self.phrase_boundary_ok(phrase, i, end, false)
                {
                    matched_end = Some(end);
                    break;
                }
            }
            if let Some(end) = matched_end {
                spans.push((i, end));
                i = end;
            } else {
                i += 1;
            }
        }
        spans
    }

    fn mark(&mut self, start: usize, end: usize) {
        if start < end && end <= self.masked.len() {
            for slot in &mut self.masked[start..end] {
                *slot = true;
            }
        }
    }

    fn number_backward(&self, mut pos: usize) -> Option<(f64, usize, usize)> {
        while pos > 0
            && matches!(
                self.chars[pos - 1],
                ' ' | '\t' | '-' | '_' | ':' | '：' | '=' | '/'
            )
            && !self.masked[pos - 1]
        {
            pos -= 1;
        }
        let end = pos;
        while pos > 0
            && (self.chars[pos - 1].is_ascii_digit() || self.chars[pos - 1] == '.')
            && !self.masked[pos - 1]
        {
            pos -= 1;
        }
        if pos == end {
            return None;
        }
        let text: String = self.chars[pos..end].iter().collect();
        let value = text.parse::<f64>().ok()?;
        if !value.is_finite() {
            return None;
        }
        Some((value, pos, end))
    }

    fn number_forward(&self, mut pos: usize) -> Option<(f64, usize, usize)> {
        while pos < self.len()
            && matches!(self.chars[pos], ' ' | '\t' | ':' | '：' | '=' | '/')
            && !self.masked[pos]
        {
            pos += 1;
        }
        let start = pos;
        while pos < self.len()
            && (self.chars[pos].is_ascii_digit() || self.chars[pos] == '.')
            && !self.masked[pos]
        {
            pos += 1;
        }
        if start == pos {
            return None;
        }
        let text: String = self.chars[start..pos].iter().collect();
        let value = text.parse::<f64>().ok()?;
        if !value.is_finite() {
            return None;
        }
        Some((value, start, pos))
    }

    fn integral(value: f64) -> Option<u32> {
        if value.is_finite() && value.fract() == 0.0 && value >= 1.0 && value <= u32::MAX as f64 {
            Some(value as u32)
        } else {
            None
        }
    }

    fn parse_number_keyword(
        &mut self,
        phrases: &[&str],
        forward_first: bool,
        handler: impl Fn(&mut Self, f64, usize, usize) -> bool,
    ) {
        let mut phrases = phrases.to_vec();
        phrases.sort_by(|left, right| {
            right
                .chars()
                .count()
                .cmp(&left.chars().count())
                .then_with(|| left.cmp(right))
        });
        let mut i = 0;
        while i < self.len() {
            if self.masked[i] {
                i += 1;
                continue;
            }
            let mut matched: Option<(usize, &str)> = None;
            for phrase in &phrases {
                if let Some(end) = self.match_at(i, phrase)
                    && self.range_unmasked(i, end)
                    && self.phrase_boundary_ok(phrase, i, end, true)
                {
                    matched = Some((end, *phrase));
                    break;
                }
            }
            if let Some((end, _phrase)) = matched {
                let mut candidate = None;
                if let Some((value, start, num_end)) = self.number_backward(i) {
                    candidate = Some((value, start, num_end));
                }
                if candidate.is_none()
                    && let Some((value, start, num_end)) = self.number_forward(end)
                {
                    candidate = Some((value, start, num_end));
                }
                if candidate.is_none()
                    && forward_first
                    && let Some((value, start, num_end)) = self.number_forward(i)
                {
                    candidate = Some((value, start, num_end));
                }
                if let Some((value, start, num_end)) = candidate
                    && handler(self, value, start, num_end)
                {
                    self.mark(i, end);
                    self.mark(start, num_end);
                }
                i = end;
            } else {
                i += 1;
            }
        }
    }

    fn dimension_pair_end(&self, start: usize) -> Option<usize> {
        if start >= self.len() || self.masked[start] || !self.chars[start].is_ascii_digit() {
            return None;
        }
        let mut cursor = start;
        while cursor < self.len() && self.chars[cursor].is_ascii_digit() {
            cursor += 1;
        }
        let first: u32 = char_slice(&self.chars, start, cursor).parse().ok()?;
        let mut probe = cursor;
        while probe < self.len() && matches!(self.chars[probe], ' ' | '\t') {
            probe += 1;
        }
        if probe >= self.len() || !matches!(self.chars[probe], 'x' | '×') {
            return None;
        }
        probe += 1;
        while probe < self.len() && matches!(self.chars[probe], ' ' | '\t') {
            probe += 1;
        }
        let second_start = probe;
        while probe < self.len() && self.chars[probe].is_ascii_digit() {
            probe += 1;
        }
        if probe == second_start {
            return None;
        }
        let second: u32 = char_slice(&self.chars, second_start, probe).parse().ok()?;
        if first == 0 || second == 0 {
            return None;
        }
        Some(probe)
    }

    fn parse_tags(&mut self) {
        let prefixes = ["标签：", "标签:", "标签=", "tag:", "tag="];
        let mut i = 0;
        while i < self.len() {
            if self.masked[i] {
                i += 1;
                continue;
            }
            let mut matched = None;
            for prefix in prefixes {
                if prefix.is_ascii() && i > 0 && is_ascii_word_char(self.chars[i - 1]) {
                    continue;
                }
                if let Some(end) = self.match_at(i, prefix)
                    && self.range_unmasked(i, end)
                {
                    matched = Some(end);
                    break;
                }
            }
            if let Some(mut value_start) = matched {
                while value_start < self.len() && matches!(self.chars[value_start], ' ' | '\t') {
                    value_start += 1;
                }
                let mut value_end = value_start;
                while value_end < self.len() && !is_query_delimiter(self.chars[value_end]) {
                    value_end += 1;
                }
                if value_end > value_start {
                    let tag = char_slice(&self.chars, value_start, value_end);
                    let tag = tag.trim().to_string();
                    let is_dimension_keyword = DIMENSION_CELL_KEYWORDS.contains(&tag.as_str())
                        || DIMENSION_SOURCE_KEYWORDS.contains(&tag.as_str());
                    if !tag.is_empty() {
                        let tags = self.constraints.tags.get_or_insert_with(Vec::new);
                        if !tags.iter().any(|existing| existing == &tag) {
                            tags.push(tag);
                        }
                    }
                    let mut mask_end = value_end;
                    // A dimension-keyword tag followed by a WxH pair is a
                    // single opaque tag phrase after CJK/Latin spacing; keep
                    // the pair masked so the tag cannot leak a constraint.
                    if is_dimension_keyword {
                        let mut cursor = mask_end;
                        while cursor < self.len() && matches!(self.chars[cursor], ' ' | '\t') {
                            cursor += 1;
                        }
                        if let Some(pair_end) = self.dimension_pair_end(cursor) {
                            mask_end = pair_end;
                        }
                    }
                    self.mark(i, mask_end);
                    i = mask_end;
                } else {
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
    }

    fn parse_dimensions(&mut self) {
        #[derive(Clone, Copy)]
        enum DimensionKeywordKind {
            Cell,
            Source,
        }

        let mut pairs: Vec<(usize, usize, u32, u32)> = Vec::new();
        let mut i = 0;
        while i < self.len() {
            if self.masked[i] || !self.chars[i].is_ascii_digit() {
                i += 1;
                continue;
            }
            let mut first_end = i;
            while first_end < self.len() && self.chars[first_end].is_ascii_digit() {
                first_end += 1;
            }
            let first_text = char_slice(&self.chars, i, first_end);
            let Ok(first_value) = first_text.parse::<u32>() else {
                i = first_end;
                continue;
            };
            let mut cursor = first_end;
            while cursor < self.len() && matches!(self.chars[cursor], ' ' | '\t') {
                cursor += 1;
            }
            if cursor >= self.len() || !matches!(self.chars[cursor], 'x' | '×') {
                i = first_end;
                continue;
            }
            cursor += 1;
            while cursor < self.len() && matches!(self.chars[cursor], ' ' | '\t') {
                cursor += 1;
            }
            let second_start = cursor;
            while cursor < self.len() && self.chars[cursor].is_ascii_digit() {
                cursor += 1;
            }
            if cursor == second_start {
                i = first_end;
                continue;
            }
            let second_text = char_slice(&self.chars, second_start, cursor);
            let Ok(second_value) = second_text.parse::<u32>() else {
                i = cursor;
                continue;
            };
            if first_value == 0 || second_value == 0 {
                i = cursor;
                continue;
            }
            pairs.push((i, cursor, first_value, second_value));
            i = cursor;
        }
        if pairs.is_empty() {
            return;
        }

        let mut keywords: Vec<(usize, usize, DimensionKeywordKind)> = Vec::new();
        for (start, end) in self.collect_phrase_spans(DIMENSION_CELL_KEYWORDS) {
            keywords.push((start, end, DimensionKeywordKind::Cell));
        }
        for (start, end) in self.collect_phrase_spans(DIMENSION_SOURCE_KEYWORDS) {
            keywords.push((start, end, DimensionKeywordKind::Source));
        }

        // Every recognized keyword names a dimension role, so mask all of them
        // even when a pair already took another role.
        for &(keyword_start, keyword_end, _) in &keywords {
            self.mark(keyword_start, keyword_end);
        }

        // Match roles to pairs one-to-one globally: cover as many roles as
        // possible, then minimize the total keyword-to-pair gap, and prefer
        // prefix labels on ties so `64x64 单帧尺寸 128x128` does not swap roles.
        #[derive(Clone, Copy)]
        struct Edge {
            gap: usize,
            prefix: bool,
            keyword_start: usize,
        }

        let mut cell_edges: Vec<Option<Edge>> = vec![None; pairs.len()];
        let mut source_edges: Vec<Option<Edge>> = vec![None; pairs.len()];
        for &(keyword_start, keyword_end, kind) in &keywords {
            let edges = if matches!(kind, DimensionKeywordKind::Cell) {
                &mut cell_edges
            } else {
                &mut source_edges
            };
            for (pair_index, &(pair_start, pair_end, _, _)) in pairs.iter().enumerate() {
                let (gap, prefix) = if keyword_end <= pair_start {
                    (pair_start - keyword_end, true)
                } else if pair_end <= keyword_start {
                    (keyword_start - pair_end, false)
                } else {
                    (0, false)
                };
                let edge = Edge {
                    gap,
                    prefix,
                    keyword_start,
                };
                let replace = match edges[pair_index] {
                    None => true,
                    Some(best) => {
                        (gap, !prefix, keyword_start) < (best.gap, !best.prefix, best.keyword_start)
                    }
                };
                if replace {
                    edges[pair_index] = Some(edge);
                }
            }
        }

        // Only the best few pairs per role are needed: the two roles must
        // differ, so at most one of a role's candidates can be blocked.
        let ranked_choices = |edges: &[Option<Edge>]| -> Vec<Option<usize>> {
            let mut ranked: Vec<(usize, Edge)> = edges
                .iter()
                .enumerate()
                .filter_map(|(index, edge)| edge.map(|edge| (index, edge)))
                .collect();
            ranked
                .sort_by_key(|&(index, edge)| (edge.gap, !edge.prefix, edge.keyword_start, index));
            ranked.truncate(3);
            let mut choices = vec![None];
            choices.extend(ranked.into_iter().map(|(index, _)| Some(index)));
            choices
        };
        let cell_choices = ranked_choices(&cell_edges);
        let source_choices = ranked_choices(&source_edges);

        #[derive(Clone, Copy)]
        struct ChoiceScore {
            assigned: usize,
            total_gap: usize,
            suffix_count: usize,
            keyword_start_sum: usize,
            pair_sum: usize,
            cell_pair: Option<usize>,
            source_pair: Option<usize>,
        }

        impl ChoiceScore {
            fn better_than(&self, other: &Self) -> bool {
                if self.assigned != other.assigned {
                    return self.assigned > other.assigned;
                }
                if self.total_gap != other.total_gap {
                    return self.total_gap < other.total_gap;
                }
                if self.suffix_count != other.suffix_count {
                    return self.suffix_count < other.suffix_count;
                }
                if self.keyword_start_sum != other.keyword_start_sum {
                    return self.keyword_start_sum < other.keyword_start_sum;
                }
                if self.pair_sum != other.pair_sum {
                    return self.pair_sum < other.pair_sum;
                }
                if self.cell_pair != other.cell_pair {
                    return self.cell_pair < other.cell_pair;
                }
                self.source_pair < other.source_pair
            }
        }

        let mut best_score: Option<ChoiceScore> = None;
        let mut best_choice: (Option<usize>, Option<usize>) = (None, None);
        for &cell_pair in &cell_choices {
            for &source_pair in &source_choices {
                if cell_pair.is_some() && cell_pair == source_pair {
                    continue;
                }
                let mut score = ChoiceScore {
                    assigned: 0,
                    total_gap: 0,
                    suffix_count: 0,
                    keyword_start_sum: 0,
                    pair_sum: 0,
                    cell_pair,
                    source_pair,
                };
                for (choice, edges) in [(cell_pair, &cell_edges), (source_pair, &source_edges)] {
                    let Some(pair_index) = choice else {
                        continue;
                    };
                    let Some(edge) = edges[pair_index] else {
                        continue;
                    };
                    score.assigned += 1;
                    score.total_gap += edge.gap;
                    if !edge.prefix {
                        score.suffix_count += 1;
                    }
                    score.keyword_start_sum += edge.keyword_start;
                    score.pair_sum += pair_index;
                }
                let better = match best_score {
                    None => true,
                    Some(current) => score.better_than(&current),
                };
                if better {
                    best_score = Some(score);
                    best_choice = (cell_pair, source_pair);
                }
            }
        }

        let cell_pair = best_choice.0;
        // Unassigned pairs only supply the default source when no source role
        // was selected; they must never race an explicit source pair.
        let source_pair = best_choice
            .1
            .or_else(|| (0..pairs.len()).find(|&index| Some(index) != cell_pair));
        if let Some(index) = source_pair {
            let (_, _, width, height) = pairs[index];
            if self.constraints.width.is_none() && self.constraints.height.is_none() {
                self.constraints.width = Some(width);
                self.constraints.height = Some(height);
            }
        }
        if let Some(index) = cell_pair {
            let (_, _, width, height) = pairs[index];
            if self.constraints.cell_size.is_none() {
                self.constraints.cell_size = Some(shiori_api::Size { width, height });
            }
        }
        for &(start, end, _, _) in &pairs {
            self.mark(start, end);
        }
    }

    fn parse_width_height_keywords(&mut self) {
        let mut i = 0;
        while i < self.len() {
            if self.masked[i] {
                i += 1;
                continue;
            }
            let mut matched: Option<(usize, bool)> = None;
            for (phrase, is_width) in [
                ("source width", true),
                ("source height", false),
                ("width", true),
                ("height", false),
                ("宽", true),
                ("高", false),
            ] {
                if let Some(end) = self.match_at(i, phrase)
                    && self.range_unmasked(i, end)
                    && self.phrase_boundary_ok(phrase, i, end, false)
                {
                    matched = Some((end, is_width));
                    break;
                }
            }
            if let Some((end, is_width)) = matched {
                let number = self.number_forward(end).or_else(|| self.number_backward(i));
                if let Some((value, start, num_end)) = number
                    && let Some(value) = Self::integral(value)
                {
                    if is_width && self.constraints.width.is_none() {
                        self.constraints.width = Some(value);
                    } else if !is_width && self.constraints.height.is_none() {
                        self.constraints.height = Some(value);
                    }
                    self.mark(i, end);
                    self.mark(start, num_end);
                }
                i = end;
            } else {
                i += 1;
            }
        }
    }

    fn parse_phrases_with_flag(
        &mut self,
        table: &[(&str, bool)],
        setter: impl Fn(&mut Self, bool),
    ) {
        let mut table = table.to_vec();
        table.sort_by(|left, right| {
            right
                .0
                .chars()
                .count()
                .cmp(&left.0.chars().count())
                .then_with(|| left.0.cmp(right.0))
        });
        let mut i = 0;
        while i < self.len() {
            if self.masked[i] {
                i += 1;
                continue;
            }
            let mut matched = None;
            for (phrase, flag) in &table {
                if let Some(end) = self.match_at(i, phrase)
                    && self.range_unmasked(i, end)
                    && self.phrase_boundary_ok(phrase, i, end, false)
                {
                    matched = Some((end, *flag));
                    break;
                }
            }
            if let Some((end, flag)) = matched {
                setter(self, flag);
                self.mark(i, end);
                i = end;
            } else {
                i += 1;
            }
        }
    }

    fn parse_mode_and_class(&mut self) {
        let table: &[(&str, Option<FrameStructureMode>, Option<AssetClass>)] = &[
            ("frame sequence", None, Some(AssetClass::FrameSequence)),
            (
                "single image",
                Some(FrameStructureMode::Single),
                Some(AssetClass::StaticImage),
            ),
            (
                "static image",
                Some(FrameStructureMode::Single),
                Some(AssetClass::StaticImage),
            ),
            (
                "static_image",
                Some(FrameStructureMode::Single),
                Some(AssetClass::StaticImage),
            ),
            ("sprite sheet", Some(FrameStructureMode::Grid), None),
            ("spritesheet", Some(FrameStructureMode::Grid), None),
            ("file sequence", Some(FrameStructureMode::Files), None),
            ("atlas", Some(FrameStructureMode::Grid), None),
            ("grid", Some(FrameStructureMode::Grid), None),
            (
                "single",
                Some(FrameStructureMode::Single),
                Some(AssetClass::StaticImage),
            ),
            ("explicit", Some(FrameStructureMode::Explicit), None),
            ("files", Some(FrameStructureMode::Files), None),
            ("帧序列", None, Some(AssetClass::FrameSequence)),
            ("动画序列", None, Some(AssetClass::FrameSequence)),
            (
                "静态图片",
                Some(FrameStructureMode::Single),
                Some(AssetClass::StaticImage),
            ),
            (
                "静态图",
                Some(FrameStructureMode::Single),
                Some(AssetClass::StaticImage),
            ),
            (
                "单图",
                Some(FrameStructureMode::Single),
                Some(AssetClass::StaticImage),
            ),
            ("显式帧", Some(FrameStructureMode::Explicit), None),
            ("显式", Some(FrameStructureMode::Explicit), None),
            ("多文件", Some(FrameStructureMode::Files), None),
            ("文件序列", Some(FrameStructureMode::Files), None),
            ("序列文件", Some(FrameStructureMode::Files), None),
            ("网格", Some(FrameStructureMode::Grid), None),
            ("图集", Some(FrameStructureMode::Grid), None),
        ];
        let mut table = table.to_vec();
        table.sort_by(|left, right| {
            right
                .0
                .chars()
                .count()
                .cmp(&left.0.chars().count())
                .then_with(|| left.0.cmp(right.0))
        });
        let mut i = 0;
        while i < self.len() {
            if self.masked[i] {
                i += 1;
                continue;
            }
            let mut matched = None;
            for (phrase, mode, class) in &table {
                if let Some(end) = self.match_at(i, phrase)
                    && self.range_unmasked(i, end)
                    && self.phrase_boundary_ok(phrase, i, end, false)
                {
                    matched = Some((end, *mode, *class));
                    break;
                }
            }
            if let Some((end, mode, class)) = matched {
                if let Some(mode) = mode
                    && self.constraints.frame_structure_mode.is_none()
                {
                    self.constraints.frame_structure_mode = Some(mode);
                }
                if let Some(class) = class
                    && self.constraints.asset_class.is_none()
                {
                    self.constraints.asset_class = Some(class);
                }
                self.mark(i, end);
                i = end;
            } else {
                i += 1;
            }
        }
    }

    fn residual(&self) -> String {
        let mut out = String::with_capacity(self.chars.len());
        for (index, ch) in self.chars.iter().enumerate() {
            if self.masked[index] {
                out.push(' ');
            } else {
                out.push(*ch);
            }
        }
        out
    }
}

fn push_term(terms: &mut Vec<String>, term: &str) {
    let trimmed = term.trim();
    if trimmed.is_empty() {
        return;
    }
    let key = normalize_text(trimmed);
    if key.is_empty() || terms.iter().any(|existing| normalize_text(existing) == key) {
        return;
    }
    terms.push(trimmed.to_string());
}

fn chinese_stopwords() -> &'static [&'static str] {
    &[
        "适合",
        "用于",
        "用来",
        "需要",
        "想要",
        "寻找",
        "找到",
        "素材",
        "图片",
        "一个",
        "一种",
        "一张",
        "一些",
        "可以",
        "用于做",
        "做",
        "的",
        "了",
        "和",
        "与",
        "或",
        "在",
        "为",
        "是",
        "有",
    ]
}

fn english_stopwords() -> &'static [&'static str] {
    &[
        "a", "an", "the", "for", "of", "to", "with", "and", "or", "suitable", "fit", "fitting",
        "good", "that", "is", "are", "in", "on", "use", "used", "asset", "assets", "image",
        "images", "picture", "pictures", "sprite", "sprites",
    ]
}

fn is_stopword(term: &str) -> bool {
    let lower = term.trim().to_lowercase();
    chinese_stopwords().contains(&lower.as_str()) || english_stopwords().contains(&lower.as_str())
}

fn has_cjk(text: &str) -> bool {
    text.chars()
        .any(|ch| matches!(ch, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{2ffff}'))
}

fn extract_terms(residual: &str, groups: &[AliasGroup]) -> (Vec<String>, Vec<AliasMatch>) {
    let mut terms = Vec::new();
    let mut alias_matches = Vec::new();
    let mut forms: Vec<(String, Vec<char>)> = Vec::new();
    for group in groups {
        for form in group.all_forms() {
            let trimmed = form.trim();
            if trimmed.is_empty() {
                continue;
            }
            if forms.iter().any(|(canonical, chars)| {
                canonical == &group.canonical && *chars == phrase_chars(trimmed)
            }) {
                continue;
            }
            forms.push((group.canonical.clone(), phrase_chars(trimmed)));
        }
    }
    forms.sort_by(|left, right| {
        right
            .1
            .len()
            .cmp(&left.1.len())
            .then_with(|| left.0.cmp(&right.0))
            .then_with(|| left.1.cmp(&right.1))
    });
    let tokens = parse_query_terms(residual);
    for token in tokens {
        if is_stopword(&token) {
            continue;
        }
        if has_cjk(&token) {
            let chars: Vec<char> = token.chars().flat_map(|ch| ch.to_lowercase()).collect();
            let token_is_single_char = chars.len() == 1;
            let mut i = 0;
            let mut unknown = String::new();
            let flush = |unknown: &mut String, terms: &mut Vec<String>| {
                let value = unknown.trim().to_string();
                unknown.clear();
                if value.is_empty() || is_stopword(&value) {
                    return;
                }
                // A single CJK character is kept when the query token itself is
                // a standalone character (e.g. color words "红"/"灰"); leftover
                // single characters inside a longer segmented token (e.g. "色"
                // after matching "灰白") remain noise.
                if has_cjk(&value) && value.chars().count() < 2 && !token_is_single_char {
                    return;
                }
                push_term(terms, &value);
            };
            while i < chars.len() {
                let mut matched: Option<(usize, String, String)> = None;
                for (canonical, form) in &forms {
                    if i + form.len() > chars.len() {
                        continue;
                    }
                    if chars[i..i + form.len()] == form[..] {
                        matched = Some((form.len(), canonical.clone(), form.iter().collect()));
                        break;
                    }
                }
                if let Some((len, canonical, form_text)) = matched {
                    flush(&mut unknown, &mut terms);
                    push_term(&mut terms, &canonical);
                    if !alias_matches.iter().any(|existing: &AliasMatch| {
                        existing.canonical == canonical && existing.matched == form_text
                    }) {
                        alias_matches.push(AliasMatch {
                            canonical,
                            matched: form_text,
                        });
                    }
                    i += len;
                    continue;
                }
                let mut stop_len = 0;
                for stop in chinese_stopwords() {
                    let stop_chars: Vec<char> = stop.chars().collect();
                    if i + stop_chars.len() <= chars.len()
                        && chars[i..i + stop_chars.len()] == stop_chars[..]
                    {
                        stop_len = stop_chars.len();
                        break;
                    }
                }
                if stop_len > 0 {
                    flush(&mut unknown, &mut terms);
                    i += stop_len;
                    continue;
                }
                unknown.push(chars[i]);
                i += 1;
            }
            flush(&mut unknown, &mut terms);
        } else {
            let cleaned = token.trim().to_lowercase();
            if !cleaned.is_empty() && !is_stopword(&cleaned) {
                push_term(&mut terms, &cleaned);
            }
        }
    }
    (terms, alias_matches)
}

fn scan_alias_terms(residual: &str, groups: &[AliasGroup]) -> Vec<AliasMatch> {
    let chars: Vec<char> = residual.chars().flat_map(|ch| ch.to_lowercase()).collect();
    let mut candidates: Vec<(usize, usize, String, String)> = Vec::new();
    for group in groups {
        for form in group.all_forms() {
            let form = form.trim();
            if form.is_empty() {
                continue;
            }
            let form_chars = phrase_chars(form);
            if form_chars.is_empty() {
                continue;
            }
            let ascii_only = form_chars.iter().all(|ch| ch.is_ascii());
            let mut i = 0;
            while i + form_chars.len() <= chars.len() {
                if chars[i..i + form_chars.len()] == form_chars[..] {
                    let boundary_ok = if ascii_only {
                        let before_ok = i == 0 || !is_ascii_word_char(chars[i - 1]);
                        let after_idx = i + form_chars.len();
                        let after_ok =
                            after_idx >= chars.len() || !is_ascii_word_char(chars[after_idx]);
                        before_ok && after_ok
                    } else {
                        true
                    };
                    if boundary_ok {
                        candidates.push((
                            i,
                            i + form_chars.len(),
                            group.canonical.clone(),
                            form.to_string(),
                        ));
                    }
                }
                i += 1;
            }
        }
    }
    candidates.sort_by(|left, right| {
        (right.1 - right.0)
            .cmp(&(left.1 - left.0))
            .then_with(|| left.0.cmp(&right.0))
            .then_with(|| left.2.cmp(&right.2))
            .then_with(|| left.3.cmp(&right.3))
    });
    let mut occupied = vec![false; chars.len()];
    let mut selected = Vec::new();
    for (start, end, canonical, matched) in candidates {
        if occupied[start..end].iter().any(|flag| *flag) {
            continue;
        }
        for slot in &mut occupied[start..end] {
            *slot = true;
        }
        selected.push(AliasMatch { canonical, matched });
    }
    selected
}

fn extract_soft_intents(residual: &str) -> (Vec<SoftIntent>, Option<String>, Option<String>) {
    let chars: Vec<char> = residual.chars().flat_map(|ch| ch.to_lowercase()).collect();
    let tables: &[(&str, &[(&str, &str)])] = &[
        (
            "color",
            &[
                ("灰白", "gray-white"),
                ("gray-white", "gray-white"),
                ("grey-white", "gray-white"),
                ("gray white", "gray-white"),
                ("grey white", "gray-white"),
                ("gray", "gray"),
                ("grey", "gray"),
                ("white", "white"),
                ("灰", "gray"),
                ("白", "white"),
                ("red", "red"),
                ("红", "red"),
                ("blue", "blue"),
                ("蓝", "blue"),
                ("green", "green"),
                ("绿", "green"),
                ("orange", "orange"),
                ("橙", "orange"),
                ("yellow", "yellow"),
                ("黄", "yellow"),
                ("purple", "purple"),
                ("紫", "purple"),
                ("black", "black"),
                ("黑", "black"),
                ("gold", "gold"),
                ("金", "gold"),
                ("pink", "pink"),
                ("粉", "pink"),
            ],
        ),
        (
            "direction",
            &[
                ("向上", "up"),
                ("上升", "up"),
                ("upward", "up"),
                ("rising", "up"),
                ("up", "up"),
                ("向下", "down"),
                ("下降", "down"),
                ("downward", "down"),
                ("falling", "down"),
                ("down", "down"),
                ("向左", "left"),
                ("leftward", "left"),
                ("left", "left"),
                ("向右", "right"),
                ("rightward", "right"),
                ("right", "right"),
            ],
        ),
        (
            "effect",
            &[
                ("爆发", "burst"),
                ("burst", "burst"),
                ("explosion", "burst"),
                ("特效", "effect"),
                ("effects", "effect"),
                ("effect", "effect"),
                ("vfx", "effect"),
                ("fx", "effect"),
                ("受击", "impact"),
                ("impact", "impact"),
                ("hit", "impact"),
                ("反馈", "feedback"),
                ("feedback", "feedback"),
                ("能量", "energy"),
                ("energy", "energy"),
                ("火花", "spark"),
                ("spark", "spark"),
                ("烟雾", "smoke"),
                ("smoke", "smoke"),
                ("魔法", "magic"),
                ("magic", "magic"),
                ("卡通", "cartoon"),
                ("cartoon", "cartoon"),
                ("像素", "pixel"),
                ("pixel", "pixel"),
            ],
        ),
        (
            "scenario",
            &[
                ("角色脚下", "underfoot"),
                ("脚下", "underfoot"),
                ("at character feet", "underfoot"),
                ("character feet", "underfoot"),
                ("underfoot", "underfoot"),
                ("feet", "underfoot"),
            ],
        ),
        (
            "stage",
            &[
                ("起始", "start"),
                ("开始", "start"),
                ("首帧", "start"),
                ("initial", "start"),
                ("begin", "start"),
                ("start", "start"),
                ("峰值", "peak"),
                ("最高", "peak"),
                ("peak", "peak"),
                ("max", "peak"),
                ("消散", "fade"),
                ("消失", "fade"),
                ("末帧", "fade"),
                ("dissipate", "fade"),
                ("disappear", "fade"),
                ("fade", "fade"),
            ],
        ),
    ];
    let mut intents: Vec<SoftIntent> = Vec::new();
    let mut frame_stage: Option<String> = None;
    let mut frame_direction: Option<String> = None;
    for (kind, entries) in tables {
        let mut entries = entries.to_vec();
        entries.sort_by(|left, right| {
            right
                .0
                .chars()
                .count()
                .cmp(&left.0.chars().count())
                .then_with(|| left.0.cmp(right.0))
        });
        let mut candidates: Vec<(usize, usize, String)> = Vec::new();
        for (form, value) in &entries {
            let form_chars = phrase_chars(form);
            if form_chars.is_empty() {
                continue;
            }
            let ascii_only = form_chars.iter().all(|ch| ch.is_ascii());
            let mut i = 0;
            while i + form_chars.len() <= chars.len() {
                if chars[i..i + form_chars.len()] == form_chars[..] {
                    let boundary_ok = if ascii_only {
                        let before_ok = i == 0 || !is_ascii_word_char(chars[i - 1]);
                        let after_idx = i + form_chars.len();
                        let after_ok =
                            after_idx >= chars.len() || !is_ascii_word_char(chars[after_idx]);
                        before_ok && after_ok
                    } else {
                        true
                    };
                    if boundary_ok {
                        candidates.push((i, i + form_chars.len(), (*value).to_string()));
                    }
                }
                i += 1;
            }
        }
        candidates.sort_by(|left, right| {
            (right.1 - right.0)
                .cmp(&(left.1 - left.0))
                .then_with(|| left.0.cmp(&right.0))
                .then_with(|| left.2.cmp(&right.2))
        });
        let mut occupied = vec![false; chars.len()];
        for (start, end, value) in candidates {
            if occupied[start..end].iter().any(|flag| *flag) {
                continue;
            }
            for slot in &mut occupied[start..end] {
                *slot = true;
            }
            let term: String = chars[start..end].iter().collect();
            if intents
                .iter()
                .any(|existing| existing.kind == *kind && existing.value == value)
            {
                continue;
            }
            intents.push(SoftIntent {
                kind: (*kind).to_string(),
                value: value.clone(),
                term,
            });
            if *kind == "direction" && frame_direction.is_none() {
                frame_direction = Some(value.clone());
            }
            if *kind == "stage" && frame_stage.is_none() {
                frame_stage = Some(value);
            }
        }
    }
    (intents, frame_stage, frame_direction)
}

fn merge_filters(explicit: SearchFilters, parsed: SearchFilters) -> SearchFilters {
    SearchFilters {
        asset_class: explicit.asset_class.or(parsed.asset_class),
        mime: explicit.mime.or(parsed.mime),
        format_id: explicit.format_id.or(parsed.format_id),
        format_subtype: explicit.format_subtype.or(parsed.format_subtype),
        model_family: explicit.model_family.or(parsed.model_family),
        model_action: explicit.model_action.or(parsed.model_action),
        model_skin: explicit.model_skin.or(parsed.model_skin),
        model_expression: explicit.model_expression.or(parsed.model_expression),
        model_material: explicit.model_material.or(parsed.model_material),
        model_motion_group: explicit.model_motion_group.or(parsed.model_motion_group),
        width: explicit.width.or(parsed.width),
        height: explicit.height.or(parsed.height),
        cell_size: explicit.cell_size.or(parsed.cell_size),
        transparent: explicit.transparent.or(parsed.transparent),
        has_alpha_channel: explicit.has_alpha_channel.or(parsed.has_alpha_channel),
        frame_structure_mode: explicit
            .frame_structure_mode
            .or(parsed.frame_structure_mode),
        slot_count: explicit.slot_count.or(parsed.slot_count),
        playback_frame_count: explicit
            .playback_frame_count
            .or(parsed.playback_frame_count),
        fps: explicit.fps.or(parsed.fps),
        loop_play: explicit.loop_play.or(parsed.loop_play),
        missing_fields: explicit.missing_fields.or(parsed.missing_fields),
        tags: explicit.tags.or(parsed.tags),
        collection_ids: explicit.collection_ids.or(parsed.collection_ids),
        series: explicit.series.or(parsed.series),
        rights_status: explicit.rights_status.or(parsed.rights_status),
        rights_review_status: explicit
            .rights_review_status
            .or(parsed.rights_review_status),
        rights_license_scope: explicit
            .rights_license_scope
            .or(parsed.rights_license_scope),
        rights_responsible_party: explicit
            .rights_responsible_party
            .or(parsed.rights_responsible_party),
        rights_missing_fields: explicit
            .rights_missing_fields
            .or(parsed.rights_missing_fields),
    }
}

fn understand_query(
    query: Option<&str>,
    explicit: &SearchFilters,
    groups: &[AliasGroup],
) -> Understanding {
    let Some(raw) = query.filter(|value| !value.trim().is_empty()) else {
        return Understanding {
            explicit_filters: explicit.clone(),
            effective_filters: explicit.clone(),
            ..Default::default()
        };
    };
    let mut parser = QueryParser::new(raw);
    let parsed_constraints = {
        // Tag fragments are opaque values; mask them before any constraint,
        // term or soft-intent parser can interpret their text.
        parser.parse_tags();
        parser.parse_dimensions();
        parser.parse_width_height_keywords();
        parser.parse_number_keyword(
            &[
                "frames per second",
                "frame per second",
                "帧每秒",
                "帧/秒",
                "fps",
                "帧率",
            ],
            false,
            |parser, value, _, _| {
                if value > 0.0 {
                    if parser.constraints.fps.is_none() {
                        parser.constraints.fps = Some(value);
                    }
                    true
                } else {
                    false
                }
            },
        );
        parser.parse_number_keyword(
            &[
                "playback frame count",
                "frame count",
                "frames count",
                "帧数",
            ],
            true,
            |parser, value, _, _| {
                if let Some(count) = QueryParser::integral(value) {
                    if parser.constraints.playback_frame_count.is_none() {
                        parser.constraints.playback_frame_count = Some(count);
                    }
                    true
                } else {
                    false
                }
            },
        );
        parser.parse_number_keyword(&["frames", "frame", "帧"], false, |parser, value, _, _| {
            if let Some(count) = QueryParser::integral(value) {
                if parser.constraints.playback_frame_count.is_none() {
                    parser.constraints.playback_frame_count = Some(count);
                }
                true
            } else {
                false
            }
        });
        parser.parse_number_keyword(
            &[
                "slot count",
                "个格子",
                "个槽位",
                "slots",
                "slot",
                "槽位",
                "槽",
                "格子",
                "格",
            ],
            true,
            |parser, value, _, _| {
                if let Some(count) = QueryParser::integral(value) {
                    if parser.constraints.slot_count.is_none() {
                        parser.constraints.slot_count = Some(count);
                    }
                    true
                } else {
                    false
                }
            },
        );
        parser.parse_phrases_with_flag(
            &[
                ("non-looping", false),
                ("non looping", false),
                ("not loop", false),
                ("no loop", false),
                ("loop=false", false),
                ("loop:false", false),
                ("play once", false),
                ("single play", false),
                ("once", false),
                ("不循环", false),
                ("非循环", false),
                ("不重复", false),
                ("单次播放", false),
                ("播放一次", false),
                ("一次播放", false),
                ("单次", false),
                ("一次", false),
                ("循环播放", true),
                ("可循环", true),
                ("反复播放", true),
                ("loop=true", true),
                ("loop:true", true),
                ("looping", true),
                ("loop", true),
                ("循环", true),
            ],
            |parser, flag| {
                if parser.constraints.loop_play.is_none() {
                    parser.constraints.loop_play = Some(flag);
                }
            },
        );
        parser.parse_phrases_with_flag(
            &[
                ("not transparent", false),
                ("no transparency", false),
                ("不透明", false),
                ("无透明", false),
                ("非透明", false),
                ("opaque", false),
                ("透明", true),
                ("transparent", true),
                ("transparency", true),
            ],
            |parser, flag| {
                if parser.constraints.transparent.is_none() {
                    parser.constraints.transparent = Some(flag);
                }
            },
        );
        parser.parse_mode_and_class();
        parser.constraints.clone()
    };
    let residual = parser.residual();
    let (mut terms, mut alias_matches) = extract_terms(&residual, groups);
    let (soft_intents, frame_stage, frame_direction) = extract_soft_intents(&residual);
    for alias in scan_alias_terms(&residual, groups) {
        if !alias_matches.iter().any(|existing| {
            existing.canonical == alias.canonical && existing.matched == alias.matched
        }) {
            alias_matches.push(alias.clone());
        }
        push_term(&mut terms, &alias.canonical);
    }
    alias_matches.sort_by(|left, right| {
        left.canonical
            .cmp(&right.canonical)
            .then_with(|| left.matched.cmp(&right.matched))
    });
    let effective_filters = merge_filters(explicit.clone(), parsed_constraints.clone());
    let semantic_query = if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    };
    Understanding {
        terms,
        explicit_filters: explicit.clone(),
        parsed_constraints,
        effective_filters,
        soft_intents,
        alias_matches,
        frame_stage,
        frame_direction,
        semantic_query,
    }
}

// ---------------------------------------------------------------------------
// Request parsing
// ---------------------------------------------------------------------------

pub(crate) struct ParsedPreview {
    pub(crate) kind: PreviewKind,
    pub(crate) background: PreviewBackground,
    pub(crate) inline: bool,
    pub(crate) columns: Option<u32>,
}

struct ParsedSearch {
    query: Option<String>,
    filters: SearchFilters,
    limit: u32,
    cursor: Option<String>,
    preview: Option<ParsedPreview>,
    result_level: SearchResultLevel,
}

pub(crate) fn parse_preview_request(raw: &Value) -> Result<ParsedPreview, ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid(
            "preview must be an object",
            "preview",
            "invalid_type",
        ));
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "kind" | "background" | "inline" | "columns") {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                format!("unknown preview field `{key}`"),
            )
            .with_detail("field", key.clone())
            .with_detail("reason", "unknown_field"));
        }
    }
    let kind_value = object
        .get("kind")
        .ok_or_else(|| invalid("missing field `kind` in preview", "kind", "missing_field"))?;
    let Some(kind_text) = kind_value.as_str() else {
        return Err(invalid(
            "preview kind must be a string",
            "kind",
            "invalid_type",
        ));
    };
    let kind = match kind_text {
        "contact_sheet" => PreviewKind::ContactSheet,
        "filmstrip" => PreviewKind::Filmstrip,
        _ => {
            return Err(invalid(
                "preview kind must be contact_sheet or filmstrip",
                "kind",
                "invalid_value",
            ));
        }
    };
    let background = match object.get("background") {
        None => PreviewBackground::Checkerboard,
        Some(value) => {
            let Some(text) = value.as_str() else {
                return Err(invalid(
                    "preview background must be a string",
                    "background",
                    "invalid_type",
                ));
            };
            match text {
                "checkerboard" => PreviewBackground::Checkerboard,
                "light" => PreviewBackground::Light,
                "dark" => PreviewBackground::Dark,
                _ => {
                    return Err(invalid(
                        "invalid preview background",
                        "background",
                        "invalid_value",
                    ));
                }
            }
        }
    };
    let inline = match object.get("inline") {
        None => false,
        Some(value) => {
            let Some(flag) = value.as_bool() else {
                return Err(invalid(
                    "preview inline must be a boolean",
                    "inline",
                    "invalid_type",
                ));
            };
            flag
        }
    };
    let columns = match object.get("columns") {
        None => None,
        Some(value) => {
            let Some(number) = value.as_u64() else {
                return Err(invalid(
                    "preview columns must be an integer",
                    "columns",
                    "invalid_type",
                ));
            };
            if !(1..=16).contains(&number) {
                return Err(invalid(
                    "columns must be between 1 and 16",
                    "columns",
                    "out_of_range",
                ));
            }
            Some(number as u32)
        }
    };
    if kind == PreviewKind::Filmstrip && columns.is_some() {
        return Err(invalid(
            "columns is only allowed for contact_sheet previews",
            "columns",
            "columns_not_allowed",
        ));
    }
    Ok(ParsedPreview {
        kind,
        background,
        inline,
        columns: if kind == PreviewKind::ContactSheet {
            Some(columns.unwrap_or(4))
        } else {
            None
        },
    })
}

fn parse_search_params(values: &Value) -> Result<ParsedSearch, ApiError> {
    let Some(object) = values.as_object() else {
        return Err(
            params::invalid_params("params must be an object").with_detail("field", "params")
        );
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "query" | "filters" | "limit" | "cursor" | "preview" | "result_level"
        ) {
            return Err(params::unknown_field(key, "assets.search params"));
        }
    }
    let query = match object.get("query") {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => {
            return Err(invalid("query must be a string", "query", "invalid_type"));
        }
    };
    let filters = match object.get("filters") {
        None => SearchFilters::default(),
        Some(value) => parse_filters(value)?,
    };
    let limit = match object.get("limit") {
        None => DEFAULT_SEARCH_LIMIT,
        Some(value) => {
            let Some(number) = value.as_u64() else {
                return Err(invalid("limit must be an integer", "limit", "invalid_type"));
            };
            if number == 0 || number > MAX_SEARCH_LIMIT as u64 {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    format!("limit must be between 1 and {MAX_SEARCH_LIMIT}"),
                )
                .with_detail("field", "limit")
                .with_detail("reason", "out_of_range")
                .with_detail("min", 1)
                .with_detail("max", MAX_SEARCH_LIMIT));
            }
            number as u32
        }
    };
    let cursor = match object.get("cursor") {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => {
            return Err(invalid("cursor must be a string", "cursor", "invalid_type"));
        }
    };
    let preview = match object.get("preview") {
        None => None,
        Some(value) => Some(parse_preview_request(value)?),
    };
    let result_level = match object.get("result_level") {
        None => SearchResultLevel::Asset,
        Some(value) => {
            let Some(text) = value.as_str() else {
                return Err(invalid(
                    "result_level must be a string",
                    "result_level",
                    "invalid_type",
                ));
            };
            match text {
                "asset" => SearchResultLevel::Asset,
                "frame" => SearchResultLevel::Frame,
                _ => {
                    return Err(invalid(
                        "result_level must be asset or frame",
                        "result_level",
                        "invalid_value",
                    ));
                }
            }
        }
    };
    // Validate DTO deserialization too so any future DTO drift is caught.
    let _: SearchParams =
        serde_json::from_value(values.clone()).map_err(params::map_serde_error)?;
    Ok(ParsedSearch {
        query,
        filters,
        limit,
        cursor,
        preview,
        result_level,
    })
}

// ---------------------------------------------------------------------------
// Cursor
// ---------------------------------------------------------------------------

#[derive(Default)]
struct SearchCursor {
    offset: u64,
    prefix: Option<String>,
    keyset: Option<KeysetCursor>,
}

/// Continuation point of a structured listing by `asset_id` (and frame key
/// for frame-level results).
struct KeysetCursor {
    asset_id: String,
    frame_order: Option<u64>,
    frame_key: Option<String>,
}

fn keyset_mode_requested(query: &Option<String>, filters: &SearchFilters) -> bool {
    query.as_deref().is_none_or(|text| text.trim().is_empty())
        && filters
            .missing_fields
            .as_ref()
            .is_some_and(|fields| !fields.is_empty())
}

fn cursor_payload(
    query: &Option<String>,
    filters: &SearchFilters,
    limit: u32,
    result_level: SearchResultLevel,
    offset: u64,
    access_generation: u64,
) -> Value {
    json!({
        "v": SEARCH_CURSOR_VERSION,
        "o": offset,
        "q": serde_json::to_value(query).unwrap_or(Value::Null),
        "f": serde_json::to_value(filters).unwrap_or(Value::Null),
        "l": limit,
        "r": serde_json::to_value(result_level).unwrap_or(Value::Null),
        "g": access_generation,
    })
}

fn encode_cursor(library_id: &str, payload: &Value) -> String {
    let checksum = sha256_hex(format!(
        "shiori-search-cursor-v1\n{library_id}\n{}",
        store::canonical_json(payload)
    ));
    let envelope = json!({ "d": payload, "c": checksum });
    let bytes = serde_json::to_vec(&envelope).unwrap_or_default();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn keyset_cursor_payload(
    query: &Option<String>,
    filters: &SearchFilters,
    limit: u32,
    result_level: SearchResultLevel,
    last_asset_id: &str,
    last_frame: Option<(u64, &str)>,
    access_generation: u64,
) -> Value {
    let mut payload = serde_json::Map::new();
    payload.insert("v".to_string(), json!(SEARCH_CURSOR_VERSION));
    payload.insert("g".to_string(), json!(access_generation));
    payload.insert(
        "q".to_string(),
        serde_json::to_value(query).unwrap_or(Value::Null),
    );
    payload.insert(
        "f".to_string(),
        serde_json::to_value(filters).unwrap_or(Value::Null),
    );
    payload.insert("l".to_string(), json!(limit));
    payload.insert(
        "r".to_string(),
        serde_json::to_value(result_level).unwrap_or(Value::Null),
    );
    payload.insert("m".to_string(), json!("keyset"));
    payload.insert("a".to_string(), json!(last_asset_id));
    if let Some((order, key)) = last_frame {
        payload.insert("fo".to_string(), json!(order));
        payload.insert("fk".to_string(), json!(key));
    }
    Value::Object(payload)
}

#[allow(clippy::too_many_arguments)]
fn decode_cursor(
    library_id: &str,
    cursor: &str,
    query: &Option<String>,
    filters: &SearchFilters,
    limit: u32,
    result_level: SearchResultLevel,
    keyset_mode: bool,
    access_generation: u64,
) -> Result<SearchCursor, ApiError> {
    let invalid_cursor = || invalid("invalid cursor", "cursor", "invalid_cursor");
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cursor.as_bytes())
        .map_err(|_| invalid_cursor())?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid_cursor())?;
    let Some(object) = value.as_object() else {
        return Err(invalid_cursor());
    };
    if object.len() != 2 {
        return Err(invalid_cursor());
    }
    let Some(payload) = object.get("d") else {
        return Err(invalid_cursor());
    };
    let Some(checksum) = object.get("c").and_then(Value::as_str) else {
        return Err(invalid_cursor());
    };
    let expected = sha256_hex(format!(
        "shiori-search-cursor-v1\n{library_id}\n{}",
        store::canonical_json(payload)
    ));
    if checksum != expected {
        return Err(invalid_cursor());
    }
    let Some(fields) = payload.as_object() else {
        return Err(invalid_cursor());
    };
    if fields.get("v").and_then(Value::as_u64) != Some(SEARCH_CURSOR_VERSION as u64) {
        return Err(invalid_cursor());
    }
    let query_expected = serde_json::to_value(query).unwrap_or(Value::Null);
    let filters_expected = serde_json::to_value(filters).unwrap_or(Value::Null);
    let result_level_expected = serde_json::to_value(result_level).unwrap_or(Value::Null);
    let query_matches = fields
        .get("q")
        .map(|value| store::canonical_json(value) == store::canonical_json(&query_expected))
        .unwrap_or(false);
    let filters_match = fields
        .get("f")
        .map(|value| store::canonical_json(value) == store::canonical_json(&filters_expected))
        .unwrap_or(false);
    let limit_matches = fields.get("l").and_then(Value::as_u64) == Some(limit as u64);
    let result_level_matches = fields
        .get("r")
        .map(|value| store::canonical_json(value) == store::canonical_json(&result_level_expected))
        .unwrap_or(false);
    let access_generation_matches =
        fields.get("g").and_then(Value::as_u64) == Some(access_generation);
    if !query_matches
        || !filters_match
        || !limit_matches
        || !result_level_matches
        || !access_generation_matches
    {
        return Err(invalid_cursor());
    }
    match fields.get("m").and_then(Value::as_str) {
        Some("keyset") => {
            if !keyset_mode || fields.contains_key("o") || fields.contains_key("p") {
                return Err(invalid_cursor());
            }
            let Some(asset_id) = fields
                .get("a")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
            else {
                return Err(invalid_cursor());
            };
            let frame_order = match fields.get("fo") {
                None => None,
                Some(value) => Some(value.as_u64().ok_or_else(invalid_cursor)?),
            };
            let frame_key = match fields.get("fk") {
                None => None,
                Some(value) => Some(
                    value
                        .as_str()
                        .filter(|value| !value.is_empty())
                        .ok_or_else(invalid_cursor)?
                        .to_string(),
                ),
            };
            if result_level == SearchResultLevel::Frame
                && (frame_order.is_none() || frame_key.is_none())
            {
                return Err(invalid_cursor());
            }
            if result_level == SearchResultLevel::Asset
                && (frame_order.is_some() || frame_key.is_some())
            {
                return Err(invalid_cursor());
            }
            Ok(SearchCursor {
                offset: 0,
                prefix: None,
                keyset: Some(KeysetCursor {
                    asset_id: asset_id.to_string(),
                    frame_order,
                    frame_key,
                }),
            })
        }
        None => {
            if keyset_mode {
                return Err(invalid_cursor());
            }
            let offset = fields
                .get("o")
                .and_then(Value::as_u64)
                .ok_or_else(invalid_cursor)?;
            let prefix = match fields.get("p") {
                None => None,
                Some(Value::String(value))
                    if value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) =>
                {
                    Some(value.clone())
                }
                _ => return Err(invalid_cursor()),
            };
            Ok(SearchCursor {
                offset,
                prefix,
                keyset: None,
            })
        }
        Some(_) => Err(invalid_cursor()),
    }
}

// ---------------------------------------------------------------------------
// Cards and previews
// ---------------------------------------------------------------------------

pub(crate) fn facts_for(candidate: &Candidate, matched_sequence: Option<&str>) -> SearchFacts {
    let facts = &candidate.version.technical_facts;
    let summary = &candidate.version.summary;
    let sequence = matched_sequence.and_then(|name| {
        candidate
            .version
            .sequences
            .iter()
            .find(|sequence| sequence.name == name)
    });
    let (playback_frame_count, fps, frame_durations_ms, total_duration_ms, loop_play) =
        match sequence {
            Some(sequence) => {
                let total = if let Some(fps) = sequence.fps {
                    (fps > 0.0).then_some(sequence.frames.len() as f64 * 1000.0 / fps)
                } else {
                    sequence
                        .frame_durations_ms
                        .as_ref()
                        .map(|durations| durations.iter().map(|d| *d as u64).sum::<u64>() as f64)
                };
                (
                    Some(sequence.frames.len() as u32),
                    sequence.fps,
                    sequence.frame_durations_ms.clone(),
                    total,
                    Some(sequence.loop_play),
                )
            }
            None => (
                summary.playback_frame_count,
                summary.fps,
                summary.frame_durations_ms.clone(),
                summary.total_duration_ms,
                summary.loop_play,
            ),
        };
    SearchFacts {
        source_width: facts.source_width,
        source_height: facts.source_height,
        cell_width: summary.cell_width,
        cell_height: summary.cell_height,
        frame_structure_mode: summary.mode,
        slot_count: summary.slot_count,
        empty_slot_count: summary.empty_slot_count,
        playback_frame_count,
        fps,
        frame_durations_ms,
        total_duration_ms,
        loop_play,
        has_alpha_channel: facts.has_alpha_channel,
        transparent_pixel_count: facts.transparent_pixel_count,
        is_fully_opaque: facts.is_fully_opaque,
    }
}

struct PendingPreviewIndex {
    manifest: PreviewManifest,
    content_sha256: String,
}

pub(crate) struct CardWork {
    pub(crate) candidate_index: usize,
    pub(crate) card: SearchCard,
}

pub(crate) fn push_unique(reasons: &mut Vec<String>, reason: &str) {
    if !reasons.iter().any(|existing| existing == reason) {
        reasons.push(reason.to_string());
    }
}

fn upsert_preview_index(
    conn: &Connection,
    manifest: &PreviewManifest,
    content_sha256: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    let relative_path = preview::preview_relative_path(&manifest.preview_id);
    let manifest_json = serde_json::to_string(manifest)
        .map_err(|error| db::internal_error("preview manifest encode", error))?;
    db::map_db(
        "search preview index upsert",
        conn.execute(
            "INSERT INTO derived_outputs(
                cache_key, output_kind, asset_id, version_id, processor_id,
                processor_version, relative_path, content_sha256, generated_at,
                manifest_json
             ) VALUES (?1, 'preview', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(cache_key) DO UPDATE SET
                output_kind = 'preview',
                asset_id = excluded.asset_id,
                version_id = excluded.version_id,
                processor_id = excluded.processor_id,
                processor_version = excluded.processor_version,
                relative_path = excluded.relative_path,
                content_sha256 = CASE
                    WHEN excluded.content_sha256 != '' THEN excluded.content_sha256
                    ELSE derived_outputs.content_sha256
                END,
                generated_at = excluded.generated_at,
                manifest_json = excluded.manifest_json",
            params![
                manifest.preview_id,
                manifest.asset_id,
                manifest.version_id,
                manifest.processor.id,
                manifest.processor.version,
                relative_path,
                content_sha256,
                now_text,
                manifest_json,
            ],
        ),
    )?;
    Ok(())
}

pub(crate) struct PreviewApplyResult {
    pub(crate) inline_requested: bool,
    pub(crate) inline_omitted: bool,
}

pub(crate) fn apply_search_previews(
    state: &CoreState,
    request: &ParsedPreview,
    cards: &mut [CardWork],
    candidates: &[Candidate],
    derived_paused: bool,
    truncation_reasons: &mut Vec<String>,
) -> Result<PreviewApplyResult, ApiError> {
    let mut pending: Vec<PendingPreviewIndex> = Vec::new();
    let mut inline_omitted = false;
    let mut inline_base64_total: usize = 0;
    let root = state.library.root();

    for work in cards.iter_mut() {
        let candidate = &candidates[work.candidate_index];
        if request.kind == PreviewKind::Filmstrip && candidate.version.sequences.is_empty() {
            if request.inline {
                inline_omitted = true;
                push_unique(truncation_reasons, "inline_preview_unavailable");
            }
            continue;
        }
        let selection = match preview::select_frames(
            &candidate.version.frame_map,
            &candidate.version.sequences,
            candidate.version.default_sequence.as_deref(),
            request.kind,
            work.card.matched_sequence.as_deref(),
            None,
            request.columns,
        ) {
            Ok(selection) => selection,
            Err(_) => {
                if request.inline {
                    inline_omitted = true;
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                }
                continue;
            }
        };
        if selection.frames.is_empty() {
            if request.inline {
                inline_omitted = true;
                push_unique(truncation_reasons, "inline_preview_unavailable");
            }
            continue;
        }
        let processor = match processor::selected_processor(request.kind) {
            Ok(processor) => processor,
            Err(_) => {
                if request.inline {
                    inline_omitted = true;
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                }
                continue;
            }
        };
        let file_infos = match preview::version_preview_file_infos(&candidate.version) {
            Ok(infos) => infos,
            Err(_) => {
                if request.inline {
                    inline_omitted = true;
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                }
                continue;
            }
        };
        let identity_input = PreviewIdentityInput {
            asset_id: &candidate.asset_id,
            version_id: &candidate.version.version_id,
            kind: request.kind,
            background: request.background,
            sequence: selection.sequence.as_ref(),
            frames: &selection.frames,
            columns: selection.columns,
            processor: &processor,
            draft: None,
            files: &file_infos,
        };
        let identity = match preview::preview_identity(&identity_input) {
            Ok(identity) => identity,
            Err(_) => {
                if request.inline {
                    inline_omitted = true;
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                }
                continue;
            }
        };
        work.card.preview_ref = Some(PreviewRef {
            preview_id: identity.preview_id.clone(),
            kind: request.kind,
            background: request.background,
            asset_id: candidate.asset_id.clone(),
            version_id: candidate.version.version_id.clone(),
        });
        if derived_paused {
            if request.inline {
                inline_omitted = true;
                push_unique(truncation_reasons, "inline_preview_not_ready");
            }
            continue;
        }
        let files = match preview::load_version_preview_files(root, &candidate.version) {
            Ok(files) => files,
            Err(_) => {
                if request.inline {
                    inline_omitted = true;
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                }
                continue;
            }
        };
        let input = PreviewInput {
            asset_id: candidate.asset_id.clone(),
            version_id: candidate.version.version_id.clone(),
            kind: request.kind,
            background: request.background,
            sequence: selection.sequence,
            manifest_sequence: selection.manifest_sequence,
            frames: selection.frames,
            columns: selection.columns,
            processor: processor.clone(),
            draft: None,
            files: &files,
        };
        let plan = match preview::plan_preview(&input) {
            Ok(plan) => plan,
            Err(_) => {
                if request.inline {
                    inline_omitted = true;
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                }
                continue;
            }
        };
        let manifest = plan.manifest.clone();
        work.card.preview_ref = Some(PreviewRef {
            preview_id: manifest.preview_id.clone(),
            kind: manifest.kind,
            background: manifest.background,
            asset_id: manifest.asset_id.clone(),
            version_id: manifest.version_id.clone(),
        });
        if request.inline {
            let bytes = match preview::render_plan_png(&plan, &files) {
                Ok(bytes) => bytes,
                Err(_) => {
                    inline_omitted = true;
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                    pending.push(PendingPreviewIndex {
                        manifest,
                        content_sha256: String::new(),
                    });
                    continue;
                }
            };
            let data_base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            if inline_base64_total.saturating_add(data_base64.len())
                > MAX_INLINE_PREVIEW_BASE64_BYTES
            {
                inline_omitted = true;
                push_unique(truncation_reasons, "preview_budget_exceeded");
                pending.push(PendingPreviewIndex {
                    manifest,
                    content_sha256: String::new(),
                });
                continue;
            }
            if preview::write_preview_cache(root, &manifest.preview_id, &bytes).is_err() {
                inline_omitted = true;
                push_unique(truncation_reasons, "inline_preview_unavailable");
                pending.push(PendingPreviewIndex {
                    manifest,
                    content_sha256: String::new(),
                });
                continue;
            }
            inline_base64_total = inline_base64_total.saturating_add(data_base64.len());
            let image_sha256 = sha256_hex(&bytes);
            let inline = InlinePreview {
                preview: manifest.clone(),
                mime: "image/png".to_string(),
                byte_length: bytes.len() as u64,
                image_sha256: image_sha256.clone(),
                data_base64,
            };
            work.card.inline_preview = Some(inline);
            pending.push(PendingPreviewIndex {
                manifest,
                content_sha256: image_sha256,
            });
        } else {
            pending.push(PendingPreviewIndex {
                manifest,
                content_sha256: String::new(),
            });
        }
    }

    if !pending.is_empty() {
        let now_text = now_rfc3339();
        let conn = state.db.lock();
        for entry in &pending {
            upsert_preview_index(&conn, &entry.manifest, &entry.content_sha256, &now_text)?;
        }
    }
    Ok(PreviewApplyResult {
        inline_requested: request.inline,
        inline_omitted,
    })
}

// ---------------------------------------------------------------------------
// assets.search
// ---------------------------------------------------------------------------

pub fn search(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    search_for_session(state, values, &crate::dispatch::AuthContext::Admin)
}

pub(crate) fn search_for_session(
    state: &CoreState,
    values: &Value,
    auth: &crate::dispatch::AuthContext,
) -> (Result<Value, ApiError>, bool) {
    (search_inner(state, values, auth), false)
}

pub(crate) struct CompareQueryOutput {
    pub(crate) asset_ids: Vec<String>,
    pub(crate) provider_calls: u64,
    pub(crate) cost_cents: u64,
    pub(crate) notes: Vec<String>,
    pub(crate) hard_constraint_violations: u64,
}

/// Runs the normal retrieval pipeline with one embedding space overridden for
/// frozen-sample index comparison. The active index head is never modified.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_compare_query(
    state: &CoreState,
    task_kind: TaskKind,
    space: &CompareSpaceOverride,
    query: Option<&str>,
    filters: &SearchFilters,
    limit: u32,
    must_exclude: &[String],
) -> Result<CompareQueryOutput, ApiError> {
    let overrides = SnapshotOverrides {
        text: (task_kind == TaskKind::TextEmbedding).then_some(space.clone()),
        visual: (task_kind == TaskKind::VisualEmbedding).then_some(space.clone()),
    };
    let parsed = ParsedSearch {
        query: query.map(str::to_string),
        filters: filters.clone(),
        limit,
        cursor: None,
        preview: None,
        result_level: SearchResultLevel::Asset,
    };
    let mut calls = SearchCalls {
        session_id: None,
        ..Default::default()
    };
    for _ in 0..3 {
        let mut snapshot = {
            let conn = state.db.lock();
            load_snapshot_with_overrides(&conn, Some(&overrides))?
        };
        let result = search_snapshot(
            state,
            &parsed,
            &SearchCursor::default(),
            &mut snapshot,
            &mut calls,
        );
        let stable = {
            let conn = state.db.lock();
            snapshot_state_matches(&conn, &snapshot, Some(&overrides))?
        };
        if !stable {
            continue;
        }
        let value = result?;
        let result: SearchResult = serde_json::from_value(value)
            .map_err(|error| db::internal_error("compare decode", error))?;
        let must_exclude: HashSet<&str> = must_exclude.iter().map(String::as_str).collect();
        let mut asset_ids = Vec::with_capacity(result.items.len());
        let mut violations = 0u64;
        for card in &result.items {
            asset_ids.push(card.asset_id.clone());
            let forbidden = must_exclude.contains(card.asset_id.as_str());
            let filter_violation = match snapshot
                .candidates
                .iter()
                .find(|candidate| candidate.asset_id == card.asset_id)
            {
                Some(candidate) => {
                    !evaluate_filters(
                        candidate,
                        &result.interpretation.effective_filters,
                        &snapshot.normalizer,
                    )
                    .matched
                }
                None => true,
            };
            if forbidden || filter_violation {
                violations += 1;
            }
        }
        return Ok(CompareQueryOutput {
            asset_ids,
            provider_calls: calls.provider_calls,
            cost_cents: calls.cost_cents,
            notes: result.retrieval.notes,
            hard_constraint_violations: violations,
        });
    }
    Err(
        ApiError::new(ErrorCode::Conflict, "catalog changed during compare query")
            .with_detail("reason", "search_snapshot_changed"),
    )
}

struct CachedEmbedding {
    provider: analysis::ProviderIdentity,
    space_id: Option<String>,
    head_generation: Option<u32>,
    query: String,
    outcome: analysis::QueryOutcome,
}

#[derive(Default)]
struct SearchCalls<'a> {
    session_id: Option<&'a str>,
    text: Option<CachedEmbedding>,
    visual: Option<CachedEmbedding>,
    rerank_attempted: bool,
    provider_calls: u64,
    cost_cents: u64,
}

fn append_space_context(
    mut outcome: analysis::QueryOutcome,
    space_id: Option<&str>,
    head_generation: Option<u32>,
) -> analysis::QueryOutcome {
    let suffix = space_note_suffix(space_id, head_generation);
    if !suffix.is_empty()
        && let Some(note) = outcome.note.take()
    {
        outcome.note = Some(format!("{note}{suffix}"));
    }
    outcome
}

impl SearchCalls<'_> {
    fn record_outcome(&mut self, outcome: &analysis::QueryOutcome) {
        self.provider_calls = self.provider_calls.saturating_add(outcome.provider_calls);
        self.cost_cents = self.cost_cents.saturating_add(outcome.cost_cents);
    }

    // A retry may change the candidate set, but it must not bill a second call
    // or compare a query vector against a different model's vector space.
    fn embedding(
        &mut self,
        state: &CoreState,
        modality: analysis::QueryModality,
        providers: &SearchProviders,
        query: &str,
    ) -> analysis::QueryOutcome {
        let (provider, space_id, head_generation, explicit) = match modality {
            analysis::QueryModality::Text => (
                providers.text.as_ref(),
                providers.text_space_id.as_deref(),
                providers.text_head_generation,
                providers.text_explicit,
            ),
            analysis::QueryModality::Visual => (
                providers.visual.as_ref(),
                providers.visual_space_id.as_deref(),
                providers.visual_head_generation,
                providers.visual_explicit,
            ),
            analysis::QueryModality::Multimodal => (
                providers.visual.as_ref(),
                providers.visual_space_id.as_deref(),
                providers.visual_head_generation,
                providers.visual_explicit,
            ),
        };
        let Some(provider) = provider else {
            return analysis::QueryOutcome::unavailable(modality, "provider_missing");
        };
        let (outcome, called) = match modality {
            analysis::QueryModality::Text => Self::embedding_slot(
                &mut self.text,
                state,
                modality,
                provider,
                space_id,
                head_generation,
                explicit,
                query,
                self.session_id,
            ),
            analysis::QueryModality::Visual | analysis::QueryModality::Multimodal => {
                Self::embedding_slot(
                    &mut self.visual,
                    state,
                    modality,
                    provider,
                    space_id,
                    head_generation,
                    explicit,
                    query,
                    self.session_id,
                )
            }
        };
        if called {
            self.record_outcome(&outcome);
        }
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    fn embedding_slot(
        slot: &mut Option<CachedEmbedding>,
        state: &CoreState,
        modality: analysis::QueryModality,
        provider: &analysis::ProviderIdentity,
        space_id: Option<&str>,
        head_generation: Option<u32>,
        explicit: bool,
        query: &str,
        session_id: Option<&str>,
    ) -> (analysis::QueryOutcome, bool) {
        if let Some(cached) = slot.as_ref() {
            if &cached.provider != provider
                || cached.query != query
                || cached.space_id.as_deref() != space_id
                || cached.head_generation != head_generation
            {
                return (
                    analysis::QueryOutcome::unavailable(modality, "query_input_changed"),
                    false,
                );
            }
            return (cached.outcome.clone(), false);
        }
        let outcome = append_space_context(
            analysis::query_provider(
                state,
                modality,
                query,
                provider,
                space_id,
                head_generation,
                explicit,
                session_id,
                &[],
            ),
            space_id,
            head_generation,
        );
        *slot = Some(CachedEmbedding {
            provider: provider.clone(),
            space_id: space_id.map(str::to_string),
            head_generation,
            query: query.to_owned(),
            outcome: outcome.clone(),
        });
        (outcome, true)
    }
}

struct FilterMatch {
    candidate_index: usize,
    matched_sequence: Option<String>,
    filter_reasons: Vec<HitReason>,
}

#[derive(Debug, Clone)]
pub(crate) struct SequenceFrameInfo {
    pub(crate) frame_key: String,
    pub(crate) track_id: Option<String>,
    pub(crate) timed: Option<TimedSearchFrame>,
    pub(crate) sequence: Option<String>,
    pub(crate) order: usize,
    pub(crate) frame_index: u32,
    pub(crate) frame_label: u32,
    pub(crate) time_ms: Option<f64>,
    pub(crate) height: u32,
}

impl SequenceFrameInfo {
    pub(crate) fn search_key(&self) -> String {
        match self.track_id.as_deref() {
            Some(track_id) => analysis::timed_analysis_frame_key(track_id, &self.frame_key),
            None => self.frame_key.clone(),
        }
    }
}

pub(crate) struct ScoredAsset {
    pub(crate) candidate_index: usize,
    pub(crate) final_score: f64,
    pub(crate) fused_score: f64,
    pub(crate) evidence_score: f64,
    pub(crate) lexical_score: i64,
    pub(crate) vector_similarity: Option<f64>,
    pub(crate) matched_sequence: Option<String>,
    pub(crate) matched_frame_key: Option<String>,
    pub(crate) reasons: Vec<HitReason>,
    pub(crate) content_locations: Option<Vec<shiori_api::ContentLocation>>,
    pub(crate) timed_matches: Vec<TimedMatch>,
}

struct ScoredFrame {
    candidate_index: usize,
    frame: SequenceFrameInfo,
    final_score: f64,
    fused_score: f64,
    evidence_score: f64,
    lexical_score: i64,
    vector_similarity: Option<f64>,
    reasons: Vec<HitReason>,
}

#[derive(Debug, Clone, Copy)]
struct ResultConfidence {
    fused: f64,
    evidence: f64,
    lexical: i64,
    vector_similarity: Option<f64>,
}

impl ResultConfidence {
    /// Low confidence only when no signal (lexical, vector, evidence or
    /// multi-route fusion) clears its stable threshold.
    fn is_low(&self) -> bool {
        let lexical_strong = self.lexical >= LOW_CONFIDENCE_SCORE;
        let fused_strong = self.fused >= LOW_CONFIDENCE_FUSED_SCORE;
        let evidence_strong = self.evidence >= LOW_CONFIDENCE_EVIDENCE_SCORE;
        let vector_strong = self
            .vector_similarity
            .is_some_and(|similarity| similarity >= LOW_CONFIDENCE_VECTOR_SIMILARITY);
        !(lexical_strong || fused_strong || evidence_strong || vector_strong)
    }
}

pub(crate) fn hit_reason(
    kind: HitReasonKind,
    field: impl Into<String>,
    detail: impl Into<String>,
) -> HitReason {
    HitReason {
        kind,
        field: field.into(),
        detail: detail.into(),
    }
}

fn dedup_reasons(reasons: Vec<HitReason>) -> Vec<HitReason> {
    let mut output = Vec::new();
    for reason in reasons {
        if !output.iter().any(|existing: &HitReason| {
            existing.kind == reason.kind
                && existing.field == reason.field
                && existing.detail == reason.detail
        }) {
            output.push(reason);
        }
    }
    output
}

pub(crate) fn cosine_similarity(left: &[f32], right: &[f32]) -> Option<f64> {
    if left.len() != right.len() || left.is_empty() {
        return None;
    }
    let mut dot = 0.0f64;
    let mut left_norm = 0.0f64;
    let mut right_norm = 0.0f64;
    for (l, r) in left.iter().zip(right.iter()) {
        let l = *l as f64;
        let r = *r as f64;
        dot += l * r;
        left_norm += l * l;
        right_norm += r * r;
    }
    if left_norm == 0.0 || right_norm == 0.0 {
        return Some(0.0);
    }
    let value = dot / (left_norm.sqrt() * right_norm.sqrt());
    value.is_finite().then_some(value)
}

pub(crate) fn near_duplicate(left: &Candidate, right: &Candidate) -> bool {
    if left.asset_class != right.asset_class
        || left.metadata != right.metadata
        || left.doc.ocr != right.doc.ocr
        || left.version.default_sequence != right.version.default_sequence
        || left.version.sequences != right.version.sequences
        || left.version.frame_map != right.version.frame_map
    {
        return false;
    }
    let (Some(a), Some(b)) = (&left.derived, &right.derived) else {
        return false;
    };
    // Both the feature manifest and the visual vectors follow FrameMap order.
    // A partial index cannot establish that the remaining frames are alike.
    let count = left
        .version
        .frame_map
        .frames
        .iter()
        .filter(|frame| !frame.empty)
        .count();
    if count == 0
        || [
            a.frames.len(),
            b.frames.len(),
            left.visual_vectors.len(),
            right.visual_vectors.len(),
        ]
        .iter()
        .any(|&len| len != count)
    {
        return false;
    }
    let same_geometry = a.frames.iter().zip(&b.frames).all(|(a, b)| {
        a.frame_key == b.frame_key
            && a.visible_pixels == b.visible_pixels
            && a.subject_bbox == b.subject_bbox
            && a.dominant_colors == b.dominant_colors
            && (a.brightness - b.brightness).abs() <= 0.01
            && (a.contour_ratio - b.contour_ratio).abs() <= 0.01
    });
    same_geometry
        && left
            .visual_vectors
            .iter()
            .zip(&right.visual_vectors)
            .all(|((key_a, a), (key_b, b))| {
                key_a == key_b && cosine_similarity(a, b).is_some_and(|value| value >= 0.999)
            })
}

fn collapse_visual_duplicates(
    ranked: &mut Vec<ScoredAsset>,
    candidates: &[Candidate],
    visual_ranks: &HashMap<usize, usize>,
) {
    let mut groups: Vec<(usize, usize)> = Vec::new();
    ranked.retain(|hit| {
        let index = hit.candidate_index;
        if !visual_ranks.contains_key(&index) {
            return true;
        }
        if let Some((_, count)) = groups
            .iter_mut()
            .find(|(other, _)| near_duplicate(&candidates[*other], &candidates[index]))
        {
            *count += 1;
            return false;
        }
        groups.push((index, 0));
        true
    });
    for (index, count) in groups {
        if count > 0
            && let Some(hit) = ranked.iter_mut().find(|hit| hit.candidate_index == index)
        {
            hit.reasons.push(hit_reason(
                HitReasonKind::Derived,
                "near_duplicates",
                format!("merged {count} visually similar copies with matching playback"),
            ));
        }
    }
}

pub(crate) fn frame_lookup<'a>(version: &'a VersionRow, frame_key: &str) -> Option<&'a FrameView> {
    version
        .frame_map
        .frames
        .iter()
        .find(|frame| frame.key == frame_key)
}

pub(crate) fn sequence_by_name<'a>(
    version: &'a VersionRow,
    name: &str,
) -> Option<&'a SequenceView> {
    version
        .sequences
        .iter()
        .find(|sequence| sequence.name == name)
}

pub(crate) fn sequence_time_ms(sequence: &SequenceView, position: usize) -> Option<f64> {
    if let Some(fps) = sequence.fps {
        return (fps > 0.0).then_some(position as f64 * 1000.0 / fps);
    }
    let durations = sequence.frame_durations_ms.as_ref()?;
    if position == 0 {
        return Some(0.0);
    }
    if position > durations.len() {
        return None;
    }
    Some(
        durations
            .iter()
            .take(position)
            .map(|value| *value as f64)
            .sum(),
    )
}

/// Frame-level search candidates: non-empty frames from the matched/default
/// sequence (or all non-empty FrameMap slots). Empty slots remain part of
/// FrameMap/Sequence/preview identity but are excluded from frame retrieval.
fn candidate_frame_key_set(
    candidate: &Candidate,
    matched_sequence: Option<&str>,
) -> HashSet<String> {
    candidate_frames(candidate, matched_sequence)
        .into_iter()
        .map(|frame| frame.search_key())
        .collect()
}

pub(crate) fn candidate_frames(
    candidate: &Candidate,
    matched_sequence: Option<&str>,
) -> Vec<SequenceFrameInfo> {
    if candidate.asset_class == AssetClass::TimedMedia {
        let mut frames = Vec::new();
        let mut seen = HashSet::new();
        for (position, timed) in candidate.timed_frames.iter().enumerate() {
            if !seen.insert(timed.analysis_key()) {
                continue;
            }
            frames.push(SequenceFrameInfo {
                frame_key: timed.frame_key.clone(),
                track_id: Some(timed.track_id.clone()),
                timed: Some(timed.clone()),
                sequence: None,
                order: position,
                frame_index: timed.decode_index,
                frame_label: position as u32 + 1,
                time_ms: Some(timed.start_ms as f64),
                height: timed.height,
            });
        }
        return frames;
    }
    let version = &candidate.version;
    let sequence = matched_sequence
        .and_then(|name| sequence_by_name(version, name))
        .or_else(|| {
            version
                .default_sequence
                .as_deref()
                .and_then(|name| sequence_by_name(version, name))
        })
        .or_else(|| version.sequences.first());
    let mut frames = Vec::new();
    let mut seen = HashSet::new();
    if let Some(sequence) = sequence {
        for (position, frame_key) in sequence.frames.iter().enumerate() {
            if !seen.insert(frame_key.clone()) {
                continue;
            }
            let Some(frame) = frame_lookup(version, frame_key) else {
                continue;
            };
            // Empty slots stay in FrameMap, Sequence and previews, but are
            // not searchable frame candidates (no pixels/vectors/features).
            if frame.empty {
                continue;
            }
            frames.push(SequenceFrameInfo {
                frame_key: frame.key.clone(),
                track_id: None,
                timed: None,
                sequence: Some(sequence.name.clone()),
                order: position,
                frame_index: frame.index,
                frame_label: position as u32 + 1,
                time_ms: sequence_time_ms(sequence, position),
                height: frame.frame_size().height,
            });
        }
    } else {
        for (position, frame) in version.frame_map.frames.iter().enumerate() {
            if frame.empty || !seen.insert(frame.key.clone()) {
                continue;
            }
            frames.push(SequenceFrameInfo {
                frame_key: frame.key.clone(),
                track_id: None,
                timed: None,
                sequence: None,
                order: position,
                frame_index: frame.index,
                frame_label: frame.index + 1,
                time_ms: None,
                height: frame.frame_size().height,
            });
        }
    }
    frames
}

fn semantic_stage_frame(
    candidate: &Candidate,
    stage: &str,
    sequence: Option<&str>,
) -> Option<String> {
    if sequence.is_some() && sequence != candidate.version.default_sequence.as_deref() {
        return None;
    }
    let key = match stage {
        "start" => "start_frame",
        "peak" => "peak_frame",
        "fade" => "fade_frame",
        _ => return None,
    };
    candidate
        .semantic
        .as_ref()?
        .suggestion
        .get("stage_hints")?
        .get(key)?
        .as_str()
        .map(str::to_owned)
}

fn derived_stage_frame(candidate: &Candidate, stage: &str) -> Option<String> {
    let derived = candidate.derived.as_ref()?;
    let key = match stage {
        "start" => derived.stage_frames.start_frame.as_ref(),
        "peak" => derived.stage_frames.peak_frame.as_ref(),
        "fade" => derived.stage_frames.fade_frame.as_ref(),
        _ => None,
    }?;
    frame_lookup(&candidate.version, key).map(|_| key.clone())
}

fn resolve_stage_target(
    candidate: &Candidate,
    stage: &str,
    frames: &[SequenceFrameInfo],
) -> Option<(String, &'static str)> {
    if candidate.asset_class == AssetClass::StaticImage {
        return None;
    }
    if let Some(key) = semantic_stage_frame(candidate, stage, frames.first()?.sequence.as_deref())
        && frames.iter().any(|frame| frame.frame_key == key)
    {
        return Some((key, "semantic_hint"));
    }
    if let Some(key) = derived_stage_frame(candidate, stage)
        && frames.iter().any(|frame| frame.frame_key == key)
    {
        return Some((key, "derived"));
    }
    let key = match stage {
        "start" => frames.first()?.frame_key.clone(),
        "fade" => frames.last()?.frame_key.clone(),
        "peak" => {
            if let Some(representative) = &candidate.derived.as_ref()?.representative_frame
                && frames
                    .iter()
                    .any(|frame| &frame.frame_key == representative)
            {
                representative.clone()
            } else {
                frames.last()?.frame_key.clone()
            }
        }
        _ => return None,
    };
    Some((key, "sequence_order"))
}

fn intent_synonyms(value: &str) -> &'static [&'static str] {
    match value {
        "burst" => &["爆发", "burst", "explosion"],
        "effect" => &["特效", "effect", "effects", "vfx", "fx"],
        "impact" => &["受击", "hit", "impact"],
        "feedback" => &["反馈", "feedback"],
        "underfoot" => &[
            "角色脚下",
            "脚下",
            "underfoot",
            "character feet",
            "feet",
            "ground",
        ],
        "energy" => &["能量", "energy"],
        "spark" => &["火花", "spark"],
        "smoke" => &["烟雾", "smoke"],
        "magic" => &["魔法", "magic"],
        "cartoon" => &["卡通", "cartoon"],
        "pixel" => &["像素", "pixel"],
        _ => &[],
    }
}

fn text_contains_intent(normalized_text: &str, value: &str, term: &str) -> bool {
    for needle in intent_synonyms(value) {
        let normalized = normalize_text(needle);
        if !normalized.is_empty() && normalized_text.contains(&normalized) {
            return true;
        }
    }
    let normalized_term = normalize_text(term);
    !normalized_term.is_empty() && normalized_text.contains(&normalized_term)
}

fn color_intent_matches(intent: &str, colors: &[String]) -> Option<String> {
    for color in colors {
        let color_lower = color.to_lowercase();
        let matched = match intent {
            "gray-white" => matches!(color_lower.as_str(), "gray" | "white" | "gray-white"),
            "gray" => matches!(color_lower.as_str(), "gray" | "white" | "gray-white"),
            "white" => matches!(color_lower.as_str(), "white" | "gray-white"),
            _ => color_lower == intent,
        };
        if matched {
            return Some(color.clone());
        }
    }
    None
}

fn authoritative_text(doc: &LexicalDoc) -> String {
    normalize_text(&format!(
        "{} {} {} {} {}",
        doc.title,
        doc.tags.join(" "),
        doc.filename,
        doc.summary,
        doc.description
    ))
}

fn semantic_text(doc: &LexicalDoc) -> String {
    normalize_text(&format!(
        "{} {} {} {}",
        doc.semantic_summary,
        doc.semantic_description,
        doc.semantic_tags.join(" "),
        doc.semantic_scenes.join(" ")
    ))
}

fn ocr_text(doc: &LexicalDoc, frame_key: Option<&str>) -> String {
    normalize_text(
        &doc.ocr
            .iter()
            .filter(|entry| frame_key.is_none_or(|key| entry.frame_key == key))
            .map(|entry| entry.text.as_str())
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn combined_text(doc: &LexicalDoc, frame_key: Option<&str>) -> String {
    format!(
        "{} {} {}",
        authoritative_text(doc),
        semantic_text(doc),
        ocr_text(doc, frame_key)
    )
}

fn derived_feature_reason(candidate: &Candidate) -> Option<HitReason> {
    let derived = candidate.derived.as_ref()?;
    let bbox = derived
        .subject_bbox
        .map(|rect| format!("({},{},{},{})", rect.x, rect.y, rect.width, rect.height))
        .unwrap_or_else(|| "-".to_string());
    Some(hit_reason(
        HitReasonKind::Derived,
        "derived.features",
        format!(
            "transparency_ratio={:.4} brightness={:.4} contour_ratio={:.4} motion_direction={} representative_frame={} subject_bbox={}",
            derived.transparency_ratio,
            derived.brightness,
            derived.contour_ratio,
            if derived.motion_direction.is_empty() {
                "none"
            } else {
                derived.motion_direction.as_str()
            },
            derived.representative_frame.as_deref().unwrap_or("-"),
            bbox
        ),
    ))
}

fn intent_evidence(
    candidate: &Candidate,
    understanding: &Understanding,
    colors: &[String],
    bbox: Option<shiori_api::Rect>,
    frame_height: Option<u32>,
    frame_key: Option<&str>,
) -> (f64, Vec<HitReason>) {
    let mut score = 0.0f64;
    let mut reasons = Vec::new();
    let auth_text = authoritative_text(&candidate.doc);
    let sem_text = semantic_text(&candidate.doc);
    let all_text = combined_text(&candidate.doc, frame_key);
    let motion = candidate
        .derived
        .as_ref()
        .map(|derived| derived.motion_direction.as_str())
        .unwrap_or("");
    for intent in &understanding.soft_intents {
        match intent.kind.as_str() {
            "color" => {
                if let Some(matched) = color_intent_matches(&intent.value, colors) {
                    score += 0.15;
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "derived.dominant_colors",
                        format!(
                            "dominant colors include {matched} for color intent {}",
                            intent.value
                        ),
                    ));
                }
            }
            "direction" => {
                if motion == intent.value {
                    score += 0.15;
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "derived.motion_direction",
                        format!("derived motion direction {} matches intent", intent.value),
                    ));
                } else if text_contains_intent(&all_text, &intent.value, &intent.term) {
                    score += 0.05;
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "soft_intent",
                        format!("direction intent {} matched text evidence", intent.value),
                    ));
                }
            }
            "scenario" => {
                if intent.value == "underfoot"
                    && let (Some(bbox), Some(height)) = (bbox, frame_height)
                    && height > 0
                {
                    let center_y = bbox.y as f64 + bbox.height as f64 / 2.0;
                    if center_y > height as f64 * 0.6 {
                        score += 0.10;
                        reasons.push(hit_reason(
                            HitReasonKind::Derived,
                            "derived.subject_bbox",
                            format!(
                                "subject bbox center y {:.1} is in the lower region of frame height {}",
                                center_y, height
                            ),
                        ));
                    }
                }
                if !sem_text.is_empty()
                    && text_contains_intent(&sem_text, &intent.value, &intent.term)
                {
                    score += 0.08;
                    reasons.push(hit_reason(
                        HitReasonKind::Semantic,
                        "semantic_summary",
                        format!("semantic evidence matches scenario {}", intent.value),
                    ));
                } else if text_contains_intent(&auth_text, &intent.value, &intent.term) {
                    score += 0.06;
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "soft_intent",
                        format!("authoritative text matches scenario {}", intent.value),
                    ));
                }
            }
            "effect" | "usage" | "style" => {
                if !sem_text.is_empty()
                    && text_contains_intent(&sem_text, &intent.value, &intent.term)
                {
                    score += 0.08;
                    reasons.push(hit_reason(
                        HitReasonKind::Semantic,
                        "semantic_summary",
                        format!(
                            "semantic evidence matches {} intent {}",
                            intent.kind, intent.value
                        ),
                    ));
                } else if text_contains_intent(&auth_text, &intent.value, &intent.term) {
                    score += 0.06;
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "soft_intent",
                        format!(
                            "authoritative text matches {} intent {}",
                            intent.kind, intent.value
                        ),
                    ));
                }
            }
            "stage" => {
                // Stage intents are scored on frame selection; asset-level
                // cards still record that the stage was understood.
                reasons.push(hit_reason(
                    HitReasonKind::Frame,
                    "stage_intent",
                    format!("query requests {} frame", intent.value),
                ));
            }
            _ => {}
        }
    }
    (score, reasons)
}

/// Candidate generation for intents that do not produce lexical tokens (for
/// example a single CJK color word): match soft intents against current
/// derived features and semantic/authoritative text. Only used when the query
/// is intent-only or consists solely of single CJK terms so normal multi-term
/// queries keep their lexical/vector candidate set unchanged.
fn soft_intent_route_reasons(
    candidate: &Candidate,
    understanding: &Understanding,
    sequence: Option<&str>,
) -> Vec<HitReason> {
    let mut reasons = Vec::new();
    let mut colors: Vec<String> = candidate
        .derived
        .as_ref()
        .map(|derived| derived.dominant_colors.clone())
        .unwrap_or_default();
    if let Some(derived) = &candidate.derived {
        let allowed = candidate_frame_key_set(candidate, sequence);
        for frame in &derived.frames {
            if !allowed.contains(&frame.frame_key) {
                continue;
            }
            for color in &frame.dominant_colors {
                if !colors.contains(color) {
                    colors.push(color.clone());
                }
            }
        }
    }
    let motion = candidate
        .derived
        .as_ref()
        .map(|derived| derived.motion_direction.as_str())
        .unwrap_or("");
    let auth_text = authoritative_text(&candidate.doc);
    let sem_text = semantic_text(&candidate.doc);
    let all_text = combined_text(&candidate.doc, None);
    for intent in &understanding.soft_intents {
        match intent.kind.as_str() {
            "color" => {
                if let Some(matched) = color_intent_matches(&intent.value, &colors) {
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "derived.dominant_colors",
                        format!(
                            "dominant colors include {matched} for color intent {}",
                            intent.value
                        ),
                    ));
                } else if !all_text.is_empty()
                    && text_contains_intent(&all_text, &intent.value, &intent.term)
                {
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "soft_intent",
                        format!("text matches color intent {}", intent.value),
                    ));
                }
            }
            "direction" => {
                if motion == intent.value {
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "derived.motion_direction",
                        format!("derived motion direction {} matches intent", intent.value),
                    ));
                } else if !all_text.is_empty()
                    && text_contains_intent(&all_text, &intent.value, &intent.term)
                {
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "soft_intent",
                        format!("direction intent {} matched text evidence", intent.value),
                    ));
                }
            }
            "scenario" | "effect" | "usage" | "style" => {
                if !sem_text.is_empty()
                    && text_contains_intent(&sem_text, &intent.value, &intent.term)
                {
                    reasons.push(hit_reason(
                        HitReasonKind::Semantic,
                        "semantic_summary",
                        format!(
                            "semantic evidence matches {} intent {}",
                            intent.kind, intent.value
                        ),
                    ));
                } else if !auth_text.is_empty()
                    && text_contains_intent(&auth_text, &intent.value, &intent.term)
                {
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "soft_intent",
                        format!(
                            "authoritative text matches {} intent {}",
                            intent.kind, intent.value
                        ),
                    ));
                }
            }
            "stage" => {
                let has_stage = candidate.asset_class == AssetClass::FrameSequence
                    && (derived_stage_frame(candidate, &intent.value).is_some()
                        || semantic_stage_frame(candidate, &intent.value, sequence).is_some());
                if has_stage {
                    reasons.push(hit_reason(
                        HitReasonKind::Frame,
                        "stage_intent",
                        format!("query requests {} frame", intent.value),
                    ));
                }
            }
            _ => {}
        }
    }
    reasons
}

fn clamp_evidence(score: f64) -> f64 {
    score.clamp(0.0, 1.0)
}

fn space_note_suffix(space_id: Option<&str>, head_generation: Option<u32>) -> String {
    match (space_id, head_generation) {
        (Some(space_id), Some(generation)) => {
            format!(" (space {space_id}, generation {generation})")
        }
        (Some(space_id), None) => format!(" (space {space_id})"),
        (None, Some(generation)) => format!(" (generation {generation})"),
        (None, None) => String::new(),
    }
}

fn build_understanding_notes(snapshot: &Snapshot, understanding: &Understanding) -> Vec<String> {
    let mut notes = Vec::new();
    let text_state = snapshot.providers.text_state;
    let visual_state = snapshot.providers.visual_state;
    let text_suffix = space_note_suffix(
        snapshot.providers.text_space_id.as_deref(),
        snapshot.providers.text_head_generation,
    );
    let visual_suffix = space_note_suffix(
        snapshot.providers.visual_space_id.as_deref(),
        snapshot.providers.visual_head_generation,
    );
    let text_has_head = snapshot.providers.text_head_generation.is_some();
    let visual_has_head = snapshot.providers.visual_head_generation.is_some();
    let text_explicit = snapshot.providers.text_explicit;
    let visual_explicit = snapshot.providers.visual_explicit;
    let modality_note = |label: &str,
                         state: &str,
                         suffix: &str,
                         has_head: bool,
                         explicit: bool|
     -> Option<String> {
        match state {
            "identity_mismatch" => Some(format!("{label} unavailable: provider_changed{suffix}")),
            "disabled" => Some(format!("{label} unavailable: provider_disabled{suffix}")),
            "missing" if has_head || explicit => {
                Some(format!("{label} unavailable: provider_missing{suffix}"))
            }
            _ => None,
        }
    };
    if let Some(note) = modality_note(
        "text vector query embedding",
        text_state,
        &text_suffix,
        text_has_head,
        text_explicit,
    ) {
        push_unique(&mut notes, &note);
    }
    if let Some(note) = modality_note(
        "visual vector query embedding",
        visual_state,
        &visual_suffix,
        visual_has_head,
        visual_explicit,
    ) {
        push_unique(&mut notes, &note);
    }
    if snapshot.providers.text.is_none() && snapshot.providers.visual.is_none() {
        let any_disabled = text_state == "disabled" || visual_state == "disabled";
        let no_heads = !text_has_head && !visual_has_head && !text_explicit && !visual_explicit;
        if any_disabled && no_heads {
            push_unique(
                &mut notes,
                &format!(
                    "vector provider is disabled; vector recall is unavailable{visual_suffix}"
                ),
            );
        } else if text_state == "missing" && visual_state == "missing" && no_heads {
            push_unique(&mut notes, "semantic vectors are not configured");
        }
    }
    if snapshot.total_active == 0 {
        push_unique(&mut notes, "no active assets in scope");
    } else if snapshot.lexical_indexed < snapshot.total_active {
        if snapshot.derived_paused {
            push_unique(
                &mut notes,
                "derived processing is paused; lexical index may lag the authoritative catalog",
            );
        } else {
            push_unique(
                &mut notes,
                "lexical index is behind the authoritative catalog; authoritative fallback used",
            );
        }
    }
    if snapshot.semantic_partial > 0 {
        push_unique(
            &mut notes,
            &format!(
                "semantic analysis coverage is partial for {} active asset(s)",
                snapshot.semantic_partial
            ),
        );
    }
    if snapshot.semantic_indexed > 0 && snapshot.semantic_indexed < snapshot.total_active {
        push_unique(
            &mut notes,
            &format!(
                "semantic analysis index is partial ({}/{} active assets)",
                snapshot.semantic_indexed, snapshot.total_active
            ),
        );
    }
    if snapshot.derived_features_indexed > 0
        && snapshot.derived_features_indexed < snapshot.total_active
    {
        push_unique(
            &mut notes,
            &format!(
                "derived feature stats are partial ({}/{} active assets)",
                snapshot.derived_features_indexed, snapshot.total_active
            ),
        );
    }
    if snapshot.text_vector_indexed > 0 && snapshot.text_vector_indexed < snapshot.total_active {
        push_unique(
            &mut notes,
            &format!(
                "text vector index is partial ({}/{} active assets)",
                snapshot.text_vector_indexed, snapshot.total_active
            ),
        );
    }
    if snapshot.visual_vector_indexed > 0 && snapshot.visual_vector_indexed < snapshot.total_active
    {
        push_unique(
            &mut notes,
            &format!(
                "visual vector index is partial ({}/{} active assets)",
                snapshot.visual_vector_indexed, snapshot.total_active
            ),
        );
    }
    if snapshot.providers.text.is_some()
        && snapshot.text_vector_indexed == 0
        && !understanding.terms.is_empty()
    {
        push_unique(
            &mut notes,
            &format!("no valid text vectors for the current provider and inputs{text_suffix}"),
        );
    }
    if snapshot.providers.visual.is_some()
        && snapshot.visual_vector_indexed == 0
        && !understanding.terms.is_empty()
    {
        push_unique(
            &mut notes,
            &format!("no valid visual vectors for the current provider and inputs{visual_suffix}"),
        );
    }
    notes
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_asset_card(
    candidate: &Candidate,
    candidate_index: usize,
    matched_sequence: Option<String>,
    matched_frame_key: Option<String>,
    reasons: Vec<HitReason>,
    derived_paused: bool,
) -> CardWork {
    let facts = facts_for(candidate, matched_sequence.as_deref());
    let card = SearchCard {
        asset_id: candidate.asset_id.clone(),
        version_id: candidate.version.version_id.clone(),
        asset_class: candidate.asset_class,
        title: candidate.metadata.title.clone(),
        summary: candidate.metadata.summary.clone(),
        series: candidate
            .metadata
            .series
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        tags: candidate.metadata.tags.clone(),
        relations: candidate.metadata.relations.clone(),
        facts,
        matched_sequence,
        matched_frame_key,
        result_level: None,
        frame_key: None,
        sequence: None,
        frame_index: None,
        frame_label: None,
        time_ms: None,
        reasons: dedup_reasons(reasons),
        processing: ProcessingStatus {
            previews: ProcessingState::Missing,
            search_index: candidate.search_index_state,
            derived_paused,
        },
        preview_ref: None,
        inline_preview: None,
        similar_reference: None,
        content_locations: None,
        timed_match: None,
        timed_matches: Vec::new(),
    };
    CardWork {
        candidate_index,
        card,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_frame_card(
    candidate: &Candidate,
    candidate_index: usize,
    frame: &SequenceFrameInfo,
    reasons: Vec<HitReason>,
    derived_paused: bool,
) -> CardWork {
    let matched_sequence = frame.sequence.clone();
    let facts = facts_for(candidate, matched_sequence.as_deref());
    let card = SearchCard {
        asset_id: candidate.asset_id.clone(),
        version_id: candidate.version.version_id.clone(),
        asset_class: candidate.asset_class,
        title: candidate.metadata.title.clone(),
        summary: candidate.metadata.summary.clone(),
        series: candidate
            .metadata
            .series
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        tags: candidate.metadata.tags.clone(),
        relations: candidate.metadata.relations.clone(),
        facts,
        matched_sequence: matched_sequence.clone(),
        matched_frame_key: Some(frame.frame_key.clone()),
        result_level: Some(SearchResultLevel::Frame),
        frame_key: Some(frame.frame_key.clone()),
        sequence: matched_sequence,
        frame_index: Some(frame.frame_index),
        frame_label: Some(frame.frame_label),
        time_ms: frame.time_ms,
        reasons: dedup_reasons(reasons),
        processing: ProcessingStatus {
            previews: ProcessingState::Missing,
            search_index: candidate.search_index_state,
            derived_paused,
        },
        preview_ref: None,
        inline_preview: None,
        similar_reference: None,
        content_locations: None,
        timed_match: None,
        timed_matches: Vec::new(),
    };
    CardWork {
        candidate_index,
        card,
    }
}

const RERANK_LIMIT: usize = 5;
// Keep the optional model bonus below one first-place RRF contribution.
const MULTIMODAL_WEIGHT: f64 = 0.006;

struct ShortlistEntry<'a> {
    candidate: &'a Candidate,
    frame_key: String,
    score: &'a mut f64,
    reasons: &'a mut Vec<HitReason>,
}

#[allow(clippy::too_many_arguments)]
fn rerank_shortlist(
    state: &CoreState,
    provider: &analysis::ProviderIdentity,
    space_id: Option<&str>,
    head_generation: Option<u32>,
    explicit: bool,
    calls: &mut SearchCalls<'_>,
    query: &str,
    shortlist: Vec<ShortlistEntry<'_>>,
    notes: &mut Vec<String>,
) {
    if shortlist.len() < 2 {
        return;
    }
    if calls.rerank_attempted {
        push_unique(notes, "multimodal rerank unavailable: snapshot_changed");
        return;
    }
    let frames: Vec<_> = shortlist
        .iter()
        .map(|item| analysis::RerankFrame {
            version: &item.candidate.version,
            metadata_revision: item.candidate.metadata_revision,
            key: &item.frame_key,
        })
        .collect();
    calls.rerank_attempted = true;
    let outcome = append_space_context(
        analysis::query_provider(
            state,
            analysis::QueryModality::Multimodal,
            query,
            provider,
            space_id,
            head_generation,
            explicit,
            calls.session_id,
            &frames,
        ),
        space_id,
        head_generation,
    );
    calls.record_outcome(&outcome);
    if let Some(note) = outcome.note {
        push_unique(notes, &note);
    }
    if let Some(scores) = outcome.values {
        for (item, relevance) in shortlist.into_iter().zip(scores) {
            *item.score += MULTIMODAL_WEIGHT * f64::from(relevance);
            item.reasons.push(hit_reason(
                HitReasonKind::Rerank,
                "multimodal_rerank",
                format!(
                    "frame {} relevance={relevance:.6} final={:.6}",
                    item.frame_key, item.score
                ),
            ));
        }
    }
}

fn search_inner(
    state: &CoreState,
    values: &Value,
    auth: &crate::dispatch::AuthContext,
) -> Result<Value, ApiError> {
    let parsed = parse_search_params(values)?;
    let session_id = auth.session().map(|row| row.session_id.as_str());
    let keyset_mode = keyset_mode_requested(&parsed.query, &parsed.filters);
    let access_generation = {
        let conn = state.db.lock();
        crate::dispatch::recheck_session(&conn, state.library_id(), session_id)?;
        let scope = AccessScope::load(&conn, auth)?;
        validate_search_filters_for_access(&conn, &scope, &parsed.filters)?;
        store::access_generation(&conn)?
    };
    crate::content::repair_missing_content_for_read(state)?;
    // Reject malformed or mismatched cursors before any paid provider calls.
    let cursor = match &parsed.cursor {
        None => SearchCursor::default(),
        Some(cursor) => decode_cursor(
            state.library_id(),
            cursor,
            &parsed.query,
            &parsed.filters,
            parsed.limit,
            parsed.result_level,
            keyset_mode,
            access_generation,
        )?,
    };
    let mut calls = SearchCalls {
        session_id,
        ..Default::default()
    };
    for _ in 0..3 {
        let mut snapshot = {
            let conn = state.db.lock();
            crate::dispatch::recheck_session(&conn, state.library_id(), session_id)?;
            let scope = AccessScope::load(&conn, auth)?;
            let mut snapshot = load_snapshot(&conn)?;
            apply_access_to_snapshot(&conn, &mut snapshot, &scope)?;
            snapshot
        };
        let result = search_snapshot(state, &parsed, &cursor, &mut snapshot, &mut calls);
        // Model calls and preview rendering run with the catalog unlocked.
        let conn = state.db.lock();
        crate::dispatch::recheck_session(&conn, state.library_id(), session_id)?;
        if snapshot_state_matches(&conn, &snapshot, None)? {
            return result;
        }
    }
    Err(
        ApiError::new(ErrorCode::Conflict, "catalog changed during search")
            .with_detail("reason", "search_snapshot_changed"),
    )
}

fn search_snapshot(
    state: &CoreState,
    parsed: &ParsedSearch,
    cursor: &SearchCursor,
    snapshot: &mut Snapshot,
    calls: &mut SearchCalls<'_>,
) -> Result<Value, ApiError> {
    let aliases = snapshot.aliases.clone();
    let derived_paused = snapshot.derived_paused;
    let total_active = snapshot.total_active;
    let index_generation = snapshot.index_generation;
    let result_level = parsed.result_level;
    let keyset_mode = keyset_mode_requested(&parsed.query, &parsed.filters);
    // A known filename can itself contain constraints like "30fps" or "opaque".
    let literal_filename = parsed.query.as_deref().map(str::trim).filter(|name| {
        name.rsplit_once('.')
            .is_some_and(|(_, ext)| !ext.is_empty())
            && snapshot
                .candidates
                .iter()
                .any(|candidate| candidate.doc.filename.eq_ignore_ascii_case(name))
    });
    let understanding = match literal_filename {
        Some(name) => Understanding {
            terms: vec![name.to_owned()],
            explicit_filters: parsed.filters.clone(),
            effective_filters: parsed.filters.clone(),
            ..Default::default()
        },
        None => understand_query(parsed.query.as_deref(), &parsed.filters, &aliases),
    };
    let effective_filters = understanding.effective_filters.clone();
    let mut notes = build_understanding_notes(snapshot, &understanding);

    let mut filtered: Vec<FilterMatch> = Vec::new();
    for (index, candidate) in snapshot.candidates.iter_mut().enumerate() {
        let outcome = evaluate_filters(candidate, &effective_filters, &snapshot.normalizer);
        if outcome.matched {
            if let Some(name) = outcome.matched_sequence.as_deref()
                && Some(name) != candidate.version.default_sequence.as_deref()
                && let Some(sequence) = sequence_by_name(&candidate.version, name)
                && let Some(derived) = &mut candidate.derived
            {
                derived.select_sequence(Some(&sequence.frames));
            }
            if !candidate.doc.ocr.is_empty() {
                let allowed =
                    candidate_frame_key_set(candidate, outcome.matched_sequence.as_deref());
                candidate
                    .doc
                    .ocr
                    .retain(|entry| allowed.contains(&entry.frame_key));
            }
            filtered.push(FilterMatch {
                candidate_index: index,
                matched_sequence: outcome.matched_sequence,
                filter_reasons: outcome.reasons,
            });
        }
    }

    let route_top_k = (parsed.limit as usize * 4).clamp(ROUTE_TOP_K_MIN, ROUTE_TOP_K_MAX);
    let mut route_truncated = false;
    let query_text = understanding.semantic_query.clone().unwrap_or_default();
    let lexical_attempt = !understanding.terms.is_empty();

    // Lexical route (includes current valid semantic-derived text).
    let mut lex_ranks: HashMap<usize, usize> = HashMap::new();
    let mut lex_hits = HashMap::new();
    let mut service_status: Option<RetrievalSearchService> = None;
    if lexical_attempt {
        let query_phrase = query_text.as_str();
        let mut hits = Vec::new();
        let service_enabled =
            snapshot.search_service.enabled && snapshot.search_service.endpoint.is_some();
        let mut use_service = service_enabled && !filtered.is_empty();
        let mut service_terms: Vec<String> = Vec::new();
        let mut service_query_units: Option<Vec<crate::search_service::SearchServiceQueryUnit>> =
            None;
        let mut service_local_units: Option<Vec<QueryUnit>> = None;
        let mut service_fallback: Option<crate::search_service_core::FallbackReason> = None;
        if use_service {
            let units = build_query_units(Some(query_phrase), &understanding.terms, &aliases);
            if units.len() > MAX_SERVICE_TERMS {
                use_service = false;
                service_fallback = Some(crate::search_service_core::FallbackReason::ProtocolError);
            } else if units.is_empty() {
                use_service = false;
            } else {
                service_terms = units.iter().map(|unit| unit.needle.clone()).collect();
                service_query_units = Some(
                    units
                        .iter()
                        .map(|unit| crate::search_service::SearchServiceQueryUnit {
                            term: unit.needle.clone(),
                            factor: unit.factor,
                        })
                        .collect(),
                );
                service_local_units = Some(units);
            }
        }
        let mut service_outcome_used = false;
        if use_service {
            let filtered_map: HashMap<(&str, &str), usize> = filtered
                .iter()
                .map(|filter| {
                    let candidate = &snapshot.candidates[filter.candidate_index];
                    (
                        (
                            candidate.asset_id.as_str(),
                            candidate.version.version_id.as_str(),
                        ),
                        filter.candidate_index,
                    )
                })
                .collect();
            let candidates = filtered
                .iter()
                .map(|filter| {
                    let candidate = &snapshot.candidates[filter.candidate_index];
                    crate::search_service::SearchServiceCandidateRef {
                        asset_id: candidate.asset_id.clone(),
                        version_id: candidate.version.version_id.clone(),
                        fields_mask: service_candidate_fields_mask(candidate),
                    }
                })
                .collect();
            let service_literal_filename = literal_filename
                .filter(|name| {
                    name.chars().count() <= crate::search_service::MAX_LITERAL_FILENAME_CHARS
                        && !name.chars().any(char::is_control)
                })
                .map(str::to_string);
            let limit = crate::search_service::MAX_SERVICE_LIMIT;
            match crate::search_service_core::query_with_sync(
                state,
                &snapshot.search_service,
                snapshot.index_generation,
                candidates,
                service_terms,
                service_query_units,
                service_literal_filename,
                limit,
            ) {
                Ok(used) => {
                    let mut review_ok = true;
                    let mut review_reason =
                        crate::search_service_core::FallbackReason::ReviewMismatch;
                    let mut verified: Vec<(usize, LexicalHit, Vec<String>)> = Vec::new();
                    if used.response.truncated {
                        review_ok = false;
                        review_reason = crate::search_service_core::FallbackReason::Truncated;
                    } else if used.response.total_matched != used.response.results.len() as u64 {
                        review_ok = false;
                        review_reason = crate::search_service_core::FallbackReason::InvalidResponse;
                    } else {
                        let local_units = service_local_units.as_deref().unwrap_or(&[]);
                        let mut seen = HashSet::new();
                        for row in &used.response.results {
                            let Some(index) = filtered_map
                                .get(&(row.asset_id.as_str(), row.version_id.as_str()))
                                .copied()
                            else {
                                review_ok = false;
                                break;
                            };
                            let candidate = &snapshot.candidates[index];
                            if candidate.version.version_id != row.version_id || !seen.insert(index)
                            {
                                review_ok = false;
                                break;
                            }
                            let hit = evaluate_lexical(
                                candidate,
                                query_phrase,
                                &understanding.terms,
                                &aliases,
                            );
                            if hit.score <= 0 {
                                review_ok = false;
                                break;
                            }
                            let local_terms = locally_matched_terms(candidate, local_units);
                            if row.matched_terms != local_terms {
                                review_ok = false;
                                break;
                            }
                            verified.push((index, hit, row.matched_terms.clone()));
                        }
                    }
                    if review_ok {
                        for (index, mut hit, matched_terms) in verified {
                            if !matched_terms.is_empty() {
                                let terms: Vec<&str> = matched_terms
                                    .iter()
                                    .take(MAX_MATCHED_TERMS)
                                    .map(String::as_str)
                                    .collect();
                                let detail: String =
                                    format!("search service matched terms: {}", terms.join(", "))
                                        .chars()
                                        .take(512)
                                        .collect();
                                hit.shared_reasons.push(HitReason {
                                    kind: HitReasonKind::Lexical,
                                    field: "search_service".to_string(),
                                    detail,
                                });
                            }
                            hits.push((index, hit));
                        }
                        push_unique(&mut notes, "search_service_used");
                        service_status = Some(RetrievalSearchService {
                            status: "used".to_string(),
                            index_generation: Some(used.index_generation),
                            snapshot_sha256: Some(used.snapshot_sha256),
                            reason: None,
                        });
                        service_outcome_used = true;
                    } else {
                        service_fallback = Some(review_reason);
                    }
                }
                Err(reason) => {
                    service_fallback = Some(reason);
                }
            }
        }
        if !service_outcome_used {
            for filter in &filtered {
                let candidate = &snapshot.candidates[filter.candidate_index];
                let hit = evaluate_lexical(candidate, query_phrase, &understanding.terms, &aliases);
                if hit.score > 0 {
                    hits.push((filter.candidate_index, hit));
                }
            }
            if let Some(reason) = service_fallback {
                let code = reason.as_str();
                push_unique(&mut notes, &format!("search_service_fallback: {code}"));
                service_status = Some(RetrievalSearchService {
                    status: "fallback".to_string(),
                    index_generation: Some(snapshot.index_generation),
                    snapshot_sha256: None,
                    reason: Some(code.to_string()),
                });
            }
        }
        hits.sort_by_key(|(index, hit)| {
            let candidate = &snapshot.candidates[*index];
            let spelling = literal_filename.map(|name| {
                let filename = &candidate.doc.filename;
                (filename == name, filename.eq_ignore_ascii_case(name))
            });
            (
                std::cmp::Reverse((spelling, hit.score)),
                &candidate.asset_id,
            )
        });
        if hits.len() > route_top_k {
            route_truncated = true;
        }
        for (position, (candidate_index, hit)) in hits.into_iter().take(route_top_k).enumerate() {
            lex_ranks.insert(candidate_index, position + 1);
            lex_hits.insert(candidate_index, hit);
        }
    }

    // Text vector route: one query embedding at most, only when valid vectors
    // exist inside the pre-filtered candidate set.
    let mut text_ranks: HashMap<usize, usize> = HashMap::new();
    let mut text_sims: HashMap<usize, f64> = HashMap::new();
    let mut text_reasons: HashMap<usize, HitReason> = HashMap::new();
    let mut text_used = false;
    let text_candidate_exists = filtered.iter().any(|filter| {
        snapshot.candidates[filter.candidate_index]
            .text_vector
            .is_some()
    });
    if !query_text.is_empty() && text_candidate_exists {
        let outcome = calls.embedding(
            state,
            analysis::QueryModality::Text,
            &snapshot.providers,
            &query_text,
        );
        if let Some(note) = outcome.note {
            push_unique(&mut notes, &note);
        }
        if let Some(query_vector) = outcome.values {
            let mut hits = Vec::new();
            let mut dimension_mismatch = false;
            for filter in &filtered {
                if let Some(vector) = &snapshot.candidates[filter.candidate_index].text_vector {
                    if vector.len() != query_vector.len() {
                        dimension_mismatch = true;
                        continue;
                    }
                    if let Some(similarity) = cosine_similarity(&query_vector, vector)
                        && similarity > VECTOR_MIN_SIMILARITY
                    {
                        hits.push((filter.candidate_index, similarity));
                    }
                }
            }
            if dimension_mismatch {
                push_unique(
                    &mut notes,
                    &format!(
                        "text vector dimensions do not match query embedding ({} dimensions)",
                        query_vector.len()
                    ),
                );
            }
            hits.sort_by(|left, right| {
                right.1.total_cmp(&left.1).then_with(|| {
                    snapshot.candidates[left.0]
                        .asset_id
                        .cmp(&snapshot.candidates[right.0].asset_id)
                })
            });
            if hits.len() > route_top_k {
                route_truncated = true;
            }
            for (position, (candidate_index, similarity)) in
                hits.into_iter().take(route_top_k).enumerate()
            {
                text_used = true;
                text_ranks.insert(candidate_index, position + 1);
                text_sims.insert(candidate_index, similarity);
                text_reasons.insert(
                    candidate_index,
                    hit_reason(
                        HitReasonKind::TextVector,
                        "text_vector",
                        format!("text embedding similarity {:.4}", similarity),
                    ),
                );
            }
        }
    }

    // Visual vector route. Asset-level uses each asset's best frame; frame-level
    // ranks frame hits globally before pagination and only keeps the route's
    // Top-K frames (no asset-level fallback).
    let mut visual_asset_ranks: HashMap<usize, usize> = HashMap::new();
    let mut visual_asset_best: HashMap<usize, (String, f64)> = HashMap::new();
    let mut visual_asset_reasons: HashMap<usize, HitReason> = HashMap::new();
    let mut visual_frame_ranks: HashMap<(usize, String), usize> = HashMap::new();
    let mut visual_frame_sims: HashMap<(usize, String), f64> = HashMap::new();
    let mut visual_used = false;
    let visual_candidate_exists = filtered.iter().any(|filter| {
        let candidate = &snapshot.candidates[filter.candidate_index];
        if candidate.visual_vectors.is_empty() {
            return false;
        }
        let allowed = candidate_frame_key_set(candidate, filter.matched_sequence.as_deref());
        candidate
            .visual_vectors
            .iter()
            .any(|(frame_key, _)| allowed.contains(frame_key))
    });
    if !query_text.is_empty() && visual_candidate_exists {
        let outcome = calls.embedding(
            state,
            analysis::QueryModality::Visual,
            &snapshot.providers,
            &query_text,
        );
        if let Some(note) = outcome.note {
            push_unique(&mut notes, &note);
        }
        if let Some(query_vector) = outcome.values {
            let mut frame_hits: Vec<(usize, String, f64)> = Vec::new();
            let mut dimension_mismatch = false;
            for filter in &filtered {
                let candidate = &snapshot.candidates[filter.candidate_index];
                if candidate.visual_vectors.is_empty() {
                    continue;
                }
                let allowed =
                    candidate_frame_key_set(candidate, filter.matched_sequence.as_deref());
                for (frame_key, vector) in &candidate.visual_vectors {
                    if !allowed.contains(frame_key) {
                        continue;
                    }
                    if vector.len() != query_vector.len() {
                        dimension_mismatch = true;
                        continue;
                    }
                    if let Some(similarity) = cosine_similarity(&query_vector, vector)
                        && similarity > VECTOR_MIN_SIMILARITY
                    {
                        frame_hits.push((filter.candidate_index, frame_key.clone(), similarity));
                    }
                }
            }
            if dimension_mismatch {
                push_unique(
                    &mut notes,
                    &format!(
                        "visual vector dimensions do not match query embedding ({} dimensions)",
                        query_vector.len()
                    ),
                );
            }
            frame_hits.sort_by(|left, right| {
                right
                    .2
                    .total_cmp(&left.2)
                    .then_with(|| {
                        snapshot.candidates[left.0]
                            .asset_id
                            .cmp(&snapshot.candidates[right.0].asset_id)
                    })
                    .then_with(|| left.1.cmp(&right.1))
            });
            if result_level == SearchResultLevel::Frame {
                if frame_hits.len() > route_top_k {
                    route_truncated = true;
                }
                for (position, (candidate_index, frame_key, similarity)) in
                    frame_hits.into_iter().take(route_top_k).enumerate()
                {
                    visual_used = true;
                    visual_frame_ranks.insert((candidate_index, frame_key.clone()), position + 1);
                    visual_frame_sims.insert((candidate_index, frame_key), similarity);
                }
            } else {
                // The global order already puts each asset's best frame first.
                let mut ranked_assets = HashSet::new();
                frame_hits.retain(|(index, _, _)| ranked_assets.insert(*index));
                if frame_hits.len() > route_top_k {
                    route_truncated = true;
                }
                for (position, (candidate_index, frame_key, similarity)) in
                    frame_hits.into_iter().take(route_top_k).enumerate()
                {
                    visual_used = true;
                    let display_key =
                        public_frame_key(&snapshot.candidates[candidate_index], &frame_key);
                    visual_asset_ranks.insert(candidate_index, position + 1);
                    visual_asset_best.insert(candidate_index, (frame_key.clone(), similarity));
                    visual_asset_reasons.insert(
                        candidate_index,
                        hit_reason(
                            HitReasonKind::VisualVector,
                            format!("frame:{display_key}"),
                            format!(
                                "visual embedding similarity {:.4} on frame {display_key}",
                                similarity
                            ),
                        ),
                    );
                }
            }
        }
    }

    let query_supplied = parsed
        .query
        .as_deref()
        .is_some_and(|query| !query.trim().is_empty());
    let single_cjk_query = !understanding.terms.is_empty()
        && understanding
            .terms
            .iter()
            .all(|term| has_cjk(term) && term.chars().count() == 1);
    let soft_route_enabled = !understanding.soft_intents.is_empty()
        && (single_cjk_query || understanding.terms.is_empty());
    let mut soft_routes: HashMap<usize, Vec<HitReason>> = HashMap::new();
    if soft_route_enabled {
        for filter in &filtered {
            let index = filter.candidate_index;
            let has_route = lex_ranks.contains_key(&index)
                || text_ranks.contains_key(&index)
                || visual_asset_ranks.contains_key(&index)
                || visual_frame_ranks
                    .keys()
                    .any(|(candidate_index, _)| *candidate_index == index);
            if has_route {
                continue;
            }
            let reasons = soft_intent_route_reasons(
                &snapshot.candidates[index],
                &understanding,
                filter.matched_sequence.as_deref(),
            );
            if !reasons.is_empty() {
                soft_routes.insert(index, reasons);
            }
        }
    }

    let any_semantic = filtered.iter().any(|filter| {
        snapshot.candidates[filter.candidate_index]
            .semantic
            .is_some()
    });
    let rerank_active = literal_filename.is_none()
        && (!understanding.terms.is_empty() || !understanding.soft_intents.is_empty())
        && (text_used
            || visual_used
            || result_level == SearchResultLevel::Frame
            || understanding.frame_stage.is_some()
            || any_semantic
            || !soft_routes.is_empty());

    // A non-empty query that yields neither searchable terms nor intents must
    // not fall back to returning every active asset; only an omitted/blank
    // query with structured filters is a structured search.
    let structured_search =
        !query_supplied && understanding.terms.is_empty() && understanding.soft_intents.is_empty();
    if query_supplied && understanding.terms.is_empty() && understanding.soft_intents.is_empty() {
        push_unique(
            &mut notes,
            "query produced no searchable terms or soft intents",
        );
    }

    let mut scored_assets: Vec<ScoredAsset> = Vec::new();
    if result_level == SearchResultLevel::Asset {
        for filter in &filtered {
            let index = filter.candidate_index;
            let candidate = &snapshot.candidates[index];
            let has_route = lex_ranks.contains_key(&index)
                || text_ranks.contains_key(&index)
                || visual_asset_ranks.contains_key(&index)
                || soft_routes.contains_key(&index);
            if !structured_search && !has_route {
                continue;
            }
            let mut fused = 0.0f64;
            if let Some(rank) = lex_ranks.get(&index) {
                fused += 1.0 / (RRF_K + *rank as f64);
            }
            if let Some(rank) = text_ranks.get(&index) {
                fused += 1.0 / (RRF_K + *rank as f64);
            }
            if let Some(rank) = visual_asset_ranks.get(&index) {
                fused += 1.0 / (RRF_K + *rank as f64);
            }
            let matched_sequence = filter.matched_sequence.clone().or_else(|| {
                candidate.version.default_sequence.clone().or_else(|| {
                    candidate
                        .version
                        .sequences
                        .first()
                        .map(|seq| seq.name.clone())
                })
            });
            let lexical = lex_hits.get(&index);
            let mut reasons = Vec::new();
            if let Some(hit) = lexical {
                reasons.extend_from_slice(&hit.shared_reasons);
                reasons.extend_from_slice(&hit.ocr_reasons);
            }
            if let Some(reason) = text_reasons.get(&index) {
                reasons.push(reason.clone());
            }
            if let Some(reason) = visual_asset_reasons.get(&index) {
                reasons.push(reason.clone());
            }
            if let Some(soft_reasons) = soft_routes.get(&index) {
                reasons.extend(soft_reasons.clone());
            }
            let frames = candidate_frames(candidate, matched_sequence.as_deref());
            let stage_target = understanding
                .frame_stage
                .as_deref()
                .and_then(|stage| resolve_stage_target(candidate, stage, &frames));
            let best_visual_frame = visual_asset_best
                .get(&index)
                .map(|(frame_key, _)| frame_key.clone());
            let ocr_matched_frame = lexical.and_then(|hit| hit.best_ocr_frame.clone());
            let chosen_frame = if let Some((frame_key, source)) = &stage_target {
                reasons.push(hit_reason(
                    HitReasonKind::Frame,
                    "stage",
                    format!(
                        "selected {} frame {} from {}",
                        understanding.frame_stage.as_deref().unwrap_or("target"),
                        frame_key,
                        source
                    ),
                ));
                Some(frame_key.clone())
            } else if let Some(frame_key) = ocr_matched_frame.or(best_visual_frame) {
                Some(frame_key)
            } else if let Some(representative) = candidate
                .derived
                .as_ref()
                .and_then(|d| d.representative_frame.as_ref())
                .filter(|representative| {
                    frames
                        .iter()
                        .any(|frame| frame.frame_key.as_str() == representative.as_str())
                })
            {
                if rerank_active {
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "representative_frame",
                        format!("derived representative frame is {representative}"),
                    ));
                }
                Some(representative.clone())
            } else {
                frames.first().map(|frame| frame.search_key())
            };
            let chosen_frame_info = chosen_frame.as_deref().and_then(|key| {
                frames
                    .iter()
                    .find(|frame| frame.search_key() == key || frame.frame_key == key)
            });
            let matched_frame_key = chosen_frame_info
                .map(|frame| frame.frame_key.clone())
                .or(chosen_frame.clone());
            let derived_frame = chosen_frame_info
                .map(|frame| frame.frame_key.as_str())
                .or(chosen_frame.as_deref())
                .and_then(|key| {
                    candidate
                        .derived
                        .as_ref()?
                        .frames
                        .iter()
                        .find(|frame| frame.frame_key == key)
                });
            let frame_colors: &[String] = derived_frame
                .map(|frame| frame.dominant_colors.as_slice())
                .or_else(|| {
                    candidate
                        .derived
                        .as_ref()
                        .map(|d| d.dominant_colors.as_slice())
                })
                .unwrap_or(&[]);
            let frame_bbox = derived_frame
                .and_then(|frame| frame.subject_bbox)
                .or_else(|| candidate.derived.as_ref().and_then(|d| d.subject_bbox));
            let frame_height = chosen_frame_info.map(|frame| frame.height);
            let position_frame = frames.first();
            let position_derived = position_frame.and_then(|frame| {
                candidate
                    .derived
                    .as_ref()?
                    .frames
                    .iter()
                    .find(|feature| feature.frame_key == frame.frame_key)
            });
            let position_bbox = position_derived
                .and_then(|feature| feature.subject_bbox)
                .or(frame_bbox);
            let position_height = position_frame.map(|frame| frame.height).or(frame_height);
            let evidence_base = if rerank_active {
                if let Some(reason) = derived_feature_reason(candidate) {
                    reasons.push(reason);
                }
                let (score, intent_reasons) = intent_evidence(
                    candidate,
                    &understanding,
                    frame_colors,
                    position_bbox,
                    position_height,
                    None,
                );
                reasons.extend(intent_reasons);
                let mut evidence = score
                    + if candidate.derived.is_some() {
                        0.02
                    } else {
                        0.0
                    };
                if let Some(similarity) = text_sims.get(&index) {
                    evidence += 0.20 * ((similarity + 1.0) / 2.0);
                }
                if let Some((_, similarity)) = visual_asset_best.get(&index) {
                    evidence += 0.20 * ((similarity + 1.0) / 2.0);
                }
                if let Some(frame) = derived_frame {
                    let bbox = frame
                        .subject_bbox
                        .map(|rect| {
                            format!("({},{},{},{})", rect.x, rect.y, rect.width, rect.height)
                        })
                        .unwrap_or_else(|| "-".to_string());
                    reasons.push(hit_reason(
                            HitReasonKind::Derived,
                            "derived.frame_features",
                            format!(
                                "frame {} transparent_ratio={:.4} brightness={:.4} contour_ratio={:.4} visible_pixels={} subject_bbox={}",
                                frame.frame_key,
                                frame.transparent_ratio,
                                frame.brightness,
                                frame.contour_ratio,
                                frame.visible_pixels,
                                bbox
                            ),
                        ));
                }
                clamp_evidence(evidence)
            } else {
                0.0
            };
            let final_score = fused + RERANK_WEIGHT * evidence_base;
            if rerank_active {
                reasons.push(hit_reason(
                    HitReasonKind::Rerank,
                    "score",
                    format!(
                        "fused={:.6} evidence={:.4} final={:.6}",
                        fused, evidence_base, final_score
                    ),
                ));
            }
            reasons.extend(filter.filter_reasons.clone());
            let lexical_score = lexical.map_or(0, |hit| hit.score);
            let vector_similarity = match (
                text_sims.get(&index).copied(),
                visual_asset_best
                    .get(&index)
                    .map(|(_, similarity)| *similarity),
            ) {
                (Some(left), Some(right)) => Some(left.max(right)),
                (left, right) => left.or(right),
            };
            let mut timed_matches = lexical
                .map(|hit| hit.timed_matches.clone())
                .unwrap_or_default();
            if let Some((frame_key, similarity)) = visual_asset_best.get(&index)
                && let Some(timed_frame) = candidate
                    .timed_frames
                    .iter()
                    .find(|frame| &frame.analysis_key() == frame_key)
                && !timed_matches.iter().any(|existing| {
                    existing.hit_basis == TimedHitBasis::FrameVisual
                        && existing.track_id == timed_frame.track_id
                        && existing.frame_key.as_deref() == Some(timed_frame.frame_key.as_str())
                })
            {
                timed_matches.push(TimedMatch {
                    track_id: timed_frame.track_id.clone(),
                    track_kind: TimedTrackKind::Video,
                    start_ms: timed_frame.start_ms,
                    end_ms: timed_frame.end_ms,
                    hit_basis: TimedHitBasis::FrameVisual,
                    frame_key: Some(timed_frame.frame_key.clone()),
                    source_pts_ticks: Some(timed_frame.source_pts_ticks),
                    time_base: Some(timed_frame.time_base),
                    unit_id: None,
                    similarity: Some(*similarity),
                });
                reasons.push(hit_reason(
                    HitReasonKind::VisualVector,
                    format!(
                        "timed:{}@{}..{}",
                        timed_frame.track_id, timed_frame.start_ms, timed_frame.end_ms
                    ),
                    format!(
                        "timed visual frame {} matches {}..{} ms (similarity {:.4})",
                        timed_frame.frame_key, timed_frame.start_ms, timed_frame.end_ms, similarity
                    ),
                ));
            }
            scored_assets.push(ScoredAsset {
                candidate_index: index,
                final_score,
                fused_score: fused,
                evidence_score: evidence_base,
                lexical_score,
                vector_similarity,
                matched_sequence,
                matched_frame_key,
                reasons,
                content_locations: lexical
                    .filter(|hit| !hit.content_locations.is_empty())
                    .map(|hit| hit.content_locations.clone()),
                timed_matches,
            });
        }
        if structured_search {
            scored_assets.sort_by(|left, right| {
                snapshot.candidates[left.candidate_index]
                    .asset_id
                    .cmp(&snapshot.candidates[right.candidate_index].asset_id)
            });
        } else {
            scored_assets.sort_by(|left, right| {
                right
                    .final_score
                    .total_cmp(&left.final_score)
                    .then_with(|| right.lexical_score.cmp(&left.lexical_score))
                    .then_with(|| {
                        snapshot.candidates[left.candidate_index]
                            .asset_id
                            .cmp(&snapshot.candidates[right.candidate_index].asset_id)
                    })
            });
            if visual_used {
                collapse_visual_duplicates(
                    &mut scored_assets,
                    &snapshot.candidates,
                    &visual_asset_ranks,
                );
            }
        }
    }

    let mut scored_frames: Vec<ScoredFrame> = Vec::new();
    if result_level == SearchResultLevel::Frame {
        for filter in &filtered {
            let index = filter.candidate_index;
            let candidate = &snapshot.candidates[index];
            let frames = candidate_frames(candidate, filter.matched_sequence.as_deref());
            let stage_target = understanding
                .frame_stage
                .as_deref()
                .and_then(|stage| resolve_stage_target(candidate, stage, &frames));
            let lexical = lex_hits.get(&index);
            for frame in &frames {
                let frame_key = frame.search_key();
                let ocr = lexical.and_then(|hit| hit.ocr_by_frame.get(&frame_key));
                let lexical_score =
                    lexical.map_or(0, |hit| hit.shared_score) + ocr.map_or(0, |hit| hit.score);
                let has_route = lexical_score > 0
                    || text_ranks.contains_key(&index)
                    || visual_frame_ranks.contains_key(&(index, frame_key.clone()))
                    || soft_routes.contains_key(&index);
                if !structured_search && !has_route {
                    continue;
                }
                let mut fused = 0.0f64;
                if lexical_score > 0
                    && let Some(rank) = lex_ranks.get(&index)
                {
                    fused += 1.0 / (RRF_K + *rank as f64);
                }
                if let Some(rank) = text_ranks.get(&index) {
                    fused += 1.0 / (RRF_K + *rank as f64);
                }
                if let Some(rank) = visual_frame_ranks.get(&(index, frame_key.clone())) {
                    fused += 1.0 / (RRF_K + *rank as f64);
                }
                let mut reasons = Vec::new();
                if let Some(hit) = lexical {
                    reasons.extend_from_slice(&hit.shared_reasons);
                }
                if let Some(hit) = ocr {
                    reasons.extend_from_slice(&hit.reasons);
                }
                if let Some(reason) = text_reasons.get(&index) {
                    reasons.push(reason.clone());
                }
                if let Some(soft_reasons) = soft_routes.get(&index) {
                    reasons.extend(soft_reasons.clone());
                }
                let visual_sim = visual_frame_sims.get(&(index, frame_key.clone())).copied();
                if let Some(similarity) = visual_sim {
                    reasons.push(hit_reason(
                        HitReasonKind::VisualVector,
                        format!("frame:{}", frame.frame_key),
                        format!(
                            "visual embedding similarity {:.4} on frame {}",
                            similarity, frame.frame_key
                        ),
                    ));
                }
                let derived_frame = candidate.derived.as_ref().and_then(|derived| {
                    derived
                        .frames
                        .iter()
                        .find(|feature| feature.frame_key == frame.frame_key)
                });
                let colors: &[String] = derived_frame
                    .map(|feature| feature.dominant_colors.as_slice())
                    .or_else(|| {
                        candidate
                            .derived
                            .as_ref()
                            .map(|d| d.dominant_colors.as_slice())
                    })
                    .unwrap_or(&[]);
                let bbox = derived_frame
                    .and_then(|feature| feature.subject_bbox)
                    .or_else(|| candidate.derived.as_ref().and_then(|d| d.subject_bbox));
                let evidence_base = if rerank_active {
                    let (mut evidence, intent_reasons) = intent_evidence(
                        candidate,
                        &understanding,
                        colors,
                        bbox,
                        Some(frame.height),
                        Some(&frame.frame_key),
                    );
                    reasons.extend(intent_reasons);
                    if let Some(hit) = ocr
                        && let Some(best) = lexical
                            .and_then(|lex| lex.ocr_by_frame.get(lex.best_ocr_frame.as_ref()?))
                    {
                        evidence += 0.15 * hit.score as f64 / best.score as f64;
                    }
                    if let Some((target_key, source)) = &stage_target {
                        if &frame.frame_key == target_key {
                            let stage = understanding.frame_stage.as_deref().unwrap_or("");
                            if !stage.is_empty() {
                                evidence += 0.35;
                                reasons.push(hit_reason(
                                    HitReasonKind::Frame,
                                    "stage",
                                    format!(
                                        "frame {} is the requested {} frame from {}",
                                        frame.frame_key, stage, source
                                    ),
                                ));
                            }
                        }
                    } else if let Some(representative) = candidate
                        .derived
                        .as_ref()
                        .and_then(|d| d.representative_frame.as_ref())
                        && &frame.frame_key == representative
                    {
                        evidence += 0.03;
                        reasons.push(hit_reason(
                            HitReasonKind::Derived,
                            "representative_frame",
                            format!("derived representative frame is {}", frame.frame_key),
                        ));
                    }
                    if let Some(similarity) = visual_sim {
                        evidence += 0.20 * ((similarity + 1.0) / 2.0);
                    }
                    if let Some(similarity) = text_sims.get(&index) {
                        evidence += 0.08 * ((similarity + 1.0) / 2.0);
                    }
                    if let Some(feature) = derived_frame {
                        let bbox_text = feature
                            .subject_bbox
                            .map(|rect| {
                                format!("({},{},{},{})", rect.x, rect.y, rect.width, rect.height)
                            })
                            .unwrap_or_else(|| "-".to_string());
                        reasons.push(hit_reason(
                            HitReasonKind::Derived,
                            "derived.frame_features",
                            format!(
                                "transparent_ratio={:.4} brightness={:.4} contour_ratio={:.4} visible_pixels={} subject_bbox={}",
                                feature.transparent_ratio,
                                feature.brightness,
                                feature.contour_ratio,
                                feature.visible_pixels,
                                bbox_text
                            ),
                        ));
                        evidence += 0.02;
                    }
                    clamp_evidence(evidence)
                } else {
                    0.0
                };
                let final_score = fused + RERANK_WEIGHT * evidence_base;
                if rerank_active {
                    reasons.push(hit_reason(
                        HitReasonKind::Rerank,
                        "score",
                        format!(
                            "fused={:.6} evidence={:.4} final={:.6}",
                            fused, evidence_base, final_score
                        ),
                    ));
                }
                reasons.extend(filter.filter_reasons.clone());
                let vector_similarity = match (text_sims.get(&index).copied(), visual_sim) {
                    (Some(left), Some(right)) => Some(left.max(right)),
                    (left, right) => left.or(right),
                };
                scored_frames.push(ScoredFrame {
                    candidate_index: index,
                    frame: frame.clone(),
                    final_score,
                    fused_score: fused,
                    evidence_score: evidence_base,
                    lexical_score,
                    vector_similarity,
                    reasons,
                });
            }
        }
        // Sort deterministically before collapsing adjacent frame hits.
        scored_frames.sort_by(|left, right| {
            right
                .final_score
                .total_cmp(&left.final_score)
                .then_with(|| right.lexical_score.cmp(&left.lexical_score))
                .then_with(|| {
                    snapshot.candidates[left.candidate_index]
                        .asset_id
                        .cmp(&snapshot.candidates[right.candidate_index].asset_id)
                })
                .then_with(|| left.frame.order.cmp(&right.frame.order))
                .then_with(|| left.frame.search_key().cmp(&right.frame.search_key()))
        });
        let mut kept: Vec<ScoredFrame> = Vec::new();
        let mut kept_positions: HashMap<(usize, Option<String>, Option<String>), Vec<usize>> =
            HashMap::new();
        for scored in scored_frames {
            let key = (
                scored.candidate_index,
                scored.frame.sequence.clone(),
                scored.frame.track_id.clone(),
            );
            let positions = kept_positions.entry(key).or_default();
            let position = scored.frame.order;
            if positions
                .iter()
                .any(|existing| existing.abs_diff(position) <= 1)
            {
                continue;
            }
            positions.push(position);
            kept.push(scored);
        }
        scored_frames = kept;
    }
    let keyed_frame_order = |scored: &ScoredFrame| -> (String, u64, String) {
        (
            snapshot.candidates[scored.candidate_index].asset_id.clone(),
            scored.frame.order as u64,
            scored.frame.search_key(),
        )
    };
    if keyset_mode && result_level == SearchResultLevel::Frame {
        scored_frames.sort_by_key(|left| keyed_frame_order(left));
    }

    if visual_used
        && snapshot.providers.rerank
        && let Some(provider) = &snapshot.providers.visual
    {
        let shortlist = if result_level == SearchResultLevel::Asset {
            scored_assets
                .iter_mut()
                .take(RERANK_LIMIT)
                .filter_map(|hit| {
                    let candidate = &snapshot.candidates[hit.candidate_index];
                    if !visual_asset_ranks.contains_key(&hit.candidate_index) {
                        return None;
                    }
                    let key = if candidate.asset_class == AssetClass::TimedMedia {
                        visual_asset_best
                            .get(&hit.candidate_index)
                            .map(|(frame_key, _)| frame_key.clone())
                            .or_else(|| hit.matched_frame_key.clone())?
                    } else {
                        hit.matched_frame_key.clone().or_else(|| {
                            visual_asset_best
                                .get(&hit.candidate_index)
                                .map(|(frame_key, _)| frame_key.clone())
                        })?
                    };
                    if !candidate
                        .visual_vectors
                        .iter()
                        .any(|(frame, _)| frame == &key)
                    {
                        return None;
                    }
                    Some(ShortlistEntry {
                        candidate,
                        frame_key: key,
                        score: &mut hit.final_score,
                        reasons: &mut hit.reasons,
                    })
                })
                .collect()
        } else {
            scored_frames
                .iter_mut()
                .take(RERANK_LIMIT)
                .filter(|hit| {
                    visual_frame_ranks.contains_key(&(hit.candidate_index, hit.frame.search_key()))
                })
                .map(|hit| ShortlistEntry {
                    candidate: &snapshot.candidates[hit.candidate_index],
                    frame_key: hit.frame.search_key(),
                    score: &mut hit.final_score,
                    reasons: &mut hit.reasons,
                })
                .collect()
        };
        rerank_shortlist(
            state,
            provider,
            snapshot.providers.visual_space_id.as_deref(),
            snapshot.providers.visual_head_generation,
            snapshot.providers.visual_explicit,
            calls,
            &query_text,
            shortlist,
            &mut notes,
        );
        // Stable sorting keeps the deterministic tie order of the first pass.
        let asset_count = scored_assets.len().min(RERANK_LIMIT);
        let frame_count = scored_frames.len().min(RERANK_LIMIT);
        scored_assets[..asset_count].sort_by(|a, b| b.final_score.total_cmp(&a.final_score));
        scored_frames[..frame_count].sort_by(|a, b| b.final_score.total_cmp(&a.final_score));
    }

    let top_confidence = if result_level == SearchResultLevel::Frame {
        scored_frames.first().map(|scored| ResultConfidence {
            fused: scored.fused_score,
            evidence: scored.evidence_score,
            lexical: scored.lexical_score,
            vector_similarity: scored.vector_similarity,
        })
    } else {
        scored_assets.first().map(|scored| ResultConfidence {
            fused: scored.fused_score,
            evidence: scored.evidence_score,
            lexical: scored.lexical_score,
            vector_similarity: scored.vector_similarity,
        })
    };

    let total_matches = if result_level == SearchResultLevel::Frame {
        scored_frames.len()
    } else {
        scored_assets.len()
    };
    let (start, end, has_more, next_cursor) = if keyset_mode {
        let after = cursor.keyset.as_ref();
        let start = match after {
            None => 0,
            Some(after) if result_level == SearchResultLevel::Frame => {
                let after_key = (
                    after.asset_id.clone(),
                    after.frame_order.unwrap_or(0),
                    after.frame_key.clone().unwrap_or_default(),
                );
                scored_frames
                    .iter()
                    .position(|scored| keyed_frame_order(scored) > after_key)
                    .unwrap_or(scored_frames.len())
            }
            Some(after) => scored_assets
                .iter()
                .position(|scored| {
                    snapshot.candidates[scored.candidate_index].asset_id > after.asset_id
                })
                .unwrap_or(scored_assets.len()),
        };
        let end = (start + parsed.limit as usize).min(total_matches);
        let has_more = end < total_matches;
        let next_cursor = if has_more && end > start {
            let (last_asset_id, last_frame) = if result_level == SearchResultLevel::Frame {
                let last = &scored_frames[end - 1];
                let asset_id = snapshot.candidates[last.candidate_index].asset_id.clone();
                (
                    asset_id,
                    Some((last.frame.order as u64, last.frame.frame_key.as_str())),
                )
            } else {
                let last = &scored_assets[end - 1];
                (
                    snapshot.candidates[last.candidate_index].asset_id.clone(),
                    None,
                )
            };
            let payload = keyset_cursor_payload(
                &parsed.query,
                &parsed.filters,
                parsed.limit,
                result_level,
                &last_asset_id,
                last_frame,
                snapshot.access_generation,
            );
            Some(encode_cursor(state.library_id(), &payload))
        } else {
            None
        };
        (start, end, has_more, next_cursor)
    } else {
        let offset = cursor.offset;
        if offset > total_matches as u64 || (offset == total_matches as u64 && offset > 0) {
            return Err(invalid("invalid cursor", "cursor", "invalid_cursor"));
        }
        // A change in model scores or a budget fallback can move a previous hit
        // onto the next page even at the same index generation.
        let prefix_digest = |count| {
            let mut prefix = Vec::with_capacity(count);
            for hit in scored_assets.iter().take(count) {
                let version = &snapshot.candidates[hit.candidate_index].version;
                prefix.push((version.version_id.clone(), Option::<String>::None));
            }
            for hit in scored_frames.iter().take(count) {
                let version = &snapshot.candidates[hit.candidate_index].version;
                let frame_key = hit.frame.search_key();
                prefix.push((version.version_id.clone(), Some(frame_key)));
            }
            sha256_hex(store::canonical_json(&json!(prefix)))
        };
        let start = offset as usize;
        if let Some(expected) = &cursor.prefix
            && *expected != prefix_digest(start)
        {
            return Err(invalid(
                "search ranking changed",
                "cursor",
                "invalid_cursor",
            ));
        }
        let end = (start + parsed.limit as usize).min(total_matches);
        let has_more = end < total_matches;
        let next_cursor = if has_more {
            let mut payload = cursor_payload(
                &parsed.query,
                &parsed.filters,
                parsed.limit,
                result_level,
                end as u64,
                snapshot.access_generation,
            );
            if query_supplied {
                payload["p"] = Value::String(prefix_digest(end));
            }
            Some(encode_cursor(state.library_id(), &payload))
        } else {
            None
        };
        (start, end, has_more, next_cursor)
    };

    let mut cards: Vec<CardWork> = Vec::with_capacity(end - start);
    let mut top_lexical_score = 0i64;
    if result_level == SearchResultLevel::Asset {
        for scored in &scored_assets[start..end] {
            let candidate = &snapshot.candidates[scored.candidate_index];
            let mut work = build_asset_card(
                candidate,
                scored.candidate_index,
                scored.matched_sequence.clone(),
                scored.matched_frame_key.clone(),
                scored.reasons.clone(),
                derived_paused,
            );
            work.card.content_locations = scored.content_locations.clone();
            work.card.timed_match = scored.timed_matches.first().cloned();
            work.card.timed_matches = scored.timed_matches.clone();
            cards.push(work);
            top_lexical_score = top_lexical_score.max(scored.lexical_score);
        }
    } else {
        for scored in &scored_frames[start..end] {
            let candidate = &snapshot.candidates[scored.candidate_index];
            let mut work = build_frame_card(
                candidate,
                scored.candidate_index,
                &scored.frame,
                scored.reasons.clone(),
                derived_paused,
            );
            if let Some(timed) = &scored.frame.timed {
                let ocr_reason = scored.reasons.iter().any(|reason| {
                    reason.field.starts_with("ocr:")
                        || (reason.kind == HitReasonKind::Content
                            && candidate.doc.content.iter().any(|unit| {
                                unit.kind == "ocr_frame"
                                    && unit.track_id.as_deref() == Some(timed.track_id.as_str())
                                    && unit.locator.get("frame_key").and_then(Value::as_str)
                                        == Some(timed.frame_key.as_str())
                            }))
                });
                let basis = if ocr_reason {
                    TimedHitBasis::Ocr
                } else {
                    TimedHitBasis::FrameVisual
                };
                let timed_match = TimedMatch {
                    track_id: timed.track_id.clone(),
                    track_kind: TimedTrackKind::Video,
                    start_ms: timed.start_ms,
                    end_ms: timed.end_ms,
                    hit_basis: basis,
                    frame_key: Some(timed.frame_key.clone()),
                    source_pts_ticks: Some(timed.source_pts_ticks),
                    time_base: Some(timed.time_base),
                    unit_id: None,
                    similarity: scored.vector_similarity,
                };
                work.card.timed_match = Some(timed_match.clone());
                work.card.timed_matches = vec![timed_match];
            }
            cards.push(work);
            top_lexical_score = top_lexical_score.max(scored.lexical_score);
        }
    }

    let mut truncation_reasons: Vec<String> = Vec::new();
    if has_more {
        push_unique(&mut truncation_reasons, "page_limit");
    }
    if route_truncated {
        push_unique(&mut truncation_reasons, "route_top_k");
    }
    let mut inline_omitted = false;
    if let Some(preview_request) = &parsed.preview
        && !cards.is_empty()
    {
        let apply = apply_search_previews(
            state,
            preview_request,
            &mut cards,
            &snapshot.candidates,
            derived_paused,
            &mut truncation_reasons,
        )?;
        inline_omitted = apply.inline_requested && apply.inline_omitted;
    }

    {
        let conn = state.db.lock();
        let paused_now = derived::derived_paused_conn(&conn)?;
        for work in &mut cards {
            let candidate = &snapshot.candidates[work.candidate_index];
            let previews = derived::preview_processing_state(&conn, &candidate.version.version_id)?;
            work.card.processing = ProcessingStatus {
                previews,
                search_index: candidate.search_index_state,
                derived_paused: paused_now,
            };
        }
    }

    let interpretation = SearchInterpretation {
        raw_query: parsed.query.clone(),
        terms: understanding.terms.clone(),
        explicit_filters: parsed.filters.clone(),
        parsed_constraints: understanding.parsed_constraints.clone(),
        effective_filters: effective_filters.clone(),
        soft_intents: understanding.soft_intents.clone(),
        alias_matches: understanding.alias_matches.clone(),
        frame_stage: understanding.frame_stage.clone(),
        frame_direction: understanding.frame_direction.clone(),
    };

    let mut modes_used = Vec::new();
    if lexical_attempt {
        modes_used.push(RetrievalMode::Lexical);
    }
    if text_used {
        modes_used.push(RetrievalMode::TextVector);
    }
    if visual_used {
        modes_used.push(RetrievalMode::VisualVector);
    }
    if result_level == SearchResultLevel::Frame || understanding.frame_stage.is_some() {
        modes_used.push(RetrievalMode::FrameIndex);
    }
    if rerank_active {
        modes_used.push(RetrievalMode::Rerank);
    }
    let retrieval = RetrievalInfo {
        modes_used,
        coverage: RetrievalCoverage {
            total_active,
            lexical_indexed: snapshot.lexical_indexed,
            semantic_indexed: snapshot.semantic_indexed,
            semantic_partial: snapshot.semantic_partial,
            derived_features_indexed: snapshot.derived_features_indexed,
            text_vector_indexed: snapshot.text_vector_indexed,
            visual_vector_indexed: snapshot.visual_vector_indexed,
            text_head_generation: snapshot.providers.text_head_generation,
            visual_head_generation: snapshot.providers.visual_head_generation,
            text_space_id: snapshot.providers.text_space_id.clone(),
            visual_space_id: snapshot.providers.visual_space_id.clone(),
        },
        notes,
        search_service: service_status,
    };

    let items_empty = cards.is_empty();
    let suggestions = build_suggestions(
        &understanding,
        items_empty,
        top_lexical_score,
        top_confidence,
    );

    let truncated = has_more || inline_omitted || route_truncated;
    let result = SearchResult {
        interpretation,
        items: cards.into_iter().map(|work| work.card).collect(),
        index_generation,
        retrieval,
        has_more,
        next_cursor,
        truncated,
        truncation_reasons,
        suggestions,
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

fn filter_value_summary(filters: &SearchFilters) -> Value {
    serde_json::to_value(filters).unwrap_or_else(|_| json!({}))
}

fn build_suggestions(
    understanding: &Understanding,
    items_empty: bool,
    top_lexical_score: i64,
    confidence: Option<ResultConfidence>,
) -> Vec<String> {
    let mut suggestions = Vec::new();
    let has_terms = !understanding.terms.is_empty();
    if items_empty {
        let explicit = filter_value_summary(&understanding.explicit_filters);
        let effective = filter_value_summary(&understanding.effective_filters);
        if let Some(effective_object) = effective.as_object() {
            for (field, value) in effective_object {
                let from_explicit = explicit
                    .as_object()
                    .is_some_and(|object| object.contains_key(field));
                let rendered = store::canonical_json(value);
                if from_explicit {
                    suggestions.push(format!("Relax explicit filter {field}={rendered}."));
                } else {
                    suggestions.push(format!("Relax parsed constraint {field}={rendered}."));
                }
            }
        }
        if has_terms {
            suggestions.push("Try fewer or more general query terms.".to_string());
        }
        if !understanding.soft_intents.is_empty() {
            suggestions.push("Try a broader query or a synonym for soft intents.".to_string());
        }
        if suggestions.is_empty() {
            suggestions.push("Add descriptive keywords or tags.".to_string());
        }
    } else if confidence.is_none_or(|confidence| confidence.is_low()) {
        if has_terms && top_lexical_score < LOW_CONFIDENCE_SCORE {
            suggestions.push(
                "Add terms from an asset title or tags to improve match confidence.".to_string(),
            );
        }
        if !understanding.soft_intents.is_empty() {
            let intents: Vec<String> = understanding
                .soft_intents
                .iter()
                .map(|intent| format!("{}={}", intent.kind, intent.value))
                .collect();
            suggestions.push(format!(
                "Try relaxing soft intents ({}) with broader terms or synonyms; parsed constraints, explicit filters and access scope remain unchanged.",
                intents.join(", ")
            ));
        }
    }
    suggestions
}

// ---------------------------------------------------------------------------
// facets.list
// ---------------------------------------------------------------------------

pub fn facets(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    match facets_inner(state, values, &crate::dispatch::AuthContext::Admin) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

pub(crate) fn facets_for_auth(
    state: &CoreState,
    auth: &crate::dispatch::AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    match facets_inner(state, values, auth) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

struct ParsedFacets {
    filters: SearchFilters,
    fields: Vec<String>,
    explicit_fields: bool,
}

fn parse_facets_params(values: &Value) -> Result<ParsedFacets, ApiError> {
    let Some(object) = values.as_object() else {
        return Err(
            params::invalid_params("params must be an object").with_detail("field", "params")
        );
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "filters" | "fields") {
            return Err(params::unknown_field(key, "facets.list params"));
        }
    }
    let filters = match object.get("filters") {
        None => SearchFilters::default(),
        Some(value) => parse_filters(value)?,
    };
    let explicit_fields = object.contains_key("fields");
    let fields = match object.get("fields") {
        None => DEFAULT_FACET_FIELDS
            .iter()
            .map(|name| (*name).to_string())
            .collect(),
        Some(value) => {
            let Some(items) = value.as_array() else {
                return Err(invalid(
                    "fields must be an array of strings",
                    "fields",
                    "invalid_type",
                ));
            };
            let mut fields = Vec::with_capacity(items.len());
            for item in items {
                let Some(name) = item.as_str() else {
                    return Err(invalid(
                        "fields must be an array of strings",
                        "fields",
                        "invalid_type",
                    ));
                };
                if !FACET_FIELD_NAMES.contains(&name) {
                    return Err(
                        ApiError::new(ErrorCode::InvalidRequest, "unknown facet field")
                            .with_detail("field", name.to_string())
                            .with_detail("reason", "unknown_field"),
                    );
                }
                if !fields.iter().any(|existing| existing == name) {
                    fields.push(name.to_string());
                }
            }
            fields
        }
    };
    Ok(ParsedFacets {
        filters,
        fields,
        explicit_fields,
    })
}

fn facet_value_type(name: &str) -> FacetValueType {
    match name {
        "asset_class"
        | "mime"
        | "format_id"
        | "format_subtype"
        | "model_family"
        | "frame_structure_mode"
        | "series"
        | "collection"
        | "rights_status"
        | "rights_review_status" => FacetValueType::Enum,
        "transparent" | "has_alpha_channel" | "loop" => FacetValueType::Boolean,
        "slot_count" | "playback_frame_count" => FacetValueType::Integer,
        "fps" => FacetValueType::Number,
        _ => FacetValueType::String,
    }
}

fn format_f64_canonical(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn facet_aliases(value: &str, group: &str, groups: &[AliasGroup]) -> Vec<String> {
    if group != "tags" {
        return Vec::new();
    }
    let normalized = normalize_text(value);
    let value_key = value.trim().to_lowercase();
    let mut aliases = Vec::new();
    let mut seen = HashSet::new();
    for alias_group in groups {
        if !alias_group.matches_normalized(&normalized) {
            continue;
        }
        let canonical_key = alias_group.canonical.trim().to_lowercase();
        if canonical_key != value_key && seen.insert(canonical_key) {
            aliases.push(alias_group.canonical.clone());
        }
        for alias in &alias_group.aliases {
            let alias_key = alias.trim().to_lowercase();
            if alias_key != value_key && seen.insert(alias_key) {
                aliases.push(alias.clone());
            }
        }
    }
    aliases
}

fn facets_inner(
    state: &CoreState,
    values: &Value,
    auth: &crate::dispatch::AuthContext,
) -> Result<Value, ApiError> {
    let parsed = parse_facets_params(values)?;
    let now = now_epoch();
    let (snapshot, scope, collection_names) = {
        let conn = state.db.lock();
        crate::dispatch::recheck_session(
            &conn,
            state.library_id(),
            auth.session().map(|session| session.session_id.as_str()),
        )?;
        let scope = AccessScope::load(&conn, auth)?;
        validate_search_filters_for_access(&conn, &scope, &parsed.filters)?;
        drop(conn);
        crate::content::repair_missing_content_for_read(state)?;
        let conn = state.db.lock();
        crate::dispatch::recheck_session(
            &conn,
            state.library_id(),
            auth.session().map(|session| session.session_id.as_str()),
        )?;
        let scope = AccessScope::load(&conn, auth)?;
        validate_search_filters_for_access(&conn, &scope, &parsed.filters)?;
        let mut snapshot = load_snapshot(&conn)?;
        apply_access_to_snapshot(&conn, &mut snapshot, &scope)?;
        let mut statement = db::map_db(
            "facet collections prepare",
            conn.prepare("SELECT collection_id, name FROM collections ORDER BY collection_id ASC"),
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        let collection_names: BTreeMap<String, String> =
            db::map_db("facet collections query", rows)?
                .into_iter()
                .collect();
        (snapshot, scope, collection_names)
    };
    if parsed.explicit_fields && scope.is_restricted() {
        for name in &parsed.fields {
            let required = match name.as_str() {
                "tags" => Some("tags"),
                "series" => Some("series"),
                "collection" => Some("collections"),
                "rights_status" => Some("valid_until"),
                "rights_review_status" => Some("review_status"),
                "rights_license_scope" => Some("license_scope"),
                "rights_responsible_party" => Some("responsible_party"),
                _ => None,
            };
            if let Some(field) = required
                && !scope.field_potentially_readable(field)
            {
                return Err(field_out_of_scope(field));
            }
        }
    }
    let groups = snapshot.aliases.clone();
    let filtered: Vec<(&Candidate, FilterOutcome)> = snapshot
        .candidates
        .iter()
        .filter_map(|candidate| {
            let outcome = evaluate_filters(candidate, &parsed.filters, &snapshot.normalizer);
            outcome.matched.then_some((candidate, outcome))
        })
        .collect();

    let field_ok = |candidate: &Candidate, field: &str| -> bool {
        scope.is_unrestricted()
            || scope.can_read_field(&candidate.asset_id, &candidate.placement_path, field)
    };
    let facet_field_available = |field: &str| -> bool {
        scope.is_unrestricted() || scope.field_potentially_readable(field)
    };

    let mut result_fields = Vec::with_capacity(parsed.fields.len());
    for name in &parsed.fields {
        if name == "completeness" {
            let mut values = Vec::new();
            for field in COMPLETENESS_FIELD_ORDER {
                let missing = filtered
                    .iter()
                    .filter(|(candidate, _)| {
                        field_ok(candidate, field)
                            && metadata_field_missing(&candidate.metadata, field)
                    })
                    .count() as u64;
                if missing > 0 {
                    values.push(FacetValue {
                        value: (*field).to_string(),
                        aliases: Vec::new(),
                        count: missing,
                    });
                }
            }
            result_fields.push(FacetField {
                name: name.clone(),
                value_type: FacetValueType::String,
                values,
                unknown_count: 0,
            });
            continue;
        }
        let required_field = match name.as_str() {
            "tags" => Some("tags"),
            "series" => Some("series"),
            "collection" => Some("collections"),
            "rights_status" => Some("valid_until"),
            "rights_review_status" => Some("review_status"),
            "rights_license_scope" => Some("license_scope"),
            "rights_responsible_party" => Some("responsible_party"),
            _ => None,
        };
        if let Some(field) = required_field
            && !facet_field_available(field)
        {
            result_fields.push(FacetField {
                name: name.clone(),
                value_type: facet_value_type(name),
                values: Vec::new(),
                unknown_count: 0,
            });
            continue;
        }
        let mut counts: BTreeMap<String, u64> = BTreeMap::new();
        let mut unknown_count = 0u64;
        for (candidate, outcome) in &filtered {
            let candidate = *candidate;
            let summary = &candidate.version.summary;
            let facts = &candidate.version.technical_facts;
            match name.as_str() {
                "asset_class" => {
                    *counts
                        .entry(assets::asset_class_as_str(candidate.asset_class).to_string())
                        .or_insert(0) += 1;
                }
                "mime" => {
                    *counts.entry(facts.mime.clone()).or_insert(0) += 1;
                }
                "format_id" => match &candidate.format_id {
                    Some(value) => {
                        *counts.entry(value.clone()).or_insert(0) += 1;
                    }
                    None => unknown_count += 1,
                },
                "format_subtype" => match &candidate.format_subtype {
                    Some(value) => {
                        *counts.entry(value.clone()).or_insert(0) += 1;
                    }
                    None => unknown_count += 1,
                },
                "model_family" => match candidate.model_facts.as_ref() {
                    Some(facts) => {
                        *counts.entry(facts.family.clone()).or_insert(0) += 1;
                    }
                    None => unknown_count += 1,
                },
                "model_action" | "model_skin" | "model_expression" | "model_material"
                | "model_motion_group" => {
                    let values = candidate
                        .model_facts
                        .as_ref()
                        .map(|facts| match name.as_str() {
                            "model_action" => &facts.actions,
                            "model_skin" => &facts.skins,
                            "model_expression" => &facts.expressions,
                            "model_material" => &facts.materials,
                            _ => &facts.motion_groups,
                        });
                    match values {
                        Some(values) => {
                            for value in values {
                                *counts.entry(value.clone()).or_insert(0) += 1;
                            }
                        }
                        None => unknown_count += 1,
                    }
                }
                "frame_structure_mode" => {
                    let mode = match summary.mode {
                        FrameStructureMode::Single => "single",
                        FrameStructureMode::Grid => "grid",
                        FrameStructureMode::Explicit => "explicit",
                        FrameStructureMode::Files => "files",
                        FrameStructureMode::None => "none",
                    };
                    *counts.entry(mode.to_string()).or_insert(0) += 1;
                }
                "transparent" => {
                    if summary.mode == FrameStructureMode::None {
                        unknown_count += 1;
                    } else {
                        let value = facts.transparent_pixel_count > 0;
                        *counts.entry(value.to_string()).or_insert(0) += 1;
                    }
                }
                "has_alpha_channel" => {
                    if summary.mode == FrameStructureMode::None {
                        unknown_count += 1;
                    } else {
                        *counts
                            .entry(facts.has_alpha_channel.to_string())
                            .or_insert(0) += 1;
                    }
                }
                "slot_count" => {
                    if summary.mode == FrameStructureMode::None {
                        unknown_count += 1;
                    } else {
                        *counts.entry(summary.slot_count.to_string()).or_insert(0) += 1;
                    }
                }
                "playback_frame_count" => {
                    let sequence_facts = facts_for(candidate, outcome.matched_sequence.as_deref());
                    match sequence_facts.playback_frame_count {
                        Some(value) => {
                            *counts.entry(value.to_string()).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "fps" => {
                    let sequence_facts = facts_for(candidate, outcome.matched_sequence.as_deref());
                    match sequence_facts.fps {
                        Some(value) => {
                            *counts.entry(format_f64_canonical(value)).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "loop" => {
                    let sequence_facts = facts_for(candidate, outcome.matched_sequence.as_deref());
                    match sequence_facts.loop_play {
                        Some(value) => {
                            *counts.entry(value.to_string()).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "tags" => {
                    if !field_ok(candidate, "tags") {
                        continue;
                    }
                    let asset_tags: BTreeSet<String> = candidate
                        .metadata
                        .tags
                        .iter()
                        .map(|tag| snapshot.normalizer.normalize(tag))
                        .filter(|tag| !tag.is_empty())
                        .collect();
                    for tag in asset_tags {
                        *counts.entry(tag).or_insert(0) += 1;
                    }
                }
                "series" => {
                    if !field_ok(candidate, "series") {
                        continue;
                    }
                    let series = candidate
                        .metadata
                        .series
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty());
                    match series {
                        Some(value) => {
                            *counts.entry(value.to_string()).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "collection" => {
                    if !field_ok(candidate, "collections") {
                        continue;
                    }
                    let mut any = false;
                    for collection_id in &candidate.metadata.collections {
                        if collection_names.contains_key(collection_id) {
                            *counts.entry(collection_id.clone()).or_insert(0) += 1;
                            any = true;
                        }
                    }
                    if !any {
                        unknown_count += 1;
                    }
                }
                "rights_status" => {
                    if !field_ok(candidate, "valid_until") {
                        continue;
                    }
                    match candidate.rights.status_at(now) {
                        RightsStatus::Valid => {
                            *counts.entry("valid".to_string()).or_insert(0) += 1;
                        }
                        RightsStatus::Expired => {
                            *counts.entry("expired".to_string()).or_insert(0) += 1;
                        }
                        RightsStatus::Unknown => unknown_count += 1,
                    }
                }
                "rights_review_status" => {
                    if !field_ok(candidate, "review_status") {
                        continue;
                    }
                    match candidate.rights.review_status() {
                        Some(status) => {
                            *counts.entry(status.as_str().to_string()).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "rights_license_scope" => {
                    if !field_ok(candidate, "license_scope") {
                        continue;
                    }
                    let value = candidate.rights.field(RightsField::LicenseScope);
                    match value.value.as_deref().filter(|_| value.known) {
                        Some(text) => {
                            *counts.entry(text.to_string()).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "rights_responsible_party" => {
                    if !field_ok(candidate, "responsible_party") {
                        continue;
                    }
                    let value = candidate.rights.field(RightsField::ResponsibleParty);
                    match value.value.as_deref().filter(|_| value.known) {
                        Some(text) => {
                            *counts.entry(text.to_string()).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                _ => {}
            }
        }
        let mut values: Vec<(String, u64)> =
            counts.into_iter().filter(|(_, count)| *count > 0).collect();
        values.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
        let facet_values = values
            .into_iter()
            .map(|(value, count)| {
                let aliases = if name == "collection" {
                    collection_names.get(&value).cloned().into_iter().collect()
                } else {
                    facet_aliases(&value, name, &groups)
                };
                FacetValue {
                    aliases,
                    value,
                    count,
                }
            })
            .collect();
        result_fields.push(FacetField {
            name: name.clone(),
            value_type: facet_value_type(name),
            values: facet_values,
            unknown_count,
        });
    }
    let result = FacetsListResult {
        fields: result_fields,
        index_generation: snapshot.index_generation,
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

// ---------------------------------------------------------------------------
// Derived search_documents maintenance (outbox consumer / rebuild)
// ---------------------------------------------------------------------------

fn delete_search_document(conn: &Connection, asset_id: &str) -> Result<(), ApiError> {
    db::map_db(
        "search document delete",
        conn.execute(
            "DELETE FROM search_documents WHERE asset_id = ?1",
            params![asset_id],
        ),
    )?;
    Ok(())
}

fn upsert_search_document_from_authority(
    conn: &Connection,
    asset_id: &str,
    groups: &[AliasGroup],
    now_text: &str,
) -> Result<(), ApiError> {
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return delete_search_document(conn, asset_id);
    };
    if asset.lifecycle != LifecycleState::Active {
        return delete_search_document(conn, asset_id);
    }
    let Some(version_id) = asset.current_version_id.clone() else {
        return delete_search_document(conn, asset_id);
    };
    let Some(version) = assets::load_version(conn, &version_id)? else {
        return delete_search_document(conn, asset_id);
    };
    let filename = primary_filename(&version);
    let doc = build_lexical_doc(filename, &asset.metadata, groups);
    let semantic = analysis::current_semantic_evidence(conn, asset_id, &version)?;
    let semantic_json = semantic_doc_json(semantic.as_ref())?;
    let ocr_entries = analysis::current_ocr_entries(conn, asset_id, &version)?;
    let ocr_json = ocr_doc_json(&ocr_entries)?;
    let content_json = crate::content::content_doc_json(conn, &version_id)?;
    let tags_json = serde_json::to_string(&doc.tags)
        .map_err(|error| db::internal_error("search tags encode", error))?;
    let aliases_json = serde_json::to_string(&doc.aliases)
        .map_err(|error| db::internal_error("search aliases encode", error))?;
    db::map_db(
        "search document upsert",
        conn.execute(
            "INSERT INTO search_documents(
                asset_id, version_id, metadata_revision, filename, title, summary,
                description, tags_json, aliases_json, indexed_at, semantic_json, ocr_json,
                content_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(asset_id) DO UPDATE SET
                version_id = excluded.version_id,
                metadata_revision = excluded.metadata_revision,
                filename = excluded.filename,
                title = excluded.title,
                summary = excluded.summary,
                description = excluded.description,
                tags_json = excluded.tags_json,
                aliases_json = excluded.aliases_json,
                indexed_at = excluded.indexed_at,
                semantic_json = excluded.semantic_json,
                ocr_json = excluded.ocr_json,
                content_json = excluded.content_json",
            params![
                asset_id,
                version.version_id,
                asset.metadata_revision as i64,
                doc.filename,
                doc.title,
                doc.summary,
                doc.description,
                tags_json,
                aliases_json,
                now_text,
                semantic_json,
                ocr_json,
                content_json,
            ],
        ),
    )?;
    Ok(())
}

/// Refreshes the derived lexical document for one asset inside a short
/// transaction (called by the outbox consumer after authoritative changes).
pub fn refresh_search_document_tx(
    conn: &Connection,
    asset_id: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    let groups = load_alias_groups(conn)?;
    upsert_search_document_from_authority(conn, asset_id, &groups, now_text)
}

#[allow(clippy::type_complexity)]
fn search_index_needs_rebuild(conn: &Connection) -> Result<bool, ApiError> {
    let active: i64 = db::map_db(
        "search index active count",
        conn.query_row(
            "SELECT COUNT(*) FROM assets
             WHERE lifecycle = 'active' AND current_version_id IS NOT NULL",
            [],
            |row| row.get(0),
        ),
    )?;
    let documents: i64 = db::map_db(
        "search index document count",
        conn.query_row("SELECT COUNT(*) FROM search_documents", [], |row| {
            row.get(0)
        }),
    )?;
    let fresh: i64 = db::map_db(
        "search index fresh count",
        conn.query_row(
            "SELECT COUNT(*) FROM assets a
             JOIN search_documents d ON d.asset_id = a.asset_id
             WHERE a.lifecycle = 'active'
               AND a.current_version_id IS NOT NULL
               AND d.version_id = a.current_version_id
               AND d.metadata_revision = a.metadata_revision",
            [],
            |row| row.get(0),
        ),
    )?;
    if active != fresh || documents != fresh {
        return Ok(true);
    }
    // Version and metadata revision alone miss alias and semantic drift: a
    // controlled-term update or settled semantic suggestion changes the
    // derived document without touching authority, and schema v9 documents
    // can carry stale aliases and semantic_json='{}'.
    let groups = load_alias_groups(conn)?;
    let stored: Vec<(
        String,
        String,
        i64,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
    )> = {
        let mut statement = db::map_db(
            "search index drift documents prepare",
            conn.prepare(
                "SELECT asset_id, version_id, metadata_revision, filename, title, summary,
                        description, tags_json, aliases_json, semantic_json, ocr_json, content_json
                 FROM search_documents ORDER BY asset_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| {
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
                    row.get(11)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("search index drift documents", rows)?
    };
    for (
        asset_id,
        version_id,
        metadata_revision,
        filename,
        title,
        summary,
        description,
        tags_json,
        aliases_json,
        semantic_json,
        ocr_json,
        content_json,
    ) in stored
    {
        let Some(asset) = assets::load_asset(conn, &asset_id)? else {
            return Ok(true);
        };
        if asset.lifecycle != LifecycleState::Active
            || asset.current_version_id.as_deref() != Some(version_id.as_str())
        {
            return Ok(true);
        }
        let Some(version) = assets::load_version(conn, &version_id)? else {
            return Ok(true);
        };
        let expected_doc = build_lexical_doc(primary_filename(&version), &asset.metadata, &groups);
        let semantic = analysis::current_semantic_evidence(conn, &asset_id, &version)?;
        let expected_semantic_json = semantic_doc_json(semantic.as_ref())?;
        let ocr_entries = analysis::current_ocr_entries(conn, &asset_id, &version)?;
        let expected_ocr_json = ocr_doc_json(&ocr_entries)?;
        let expected_content_json = crate::content::content_doc_json(conn, &version_id)?;
        let drift = metadata_revision.max(0) as u64 != asset.metadata_revision
            || filename != expected_doc.filename
            || title != expected_doc.title
            || summary != expected_doc.summary
            || description != expected_doc.description
            || canonical_json_opt(&tags_json) != canonical_list_json(&expected_doc.tags)
            || canonical_json_opt(&aliases_json) != canonical_list_json(&expected_doc.aliases)
            || canonical_json_opt(&semantic_json) != canonical_json_opt(&expected_semantic_json)
            || canonical_json_opt(&ocr_json) != canonical_json_opt(&expected_ocr_json)
            || canonical_json_opt(&content_json) != canonical_json_opt(&expected_content_json);
        if drift {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Rebuilds the derived lexical index from authoritative rows if it is
/// missing, stale, or has rows for non-active assets. A no-op while derived
/// processing is paused.
pub fn reconcile_search_index(state: &CoreState) -> Result<bool, ApiError> {
    {
        let conn = state.db.lock();
        if derived::derived_paused_conn(&conn)? {
            return Ok(false);
        }
    }
    // Restore and derived cleanup clear content profiles/units; rebuild them
    // outside any database lock before synthesizing search documents.
    crate::content::repair_missing_content(state)?;
    let mut conn = state.db.lock();
    if derived::derived_paused_conn(&conn)? {
        return Ok(false);
    }
    let flagged = store::get_setting(&conn, "search_documents_reconcile")?
        .map(|value| value == "true")
        .unwrap_or(false);
    if !flagged && !search_index_needs_rebuild(&conn)? {
        return Ok(false);
    }
    let groups = load_alias_groups(&conn)?;
    let now_text = now_rfc3339();
    let tx = db::map_db("search index rebuild begin", conn.transaction())?;
    db::map_db(
        "search index clear",
        tx.execute("DELETE FROM search_documents", []),
    )?;
    let asset_ids: Vec<String> = {
        let mut statement = db::map_db(
            "search index rebuild ids prepare",
            tx.prepare(
                "SELECT asset_id FROM assets
                 WHERE lifecycle = 'active' AND current_version_id IS NOT NULL
                 ORDER BY asset_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("search index rebuild ids", rows)?
    };
    for asset_id in asset_ids {
        upsert_search_document_from_authority(&tx, &asset_id, &groups, &now_text)?;
    }
    store::set_setting(&tx, "search_documents_reconcile", "false")?;
    store::bump_index_generation(&tx)?;
    db::map_db("search index rebuild commit", tx.commit())?;
    Ok(true)
}

/// Convenience helper for tests/other modules: current generation value.
#[allow(dead_code)]
pub fn current_index_generation(conn: &Connection) -> Result<u64, ApiError> {
    Ok(store::get_setting(conn, "index_generation")?
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_groups() -> Vec<AliasGroup> {
        let raw = [
            (
                "向上爆发",
                vec!["upward_burst", "upward burst", "upward-burst"],
            ),
            (
                "灰白",
                vec!["gray", "grey", "gray-white", "grey-white", "white"],
            ),
            ("爆发", vec!["burst", "explosion"]),
            ("特效", vec!["effect", "effects", "vfx", "fx"]),
            ("透明", vec!["transparent", "transparency"]),
            ("单次", vec!["once", "single play", "play once"]),
            ("循环", vec!["loop", "looping"]),
            ("向上", vec!["upward", "up", "rising"]),
            ("向下", vec!["downward", "down", "falling"]),
            ("角色脚下", vec!["underfoot", "character feet", "feet"]),
            ("受击", vec!["hit", "impact"]),
            ("反馈", vec!["feedback"]),
            ("起始", vec!["start", "initial"]),
            ("峰值", vec!["peak", "max"]),
            ("消散", vec!["fade", "dissipate"]),
            ("能量", vec!["energy"]),
        ];
        raw.into_iter()
            .map(|(canonical, aliases)| AliasGroup {
                canonical: canonical.to_string(),
                aliases: aliases.into_iter().map(str::to_string).collect(),
            })
            .collect()
    }

    #[test]
    fn parser_extracts_multiconstraint_chinese_and_english() {
        let groups = test_groups();
        let zh = understand_query(
            Some("7帧 12fps 单次 透明"),
            &SearchFilters::default(),
            &groups,
        );
        assert!(zh.terms.is_empty(), "terms: {:?}", zh.terms);
        assert_eq!(zh.effective_filters.playback_frame_count, Some(7));
        assert_eq!(zh.effective_filters.fps, Some(12.0));
        assert_eq!(zh.effective_filters.loop_play, Some(false));
        assert_eq!(zh.effective_filters.transparent, Some(true));

        let en = understand_query(
            Some("7 frames 12 FPS loop transparent"),
            &SearchFilters::default(),
            &groups,
        );
        assert_eq!(en.effective_filters.playback_frame_count, Some(7));
        assert_eq!(en.effective_filters.fps, Some(12.0));
        assert_eq!(en.effective_filters.loop_play, Some(true));
        assert_eq!(en.effective_filters.transparent, Some(true));
    }

    #[test]
    fn parser_extracts_exploratory_soft_intents_and_aliases() {
        let groups = test_groups();
        let understanding = understand_query(
            Some("适合角色脚下的灰白色向上爆发特效"),
            &SearchFilters::default(),
            &groups,
        );
        assert_eq!(
            understanding.terms,
            vec!["角色脚下", "灰白", "向上爆发", "特效"]
        );
        assert_eq!(understanding.frame_direction.as_deref(), Some("up"));
        let intents: Vec<(String, String)> = understanding
            .soft_intents
            .iter()
            .map(|intent| (intent.kind.clone(), intent.value.clone()))
            .collect();
        assert!(intents.contains(&("color".to_string(), "gray-white".to_string())));
        assert!(intents.contains(&("direction".to_string(), "up".to_string())));
        assert!(intents.contains(&("effect".to_string(), "burst".to_string())));
        assert!(intents.contains(&("scenario".to_string(), "underfoot".to_string())));
        assert!(
            understanding
                .alias_matches
                .iter()
                .any(|alias| alias.canonical == "向上爆发" && alias.matched == "向上爆发")
        );
    }

    #[test]
    fn parser_explicit_filters_override_parsed_constraints() {
        let groups = test_groups();
        let explicit = SearchFilters {
            transparent: Some(false),
            playback_frame_count: Some(8),
            ..SearchFilters::default()
        };
        let understanding = understand_query(Some("7帧 transparent 12fps"), &explicit, &groups);
        assert_eq!(understanding.parsed_constraints.transparent, Some(true));
        assert_eq!(
            understanding.parsed_constraints.playback_frame_count,
            Some(7)
        );
        assert_eq!(understanding.parsed_constraints.fps, Some(12.0));
        assert_eq!(understanding.effective_filters.transparent, Some(false));
        assert_eq!(
            understanding.effective_filters.playback_frame_count,
            Some(8)
        );
        assert_eq!(understanding.effective_filters.fps, Some(12.0));
    }

    #[test]
    fn parser_dimensions_slots_modes_tags_and_stage() {
        let groups = test_groups();
        let source = understand_query(
            Some("256x128 source png tag:向上爆发"),
            &SearchFilters::default(),
            &groups,
        );
        assert_eq!(source.effective_filters.width, Some(256));
        assert_eq!(source.effective_filters.height, Some(128));
        assert_eq!(
            source.effective_filters.tags,
            Some(vec!["向上爆发".to_string()])
        );

        let cell = understand_query(
            Some("64×64 cell 8 slots grid"),
            &SearchFilters::default(),
            &groups,
        );
        assert_eq!(
            cell.effective_filters.cell_size,
            Some(shiori_api::Size {
                width: 64,
                height: 64
            })
        );
        assert_eq!(cell.effective_filters.slot_count, Some(8));
        assert_eq!(
            cell.effective_filters.frame_structure_mode,
            Some(FrameStructureMode::Grid)
        );

        let stage = understand_query(
            Some("peak frame up 灰白 burst"),
            &SearchFilters::default(),
            &groups,
        );
        assert_eq!(stage.frame_stage.as_deref(), Some("peak"));
        assert_eq!(stage.frame_direction.as_deref(), Some("up"));
        assert!(stage.terms.iter().any(|term| term == "灰白"));
        assert!(stage.terms.iter().any(|term| term == "burst"));
    }

    #[test]
    fn content_snippet_handles_case_folding_byte_length_changes() {
        let mut text = "K".repeat(120);
        text.push_str(&"İ".repeat(60));
        text.push_str("多字节中文关键词目标");
        text.push_str(&"尾".repeat(200));
        let snippet = content_snippet(&text, "关键词目标");
        assert!(snippet.contains("关键词目标"), "snippet: {snippet}");
        assert!(snippet.chars().count() <= 241);

        let kelvin_text = format!("{}kNeedle", "K".repeat(300));
        let snippet = content_snippet(&kelvin_text, "kneedle");
        assert!(
            snippet.trim_start_matches('…').starts_with('K'),
            "snippet: {snippet}"
        );

        let dotted = format!("{}iNeedle", "İ".repeat(300));
        let snippet = content_snippet(&dotted, "ineedle");
        assert!(
            snippet.trim_start_matches('…').starts_with('İ'),
            "snippet: {snippet}"
        );
    }
}
