//! Candidate snapshots: authoritative rows plus derived features, scoped per request.

use rusqlite::OptionalExtension;
use std::collections::{BTreeSet, HashMap, HashSet};

use rusqlite::{Connection, params};
use shiori_api::{
    ApiError, AssetClass, FileRole, MetadataFields, ProcessingState, Rational, TaskKind,
};

use super::documents::{
    IndexedSearchDoc, apply_ocr_to_doc, apply_semantic_to_doc, build_lexical_doc,
    canonical_json_opt, load_alias_groups, ocr_doc_json, semantic_doc_json,
};
use super::lexical::normalize_text;
use crate::analysis;
use crate::assets::{self, VersionRow};
use crate::jobs::derived::DerivedFeatures;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AliasGroup {
    pub(super) canonical: String,
    pub(super) aliases: Vec<String>,
}

impl AliasGroup {
    pub(super) fn all_forms(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.canonical.as_str()).chain(self.aliases.iter().map(String::as_str))
    }

    pub(super) fn matches_normalized(&self, needle: &str) -> bool {
        self.all_forms().any(|form| normalize_text(form) == needle)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LexicalDoc {
    pub(super) filename: String,
    pub(super) title: String,
    pub(super) summary: String,
    pub(super) description: String,
    pub(super) tags: Vec<String>,
    pub(super) aliases: Vec<String>,
    pub(super) semantic_summary: String,
    pub(super) semantic_description: String,
    pub(super) semantic_tags: Vec<String>,
    pub(super) semantic_scenes: Vec<String>,
    pub(super) ocr: Vec<analysis::OcrTextEntry>,
    pub(super) content: Vec<crate::content::ContentDocEntry>,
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

pub(super) fn ocr_entry_key(entry: &analysis::OcrTextEntry) -> String {
    match entry.track_id.as_deref() {
        Some(track_id) => analysis::timed_analysis_frame_key(track_id, &entry.frame_key),
        None => entry.frame_key.clone(),
    }
}

pub(super) fn public_frame_key(candidate: &Candidate, internal_key: &str) -> String {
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
    pub(crate) rights: crate::access::rights::RightsState,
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
    fn none() -> Self {
        Self {
            text: None,
            visual: None,
            semantic: None,
            ocr: None,
            rerank: false,
            text_space_id: None,
            visual_space_id: None,
            text_head_generation: None,
            visual_head_generation: None,
            semantic_space_id: None,
            semantic_head_generation: None,
            ocr_space_id: None,
            ocr_head_generation: None,
            text_explicit: false,
            visual_explicit: false,
            text_state: "missing",
            visual_state: "missing",
        }
    }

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

type StoredSearchDocumentRow = (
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
);

pub(crate) fn active_revisions(conn: &Connection) -> Result<Vec<ActiveRevision>, ApiError> {
    let mut statement = crate::storage::db::map_db(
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
    crate::storage::db::map_db("active asset revisions query", rows)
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
    pub(crate) search_service: crate::search::search_service_core::SearchServiceConfig,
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
        && snapshot.derived_paused == crate::jobs::derived::derived_paused_conn(conn)?
        && snapshot.access_generation == crate::storage::store::access_generation(conn)?)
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
    let raw: Option<(i64, String)> = crate::storage::db::map_db(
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

pub(super) fn primary_filename(version: &VersionRow) -> String {
    version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .map(|file_ref| file_ref.name.clone())
        .unwrap_or_default()
}

pub(crate) fn load_snapshot(conn: &Connection) -> Result<Snapshot, ApiError> {
    load_snapshot_inner(conn, None, false)
}

pub(crate) fn load_snapshot_with_overrides(
    conn: &Connection,
    overrides: Option<&SnapshotOverrides>,
) -> Result<Snapshot, ApiError> {
    load_snapshot_inner(conn, overrides, false)
}

/// Lightweight snapshot for `facets.list`: skips search documents, semantic
/// evidence, OCR, content units, derived features, vectors and timed frames
/// that facets never consume.
pub(crate) fn load_snapshot_for_facets(conn: &Connection) -> Result<Snapshot, ApiError> {
    load_snapshot_inner(conn, None, true)
}

fn load_snapshot_inner(
    conn: &Connection,
    overrides: Option<&SnapshotOverrides>,
    facets_only: bool,
) -> Result<Snapshot, ApiError> {
    let aliases = load_alias_groups(conn)?;
    let derived_paused = if facets_only {
        false
    } else {
        crate::jobs::derived::derived_paused_conn(conn)?
    };
    let index_generation = crate::storage::store::index_generation(conn)?;
    let access_generation = if facets_only {
        0
    } else {
        crate::storage::store::access_generation(conn)?
    };
    let providers = if facets_only {
        SearchProviders::none()
    } else {
        SearchProviders::load_with_overrides(conn, overrides)?
    };
    let heads = if facets_only {
        Vec::new()
    } else {
        analysis::list_index_heads(conn)?
    };
    let search_service = if facets_only {
        crate::search::search_service_core::SearchServiceConfig::default()
    } else {
        crate::search::search_service_core::read_config(conn)?
    };

    let mut index_docs: HashMap<String, IndexedSearchDoc> = HashMap::new();
    if !facets_only {
        let index_rows: Vec<StoredSearchDocumentRow> = {
            let mut statement = crate::storage::db::map_db(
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
            crate::storage::db::map_db("search documents query", rows)?
        };
        index_docs = HashMap::with_capacity(index_rows.len());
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
                .map_err(|error| crate::storage::db::internal_error("search tags decode", error))?;
            let doc_aliases: Vec<String> =
                serde_json::from_str(&aliases_json).map_err(|error| {
                    crate::storage::db::internal_error("search aliases decode", error)
                })?;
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
    }

    let active_assets = assets::load_active_assets(conn)?;
    let revisions: Vec<ActiveRevision> = active_assets
        .iter()
        .filter_map(|asset| {
            asset.current_version_id.as_ref().map(|version_id| {
                (
                    asset.asset_id.clone(),
                    version_id.clone(),
                    asset.metadata_revision,
                )
            })
        })
        .collect();
    let mut active_versions = assets::load_active_current_versions(conn)?;
    let profiles = crate::content::load_active_profile_views(conn)?;
    let rights_states = crate::access::rights::load_active_states(conn)?;
    let derived_features_map = if facets_only {
        HashMap::new()
    } else {
        crate::jobs::derived::load_active_derived_features(conn)?
    };
    let units_map = if facets_only {
        HashMap::new()
    } else {
        crate::content::load_active_units(conn)?
    };
    let transcription_identity = if facets_only {
        None
    } else {
        analysis::effective_provider_view(conn, TaskKind::Transcription)?.identity
    };
    let mut candidates = Vec::with_capacity(active_assets.len());
    let mut lexical_indexed = 0u64;
    let mut semantic_indexed = 0u64;
    let mut semantic_partial = 0u64;
    let mut derived_features_indexed = 0u64;
    let mut text_vector_indexed = 0u64;
    let mut visual_vector_indexed = 0u64;
    for asset in active_assets {
        let Some(version_id) = asset.current_version_id.clone() else {
            continue;
        };
        let Some(version) = active_versions.remove(&version_id) else {
            continue;
        };
        let stored_profile = profiles.get(&version.version_id);
        let (format_id, format_subtype) =
            crate::content::search_format_identity_from_profile(&version, stored_profile);
        let model_facts = crate::content::model_search_facts_from_profile(stored_profile);
        let rights_state = rights_states
            .get(&asset.asset_id)
            .cloned()
            .unwrap_or_else(|| crate::access::rights::RightsState::unknown(1));
        let (
            doc,
            search_index_state,
            semantic,
            derived_features,
            text_vector,
            visual_vectors,
            timed_frames,
        ) = if facets_only {
            let filename = primary_filename(&version);
            let doc = LexicalDoc {
                filename,
                title: String::new(),
                summary: String::new(),
                description: String::new(),
                tags: Vec::new(),
                aliases: Vec::new(),
                semantic_summary: String::new(),
                semantic_description: String::new(),
                semantic_tags: Vec::new(),
                semantic_scenes: Vec::new(),
                ocr: Vec::new(),
                content: Vec::new(),
            };
            (
                doc,
                ProcessingState::Missing,
                None,
                None,
                None,
                Vec::new(),
                Vec::new(),
            )
        } else {
            let filename = primary_filename(&version);
            let authoritative_doc = build_lexical_doc(filename, &asset.metadata, &aliases);
            let semantic = match &providers.semantic {
                Some(identity) => analysis::current_semantic_evidence_for_identity(
                    conn,
                    &asset.asset_id,
                    &version,
                    identity,
                )?,
                None => None,
            };
            if let Some(evidence) = &semantic {
                semantic_indexed += 1;
                if !evidence.coverage_complete {
                    semantic_partial += 1;
                }
            }
            let ocr_entries = match &providers.ocr {
                Some(identity) => analysis::current_ocr_entries_for_identity(
                    conn,
                    &asset.asset_id,
                    &version,
                    identity,
                )?,
                None => Vec::new(),
            };
            let expected_aliases_json =
                serde_json::to_string(&authoritative_doc.aliases).map_err(|error| {
                    crate::storage::db::internal_error("search aliases encode", error)
                })?;
            let expected_semantic_json = semantic_doc_json(semantic.as_ref())?;
            let expected_ocr_json = ocr_doc_json(&ocr_entries)?;
            let units = units_map
                .get(&version.version_id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let expected_content_json = crate::content::content_doc_json_from_units(
                units,
                transcription_identity.as_ref(),
                providers.ocr.as_ref(),
            )?;
            let mut fresh_index = false;
            let base_doc = match index_docs.get(&asset.asset_id) {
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
            } else if index_docs.contains_key(&asset.asset_id) || derived_paused {
                ProcessingState::Pending
            } else {
                ProcessingState::Missing
            };
            let derived_features = derived_features_map.get(&version.version_id).cloned();
            if derived_features.is_some() {
                derived_features_indexed += 1;
            }
            let text_vector = if let Some(identity) = &providers.text {
                let digest = analysis::text_digest_for(conn, &asset, &version)?;
                load_current_vector(
                    conn,
                    "text_embedding",
                    &asset.asset_id,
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
                            &asset.asset_id,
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
                        &asset.asset_id,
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
            (
                doc,
                search_index_state,
                semantic,
                derived_features,
                text_vector,
                visual_vectors,
                timed_frames,
            )
        };
        candidates.push(Candidate {
            asset_id: asset.asset_id,
            asset_class: asset.asset_class,
            placement_path: asset.placement_path,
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
) -> Vec<crate::search::search_service::SnapshotDocument> {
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
            crate::search::search_service::SnapshotDocument {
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
    use crate::search::search_service::*;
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
