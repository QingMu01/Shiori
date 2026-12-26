//! Timed track persistence: parsed media to `timed_tracks` / `media_frames` rows and loaders.

use std::fs;
use std::path::Path;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ContentParseState, ContentPreviewState, ContentWarning, ErrorCode,
    Rational, TimedTrackKind, TimedTrackView,
};

use super::StoredMediaFrame;
use super::geometry::no_video_track_error;
use super::probe::{
    ProbeFailure, library_root_from_temp_dir, parse_seconds_ms, parse_tracks, run_probe_frames,
    run_probe_streams,
};
use super::sampling::invalid_spec;
use crate::content::tools::{self};
use crate::content::{FormatDescriptor, PackageFile, ParsedContent, warning, warning_with};

/// Parses a timed media package (probe-only, never decodes to PNG). Tool
/// absence degrades to `tool_missing`; invalid media produces a `failed`
/// profile and remains readable/exportable.
pub fn parse_timed_media(
    descriptor: &FormatDescriptor,
    primary: &PackageFile,
    _files: &[PackageFile],
    temp_dir: &Path,
) -> Result<ParsedContent, ApiError> {
    let mut parsed = ParsedContent::new(
        AssetClass::TimedMedia,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    let library_root = library_root_from_temp_dir(temp_dir);
    let tools = tools::probe_media_tools(library_root.as_deref());
    parsed.tools = tools.tool_views();
    parsed.limitations = vec![
        "timed sampling previews use previews.timed".to_string(),
        "audio audition uses content.audition; transcription runs as an analysis task".to_string(),
    ];
    parsed.statistics = json!({
        "primary_mime": primary.mime,
        "primary_size_bytes": primary.size_bytes,
        "primary_sha256": primary.sha256,
    });
    if !tools.ffprobe_available() {
        parsed.parse_state = ContentParseState::ToolMissing;
        parsed.preview_state = ContentPreviewState::ToolMissing;
        for tool in ["ffprobe", "ffmpeg"] {
            let available = if tool == "ffprobe" {
                tools.ffprobe_available()
            } else {
                tools.ffmpeg_available()
            };
            if !available {
                parsed.warnings.push(warning_with(
                    "tool_missing",
                    format!("{tool} is not available; timed metadata parsing is unavailable and the source file remains readable and exportable"),
                    json!({"tool": tool}),
                ));
            }
        }
        return Ok(parsed);
    }
    let work_dir = temp_dir.join(format!("timed-probe-{}", uuid::Uuid::new_v4()));
    if fs::create_dir_all(&work_dir).is_err() {
        return Err(crate::storage::db::internal_error(
            "timed probe dir",
            "failed to create timed probe work directory",
        ));
    }
    type ProbeParts = (
        TimedTrackView,
        Vec<TimedTrackView>,
        Vec<StoredMediaFrame>,
        Vec<ContentWarning>,
        Value,
    );
    let result = (|| -> Result<ProbeParts, ProbeFailure> {
        let extension = primary
            .relative_path
            .rsplit('.')
            .next()
            .filter(|ext| {
                !ext.is_empty()
                    && ext.len() <= 8
                    && ext.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
            .unwrap_or("bin");
        let input_path = work_dir.join(format!("input.{extension}"));
        fs::write(&input_path, &primary.bytes).map_err(|error| {
            ProbeFailure::message(format!("failed to stage probe input: {error}"))
        })?;
        let value = run_probe_streams(&input_path, &tools, temp_dir)?;
        let mut warnings = Vec::new();
        let mut tracks = parse_tracks(value.get("streams").unwrap_or(&Value::Null), &mut warnings);
        if tracks.is_empty() {
            return Err(ProbeFailure::message(
                "ffprobe reported no recognizable media tracks",
            ));
        }
        let format = value.get("format").cloned().unwrap_or_else(|| json!({}));
        let container = format
            .get("format_name")
            .and_then(Value::as_str)
            .map(str::to_string);
        let container_duration_ms = format
            .get("duration")
            .and_then(Value::as_str)
            .and_then(parse_seconds_ms);
        if let Some(fallback_ms) = container_duration_ms {
            for track in tracks.iter_mut() {
                if track.duration_ms.is_none() {
                    track.duration_ms = Some(fallback_ms);
                    warnings.push(warning_with(
                        "missing_stream_duration",
                        "stream duration is missing; using container duration",
                        json!({"track_id": track.track_id, "duration_ms": fallback_ms}),
                    ));
                }
            }
        }
        let mut duration_ms = container_duration_ms;
        if duration_ms.is_none() {
            duration_ms = tracks.iter().filter_map(|track| track.duration_ms).max();
        }
        let mut media_frames = Vec::new();
        let mut frame_probe_failed = false;
        if let Some(video_track) = tracks
            .iter()
            .find(|track| track.kind == TimedTrackKind::Video)
        {
            match run_probe_frames(&input_path, video_track, &tools, temp_dir) {
                Ok((frames, frame_warnings)) => {
                    media_frames = frames;
                    warnings.extend(frame_warnings);
                }
                Err(failure) => {
                    frame_probe_failed = true;
                    warnings.push(warning_with(
                        "frame_probe_failed",
                        "video frame scan failed; timed previews cannot map frames",
                        json!({"track_id": video_track.track_id, "detail": failure.message}),
                    ));
                }
            }
        } else {
            warnings.push(warning("no_video_track", "media contains no video track"));
        }
        let video_track_count = tracks
            .iter()
            .filter(|track| track.kind == TimedTrackKind::Video)
            .count();
        let audio_track_count = tracks
            .iter()
            .filter(|track| track.kind == TimedTrackKind::Audio)
            .count();
        let statistics = json!({
            "primary_mime": primary.mime,
            "primary_size_bytes": primary.size_bytes,
            "primary_sha256": primary.sha256,
            "container": container,
            "duration_ms": duration_ms,
            "track_count": tracks.len(),
            "video_track_count": video_track_count,
            "audio_track_count": audio_track_count,
            "frame_count": media_frames.len(),
            "frame_probe_failed": frame_probe_failed,
        });
        let default_video = tracks
            .iter()
            .find(|track| track.kind == TimedTrackKind::Video)
            .cloned()
            .unwrap_or_else(|| tracks[0].clone());
        Ok((default_video, tracks, media_frames, warnings, statistics))
    })();
    let _ = fs::remove_dir_all(&work_dir);
    match result {
        Ok((_default_video, tracks, media_frames, warnings, statistics)) => {
            let has_video = tracks
                .iter()
                .any(|track| track.kind == TimedTrackKind::Video);
            let has_frames = !media_frames.is_empty();
            let frame_probe_failed = statistics
                .get("frame_probe_failed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            parsed.tracks = tracks;
            parsed.media_frames = media_frames;
            parsed.warnings = warnings;
            parsed.statistics = statistics;
            if !tools.ffmpeg_available() {
                parsed.parse_state = ContentParseState::ToolMissing;
                parsed.preview_state = ContentPreviewState::ToolMissing;
                parsed.warnings.push(warning_with(
                    "tool_missing",
                    "ffmpeg is not available; timed previews and frame extraction are unavailable",
                    json!({"tool": "ffmpeg"}),
                ));
            } else if !has_video {
                parsed.parse_state = ContentParseState::Parsed;
                parsed.preview_state = ContentPreviewState::Partial;
            } else if frame_probe_failed || !has_frames {
                parsed.parse_state = ContentParseState::Partial;
                parsed.preview_state = ContentPreviewState::Partial;
                if has_video && !has_frames && !frame_probe_failed {
                    parsed.warnings.push(warning_with(
                        "no_video_frames",
                        "video track reported no frames",
                        json!({}),
                    ));
                }
            } else {
                parsed.parse_state = ContentParseState::Parsed;
                parsed.preview_state = ContentPreviewState::Ready;
            }
            Ok(parsed)
        }
        Err(failure) => {
            if let Some(tool) = failure.tool_missing {
                parsed.parse_state = ContentParseState::ToolMissing;
                parsed.preview_state = ContentPreviewState::ToolMissing;
                parsed.warnings.push(warning_with(
                    "tool_missing",
                    "a required external media tool is not available",
                    json!({"tool": tool}),
                ));
            } else if !tools.ffmpeg_available() {
                parsed.parse_state = ContentParseState::ToolMissing;
                parsed.preview_state = ContentPreviewState::ToolMissing;
                parsed.warnings.push(warning_with(
                    "tool_missing",
                    "ffmpeg is not available; timed previews and frame extraction are unavailable",
                    json!({"tool": "ffmpeg"}),
                ));
                parsed.warnings.push(warning_with(
                    "timed_probe_failed",
                    "media probe failed; the source file remains readable and exportable",
                    json!({"detail": failure.message}),
                ));
            } else {
                parsed.parse_state = ContentParseState::Failed;
                parsed.preview_state = ContentPreviewState::Failed;
                parsed.warnings.push(warning_with(
                    "timed_probe_failed",
                    "media probe failed; the source file remains readable and exportable",
                    json!({"detail": failure.message}),
                ));
            }
            Ok(parsed)
        }
    }
}

// ---------------------------------------------------------------------------
// Storage helpers
// ---------------------------------------------------------------------------
fn track_kind_from_str(text: &str) -> Option<TimedTrackKind> {
    match text {
        "video" => Some(TimedTrackKind::Video),
        "audio" => Some(TimedTrackKind::Audio),
        "subtitle" => Some(TimedTrackKind::Subtitle),
        "data" => Some(TimedTrackKind::Data),
        _ => None,
    }
}

pub(crate) fn insert_timed_derived_tx(
    conn: &Connection,
    version_id: &str,
    tracks: &[TimedTrackView],
    frames: &[StoredMediaFrame],
    now_text: &str,
) -> Result<(), ApiError> {
    crate::storage::db::map_db(
        "timed frames delete",
        conn.execute(
            "DELETE FROM media_frames WHERE version_id = ?1",
            params![version_id],
        ),
    )?;
    crate::storage::db::map_db(
        "timed tracks delete",
        conn.execute(
            "DELETE FROM timed_tracks WHERE version_id = ?1",
            params![version_id],
        ),
    )?;
    for track in tracks {
        let metadata_json = crate::storage::store::canonical_json(&track.metadata);
        crate::storage::db::map_db(
            "timed track insert",
            conn.execute(
                "INSERT INTO timed_tracks(
                    version_id, track_id, stream_index, kind, codec, codec_tag,
                    time_base_num, time_base_den, start_pts, duration_pts, duration_ms,
                    frame_rate_num, frame_rate_den, width, height, sar_num, sar_den,
                    rotation, display_width, display_height, language, metadata_json,
                    created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                           ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)",
                params![
                    version_id,
                    track.track_id,
                    i64::from(track.stream_index),
                    track.kind.as_str(),
                    track.codec,
                    track.codec_tag,
                    track.time_base.num as i64,
                    track.time_base.den as i64,
                    track.start_pts,
                    track.duration_pts,
                    track.duration_ms.map(|value| value as i64),
                    track.frame_rate.map(|ratio| ratio.num as i64),
                    track.frame_rate.map(|ratio| ratio.den as i64),
                    track.width.map(i64::from),
                    track.height.map(i64::from),
                    track.sar.map(|ratio| ratio.num as i64),
                    track.sar.map(|ratio| ratio.den as i64),
                    track.rotation.map(i64::from),
                    track.display_width.map(i64::from),
                    track.display_height.map(i64::from),
                    track.language,
                    metadata_json,
                    now_text,
                ],
            ),
        )?;
    }
    insert_media_frames_tx(conn, version_id, frames, now_text)
}

pub(crate) fn insert_media_frames_tx(
    conn: &Connection,
    version_id: &str,
    frames: &[StoredMediaFrame],
    now_text: &str,
) -> Result<(), ApiError> {
    for frame in frames {
        crate::storage::db::map_db(
            "media frame insert",
            conn.execute(
                "INSERT OR REPLACE INTO media_frames(
                    version_id, track_id, frame_key, decode_index, source_pts_ticks,
                    duration_ticks, keyframe, sample_roles_json, width, height,
                    display_width, display_height, rotation, sar_num, sar_den,
                    pixel_sha256, png_cache_key, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                           ?15, ?16, ?17, ?18)",
                params![
                    version_id,
                    frame.track_id,
                    frame.frame_key,
                    i64::from(frame.decode_index),
                    frame.source_pts_ticks,
                    frame.duration_ticks,
                    if frame.keyframe { 1i64 } else { 0i64 },
                    frame.sample_roles_json(),
                    frame.width.map(i64::from),
                    frame.height.map(i64::from),
                    frame.display_width.map(i64::from),
                    frame.display_height.map(i64::from),
                    frame.rotation.map(i64::from),
                    frame.sar.map(|ratio| ratio.num as i64),
                    frame.sar.map(|ratio| ratio.den as i64),
                    frame.pixel_sha256,
                    frame.png_cache_key,
                    now_text,
                ],
            ),
        )?;
    }
    Ok(())
}

pub fn replace_media_frames_tx(
    conn: &Connection,
    version_id: &str,
    track_id: &str,
    frames: &[StoredMediaFrame],
    now_text: &str,
) -> Result<(), ApiError> {
    crate::storage::db::map_db(
        "media frames track delete",
        conn.execute(
            "DELETE FROM media_frames WHERE version_id = ?1 AND track_id = ?2",
            params![version_id, track_id],
        ),
    )?;
    insert_media_frames_tx(conn, version_id, frames, now_text)
}

pub fn load_timed_tracks(
    conn: &Connection,
    version_id: &str,
) -> Result<Vec<TimedTrackView>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "timed tracks prepare",
        conn.prepare(
            "SELECT track_id, stream_index, kind, codec, codec_tag, time_base_num,
                    time_base_den, start_pts, duration_pts, duration_ms, frame_rate_num,
                    frame_rate_den, width, height, sar_num, sar_den, rotation,
                    display_width, display_height, language, metadata_json
             FROM timed_tracks WHERE version_id = ?1
             ORDER BY stream_index ASC, track_id ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![version_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, Option<i64>>(8)?,
                row.get::<_, Option<i64>>(9)?,
                row.get::<_, Option<i64>>(10)?,
                row.get::<_, Option<i64>>(11)?,
                row.get::<_, Option<i64>>(12)?,
                row.get::<_, Option<i64>>(13)?,
                row.get::<_, Option<i64>>(14)?,
                row.get::<_, Option<i64>>(15)?,
                row.get::<_, Option<i64>>(16)?,
                row.get::<_, Option<i64>>(17)?,
                row.get::<_, Option<i64>>(18)?,
                row.get::<_, Option<String>>(19)?,
                row.get::<_, String>(20)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("timed tracks query", rows)?;
    let mut tracks = Vec::with_capacity(rows.len());
    for (
        track_id,
        stream_index,
        kind_text,
        codec,
        codec_tag,
        tb_num,
        tb_den,
        start_pts,
        duration_pts,
        duration_ms,
        fr_num,
        fr_den,
        width,
        height,
        sar_num,
        sar_den,
        rotation,
        display_width,
        display_height,
        language,
        metadata_json,
    ) in rows
    {
        let Some(kind) = track_kind_from_str(&kind_text) else {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "invalid timed track kind",
            ));
        };
        if tb_num <= 0 || tb_den <= 0 {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "invalid timed track time base",
            ));
        }
        let frame_rate = match (fr_num, fr_den) {
            (Some(num), Some(den)) if num > 0 && den > 0 => Some(Rational {
                num: num as u64,
                den: den as u64,
            }),
            _ => None,
        };
        let sar = match (sar_num, sar_den) {
            (Some(num), Some(den)) if num > 0 && den > 0 => Some(Rational {
                num: num as u64,
                den: den as u64,
            }),
            _ => None,
        };
        let metadata: Value = serde_json::from_str(&metadata_json).unwrap_or_else(|_| json!({}));
        tracks.push(TimedTrackView {
            track_id,
            stream_index: stream_index.max(0) as u32,
            kind,
            codec,
            codec_tag,
            time_base: Rational {
                num: tb_num as u64,
                den: tb_den as u64,
            },
            start_pts,
            duration_pts,
            duration_ms: duration_ms.map(|value| value.max(0) as u64),
            frame_rate,
            width: width.map(|value| value.max(0) as u32),
            height: height.map(|value| value.max(0) as u32),
            sar,
            rotation: rotation.map(|value| value as i32),
            display_width: display_width.map(|value| value.max(0) as u32),
            display_height: display_height.map(|value| value.max(0) as u32),
            language,
            metadata,
        });
    }
    Ok(tracks)
}

pub fn load_media_frames(
    conn: &Connection,
    version_id: &str,
    track_id: &str,
) -> Result<Vec<StoredMediaFrame>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "media frames prepare",
        conn.prepare(
            "SELECT track_id, frame_key, decode_index, source_pts_ticks, duration_ticks,
                    keyframe, sample_roles_json, width, height, display_width,
                    display_height, rotation, sar_num, sar_den, pixel_sha256, png_cache_key
             FROM media_frames WHERE version_id = ?1 AND track_id = ?2
             ORDER BY decode_index ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![version_id, track_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<i64>>(7)?,
                row.get::<_, Option<i64>>(8)?,
                row.get::<_, Option<i64>>(9)?,
                row.get::<_, Option<i64>>(10)?,
                row.get::<_, Option<i64>>(11)?,
                row.get::<_, Option<i64>>(12)?,
                row.get::<_, Option<i64>>(13)?,
                row.get::<_, Option<String>>(14)?,
                row.get::<_, Option<String>>(15)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("media frames query", rows)?;
    let mut frames = Vec::with_capacity(rows.len());
    for (
        track_id,
        frame_key,
        decode_index,
        source_pts_ticks,
        duration_ticks,
        keyframe,
        sample_roles_json,
        width,
        height,
        display_width,
        display_height,
        rotation,
        sar_num,
        sar_den,
        pixel_sha256,
        png_cache_key,
    ) in rows
    {
        let sar = match (sar_num, sar_den) {
            (Some(num), Some(den)) if num > 0 && den > 0 => Some(Rational {
                num: num as u64,
                den: den as u64,
            }),
            _ => None,
        };
        frames.push(StoredMediaFrame {
            track_id: track_id.clone(),
            frame_key,
            decode_index: decode_index.max(0) as u32,
            source_pts_ticks,
            duration_ticks,
            keyframe: keyframe != 0,
            sample_roles: StoredMediaFrame::from_sample_roles_json(&sample_roles_json),
            width: width.map(|value| value.max(0) as u32),
            height: height.map(|value| value.max(0) as u32),
            display_width: display_width.map(|value| value.max(0) as u32),
            display_height: display_height.map(|value| value.max(0) as u32),
            rotation: rotation.map(|value| value as i32),
            sar,
            pixel_sha256,
            png_cache_key,
        });
    }
    Ok(frames)
}

pub fn default_video_track(tracks: &[TimedTrackView]) -> Option<&TimedTrackView> {
    tracks
        .iter()
        .find(|track| track.kind == TimedTrackKind::Video)
}

pub fn resolve_video_track<'a>(
    tracks: &'a [TimedTrackView],
    track_id: Option<&str>,
) -> Result<&'a TimedTrackView, ApiError> {
    match track_id {
        Some(id) => {
            let Some(track) = tracks.iter().find(|track| track.track_id == id) else {
                return Err(invalid_spec(
                    "timed.track_id",
                    "track_not_found",
                    "timed track does not exist",
                ));
            };
            if track.kind != TimedTrackKind::Video {
                return Err(no_video_track_error());
            }
            Ok(track)
        }
        None => default_video_track(tracks).ok_or_else(no_video_track_error),
    }
}
