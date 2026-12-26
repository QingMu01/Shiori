//! `import_assets`: import plan preview and commit through controlled
//! upload sessions or whitelisted import roots.

use serde_json::{Map, Value, json};
use shiori_api::{
    AssetClass, FrameStructureMode, FrameStructureSummary, ImportCommitResult, ImportPlanResult,
    ImportWarning, PlannedVersion, VersionOrigin, VersionView,
};

use super::text::{
    arguments_object, class_str, error_reason_or_message, preview_background_str, preview_kind_str,
};
use super::{ToolOutput, text_block};
use crate::core_client::{CoreConfig, CoreError, parse_result};

fn warning_codes(warnings: &[ImportWarning]) -> String {
    warnings
        .iter()
        .map(|warning| warning.code.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

pub(super) fn format_warnings(warnings: &[ImportWarning]) -> String {
    format!("warnings=[{}]", warning_codes(warnings))
}

fn format_plan_summary(asset_class: AssetClass, summary: &FrameStructureSummary) -> String {
    format!(
        "class={} slots={} playback={} fps={} loop={}",
        class_str(asset_class),
        summary.slot_count,
        summary.playback_frame_count.unwrap_or(0),
        summary
            .fps
            .map(|fps| fps.to_string())
            .unwrap_or_else(|| "-".to_string()),
        summary
            .loop_play
            .map(|loop_play| loop_play.to_string())
            .unwrap_or_else(|| "-".to_string()),
    )
}

fn class_from_summary(summary: &FrameStructureSummary) -> AssetClass {
    match summary.mode {
        FrameStructureMode::Single => AssetClass::StaticImage,
        FrameStructureMode::Grid | FrameStructureMode::Explicit | FrameStructureMode::Files => {
            AssetClass::FrameSequence
        }
        FrameStructureMode::None => AssetClass::Opaque,
    }
}

fn version_origin_str(origin: VersionOrigin) -> &'static str {
    match origin {
        VersionOrigin::Import => "import",
        VersionOrigin::ReplaceContent => "replace_content",
        VersionOrigin::Restore => "restore",
        VersionOrigin::StructureUpdate => "structure_update",
    }
}

pub(super) fn format_planned_version(plan: &PlannedVersion) -> String {
    format!(
        "plan: {}",
        format_plan_summary(plan.asset_class, &plan.frame_structure_summary)
    )
}

pub(super) fn format_version_summary(version: &VersionView) -> String {
    format!(
        "version: version_id={} version_number={} origin={} {}",
        version.version_id,
        version.version_number,
        version_origin_str(version.origin),
        format_plan_summary(
            class_from_summary(&version.frame_structure_summary),
            &version.frame_structure_summary
        )
    )
}

fn format_import_plan_text(result: &ImportPlanResult) -> String {
    let mut lines = vec![format!(
        "phase=planned status={} success={} failure={} draft_id={} expires_at={}",
        result.status.as_str(),
        result.success_count,
        result.failure_count,
        result.draft_id,
        result.expires_at
    )];
    for item in &result.items {
        if item.ok {
            let mut line = format!("[{}] {} ok", item.index, item.source);
            if let Some(draft) = &item.draft {
                line.push_str(&format!(
                    " class={} slots={} playback={} placement={}",
                    class_str(draft.asset_class),
                    draft.frame_structure_summary.slot_count,
                    draft
                        .frame_structure_summary
                        .playback_frame_count
                        .unwrap_or(0),
                    draft.placement.path
                ));
                if !draft.draft_previews.is_empty() {
                    let previews = draft
                        .draft_previews
                        .iter()
                        .map(|preview| {
                            format!(
                                "preview_id={} kind={} background={}",
                                preview.preview_id,
                                preview_kind_str(preview.kind),
                                preview_background_str(preview.background)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("; ");
                    line.push_str(&format!(" previews=[{previews}]"));
                }
            }
            if !item.warnings.is_empty() {
                line.push_str(&format!(" warnings=[{}]", warning_codes(&item.warnings)));
            }
            lines.push(line);
        } else {
            let mut line = format!("[{}] {} failed", item.index, item.source);
            match &item.error {
                Some(error) => line.push_str(&format!(
                    " error: {}: {}",
                    error.code.as_str(),
                    error_reason_or_message(error)
                )),
                None => line.push_str(" error: internal: error"),
            }
            lines.push(line);
        }
    }
    lines.join("\n")
}

fn format_import_queued_text(job_id: &str, draft_id: &str, status: &str) -> String {
    format!(
        "phase=queued job_id={job_id} draft_id={draft_id} status={status}\nuse get_job with job_id={job_id} to check progress and per-item results"
    )
}

pub(super) fn import_assets(
    config: &CoreConfig,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    if let Some(draft_id) = object.get("draft_id").and_then(Value::as_str) {
        let raw_commit = config.call_value_with_key(
            "assets.import.commit",
            json!({ "draft_id": draft_id }),
            idempotency_key,
        )?;
        let commit: ImportCommitResult = parse_result(raw_commit.clone())?;
        let text =
            format_import_queued_text(&commit.job_id, &commit.draft_id, commit.status.as_str());
        return Ok(ToolOutput {
            content: vec![text_block(text)],
            structured: json!({ "phase": "queued", "commit": raw_commit }),
        });
    }
    let mut plan_params = Map::new();
    for key in ["root_id", "upload_id", "manifest", "preview_options"] {
        if let Some(value) = object.get(key) {
            plan_params.insert(key.to_string(), value.clone());
        }
    }
    let raw_plan = config.call_value_with_key(
        "assets.import.plan",
        Value::Object(plan_params),
        idempotency_key,
    )?;
    let plan: ImportPlanResult = parse_result(raw_plan.clone())?;
    let dry_run = object
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if dry_run {
        return Ok(ToolOutput {
            content: vec![text_block(format_import_plan_text(&plan))],
            structured: json!({ "phase": "planned", "plan": raw_plan }),
        });
    }
    let raw_commit = config.call_value_with_key(
        "assets.import.commit",
        json!({ "draft_id": plan.draft_id }),
        idempotency_key,
    )?;
    let commit: ImportCommitResult = parse_result(raw_commit.clone())?;
    let text = format_import_queued_text(&commit.job_id, &commit.draft_id, commit.status.as_str());
    Ok(ToolOutput {
        content: vec![text_block(text)],
        structured: json!({ "phase": "queued", "commit": raw_commit }),
    })
}
