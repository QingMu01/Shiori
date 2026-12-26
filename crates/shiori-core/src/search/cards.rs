//! Result shaping: technical facts, preview application, result cards and suggestions.

use base64::Engine as _;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, HitReason, InlinePreview, PreviewKind, PreviewManifest, PreviewRef, ProcessingState,
    ProcessingStatus, SearchCard, SearchFacts, SearchFilters, SearchResultLevel,
};

use super::request::ParsedPreview;
use super::scoring::{ResultConfidence, SequenceFrameInfo, dedup_reasons};
use super::snapshot::Candidate;
use super::understand::Understanding;
use super::{LOW_CONFIDENCE_SCORE, MAX_INLINE_PREVIEW_BASE64_BYTES};
use crate::preview::{PreviewIdentityInput, PreviewInput};
use crate::process::auth::sha256_hex;
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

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
    let relative_path = crate::preview::preview_relative_path(&manifest.preview_id);
    let manifest_json = serde_json::to_string(manifest)
        .map_err(|error| crate::storage::db::internal_error("preview manifest encode", error))?;
    crate::storage::db::map_db(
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
                manifest_json = excluded.manifest_json
             WHERE derived_outputs.output_kind != 'preview'
                OR derived_outputs.asset_id IS NOT excluded.asset_id
                OR derived_outputs.version_id IS NOT excluded.version_id
                OR derived_outputs.processor_id != excluded.processor_id
                OR derived_outputs.processor_version != excluded.processor_version
                OR derived_outputs.relative_path != excluded.relative_path
                OR derived_outputs.manifest_json IS NOT excluded.manifest_json
                OR (excluded.content_sha256 != ''
                    AND derived_outputs.content_sha256 != excluded.content_sha256)",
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
    pub(crate) inline_returned: u32,
    pub(crate) inline_omitted: u32,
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
    let mut inline_returned: u32 = 0;
    let mut inline_omitted: u32 = 0;
    let mut inline_base64_total: usize = 0;
    let root = state.library.root();

    for work in cards.iter_mut() {
        let candidate = &candidates[work.candidate_index];
        if request.kind == PreviewKind::Filmstrip && candidate.version.sequences.is_empty() {
            if request.inline {
                inline_omitted = inline_omitted.saturating_add(1);
                push_unique(truncation_reasons, "inline_preview_unavailable");
            }
            continue;
        }
        let selection = match crate::preview::select_frames(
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
                    inline_omitted = inline_omitted.saturating_add(1);
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                }
                continue;
            }
        };
        if selection.frames.is_empty() {
            if request.inline {
                inline_omitted = inline_omitted.saturating_add(1);
                push_unique(truncation_reasons, "inline_preview_unavailable");
            }
            continue;
        }
        let processor = match crate::preview::processor::selected_processor(request.kind) {
            Ok(processor) => processor,
            Err(_) => {
                if request.inline {
                    inline_omitted = inline_omitted.saturating_add(1);
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                }
                continue;
            }
        };
        let file_infos = match crate::preview::version_preview_file_infos(&candidate.version) {
            Ok(infos) => infos,
            Err(_) => {
                if request.inline {
                    inline_omitted = inline_omitted.saturating_add(1);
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
        let identity = match crate::preview::preview_identity(&identity_input) {
            Ok(identity) => identity,
            Err(_) => {
                if request.inline {
                    inline_omitted = inline_omitted.saturating_add(1);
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
            max_size: request.max_size,
        });
        if derived_paused {
            if request.inline {
                inline_omitted = inline_omitted.saturating_add(1);
                push_unique(truncation_reasons, "inline_preview_not_ready");
            }
            continue;
        }
        let files = match crate::preview::load_version_preview_files(root, &candidate.version) {
            Ok(files) => files,
            Err(_) => {
                if request.inline {
                    inline_omitted = inline_omitted.saturating_add(1);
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
        let plan = match crate::preview::plan_preview(&input) {
            Ok(plan) => plan,
            Err(_) => {
                if request.inline {
                    inline_omitted = inline_omitted.saturating_add(1);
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
            max_size: request.max_size,
        });
        if request.inline {
            let full_bytes = match crate::preview::render_plan_png(&plan, &files) {
                Ok(bytes) => bytes,
                Err(_) => {
                    inline_omitted = inline_omitted.saturating_add(1);
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                    pending.push(PendingPreviewIndex {
                        manifest,
                        content_sha256: String::new(),
                    });
                    continue;
                }
            };
            let thumb_bytes = match request.max_size {
                Some(max_size)
                    if crate::preview::thumbnail::needs_downscale(
                        manifest.width,
                        manifest.height,
                        max_size,
                    ) =>
                {
                    match crate::preview::thumbnail::downsample_png_bytes(&full_bytes, max_size) {
                        Ok(bytes) => bytes,
                        Err(_) => {
                            inline_omitted = inline_omitted.saturating_add(1);
                            push_unique(truncation_reasons, "inline_preview_unavailable");
                            pending.push(PendingPreviewIndex {
                                manifest,
                                content_sha256: String::new(),
                            });
                            continue;
                        }
                    }
                }
                _ => None,
            };
            let inline_bytes: &[u8] = thumb_bytes.as_deref().unwrap_or(&full_bytes);
            let data_base64 = base64::engine::general_purpose::STANDARD.encode(inline_bytes);
            if inline_base64_total.saturating_add(data_base64.len())
                > MAX_INLINE_PREVIEW_BASE64_BYTES
            {
                inline_omitted = inline_omitted.saturating_add(1);
                push_unique(truncation_reasons, "preview_budget_exceeded");
                pending.push(PendingPreviewIndex {
                    manifest,
                    content_sha256: String::new(),
                });
                continue;
            }
            if crate::preview::write_preview_cache(root, &manifest.preview_id, &full_bytes).is_err()
            {
                inline_omitted = inline_omitted.saturating_add(1);
                push_unique(truncation_reasons, "inline_preview_unavailable");
                pending.push(PendingPreviewIndex {
                    manifest,
                    content_sha256: String::new(),
                });
                continue;
            }
            inline_base64_total = inline_base64_total.saturating_add(data_base64.len());
            // The derived index always records the full cache PNG digest; the
            // inline payload may be a downsampled thumbnail variant.
            let full_sha256 = sha256_hex(&full_bytes);
            let inline_sha256 = if thumb_bytes.is_some() {
                sha256_hex(inline_bytes)
            } else {
                full_sha256.clone()
            };
            let inline = InlinePreview {
                preview: manifest.clone(),
                mime: "image/png".to_string(),
                byte_length: inline_bytes.len() as u64,
                image_sha256: inline_sha256,
                data_base64,
            };
            work.card.inline_preview = Some(inline);
            inline_returned = inline_returned.saturating_add(1);
            pending.push(PendingPreviewIndex {
                manifest,
                content_sha256: full_sha256,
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
        inline_returned,
        inline_omitted,
    })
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

fn filter_value_summary(filters: &SearchFilters) -> Value {
    serde_json::to_value(filters).unwrap_or_else(|_| json!({}))
}

pub(super) fn build_suggestions(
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
                let rendered = crate::storage::store::canonical_json(value);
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
