//! Read-only retrieval: `assets.search` and `facets.list` (contract §8.14,
//! §8.15).
//!
//! Authoritative lifecycle/version/metadata rows are loaded first so trashed,
//! purged and superseded versions never enter the candidate set even when the
//! derived lexical index lags or is paused. The index is a rebuildable derived
//! projection; stale or missing rows fall back to the authoritative document
//! constructed on the fly.
//!
//! The pipeline stages live in sibling files: `snapshot` (loading), `scope`
//! (access rules), `filter_*`, `lexical`, `query_parser` / `understand`,
//! `pipeline` (fusion and ranking), `cards` (result shaping) and `facets`.
//! `similar` is the reference-frame similarity search (`assets.find_similar`);
//! `search_service` (shared with the `shiori-search` binary) and
//! `search_service_core` are the independent read-only search service and its
//! Core-side client. This file holds the entry points, shared ranking constants
//! and cursors.

mod cards;
mod compare;
mod cursor;
mod documents;
mod evidence;
mod facets;
mod filter_match;
mod filter_parse;
mod frames;
mod lexical;
mod pipeline;
mod query_parser;
mod request;
mod scope;
mod scoring;
pub mod search_service;
pub mod search_service_core;
pub mod similar;
mod snapshot;
mod understand;

use serde_json::Value;
use shiori_api::{ApiError, ErrorCode};

use self::facets::facets_inner;
use self::pipeline::search_inner;
use crate::process::state::CoreState;

pub(crate) use self::cards::{
    apply_search_previews, build_asset_card, build_frame_card, push_unique,
};
pub(crate) use self::compare::{CompareQueryOutput, run_compare_query};
pub(crate) use self::documents::reconcile_search_index_full;
pub use self::documents::{
    current_index_generation, reconcile_search_index, refresh_search_document_tx,
};
pub(crate) use self::filter_match::evaluate_filters;
pub(crate) use self::filter_parse::parse_filters;
pub(crate) use self::frames::{candidate_frames, frame_lookup, sequence_by_name, sequence_time_ms};
pub(crate) use self::request::{ParsedPreview, parse_preview_request};
pub(crate) use self::scope::{apply_access_to_snapshot, validate_search_filters_for_access};
pub(crate) use self::scoring::{
    ScoredAsset, SequenceFrameInfo, cosine_similarity, hit_reason, near_duplicate,
};
pub(crate) use self::snapshot::{
    Candidate, CompareSpaceOverride, Snapshot, load_current_vector, load_snapshot,
    snapshot_documents_from_snapshot, snapshot_state_matches,
};

pub(super) const SEARCH_CURSOR_VERSION: u32 = 2;

pub(super) const RRF_K: f64 = 60.0;

pub(super) const RERANK_WEIGHT: f64 = 0.05;

pub(super) const VECTOR_MIN_SIMILARITY: f64 = 0.05;

pub(super) const ROUTE_TOP_K_MIN: usize = 20;

pub(super) const ROUTE_TOP_K_MAX: usize = 200;

pub(super) const MAX_INLINE_PREVIEW_BASE64_BYTES: usize = 16 * 1024 * 1024;

pub(super) const LOW_CONFIDENCE_SCORE: i64 = 500;

pub(super) const LOW_CONFIDENCE_FUSED_SCORE: f64 = 0.025;

pub(super) const LOW_CONFIDENCE_EVIDENCE_SCORE: f64 = 0.30;

pub(super) const LOW_CONFIDENCE_VECTOR_SIMILARITY: f64 = 0.35;

pub(super) fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

// ---------------------------------------------------------------------------
// assets.search
// ---------------------------------------------------------------------------
pub fn search(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    search_for_session(state, values, &crate::process::dispatch::AuthContext::Admin)
}

pub(crate) fn search_for_session(
    state: &CoreState,
    values: &Value,
    auth: &crate::process::dispatch::AuthContext,
) -> (Result<Value, ApiError>, bool) {
    (search_inner(state, values, auth), false)
}

// ---------------------------------------------------------------------------
// facets.list
// ---------------------------------------------------------------------------
pub fn facets(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    match facets_inner(state, values, &crate::process::dispatch::AuthContext::Admin) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

pub(crate) fn facets_for_auth(
    state: &CoreState,
    auth: &crate::process::dispatch::AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    match facets_inner(state, values, auth) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

#[cfg(test)]
mod tests {
    use super::lexical::content_snippet;
    use super::snapshot::AliasGroup;
    use super::understand::understand_query;
    use shiori_api::FrameStructureMode;
    use shiori_api::SearchFilters;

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
    fn parser_stopword_splits_keep_standalone_single_char_terms() {
        let groups = test_groups();
        let cases: &[(&str, &[&str])] = &[
            ("拖尾与风", &["拖尾", "风"]),
            ("红色的光", &["红色", "光"]),
            ("风", &["风"]),
            ("红与灰", &["红", "灰"]),
            ("红色与光", &["红色", "光"]),
            ("灰白与色", &["灰白", "色"]),
            ("灰白色", &["灰白"]),
            (
                "适合角色脚下的灰白色向上爆发特效",
                &["角色脚下", "灰白", "向上爆发", "特效"],
            ),
        ];
        for (query, expected) in cases {
            let understanding = understand_query(Some(query), &SearchFilters::default(), &groups);
            let terms: Vec<&str> = understanding.terms.iter().map(String::as_str).collect();
            assert_eq!(&terms, expected, "query {query}");
        }

        let combined = understand_query(
            Some("红色的光向上爆发特效"),
            &SearchFilters::default(),
            &groups,
        );
        assert_eq!(combined.terms, vec!["红色", "光", "向上爆发", "特效"]);
        assert!(
            combined
                .soft_intents
                .iter()
                .any(|intent| intent.kind == "color" && intent.value == "red")
        );
        assert!(
            combined
                .alias_matches
                .iter()
                .any(|alias| alias.canonical == "向上爆发" && alias.matched == "向上爆发")
        );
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
