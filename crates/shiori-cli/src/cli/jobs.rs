//! `shiori job get|list|diagnose|cancel` and shared human-readable job views.

use std::path::Path;

use serde_json::Value;
use shiori_api::{
    CancelJobParams, ClientError, DiagnoseJobsParams, GetJobParams, JobCancelResult,
    JobDiagnoseResult, JobKind, JobResult, JobStatus, JobView, JobsListParams, JobsListResult,
    MediaIndexJobResult,
};

use super::content::content_compact_json;
use super::preview::print_media_index_checkpoints;
use super::session::asset_class_name;
use super::{CliError, admin_client, client_error_message, print_json};

fn print_media_index_job_human(result: &MediaIndexJobResult) {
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
    println!(
        "Result: media_index asset_id={} version_id={} status={} source_digest={} tool_missing={} warnings=[{warnings}] checkpoints={} statistics={}",
        result.asset_id,
        result.version_id,
        result.status,
        result.source_digest,
        result.tool_missing,
        result.checkpoints.len(),
        content_compact_json(&result.statistics)
    );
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
        println!(
            "  stage[{index}]: stage={} status={} units={} frames={} warnings=[{stage_warnings}]",
            stage.stage, stage.status, stage.units, stage.frames
        );
    }
    print_media_index_checkpoints(&result.checkpoints);
}

pub(crate) fn print_job_human(job: &JobView) {
    println!("Job: {}", job.job_id);
    println!("Kind: {}", job.kind.as_str());
    println!("Status: {}", job.status.as_str());
    println!(
        "Progress: {}/{}",
        job.progress.completed, job.progress.total
    );
    println!("Attempts: {}", job.attempts);
    println!(
        "Owner: {} library_visible={}",
        job.owner.kind.as_str(),
        job.library_visible
    );
    if let Some(started) = &job.started_at {
        println!("Started: {started}");
    }
    if let Some(finished) = &job.finished_at {
        println!("Finished: {finished}");
    }
    if let Some(result) = &job.result {
        match result {
            JobResult::ExportAssets(result) => {
                println!(
                    "Result: export_assets delivery_id={} target_path={} manifest_sha256={} manifest_size_bytes={} success={} failure={} aborted={}",
                    result.delivery_id,
                    result.target_path,
                    result.manifest_sha256,
                    result.manifest_size_bytes,
                    result.success_count,
                    result.failure_count,
                    result.aborted
                );
                for item in &result.items {
                    let mut line = format!(
                        "  item[{}] asset_id={} version_id={} status={} output_count={} output_bytes={}",
                        item.index,
                        item.asset_id,
                        item.version_id,
                        item.status.as_str(),
                        item.output_count,
                        item.output_bytes
                    );
                    if let Some(error) = &item.error {
                        let reason = error
                            .details
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or(&error.message);
                        line.push_str(&format!(" error={}:{}", error.code.as_str(), reason));
                    }
                    println!("{line}");
                }
            }
            JobResult::SaveAs(result) => {
                println!(
                    "Result: save_as asset_id={} version_id={} asset_class={} source_asset_id={} source_version_id={} frame_count={} file_count={} created_blob_count={} total_bytes={}",
                    result.asset_id,
                    result.version_id,
                    asset_class_name(result.asset_class),
                    result.source_asset_id,
                    result.source_version_id,
                    result.frame_count,
                    result.file_count,
                    result.created_blob_count,
                    result.total_bytes
                );
            }
            JobResult::MediaIndex(result) => {
                print_media_index_job_human(result);
            }
            _ => {
                let text = serde_json::to_string_pretty(result).unwrap_or_default();
                println!("Result:\n{text}");
            }
        }
    }
    if let Some(error) = &job.error {
        let mut line = client_error_message(ClientError::Api(error.clone()));
        if let Some(reason) = error.details.get("reason").and_then(Value::as_str) {
            line.push_str(&format!(" reason={reason}"));
        }
        println!("Error: {line}");
    }
}

pub(crate) fn cmd_job_get(
    runtime_dir: &Path,
    json_output: bool,
    job_id: String,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let job = client
        .jobs_get(&GetJobParams { job_id })
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&job)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        print_job_human(&job);
    }
    Ok(())
}

fn parse_job_status(text: &str) -> Result<JobStatus, CliError> {
    match text {
        "queued" => Ok(JobStatus::Queued),
        "running" => Ok(JobStatus::Running),
        "succeeded" => Ok(JobStatus::Succeeded),
        "partial" => Ok(JobStatus::Partial),
        "failed" => Ok(JobStatus::Failed),
        "cancelled" => Ok(JobStatus::Cancelled),
        other => Err(CliError::with_code(
            format!("invalid job status `{other}`"),
            2,
        )),
    }
}

fn parse_job_kind(text: &str) -> Result<JobKind, CliError> {
    match text {
        "import_commit" => Ok(JobKind::ImportCommit),
        "analysis_batch" => Ok(JobKind::AnalysisBatch),
        "export_assets" => Ok(JobKind::ExportAssets),
        "save_as" => Ok(JobKind::SaveAs),
        "media_index" => Ok(JobKind::MediaIndex),
        other => Err(CliError::with_code(
            format!("invalid job kind `{other}`"),
            2,
        )),
    }
}

pub(crate) fn cmd_job_list(
    runtime_dir: &Path,
    json_output: bool,
    status: Option<String>,
    kind: Option<String>,
    limit: Option<u32>,
    cursor: Option<String>,
) -> Result<(), CliError> {
    let status = status.as_deref().map(parse_job_status).transpose()?;
    let kind = kind.as_deref().map(parse_job_kind).transpose()?;
    let mut client = admin_client(runtime_dir)?;
    let result: JobsListResult = client
        .jobs_list(&JobsListParams {
            status,
            kind,
            limit,
            cursor,
        })
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else if result.jobs.is_empty() {
        println!("No jobs");
    } else {
        for job in &result.jobs {
            println!(
                "{}  {}  {}  {}/{}  owner={} library_visible={} created={}",
                job.job_id,
                job.kind.as_str(),
                job.status.as_str(),
                job.progress.completed,
                job.progress.total,
                job.owner.kind.as_str(),
                job.library_visible,
                job.created_at
            );
        }
        if let Some(cursor) = &result.next_cursor {
            println!("Next cursor: {cursor}");
        }
    }
    Ok(())
}

fn print_job_diagnose_human(result: &JobDiagnoseResult) {
    println!(
        "server version={} library_id={} schema={} started_at={} derived_paused={} index_paused={} index_generation={}",
        result.server.server_version,
        result.server.library_id,
        result.server.library_schema_version,
        result.server.started_at,
        result.server.derived_paused,
        result.server.index_paused,
        result.server.index_generation
    );
    if result.queues.is_empty() {
        println!("queues=[]");
    } else {
        for queue in &result.queues {
            println!(
                "queue kind={} status={} count={} oldest_age_seconds={}",
                queue.kind, queue.status, queue.count, queue.oldest_age_seconds
            );
        }
    }
    println!(
        "outbox pending={} oldest_age_seconds={}",
        result.outbox.pending, result.outbox.oldest_age_seconds
    );
    println!(
        "reconcile search_documents_reconcile={}",
        result.reconcile.search_documents_reconcile
    );
    println!("registered_kinds={}", result.registered_kinds.join(","));
    println!("jobs_truncated={}", result.jobs_truncated);
    for job in &result.jobs {
        let mut line = format!(
            "job job_id={} kind={} status={} age_seconds={} stale={} attempts={} pending_items={} progress={}/{} created_at={}",
            job.job_id,
            job.kind,
            job.status,
            job.age_seconds,
            job.stale,
            job.attempts,
            job.pending_items,
            job.progress.completed,
            job.progress.total,
            job.created_at
        );
        if let Some(started_at) = &job.started_at {
            line.push_str(&format!(" started_at={started_at}"));
        }
        if let Some(finished_at) = &job.finished_at {
            line.push_str(&format!(" finished_at={finished_at}"));
        }
        if let Some(reason) = &job.error_reason {
            line.push_str(&format!(" error_reason={reason}"));
        }
        println!("{line}");
    }
    if result.findings.is_empty() {
        println!("findings=[]");
    } else {
        for finding in &result.findings {
            println!("finding code={} count={}", finding.code, finding.count);
        }
    }
}

pub(crate) fn cmd_job_diagnose(
    runtime_dir: &Path,
    json_output: bool,
    job_id: Option<String>,
    stale_after_seconds: Option<u64>,
    limit: Option<u32>,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let result = client
        .admin_jobs_diagnose(&DiagnoseJobsParams {
            job_id,
            stale_after_seconds,
            limit,
        })
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        print_job_diagnose_human(&result);
    }
    Ok(())
}

fn print_job_cancel_human(result: &JobCancelResult) {
    println!("Job: {}", result.job_id);
    println!("Kind: {}", result.kind.as_str());
    println!("Cancel outcome: {}", result.cancel_outcome.as_str());
    println!(
        "Status: {} (previous {}, cancelled={})",
        result.status.as_str(),
        result.previous_status.as_str(),
        result.cancelled
    );
    if let Some(reason) = &result.reason {
        println!("Reason: {reason}");
    }
    println!("Message: {}", result.message);
    if result.published_outputs.is_empty() {
        println!("Published outputs: none");
    } else {
        println!("Published outputs: {}", result.published_outputs.len());
        for (index, output) in result.published_outputs.iter().enumerate() {
            println!(
                "  [{}] kind={} id={} status={} summary={}",
                index, output.kind, output.id, output.status, output.summary
            );
        }
    }
}

pub(crate) fn cmd_job_cancel(
    runtime_dir: &Path,
    json_output: bool,
    job_id: String,
    reason: Option<String>,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let result = client
        .jobs_cancel(&CancelJobParams { job_id, reason })
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        print_job_cancel_human(&result);
    }
    Ok(())
}
