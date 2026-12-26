//! Embedding calls, fusion scoring, confidence and visual near-duplicate collapse.

use std::collections::HashMap;

use shiori_api::{HitReason, HitReasonKind, TimedMatch};

use super::cards::push_unique;
use super::evidence::space_note_suffix;
use super::snapshot::{Candidate, SearchProviders, TimedSearchFrame};
use super::{
    LOW_CONFIDENCE_EVIDENCE_SCORE, LOW_CONFIDENCE_FUSED_SCORE, LOW_CONFIDENCE_SCORE,
    LOW_CONFIDENCE_VECTOR_SIMILARITY,
};
use crate::analysis;
use crate::process::state::CoreState;

pub(super) struct CachedEmbedding {
    provider: analysis::ProviderIdentity,
    space_id: Option<String>,
    head_generation: Option<u32>,
    query: String,
    outcome: analysis::QueryOutcome,
}

#[derive(Default)]
pub(super) struct SearchCalls<'a> {
    pub(super) session_id: Option<&'a str>,
    pub(super) text: Option<CachedEmbedding>,
    pub(super) visual: Option<CachedEmbedding>,
    pub(super) rerank_attempted: bool,
    pub(super) provider_calls: u64,
    pub(super) cost_cents: u64,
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
    pub(super) fn embedding(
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

pub(super) struct FilterMatch {
    pub(super) candidate_index: usize,
    pub(super) matched_sequence: Option<String>,
    pub(super) filter_reasons: Vec<HitReason>,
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

pub(super) struct ScoredFrame {
    pub(super) candidate_index: usize,
    pub(super) frame: SequenceFrameInfo,
    pub(super) final_score: f64,
    pub(super) fused_score: f64,
    pub(super) evidence_score: f64,
    pub(super) lexical_score: i64,
    pub(super) vector_similarity: Option<f64>,
    pub(super) reasons: Vec<HitReason>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ResultConfidence {
    pub(super) fused: f64,
    pub(super) evidence: f64,
    pub(super) lexical: i64,
    pub(super) vector_similarity: Option<f64>,
}

impl ResultConfidence {
    /// Low confidence only when no signal (lexical, vector, evidence or
    /// multi-route fusion) clears its stable threshold.
    pub(super) fn is_low(&self) -> bool {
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

pub(super) fn dedup_reasons(reasons: Vec<HitReason>) -> Vec<HitReason> {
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

pub(super) fn collapse_visual_duplicates(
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

pub(super) const RERANK_LIMIT: usize = 5;

// Keep the optional model bonus below one first-place RRF contribution.
const MULTIMODAL_WEIGHT: f64 = 0.006;

pub(super) struct ShortlistEntry<'a> {
    pub(super) candidate: &'a Candidate,
    pub(super) frame_key: String,
    pub(super) score: &'a mut f64,
    pub(super) reasons: &'a mut Vec<HitReason>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn rerank_shortlist(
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
