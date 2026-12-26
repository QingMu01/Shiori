//! Export manifest v1 construction and verification helpers (contract §8.39,
//! §9.3, §9.4). Pure and independent from worker I/O and database access.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ErrorCode, ExportFormat, ExportManifest, ExportManifestFrame,
    ExportManifestFrameMap, ExportManifestOutput, ExportManifestPlayback, ExportManifestProcessor,
    ExportManifestSequence, ExportManifestSource, ExportManifestSourceFile, ExportMode,
    ExportOutputSourceFile, ExportSelection, ExportSelectionScope, FileRole, FrameStructureMode,
    GridSpec, PreviewBackground, Rect, SequenceView, Size,
};

use crate::assets::VersionRow;
use crate::preview::{PreviewFileInfo, PreviewFilePixels, SelectedFrame};
use crate::process::auth::sha256_hex;

#[derive(Debug, Clone)]
pub struct ComputedFrameInfo {
    pub index: u32,
    pub key: String,
    pub selected: SelectedFrame,
    pub display_size: Size,
    pub source_file_sha256: String,
    pub pixel_sha256: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone)]
pub struct VersionManifestParts {
    pub source_files: Vec<ExportManifestSourceFile>,
    pub frame_map: ExportManifestFrameMap,
    pub sequences: Vec<ExportManifestSequence>,
    pub frames: BTreeMap<String, ComputedFrameInfo>,
    pub ordered_frames: Vec<ComputedFrameInfo>,
}

fn internal(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Internal, message)
}

pub fn default_sequence_name(version: &VersionRow) -> Option<String> {
    if version.sequences.is_empty() {
        return None;
    }
    let stored = version
        .summary
        .default_sequence
        .clone()
        .or_else(|| version.default_sequence.clone());
    if let Some(name) = stored
        && version
            .sequences
            .iter()
            .any(|sequence| sequence.name == name)
    {
        return Some(name);
    }
    version
        .sequences
        .iter()
        .find(|sequence| sequence.name == "default")
        .or_else(|| version.sequences.first())
        .map(|sequence| sequence.name.clone())
}

/// Builds the full immutable version structure for an export manifest item.
pub fn compute_version_parts(
    version: &VersionRow,
    files: &[PreviewFilePixels],
) -> Result<VersionManifestParts, ApiError> {
    let find_file = |role: FileRole, ordinal: u32| -> Result<&PreviewFilePixels, ApiError> {
        files
            .iter()
            .find(|file| file.info.role == role && file.info.ordinal == ordinal)
            .ok_or_else(|| internal("version references a missing source file"))
    };

    let package_mode = is_package_version(version);
    let source_files = version
        .file_refs
        .iter()
        .map(|file_ref| {
            let facts = crate::preview::file_ref_facts(version, file_ref);
            let (fallback_width, fallback_height) = if facts.is_none() {
                let file = find_file(file_ref.role, file_ref.ordinal)?;
                (file.info.width, file.info.height)
            } else {
                (0, 0)
            };
            Ok(ExportManifestSourceFile {
                role: file_ref.role,
                ordinal: file_ref.ordinal,
                name: file_ref.name.clone(),
                mime: file_ref.mime.clone(),
                blob_sha256: file_ref.blob_sha256.clone(),
                size_bytes: file_ref.size_bytes,
                source_width: facts
                    .map(|facts| facts.source_width)
                    .unwrap_or(fallback_width),
                source_height: facts
                    .map(|facts| facts.source_height)
                    .unwrap_or(fallback_height),
                relative_path: if package_mode {
                    Some(
                        file_ref
                            .relative_path
                            .clone()
                            .unwrap_or_else(|| file_ref.name.clone()),
                    )
                } else {
                    None
                },
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;

    let mut ordered_views: Vec<&shiori_api::FrameView> = version.frame_map.frames.iter().collect();
    ordered_views.sort_by_key(|frame| frame.index);

    let mut ordered_frames = Vec::with_capacity(ordered_views.len());
    let mut frames_by_key = BTreeMap::new();
    for frame in ordered_views {
        let file = find_file(frame.source_file, frame.source_file_ordinal)?;
        let selected = SelectedFrame::from_frame(frame, None);
        let display_size = selected.display_size();
        let canvas = crate::preview::render_frame_canvas(file, &selected)?;
        let pixel_sha256 = sha256_hex(&canvas);
        let fingerprint = crate::preview::frame_fingerprint(
            &file.info.blob_sha256,
            &version.version_id,
            &selected,
            None,
        );
        let info = ComputedFrameInfo {
            index: frame.index,
            key: frame.key.clone(),
            selected,
            display_size,
            source_file_sha256: file.info.blob_sha256.clone(),
            pixel_sha256,
            fingerprint,
        };
        frames_by_key.insert(info.key.clone(), info.clone());
        ordered_frames.push(info);
    }

    let manifest_frames: Vec<ExportManifestFrame> = ordered_frames
        .iter()
        .map(|info| {
            let frame = &info.selected;
            ExportManifestFrame {
                key: info.key.clone(),
                index: info.index,
                source_file: frame.source_file,
                source_file_ordinal: frame.source_file_ordinal,
                source_rect: frame.source_rect,
                display_size: info.display_size,
                empty: frame.empty,
                rotated: frame.rotated.filter(|value| *value),
                trim: frame.trim,
                source_size: frame.source_size,
                pivot: frame.pivot,
                pixel_sha256: info.pixel_sha256.clone(),
                fingerprint: info.fingerprint.clone(),
            }
        })
        .collect();

    let frame_map = ExportManifestFrameMap {
        mode: version.frame_map.mode,
        grid: match version.frame_map.mode {
            FrameStructureMode::Grid => Some(
                version
                    .frame_map
                    .grid
                    .clone()
                    .ok_or_else(|| internal("grid frame map is missing its grid spec"))?,
            ),
            _ => None,
        },
        frames: manifest_frames,
    };

    let sequences = version
        .sequences
        .iter()
        .map(|sequence| {
            let context = crate::preview::SequenceContext::from(sequence);
            let playback = sequence
                .frames
                .iter()
                .enumerate()
                .map(|(position, key)| {
                    let info = frames_by_key
                        .get(key)
                        .ok_or_else(|| internal("sequence references an unknown frame key"))?;
                    let time_ms = crate::preview::playback_time_ms(sequence, position)
                        .ok_or_else(|| internal("sequence has no timing"))?;
                    let duration_ms = crate::preview::playback_duration_ms(sequence, position)
                        .ok_or_else(|| internal("sequence has no timing"))?;
                    let fingerprint = crate::preview::frame_fingerprint(
                        &info.source_file_sha256,
                        &version.version_id,
                        &info.selected,
                        Some(&context),
                    );
                    Ok(ExportManifestPlayback {
                        position: position as u32,
                        frame_key: key.clone(),
                        frame_index: info.index,
                        empty: info.selected.empty,
                        time_ms,
                        duration_ms,
                        fingerprint,
                    })
                })
                .collect::<Result<Vec<_>, ApiError>>()?;
            Ok(ExportManifestSequence {
                name: sequence.name.clone(),
                frames: sequence.frames.clone(),
                fps: sequence.fps,
                frame_durations_ms: sequence.frame_durations_ms.clone(),
                loop_play: sequence.loop_play,
                pivot: sequence.pivot,
                playback,
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;

    Ok(VersionManifestParts {
        source_files,
        frame_map,
        sequences,
        frames: frames_by_key,
        ordered_frames,
    })
}

pub fn manifest_source(
    asset_id: &str,
    version: &VersionRow,
    asset_class: AssetClass,
) -> ExportManifestSource {
    ExportManifestSource {
        asset_id: asset_id.to_string(),
        version_id: version.version_id.clone(),
        version_number: version.version_number,
        asset_class,
        default_sequence: default_sequence_name(version),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedExportSelection {
    Sequence { sequence: String },
    All,
    Frames { frame_keys: Vec<String> },
}

impl ResolvedExportSelection {
    pub fn normalized_json(&self) -> Value {
        match self {
            ResolvedExportSelection::Sequence { sequence } => {
                json!({ "scope": "sequence", "sequence": sequence })
            }
            ResolvedExportSelection::All => json!({ "scope": "all" }),
            ResolvedExportSelection::Frames { frame_keys } => {
                json!({ "scope": "frames", "frame_keys": frame_keys })
            }
        }
    }

    pub fn manifest_params(&self) -> Value {
        let selection = self.normalized_json();
        json!({
            "format": ExportFormat::Png.as_str(),
            "mode": ExportMode::Frames.as_str(),
            "selection": selection,
        })
    }

    pub fn from_stored_json(value: &Value) -> Result<Self, ApiError> {
        let scope = value
            .get("scope")
            .and_then(Value::as_str)
            .ok_or_else(|| internal("stored export selection is missing scope"))?;
        match scope {
            "sequence" => {
                let sequence = value
                    .get("sequence")
                    .and_then(Value::as_str)
                    .ok_or_else(|| internal("stored export selection is missing sequence"))?;
                Ok(ResolvedExportSelection::Sequence {
                    sequence: sequence.to_string(),
                })
            }
            "all" => Ok(ResolvedExportSelection::All),
            "frames" => {
                let frame_keys = value
                    .get("frame_keys")
                    .and_then(Value::as_array)
                    .ok_or_else(|| internal("stored export selection is missing frame_keys"))?
                    .iter()
                    .map(|item| {
                        item.as_str()
                            .map(str::to_string)
                            .ok_or_else(|| internal("stored export frame key is not a string"))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(ResolvedExportSelection::Frames { frame_keys })
            }
            other => Err(internal(format!(
                "unknown stored export selection scope {other}"
            ))),
        }
    }
}

fn selection_error(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

/// Resolves and validates `spec.selection` for one item (contract §8.39).
pub fn resolve_export_selection(
    mode: ExportMode,
    selection: Option<&ExportSelection>,
    version: &VersionRow,
) -> Result<Option<ResolvedExportSelection>, ApiError> {
    if mode == ExportMode::SourceFiles {
        if selection.is_some() {
            return Err(selection_error(
                "selection is not allowed for source_files mode",
                "spec.selection",
                "not_allowed_for_mode",
            ));
        }
        return Ok(None);
    }
    let scope = match selection.and_then(|selection| selection.scope) {
        Some(scope) => scope,
        None if version.sequences.is_empty() => ExportSelectionScope::All,
        None => ExportSelectionScope::Sequence,
    };
    match scope {
        ExportSelectionScope::Sequence => {
            if let Some(selection) = selection
                && selection.frame_keys.is_some()
            {
                return Err(selection_error(
                    "frame_keys is not allowed for sequence selection",
                    "spec.selection.frame_keys",
                    "field_not_allowed",
                ));
            }
            if version.sequences.is_empty() {
                return Err(selection_error(
                    "version has no sequences",
                    "spec.selection.scope",
                    "sequence_not_available",
                ));
            }
            let sequence_name = selection
                .and_then(|selection| selection.sequence.clone())
                .unwrap_or_else(|| {
                    version
                        .sequences
                        .iter()
                        .find(|sequence| {
                            version
                                .default_sequence
                                .as_deref()
                                .is_some_and(|name| sequence.name == name)
                        })
                        .or_else(|| {
                            version
                                .sequences
                                .iter()
                                .find(|sequence| sequence.name == "default")
                        })
                        .or_else(|| version.sequences.first())
                        .map(|sequence| sequence.name.clone())
                        .unwrap_or_default()
                });
            let Some(sequence) = version
                .sequences
                .iter()
                .find(|sequence| sequence.name == sequence_name)
            else {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found")
                    .with_detail("reason", "sequence_not_found"));
            };
            let unique_count = unique_sequence_keys(sequence).len();
            if unique_count > shiori_api::MAX_EXPORT_FRAMES_PER_ITEM {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "selection exceeds maximum frame count",
                )
                .with_detail("field", "spec.selection.sequence")
                .with_detail("reason", "item_frame_limit_exceeded")
                .with_detail("max_frames", shiori_api::MAX_EXPORT_FRAMES_PER_ITEM));
            }
            Ok(Some(ResolvedExportSelection::Sequence {
                sequence: sequence.name.clone(),
            }))
        }
        ExportSelectionScope::All => {
            if let Some(selection) = selection {
                if selection.sequence.is_some() {
                    return Err(selection_error(
                        "sequence is not allowed for all selection",
                        "spec.selection.sequence",
                        "field_not_allowed",
                    ));
                }
                if selection.frame_keys.is_some() {
                    return Err(selection_error(
                        "frame_keys is not allowed for all selection",
                        "spec.selection.frame_keys",
                        "field_not_allowed",
                    ));
                }
            }
            if version.frame_map.frames.len() > shiori_api::MAX_EXPORT_FRAMES_PER_ITEM {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "selection exceeds maximum frame count",
                )
                .with_detail("field", "spec.selection.scope")
                .with_detail("reason", "item_frame_limit_exceeded")
                .with_detail("max_frames", shiori_api::MAX_EXPORT_FRAMES_PER_ITEM));
            }
            Ok(Some(ResolvedExportSelection::All))
        }
        ExportSelectionScope::Frames => {
            if let Some(selection) = selection
                && selection.sequence.is_some()
            {
                return Err(selection_error(
                    "sequence is not allowed for frames selection",
                    "spec.selection.sequence",
                    "field_not_allowed",
                ));
            }
            let keys = selection.and_then(|selection| selection.frame_keys.as_ref());
            let Some(keys) = keys else {
                return Err(selection_error(
                    "frame_keys is required for frames selection",
                    "spec.selection.frame_keys",
                    "empty_frame_keys",
                ));
            };
            if keys.is_empty() {
                return Err(selection_error(
                    "frame_keys must not be empty",
                    "spec.selection.frame_keys",
                    "empty_frame_keys",
                ));
            }
            if keys.len() > shiori_api::MAX_EXPORT_FRAMES_PER_ITEM {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "selection exceeds maximum frame count",
                )
                .with_detail("field", "spec.selection.frame_keys")
                .with_detail("reason", "item_frame_limit_exceeded")
                .with_detail("max_frames", shiori_api::MAX_EXPORT_FRAMES_PER_ITEM));
            }
            let mut seen = std::collections::BTreeSet::new();
            for key in keys {
                if key.is_empty() || key.chars().count() > 128 {
                    return Err(selection_error(
                        "frame key must be 1 to 128 characters",
                        "spec.selection.frame_keys",
                        "invalid_value",
                    )
                    .with_detail("frame_key", key.as_str()));
                }
                if !seen.insert(key.clone()) {
                    return Err(selection_error(
                        "frame_keys must not contain duplicates",
                        "spec.selection.frame_keys",
                        "duplicate_frame_key",
                    )
                    .with_detail("frame_key", key.as_str()));
                }
                if !version
                    .frame_map
                    .frames
                    .iter()
                    .any(|frame| &frame.key == key)
                {
                    return Err(selection_error(
                        "frame key does not exist in the version",
                        "spec.selection.frame_keys",
                        "unknown_frame_key",
                    )
                    .with_detail("frame_key", key.as_str()));
                }
            }
            Ok(Some(ResolvedExportSelection::Frames {
                frame_keys: keys.clone(),
            }))
        }
        ExportSelectionScope::Timed => Err(selection_error(
            "timed selection is only supported for timed export mode",
            "spec.selection.scope",
            "invalid_value",
        )),
    }
}

fn unique_sequence_keys(sequence: &SequenceView) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    sequence
        .frames
        .iter()
        .filter(|key| seen.insert((*key).clone()))
        .cloned()
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedOutputFrame {
    pub frame_key: String,
    pub sequence: Option<String>,
    pub position: Option<u32>,
}

/// Returns the unique selected frames in output order (first occurrence).
pub fn selected_output_frames(
    selection: &ResolvedExportSelection,
    version: &VersionRow,
) -> Result<Vec<SelectedOutputFrame>, ApiError> {
    match selection {
        ResolvedExportSelection::Sequence { sequence } => {
            let sequence = version
                .sequences
                .iter()
                .find(|candidate| &candidate.name == sequence)
                .ok_or_else(|| internal("selected sequence disappeared"))?;
            let mut first_positions = BTreeMap::new();
            for (position, key) in sequence.frames.iter().enumerate() {
                first_positions
                    .entry(key.clone())
                    .or_insert(position as u32);
            }
            let mut seen = std::collections::BTreeSet::new();
            let mut frames = Vec::new();
            for key in &sequence.frames {
                if !seen.insert(key.clone()) {
                    continue;
                }
                if !version
                    .frame_map
                    .frames
                    .iter()
                    .any(|frame| &frame.key == key)
                {
                    return Err(internal("sequence references an unknown frame key"));
                }
                frames.push(SelectedOutputFrame {
                    frame_key: key.clone(),
                    sequence: Some(sequence.name.clone()),
                    position: first_positions.get(key).copied(),
                });
            }
            Ok(frames)
        }
        ResolvedExportSelection::All => {
            let mut ordered: Vec<&shiori_api::FrameView> =
                version.frame_map.frames.iter().collect();
            ordered.sort_by_key(|frame| frame.index);
            Ok(ordered
                .into_iter()
                .map(|frame| SelectedOutputFrame {
                    frame_key: frame.key.clone(),
                    sequence: None,
                    position: None,
                })
                .collect())
        }
        ResolvedExportSelection::Frames { frame_keys } => {
            for key in frame_keys {
                if !version
                    .frame_map
                    .frames
                    .iter()
                    .any(|frame| &frame.key == key)
                {
                    return Err(internal("selected frame key disappeared"));
                }
            }
            Ok(frame_keys
                .iter()
                .map(|key| SelectedOutputFrame {
                    frame_key: key.clone(),
                    sequence: None,
                    position: None,
                })
                .collect())
        }
    }
}

fn decimal_digits(value: u32) -> usize {
    if value == 0 {
        1
    } else {
        value.ilog10() as usize + 1
    }
}

/// Output path for one unique frame in `frames` mode (contract §8.39).
pub fn frame_output_path(item_index: u32, output_index: u32, output_count: u32) -> String {
    let width = decimal_digits(output_count.saturating_sub(1)).max(2);
    format!(
        "items/{item_index:04}/frames/f{:0width$}.png",
        output_index,
        width = width
    )
}

/// Output path for one sampled frame in `timed_frames` mode.
pub fn timed_output_path(item_index: u32, output_index: u32) -> String {
    format!("items/{item_index:04}/timed/frame-{output_index:04}.png")
}

/// Output path for one source file in `source_files` mode.
pub fn source_output_path(item_index: u32, file_ref_index: u32) -> String {
    format!("items/{item_index:04}/source/file-{file_ref_index:04}.png")
}

/// True when the version is a non-PNG package or carries multiple files with
/// non-image roles; package exports copy files preserving relative paths.
pub fn is_package_version(version: &VersionRow) -> bool {
    version
        .file_refs
        .iter()
        .any(|file_ref| file_ref.mime != "image/png")
}

/// Relative output path for a package (`source_files`) export: preserves the
/// package-relative path under `items/<index>/source/`.
pub fn package_output_path(item_index: u32, relative_path: &str) -> Result<String, ApiError> {
    let normalized = crate::content::normalize_reference(relative_path).ok_or_else(|| {
        ApiError::new(
            ErrorCode::Internal,
            "invalid package relative path for export",
        )
    })?;
    if normalized
        .split('/')
        .any(|segment| segment == ".." || segment.is_empty())
    {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "invalid package relative path for export",
        ));
    }
    Ok(format!("items/{item_index:04}/source/{normalized}"))
}

pub fn package_processor(params: Value) -> ExportManifestProcessor {
    ExportManifestProcessor {
        id: "shiori-export-package".to_string(),
        version: "1".to_string(),
        params,
        tools: None,
    }
}

pub fn processor_ref() -> shiori_api::ProcessorRef {
    shiori_api::ProcessorRef {
        id: shiori_api::EXPORT_PROCESSOR_ID.to_string(),
        version: shiori_api::EXPORT_PROCESSOR_VERSION.to_string(),
    }
}

pub fn frame_processor(params: Value) -> ExportManifestProcessor {
    ExportManifestProcessor {
        id: shiori_api::EXPORT_PROCESSOR_ID.to_string(),
        version: shiori_api::EXPORT_PROCESSOR_VERSION.to_string(),
        params,
        tools: None,
    }
}

pub fn source_output_entry(
    index: u32,
    path: String,
    size_bytes: u64,
    sha256: String,
    source_file: ExportOutputSourceFile,
) -> ExportManifestOutput {
    ExportManifestOutput {
        index,
        path,
        mime: "image/png".to_string(),
        size_bytes,
        sha256,
        source_file: Some(source_file),
        frame_key: None,
        sequence: None,
        position: None,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn frame_output_entry(
    index: u32,
    path: String,
    size_bytes: u64,
    sha256: String,
    source_file: ExportOutputSourceFile,
    frame_key: String,
    sequence: Option<String>,
    position: Option<u32>,
) -> ExportManifestOutput {
    ExportManifestOutput {
        index,
        path,
        mime: "image/png".to_string(),
        size_bytes,
        sha256,
        source_file: Some(source_file),
        frame_key: Some(frame_key),
        sequence,
        position,
    }
}

/// Verifies that `bytes` contains only IHDR/IDAT/IEND chunks (no ancillary
/// chunks) and ends with IEND.
pub fn verify_png_no_ancillary(bytes: &[u8]) -> Result<(), &'static str> {
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < 8 || bytes[..8] != SIGNATURE {
        return Err("invalid png chunks");
    }
    let mut offset = 8usize;
    let mut saw_ihdr = false;
    let mut saw_iend = false;
    while offset < bytes.len() {
        if offset + 8 > bytes.len() {
            return Err("invalid png chunks");
        }
        let length = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let chunk_type = &bytes[offset + 4..offset + 8];
        let data_start = offset + 8;
        let data_end = data_start.checked_add(length).ok_or("invalid png chunks")?;
        if data_end + 4 > bytes.len() {
            return Err("invalid png chunks");
        }
        let chunk_name = std::str::from_utf8(chunk_type).map_err(|_| "invalid png chunks")?;
        let allowed = match chunk_name {
            "IHDR" => {
                saw_ihdr = true;
                true
            }
            "IDAT" => true,
            "IEND" => {
                saw_iend = true;
                length == 0
            }
            _ => false,
        };
        if !allowed {
            return Err("invalid png chunks");
        }
        offset = data_end + 4;
        if saw_iend {
            break;
        }
    }
    if saw_iend && offset == bytes.len() && saw_ihdr {
        Ok(())
    } else {
        Err("invalid png chunks")
    }
}

pub fn canonical_manifest_bytes(
    manifest: &ExportManifest,
) -> Result<(Vec<u8>, String, u64), ApiError> {
    let value = serde_json::to_value(manifest)
        .map_err(|error| crate::storage::db::internal_error("manifest encode", error))?;
    let bytes = crate::storage::canonical_json::canonical_json_bytes(&value)?;
    let sha256 = sha256_hex(&bytes);
    let size = bytes.len() as u64;
    Ok((bytes, sha256, size))
}

// Keep the preview helper imports used by downstream callers honest.
#[allow(dead_code)]
fn _unused(_: PreviewFileInfo, _: PreviewBackground, _: Rect, _: GridSpec) {}
