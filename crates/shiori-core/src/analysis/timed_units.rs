//! Analysis units for timed media tracks and transcription segments.

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::json;
use shiori_api::{ApiError, FileRole, TimedTrackKind, TimedTrackView};

use super::prepare::TranscriptionContext;
use crate::assets::VersionRow;
use crate::process::auth::sha256_hex;

const TRANSCRIPTION_SEGMENT_MS: u64 = 30_000;

pub(super) const TRANSCRIPTION_SAMPLE_RATE_HZ: u32 = 16_000;

const MAX_TRANSCRIPTION_SEGMENTS_PER_TRACK: usize = 2_000;

/// One sampled video frame of a `timed_media` version that participates in
/// frame-level OCR and visual embedding analysis.
#[derive(Debug, Clone)]
pub(crate) struct TimedAnalysisFrame {
    pub track: TimedTrackView,
    pub frame: crate::timed::StoredMediaFrame,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// Unit/result key for a timed-media video frame. The raw media frame key is
/// only unique within a track, so analysis identity always pairs track and
/// frame key.
pub(crate) fn timed_analysis_frame_key(track_id: &str, frame_key: &str) -> String {
    format!("{track_id}:{frame_key}")
}

pub(crate) fn split_timed_analysis_frame_key(key: &str) -> Option<(&str, &str)> {
    let (track_id, frame_key) = key.split_once(':')?;
    if track_id.is_empty() || frame_key.is_empty() {
        return None;
    }
    Some((track_id, frame_key))
}

impl TimedAnalysisFrame {
    pub(crate) fn analysis_key(&self) -> String {
        timed_analysis_frame_key(&self.track.track_id, &self.frame.frame_key)
    }
}

pub(crate) fn version_is_timed(conn: &Connection, version_id: &str) -> Result<bool, ApiError> {
    let exists: Option<i64> = crate::storage::db::map_db(
        "timed version lookup",
        conn.query_row(
            "SELECT 1 FROM timed_tracks WHERE version_id = ?1 LIMIT 1",
            params![version_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    Ok(exists.is_some())
}

/// Returns the storyboard/OCR-sampled video frames of a timed-media version.
/// Frames are bound to the immutable version and provider-independent.
pub(crate) fn applicable_timed_frames(
    conn: &Connection,
    version_id: &str,
) -> Result<Vec<TimedAnalysisFrame>, ApiError> {
    let tracks = crate::timed::load_timed_tracks(conn, version_id)?;
    let mut result = Vec::new();
    for track in tracks
        .into_iter()
        .filter(|track| track.kind == TimedTrackKind::Video)
    {
        let frames = crate::timed::load_media_frames(conn, version_id, &track.track_id)?;
        let index = crate::timed::TimedFrameIndex::new(&track, &frames);
        for (frame, (start_ms, end_ms)) in index.ordered().iter().zip(index.ranges()) {
            let sampled = frame
                .sample_roles
                .iter()
                .any(|role| matches!(role.as_str(), "ocr" | "visual" | "storyboard"));
            if !sampled {
                continue;
            }
            result.push(TimedAnalysisFrame {
                track: track.clone(),
                frame: (*frame).clone(),
                start_ms: *start_ms,
                end_ms: *end_ms,
            });
        }
    }
    Ok(result)
}

/// Deterministic input digest for a timed-media frame analysis unit; includes
/// pixel digest, frame identity, geometry and provider identity so replacing
/// a video version or switching provider never reuses stale results/vectors.
pub(crate) fn timed_frame_digest_for(
    version_id: &str,
    track: &TimedTrackView,
    frame: &crate::timed::StoredMediaFrame,
    provider_identity: &(String, String, String),
) -> String {
    let payload = json!({
        "input_kind": "timed_frame",
        "renderer": {"id": "shiori-ffmpeg-frame", "version": "1"},
        "provider_id": provider_identity.0,
        "model": provider_identity.1,
        "model_version": provider_identity.2,
        "version_id": version_id,
        "track_id": track.track_id,
        "stream_index": track.stream_index,
        "frame_key": frame.frame_key,
        "decode_index": frame.decode_index,
        "source_pts_ticks": frame.source_pts_ticks,
        "time_base": {"num": track.time_base.num, "den": track.time_base.den},
        "width": frame.width,
        "height": frame.height,
        "rotation": track.rotation.unwrap_or(0),
        "sar": track.sar.map(|ratio| json!({"num": ratio.num, "den": ratio.den})),
        "pixel_sha256": frame.pixel_sha256,
    });
    sha256_hex(crate::storage::store::canonical_json(&payload))
}

#[derive(Debug, Clone)]
pub(crate) struct TranscriptionSegment {
    pub track: TimedTrackView,
    pub start_ms: u64,
    pub end_ms: u64,
    pub key: String,
}

pub(crate) fn transcription_segments(
    conn: &Connection,
    version: &VersionRow,
) -> Result<Vec<TranscriptionSegment>, ApiError> {
    let tracks = crate::timed::load_timed_tracks(conn, &version.version_id)?;
    let max_duration = tracks.iter().filter_map(|track| track.duration_ms).max();
    let mut segments = Vec::new();
    for track in tracks
        .into_iter()
        .filter(|track| track.kind == TimedTrackKind::Audio)
    {
        let Some(duration_ms) = track.duration_ms.or(max_duration) else {
            continue;
        };
        if duration_ms == 0 {
            continue;
        }
        let mut start_ms = 0u64;
        let mut count = 0usize;
        while start_ms < duration_ms && count < MAX_TRANSCRIPTION_SEGMENTS_PER_TRACK {
            let end_ms = start_ms
                .saturating_add(TRANSCRIPTION_SEGMENT_MS)
                .min(duration_ms);
            if end_ms <= start_ms {
                break;
            }
            let key = format!("{}:{}-{}", track.track_id, start_ms, end_ms);
            segments.push(TranscriptionSegment {
                track: track.clone(),
                start_ms,
                end_ms,
                key,
            });
            count += 1;
            start_ms = end_ms;
        }
    }
    Ok(segments)
}

pub(crate) fn transcription_source_digest(version: &VersionRow) -> String {
    version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .map(|file_ref| file_ref.blob_sha256.clone())
        .unwrap_or_default()
}

pub(crate) fn transcription_digest_for(
    version: &VersionRow,
    track: &TimedTrackView,
    start_ms: u64,
    end_ms: u64,
    provider_identity: &(String, String, String),
) -> String {
    let payload = json!({
        "input_kind": "transcription_segment",
        "version_id": version.version_id,
        "source_digest": transcription_source_digest(version),
        "track_id": track.track_id,
        "stream_index": track.stream_index,
        "codec": track.codec,
        "time_base": {"num": track.time_base.num, "den": track.time_base.den},
        "start_pts": track.start_pts,
        "start_ms": start_ms,
        "end_ms": end_ms,
        "sample_rate_hz": TRANSCRIPTION_SAMPLE_RATE_HZ,
        "channels": 1,
        "mime": "audio/wav",
        "provider_id": provider_identity.0,
        "model": provider_identity.1,
        "model_version": provider_identity.2,
    });
    sha256_hex(crate::storage::store::canonical_json(&payload))
}

pub(super) fn transcription_segment_for_key(
    segments: &[TranscriptionSegment],
    key: &str,
) -> Option<TranscriptionSegment> {
    segments.iter().find(|segment| segment.key == key).cloned()
}

pub(super) fn parse_transcription_frame_key(key: &str) -> Option<TranscriptionContext> {
    let (track_id, range) = key.split_once(':')?;
    let (start, end) = range.split_once('-')?;
    let start_ms = start.parse::<u64>().ok()?;
    let end_ms = end.parse::<u64>().ok()?;
    if track_id.is_empty() || end_ms <= start_ms {
        return None;
    }
    Some(TranscriptionContext {
        track_id: track_id.to_string(),
        start_ms,
        end_ms,
    })
}
