//! FrameMap and Sequence normalization shared by import planning and
//! `assets.replace_content`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use shiori_api::{
    ApiError, AssetClass, ErrorCode, FileRole, FrameMapView, FrameOrder, FrameSpec,
    FrameStructureMode, FrameStructureSpec, FrameStructureSummary, FrameView, GridSpec,
    ImportWarning, Rect, SequenceSpec, SequenceView,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceFileInfo {
    pub role: FileRole,
    pub ordinal: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone)]
pub struct NormalizedFrameStructure {
    pub asset_class: AssetClass,
    pub frame_map: FrameMapView,
    pub sequences: Vec<SequenceView>,
    pub default_sequence: Option<String>,
    pub summary: FrameStructureSummary,
    pub warnings: Vec<ImportWarning>,
}

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn role_str(role: FileRole) -> &'static str {
    match role {
        FileRole::Primary => "primary",
        FileRole::Attachment => "attachment",
        FileRole::AtlasMetadata => "atlas_metadata",
        FileRole::Texture => "texture",
        FileRole::Skeleton => "skeleton",
        FileRole::Other => "other",
        FileRole::Manifest => "manifest",
        FileRole::Subtitle => "subtitle",
        FileRole::Model => "model",
        FileRole::Material => "material",
        FileRole::Animation => "animation",
        FileRole::Motion => "motion",
        FileRole::Expression => "expression",
    }
}

fn mode_str(mode: FrameStructureMode) -> &'static str {
    match mode {
        FrameStructureMode::Single => "single",
        FrameStructureMode::Grid => "grid",
        FrameStructureMode::Explicit => "explicit",
        FrameStructureMode::Files => "files",
        FrameStructureMode::None => "none",
    }
}

/// Rebuilds a `FrameStructureSpec` from a normalized FrameMap and Sequence
/// list so `assets.replace_content` can validate and reuse an existing
/// structure against replacement files unchanged.
pub fn frame_structure_from_normalized(
    frame_map: &FrameMapView,
    sequences: &[SequenceView],
) -> Result<FrameStructureSpec, ApiError> {
    let sequence_specs = || -> Vec<SequenceSpec> {
        sequences
            .iter()
            .map(|sequence| SequenceSpec {
                name: sequence.name.clone(),
                frames: sequence.frames.clone(),
                fps: sequence.fps,
                frame_durations_ms: sequence.frame_durations_ms.clone(),
                loop_play: sequence.loop_play,
                pivot: sequence.pivot,
            })
            .collect()
    };
    match frame_map.mode {
        FrameStructureMode::Single => Ok(FrameStructureSpec {
            mode: FrameStructureMode::Single,
            grid: None,
            empty_keys: None,
            frames: None,
            sequences: None,
        }),
        FrameStructureMode::Grid => {
            let Some(grid) = frame_map.grid.clone() else {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "stored grid frame map is missing its grid description",
                ));
            };
            let empty_keys: Vec<String> = frame_map
                .frames
                .iter()
                .filter(|frame| frame.empty)
                .map(|frame| frame.key.clone())
                .collect();
            Ok(FrameStructureSpec {
                mode: FrameStructureMode::Grid,
                grid: Some(grid),
                empty_keys: if empty_keys.is_empty() {
                    None
                } else {
                    Some(empty_keys)
                },
                frames: None,
                sequences: if sequences.is_empty() {
                    None
                } else {
                    Some(sequence_specs())
                },
            })
        }
        FrameStructureMode::None => Ok(FrameStructureSpec {
            mode: FrameStructureMode::None,
            grid: None,
            empty_keys: None,
            frames: None,
            sequences: None,
        }),
        FrameStructureMode::Explicit | FrameStructureMode::Files => Ok(FrameStructureSpec {
            mode: frame_map.mode,
            grid: None,
            empty_keys: None,
            frames: Some(
                frame_map
                    .frames
                    .iter()
                    .map(|frame| FrameSpec {
                        key: frame.key.clone(),
                        source_file: Some(frame.source_file),
                        source_file_ordinal: if frame.source_file_ordinal == 0 {
                            None
                        } else {
                            Some(frame.source_file_ordinal)
                        },
                        rect: Some(frame.rect),
                        rotated: frame.rotated,
                        trim: frame.trim,
                        source_size: frame.source_size,
                        pivot: frame.pivot,
                        empty: frame.empty.then_some(true),
                    })
                    .collect(),
            ),
            sequences: Some(sequence_specs()),
        }),
    }
}

/// Builds an immutable FrameMap and Sequence list from a manifest frame
/// structure specification and the primary source dimensions.
pub fn normalize_frame_structure(
    spec: &FrameStructureSpec,
    source_width: u32,
    source_height: u32,
) -> Result<NormalizedFrameStructure, ApiError> {
    normalize_frame_structure_with_files(
        spec,
        &[SourceFileInfo {
            role: FileRole::Primary,
            ordinal: 0,
            width: source_width,
            height: source_height,
        }],
    )
}

/// Builds an immutable FrameMap and Sequence list from a manifest frame
/// structure specification and all version file dimensions.
pub fn normalize_frame_structure_with_files(
    spec: &FrameStructureSpec,
    files: &[SourceFileInfo],
) -> Result<NormalizedFrameStructure, ApiError> {
    match spec.mode {
        FrameStructureMode::Single => {
            let primary = primary_size(files)?;
            normalize_single(spec, primary.0, primary.1)
        }
        FrameStructureMode::Grid => {
            let primary = primary_size(files)?;
            normalize_grid(spec, primary.0, primary.1)
        }
        FrameStructureMode::Explicit => normalize_explicit_or_files(spec, files, false),
        FrameStructureMode::Files => normalize_explicit_or_files(spec, files, true),
        FrameStructureMode::None => Err(invalid(
            "frame structure mode none is not applicable to frame content",
            "frame_structure.mode",
            "frame_structure_not_applicable",
        )),
    }
}

/// Empty FrameMap/Sequence structure for non-frame asset classes.
pub fn empty_non_frame_structure(
    mode: FrameStructureMode,
) -> (
    FrameMapView,
    Vec<SequenceView>,
    Option<String>,
    FrameStructureSummary,
) {
    let frame_map = FrameMapView {
        mode,
        grid: None,
        frames: Vec::new(),
    };
    let summary = summarize(&frame_map, &[], None);
    (frame_map, Vec::new(), None, summary)
}

fn primary_size(files: &[SourceFileInfo]) -> Result<(u32, u32), ApiError> {
    files
        .iter()
        .find(|file| file.role == FileRole::Primary)
        .map(|file| (file.width, file.height))
        .ok_or_else(|| {
            ApiError::new(ErrorCode::InvalidRequest, "primary source file is missing")
                .with_detail("field", "source")
                .with_detail("reason", "missing_primary_file")
        })
}

fn normalize_single(
    spec: &FrameStructureSpec,
    source_width: u32,
    source_height: u32,
) -> Result<NormalizedFrameStructure, ApiError> {
    if spec.grid.is_some() {
        return Err(invalid(
            "single mode must not include grid",
            "grid",
            "not_allowed_in_single",
        ));
    }
    if spec.empty_keys.is_some() {
        return Err(invalid(
            "single mode must not include empty_keys",
            "empty_keys",
            "not_allowed_in_single",
        ));
    }
    if spec.frames.is_some() {
        return Err(invalid(
            "single mode must not include frames",
            "frames",
            "not_allowed_in_single",
        ));
    }
    if spec.sequences.is_some() {
        return Err(invalid(
            "single mode must not include sequences",
            "sequences",
            "not_allowed_in_single",
        ));
    }
    let frame = FrameView {
        key: "f00".to_string(),
        index: 0,
        source_file: FileRole::Primary,
        source_file_ordinal: 0,
        rect: Rect {
            x: 0,
            y: 0,
            width: source_width,
            height: source_height,
        },
        empty: false,
        rotated: None,
        trim: None,
        source_size: None,
        pivot: None,
    };
    Ok(NormalizedFrameStructure {
        asset_class: AssetClass::StaticImage,
        frame_map: FrameMapView {
            mode: FrameStructureMode::Single,
            grid: None,
            frames: vec![frame],
        },
        sequences: Vec::new(),
        default_sequence: None,
        summary: FrameStructureSummary {
            mode: FrameStructureMode::Single,
            slot_count: 1,
            empty_slot_count: 0,
            cell_width: Some(source_width),
            cell_height: Some(source_height),
            playback_frame_count: None,
            fps: None,
            frame_durations_ms: None,
            total_duration_ms: None,
            loop_play: None,
            default_sequence: None,
        },
        warnings: Vec::new(),
    })
}

fn normalize_grid(
    spec: &FrameStructureSpec,
    source_width: u32,
    source_height: u32,
) -> Result<NormalizedFrameStructure, ApiError> {
    if spec.frames.is_some() {
        return Err(invalid(
            "grid mode must not include frames",
            "frames",
            "not_allowed_in_grid",
        ));
    }
    let Some(grid) = &spec.grid else {
        return Err(invalid(
            "grid mode requires a grid object",
            "grid",
            "missing_field",
        ));
    };
    validate_grid(grid)?;

    let columns = grid.columns as u64;
    let rows = grid.rows as u64;
    let slot_count = columns
        .checked_mul(rows)
        .ok_or_else(|| invalid("grid slot count overflows", "grid", "out_of_range"))?;
    if slot_count == 0 {
        return Err(invalid(
            "grid must contain at least one slot",
            "grid",
            "out_of_range",
        ));
    }
    // Keep memory bounded for adversarial manifests: a valid image cannot
    // practically carry more than the pixel budget in 1x1 cells.
    if slot_count > MAX_GRID_SLOTS {
        return Err(invalid(
            "grid slot count is too large",
            "grid",
            "out_of_range",
        ));
    }

    let key_width = frame_key_width(slot_count);
    let origin_x = grid.origin[0] as i64;
    let origin_y = grid.origin[1] as i64;
    let cell_w = grid.cell[0] as i64;
    let cell_h = grid.cell[1] as i64;
    let gap_x = grid.gap[0] as i64;
    let gap_y = grid.gap[1] as i64;
    let step_x = cell_w + gap_x;
    let step_y = cell_h + gap_y;

    let mut frames = Vec::with_capacity(slot_count as usize);
    for index in 0..slot_count {
        let (column, row) = match grid.order {
            FrameOrder::RowMajor => ((index % columns) as i64, (index / columns) as i64),
            FrameOrder::ColumnMajor => ((index / rows) as i64, (index % rows) as i64),
        };
        let x = origin_x + column * step_x;
        let y = origin_y + row * step_y;
        let frame_key = format!("f{index:0width$}", width = key_width);
        let out_of_bounds = x < 0
            || y < 0
            || (x + cell_w) as u64 > source_width as u64
            || (y + cell_h) as u64 > source_height as u64;
        if out_of_bounds {
            let rect = serde_json::json!({
                "x": x,
                "y": y,
                "width": cell_w,
                "height": cell_h,
            });
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                format!("grid slot {frame_key} is outside source bounds"),
            )
            .with_detail("reason", "grid_out_of_bounds")
            .with_detail("slot_index", index)
            .with_detail("source_file_ordinal", 0)
            .with_detail("frame_key", frame_key)
            .with_detail("column", column as u64)
            .with_detail("row", row as u64)
            .with_detail("rect", rect)
            .with_detail("source_width", source_width)
            .with_detail("source_height", source_height));
        }
        frames.push(FrameView {
            key: frame_key,
            index: index as u32,
            source_file: FileRole::Primary,
            source_file_ordinal: 0,
            rect: Rect {
                x: x as u32,
                y: y as u32,
                width: grid.cell[0],
                height: grid.cell[1],
            },
            empty: false,
            rotated: None,
            trim: None,
            source_size: None,
            pivot: None,
        });
    }

    let mut warnings = Vec::new();
    let extent_x = origin_x + columns as i64 * cell_w + (columns as i64 - 1) * gap_x;
    let extent_y = origin_y + rows as i64 * cell_h + (rows as i64 - 1) * gap_y;
    if extent_x < source_width as i64 || extent_y < source_height as i64 {
        let mut details = BTreeMap::new();
        details.insert(
            "right_margin".to_string(),
            serde_json::json!((source_width as i64 - extent_x).max(0)),
        );
        details.insert(
            "bottom_margin".to_string(),
            serde_json::json!((source_height as i64 - extent_y).max(0)),
        );
        let mut warning = ImportWarning::new(
            "grid_margin_unused",
            "grid does not cover the full source image; remaining margin is ignored",
        );
        warning.details = details;
        warnings.push(warning);
    }

    let key_to_index: HashMap<String, usize> = frames
        .iter()
        .enumerate()
        .map(|(index, frame)| (frame.key.clone(), index))
        .collect();

    // Validate and mark confirmed empty slots.
    let mut empty_keys = BTreeSet::new();
    if let Some(keys) = &spec.empty_keys {
        let mut seen = BTreeSet::new();
        for key in keys {
            if !key_to_index.contains_key(key.as_str()) {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    format!("unknown empty frame key `{key}`"),
                )
                .with_detail("reason", "unknown_frame_key")
                .with_detail("frame_key", key.clone()));
            }
            if !seen.insert(key.clone()) {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    format!("duplicate empty frame key `{key}`"),
                )
                .with_detail("reason", "duplicate_empty_key")
                .with_detail("frame_key", key.clone()));
            }
            empty_keys.insert(key.clone());
        }
        for key in &empty_keys {
            if let Some(index) = key_to_index.get(key.as_str()) {
                frames[*index].empty = true;
            }
        }
    }

    let sequence_specs = require_sequences(spec)?;
    let sequences = normalize_sequences(sequence_specs, &key_to_index)?;
    collect_sequence_warnings(&frames, &sequences, &mut warnings);
    let default_name = select_default_sequence(&sequences).name.clone();
    let frame_map = FrameMapView {
        mode: FrameStructureMode::Grid,
        grid: Some(grid.clone()),
        frames,
    };
    let summary = summarize(&frame_map, &sequences, Some(default_name.as_str()));

    Ok(NormalizedFrameStructure {
        asset_class: AssetClass::FrameSequence,
        frame_map,
        sequences,
        default_sequence: Some(default_name),
        summary,
        warnings,
    })
}

const MAX_GRID_SLOTS: u64 = 1_048_576;

fn validate_grid(grid: &GridSpec) -> Result<(), ApiError> {
    if grid.columns == 0 || grid.rows == 0 {
        return Err(invalid(
            "grid columns and rows must be greater than zero",
            "grid",
            "out_of_range",
        ));
    }
    if grid.origin[0] < 0 || grid.origin[1] < 0 {
        return Err(invalid(
            "grid origin must be non-negative",
            "grid",
            "out_of_range",
        ));
    }
    if grid.cell[0] == 0 || grid.cell[1] == 0 {
        return Err(invalid(
            "grid cell dimensions must be greater than zero",
            "grid",
            "out_of_range",
        ));
    }
    Ok(())
}

fn frame_key_width(slot_count: u64) -> usize {
    let last = slot_count.saturating_sub(1);
    let digits = if last == 0 {
        1
    } else {
        let mut value = last;
        let mut digits = 0usize;
        while value > 0 {
            digits += 1;
            value /= 10;
        }
        digits
    };
    digits.max(2)
}

fn normalize_explicit_or_files(
    spec: &FrameStructureSpec,
    files: &[SourceFileInfo],
    is_files_mode: bool,
) -> Result<NormalizedFrameStructure, ApiError> {
    let mode = spec.mode;
    let forbidden_reason = if is_files_mode {
        "not_allowed_in_files"
    } else {
        "not_allowed_in_explicit"
    };
    if spec.grid.is_some() {
        return Err(invalid(
            format!("{} mode must not include grid", mode_str(mode)),
            "grid",
            forbidden_reason,
        ));
    }
    if spec.empty_keys.is_some() {
        return Err(invalid(
            format!("{} mode must not include empty_keys", mode_str(mode)),
            "empty_keys",
            forbidden_reason,
        ));
    }
    let frame_specs = spec.frames.as_deref().ok_or_else(|| {
        invalid(
            format!("{} mode requires frames", mode_str(mode)),
            "frames",
            "missing_field",
        )
    })?;
    if frame_specs.is_empty() {
        return Err(invalid(
            format!("{} mode requires at least one frame", mode_str(mode)),
            "frames",
            "empty_frames",
        ));
    }
    let mut file_sizes: HashMap<(FileRole, u32), (u32, u32)> = HashMap::new();
    for file in files {
        file_sizes.insert((file.role, file.ordinal), (file.width, file.height));
    }

    let mut frames = Vec::with_capacity(frame_specs.len());
    let mut keys = BTreeSet::new();
    for (slot_index, frame_spec) in frame_specs.iter().enumerate() {
        let slot_index_u64 = slot_index as u64;
        let source_file_ordinal = frame_spec.source_file_ordinal.unwrap_or(0);
        if frame_spec.key.trim().is_empty() {
            return Err(
                invalid("frame key must not be empty", "key", "empty_frame_key")
                    .with_detail("slot_index", slot_index_u64)
                    .with_detail("source_file_ordinal", source_file_ordinal),
            );
        }
        if !keys.insert(frame_spec.key.clone()) {
            return Err(invalid(
                format!("duplicate frame key `{}`", frame_spec.key),
                "key",
                "duplicate_frame_key",
            )
            .with_detail("slot_index", slot_index_u64)
            .with_detail("frame_key", frame_spec.key.clone())
            .with_detail("source_file_ordinal", source_file_ordinal));
        }
        let source_file = frame_spec.source_file.unwrap_or(FileRole::Primary);
        let Some(&(file_width, file_height)) = file_sizes.get(&(source_file, source_file_ordinal))
        else {
            return Err(invalid(
                format!(
                    "unknown source file `{}` ordinal {}",
                    role_str(source_file),
                    source_file_ordinal
                ),
                "source_file",
                "unknown_source_file",
            )
            .with_detail("slot_index", slot_index_u64)
            .with_detail("frame_key", frame_spec.key.clone())
            .with_detail("source_file", role_str(source_file))
            .with_detail("source_file_ordinal", source_file_ordinal));
        };
        let rect = match frame_spec.rect {
            Some(rect) => {
                if rect.width == 0 || rect.height == 0 {
                    return Err(invalid(
                        "frame rect width and height must be greater than zero",
                        "rect",
                        "invalid_frame_rect",
                    )
                    .with_detail("slot_index", slot_index_u64)
                    .with_detail("frame_key", frame_spec.key.clone())
                    .with_detail("source_file_ordinal", source_file_ordinal)
                    .with_detail("rect", rect_json(rect)));
                }
                rect
            }
            None if is_files_mode => Rect {
                x: 0,
                y: 0,
                width: file_width,
                height: file_height,
            },
            None => {
                return Err(
                    invalid("explicit frame requires rect", "rect", "missing_frame_rect")
                        .with_detail("slot_index", slot_index_u64)
                        .with_detail("frame_key", frame_spec.key.clone())
                        .with_detail("source_file_ordinal", source_file_ordinal),
                );
            }
        };
        if rect.x as u64 + rect.width as u64 > file_width as u64
            || rect.y as u64 + rect.height as u64 > file_height as u64
        {
            return Err(invalid(
                format!(
                    "frame {} rect is outside source file `{}` bounds",
                    frame_spec.key,
                    role_str(source_file)
                ),
                "rect",
                "frame_out_of_bounds",
            )
            .with_detail("slot_index", slot_index_u64)
            .with_detail("frame_key", frame_spec.key.clone())
            .with_detail("source_file", role_str(source_file))
            .with_detail("source_file_ordinal", source_file_ordinal)
            .with_detail("rect", rect_json(rect))
            .with_detail("source_width", file_width)
            .with_detail("source_height", file_height));
        }
        let rotated = frame_spec.rotated.filter(|value| *value);
        let (content_width, content_height) = if rotated.unwrap_or(false) {
            (rect.height, rect.width)
        } else {
            (rect.width, rect.height)
        };
        if let Some(size) = frame_spec.source_size
            && (size.width == 0 || size.height == 0)
        {
            return Err(invalid(
                "source_size width and height must be greater than zero",
                "source_size",
                "invalid_source_size",
            )
            .with_detail("slot_index", slot_index_u64)
            .with_detail("frame_key", frame_spec.key.clone())
            .with_detail("source_file_ordinal", source_file_ordinal)
            .with_detail(
                "source_size",
                serde_json::json!({"width": size.width, "height": size.height}),
            ));
        }
        let (untrimmed_width, untrimmed_height) = match frame_spec.source_size {
            Some(size) => (size.width, size.height),
            None => (content_width, content_height),
        };
        if let Some(trim) = frame_spec.trim {
            if trim.width == 0 || trim.height == 0 {
                return Err(invalid(
                    "trim width and height must be greater than zero",
                    "trim",
                    "invalid_trim",
                )
                .with_detail("slot_index", slot_index_u64)
                .with_detail("frame_key", frame_spec.key.clone())
                .with_detail("source_file_ordinal", source_file_ordinal)
                .with_detail("trim", rect_json(trim)));
            }
            if trim.width != content_width || trim.height != content_height {
                return Err(invalid(
                    "trim size must match the frame content size",
                    "trim",
                    "trim_size_mismatch",
                )
                .with_detail("slot_index", slot_index_u64)
                .with_detail("frame_key", frame_spec.key.clone())
                .with_detail("source_file_ordinal", source_file_ordinal)
                .with_detail("trim", rect_json(trim))
                .with_detail("content_width", content_width)
                .with_detail("content_height", content_height));
            }
            if trim.x as u64 + trim.width as u64 > untrimmed_width as u64
                || trim.y as u64 + trim.height as u64 > untrimmed_height as u64
            {
                return Err(invalid(
                    "trim rectangle is outside the untrimmed frame",
                    "trim",
                    "trim_out_of_bounds",
                )
                .with_detail("slot_index", slot_index_u64)
                .with_detail("frame_key", frame_spec.key.clone())
                .with_detail("source_file_ordinal", source_file_ordinal)
                .with_detail("trim", rect_json(trim))
                .with_detail("untrimmed_width", untrimmed_width)
                .with_detail("untrimmed_height", untrimmed_height));
            }
        } else if content_width > untrimmed_width || content_height > untrimmed_height {
            return Err(invalid(
                "source_size is smaller than the frame content size",
                "source_size",
                "source_size_too_small",
            )
            .with_detail("slot_index", slot_index_u64)
            .with_detail("frame_key", frame_spec.key.clone())
            .with_detail("source_file_ordinal", source_file_ordinal)
            .with_detail(
                "source_size",
                serde_json::json!({"width": untrimmed_width, "height": untrimmed_height}),
            )
            .with_detail("content_width", content_width)
            .with_detail("content_height", content_height));
        }
        if let Some(pivot) = frame_spec.pivot
            && (pivot.x < 0
                || pivot.y < 0
                || pivot.x as i64 > untrimmed_width as i64
                || pivot.y as i64 > untrimmed_height as i64)
        {
            return Err(invalid(
                "pivot is outside the untrimmed frame",
                "pivot",
                "pivot_out_of_bounds",
            )
            .with_detail("slot_index", slot_index_u64)
            .with_detail("frame_key", frame_spec.key.clone())
            .with_detail("source_file_ordinal", source_file_ordinal)
            .with_detail("pivot", serde_json::json!({"x": pivot.x, "y": pivot.y}))
            .with_detail("untrimmed_width", untrimmed_width)
            .with_detail("untrimmed_height", untrimmed_height));
        }
        frames.push(FrameView {
            key: frame_spec.key.clone(),
            index: slot_index as u32,
            source_file,
            source_file_ordinal,
            rect,
            empty: frame_spec.empty.unwrap_or(false),
            rotated,
            trim: frame_spec.trim,
            source_size: frame_spec.source_size,
            pivot: frame_spec.pivot,
        });
    }

    let key_to_index: HashMap<String, usize> = frames
        .iter()
        .enumerate()
        .map(|(index, frame)| (frame.key.clone(), index))
        .collect();
    let sequence_specs = require_sequences(spec)?;
    let sequences = normalize_sequences(sequence_specs, &key_to_index)?;
    let mut warnings = Vec::new();
    collect_sequence_warnings(&frames, &sequences, &mut warnings);
    let default_name = select_default_sequence(&sequences).name.clone();
    let frame_map = FrameMapView {
        mode,
        grid: None,
        frames,
    };
    let summary = summarize(&frame_map, &sequences, Some(default_name.as_str()));
    Ok(NormalizedFrameStructure {
        asset_class: AssetClass::FrameSequence,
        frame_map,
        sequences,
        default_sequence: Some(default_name),
        summary,
        warnings,
    })
}

fn rect_json(rect: Rect) -> serde_json::Value {
    serde_json::json!({
        "x": rect.x,
        "y": rect.y,
        "width": rect.width,
        "height": rect.height,
    })
}

fn require_sequences(spec: &FrameStructureSpec) -> Result<&[SequenceSpec], ApiError> {
    let sequence_specs = spec.sequences.as_deref().ok_or_else(|| {
        invalid(
            format!(
                "{} mode requires at least one sequence",
                mode_str(spec.mode)
            ),
            "sequences",
            "missing_field",
        )
    })?;
    if sequence_specs.is_empty() {
        return Err(invalid(
            format!(
                "{} mode requires at least one sequence",
                mode_str(spec.mode)
            ),
            "sequences",
            "empty_sequences",
        ));
    }
    Ok(sequence_specs)
}

fn normalize_sequences(
    sequence_specs: &[SequenceSpec],
    key_to_index: &HashMap<String, usize>,
) -> Result<Vec<SequenceView>, ApiError> {
    let mut sequences = Vec::with_capacity(sequence_specs.len());
    let mut sequence_names = BTreeSet::new();
    for (sequence_index, sequence_spec) in sequence_specs.iter().enumerate() {
        let sequence = normalize_sequence(
            sequence_spec,
            sequence_index,
            key_to_index,
            &mut sequence_names,
        )?;
        sequences.push(sequence);
    }
    Ok(sequences)
}

fn normalize_sequence(
    spec: &SequenceSpec,
    sequence_index: usize,
    key_to_index: &HashMap<String, usize>,
    sequence_names: &mut BTreeSet<String>,
) -> Result<SequenceView, ApiError> {
    if spec.name.trim().is_empty() {
        return Err(
            invalid("sequence name must not be empty", "name", "invalid_value")
                .with_detail("sequence_index", sequence_index as u64),
        );
    }
    if !sequence_names.insert(spec.name.clone()) {
        return Err(invalid(
            format!("duplicate sequence name `{}`", spec.name),
            "name",
            "duplicate_sequence_name",
        )
        .with_detail("sequence_index", sequence_index as u64));
    }
    if spec.frames.is_empty() {
        return Err(invalid(
            format!("sequence `{}` must contain at least one frame", spec.name),
            "frames",
            "empty_sequence",
        )
        .with_detail("sequence_index", sequence_index as u64));
    }
    for frame_key in &spec.frames {
        if !key_to_index.contains_key(frame_key.as_str()) {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                format!(
                    "unknown frame key `{frame_key}` in sequence `{}`",
                    spec.name
                ),
            )
            .with_detail("reason", "unknown_frame_key")
            .with_detail("frame_key", frame_key.clone())
            .with_detail("sequence", spec.name.clone())
            .with_detail("sequence_index", sequence_index as u64));
        }
    }
    let (fps, frame_durations_ms) = match (spec.fps, &spec.frame_durations_ms) {
        (Some(_), Some(_)) => {
            return Err(invalid(
                format!(
                    "sequence `{}` must not specify both fps and frame_durations_ms",
                    spec.name
                ),
                "frame_durations_ms",
                "timing_conflict",
            )
            .with_detail("sequence_index", sequence_index as u64));
        }
        (None, None) => {
            return Err(invalid(
                format!(
                    "sequence `{}` requires fps or frame_durations_ms",
                    spec.name
                ),
                "fps",
                "timing_required",
            )
            .with_detail("sequence_index", sequence_index as u64));
        }
        (Some(fps), None) => {
            if !fps.is_finite() || fps <= 0.0 || fps > 1000.0 {
                return Err(invalid(
                    format!(
                        "sequence `{}` fps must be a positive finite number <= 1000",
                        spec.name
                    ),
                    "fps",
                    "invalid_fps",
                )
                .with_detail("sequence_index", sequence_index as u64));
            }
            (Some(fps), None)
        }
        (None, Some(durations)) => {
            if durations.is_empty() || durations.len() != spec.frames.len() {
                return Err(invalid(
                    format!(
                        "sequence `{}` frame_durations_ms must have one entry per playback frame",
                        spec.name
                    ),
                    "frame_durations_ms",
                    "frame_durations_length_mismatch",
                )
                .with_detail("sequence_index", sequence_index as u64)
                .with_detail("expected", spec.frames.len() as u64)
                .with_detail("actual", durations.len() as u64));
            }
            if let Some((position, _)) = durations.iter().enumerate().find(|(_, d)| **d == 0) {
                return Err(invalid(
                    format!(
                        "sequence `{}` frame_durations_ms entries must be greater than zero",
                        spec.name
                    ),
                    "frame_durations_ms",
                    "invalid_frame_duration",
                )
                .with_detail("sequence_index", sequence_index as u64)
                .with_detail("position", position as u64));
            }
            (None, Some(durations.clone()))
        }
    };
    Ok(SequenceView {
        name: spec.name.clone(),
        frames: spec.frames.clone(),
        fps,
        frame_durations_ms,
        loop_play: spec.loop_play,
        pivot: spec.pivot,
    })
}

fn collect_sequence_warnings(
    frames: &[FrameView],
    sequences: &[SequenceView],
    warnings: &mut Vec<ImportWarning>,
) {
    for (sequence_index, sequence) in sequences.iter().enumerate() {
        let empty_in_sequence: Vec<String> = {
            let mut seen = BTreeSet::new();
            sequence
                .frames
                .iter()
                .filter(|key| {
                    frames
                        .iter()
                        .find(|frame| &frame.key == *key)
                        .is_some_and(|frame| frame.empty)
                })
                .filter(|key| seen.insert((*key).clone()))
                .cloned()
                .collect()
        };
        if !empty_in_sequence.is_empty() {
            let mut warning = ImportWarning::new(
                "sequence_includes_empty_frame",
                format!(
                    "sequence `{}` references confirmed empty frame slots",
                    sequence.name
                ),
            );
            warning
                .details
                .insert("sequence".to_string(), serde_json::json!(sequence.name));
            warning.details.insert(
                "frame_keys".to_string(),
                serde_json::json!(empty_in_sequence),
            );
            warning.details.insert(
                "sequence_index".to_string(),
                serde_json::json!(sequence_index),
            );
            warnings.push(warning);
        }
    }
    let referenced: BTreeSet<&str> = sequences
        .iter()
        .flat_map(|sequence| sequence.frames.iter().map(String::as_str))
        .collect();
    let default_sequence_name = select_default_sequence(sequences).name.clone();
    for frame in frames {
        if frame.empty && !referenced.contains(frame.key.as_str()) {
            let mut warning = ImportWarning::new(
                "empty_slot_not_in_sequence",
                format!(
                    "empty frame slot `{}` is not referenced by any sequence",
                    frame.key
                ),
            );
            warning
                .details
                .insert("frame_key".to_string(), serde_json::json!(frame.key));
            warning.details.insert(
                "sequence".to_string(),
                serde_json::json!(default_sequence_name),
            );
            warnings.push(warning);
        }
    }
}

fn select_default_sequence(sequences: &[SequenceView]) -> &SequenceView {
    sequences
        .iter()
        .find(|sequence| sequence.name == "default")
        .unwrap_or(&sequences[0])
}

/// Computes the summary of a stored version's frame map and sequences.
pub fn summarize(
    frame_map: &FrameMapView,
    sequences: &[SequenceView],
    default_sequence: Option<&str>,
) -> FrameStructureSummary {
    let slot_count = frame_map.frames.len() as u32;
    let empty_slot_count = frame_map.frames.iter().filter(|frame| frame.empty).count() as u32;
    let cell_width =
        common_dimension(&frame_map.frames, |frame| frame.frame_size().width).or_else(|| {
            if frame_map.mode == FrameStructureMode::Single {
                frame_map
                    .frames
                    .first()
                    .map(|frame| frame.frame_size().width)
            } else {
                None
            }
        });
    let cell_height = common_dimension(&frame_map.frames, |frame| frame.frame_size().height)
        .or_else(|| {
            if frame_map.mode == FrameStructureMode::Single {
                frame_map
                    .frames
                    .first()
                    .map(|frame| frame.frame_size().height)
            } else {
                None
            }
        });
    let selected = default_sequence
        .and_then(|name| sequences.iter().find(|sequence| sequence.name == name))
        .or_else(|| {
            sequences
                .iter()
                .find(|sequence| sequence.name == "default")
                .or_else(|| sequences.first())
        });
    let (playback_frame_count, fps, frame_durations_ms, total_duration_ms, loop_play, default_name) =
        match selected {
            Some(sequence) => (
                Some(sequence.frames.len() as u32),
                sequence.fps,
                sequence.frame_durations_ms.clone(),
                sequence_total_duration_ms(sequence),
                Some(sequence.loop_play),
                Some(sequence.name.clone()),
            ),
            None => (None, None, None, None, None, None),
        };
    let _ = default_sequence;
    FrameStructureSummary {
        mode: frame_map.mode,
        slot_count,
        empty_slot_count,
        cell_width,
        cell_height,
        playback_frame_count,
        fps,
        frame_durations_ms,
        total_duration_ms,
        loop_play,
        default_sequence: default_name,
    }
}

fn sequence_total_duration_ms(sequence: &SequenceView) -> Option<f64> {
    if let Some(fps) = sequence.fps
        && fps > 0.0
        && fps.is_finite()
    {
        return Some(sequence.frames.len() as f64 * 1000.0 / fps);
    }
    sequence.frame_durations_ms.as_ref().map(|durations| {
        durations
            .iter()
            .map(|duration| *duration as u64)
            .sum::<u64>() as f64
    })
}

fn common_dimension(frames: &[FrameView], extract: impl Fn(&FrameView) -> u32) -> Option<u32> {
    let first = frames.first()?;
    let value = extract(first);
    if frames.iter().all(|frame| extract(frame) == value) {
        Some(value)
    } else {
        None
    }
}
