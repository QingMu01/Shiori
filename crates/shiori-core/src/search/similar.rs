//! Reference-frame visual similarity search: `assets.find_similar`
//! (design §8.5, contract §8.50).
//!
//! Reuses the active-only search snapshot, explicit filters, current visual
//! embedding identity, deterministic card construction, previews and
//! near-duplicate merging. No paid provider calls are made at query time; the
//! query fails with a stable conflict when no visual index is available.

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, CandidateItemState, ErrorCode, FindSimilarGranularity, FindSimilarParams,
    FindSimilarResult, HitReason, HitReasonKind, LifecycleState, RetrievalCoverage, RetrievalInfo,
    RetrievalMode, SearchCard, SearchFilters, SimilarReferenceInfo, SimilarReferenceMatch,
    TimedHitBasis, TimedMatch, TimedTrackKind, TimedTrackView,
};

use crate::analysis;
use crate::assets;
use crate::process::auth::sha256_hex;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::search::{self, Candidate, ParsedPreview, ScoredAsset, SequenceFrameInfo};
use crate::storage::time::now_epoch;

const SIMILAR_CURSOR_VERSION: u32 = 1;
const SIMILAR_MIN_SIMILARITY: f64 = 0.05;
const DEFAULT_SIMILAR_LIMIT: u32 = 10;
const MAX_SIMILAR_LIMIT: u32 = 50;

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn not_found_reason(reason: &str) -> ApiError {
    ApiError::new(ErrorCode::NotFound, "resource not found").with_detail("reason", reason)
}

fn conflict_reason(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message).with_detail("reason", reason)
}

struct ParsedSimilar {
    reference_asset: Option<FindSimilarAssetReference>,
    reference_candidate: Option<shiori_api::CandidateItemRef>,
    granularity: FindSimilarGranularity,
    limit: u32,
    filters: SearchFilters,
    preview: Option<ParsedPreview>,
    exclude_same_asset: bool,
    include_identical_sources: bool,
    cursor: Option<String>,
}

struct FindSimilarAssetReference {
    asset_id: String,
    version_id: Option<String>,
    sequence_name: Option<String>,
    frame_key: Option<String>,
    track_id: Option<String>,
    time_ms: Option<u64>,
}

fn parse_params(values: &Value) -> Result<ParsedSimilar, ApiError> {
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "reference"
                | "granularity"
                | "limit"
                | "filters"
                | "preview"
                | "exclude_same_asset"
                | "include_identical_sources"
                | "cursor"
        ) {
            return Err(crate::process::params::unknown_field(
                key,
                "assets.find_similar params",
            ));
        }
    }
    // Validate the reference shape before deserialization so every malformed
    // reference reports the stable `field = "reference"`,
    // `reason = "invalid_reference"` error (contract §8.49).
    let invalid_reference = |message: &str| invalid(message, "reference", "invalid_reference");
    let Some(raw_reference) = object.get("reference") else {
        return Err(invalid_reference("missing field `reference`"));
    };
    let Some(reference_object) = raw_reference.as_object() else {
        return Err(invalid_reference("reference must be an object"));
    };
    for (key, value) in reference_object {
        if value.is_null() {
            continue;
        }
        match key.as_str() {
            "asset_id" | "version_id" | "sequence_name" | "frame_key" | "candidate_set_id"
            | "track_id" => {
                let Some(text) = value.as_str() else {
                    return Err(invalid_reference(&format!(
                        "reference.{key} must be a string"
                    )));
                };
                if text.is_empty() {
                    return Err(invalid_reference(&format!(
                        "reference.{key} must not be empty"
                    )));
                }
            }
            "time_ms" => {
                let Some(_) = value.as_u64() else {
                    return Err(invalid_reference(
                        "reference.time_ms must be a non-negative integer",
                    ));
                };
            }
            "index" => {
                let Some(index) = value.as_u64() else {
                    return Err(invalid_reference(
                        "reference.index must be a non-negative integer",
                    ));
                };
                if index > u32::MAX as u64 {
                    return Err(invalid_reference("reference.index is out of range"));
                }
            }
            _ => {
                return Err(invalid_reference(&format!(
                    "unknown field `{key}` in reference"
                )));
            }
        }
    }
    let parsed: FindSimilarParams = crate::process::params::deserialize(values)?;
    let reference = &parsed.reference;
    let has_asset = reference.asset_id.is_some();
    let has_candidate = reference.candidate_set_id.is_some() || reference.index.is_some();
    if has_asset == has_candidate {
        return Err(invalid_reference(
            "reference must provide either asset_id or candidate_set_id+index",
        ));
    }
    let (reference_asset, reference_candidate) = if has_asset {
        let asset_id = reference
            .asset_id
            .clone()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| invalid_reference("asset_id must not be empty"))?;
        if reference.version_id.as_deref().is_some_and(str::is_empty) {
            return Err(invalid_reference("version_id must not be empty"));
        }
        if reference
            .sequence_name
            .as_deref()
            .is_some_and(str::is_empty)
        {
            return Err(invalid_reference("sequence_name must not be empty"));
        }
        if reference.frame_key.as_deref().is_some_and(str::is_empty) {
            return Err(invalid_reference("frame_key must not be empty"));
        }
        if reference.track_id.as_deref().is_some_and(str::is_empty) {
            return Err(invalid_reference("track_id must not be empty"));
        }
        (
            Some(FindSimilarAssetReference {
                asset_id,
                version_id: reference.version_id.clone(),
                sequence_name: reference.sequence_name.clone(),
                frame_key: reference.frame_key.clone(),
                track_id: reference.track_id.clone(),
                time_ms: reference.time_ms,
            }),
            None,
        )
    } else {
        if reference.version_id.is_some()
            || reference.sequence_name.is_some()
            || reference.frame_key.is_some()
            || reference.track_id.is_some()
            || reference.time_ms.is_some()
        {
            return Err(invalid_reference(
                "candidate reference must not include asset, track or frame fields",
            ));
        }
        let set_id = reference
            .candidate_set_id
            .clone()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| invalid_reference("candidate_set_id must not be empty"))?;
        let index = reference
            .index
            .ok_or_else(|| invalid_reference("missing field `index`"))?;
        (
            None,
            Some(shiori_api::CandidateItemRef {
                candidate_set_id: set_id,
                index,
            }),
        )
    };
    let granularity = parsed.granularity.unwrap_or_default();
    let limit = match parsed.limit {
        None => DEFAULT_SIMILAR_LIMIT,
        Some(value) if !(1..=MAX_SIMILAR_LIMIT).contains(&value) => {
            return Err(invalid(
                format!("limit must be between 1 and {MAX_SIMILAR_LIMIT}"),
                "limit",
                "out_of_range",
            )
            .with_detail("min", 1)
            .with_detail("max", MAX_SIMILAR_LIMIT));
        }
        Some(value) => value,
    };
    let filters = match object.get("filters") {
        None => SearchFilters::default(),
        Some(raw) => search::parse_filters(raw)?,
    };
    let preview = match object.get("preview") {
        None => None,
        Some(raw) => Some(search::parse_preview_request(raw)?),
    };
    if let Some(cursor) = &parsed.cursor
        && cursor.is_empty()
    {
        return Err(invalid(
            "cursor must not be empty",
            "cursor",
            "invalid_cursor",
        ));
    }
    Ok(ParsedSimilar {
        reference_asset,
        reference_candidate,
        granularity,
        limit,
        filters,
        preview,
        exclude_same_asset: parsed.exclude_same_asset.unwrap_or(true),
        include_identical_sources: parsed.include_identical_sources.unwrap_or(false),
        cursor: parsed.cursor,
    })
}

// ---------------------------------------------------------------------------
// Cursor binding
// ---------------------------------------------------------------------------

fn cursor_binding(parsed: &ParsedSimilar, access_generation: u64) -> Value {
    let reference = match (&parsed.reference_asset, &parsed.reference_candidate) {
        (Some(asset), _) => json!({
            "asset_id": asset.asset_id,
            "version_id": asset.version_id,
            "sequence_name": asset.sequence_name,
            "frame_key": asset.frame_key,
            "track_id": asset.track_id,
            "time_ms": asset.time_ms,
        }),
        (_, Some(candidate)) => json!({
            "candidate_set_id": candidate.candidate_set_id,
            "index": candidate.index,
        }),
        _ => Value::Null,
    };
    json!({
        "v": SIMILAR_CURSOR_VERSION,
        "ref": reference,
        "f": parsed.filters,
        "g": parsed.granularity,
        "l": parsed.limit,
        "es": parsed.exclude_same_asset,
        "ii": parsed.include_identical_sources,
        "ag": access_generation,
    })
}

fn encode_cursor(library_id: &str, payload: &Value) -> String {
    let checksum = sha256_hex(format!(
        "shiori-similar-cursor-v1\n{library_id}\n{}",
        crate::storage::store::canonical_json(payload)
    ));
    let envelope = json!({ "d": payload, "c": checksum });
    let bytes = serde_json::to_vec(&envelope).unwrap_or_default();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn decode_cursor(library_id: &str, cursor: &str, binding: &Value) -> Result<u64, ApiError> {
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
        "shiori-similar-cursor-v1\n{library_id}\n{}",
        crate::storage::store::canonical_json(payload)
    ));
    if checksum != expected {
        return Err(invalid_cursor());
    }
    let Some(fields) = payload.as_object() else {
        return Err(invalid_cursor());
    };
    let Some(binding_obj) = binding.as_object() else {
        return Err(invalid_cursor());
    };
    for (key, expected_value) in binding_obj {
        let Some(actual) = fields.get(key) else {
            return Err(invalid_cursor());
        };
        if crate::storage::store::canonical_json(actual)
            != crate::storage::store::canonical_json(expected_value)
        {
            return Err(invalid_cursor());
        }
    }
    if fields.len() != binding_obj.len() + 1 {
        return Err(invalid_cursor());
    }
    fields
        .get("o")
        .and_then(Value::as_u64)
        .ok_or_else(invalid_cursor)
}

// ---------------------------------------------------------------------------
// Reference resolution
// ---------------------------------------------------------------------------

struct ReferenceFrame {
    /// Public frame key exposed in reference metadata.
    display_key: String,
    vector: Vec<f32>,
    sequence: Option<String>,
}

struct ResolvedReference {
    info: SimilarReferenceInfo,
    frames: Vec<ReferenceFrame>,
    primary_blob: Option<String>,
}

fn sequence_for_frame(version: &assets::VersionRow, frame_key: &str) -> Option<String> {
    if let Some(default) = version.default_sequence.as_deref()
        && let Some(sequence) = search::sequence_by_name(version, default)
        && sequence.frames.iter().any(|key| key == frame_key)
    {
        return Some(sequence.name.clone());
    }
    version
        .sequences
        .iter()
        .find(|sequence| sequence.frames.iter().any(|key| key == frame_key))
        .map(|sequence| sequence.name.clone())
}

fn reference_sequence_for(
    version: &assets::VersionRow,
    frame_key: &str,
    preferred: Option<&str>,
) -> Option<String> {
    if let Some(preferred) = preferred {
        return Some(preferred.to_string());
    }
    if let Some(sequence) = version
        .sequences
        .iter()
        .find(|sequence| sequence.frames.iter().any(|key| key == frame_key))
    {
        return Some(sequence.name.clone());
    }
    None
}

fn primary_blob_sha(version: &assets::VersionRow) -> Option<String> {
    version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == shiori_api::FileRole::Primary)
        .map(|file_ref| file_ref.blob_sha256.clone())
}

fn resolve_reference(
    conn: &Connection,
    auth: &AuthContext,
    parsed: &ParsedSimilar,
    visual_identity: Option<&analysis::ProviderIdentity>,
    scope: &crate::access::AccessScope,
) -> Result<ResolvedReference, ApiError> {
    let (
        asset_id,
        version_id,
        sequence_name,
        frame_key,
        reference_track_id,
        reference_time_ms,
        candidate_info,
    ) = if let Some(reference) = &parsed.reference_asset {
        let Some(asset) = assets::load_asset(conn, &reference.asset_id)? else {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        };
        if asset.lifecycle == LifecycleState::Purged {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
        if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
        let version_id = match &reference.version_id {
            Some(id) => id.clone(),
            None => asset
                .current_version_id
                .clone()
                .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?,
        };
        (
            reference.asset_id.clone(),
            version_id,
            reference.sequence_name.clone(),
            reference.frame_key.clone(),
            reference.track_id.clone(),
            reference.time_ms,
            None,
        )
    } else if let Some(reference) = &parsed.reference_candidate {
        let now = now_epoch();
        let _set = crate::collab::candidates::load_accessible_set(
            conn,
            auth,
            &reference.candidate_set_id,
            now,
        )?;
        let item = crate::collab::candidates::fetch_item(
            conn,
            &reference.candidate_set_id,
            reference.index,
        )?;
        let resolved = crate::collab::candidates::resolve_item(conn, &item, false, scope)?;
        match resolved.view.state {
            CandidateItemState::Missing => {
                return Err(not_found_reason(
                    resolved
                        .view
                        .state_reason
                        .as_deref()
                        .unwrap_or("asset_missing"),
                ));
            }
            CandidateItemState::FrameMissing => {
                return Err(not_found_reason("frame_missing"));
            }
            CandidateItemState::SequenceMissing => {
                return Err(not_found_reason("sequence_missing"));
            }
            CandidateItemState::Unauthorized => {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            }
            CandidateItemState::Valid
            | CandidateItemState::VersionChanged
            | CandidateItemState::Trashed
            | CandidateItemState::Unknown => {}
        }
        (
            item.asset_id.clone(),
            item.version_id.clone(),
            item.sequence_name.clone(),
            item.frame_key.clone(),
            None,
            None,
            Some((
                reference.candidate_set_id.clone(),
                reference.index,
                resolved.view.state,
                resolved.view.state_reason.clone(),
                resolved.view.hint.clone(),
            )),
        )
    } else {
        return Err(invalid(
            "reference is missing",
            "reference",
            "invalid_reference",
        ));
    };
    let version = assets::load_version(conn, &version_id)?
        .filter(|version| version.asset_id == asset_id)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    let asset_row = assets::load_asset(conn, &asset_id)?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    let timed = asset_row.asset_class == AssetClass::TimedMedia;
    let mut timed_track_id: Option<String> = None;
    let mut timed_time_ms: Option<u64> = None;
    let mut timed_start_ms: Option<u64> = None;
    let mut timed_end_ms: Option<u64> = None;
    let mut timed_video_frames: Vec<(String, crate::timed::StoredMediaFrame, TimedTrackView)> =
        Vec::new();
    let frame_keys: Vec<String> = if timed {
        if reference_sequence_name(sequence_name.as_deref()) {
            return Err(invalid(
                "timed media references do not support sequence_name",
                "reference.sequence_name",
                "invalid_reference",
            ));
        }
        let tracks = crate::timed::load_timed_tracks(conn, &version_id)?;
        let Some(track) = (match &reference_track_id {
            Some(track_id) => tracks.iter().find(|track| &track.track_id == track_id),
            None => tracks
                .iter()
                .find(|track| track.kind == shiori_api::TimedTrackKind::Video),
        }) else {
            return Err(not_found_reason("track_not_found"));
        };
        if track.kind != shiori_api::TimedTrackKind::Video {
            return Err(invalid(
                "timed reference track must be a video track",
                "reference.track_id",
                "track_not_video",
            ));
        }
        let frames = crate::timed::load_media_frames(conn, &version_id, &track.track_id)?;
        if frames.is_empty() {
            return Err(conflict_reason(
                "visual_index_missing",
                "timed reference has no probed video frames",
            )
            .with_detail("hint", "probe the timed media version and retry")
            .with_detail("asset_id", asset_id.clone())
            .with_detail("version_id", version_id.clone()));
        }
        let index = crate::timed::TimedFrameIndex::new(track, &frames);
        let selected_keys: Vec<String> = if let Some(frame_key) = &frame_key {
            let Some(frame) = frames.iter().find(|frame| &frame.frame_key == frame_key) else {
                return Err(not_found_reason("frame_missing"));
            };
            let Some((start_ms, end_ms)) = index.range_for(frame) else {
                return Err(not_found_reason("frame_missing"));
            };
            timed_time_ms = Some(start_ms);
            timed_start_ms = Some(start_ms);
            timed_end_ms = Some(end_ms);
            vec![frame_key.clone()]
        } else if let Some(time_ms) = reference_time_ms {
            let Some(frame) = index.at_time(time_ms) else {
                return Err(not_found_reason("frame_missing"));
            };
            let Some((start_ms, end_ms)) = index.range_for(frame) else {
                return Err(not_found_reason("frame_missing"));
            };
            if let Some(duration_ms) = index.effective_duration_ms(track)
                && time_ms >= duration_ms
            {
                return Err(invalid(
                    "reference.time_ms is outside the video track",
                    "reference.time_ms",
                    "out_of_range",
                ));
            }
            timed_time_ms = Some(time_ms);
            timed_start_ms = Some(start_ms);
            timed_end_ms = Some(end_ms);
            vec![frame.frame_key.clone()]
        } else {
            let sampled: Vec<String> = analysis::applicable_timed_frames(conn, &version_id)?
                .into_iter()
                .filter(|timed| timed.track.track_id == track.track_id)
                .map(|timed| timed.frame.frame_key)
                .collect();
            if sampled.is_empty() {
                frames
                    .iter()
                    .take(1)
                    .map(|frame| frame.frame_key.clone())
                    .collect()
            } else {
                sampled
            }
        };
        if let Some(first_key) = selected_keys.first() {
            timed_track_id = Some(track.track_id.clone());
            if let Some(frame) = frames.iter().find(|frame| &frame.frame_key == first_key)
                && let Some((start_ms, end_ms)) = index.range_for(frame)
                && timed_start_ms.is_none()
            {
                timed_start_ms = Some(start_ms);
                timed_end_ms = Some(end_ms);
            }
        }
        for key in &selected_keys {
            if let Some(frame) = frames.iter().find(|frame| &frame.frame_key == key) {
                timed_video_frames.push((key.clone(), frame.clone(), track.clone()));
            }
        }
        selected_keys
    } else {
        if reference_track_id.is_some() {
            return Err(invalid(
                "reference.track_id is only supported for timed media",
                "reference.track_id",
                "unsupported_asset_class",
            ));
        }
        if reference_time_ms.is_some() {
            return Err(invalid(
                "reference.time_ms is only supported for timed media",
                "reference.time_ms",
                "unsupported_asset_class",
            ));
        }
        if let Some(sequence_name) = &sequence_name
            && search::sequence_by_name(&version, sequence_name).is_none()
        {
            return Err(not_found_reason("sequence_not_found"));
        }
        if let Some(frame_key) = &frame_key {
            let Some(frame) = version
                .frame_map
                .frames
                .iter()
                .find(|frame| &frame.key == frame_key)
            else {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            };
            if frame.empty {
                return Err(invalid(
                    "empty frames cannot be used as a similarity reference",
                    "reference.frame_key",
                    "empty_frame",
                ));
            }
            vec![frame_key.clone()]
        } else if let Some(sequence_name) = &sequence_name {
            let sequence = search::sequence_by_name(&version, sequence_name)
                .ok_or_else(|| not_found_reason("sequence_not_found"))?;
            let mut seen = std::collections::HashSet::new();
            let mut keys = Vec::new();
            for key in &sequence.frames {
                if !seen.insert(key.clone()) {
                    continue;
                }
                if let Some(frame) = search::frame_lookup(&version, key)
                    && !frame.empty
                {
                    keys.push(key.clone());
                }
            }
            keys
        } else {
            analysis::applicable_frames(&version)
                .into_iter()
                .map(|frame| frame.key)
                .collect()
        }
    };
    let Some(identity) = visual_identity else {
        return Err(conflict_reason(
            "visual_provider_unavailable",
            "visual embeddings are not configured for similarity search",
        )
        .with_detail(
            "hint",
            "configure an enabled visual embedding provider with indexed vectors first",
        ));
    };
    let mut frames: Vec<ReferenceFrame> = Vec::new();
    if timed {
        for (key, frame, track) in &timed_video_frames {
            let search_key = analysis::timed_analysis_frame_key(&track.track_id, key);
            let digest =
                analysis::timed_frame_digest_for(&version.version_id, track, frame, identity);
            if let Some(vector) = search::load_current_vector(
                conn,
                "visual_embedding",
                &asset_id,
                &version_id,
                &search_key,
                &digest,
                identity,
            )? {
                let _ = search_key;
                frames.push(ReferenceFrame {
                    display_key: key.to_string(),
                    vector,
                    sequence: None,
                });
            }
        }
    } else {
        for key in &frame_keys {
            let Some(frame) = search::frame_lookup(&version, key) else {
                continue;
            };
            let digest = analysis::visual_digest_for(&version, frame, identity)?;
            if let Some(vector) = search::load_current_vector(
                conn,
                "visual_embedding",
                &asset_id,
                &version_id,
                key,
                &digest,
                identity,
            )? {
                let sequence = sequence_for_frame(&version, key);
                frames.push(ReferenceFrame {
                    display_key: key.clone(),
                    vector,
                    sequence,
                });
            }
        }
    }
    if frames.is_empty() {
        return Err(conflict_reason(
            "visual_index_missing",
            "reference has no current visual embeddings",
        )
        .with_detail(
            "hint",
            "index visual embeddings for the reference version frames and retry",
        )
        .with_detail("asset_id", asset_id.clone())
        .with_detail("version_id", version_id.clone()));
    }
    let frame_names: Vec<String> = frames
        .iter()
        .map(|frame| frame.display_key.clone())
        .collect();
    let reference_sequence = if timed {
        None
    } else {
        match &frame_key {
            Some(key) => reference_sequence_for(&version, key, sequence_name.as_deref()),
            None => sequence_name.clone(),
        }
    };
    let primary_blob = primary_blob_sha(&version);
    let (candidate_set_id, candidate_index, candidate_state, state_reason, hint) =
        match candidate_info {
            Some((set_id, index, state, state_reason, hint)) => {
                (Some(set_id), Some(index), Some(state), state_reason, hint)
            }
            None => (None, None, None, None, None),
        };
    let selected_frame_key = if timed {
        if frame_key.is_some() || reference_time_ms.is_some() || frame_keys.len() == 1 {
            frame_names.first().cloned()
        } else {
            None
        }
    } else {
        frame_key.clone()
    };
    Ok(ResolvedReference {
        info: SimilarReferenceInfo {
            asset_id: asset_id.clone(),
            version_id: version_id.clone(),
            frames: frame_names,
            frame_key: selected_frame_key,
            sequence: reference_sequence,
            track_id: timed_track_id,
            time_ms: timed_time_ms.or(timed_start_ms),
            start_ms: timed_start_ms,
            end_ms: timed_end_ms,
            candidate_set_id,
            candidate_index,
            candidate_state,
            state_reason,
            hint,
        },
        frames,
        primary_blob,
    })
}

fn reference_sequence_name(value: Option<&str>) -> bool {
    value.is_some()
}

// ---------------------------------------------------------------------------
// Card construction helpers
// ---------------------------------------------------------------------------

fn frame_info_for(candidate: &Candidate, frame_key: &str) -> Option<SequenceFrameInfo> {
    if let Some(info) = search::candidate_frames(candidate, None)
        .into_iter()
        .find(|info| info.search_key() == frame_key || info.frame_key == frame_key)
    {
        return Some(info);
    }
    if let Some((position, timed)) = candidate
        .timed_frames
        .iter()
        .enumerate()
        .find(|(_, timed)| timed.analysis_key() == frame_key || timed.frame_key == frame_key)
    {
        return Some(SequenceFrameInfo {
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
    let version = &candidate.version;
    let frame = search::frame_lookup(version, frame_key)?;
    let sequence_name = sequence_for_frame(version, frame_key);
    let sequence = sequence_name
        .as_deref()
        .and_then(|name| search::sequence_by_name(version, name));
    let position = sequence
        .and_then(|sequence| sequence.frames.iter().position(|key| key == frame_key))
        .unwrap_or(frame.index as usize);
    Some(SequenceFrameInfo {
        frame_key: frame_key.to_string(),
        track_id: None,
        timed: None,
        sequence: sequence_name,
        order: position,
        frame_index: frame.index,
        frame_label: (position + 1) as u32,
        time_ms: sequence.and_then(|sequence| search::sequence_time_ms(sequence, position)),
        height: frame.frame_size().height,
    })
}

struct SimilarAssetHit {
    scored: ScoredAsset,
    /// Internal candidate frame key used for timed match lookup.
    candidate_search_key: String,
    reference_frame_key: String,
    reference_sequence: Option<String>,
    similarity: f64,
}

struct SimilarFrameHit {
    candidate_index: usize,
    frame: SequenceFrameInfo,
    similarity: f64,
    reference_frame_key: String,
    reference_sequence: Option<String>,
    reasons: Vec<HitReason>,
}

fn timed_match_for_frame(
    candidate: &Candidate,
    frame_key: &str,
    similarity: f64,
) -> Option<TimedMatch> {
    let timed = candidate
        .timed_frames
        .iter()
        .find(|frame| frame.analysis_key() == frame_key || frame.frame_key == frame_key)?;
    Some(TimedMatch {
        track_id: timed.track_id.clone(),
        track_kind: TimedTrackKind::Video,
        start_ms: timed.start_ms,
        end_ms: timed.end_ms,
        hit_basis: TimedHitBasis::Similar,
        frame_key: Some(timed.frame_key.clone()),
        source_pts_ticks: Some(timed.source_pts_ticks),
        time_base: Some(timed.time_base),
        unit_id: None,
        similarity: Some(similarity),
    })
}

fn similar_reference_match(
    reference: &ResolvedReference,
    reference_frame_key: &str,
    reference_sequence: Option<&str>,
    similarity: f64,
) -> SimilarReferenceMatch {
    SimilarReferenceMatch {
        reference_asset_id: reference.info.asset_id.clone(),
        reference_version_id: reference.info.version_id.clone(),
        reference_frame_key: Some(reference_frame_key.to_string()),
        reference_sequence: reference_sequence.map(str::to_string),
        similarity,
    }
}

fn similar_reason(
    reference: &ResolvedReference,
    reference_frame_key: &str,
    similarity: f64,
) -> HitReason {
    search::hit_reason(
        HitReasonKind::Similar,
        "visual_similarity",
        format!(
            "similar to reference asset {} version {} frame {} (similarity {:.4})",
            reference.info.asset_id, reference.info.version_id, reference_frame_key, similarity
        ),
    )
}

// ---------------------------------------------------------------------------
// assets.find_similar
// ---------------------------------------------------------------------------

pub(crate) fn find_similar(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    (find_similar_inner(state, auth, values), false)
}

fn find_similar_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> Result<Value, ApiError> {
    let parsed = parse_params(values)?;
    let access_generation = {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        search::validate_search_filters_for_access(&conn, &scope, &parsed.filters)?;
        crate::storage::store::access_generation(&conn)?
    };
    let binding = cursor_binding(&parsed, access_generation);
    let offset = match &parsed.cursor {
        None => 0u64,
        Some(cursor) => decode_cursor(state.library_id(), cursor, &binding)?,
    };
    let session_id = auth.session().map(|row| row.session_id.as_str());
    for _ in 0..3 {
        let mut snapshot = {
            let conn = state.db.lock();
            crate::process::dispatch::recheck_session(&conn, state.library_id(), session_id)?;
            let scope = crate::access::AccessScope::load(&conn, auth)?;
            let mut snapshot = search::load_snapshot(&conn)?;
            search::apply_access_to_snapshot(&conn, &mut snapshot, &scope)?;
            let reference = resolve_reference(
                &conn,
                auth,
                &parsed,
                snapshot.providers.visual.as_ref(),
                &scope,
            )?;
            (snapshot, reference)
        };
        let (snapshot_ref, reference) = (&mut snapshot.0, &snapshot.1);
        let result = compute_similar(
            state,
            auth,
            &parsed,
            &binding,
            offset,
            snapshot_ref,
            reference,
        );
        let conn = state.db.lock();
        crate::process::dispatch::recheck_session(&conn, state.library_id(), session_id)?;
        if search::snapshot_state_matches(&conn, snapshot_ref, None)? {
            let value = result?;
            return Ok(value);
        }
    }
    Err(ApiError::new(
        ErrorCode::Conflict,
        "catalog changed during similarity search",
    )
    .with_detail("reason", "search_snapshot_changed"))
}

fn compute_similar(
    state: &CoreState,
    _auth: &AuthContext,
    parsed: &ParsedSimilar,
    binding: &Value,
    offset: u64,
    snapshot: &mut search::Snapshot,
    reference: &ResolvedReference,
) -> Result<Value, ApiError> {
    let derived_paused = snapshot.derived_paused;
    let index_generation = snapshot.index_generation;
    let total_active = snapshot.total_active;
    let lexical_indexed = snapshot.lexical_indexed;
    let semantic_indexed = snapshot.semantic_indexed;
    let semantic_partial = snapshot.semantic_partial;
    let derived_features_indexed = snapshot.derived_features_indexed;
    let text_vector_indexed = snapshot.text_vector_indexed;
    let visual_vector_indexed = snapshot.visual_vector_indexed;

    let mut filtered: Vec<(usize, Vec<HitReason>)> = Vec::new();
    let mut excluded_identical = 0u32;
    let mut dimension_mismatch_skipped = 0u32;
    for (index, candidate) in snapshot.candidates.iter_mut().enumerate() {
        let outcome = search::evaluate_filters(candidate, &parsed.filters, &snapshot.normalizer);
        if !outcome.matched {
            continue;
        }
        if parsed.exclude_same_asset && candidate.asset_id == reference.info.asset_id {
            continue;
        }
        if !parsed.include_identical_sources
            && candidate.asset_id != reference.info.asset_id
            && let Some(reference_blob) = reference.primary_blob.as_deref()
            && primary_blob_sha(&candidate.version).as_deref() == Some(reference_blob)
        {
            excluded_identical = excluded_identical.saturating_add(1);
            continue;
        }
        filtered.push((index, outcome.reasons));
    }

    let mut asset_hits: Vec<SimilarAssetHit> = Vec::new();
    let mut frame_hits: Vec<SimilarFrameHit> = Vec::new();
    for (candidate_index, filter_reasons) in filtered {
        let candidate = &snapshot.candidates[candidate_index];
        if candidate.visual_vectors.is_empty() {
            continue;
        }
        if parsed.granularity == FindSimilarGranularity::Asset {
            let mut best: Option<(f64, String, String, Option<String>)> = None;
            for (frame_key, vector) in &candidate.visual_vectors {
                let mut frame_best: Option<(f64, &str, Option<&str>)> = None;
                for reference_frame in &reference.frames {
                    let Some(similarity) =
                        search::cosine_similarity(vector, &reference_frame.vector)
                    else {
                        dimension_mismatch_skipped = dimension_mismatch_skipped.saturating_add(1);
                        continue;
                    };
                    if similarity > SIMILAR_MIN_SIMILARITY
                        && frame_best
                            .as_ref()
                            .is_none_or(|(current, _, _)| similarity > *current)
                    {
                        frame_best = Some((
                            similarity,
                            reference_frame.display_key.as_str(),
                            reference_frame.sequence.as_deref(),
                        ));
                    }
                }
                if let Some((similarity, reference_key, reference_sequence)) = frame_best
                    && best
                        .as_ref()
                        .is_none_or(|(current, _, _, _)| similarity > *current)
                {
                    best = Some((
                        similarity,
                        frame_key.clone(),
                        reference_key.to_string(),
                        reference_sequence.map(str::to_string),
                    ));
                }
            }
            let Some((similarity, candidate_search_key, reference_frame_key, reference_sequence)) =
                best
            else {
                continue;
            };
            let info = frame_info_for(candidate, &candidate_search_key);
            let matched_frame_key = info
                .as_ref()
                .map(|info| info.frame_key.clone())
                .unwrap_or_else(|| candidate_search_key.clone());
            let mut reasons = vec![similar_reason(reference, &reference_frame_key, similarity)];
            reasons.extend(filter_reasons);
            asset_hits.push(SimilarAssetHit {
                scored: ScoredAsset {
                    candidate_index,
                    final_score: similarity,
                    fused_score: similarity,
                    evidence_score: 0.0,
                    lexical_score: 0,
                    vector_similarity: Some(similarity),
                    matched_sequence: info.as_ref().and_then(|info| info.sequence.clone()),
                    matched_frame_key: Some(matched_frame_key),
                    reasons,
                    content_locations: None,
                    timed_matches: Vec::new(),
                },
                candidate_search_key,
                reference_frame_key,
                reference_sequence,
                similarity,
            });
        } else {
            for (frame_key, vector) in &candidate.visual_vectors {
                let is_timed_frame = candidate.timed_frames.iter().any(|timed| {
                    timed.analysis_key() == *frame_key || timed.frame_key == *frame_key
                });
                if !is_timed_frame {
                    let Some(frame) = search::frame_lookup(&candidate.version, frame_key) else {
                        continue;
                    };
                    if frame.empty {
                        continue;
                    }
                }
                let mut best: Option<(f64, &str, Option<&str>)> = None;
                for reference_frame in &reference.frames {
                    let Some(similarity) =
                        search::cosine_similarity(vector, &reference_frame.vector)
                    else {
                        dimension_mismatch_skipped = dimension_mismatch_skipped.saturating_add(1);
                        continue;
                    };
                    if similarity > SIMILAR_MIN_SIMILARITY
                        && best
                            .as_ref()
                            .is_none_or(|(current, _, _)| similarity > *current)
                    {
                        best = Some((
                            similarity,
                            reference_frame.display_key.as_str(),
                            reference_frame.sequence.as_deref(),
                        ));
                    }
                }
                let Some((similarity, reference_key, reference_sequence)) = best else {
                    continue;
                };
                let Some(info) = frame_info_for(candidate, frame_key) else {
                    continue;
                };
                let mut reasons = vec![similar_reason(reference, reference_key, similarity)];
                reasons.extend(filter_reasons.clone());
                frame_hits.push(SimilarFrameHit {
                    candidate_index,
                    frame: info,
                    similarity,
                    reference_frame_key: reference_key.to_string(),
                    reference_sequence: reference_sequence.map(str::to_string),
                    reasons,
                });
            }
        }
    }

    let (total_matches, start, end, mut cards_work) = match parsed.granularity {
        FindSimilarGranularity::Asset => {
            asset_hits.sort_by(|left, right| {
                right.similarity.total_cmp(&left.similarity).then_with(|| {
                    snapshot.candidates[left.scored.candidate_index]
                        .asset_id
                        .cmp(&snapshot.candidates[right.scored.candidate_index].asset_id)
                })
            });
            // Near-duplicate merge: identical primary sources stay separate so
            // `include_identical_sources` remains observable.
            let mut kept: Vec<SimilarAssetHit> = Vec::new();
            let mut merged_counts: Vec<u32> = Vec::new();
            for hit in asset_hits {
                let mut duplicate_of = None;
                for (position, existing) in kept.iter().enumerate() {
                    let left = &snapshot.candidates[existing.scored.candidate_index];
                    let right = &snapshot.candidates[hit.scored.candidate_index];
                    let left_blob = primary_blob_sha(&left.version);
                    let right_blob = primary_blob_sha(&right.version);
                    if left_blob.is_some() && left_blob == right_blob {
                        continue;
                    }
                    if search::near_duplicate(left, right) {
                        duplicate_of = Some(position);
                        break;
                    }
                }
                if let Some(position) = duplicate_of {
                    merged_counts[position] = merged_counts[position].saturating_add(1);
                } else {
                    kept.push(hit);
                    merged_counts.push(0);
                }
            }
            for (position, count) in merged_counts.into_iter().enumerate() {
                if count > 0 {
                    kept[position].scored.reasons.push(search::hit_reason(
                        HitReasonKind::Derived,
                        "near_duplicates",
                        format!("merged {count} visually similar copies with matching playback"),
                    ));
                }
            }
            let total = kept.len();
            if offset > total as u64 || (offset == total as u64 && offset > 0) {
                return Err(invalid("invalid cursor", "cursor", "invalid_cursor"));
            }
            let start = offset as usize;
            let end = (start + parsed.limit as usize).min(total);
            let mut cards = Vec::with_capacity(end.saturating_sub(start));
            for hit in &kept[start..end] {
                let candidate = &snapshot.candidates[hit.scored.candidate_index];
                let mut work = search::build_asset_card(
                    candidate,
                    hit.scored.candidate_index,
                    hit.scored.matched_sequence.clone(),
                    hit.scored.matched_frame_key.clone(),
                    hit.scored.reasons.clone(),
                    derived_paused,
                );
                work.card.similar_reference = Some(similar_reference_match(
                    reference,
                    &hit.reference_frame_key,
                    hit.reference_sequence.as_deref(),
                    hit.similarity,
                ));
                if let Some(timed) =
                    timed_match_for_frame(candidate, &hit.candidate_search_key, hit.similarity)
                {
                    let frame_key = timed.frame_key.clone().unwrap_or_default();
                    work.card.reasons.push(search::hit_reason(
                        HitReasonKind::Similar,
                        format!(
                            "timed:{}@{}..{}",
                            timed.track_id, timed.start_ms, timed.end_ms
                        ),
                        format!(
                            "timed similar frame {} at {}..{} ms (similarity {:.4})",
                            frame_key, timed.start_ms, timed.end_ms, hit.similarity
                        ),
                    ));
                    work.card.timed_match = Some(timed.clone());
                    work.card.timed_matches = vec![timed];
                }
                cards.push(work);
            }
            (total, start, end, cards)
        }
        FindSimilarGranularity::Frame => {
            frame_hits.sort_by(|left, right| {
                right
                    .similarity
                    .total_cmp(&left.similarity)
                    .then_with(|| {
                        snapshot.candidates[left.candidate_index]
                            .asset_id
                            .cmp(&snapshot.candidates[right.candidate_index].asset_id)
                    })
                    .then_with(|| left.frame.search_key().cmp(&right.frame.search_key()))
            });
            let total = frame_hits.len();
            if offset > total as u64 || (offset == total as u64 && offset > 0) {
                return Err(invalid("invalid cursor", "cursor", "invalid_cursor"));
            }
            let start = offset as usize;
            let end = (start + parsed.limit as usize).min(total);
            let mut cards = Vec::with_capacity(end.saturating_sub(start));
            for hit in &frame_hits[start..end] {
                let candidate = &snapshot.candidates[hit.candidate_index];
                let mut work = search::build_frame_card(
                    candidate,
                    hit.candidate_index,
                    &hit.frame,
                    hit.reasons.clone(),
                    derived_paused,
                );
                work.card.similar_reference = Some(similar_reference_match(
                    reference,
                    &hit.reference_frame_key,
                    hit.reference_sequence.as_deref(),
                    hit.similarity,
                ));
                if let Some(timed) =
                    timed_match_for_frame(candidate, &hit.frame.search_key(), hit.similarity)
                {
                    work.card.reasons.push(search::hit_reason(
                        HitReasonKind::Similar,
                        format!(
                            "timed:{}@{}..{}",
                            timed.track_id, timed.start_ms, timed.end_ms
                        ),
                        format!(
                            "timed similar frame {} at {}..{} ms (similarity {:.4})",
                            hit.frame.frame_key, timed.start_ms, timed.end_ms, hit.similarity
                        ),
                    ));
                    work.card.timed_match = Some(timed.clone());
                    work.card.timed_matches = vec![timed];
                }
                cards.push(work);
            }
            (total, start, end, cards)
        }
    };
    let has_more = end < total_matches;
    let next_cursor = if has_more {
        let mut payload = binding.clone();
        if let Some(object) = payload.as_object_mut() {
            object.insert("o".to_string(), json!(end as u64));
        }
        Some(encode_cursor(state.library_id(), &payload))
    } else {
        None
    };
    let _ = (start, total_matches);

    let mut truncation_reasons: Vec<String> = Vec::new();
    if has_more {
        search::push_unique(&mut truncation_reasons, "page_limit");
    }
    let mut inline_preview_returned: Option<u32> = None;
    let mut inline_preview_omitted: Option<u32> = None;
    let mut inline_truncated = false;
    if let Some(preview_request) = &parsed.preview
        && !cards_work.is_empty()
    {
        let apply = search::apply_search_previews(
            state,
            preview_request,
            &mut cards_work,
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
        let version_ids: Vec<String> = cards_work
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
            shiori_api::ProcessingState::Pending
        } else {
            shiori_api::ProcessingState::Missing
        };
        for work in &mut cards_work {
            let candidate = &snapshot.candidates[work.candidate_index];
            let previews = preview_states
                .get(&candidate.version.version_id)
                .copied()
                .unwrap_or(fallback);
            work.card.processing = shiori_api::ProcessingStatus {
                previews,
                search_index: candidate.search_index_state,
                derived_paused: paused_now,
            };
        }
    }
    let items: Vec<SearchCard> = cards_work.into_iter().map(|work| work.card).collect();
    let mut modes_used = vec![RetrievalMode::VisualVector];
    if parsed.granularity == FindSimilarGranularity::Frame {
        modes_used.push(RetrievalMode::FrameIndex);
    }
    let mut notes =
        vec!["visual similarity search uses current visual embeddings only".to_string()];
    if dimension_mismatch_skipped > 0 {
        search::push_unique(
            &mut notes,
            &format!(
                "{dimension_mismatch_skipped} vector comparisons skipped due to dimension mismatch"
            ),
        );
    }
    if excluded_identical > 0 {
        search::push_unique(
            &mut notes,
            &format!("excluded {excluded_identical} candidates with identical primary sources"),
        );
    }
    if derived_paused {
        search::push_unique(&mut notes, "derived processing is paused");
    }
    let suggestions = if items.is_empty() {
        let mut suggestions = Vec::new();
        if !is_empty_filters(&parsed.filters) {
            suggestions
                .push("Relax explicit filters to widen the similar-frame search.".to_string());
        }
        if !parsed.include_identical_sources {
            suggestions.push(
                "Set include_identical_sources=true to include assets with the same primary source."
                    .to_string(),
            );
        }
        suggestions
    } else {
        Vec::new()
    };
    let retrieval = RetrievalInfo {
        modes_used,
        coverage: RetrievalCoverage {
            total_active,
            lexical_indexed,
            semantic_indexed,
            semantic_partial,
            derived_features_indexed,
            text_vector_indexed,
            visual_vector_indexed,
            text_head_generation: snapshot.providers.text_head_generation,
            visual_head_generation: snapshot.providers.visual_head_generation,
            text_space_id: snapshot.providers.text_space_id.clone(),
            visual_space_id: snapshot.providers.visual_space_id.clone(),
        },
        notes,
        search_service: None,
    };
    let truncated = has_more || inline_truncated;
    let result = FindSimilarResult {
        reference: reference.info.clone(),
        items,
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

fn is_empty_filters(filters: &SearchFilters) -> bool {
    filters.asset_class.is_none()
        && filters.mime.is_none()
        && filters.width.is_none()
        && filters.height.is_none()
        && filters.cell_size.is_none()
        && filters.transparent.is_none()
        && filters.has_alpha_channel.is_none()
        && filters.frame_structure_mode.is_none()
        && filters.slot_count.is_none()
        && filters.playback_frame_count.is_none()
        && filters.fps.is_none()
        && filters.loop_play.is_none()
        && filters.missing_fields.is_none()
        && filters.tags.is_none()
        && filters.collection_ids.is_none()
        && filters.series.is_none()
        && filters.category.is_none()
        && filters.rights_status.is_none()
        && filters.rights_review_status.is_none()
        && filters.rights_license_scope.is_none()
        && filters.rights_responsible_party.is_none()
        && filters.rights_missing_fields.is_none()
}
