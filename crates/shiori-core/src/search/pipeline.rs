//! The `assets.search` pipeline executed over a loaded snapshot.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ErrorCode, HitReason, HitReasonKind, ProcessingState, ProcessingStatus,
    RetrievalCoverage, RetrievalInfo, RetrievalMode, RetrievalSearchService, SearchInterpretation,
    SearchResult, SearchResultLevel, TimedHitBasis, TimedMatch, TimedTrackKind,
};

use super::cards::{
    CardWork, apply_search_previews, build_asset_card, build_frame_card, build_suggestions,
    push_unique,
};
use super::cursor::{
    SearchCursor, cursor_payload, decode_cursor, encode_cursor, keyset_cursor_payload,
    keyset_mode_requested,
};
use super::evidence::{
    build_understanding_notes, clamp_evidence, derived_feature_reason, intent_evidence,
    soft_intent_route_reasons,
};
use super::filter_match::evaluate_filters;
use super::frames::{
    candidate_frame_key_set, candidate_frames, resolve_stage_target, sequence_by_name,
};
use super::lexical::{
    LexicalHit, QueryUnit, build_query_units, evaluate_lexical, locally_matched_terms,
};
use super::request::{ParsedSearch, parse_search_params};
use super::scope::{apply_access_to_snapshot, validate_search_filters_for_access};
use super::scoring::{
    FilterMatch, RERANK_LIMIT, ResultConfidence, ScoredAsset, ScoredFrame, SearchCalls,
    ShortlistEntry, collapse_visual_duplicates, cosine_similarity, hit_reason, rerank_shortlist,
};
use super::snapshot::{
    Snapshot, load_snapshot, public_frame_key, service_candidate_fields_mask,
    snapshot_state_matches,
};
use super::understand::{Understanding, has_cjk, understand_query};
use super::{
    RERANK_WEIGHT, ROUTE_TOP_K_MAX, ROUTE_TOP_K_MIN, RRF_K, VECTOR_MIN_SIMILARITY, invalid,
};
use crate::access::AccessScope;
use crate::analysis;
use crate::process::auth::sha256_hex;
use crate::process::state::CoreState;
use crate::search::search_service::{MAX_MATCHED_TERMS, MAX_SERVICE_TERMS};

pub(super) fn search_inner(
    state: &CoreState,
    values: &Value,
    auth: &crate::process::dispatch::AuthContext,
) -> Result<Value, ApiError> {
    let parsed = parse_search_params(values)?;
    let session_id = auth.session().map(|row| row.session_id.as_str());
    let keyset_mode = keyset_mode_requested(&parsed.query, &parsed.filters);
    let access_generation = {
        let conn = state.db.lock();
        crate::process::dispatch::recheck_session(&conn, state.library_id(), session_id)?;
        let scope = AccessScope::load(&conn, auth)?;
        validate_search_filters_for_access(&conn, &scope, &parsed.filters)?;
        crate::storage::store::access_generation(&conn)?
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
            crate::process::dispatch::recheck_session(&conn, state.library_id(), session_id)?;
            let scope = AccessScope::load(&conn, auth)?;
            let mut snapshot = load_snapshot(&conn)?;
            apply_access_to_snapshot(&conn, &mut snapshot, &scope)?;
            snapshot
        };
        let result = search_snapshot(state, &parsed, &cursor, &mut snapshot, &mut calls);
        // Model calls and preview rendering run with the catalog unlocked.
        let conn = state.db.lock();
        crate::process::dispatch::recheck_session(&conn, state.library_id(), session_id)?;
        if snapshot_state_matches(&conn, &snapshot, None)? {
            return result;
        }
    }
    Err(
        ApiError::new(ErrorCode::Conflict, "catalog changed during search")
            .with_detail("reason", "search_snapshot_changed"),
    )
}

pub(super) fn search_snapshot(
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
        let mut service_query_units: Option<
            Vec<crate::search::search_service::SearchServiceQueryUnit>,
        > = None;
        let mut service_local_units: Option<Vec<QueryUnit>> = None;
        let mut service_fallback: Option<crate::search::search_service_core::FallbackReason> = None;
        if use_service {
            let units = build_query_units(Some(query_phrase), &understanding.terms, &aliases);
            if units.len() > MAX_SERVICE_TERMS {
                use_service = false;
                service_fallback =
                    Some(crate::search::search_service_core::FallbackReason::ProtocolError);
            } else if units.is_empty() {
                use_service = false;
            } else {
                service_terms = units.iter().map(|unit| unit.needle.clone()).collect();
                service_query_units = Some(
                    units
                        .iter()
                        .map(
                            |unit| crate::search::search_service::SearchServiceQueryUnit {
                                term: unit.needle.clone(),
                                factor: unit.factor,
                            },
                        )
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
                    crate::search::search_service::SearchServiceCandidateRef {
                        asset_id: candidate.asset_id.clone(),
                        version_id: candidate.version.version_id.clone(),
                        fields_mask: service_candidate_fields_mask(candidate),
                    }
                })
                .collect();
            let service_literal_filename = literal_filename
                .filter(|name| {
                    name.chars().count()
                        <= crate::search::search_service::MAX_LITERAL_FILENAME_CHARS
                        && !name.chars().any(char::is_control)
                })
                .map(str::to_string);
            let limit = crate::search::search_service::MAX_SERVICE_LIMIT;
            match crate::search::search_service_core::query_with_sync(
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
                        crate::search::search_service_core::FallbackReason::ReviewMismatch;
                    let mut verified: Vec<(usize, LexicalHit, Vec<String>)> = Vec::new();
                    if used.response.truncated {
                        review_ok = false;
                        review_reason =
                            crate::search::search_service_core::FallbackReason::Truncated;
                    } else if used.response.total_matched != used.response.results.len() as u64 {
                        review_ok = false;
                        review_reason =
                            crate::search::search_service_core::FallbackReason::InvalidResponse;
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
            sha256_hex(crate::storage::store::canonical_json(&json!(prefix)))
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
    let mut inline_preview_returned: Option<u32> = None;
    let mut inline_preview_omitted: Option<u32> = None;
    let mut inline_truncated = false;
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
        if apply.inline_requested {
            inline_preview_returned = Some(apply.inline_returned);
            inline_preview_omitted = Some(apply.inline_omitted);
            inline_truncated = apply.inline_omitted > 0;
        }
    }

    {
        let conn = state.db.lock();
        let paused_now = crate::jobs::derived::derived_paused_conn(&conn)?;
        let version_ids: Vec<String> = cards
            .iter()
            .map(|work| {
                snapshot.candidates[work.candidate_index]
                    .version
                    .version_id
                    .clone()
            })
            .collect();
        let preview_states =
            crate::jobs::derived::preview_processing_states(&conn, &version_ids, paused_now)?;
        let fallback = if paused_now {
            ProcessingState::Pending
        } else {
            ProcessingState::Missing
        };
        for work in &mut cards {
            let candidate = &snapshot.candidates[work.candidate_index];
            let previews = preview_states
                .get(&candidate.version.version_id)
                .copied()
                .unwrap_or(fallback);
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

    let truncated = has_more || inline_truncated || route_truncated;
    let result = SearchResult {
        interpretation,
        items: cards.into_iter().map(|work| work.card).collect(),
        index_generation,
        retrieval,
        has_more,
        next_cursor,
        truncated,
        truncation_reasons,
        inline_preview_returned,
        inline_preview_omitted,
        suggestions,
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}
