//! `shiori maintenance gc|pause|resume|rebuild-index`.

use std::path::Path;
use std::time::{Duration, Instant};

use shiori_api::{DiagnoseJobsParams, RebuildIndexParams, RebuildIndexResult, RebuildIndexScope};

use super::args::MaintenanceCommands;
use super::{CliError, admin_client, client_error_message, print_json};

pub(crate) fn cmd_maintenance(
    runtime_dir: &Path,
    json_output: bool,
    command: MaintenanceCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        MaintenanceCommands::PauseDerived => {
            let result = client
                .admin_maintenance_pause_derived(None)
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("derived_paused={}", result.derived_paused);
            }
        }
        MaintenanceCommands::ResumeDerived => {
            let result = client
                .admin_maintenance_resume_derived(None)
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("derived_paused={}", result.derived_paused);
            }
        }
        MaintenanceCommands::PauseIndex => {
            let result = client
                .admin_maintenance_pause_index(None)
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("index_paused={}", result.index_paused);
            }
        }
        MaintenanceCommands::ResumeIndex => {
            let result = client
                .admin_maintenance_resume_index(None)
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("index_paused={}", result.index_paused);
            }
        }
        MaintenanceCommands::RebuildIndex {
            scope,
            wait,
            timeout_seconds,
            idempotency_key,
        } => {
            let scope = match scope.as_deref() {
                None => None,
                Some("all") => Some(RebuildIndexScope::All),
                Some("search") => Some(RebuildIndexScope::Search),
                Some(other) => {
                    return Err(CliError::with_code(
                        format!("invalid scope `{other}` (expected all or search)"),
                        2,
                    ));
                }
            };
            let result = client
                .admin_maintenance_rebuild_index(
                    &RebuildIndexParams { scope },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if wait {
                let timeout = Duration::from_secs(timeout_seconds.unwrap_or(60));
                let deadline = Instant::now() + timeout;
                loop {
                    let diagnose = client
                        .admin_jobs_diagnose(&DiagnoseJobsParams {
                            job_id: None,
                            stale_after_seconds: None,
                            limit: Some(200),
                        })
                        .map_err(|error| CliError::new(client_error_message(error)))?;
                    let complete = rebuild_wait_complete(
                        diagnose.outbox.pending,
                        diagnose.reconcile.search_documents_reconcile,
                        &diagnose.queues,
                    );
                    if complete {
                        break;
                    }
                    if Instant::now() >= deadline {
                        return Err(CliError::with_code(
                            "timed out waiting for index rebuild",
                            1,
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_rebuild_index_result(&result);
            }
        }
    }
    Ok(())
}

fn is_derived_related_job_kind(kind: &str) -> bool {
    kind == "derived" || kind.starts_with("derived_") || kind.starts_with("derived.")
}

fn rebuild_wait_complete(
    outbox_pending: u64,
    search_documents_reconcile: bool,
    queues: &[shiori_api::JobDiagnoseQueue],
) -> bool {
    outbox_pending == 0
        && !search_documents_reconcile
        && !queues
            .iter()
            .any(|queue| is_derived_related_job_kind(&queue.kind))
}

fn print_rebuild_index_result(result: &RebuildIndexResult) {
    println!("scope={}", result.scope);
    println!(
        "cleared_search_documents={}",
        result.cleared_search_documents
    );
    println!("cleared_derived_outputs={}", result.cleared_derived_outputs);
    println!("cleared_outbox_entries={}", result.cleared_outbox_entries);
    println!("removed_preview_files={}", result.removed_preview_files);
    println!("cleared_analysis_units={}", result.cleared_analysis_units);
    println!(
        "cleared_analysis_results={}",
        result.cleared_analysis_results
    );
    println!(
        "cleared_analysis_vectors={}",
        result.cleared_analysis_vectors
    );
    println!("scheduled_version_stats={}", result.scheduled_version_stats);
    println!("scheduled_previews={}", result.scheduled_previews);
    println!(
        "search_documents_reconcile={}",
        result.search_documents_reconcile
    );
    println!("index_generation={}", result.index_generation);
}

#[cfg(test)]
mod tests {
    use super::rebuild_wait_complete;
    use shiori_api::JobDiagnoseQueue;

    fn queue(kind: &str) -> JobDiagnoseQueue {
        JobDiagnoseQueue {
            kind: kind.to_string(),
            status: "running".to_string(),
            count: 1,
            oldest_age_seconds: 1,
        }
    }

    #[test]
    fn rebuild_wait_only_waits_for_derived_related_jobs() {
        assert!(rebuild_wait_complete(0, false, &[]));
        assert!(rebuild_wait_complete(
            0,
            false,
            &[
                queue("analysis_batch"),
                queue("export_assets"),
                queue("import_commit"),
                queue("save_as"),
            ]
        ));
        assert!(!rebuild_wait_complete(
            0,
            false,
            &[queue("analysis_batch"), queue("derived.preview")]
        ));
        assert!(!rebuild_wait_complete(
            0,
            false,
            &[queue("derived_preview")]
        ));
        assert!(!rebuild_wait_complete(0, false, &[queue("derived")]));
        assert!(!rebuild_wait_complete(1, false, &[]));
        assert!(!rebuild_wait_complete(0, true, &[]));
    }
}
