//! `get_job`, `cancel_job` and `get_capabilities`: job history and
//! cancellation plus the session's effective tier and visible tools.

use serde_json::{Value, json};
use shiori_api::{
    CapabilityTier, JobCancelResult, JobResult, JobView, MediaIndexJobResult, SessionCapabilities,
};

use super::text::{class_str, compact_json, error_reason_or_message};
use super::{ToolOutput, text_block};
use crate::context::CallContext;
use crate::core_client::{CoreError, parse_result};

fn capability_tier_str(tier: CapabilityTier) -> &'static str {
    match tier {
        CapabilityTier::ReadOnly => "read_only",
        CapabilityTier::MetadataWrite => "metadata_write",
        CapabilityTier::FullContentWrite => "full_content_write",
    }
}

fn format_media_index_job_text(result: &MediaIndexJobResult) -> String {
    let warnings = if result.warnings.is_empty() {
        "-".to_string()
    } else {
        result
            .warnings
            .iter()
            .map(|warning| warning.code.clone())
            .collect::<Vec<_>>()
            .join(",")
    };
    let mut lines = vec![format!(
        "result: media_index asset_id={} version_id={} status={} source_digest={} stages={} warnings=[{warnings}] tool_missing={} checkpoints={} statistics={}",
        result.asset_id,
        result.version_id,
        result.status,
        result.source_digest,
        result.stages.len(),
        result.tool_missing,
        result.checkpoints.len(),
        compact_json(&result.statistics)
    )];
    for (index, stage) in result.stages.iter().enumerate() {
        let stage_warnings = if stage.warnings.is_empty() {
            "-".to_string()
        } else {
            stage
                .warnings
                .iter()
                .map(|warning| warning.code.clone())
                .collect::<Vec<_>>()
                .join(",")
        };
        lines.push(format!(
            "  stage[{index}]: stage={} status={} units={} frames={} warnings=[{stage_warnings}]",
            stage.stage, stage.status, stage.units, stage.frames
        ));
    }
    for (index, checkpoint) in result.checkpoints.iter().enumerate() {
        let range = match (checkpoint.range_start_ms, checkpoint.range_end_ms) {
            (Some(start), Some(end)) => format!("{start}-{end}"),
            (Some(start), None) => format!("{start}-"),
            _ => "-".to_string(),
        };
        lines.push(format!(
            "  checkpoint[{index}]: key={} track_id={} stage={} range_ms={range} status={} digest={} updated_at={}",
            checkpoint.checkpoint_key,
            checkpoint.track_id.as_deref().unwrap_or("-"),
            checkpoint.stage,
            checkpoint.status,
            checkpoint.output_digest.as_deref().unwrap_or("-"),
            checkpoint.updated_at
        ));
    }
    lines.join("\n")
}

pub(super) fn get_job(ctx: &CallContext, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let raw = ctx.call_value("jobs.get", arguments.clone())?;
    let job: JobView = parse_result(raw.clone())?;
    let mut lines = vec![
        format!("job_id: {}", job.job_id),
        format!(
            "kind: {}",
            serde_json::to_value(job.kind)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default()
        ),
        format!(
            "status: {}",
            serde_json::to_value(job.status)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default()
        ),
        format!(
            "progress: {}/{}",
            job.progress.completed, job.progress.total
        ),
        format!("attempts: {}", job.attempts),
        format!(
            "owner: {} library_visible={}",
            match job.owner.kind {
                shiori_api::JobOwnerKind::Admin => "admin".to_string(),
                shiori_api::JobOwnerKind::Session =>
                    format!("session:{}", job.owner.session_id.as_deref().unwrap_or("")),
            },
            job.library_visible
        ),
    ];
    if let Some(result) = &job.result {
        match result {
            JobResult::ImportCommit(commit) => {
                lines.push(format!(
                    "result: import_commit draft_id={} success={} failure={}",
                    commit.draft_id, commit.success_count, commit.failure_count
                ));
                for item in &commit.items {
                    if item.ok {
                        lines.push(format!(
                            "  item[{}] {} ok asset_id={} version_id={}",
                            item.index,
                            item.source,
                            item.asset_id.as_deref().unwrap_or("-"),
                            item.version_id.as_deref().unwrap_or("-")
                        ));
                    } else {
                        let error = item
                            .error
                            .as_ref()
                            .map(|error| format!("{}: {}", error.code, error.message))
                            .unwrap_or_else(|| "unknown error".to_string());
                        lines.push(format!(
                            "  item[{}] {} failed: {error}",
                            item.index, item.source
                        ));
                    }
                }
            }
            JobResult::AnalysisBatch(batch) => {
                lines.push(format!(
                    "result: analysis_batch task_kind={} total={} succeeded={} failed={} waiting={} reused={}",
                    batch.task_kind.as_str(),
                    batch.counts.total,
                    batch.counts.succeeded,
                    batch.counts.failed,
                    batch.counts.waiting,
                    batch.counts.reused
                ));
                for item in &batch.items {
                    let mut parts = vec![format!("  unit {}@{}", item.asset_id, item.version_id)];
                    if let Some(frame_key) = &item.frame_key {
                        parts.push(format!("frame={frame_key}"));
                    }
                    parts.push(format!("status={}", item.status));
                    if let Some(wait_reason) = &item.wait_reason {
                        parts.push(format!("wait_reason={wait_reason}"));
                    }
                    if let Some(error) = &item.error {
                        parts.push(format!("error={}", error.reason));
                    }
                    if let Some(provider_id) = &item.provider_id {
                        parts.push(format!(
                            "provider={}:{}",
                            provider_id,
                            item.model.as_deref().unwrap_or("-")
                        ));
                    }
                    lines.push(parts.join(" "));
                }
                if batch.items_truncated {
                    lines.push("  items truncated to 200".to_string());
                }
            }
            JobResult::ExportAssets(result) => {
                lines.push(format!(
                    "result: export_assets delivery_id={} target_path={} manifest_sha256={} manifest_size_bytes={} success={} failure={} aborted={}",
                    result.delivery_id,
                    result.target_path,
                    result.manifest_sha256,
                    result.manifest_size_bytes,
                    result.success_count,
                    result.failure_count,
                    result.aborted
                ));
                for item in &result.items {
                    let mut line = format!(
                        "  item[{}] {}@{} {} status={} output_count={} output_bytes={}",
                        item.index,
                        item.asset_id,
                        item.version_id,
                        if item.ok { "ok" } else { "failed" },
                        item.status.as_str(),
                        item.output_count,
                        item.output_bytes
                    );
                    if let Some(error) = &item.error {
                        line.push_str(&format!(
                            " error={}: {}",
                            error.code.as_str(),
                            error_reason_or_message(error)
                        ));
                    }
                    lines.push(line);
                }
            }
            JobResult::SaveAs(result) => {
                lines.push(format!(
                    "result: save_as asset_id={} version_id={} asset_class={} source_asset_id={} source_version_id={} frame_count={} file_count={} created_blob_count={} total_bytes={}",
                    result.asset_id,
                    result.version_id,
                    class_str(result.asset_class),
                    result.source_asset_id,
                    result.source_version_id,
                    result.frame_count,
                    result.file_count,
                    result.created_blob_count,
                    result.total_bytes
                ));
            }
            JobResult::MediaIndex(result) => {
                lines.push(format_media_index_job_text(result));
            }
        }
    }
    if let Some(error) = &job.error {
        let mut line = format!("error: {}: {}", error.code, error.message);
        if let Some(reason) = error.details.get("reason").and_then(Value::as_str) {
            line.push_str(&format!(" reason={reason}"));
        }
        lines.push(line);
    }
    Ok(ToolOutput {
        content: vec![text_block(lines.join("\n"))],
        structured: raw,
    })
}

pub(super) fn cancel_job(ctx: &CallContext, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let raw = ctx.call_value("jobs.cancel", arguments.clone())?;
    let result: JobCancelResult = parse_result(raw.clone())?;
    let mut lines = vec![
        format!("job_id: {}", result.job_id),
        format!("kind: {}", result.kind.as_str()),
        format!("cancel_outcome: {}", result.cancel_outcome.as_str()),
        format!(
            "status: {} previous_status: {} cancelled: {}",
            result.status.as_str(),
            result.previous_status.as_str(),
            result.cancelled
        ),
        format!("message: {}", result.message),
    ];
    if let Some(reason) = &result.reason {
        lines.push(format!("reason: {reason}"));
    }
    if result.published_outputs.is_empty() {
        lines.push("published_outputs: none".to_string());
    } else {
        lines.push(format!(
            "published_outputs: {}",
            result.published_outputs.len()
        ));
        for (index, output) in result.published_outputs.iter().enumerate() {
            lines.push(format!(
                "  [{index}] kind={} id={} status={} summary={}",
                output.kind, output.id, output.status, output.summary
            ));
        }
    }
    Ok(ToolOutput {
        content: vec![text_block(lines.join("\n"))],
        structured: raw,
    })
}

pub(super) fn get_capabilities(
    ctx: &CallContext,
    _arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    let raw = ctx.call_value("session.capabilities", json!({}))?;
    let capabilities: SessionCapabilities = parse_result(raw.clone())?;
    let tier = capabilities
        .effective_tier
        .unwrap_or(CapabilityTier::ReadOnly);
    let visible_tools = crate::schema::visible_tool_names(tier);
    let mut structured = raw;
    if let Some(object) = structured.as_object_mut() {
        object.insert("visible_tools".to_string(), json!(visible_tools));
    }
    let tier_text = capabilities
        .effective_tier
        .map(capability_tier_str)
        .unwrap_or("admin");
    let mut lines = vec![
        format!("is_admin: {}", capabilities.is_admin),
        format!(
            "principal: {}:{}",
            serde_json::to_value(capabilities.principal.kind)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default(),
            capabilities.principal.id
        ),
        format!("effective_tier: {tier_text}"),
        format!("library_id: {}", capabilities.library_id),
    ];
    if let Some(session) = &capabilities.session {
        lines.push(format!(
            "session_id: {} status: {} expires_at: {} never_expires: {}",
            session.session_id,
            serde_json::to_value(session.status)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default(),
            session.expires_at,
            session.never_expires
        ));
    }
    lines.push(format!(
        "job_scope: view={} cancel={}",
        serde_json::to_value(capabilities.job_scope.view)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
        serde_json::to_value(capabilities.job_scope.cancel)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
    ));
    lines.push(format!(
        "candidate_sets: max_sets={} capacity={}..{} default_capacity={} ttl_seconds={}..{} default_ttl_seconds={}",
        capabilities.candidate_sets.max_sets,
        capabilities.candidate_sets.min_capacity,
        capabilities.candidate_sets.max_capacity,
        capabilities.candidate_sets.default_capacity,
        capabilities.candidate_sets.min_ttl_seconds,
        capabilities.candidate_sets.max_ttl_seconds,
        capabilities.candidate_sets.default_ttl_seconds,
    ));
    lines.push(format!("visible_tools: {}", visible_tools.join(",")));
    lines.push(format!(
        "allowed_methods_count: {}",
        capabilities.allowed_methods.len()
    ));
    Ok(ToolOutput {
        content: vec![text_block(lines.join("\n"))],
        structured,
    })
}
