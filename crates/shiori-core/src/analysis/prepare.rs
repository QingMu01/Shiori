//! Request preparation: render frames and build per-task provider request payloads.

use std::fs;

use base64::Engine as _;
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use shiori_api::{
    AnalysisUnitError, ApiError, FileRole, PreviewBackground, PreviewKind, TaskKind, TimedTrackKind,
};

use super::scheduler::Reservation;
use super::semantic::semantic_plan;
use super::text_input::{ocr_digest_for, text_input_for, visual_digest_for};
use super::timed_units::{
    TRANSCRIPTION_SAMPLE_RATE_HZ, TimedAnalysisFrame, split_timed_analysis_frame_key,
    timed_frame_digest_for, transcription_digest_for, transcription_segments,
    transcription_source_digest,
};
use super::validate::ValidatedOutput;
use super::{serialize_value, unit_error};
use crate::assets::{self, AssetRow, VersionRow};
use crate::preview::PreviewInput;
use crate::process::auth::sha256_hex;
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

#[derive(Debug, Clone)]
pub(super) struct TranscriptionContext {
    pub(super) track_id: String,
    pub(super) start_ms: u64,
    pub(super) end_ms: u64,
}

#[derive(Debug, Clone)]
pub(super) struct OcrFrameContext {
    pub(super) frame_key: String,
    pub(super) width: u32,
    pub(super) height: u32,
}

pub(super) struct PreparedRequest {
    pub(super) body: Value,
    pub(super) semantic_frame_keys: Option<Vec<String>>,
    pub(super) semantic_target_frame_keys: Option<Vec<String>>,
    pub(super) ocr_frame: Option<OcrFrameContext>,
    pub(super) transcription: Option<TranscriptionContext>,
    pub(super) input_digest: String,
}

pub(super) enum CallOutcome {
    Success {
        output: ValidatedOutput,
        http_status: u16,
        duration_ms: u64,
        request_bytes: u64,
        response_bytes: u64,
    },
    ProviderFailure {
        error: AnalysisUnitError,
        consume_budget: bool,
        http_status: Option<u16>,
        duration_ms: u64,
        request_bytes: u64,
        response_bytes: u64,
        attempted: bool,
    },
    Stale {
        error: AnalysisUnitError,
    },
    RetryLater {
        wait_reason: Option<String>,
    },
}

pub(super) enum PrepError {
    Stale(AnalysisUnitError),
    NoCall(AnalysisUnitError),
}

fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, ApiError> {
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|error| crate::storage::db::internal_error("analysis png header", error))?;
        writer
            .write_image_data(rgba)
            .map_err(|error| crate::storage::db::internal_error("analysis png write", error))?;
    }
    Ok(output)
}

fn build_semantic_input(
    state: &CoreState,
    asset: &AssetRow,
    version: &VersionRow,
    segment_key: &str,
    expected_digest: &str,
) -> Result<PreparedRequest, PrepError> {
    let plan = semantic_plan(version)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?;
    let Some(segment) = plan
        .segments
        .iter()
        .find(|segment| segment.key == segment_key)
    else {
        return Err(PrepError::Stale(unit_error(
            "input_changed",
            "semantic segment is no longer planned",
        )));
    };
    if segment.input_digest != expected_digest {
        return Err(PrepError::Stale(unit_error(
            "input_changed",
            "analysis input changed",
        )));
    }
    let input_digest = segment.input_digest.clone();
    let preview_kind_value = segment.preview_kind;
    let segment_columns = segment.columns;
    let segment_frames = segment.frames.clone();
    let segment_index = segment.index;
    let segment_count = segment.count;
    let segment_kind = segment.kind;
    let segment_target_indices = segment.target_indices.clone();
    let target_frame_keys = plan.target_frame_keys.clone();
    let total_frames = target_frame_keys.len();
    let sequence = plan.sequence.clone();
    let manifest_sequence = plan.manifest_sequence.clone();
    let files = crate::preview::load_version_preview_files(state.library.root(), version)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?;
    let descriptor = crate::preview::processor::selected_processor(preview_kind_value)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?;
    let input = PreviewInput {
        asset_id: version.asset_id.clone(),
        version_id: version.version_id.clone(),
        kind: preview_kind_value,
        background: PreviewBackground::Checkerboard,
        sequence,
        manifest_sequence,
        frames: segment_frames,
        columns: segment_columns,
        processor: descriptor,
        draft: None,
        files: &files,
    };
    let plan = crate::preview::plan_preview(&input)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?;
    let png = crate::preview::render_plan_png(&plan, &files)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?;
    let image_base64 = base64::engine::general_purpose::STANDARD.encode(&png);
    let mut frame_manifest = Vec::with_capacity(plan.manifest.frames.len());
    let mut frame_keys = Vec::with_capacity(plan.manifest.frames.len());
    for frame in &plan.manifest.frames {
        frame_keys.push(frame.frame_key.clone());
        let mut entry = Map::new();
        entry.insert("label".to_string(), Value::from(frame.label));
        entry.insert("index".to_string(), Value::from(frame.index));
        entry.insert(
            "frame_key".to_string(),
            Value::String(frame.frame_key.clone()),
        );
        entry.insert("empty".to_string(), Value::Bool(frame.empty));
        if let Some(time_ms) = frame.time_ms {
            entry.insert("time_ms".to_string(), Value::from(time_ms));
        }
        frame_manifest.push(Value::Object(entry));
    }
    let preview_kind = match preview_kind_value {
        PreviewKind::Filmstrip => "filmstrip",
        _ => "contact_sheet",
    };
    let input = json!({
        "asset_id": version.asset_id,
        "version_id": version.version_id,
        "input_digest": input_digest,
        "asset_class": crate::assets::asset_class_as_str(asset.asset_class),
        "preview_kind": preview_kind,
        "image_base64": image_base64,
        "mime": "image/png",
        "width": plan.manifest.width,
        "height": plan.manifest.height,
        "frame_manifest": frame_manifest,
        "segment": {
            "index": segment_index,
            "count": segment_count,
            "kind": segment_kind.as_str(),
            "frame_indices": segment_target_indices,
            "total_frames": total_frames,
        },
    });
    Ok(PreparedRequest {
        body: input,
        semantic_frame_keys: Some(frame_keys),
        semantic_target_frame_keys: Some(target_frame_keys),
        ocr_frame: None,
        transcription: None,
        input_digest,
    })
}

fn build_text_input(
    conn: &Connection,
    asset: &AssetRow,
    version: &VersionRow,
) -> Result<PreparedRequest, ApiError> {
    let data = text_input_for(conn, asset, version)?;
    let digest = data.digest()?;
    let fields = json!({
        "title": data.title,
        "summary": data.summary,
        "description": data.description,
        "category": data.category,
        "series": data.series,
        "applicable_scenes": data.applicable_scenes,
        "avoid_scenes": data.avoid_scenes,
        "notes": data.notes,
        "tags": data.tags,
    });
    let input = json!({
        "asset_id": asset.asset_id,
        "version_id": version.version_id,
        "input_digest": digest,
        "text": data.render_text(),
        "fields": fields,
        "aliases": data.aliases,
        "semantic_summary": data.semantic_summary,
        "semantic_tags": data.semantic_tags,
        "ocr": data.ocr,
    });
    Ok(PreparedRequest {
        body: input,
        semantic_frame_keys: None,
        semantic_target_frame_keys: None,
        ocr_frame: None,
        transcription: None,
        input_digest: digest,
    })
}

#[allow(clippy::too_many_arguments)]
fn upsert_media_frame_derived_output(
    conn: &Connection,
    asset_id: &str,
    version_id: &str,
    track_id: &str,
    frame: &crate::timed::StoredMediaFrame,
    pixel_sha256: &str,
    png_cache_key: &str,
    relative_path: &str,
    start_ms: u64,
    end_ms: u64,
    now_text: &str,
) -> Result<(), ApiError> {
    let cache_key = format!(
        "mf_{}",
        sha256_hex(
            format!(
                "{}|{}|{}|{}",
                version_id, track_id, frame.frame_key, png_cache_key
            )
            .as_bytes()
        )
    );
    let manifest = json!({
        "asset_id": asset_id,
        "version_id": version_id,
        "track_id": track_id,
        "frame_key": frame.frame_key,
        "decode_index": frame.decode_index,
        "source_pts_ticks": frame.source_pts_ticks,
        "start_ms": start_ms,
        "end_ms": end_ms,
        "width": frame.width,
        "height": frame.height,
        "pixel_sha256": pixel_sha256,
        "png_cache_key": png_cache_key,
        "relative_path": relative_path,
    });
    crate::storage::db::map_db(
        "media frame derived output upsert",
        conn.execute(
            "INSERT INTO derived_outputs(
                cache_key, output_kind, asset_id, version_id, processor_id,
                processor_version, relative_path, content_sha256,
                generated_at, manifest_json
             ) VALUES (?1, 'media_frame', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(cache_key) DO UPDATE SET
                relative_path = excluded.relative_path,
                content_sha256 = excluded.content_sha256,
                generated_at = excluded.generated_at,
                manifest_json = excluded.manifest_json",
            params![
                cache_key,
                asset_id,
                version_id,
                crate::timed::media_index::MEDIA_INDEX_PROCESSOR_ID,
                crate::timed::media_index::MEDIA_INDEX_PROCESSOR_VERSION,
                relative_path,
                pixel_sha256,
                now_text,
                crate::storage::store::canonical_json(&manifest),
            ],
        ),
    )?;
    Ok(())
}

fn prepare_timed_frame_image(
    state: &CoreState,
    version: &VersionRow,
    frame_key: &str,
    provider_identity: &(String, String, String),
) -> Result<(TimedAnalysisFrame, Vec<u8>, String), PrepError> {
    let Some((track_id, raw_frame_key)) = split_timed_analysis_frame_key(frame_key) else {
        return Err(PrepError::Stale(unit_error(
            "input_changed",
            "timed frame is no longer present",
        )));
    };
    let (track, mut frame, start_ms, end_ms) = {
        let conn = state.db.lock();
        let tracks =
            crate::timed::load_timed_tracks(&conn, &version.version_id).map_err(|error| {
                PrepError::NoCall(unit_error("input_unavailable", error.to_string()))
            })?;
        let Some(track) = tracks
            .into_iter()
            .find(|track| track.track_id == track_id && track.kind == TimedTrackKind::Video)
        else {
            return Err(PrepError::Stale(unit_error(
                "input_changed",
                "timed frame is no longer present",
            )));
        };
        let frames = crate::timed::load_media_frames(&conn, &version.version_id, &track.track_id)
            .map_err(|error| {
            PrepError::NoCall(unit_error("input_unavailable", error.to_string()))
        })?;
        let index = crate::timed::TimedFrameIndex::new(&track, &frames);
        let Some(frame) = frames.iter().find(|frame| frame.frame_key == raw_frame_key) else {
            return Err(PrepError::Stale(unit_error(
                "input_changed",
                "timed frame is no longer present",
            )));
        };
        let (start_ms, end_ms) = index.range_for(frame).ok_or_else(|| {
            PrepError::Stale(unit_error(
                "input_changed",
                "timed frame is no longer present",
            ))
        })?;
        (track, frame.clone(), start_ms, end_ms)
    };
    let width = track.width.filter(|value| *value > 0).ok_or_else(|| {
        PrepError::NoCall(unit_error(
            "input_unavailable",
            "video track is missing frame dimensions",
        ))
    })?;
    let height = track.height.filter(|value| *value > 0).ok_or_else(|| {
        PrepError::NoCall(unit_error(
            "input_unavailable",
            "video track is missing frame dimensions",
        ))
    })?;
    let _ = (width, height);
    let relative_path = format!(
        "media_frames/{}/{}/{}.png",
        version.version_id, track.track_id, frame.frame_key
    );
    let cache_path = state.library.root().join("derived").join(&relative_path);
    let cached = fs::read(&cache_path).ok().filter(|bytes| !bytes.is_empty());
    let png = match (frame.pixel_sha256.clone(), cached) {
        (Some(pixel_sha256), Some(bytes)) => {
            let png_cache_key = sha256_hex(&bytes);
            frame.png_cache_key = Some(png_cache_key.clone());
            let now_text = now_rfc3339();
            let conn = state.db.lock();
            upsert_media_frame_derived_output(
                &conn,
                &version.asset_id,
                &version.version_id,
                &track.track_id,
                &frame,
                &pixel_sha256,
                &png_cache_key,
                &relative_path,
                start_ms,
                end_ms,
                &now_text,
            )
            .map_err(|error| {
                PrepError::NoCall(unit_error("input_unavailable", error.to_string()))
            })?;
            bytes
        }
        _ => {
            let root = state.library.root().to_path_buf();
            let tools = crate::content::tools::probe_media_tools(Some(&root));
            if !tools.ffmpeg_available() {
                return Err(PrepError::NoCall(unit_error(
                    "tool_missing",
                    "ffmpeg is not available for timed frame analysis input",
                )));
            }
            let primary = version
                .file_refs
                .iter()
                .find(|file_ref| file_ref.role == FileRole::Primary)
                .ok_or_else(|| {
                    PrepError::NoCall(unit_error("input_unavailable", "source file is missing"))
                })?;
            let blob_path = crate::storage::blob::blob_path(&root, &primary.blob_sha256);
            if fs::symlink_metadata(&blob_path).is_err() {
                return Err(PrepError::NoCall(unit_error(
                    "input_unavailable",
                    "source blob is missing",
                )));
            }
            let temp_dir = crate::timed::timed_temp_dir(state);
            let pixels =
                crate::timed::extract_source_frame(&blob_path, &track, &frame, &tools, &temp_dir)
                    .map_err(|error| {
                    PrepError::NoCall(unit_error("input_unavailable", error.to_string()))
                })?;
            let png =
                encode_png_rgba(pixels.width, pixels.height, &pixels.rgba).map_err(|error| {
                    PrepError::NoCall(unit_error("input_unavailable", error.to_string()))
                })?;
            let pixel_sha256 = sha256_hex(&pixels.rgba);
            let png_cache_key = sha256_hex(&png);
            if let Some(parent) = cache_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            crate::storage::fsutil::write_atomic_private(&cache_path, &png).map_err(|error| {
                PrepError::NoCall(unit_error("input_unavailable", error.to_string()))
            })?;
            let now_text = now_rfc3339();
            frame.pixel_sha256 = Some(pixel_sha256.clone());
            frame.png_cache_key = Some(png_cache_key.clone());
            {
                let conn = state.db.lock();
                let _ = crate::storage::db::map_db(
                    "media frame digest update",
                    conn.execute(
                        "UPDATE media_frames SET pixel_sha256 = ?1, png_cache_key = ?2
                         WHERE version_id = ?3 AND track_id = ?4 AND frame_key = ?5",
                        params![
                            pixel_sha256,
                            png_cache_key,
                            version.version_id,
                            track.track_id,
                            frame.frame_key
                        ],
                    ),
                );
                upsert_media_frame_derived_output(
                    &conn,
                    &version.asset_id,
                    &version.version_id,
                    &track.track_id,
                    &frame,
                    &pixel_sha256,
                    &png_cache_key,
                    &relative_path,
                    start_ms,
                    end_ms,
                    &now_text,
                )
                .map_err(|error| {
                    PrepError::NoCall(unit_error("input_unavailable", error.to_string()))
                })?;
            }
            png
        }
    };
    let digest = timed_frame_digest_for(&version.version_id, &track, &frame, provider_identity);
    Ok((
        TimedAnalysisFrame {
            track,
            frame,
            start_ms,
            end_ms,
        },
        png,
        digest,
    ))
}

fn build_timed_frame_input(
    state: &CoreState,
    version: &VersionRow,
    frame_key: &str,
    provider_identity: &(String, String, String),
    ocr: bool,
) -> Result<PreparedRequest, PrepError> {
    let (timed, png, digest) =
        prepare_timed_frame_image(state, version, frame_key, provider_identity)?;
    let width = timed.frame.width.unwrap_or(0);
    let _ = width;
    let track_width = timed.track.width.unwrap_or(0);
    let track_height = timed.track.height.unwrap_or(0);
    let (out_width, out_height) = crate::timed::output_canvas_size(
        track_width,
        track_height,
        timed.track.rotation.unwrap_or(0),
    );
    let image_base64 = base64::engine::general_purpose::STANDARD.encode(&png);
    let source_digest = transcription_source_digest(version);
    let input = json!({
        "asset_id": version.asset_id,
        "version_id": version.version_id,
        "frame_key": timed.frame.frame_key,
        "input_digest": digest,
        "image_base64": image_base64,
        "mime": "image/png",
        "width": out_width,
        "height": out_height,
        "source_digest": source_digest,
        "track_id": timed.track.track_id,
        "start_ms": timed.start_ms,
        "end_ms": timed.end_ms,
        "source_pts_ticks": timed.frame.source_pts_ticks,
        "time_base": {"num": timed.track.time_base.num, "den": timed.track.time_base.den},
        "frame": {
            "source_file": "primary",
            "empty": false,
            "pixel_sha256": timed.frame.pixel_sha256,
            "decode_index": timed.frame.decode_index,
            "timed": true,
        },
    });
    Ok(PreparedRequest {
        body: input,
        semantic_frame_keys: None,
        semantic_target_frame_keys: None,
        ocr_frame: if ocr {
            Some(OcrFrameContext {
                frame_key: timed.frame.frame_key.clone(),
                width: out_width,
                height: out_height,
            })
        } else {
            None
        },
        transcription: None,
        input_digest: digest,
    })
}

fn build_transcription_input(
    state: &CoreState,
    version: &VersionRow,
    frame_key: &str,
    expected_digest: &str,
    provider_identity: &(String, String, String),
) -> Result<PreparedRequest, PrepError> {
    let (track, start_ms, end_ms) = {
        let conn = state.db.lock();
        let segments = transcription_segments(&conn, version).map_err(|error| {
            PrepError::NoCall(unit_error("input_unavailable", error.to_string()))
        })?;
        let Some(segment) = segments
            .into_iter()
            .find(|segment| segment.key == frame_key)
        else {
            return Err(PrepError::Stale(unit_error(
                "input_changed",
                "transcription segment is no longer planned",
            )));
        };
        (segment.track, segment.start_ms, segment.end_ms)
    };
    let digest = transcription_digest_for(version, &track, start_ms, end_ms, provider_identity);
    if digest != expected_digest {
        return Err(PrepError::Stale(unit_error(
            "input_changed",
            "transcription input changed",
        )));
    }
    let root = state.library.root().to_path_buf();
    let tools = crate::content::tools::probe_media_tools(Some(&root));
    if !tools.ffmpeg_available() {
        return Err(PrepError::NoCall(unit_error(
            "tool_missing",
            "ffmpeg is not available for transcription audio extraction",
        )));
    }
    let primary = version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .ok_or_else(|| {
            PrepError::NoCall(unit_error("input_unavailable", "source file is missing"))
        })?;
    let blob_path = crate::storage::blob::blob_path(&root, &primary.blob_sha256);
    if fs::symlink_metadata(&blob_path).is_err() {
        return Err(PrepError::NoCall(unit_error(
            "input_unavailable",
            "source blob is missing",
        )));
    }
    let temp_dir = crate::timed::timed_temp_dir(state);
    let wav = crate::timed::extract_audio_wav(
        &blob_path,
        &track,
        start_ms,
        end_ms,
        TRANSCRIPTION_SAMPLE_RATE_HZ,
        1,
        &tools,
        &temp_dir,
    )
    .map_err(|error| {
        if error.details.get("reason").and_then(Value::as_str) == Some("tool_missing") {
            PrepError::NoCall(unit_error("tool_missing", error.message))
        } else {
            PrepError::NoCall(unit_error("audio_extraction_failed", error.message))
        }
    })?;
    let audio_base64 = base64::engine::general_purpose::STANDARD.encode(&wav);
    let duration_ms = end_ms - start_ms;
    let input = json!({
        "asset_id": version.asset_id,
        "version_id": version.version_id,
        "track_id": track.track_id,
        "start_ms": start_ms,
        "end_ms": end_ms,
        "duration_ms": duration_ms,
        "mime": "audio/wav",
        "audio_format": "wav",
        "sample_rate_hz": TRANSCRIPTION_SAMPLE_RATE_HZ,
        "channels": 1,
        "audio_base64": audio_base64,
        "source_digest": primary.blob_sha256,
        "input_digest": digest,
    });
    Ok(PreparedRequest {
        body: input,
        semantic_frame_keys: None,
        semantic_target_frame_keys: None,
        ocr_frame: None,
        transcription: Some(TranscriptionContext {
            track_id: track.track_id,
            start_ms,
            end_ms,
        }),
        input_digest: digest,
    })
}

pub(super) fn build_visual_input(
    state: &CoreState,
    version: &VersionRow,
    frame_key: &str,
    provider_identity: &(String, String, String),
) -> Result<PreparedRequest, PrepError> {
    if !version
        .frame_map
        .frames
        .iter()
        .any(|frame| frame.key == frame_key)
    {
        return build_timed_frame_input(state, version, frame_key, provider_identity, false);
    }
    let Some(frame) = version
        .frame_map
        .frames
        .iter()
        .find(|frame| frame.key == frame_key)
    else {
        return Err(PrepError::Stale(unit_error(
            "input_changed",
            "frame is no longer present",
        )));
    };
    if frame.empty {
        return Err(PrepError::Stale(unit_error(
            "input_changed",
            "frame is now an empty slot",
        )));
    }
    let files = crate::preview::load_version_preview_files(state.library.root(), version)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?;
    let file = files
        .iter()
        .find(|file| {
            file.info.role == frame.source_file && file.info.ordinal == frame.source_file_ordinal
        })
        .ok_or_else(|| {
            PrepError::NoCall(unit_error(
                "input_unavailable",
                "frame source file is unavailable",
            ))
        })?;
    let display = frame.frame_size();
    let canvas = crate::preview::processor::compose_frame_pixels(
        &file.pixels.rgba,
        file.pixels.width,
        file.pixels.height,
        frame.rect,
        frame.rotated.unwrap_or(false),
        frame.trim,
        display.width,
        display.height,
    )
    .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?;
    let png = encode_png_rgba(display.width, display.height, &canvas)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?;
    let image_base64 = base64::engine::general_purpose::STANDARD.encode(&png);
    let selected = crate::preview::SelectedFrame {
        frame_key: frame.key.clone(),
        empty: frame.empty,
        source_file: frame.source_file,
        source_file_ordinal: frame.source_file_ordinal,
        source_rect: frame.rect,
        rotated: frame.rotated,
        trim: frame.trim,
        source_size: frame.source_size,
        pivot: frame.pivot,
        time_ms: None,
    };
    let fingerprint = crate::preview::frame_fingerprint(
        &file.info.blob_sha256,
        &version.version_id,
        &selected,
        None,
    );
    let pixel_sha256 = sha256_hex(&canvas);
    let input_digest = visual_digest_for(version, frame, provider_identity)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?;
    let mut input = json!({
        "asset_id": version.asset_id,
        "version_id": version.version_id,
        "frame_key": frame.key,
        "input_digest": input_digest,
        "image_base64": image_base64,
        "mime": "image/png",
        "width": display.width,
        "height": display.height,
        "source_digest": file.info.blob_sha256,
        "frame": {
            "source_file": crate::assets::role_as_str(frame.source_file),
            "rect": serialize_value(&frame.rect).map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?,
            "rotated": frame.rotated.unwrap_or(false),
            "trim": frame.trim.map(|rect| serialize_value(&rect)).transpose().map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?,
            "source_size": frame.source_size.map(|size| serialize_value(&size)).transpose().map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?,
            "pivot": frame.pivot.map(|pivot| serialize_value(&pivot)).transpose().map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?,
            "empty": frame.empty,
            "fingerprint": fingerprint,
            "pixel_sha256": pixel_sha256,
        },
    });
    if frame.source_file_ordinal != 0
        && let Some(frame_object) = input.get_mut("frame").and_then(Value::as_object_mut)
    {
        frame_object.insert(
            "source_file_ordinal".to_string(),
            json!(frame.source_file_ordinal),
        );
    }
    Ok(PreparedRequest {
        body: input,
        semantic_frame_keys: None,
        semantic_target_frame_keys: None,
        ocr_frame: None,
        transcription: None,
        input_digest,
    })
}

fn build_ocr_input(
    state: &CoreState,
    version: &VersionRow,
    frame_key: &str,
    provider_identity: &(String, String, String),
) -> Result<PreparedRequest, PrepError> {
    if !version
        .frame_map
        .frames
        .iter()
        .any(|frame| frame.key == frame_key)
    {
        return build_timed_frame_input(state, version, frame_key, provider_identity, true);
    }
    let Some(frame) = version
        .frame_map
        .frames
        .iter()
        .find(|frame| frame.key == frame_key)
    else {
        return Err(PrepError::Stale(unit_error(
            "input_changed",
            "frame is no longer present",
        )));
    };
    if frame.empty {
        return Err(PrepError::Stale(unit_error(
            "input_changed",
            "frame is now an empty slot",
        )));
    }
    let files = crate::preview::load_version_preview_files(state.library.root(), version)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?;
    let file = files
        .iter()
        .find(|file| {
            file.info.role == frame.source_file && file.info.ordinal == frame.source_file_ordinal
        })
        .ok_or_else(|| {
            PrepError::NoCall(unit_error(
                "input_unavailable",
                "frame source file is unavailable",
            ))
        })?;
    let display = frame.frame_size();
    let canvas = crate::preview::processor::compose_frame_pixels(
        &file.pixels.rgba,
        file.pixels.width,
        file.pixels.height,
        frame.rect,
        frame.rotated.unwrap_or(false),
        frame.trim,
        display.width,
        display.height,
    )
    .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?;
    let png = encode_png_rgba(display.width, display.height, &canvas)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?;
    let image_base64 = base64::engine::general_purpose::STANDARD.encode(&png);
    let selected = crate::preview::SelectedFrame {
        frame_key: frame.key.clone(),
        empty: frame.empty,
        source_file: frame.source_file,
        source_file_ordinal: frame.source_file_ordinal,
        source_rect: frame.rect,
        rotated: frame.rotated,
        trim: frame.trim,
        source_size: frame.source_size,
        pivot: frame.pivot,
        time_ms: None,
    };
    let fingerprint = crate::preview::frame_fingerprint(
        &file.info.blob_sha256,
        &version.version_id,
        &selected,
        None,
    );
    let pixel_sha256 = sha256_hex(&canvas);
    let input_digest = ocr_digest_for(version, frame, provider_identity)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?;
    let mut input = json!({
        "asset_id": version.asset_id,
        "version_id": version.version_id,
        "frame_key": frame.key,
        "input_digest": input_digest,
        "image_base64": image_base64,
        "mime": "image/png",
        "width": display.width,
        "height": display.height,
        "source_digest": file.info.blob_sha256,
        "frame": {
            "source_file": crate::assets::role_as_str(frame.source_file),
            "rect": serialize_value(&frame.rect).map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?,
            "rotated": frame.rotated.unwrap_or(false),
            "trim": frame.trim.map(|rect| serialize_value(&rect)).transpose().map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?,
            "source_size": frame.source_size.map(|size| serialize_value(&size)).transpose().map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?,
            "pivot": frame.pivot.map(|pivot| serialize_value(&pivot)).transpose().map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.to_string())))?,
            "empty": frame.empty,
            "fingerprint": fingerprint,
            "pixel_sha256": pixel_sha256,
        },
    });
    if frame.source_file_ordinal != 0
        && let Some(frame_object) = input.get_mut("frame").and_then(Value::as_object_mut)
    {
        frame_object.insert(
            "source_file_ordinal".to_string(),
            json!(frame.source_file_ordinal),
        );
    }
    Ok(PreparedRequest {
        body: input,
        semantic_frame_keys: None,
        semantic_target_frame_keys: None,
        ocr_frame: Some(OcrFrameContext {
            frame_key: frame.key.clone(),
            width: display.width,
            height: display.height,
        }),
        transcription: None,
        input_digest,
    })
}

pub(super) fn prepare_request(
    state: &CoreState,
    reservation: &Reservation,
) -> Result<PreparedRequest, PrepError> {
    match reservation.task_kind {
        TaskKind::SemanticAnalysis => {
            let (asset, version) = {
                let conn = state.db.lock();
                let asset = assets::load_asset(&conn, &reservation.asset_id)
                    .map_err(|error| {
                        PrepError::NoCall(unit_error("input_unavailable", error.to_string()))
                    })?
                    .ok_or_else(|| {
                        PrepError::Stale(unit_error(
                            "asset_not_active",
                            "asset is no longer active",
                        ))
                    })?;
                let version = assets::load_version(&conn, &reservation.version_id)
                    .map_err(|error| {
                        PrepError::NoCall(unit_error("input_unavailable", error.to_string()))
                    })?
                    .ok_or_else(|| {
                        PrepError::Stale(unit_error("version_changed", "asset version changed"))
                    })?;
                (asset, version)
            };
            build_semantic_input(
                state,
                &asset,
                &version,
                &reservation.frame_key,
                &reservation.input_digest,
            )
        }
        TaskKind::TextEmbedding => {
            let conn = state.db.lock();
            let asset = assets::load_asset(&conn, &reservation.asset_id)
                .map_err(|error| {
                    PrepError::NoCall(unit_error("input_unavailable", error.to_string()))
                })?
                .ok_or_else(|| {
                    PrepError::Stale(unit_error("asset_not_active", "asset is no longer active"))
                })?;
            let version = assets::load_version(&conn, &reservation.version_id)
                .map_err(|error| {
                    PrepError::NoCall(unit_error("input_unavailable", error.to_string()))
                })?
                .ok_or_else(|| {
                    PrepError::Stale(unit_error("version_changed", "asset version changed"))
                })?;
            build_text_input(&conn, &asset, &version).map_err(|error| {
                PrepError::NoCall(unit_error("input_unavailable", error.to_string()))
            })
        }
        TaskKind::VisualEmbedding | TaskKind::Ocr => {
            let version = {
                let conn = state.db.lock();
                assets::load_version(&conn, &reservation.version_id)
                    .map_err(|error| {
                        PrepError::NoCall(unit_error("input_unavailable", error.to_string()))
                    })?
                    .ok_or_else(|| {
                        PrepError::Stale(unit_error("version_changed", "asset version changed"))
                    })?
            };
            let identity = (
                reservation.provider.provider_id.clone(),
                reservation.provider.model.clone(),
                reservation.provider.version.clone(),
            );
            if reservation.task_kind == TaskKind::Ocr {
                build_ocr_input(state, &version, &reservation.frame_key, &identity)
            } else {
                build_visual_input(state, &version, &reservation.frame_key, &identity)
            }
        }
        TaskKind::Transcription => {
            let version = {
                let conn = state.db.lock();
                assets::load_version(&conn, &reservation.version_id)
                    .map_err(|error| {
                        PrepError::NoCall(unit_error("input_unavailable", error.to_string()))
                    })?
                    .ok_or_else(|| {
                        PrepError::Stale(unit_error("version_changed", "asset version changed"))
                    })?
            };
            let identity = (
                reservation.provider.provider_id.clone(),
                reservation.provider.model.clone(),
                reservation.provider.version.clone(),
            );
            build_transcription_input(
                state,
                &version,
                &reservation.frame_key,
                &reservation.input_digest,
                &identity,
            )
        }
        TaskKind::QueryEmbedding | TaskKind::MultimodalRerank | TaskKind::Unknown => {
            Err(PrepError::NoCall(unit_error(
                "input_unavailable",
                "query embeddings are not background analysis units",
            )))
        }
    }
}
