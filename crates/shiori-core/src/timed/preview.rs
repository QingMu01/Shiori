//! Timed previews (`previews.timed`): cache keys, rendering and manifest.

use std::collections::HashMap;

use base64::Engine as _;
use rusqlite::params;
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ErrorCode, FileRole, InlinePreview, PreviewBackground, PreviewFrame, PreviewKind,
    PreviewManifest, PreviewsTimedParams, PreviewsTimedResult, ProcessorRef, Rect, Size,
    TimedPreviewMeta, TimedSamplingPlan, TimedSamplingSpec, TimedTrackView,
};

use super::geometry::{
    stream_frames_for_indices, stream_frames_for_mapping, update_media_frame_digests,
};
use super::resolution::{primary_blob_path, resolve_timed_track, timed_temp_dir};
use super::sampling::{build_timed_sampling_plan, compute_timed_targets, map_targets_to_frames};
use super::{
    EXTRACTOR_ID, EXTRACTOR_VERSION, MAPPING_POLICY, TIMED_PREVIEW_PROCESSOR_ID,
    TIMED_PREVIEW_PROCESSOR_VERSION, TimedMappedTarget,
};
use crate::assets::VersionRow;
use crate::content::tools::MediaTools;
use crate::preview::processor::{
    FrameLayoutInput, LayoutRenderCanvas, LayoutRequest, RenderFrame, RenderSource,
};
use crate::process::auth::sha256_hex;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

// ---------------------------------------------------------------------------
// Timed preview ("previews.timed")
// ---------------------------------------------------------------------------
fn preview_layout_params() -> crate::preview::processor::LayoutParams {
    crate::preview::processor::LayoutParams::default()
}

fn validate_timed_preview_kind(kind: PreviewKind) -> Result<PreviewKind, ApiError> {
    match kind {
        PreviewKind::Filmstrip | PreviewKind::ContactSheet => Ok(kind),
        _ => Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "timed previews support filmstrip or contact_sheet only",
        )
        .with_detail("field", "kind")
        .with_detail("reason", "unsupported_preview_kind")),
    }
}

fn timed_preview_columns(
    kind: PreviewKind,
    columns_param: Option<u32>,
    target_count: u32,
) -> Result<u32, ApiError> {
    match kind {
        PreviewKind::Filmstrip => {
            if columns_param.is_some() {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "columns is not allowed for filmstrip previews",
                )
                .with_detail("field", "columns")
                .with_detail("reason", "columns_not_allowed"));
            }
            Ok(target_count.max(1))
        }
        PreviewKind::ContactSheet => match columns_param {
            Some(columns) if (1..=16).contains(&columns) => Ok(columns),
            Some(_) => Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "columns must be between 1 and 16",
            )
            .with_detail("field", "columns")
            .with_detail("reason", "out_of_range")
            .with_detail("min", 1)
            .with_detail("max", 16)),
            None => Ok(4),
        },
        _ => Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "timed previews support filmstrip or contact_sheet only",
        )
        .with_detail("field", "kind")
        .with_detail("reason", "unsupported_preview_kind")),
    }
}

fn timed_frame_fingerprint(
    blob_sha256: &str,
    version_id: &str,
    track_id: &str,
    target: &TimedMappedTarget,
    pixel_sha256: &str,
) -> String {
    let text = format!(
        "shiori-timed-frame-fingerprint-v1\n{blob_sha256}\n{version_id}\n{track_id}\n{}\n{}/{}\nsource={}\npts={}\ntb={}/{}\npixel={pixel_sha256}",
        target.frame_key,
        target.target_time.num,
        target.target_time.den,
        target.source_frame_key,
        target.source_pts_ticks,
        target.source_pts_time_base.num,
        target.source_pts_time_base.den,
    );
    format!("fp1_{}", sha256_hex(text.as_bytes()))
}

#[allow(clippy::too_many_arguments)]
fn timed_preview_cache_key(
    asset_id: &str,
    version_id: &str,
    blob_sha256: &str,
    track: &TimedTrackView,
    plan: &TimedSamplingPlan,
    mapped: &[TimedMappedTarget],
    kind: PreviewKind,
    background: PreviewBackground,
    columns: u32,
    layout: &crate::preview::processor::LayoutParams,
    tools: &MediaTools,
) -> Value {
    let targets: Vec<Value> = mapped
        .iter()
        .map(|target| {
            json!({
                "index": target.index,
                "frame_key": target.frame_key,
                "target_time": {"num": target.target_time.num, "den": target.target_time.den},
                "source_frame_key": target.source_frame_key,
                "decode_index": target.decode_index,
                "source_pts_ticks": target.source_pts_ticks,
                "source_pts_time_base": {"num": target.source_pts_time_base.num, "den": target.source_pts_time_base.den},
                "output_size": {"width": target.output_width, "height": target.output_height},
            })
        })
        .collect();
    let tool_entries: Vec<Value> = tools
        .tool_refs()
        .into_iter()
        .map(|tool| json!({"id": tool.id, "version": tool.version}))
        .collect();
    json!({
        "cache_kind": "timed_preview",
        "processor": {"id": TIMED_PREVIEW_PROCESSOR_ID, "version": TIMED_PREVIEW_PROCESSOR_VERSION},
        "extractor": {"id": EXTRACTOR_ID, "version": EXTRACTOR_VERSION},
        "preview_kind": crate::preview::processor::kind_as_str(kind),
        "background": crate::preview::background_as_str(background),
        "asset_id": asset_id,
        "version_id": version_id,
        "blob_sha256": blob_sha256,
        "track_id": track.track_id,
        "track_geometry": {
            "width": track.width,
            "height": track.height,
            "display_width": track.display_width,
            "display_height": track.display_height,
            "rotation": track.rotation,
            "sar": track.sar.map(|ratio| json!({"num": ratio.num, "den": ratio.den})),
            "time_base": {"num": track.time_base.num, "den": track.time_base.den},
        },
        "plan": {
            "spec": plan.spec,
            "start_ms": plan.start_ms,
            "end_ms": plan.end_ms,
            "target_count": plan.target_count,
            "targets": plan.targets,
            "mapping_policy": plan.mapping_policy,
        },
        "frames": targets,
        "columns": columns,
        "margin": layout.margin,
        "gap": layout.gap,
        "label_height": layout.label_height,
        "tools": tool_entries,
    })
}

fn timed_render_frames(manifest: &PreviewManifest) -> Vec<RenderFrame> {
    manifest
        .frames
        .iter()
        .map(|frame| RenderFrame {
            label: frame.label,
            empty: frame.empty,
            source_file: FileRole::Primary,
            source_file_ordinal: frame.index,
            source_rect: frame.source_rect,
            preview_rect: frame.preview_rect,
            rotated: false,
            trim: None,
        })
        .collect()
}

fn build_timed_preview_bytes(
    state: &CoreState,
    asset_id: &str,
    version: &VersionRow,
    spec: &TimedSamplingSpec,
    kind: PreviewKind,
    columns_param: Option<u32>,
    background: PreviewBackground,
) -> Result<(PreviewManifest, Vec<u8>), ApiError> {
    let resolved = resolve_timed_track(state, asset_id, version, spec.track_id.as_deref())?;
    let plan =
        build_timed_sampling_plan(&version.version_id, spec, &resolved.track, &resolved.tools)?;
    let mapped = map_targets_to_frames(&plan, &resolved.track, &resolved.frames)?;
    let columns = timed_preview_columns(kind, columns_param, plan.target_count)?;
    let layout_params = preview_layout_params();
    let layout_request = LayoutRequest {
        kind,
        background,
        columns,
        frames: mapped
            .iter()
            .map(|target| FrameLayoutInput {
                frame_key: target.frame_key.clone(),
                empty: false,
                source_rect: Rect {
                    x: 0,
                    y: 0,
                    width: target.output_width,
                    height: target.output_height,
                },
                display_size: Size {
                    width: target.output_width,
                    height: target.output_height,
                },
            })
            .collect(),
    };
    let layout =
        crate::preview::processor::compute_layout_for_preview(layout_params, &layout_request)?;
    let render_frames: Vec<RenderFrame> = mapped
        .iter()
        .enumerate()
        .map(|(index, target)| RenderFrame {
            label: index as u32 + 1,
            empty: false,
            source_file: FileRole::Primary,
            source_file_ordinal: index as u32,
            source_rect: Rect {
                x: 0,
                y: 0,
                width: target.output_width,
                height: target.output_height,
            },
            preview_rect: layout.frames[index],
            rotated: false,
            trim: None,
        })
        .collect();
    let mut canvas = LayoutRenderCanvas::new(
        layout_params,
        kind,
        background,
        layout.clone(),
        render_frames,
    )?;
    let (blob_path, blob_sha256) = primary_blob_path(state, version)?;
    let cache_key = timed_preview_cache_key(
        asset_id,
        &version.version_id,
        &blob_sha256,
        &resolved.track,
        &plan,
        &mapped,
        kind,
        background,
        columns,
        &layout_params,
        &resolved.tools,
    );
    let preview_id = crate::preview::preview_id_from_key("pv_", &cache_key);
    let time_base = resolved.track.time_base;
    let mut groups: HashMap<u32, Vec<usize>> = HashMap::new();
    for (index, target) in mapped.iter().enumerate() {
        groups.entry(target.decode_index).or_default().push(index);
    }
    let mut frames: Vec<Option<PreviewFrame>> = (0..mapped.len()).map(|_| None).collect();
    let temp_dir = timed_temp_dir(state);
    let extracted = stream_frames_for_mapping(
        &blob_path,
        &resolved.track,
        &resolved.frames,
        &mapped,
        &resolved.tools,
        &temp_dir,
        || Ok(()),
        |source| {
            let decode_index = source.frame.decode_index;
            let indices = groups.get(&decode_index).ok_or_else(|| {
                crate::storage::db::internal_error("timed preview", "extracted frame has no target")
            })?;
            let pixels = &source.pixels;
            let render_source = RenderSource {
                role: FileRole::Primary,
                ordinal: 0,
                width: pixels.width,
                height: pixels.height,
                rgba: &pixels.rgba,
            };
            for &index in indices {
                let target = &mapped[index];
                if target.output_width != pixels.width || target.output_height != pixels.height {
                    return Err(crate::storage::db::internal_error(
                        "timed preview",
                        "extracted frame dimensions do not match the target canvas",
                    ));
                }
                canvas.draw_frame(index, &render_source)?;
                frames[index] = Some(PreviewFrame {
                    index: index as u32,
                    label: index as u32 + 1,
                    frame_key: target.frame_key.clone(),
                    empty: false,
                    time_ms: Some(target.target_time_ms),
                    source_rect: Rect {
                        x: 0,
                        y: 0,
                        width: target.output_width,
                        height: target.output_height,
                    },
                    preview_rect: layout.frames[index],
                    fingerprint: timed_frame_fingerprint(
                        &blob_sha256,
                        &version.version_id,
                        &resolved.track.track_id,
                        target,
                        &source.pixel_sha256,
                    ),
                    pixel_sha256: source.pixel_sha256.clone(),
                    source_file: Some(FileRole::Primary),
                    source_file_ordinal: 0,
                    rotated: None,
                    trim: None,
                    source_size: None,
                    pivot: None,
                    target_time: Some(target.target_time),
                    target_time_ms: Some(target.target_time_ms),
                    source_pts_ticks: Some(target.source_pts_ticks),
                    source_pts_time_base: Some(target.source_pts_time_base),
                    source_frame_key: Some(target.source_frame_key.clone()),
                    decode_index: Some(target.decode_index),
                });
            }
            Ok(())
        },
    )?;
    update_media_frame_digests(
        state,
        &version.version_id,
        &resolved.track.track_id,
        &extracted,
    )?;
    let frames: Vec<PreviewFrame> = frames
        .into_iter()
        .map(|frame| {
            frame.ok_or_else(|| {
                crate::storage::db::internal_error("timed preview", "extracted frame missing")
            })
        })
        .collect::<Result<_, _>>()?;
    let meta = TimedPreviewMeta {
        track_id: resolved.track.track_id.clone(),
        time_base,
        spec: plan.spec.clone(),
        plan: plan.clone(),
        columns,
        mapping_policy: MAPPING_POLICY.to_string(),
        extractor: ProcessorRef {
            id: EXTRACTOR_ID.to_string(),
            version: EXTRACTOR_VERSION.to_string(),
        },
        tools: resolved.tools.tool_refs(),
    };
    let manifest = PreviewManifest {
        preview_id,
        kind,
        asset_id: asset_id.to_string(),
        version_id: version.version_id.clone(),
        sequence: None,
        background,
        width: layout.width,
        height: layout.height,
        processor: ProcessorRef {
            id: TIMED_PREVIEW_PROCESSOR_ID.to_string(),
            version: TIMED_PREVIEW_PROCESSOR_VERSION.to_string(),
        },
        frames,
        timed: Some(meta),
        model: None,
    };
    let bytes = canvas.encode_png()?;
    Ok((manifest, bytes))
}

/// Rebuilds a cached timed preview PNG from its stored manifest. Called by
/// `previews.read` when the derived cache file is missing.
pub fn render_cached_timed_manifest(
    state: &CoreState,
    manifest: &PreviewManifest,
    version: &VersionRow,
) -> Result<Vec<u8>, ApiError> {
    let meta = manifest.timed.as_ref().ok_or_else(|| {
        crate::storage::db::internal_error("timed preview", "manifest has no timed metadata")
    })?;
    let asset_id = manifest.asset_id.clone();
    let resolved = resolve_timed_track(state, &asset_id, version, Some(meta.track_id.as_str()))?;
    let layout = crate::preview::processor::PreviewLayout {
        width: manifest.width,
        height: manifest.height,
        frames: manifest
            .frames
            .iter()
            .map(|frame| frame.preview_rect)
            .collect(),
    };
    let mut canvas = LayoutRenderCanvas::new(
        preview_layout_params(),
        manifest.kind,
        manifest.background,
        layout,
        timed_render_frames(manifest),
    )?;
    let mut groups: HashMap<u32, Vec<usize>> = HashMap::new();
    for (index, frame) in manifest.frames.iter().enumerate() {
        let decode_index = frame.decode_index.ok_or_else(|| {
            crate::storage::db::internal_error("timed preview manifest", "missing decode_index")
        })?;
        groups.entry(decode_index).or_default().push(index);
    }
    let decode_indices: Vec<u32> = groups.keys().copied().collect();
    let (blob_path, _) = primary_blob_path(state, version)?;
    let temp_dir = timed_temp_dir(state);
    stream_frames_for_indices(
        &blob_path,
        &resolved.track,
        &resolved.frames,
        &decode_indices,
        &resolved.tools,
        &temp_dir,
        || Ok(()),
        |source| {
            let decode_index = source.frame.decode_index;
            let indices = groups.get(&decode_index).ok_or_else(|| {
                crate::storage::db::internal_error(
                    "timed preview manifest",
                    "extracted frame has no target",
                )
            })?;
            let pixels = &source.pixels;
            let render_source = RenderSource {
                role: FileRole::Primary,
                ordinal: 0,
                width: pixels.width,
                height: pixels.height,
                rgba: &pixels.rgba,
            };
            for &index in indices {
                let frame = &manifest.frames[index];
                if frame.pixel_sha256 != source.pixel_sha256 {
                    return Err(crate::storage::db::internal_error(
                        "timed preview manifest",
                        "re-extracted source frame does not match the manifest digest",
                    ));
                }
                if frame.source_rect.width != pixels.width
                    || frame.source_rect.height != pixels.height
                {
                    return Err(crate::storage::db::internal_error(
                        "timed preview manifest",
                        "re-extracted source frame dimensions do not match the manifest",
                    ));
                }
                canvas.draw_frame(index, &render_source)?;
            }
            Ok(())
        },
    )?;
    canvas.encode_png()
}

fn store_timed_preview_index(
    state: &CoreState,
    manifest: &PreviewManifest,
    image_sha256: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    let manifest_json = serde_json::to_string(manifest)
        .map_err(|error| crate::storage::db::internal_error("manifest encode", error))?;
    let relative_path = crate::preview::preview_relative_path(&manifest.preview_id);
    let conn = state.db.lock();
    crate::storage::db::map_db(
        "timed preview manifest index upsert",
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
                content_sha256 = excluded.content_sha256,
                generated_at = excluded.generated_at,
                manifest_json = excluded.manifest_json",
            params![
                manifest.preview_id,
                manifest.asset_id,
                manifest.version_id,
                manifest.processor.id,
                manifest.processor.version,
                relative_path,
                image_sha256,
                now_text,
                manifest_json,
            ],
        ),
    )?;
    Ok(())
}

pub(crate) fn previews_timed(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        let parsed: PreviewsTimedParams = crate::process::params::deserialize(values)?;
        if parsed.asset_id.is_empty() {
            return Err(
                crate::process::params::invalid_params("asset_id must not be empty")
                    .with_detail("field", "asset_id")
                    .with_detail("reason", "invalid_value"),
            );
        }
        if let Some(version_id) = &parsed.version_id
            && version_id.is_empty()
        {
            return Err(
                crate::process::params::invalid_params("version_id must not be empty")
                    .with_detail("field", "version_id")
                    .with_detail("reason", "invalid_value"),
            );
        }
        let kind = validate_timed_preview_kind(parsed.kind.unwrap_or(PreviewKind::Filmstrip))?;
        let background = parsed.background.unwrap_or(PreviewBackground::Checkerboard);
        let spec = TimedSamplingSpec {
            track_id: parsed.track_id.clone(),
            start_ms: parsed.start_ms,
            end_ms: parsed.end_ms,
            sample_rate_hz: parsed.sample_rate_hz,
            playback_fps: None,
        };
        let _ = compute_timed_targets(&spec)?;
        let (asset, version) = {
            let conn = state.db.lock();
            let Some(asset) = crate::assets::load_asset(&conn, &parsed.asset_id)? else {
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
            let Some(version) = crate::assets::load_version(&conn, &version_id)? else {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            };
            if version.asset_id != asset.asset_id {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            }
            (asset, version)
        };
        let (manifest, bytes) = build_timed_preview_bytes(
            state,
            &asset.asset_id,
            &version,
            &spec,
            kind,
            parsed.columns,
            background,
        )?;
        let image_sha256 = sha256_hex(&bytes);
        crate::preview::write_preview_cache(state.library.root(), &manifest.preview_id, &bytes)?;
        store_timed_preview_index(state, &manifest, &image_sha256, &now_rfc3339())?;
        let inline = if parsed.inline.unwrap_or(false) {
            Some(InlinePreview {
                preview: manifest.clone(),
                mime: "image/png".to_string(),
                byte_length: bytes.len() as u64,
                image_sha256: image_sha256.clone(),
                data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
            })
        } else {
            None
        };
        let result = PreviewsTimedResult {
            preview: manifest,
            inline,
        };
        serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    let result = result.map_err(|error| {
        if let Some(field) = error
            .details
            .get("field")
            .and_then(Value::as_str)
            .map(str::to_string)
            && let Some(stripped) = field.strip_prefix("timed.")
        {
            error.with_detail("field", stripped.to_string())
        } else {
            error
        }
    });
    (result, false)
}
