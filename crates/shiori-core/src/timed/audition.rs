//! Audio extraction, `content.audition`, embedded subtitles and the content timeline.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ContentAuditionParams, ContentAuditionResult, ContentTimedTimeline,
    ErrorCode, ExportToolRef, FileRole, MAX_AUDITION_CLIP_MS, ProcessorRef, TimedSamplingPlan,
    TimedTrackKind, TimedTrackView,
};

use super::geometry::tool_missing_error;
use super::resolution::{primary_blob_path, timed_temp_dir};
use super::sampling::{invalid_spec, map_targets_to_frames};
use super::tracks::load_timed_tracks;
use super::{
    AUDIO_EXTRACT_TIMEOUT_MS, AUDITION_PROCESSOR_ID, AUDITION_PROCESSOR_VERSION,
    MAX_SUBTITLE_BYTES, SUBTITLE_EXTRACT_TIMEOUT_MS, StoredMediaFrame, TimedMappedTarget,
};
use crate::assets::{self, VersionRow};
use crate::content::tools::{self, MediaTools};
use crate::process::auth::sha256_hex;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

/// Converts a track-relative millisecond offset into the container input
/// timestamp used by FFmpeg seek (`start_pts * time_base + start_ms`).
pub fn audio_input_start_ms(track: &TimedTrackView, start_ms: u64) -> i64 {
    let tb = track.time_base;
    let offset =
        i128::from(track.start_pts) * i128::from(tb.num) * 1000 / i128::from(tb.den.max(1));
    let value = offset + i128::from(start_ms);
    value.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// Validates the cached PCM WAV structure without trusting its RIFF prefix.
/// Streaming FFmpeg output uses sentinel sizes (`0xFFFFFFFF`) for RIFF/data.
fn validate_audition_wav(bytes: &[u8], sample_rate_hz: u32, channels: u8) -> bool {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return false;
    }
    let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if riff_size != u32::MAX && riff_size as usize != bytes.len() - 8 {
        return false;
    }
    let block_align = u16::from(channels) * 2;
    let expected_byte_rate = sample_rate_hz.saturating_mul(u32::from(block_align));
    let mut position = 12usize;
    let mut saw_fmt = false;
    let mut saw_data = false;
    while position + 8 <= bytes.len() {
        let id = &bytes[position..position + 4];
        let size = u32::from_le_bytes([
            bytes[position + 4],
            bytes[position + 5],
            bytes[position + 6],
            bytes[position + 7],
        ]);
        let body = position + 8;
        if id == b"fmt " {
            if size < 16 || body + size as usize > bytes.len() {
                return false;
            }
            let format = u16::from_le_bytes([bytes[body], bytes[body + 1]]);
            let found_channels = u16::from_le_bytes([bytes[body + 2], bytes[body + 3]]);
            let found_rate = u32::from_le_bytes([
                bytes[body + 4],
                bytes[body + 5],
                bytes[body + 6],
                bytes[body + 7],
            ]);
            let found_byte_rate = u32::from_le_bytes([
                bytes[body + 8],
                bytes[body + 9],
                bytes[body + 10],
                bytes[body + 11],
            ]);
            let found_align = u16::from_le_bytes([bytes[body + 12], bytes[body + 13]]);
            let bits = u16::from_le_bytes([bytes[body + 14], bytes[body + 15]]);
            if format != 1
                || found_channels != u16::from(channels)
                || found_rate != sample_rate_hz
                || found_byte_rate != expected_byte_rate
                || found_align != block_align
                || bits != 16
            {
                return false;
            }
            saw_fmt = true;
            position = body + size as usize + (size as usize & 1);
        } else if id == b"data" {
            let available = bytes.len() - body;
            let data_len = if size == u32::MAX {
                available
            } else {
                let declared = size as usize;
                if body + declared != bytes.len() {
                    return false;
                }
                declared
            };
            if data_len == 0 || data_len % block_align as usize != 0 {
                return false;
            }
            saw_data = true;
            break;
        } else {
            if size == u32::MAX {
                return false;
            }
            let next = body + size as usize + (size as usize & 1);
            if next > bytes.len() {
                return false;
            }
            position = next;
        }
    }
    saw_fmt && saw_data
}

/// Extracts a bounded mono/stereo PCM WAV clip from an audio track.
#[allow(clippy::too_many_arguments)]
pub fn extract_audio_wav(
    blob_path: &Path,
    track: &TimedTrackView,
    start_ms: u64,
    end_ms: u64,
    sample_rate_hz: u32,
    channels: u8,
    tools: &MediaTools,
    temp_dir: &Path,
) -> Result<Vec<u8>, ApiError> {
    if !tools.ffmpeg_available() {
        return Err(tool_missing_error("ffmpeg"));
    }
    if end_ms <= start_ms {
        return Err(invalid_spec(
            "start_ms",
            "out_of_range",
            "end_ms must be greater than start_ms",
        ));
    }
    let binary = tools
        .ffmpeg
        .path
        .as_ref()
        .map(PathBuf::from)
        .ok_or_else(|| tool_missing_error("ffmpeg"))?;
    let input_start_ms = audio_input_start_ms(track, start_ms);
    let start_secs = format!("{:.6}", input_start_ms as f64 / 1000.0);
    let duration_secs = format!("{:.6}", (end_ms - start_ms) as f64 / 1000.0);
    let args: Vec<OsString> = vec![
        "-nostdin".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-protocol_whitelist".into(),
        "file".into(),
        "-ss".into(),
        start_secs.into(),
        "-t".into(),
        duration_secs.into(),
        "-i".into(),
        blob_path.as_os_str().to_os_string(),
        "-map".into(),
        format!("0:{}", track.stream_index).into(),
        "-vn".into(),
        "-sn".into(),
        "-dn".into(),
        "-ac".into(),
        channels.to_string().into(),
        "-ar".into(),
        sample_rate_hz.to_string().into(),
        "-c:a".into(),
        "pcm_s16le".into(),
        "-f".into(),
        "wav".into(),
        "pipe:1".into(),
    ];
    let max_bytes = 4 * 1024 * 1024 + u64::from(sample_rate_hz) * u64::from(channels) * 2 * 31;
    let output = tools::run_tool_streaming(
        &binary,
        &args,
        temp_dir,
        AUDIO_EXTRACT_TIMEOUT_MS,
        max_bytes,
    )
    .map_err(|failure| {
        if failure.timed_out {
            ApiError::new(ErrorCode::Internal, "audio extraction timed out")
                .with_detail("reason", "audio_extraction_timeout")
        } else if failure.output_too_large {
            ApiError::new(ErrorCode::InvalidRequest, "audio clip exceeds size limit")
                .with_detail("reason", "audio_clip_too_large")
        } else if failure.message.contains("failed to start tool") {
            tool_missing_error("ffmpeg")
        } else {
            ApiError::new(ErrorCode::InvalidRequest, "audio extraction failed")
                .with_detail("reason", "audio_extraction_failed")
                .with_detail("detail", format!("{}: {}", failure.message, failure.stderr))
        }
    })?;
    if output.status != 0 || output.stdout.len() < 44 || &output.stdout[0..4] != b"RIFF" {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "audio extraction failed")
                .with_detail("reason", "audio_extraction_failed")
                .with_detail("detail", output.stderr),
        );
    }
    Ok(output.stdout)
}

/// Extracts one embedded subtitle stream as SRT bytes via ffmpeg.
pub fn extract_embedded_subtitle(
    blob_path: &Path,
    track: &TimedTrackView,
    tools: &MediaTools,
    temp_dir: &Path,
) -> Result<Vec<u8>, ApiError> {
    if !tools.ffmpeg_available() {
        return Err(tool_missing_error("ffmpeg"));
    }
    let binary = tools
        .ffmpeg
        .path
        .as_ref()
        .map(PathBuf::from)
        .ok_or_else(|| tool_missing_error("ffmpeg"))?;
    let args: Vec<OsString> = vec![
        "-nostdin".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-protocol_whitelist".into(),
        "file".into(),
        "-i".into(),
        blob_path.as_os_str().to_os_string(),
        "-map".into(),
        format!("0:{}", track.stream_index).into(),
        "-c:s".into(),
        "srt".into(),
        "-f".into(),
        "srt".into(),
        "pipe:1".into(),
    ];
    let output = tools::run_tool_streaming(
        &binary,
        &args,
        temp_dir,
        SUBTITLE_EXTRACT_TIMEOUT_MS,
        MAX_SUBTITLE_BYTES,
    )
    .map_err(|failure| {
        let reason = if failure.timed_out {
            "subtitle_extraction_timeout"
        } else if failure.output_too_large {
            "subtitle_too_large"
        } else if failure.message.contains("failed to start tool") {
            "tool_missing"
        } else {
            "subtitle_extraction_failed"
        };
        ApiError::new(
            ErrorCode::InvalidRequest,
            "embedded subtitle extraction failed",
        )
        .with_detail("reason", reason)
        .with_detail("detail", format!("{}: {}", failure.message, failure.stderr))
    })?;
    if output.status != 0 {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "embedded subtitle extraction failed",
        )
        .with_detail("reason", "subtitle_extraction_failed")
        .with_detail("detail", output.stderr));
    }
    Ok(output.stdout)
}

#[allow(clippy::too_many_arguments)]
fn audition_cache_key(
    asset_id: &str,
    version_id: &str,
    blob_sha256: &str,
    track: &TimedTrackView,
    start_ms: u64,
    end_ms: u64,
    sample_rate_hz: u32,
    channels: u8,
    tools: &MediaTools,
) -> Value {
    json!({
        "cache_kind": "audition",
        "processor": {"id": AUDITION_PROCESSOR_ID, "version": AUDITION_PROCESSOR_VERSION},
        "asset_id": asset_id,
        "version_id": version_id,
        "blob_sha256": blob_sha256,
        "track_id": track.track_id,
        "stream_index": track.stream_index,
        "time_base": {"num": track.time_base.num, "den": track.time_base.den},
        "start_ms": start_ms,
        "end_ms": end_ms,
        "sample_rate_hz": sample_rate_hz,
        "channels": channels,
        "tools": tools.tool_refs(),
    })
}

/// Generates (or reads from the derived cache) a controlled WAV audition clip
/// for a timed-media audio track. Runs all external work outside DB locks.
pub(crate) fn audition(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(
            values,
            &[
                "asset_id",
                "version_id",
                "track_id",
                "start_ms",
                "end_ms",
                "duration_ms",
                "sample_rate_hz",
                "channels",
                "inline",
            ],
            "content.audition params",
        )?;
        let parsed: ContentAuditionParams = crate::process::params::deserialize(values)?;
        if parsed.asset_id.is_empty() {
            return Err(
                crate::process::params::invalid_params("asset_id must not be empty")
                    .with_detail("field", "asset_id")
                    .with_detail("reason", "invalid_value"),
            );
        }
        let sample_rate_hz = parsed
            .sample_rate_hz
            .unwrap_or(shiori_api::DEFAULT_AUDITION_SAMPLE_RATE_HZ);
        if !(8_000..=48_000).contains(&sample_rate_hz) {
            return Err(
                crate::process::params::invalid_params("sample_rate_hz is out of range")
                    .with_detail("field", "sample_rate_hz")
                    .with_detail("reason", "out_of_range")
                    .with_detail("min", 8000)
                    .with_detail("max", 48000),
            );
        }
        let channels = parsed.channels.unwrap_or(1);
        if !(1..=2).contains(&channels) {
            return Err(
                crate::process::params::invalid_params("channels must be 1 or 2")
                    .with_detail("field", "channels")
                    .with_detail("reason", "out_of_range")
                    .with_detail("min", 1)
                    .with_detail("max", 2),
            );
        }
        let (asset, version, version_class) = {
            let conn = state.db.lock();
            let Some(asset) = assets::load_asset(&conn, &parsed.asset_id)? else {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            };
            if asset.lifecycle == shiori_api::LifecycleState::Purged {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            }
            let scope = crate::access::AccessScope::load(&conn, auth)?;
            if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            }
            let version_id = match &parsed.version_id {
                Some(id) => id.clone(),
                None => asset
                    .current_version_id
                    .clone()
                    .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?,
            };
            let Some(version) = assets::load_version(&conn, &version_id)? else {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            };
            if version.asset_id != asset.asset_id {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            }
            let version_class = assets::asset_class_for_version(&conn, &version)?;
            (asset, version, version_class)
        };
        if version_class != AssetClass::TimedMedia {
            return Err(
                ApiError::new(ErrorCode::UnsupportedType, "asset is not timed media")
                    .with_detail("reason", "unsupported_asset_class")
                    .with_detail("asset_class", assets::asset_class_as_str(version_class)),
            );
        }
        let library_root = state.library.root().to_path_buf();
        let tools = tools::probe_media_tools(Some(&library_root));
        if !tools.ffmpeg_available() {
            return Err(
                ApiError::new(ErrorCode::UnsupportedType, "ffmpeg is not available")
                    .with_detail("reason", "tool_missing")
                    .with_detail("tool", "ffmpeg"),
            );
        }
        let tracks = {
            let conn = state.db.lock();
            load_timed_tracks(&conn, &version.version_id)?
        };
        let track = match &parsed.track_id {
            Some(track_id) => tracks
                .iter()
                .find(|track| &track.track_id == track_id)
                .ok_or_else(|| {
                    crate::process::params::invalid_params("timed track does not exist")
                        .with_detail("field", "track_id")
                        .with_detail("reason", "track_not_found")
                })?,
            None => tracks
                .iter()
                .find(|track| track.kind == TimedTrackKind::Audio)
                .ok_or_else(|| {
                    ApiError::new(ErrorCode::UnsupportedType, "media has no audio track")
                        .with_detail("reason", "no_audio_track")
                })?,
        };
        if track.kind != TimedTrackKind::Audio {
            return Err(ApiError::new(
                ErrorCode::UnsupportedType,
                "timed track is not an audio track",
            )
            .with_detail("reason", "no_audio_track"));
        }
        let track_duration_ms = track.duration_ms.or_else(|| {
            version
                .file_refs
                .iter()
                .find(|file_ref| file_ref.role == FileRole::Primary)
                .map(|_| 0)
        });
        let track_end = track_duration_ms.filter(|value| *value > 0);
        let requested_end = match (parsed.end_ms, parsed.duration_ms) {
            (Some(end), Some(duration)) => {
                if end != parsed.start_ms.saturating_add(duration) {
                    return Err(crate::process::params::invalid_params(
                        "end_ms and duration_ms disagree",
                    )
                    .with_detail("field", "duration_ms")
                    .with_detail("reason", "invalid_value"));
                }
                end
            }
            (Some(end), None) => end,
            (None, Some(duration)) => parsed.start_ms.saturating_add(duration),
            (None, None) => {
                let limit =
                    track_end.unwrap_or(parsed.start_ms.saturating_add(MAX_AUDITION_CLIP_MS));
                limit.min(parsed.start_ms.saturating_add(MAX_AUDITION_CLIP_MS))
            }
        };
        if requested_end <= parsed.start_ms {
            return Err(crate::process::params::invalid_params(
                "end_ms must be greater than start_ms",
            )
            .with_detail("field", "end_ms")
            .with_detail("reason", "out_of_range"));
        }
        let duration_ms = requested_end - parsed.start_ms;
        if duration_ms > MAX_AUDITION_CLIP_MS {
            return Err(crate::process::params::invalid_params(
                "audition clip exceeds maximum duration",
            )
            .with_detail("field", "end_ms")
            .with_detail("reason", "clip_too_long")
            .with_detail("max_duration_ms", MAX_AUDITION_CLIP_MS));
        }
        if let Some(track_end) = track_end
            && (parsed.start_ms >= track_end || requested_end > track_end)
        {
            return Err(crate::process::params::invalid_params(
                "audition range is outside the audio track",
            )
            .with_detail("field", "end_ms")
            .with_detail("reason", "out_of_range")
            .with_detail("duration_ms", track_end));
        }
        let (blob_path, blob_sha256) = primary_blob_path(state, &version)?;
        if fs::symlink_metadata(&blob_path).is_err() {
            return Err(ApiError::new(ErrorCode::Internal, "source blob is missing"));
        }
        let cache_key_value = audition_cache_key(
            &asset.asset_id,
            &version.version_id,
            &blob_sha256,
            track,
            parsed.start_ms,
            requested_end,
            sample_rate_hz,
            channels,
            &tools,
        );
        let cache_key =
            sha256_hex(crate::storage::store::canonical_json(&cache_key_value).as_bytes());
        let relative_path = format!("audition/{cache_key}.wav");
        let cache_path = state.library.root().join("derived").join(&relative_path);
        let expected_sha = {
            let conn = state.db.lock();
            let row = conn.query_row(
                "SELECT content_sha256 FROM derived_outputs
                 WHERE cache_key = ?1 AND output_kind = 'audition'",
                params![cache_key],
                |row| row.get::<_, String>(0),
            );
            crate::storage::db::map_db("audition derived lookup", row.optional())?
        };
        let valid_cached = fs::read(&cache_path).ok().and_then(|bytes| {
            if !validate_audition_wav(&bytes, sample_rate_hz, channels) {
                return None;
            }
            let sha = sha256_hex(&bytes);
            if let Some(expected) = &expected_sha
                && !expected.is_empty()
                && expected != &sha
            {
                return None;
            }
            Some((bytes, sha))
        });
        let (bytes, sha256, cached) = if let Some((bytes, sha)) = valid_cached {
            (bytes, sha, true)
        } else {
            let temp_dir = timed_temp_dir(state);
            let bytes = extract_audio_wav(
                &blob_path,
                track,
                parsed.start_ms,
                requested_end,
                sample_rate_hz,
                channels,
                &tools,
                &temp_dir,
            )?;
            let sha = sha256_hex(&bytes);
            if let Some(parent) = cache_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            crate::storage::fsutil::write_atomic_private(&cache_path, &bytes)
                .map_err(|error| crate::storage::db::internal_error("audition cache", error))?;
            (bytes, sha, false)
        };
        // Cache hits still repair a missing derived index row (for example
        // after derived_outputs was cleared) so the cache and index agree.
        let now_text = now_rfc3339();
        let manifest = json!({
            "asset_id": asset.asset_id,
            "version_id": version.version_id,
            "track_id": track.track_id,
            "start_ms": parsed.start_ms,
            "end_ms": requested_end,
            "duration_ms": duration_ms,
            "sample_rate_hz": sample_rate_hz,
            "channels": channels,
            "mime": "audio/wav",
            "byte_length": bytes.len(),
            "sha256": sha256,
            "cache_key": cache_key,
            "cached": cached,
            "processor": {"id": AUDITION_PROCESSOR_ID, "version": AUDITION_PROCESSOR_VERSION},
            "tools": tools.tool_refs(),
        });
        {
            let conn = state.db.lock();
            crate::storage::db::map_db(
                "audition derived index upsert",
                conn.execute(
                    "INSERT INTO derived_outputs(
                        cache_key, output_kind, asset_id, version_id, processor_id,
                        processor_version, relative_path, content_sha256, generated_at,
                        manifest_json
                     ) VALUES (?1, 'audition', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                     ON CONFLICT(cache_key) DO UPDATE SET
                        output_kind = 'audition',
                        asset_id = excluded.asset_id,
                        version_id = excluded.version_id,
                        processor_id = excluded.processor_id,
                        processor_version = excluded.processor_version,
                        relative_path = excluded.relative_path,
                        content_sha256 = excluded.content_sha256,
                        generated_at = excluded.generated_at,
                        manifest_json = excluded.manifest_json",
                    params![
                        cache_key,
                        asset.asset_id,
                        version.version_id,
                        AUDITION_PROCESSOR_ID,
                        AUDITION_PROCESSOR_VERSION,
                        relative_path,
                        sha256,
                        now_text,
                        manifest.to_string(),
                    ],
                ),
            )?;
        }
        let inline = parsed.inline.unwrap_or(true);
        let result = ContentAuditionResult {
            asset_id: asset.asset_id,
            version_id: version.version_id,
            track_id: track.track_id.clone(),
            format: "wav".to_string(),
            sample_rate_hz,
            channels,
            start_ms: parsed.start_ms,
            end_ms: requested_end,
            duration_ms,
            mime: "audio/wav".to_string(),
            byte_length: bytes.len() as u64,
            sha256,
            cache_key,
            processor: ProcessorRef {
                id: AUDITION_PROCESSOR_ID.to_string(),
                version: AUDITION_PROCESSOR_VERSION.to_string(),
            },
            tools: tools.tool_refs(),
            data_base64: if inline {
                Some(base64::engine::general_purpose::STANDARD.encode(&bytes))
            } else {
                None
            },
        };
        serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

/// Builds the `content.preview` timeline summary for timed_media.
pub(crate) fn content_timeline(
    conn: &Connection,
    version: &VersionRow,
    include_ocr: bool,
) -> Result<ContentTimedTimeline, ApiError> {
    let tracks = load_timed_tracks(conn, &version.version_id)?;
    let duration_ms = tracks.iter().filter_map(|track| track.duration_ms).max();
    let timed_index = crate::timed::media_index::load_media_index_state(conn, &version.version_id)?;
    let units = crate::content::load_units_visible(conn, &version.version_id, None)?;
    let mut counts: BTreeMap<(Option<String>, String), u32> = BTreeMap::new();
    for unit in units {
        let counted = match unit.kind.as_str() {
            "subtitle_cue" | "transcript_segment" => true,
            "ocr_frame" => include_ocr,
            _ => false,
        };
        if counted {
            *counts.entry((unit.track_id, unit.kind)).or_insert(0) += 1;
        }
    }
    let unit_counts = counts
        .into_iter()
        .map(
            |((track_id, kind), count)| shiori_api::ContentTimedUnitCount {
                track_id,
                kind,
                count,
            },
        )
        .collect();
    Ok(ContentTimedTimeline {
        duration_ms,
        tracks,
        preview_via: "previews.timed".to_string(),
        audition_via: "content.audition".to_string(),
        timed_index,
        unit_counts,
    })
}

/// Computes a deterministic map of target frames for callers that already
/// resolved a track and plan.
pub fn map_plan_to_mapped_targets(
    plan: &TimedSamplingPlan,
    track: &TimedTrackView,
    frames: &[StoredMediaFrame],
) -> Result<Vec<TimedMappedTarget>, ApiError> {
    map_targets_to_frames(plan, track, frames)
}

/// Tool reference list helper used in manifests and derivation params.
pub fn tool_refs_json(tools: &MediaTools) -> Vec<ExportToolRef> {
    tools
        .tool_refs()
        .into_iter()
        .map(|tool| ExportToolRef {
            id: tool.id,
            version: tool.version,
        })
        .collect()
}
