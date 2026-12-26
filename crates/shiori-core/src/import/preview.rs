//! Draft previews attached to plan items.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};
use shiori_api::{
    ApiError, ErrorCode, FrameStructureMode, ImportPlanItemResult, ImportWarning, PreviewBackground,
};

use super::draft::DraftItemRecord;
use crate::preview::{DraftKey, PreviewFilePixels, PreviewInput};
use crate::process::state::CoreState;

pub(super) struct PendingDraftPreview {
    pub(super) preview_id: String,
    pub(super) item_index: u32,
    pub(super) manifest_json: String,
    pub(super) relative_path: String,
    pub(super) content_sha256: String,
}

pub(super) struct PlanItemOutcome {
    pub(super) result: ImportPlanItemResult,
    pub(super) record: Option<DraftItemRecord>,
    pub(super) previews: Vec<PendingDraftPreview>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct DraftPreviewOptions {
    pub(super) background: PreviewBackground,
    pub(super) columns: Option<u32>,
    pub(super) render_previews: bool,
}

pub(super) struct DraftPreviewBuild {
    pub(super) previews: Vec<(shiori_api::PreviewManifest, PendingDraftPreview)>,
    pub(super) warnings: Vec<ImportWarning>,
}

fn is_preview_budget_error(error: &ApiError) -> bool {
    error.code == ErrorCode::InvalidRequest
        && error.details.get("reason").and_then(Value::as_str) == Some("pixel_limit_exceeded")
}

fn skipped_preview_warning(kind: shiori_api::PreviewKind, error: &ApiError) -> ImportWarning {
    let mut warning = ImportWarning::new(
        "draft_preview_skipped",
        "draft preview skipped because its canvas exceeds the preview budget",
    );
    warning.details.insert(
        "kind".to_string(),
        json!(crate::preview::processor::kind_as_str(kind)),
    );
    if let Some(max_dimension) = error.details.get("max_dimension") {
        warning
            .details
            .insert("max_dimension".to_string(), max_dimension.clone());
    }
    if let Some(max_pixels) = error.details.get("max_pixels") {
        warning
            .details
            .insert("max_pixels".to_string(), max_pixels.clone());
    }
    warning
}

fn fitting_preview_columns(
    processor: &Arc<dyn crate::preview::processor::FramePreviewProcessor>,
    kind: shiori_api::PreviewKind,
    selection: &crate::preview::PreviewSelection,
    requested: u32,
) -> Option<u32> {
    let mut candidates = vec![requested];
    for columns in 1..=16 {
        if columns != requested {
            candidates.push(columns);
        }
    }
    candidates.into_iter().find(|&columns| {
        processor
            .layout(&crate::preview::layout_request_for(
                kind,
                PreviewBackground::Checkerboard,
                columns,
                &selection.frames,
            ))
            .is_ok()
    })
}

pub(super) fn build_draft_previews(
    state: &CoreState,
    draft_id: &str,
    item_index: u32,
    record: &DraftItemRecord,
    files: &[PreviewFilePixels],
    options: &DraftPreviewOptions,
) -> Result<DraftPreviewBuild, ApiError> {
    if !options.render_previews {
        return Ok(DraftPreviewBuild {
            previews: Vec::new(),
            warnings: Vec::new(),
        });
    }
    let mut written = Vec::new();
    let outcome = (|| -> Result<DraftPreviewBuild, ApiError> {
        let asset_id = format!("draft:{draft_id}:{item_index}");
        let mut selections = Vec::new();
        match record.frame_map.mode {
            FrameStructureMode::Single => {
                let selection = crate::preview::select_frames(
                    &record.frame_map,
                    &record.sequences,
                    record.default_sequence.as_deref(),
                    shiori_api::PreviewKind::Frame,
                    None,
                    None,
                    None,
                )?;
                selections.push((shiori_api::PreviewKind::Frame, selection));
            }
            _ => {
                let overlay = crate::preview::select_frames(
                    &record.frame_map,
                    &record.sequences,
                    record.default_sequence.as_deref(),
                    shiori_api::PreviewKind::SlotOverlay,
                    None,
                    None,
                    options.columns,
                )?;
                selections.push((shiori_api::PreviewKind::SlotOverlay, overlay));
                if !record.sequences.is_empty() {
                    let filmstrip = crate::preview::select_frames(
                        &record.frame_map,
                        &record.sequences,
                        record.default_sequence.as_deref(),
                        shiori_api::PreviewKind::Filmstrip,
                        None,
                        None,
                        None,
                    )?;
                    selections.push((shiori_api::PreviewKind::Filmstrip, filmstrip));
                }
            }
        }
        let mut previews = Vec::with_capacity(selections.len());
        let mut warnings = Vec::new();
        for (kind, mut selection) in selections {
            let processor = crate::preview::processor::selected_processor(kind)?;
            if matches!(
                kind,
                shiori_api::PreviewKind::SlotOverlay | shiori_api::PreviewKind::ContactSheet
            ) {
                let requested = selection.columns;
                match fitting_preview_columns(&processor, kind, &selection, requested) {
                    Some(columns) => selection.columns = columns,
                    None => {
                        let (max_dimension, max_pixels) =
                            crate::preview::processor::preview_output_limits(
                                selection.frames.len(),
                            );
                        warnings.push(skipped_preview_warning(
                            kind,
                            &ApiError::new(
                                ErrorCode::InvalidRequest,
                                "preview dimensions exceed the maximum output size",
                            )
                            .with_detail("reason", "pixel_limit_exceeded")
                            .with_detail("max_dimension", max_dimension)
                            .with_detail("max_pixels", max_pixels),
                        ));
                        continue;
                    }
                }
            }
            let input = PreviewInput {
                asset_id: asset_id.clone(),
                version_id: "draft".to_string(),
                kind,
                background: options.background,
                sequence: selection.sequence,
                manifest_sequence: selection.manifest_sequence,
                frames: selection.frames,
                columns: selection.columns,
                processor,
                draft: Some(DraftKey {
                    draft_id: draft_id.to_string(),
                    item_index,
                }),
                files,
            };
            let plan = match crate::preview::plan_preview(&input) {
                Ok(plan) => plan,
                Err(error) if is_preview_budget_error(&error) => {
                    warnings.push(skipped_preview_warning(kind, &error));
                    continue;
                }
                Err(error) => return Err(error),
            };
            let png_bytes = match crate::preview::render_plan_png(&plan, files) {
                Ok(bytes) => bytes,
                Err(error) if is_preview_budget_error(&error) => {
                    warnings.push(skipped_preview_warning(kind, &error));
                    continue;
                }
                Err(error) => return Err(error),
            };
            crate::preview::write_preview_cache(
                state.library.root(),
                &plan.manifest.preview_id,
                &png_bytes,
            )?;
            written.push(plan.manifest.preview_id.clone());
            let manifest_json = serde_json::to_string(&plan.manifest).map_err(|error| {
                crate::storage::db::internal_error("draft manifest encode", error)
            })?;
            let content_sha256 = crate::process::auth::sha256_hex(&png_bytes);
            let pending = PendingDraftPreview {
                preview_id: plan.manifest.preview_id.clone(),
                item_index,
                manifest_json,
                relative_path: crate::preview::preview_relative_path(&plan.manifest.preview_id),
                content_sha256,
            };
            previews.push((plan.manifest, pending));
        }
        Ok(DraftPreviewBuild { previews, warnings })
    })();
    if outcome.is_err() {
        remove_preview_files(state.library.root(), &written);
    }
    outcome
}

pub(super) fn remove_preview_files(library_root: &Path, preview_ids: &[String]) {
    for preview_id in preview_ids {
        let path = crate::preview::preview_file_path(library_root, preview_id);
        let _ = fs::remove_file(path);
    }
}
