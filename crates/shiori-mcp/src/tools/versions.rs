//! Writes that create a new version: `replace_asset_content` and
//! `set_frame_structure`, with the planned-version summary they share.

use serde_json::Value;
use shiori_api::{
    FrameStructureDiff, ReplaceContentResult, SetFrameStructureResult, SetFrameStructureStatus,
};

use super::import::{format_planned_version, format_version_summary, format_warnings};
use super::text::arguments_object;
use super::{ToolOutput, text_block};
use crate::context::CallContext;
use crate::core_client::{CoreError, parse_result};

fn format_replace_content_text(
    result: &ReplaceContentResult,
    reused_frame_structure: Option<bool>,
) -> String {
    let mut first = format!(
        "asset_id={} dry_run={} applied={} previous_version_id={} current_version_id={}",
        result.asset_id,
        result.dry_run,
        result.applied,
        result.previous_version_id,
        result.current_version_id
    );
    if let Some(new_version_id) = &result.new_version_id {
        first.push_str(&format!(" new_version_id={new_version_id}"));
    }
    if let Some(reused) = reused_frame_structure {
        first.push_str(&format!(" reused_frame_structure={reused}"));
    }
    let mut lines = vec![first];
    if let Some(plan) = &result.plan {
        lines.push(format_planned_version(plan));
    } else if let Some(version) = &result.version {
        lines.push(format_version_summary(version));
    }
    lines.push(format_warnings(&result.warnings));
    lines.join("\n")
}

pub(super) fn replace_asset_content(
    ctx: &CallContext,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let reused_frame_structure = object.get("reuse_frame_structure").and_then(Value::as_bool);
    let mut params = object.clone();
    params.remove("idempotency_key");
    let raw = ctx.call_value_with_key(
        "assets.replace_content",
        Value::Object(params),
        idempotency_key,
    )?;
    let result: ReplaceContentResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_replace_content_text(
            &result,
            reused_frame_structure,
        ))],
        structured: raw,
    })
}

fn set_frame_structure_status_str(status: SetFrameStructureStatus) -> &'static str {
    match status {
        SetFrameStructureStatus::Updated => "updated",
        SetFrameStructureStatus::WouldUpdate => "would_update",
        SetFrameStructureStatus::Unchanged => "unchanged",
        SetFrameStructureStatus::WouldUnchanged => "would_unchanged",
    }
}

fn format_frame_structure_diff(diff: &FrameStructureDiff) -> String {
    let frames_changed = diff
        .frames_changed
        .iter()
        .map(|change| format!("{}:{}", change.frame_key, change.fields.join(",")))
        .collect::<Vec<_>>()
        .join("; ");
    let sequences_changed = diff
        .sequences_changed
        .iter()
        .map(|change| format!("{}:{}", change.name, change.fields.join(",")))
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "diff: changed={} mode_changed={} grid_changed={} frame_keys_added=[{}] frame_keys_removed=[{}] frames_reordered={} frames_changed=[{frames_changed}] sequences_added=[{}] sequences_removed=[{}] sequences_changed=[{sequences_changed}]",
        diff.changed,
        diff.mode_changed,
        diff.grid_changed,
        diff.frame_keys_added.join(","),
        diff.frame_keys_removed.join(","),
        diff.frames_reordered,
        diff.sequences_added.join(","),
        diff.sequences_removed.join(","),
    )
}

fn format_set_frame_structure_text(result: &SetFrameStructureResult) -> String {
    let mut first = format!(
        "asset_id={} dry_run={} applied={} changed={} status={} previous_version_id={} current_version_id={}",
        result.asset_id,
        result.dry_run,
        result.applied,
        result.changed,
        set_frame_structure_status_str(result.status),
        result.previous_version_id,
        result.current_version_id
    );
    if let Some(new_version_id) = &result.new_version_id {
        first.push_str(&format!(" new_version_id={new_version_id}"));
    }
    let mut lines = vec![first, format_frame_structure_diff(&result.diff)];
    if let Some(plan) = &result.plan {
        lines.push(format_planned_version(plan));
    } else if let Some(version) = &result.version {
        lines.push(format_version_summary(version));
    }
    lines.push(format_warnings(&result.warnings));
    lines.join("\n")
}

pub(super) fn set_frame_structure(
    ctx: &CallContext,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let mut params = object.clone();
    params.remove("idempotency_key");
    let raw = ctx.call_value_with_key(
        "assets.set_frame_structure",
        Value::Object(params),
        idempotency_key,
    )?;
    let result: SetFrameStructureResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_set_frame_structure_text(&result))],
        structured: raw,
    })
}
