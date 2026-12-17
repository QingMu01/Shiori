//! FrameMap and Sequence normalization shared by import planning and
//! `assets.replace_content`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use shiori_api::{
    ApiError, AssetClass, ErrorCode, FileRole, FrameMapView, FrameOrder, FrameStructureMode,
    FrameStructureSpec, FrameStructureSummary, FrameView, GridSpec, ImportWarning, Rect,
    SequenceSpec, SequenceView,
};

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

/// Builds an immutable FrameMap and Sequence list from a manifest frame
/// structure specification and the decoded source dimensions.
pub fn normalize_frame_structure(
    spec: &FrameStructureSpec,
    source_width: u32,
    source_height: u32,
) -> Result<NormalizedFrameStructure, ApiError> {
    match spec.mode {
        FrameStructureMode::Single => normalize_single(spec, source_width, source_height),
        FrameStructureMode::Grid => normalize_grid(spec, source_width, source_height),
        FrameStructureMode::Explicit | FrameStructureMode::Files => {
            let mode = match spec.mode {
                FrameStructureMode::Explicit => "explicit",
                FrameStructureMode::Files => "files",
                FrameStructureMode::Single => "single",
                FrameStructureMode::Grid => "grid",
            };
            Err(ApiError::new(
                ErrorCode::UnsupportedType,
                format!("frame structure mode `{mode}` is not supported"),
            )
            .with_detail("mode", mode))
        }
    }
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

    let sequence_specs = spec.sequences.as_deref().ok_or_else(|| {
        invalid(
            "grid mode requires at least one sequence",
            "sequences",
            "missing_field",
        )
    })?;
    if sequence_specs.is_empty() {
        return Err(invalid(
            "grid mode requires at least one sequence",
            "sequences",
            "empty_sequences",
        ));
    }

    let mut sequences = Vec::with_capacity(sequence_specs.len());
    let mut sequence_names = BTreeSet::new();
    for (sequence_index, sequence_spec) in sequence_specs.iter().enumerate() {
        let sequence = normalize_sequence(
            sequence_spec,
            sequence_index,
            &key_to_index,
            &mut sequence_names,
        )?;
        sequences.push(sequence);
    }

    // Warnings for sequences touching empty slots and empty slots that are
    // never played.
    for (sequence_index, sequence) in sequences.iter().enumerate() {
        let empty_in_sequence: Vec<String> = {
            let mut seen = BTreeSet::new();
            sequence
                .frames
                .iter()
                .filter(|key| {
                    key_to_index
                        .get(key.as_str())
                        .is_some_and(|index| frames[*index].empty)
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
    let default_sequence_name = sequences
        .iter()
        .find(|sequence| sequence.name == "default")
        .or_else(|| sequences.first())
        .map(|sequence| sequence.name.clone());
    for frame in &frames {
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
            if let Some(name) = &default_sequence_name {
                warning
                    .details
                    .insert("sequence".to_string(), serde_json::json!(name));
            }
            warnings.push(warning);
        }
    }

    let default_index = sequences
        .iter()
        .position(|sequence| sequence.name == "default")
        .unwrap_or(0);
    let default_sequence = sequences[default_index].clone();
    let empty_slot_count = frames.iter().filter(|frame| frame.empty).count() as u32;
    let cell_width = if frames
        .iter()
        .all(|frame| frame.rect.width == frames[0].rect.width)
    {
        Some(frames[0].rect.width)
    } else {
        None
    };
    let cell_height = if frames
        .iter()
        .all(|frame| frame.rect.height == frames[0].rect.height)
    {
        Some(frames[0].rect.height)
    } else {
        None
    };
    let summary = FrameStructureSummary {
        mode: FrameStructureMode::Grid,
        slot_count: slot_count as u32,
        empty_slot_count,
        cell_width,
        cell_height,
        playback_frame_count: Some(default_sequence.frames.len() as u32),
        fps: default_sequence.fps,
        loop_play: Some(default_sequence.loop_play),
        default_sequence: Some(default_sequence.name.clone()),
    };

    Ok(NormalizedFrameStructure {
        asset_class: AssetClass::FrameSequence,
        frame_map: FrameMapView {
            mode: FrameStructureMode::Grid,
            grid: Some(grid.clone()),
            frames,
        },
        sequences,
        default_sequence: Some(default_sequence.name),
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
    if spec.frame_durations_ms.is_some() {
        return Err(ApiError::new(
            ErrorCode::UnsupportedType,
            "frame_durations_ms is not supported in this version",
        )
        .with_detail("field", "frame_durations_ms")
        .with_detail("reason", "frame_durations_ms_not_supported"));
    }
    let Some(fps) = spec.fps else {
        return Err(invalid(
            format!("sequence `{}` requires fps in this version", spec.name),
            "fps",
            "missing_field",
        )
        .with_detail("sequence_index", sequence_index as u64));
    };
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
    Ok(SequenceView {
        name: spec.name.clone(),
        frames: spec.frames.clone(),
        fps: Some(fps),
        frame_durations_ms: None,
        loop_play: spec.loop_play,
        pivot: spec.pivot,
    })
}

/// Recomputes the summary of a stored version's frame map and sequences.
pub fn summarize(
    frame_map: &FrameMapView,
    sequences: &[SequenceView],
    default_sequence: Option<&str>,
) -> FrameStructureSummary {
    let slot_count = frame_map.frames.len() as u32;
    let empty_slot_count = frame_map.frames.iter().filter(|frame| frame.empty).count() as u32;
    let cell_width = common_dimension(&frame_map.frames, |rect| rect.width).or_else(|| {
        if frame_map.mode == FrameStructureMode::Single {
            frame_map.frames.first().map(|frame| frame.rect.width)
        } else {
            None
        }
    });
    let cell_height = common_dimension(&frame_map.frames, |rect| rect.height).or_else(|| {
        if frame_map.mode == FrameStructureMode::Single {
            frame_map.frames.first().map(|frame| frame.rect.height)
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
    let (playback_frame_count, fps, loop_play, default_name) = match selected {
        Some(sequence) => (
            Some(sequence.frames.len() as u32),
            sequence.fps,
            Some(sequence.loop_play),
            Some(sequence.name.clone()),
        ),
        None => (None, None, None, None),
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
        loop_play,
        default_sequence: default_name,
    }
}

fn common_dimension(frames: &[FrameView], extract: impl Fn(&Rect) -> u32) -> Option<u32> {
    let first = frames.first()?;
    let value = extract(&first.rect);
    if frames.iter().all(|frame| extract(&frame.rect) == value) {
        Some(value)
    } else {
        None
    }
}
