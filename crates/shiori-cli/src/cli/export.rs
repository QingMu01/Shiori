//! `shiori export create|list|get` and delivery records.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;
use shiori_api::{
    ApiClient, DeliveriesGetParams, DeliveriesListParams, DeliveryStatus, DeliverySummary,
    DeliveryView, ExportSubmitResult, GetJobParams, JobStatus, JobView,
};

use super::args::ExportCommands;
use super::jobs::print_job_human;
use super::{
    CliError, admin_client, client_error_message, load_items_value, load_json_or_file, print_json,
};

fn parse_delivery_status(text: &str) -> Result<DeliveryStatus, CliError> {
    match text {
        "queued" => Ok(DeliveryStatus::Queued),
        "running" => Ok(DeliveryStatus::Running),
        "delivered" => Ok(DeliveryStatus::Delivered),
        "failed" => Ok(DeliveryStatus::Failed),
        other => Err(CliError::with_code(
            format!("invalid delivery status `{other}`"),
            2,
        )),
    }
}

fn delivery_status_name(status: DeliveryStatus) -> &'static str {
    status.as_str()
}

pub(crate) fn wait_for_terminal_job(
    client: &mut ApiClient,
    job_id: &str,
) -> Result<JobView, CliError> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let job = client
            .jobs_get(&GetJobParams {
                job_id: job_id.to_string(),
            })
            .map_err(|error| CliError::new(client_error_message(error)))?;
        if job.status.is_terminal() {
            return Ok(job);
        }
        if Instant::now() >= deadline {
            return Err(CliError::with_code("timed out waiting for job", 1));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn print_delivery_summary(summary: &DeliverySummary) {
    println!("delivery_id={}", summary.delivery_id);
    println!("job_id={}", summary.job_id);
    println!("status={}", delivery_status_name(summary.status));
    println!("target_path={}", summary.target_path);
    println!(
        "processor={}@{}",
        summary.processor.id, summary.processor.version
    );
    println!(
        "item_count={} output_count={} total_bytes={}",
        summary.item_count, summary.output_count, summary.total_bytes
    );
    println!("created_at={}", summary.created_at);
    if let Some(started_at) = &summary.started_at {
        println!("started_at={started_at}");
    }
    if let Some(delivered_at) = &summary.delivered_at {
        println!("delivered_at={delivered_at}");
    }
    if let Some(failed_at) = &summary.failed_at {
        println!("failed_at={failed_at}");
    }
    if let Some(manifest_schema) = &summary.manifest_schema {
        println!("manifest_schema={manifest_schema}");
    }
    if let Some(manifest_sha256) = &summary.manifest_sha256 {
        println!("manifest_sha256={manifest_sha256}");
    }
    if let Some(manifest_size_bytes) = summary.manifest_size_bytes {
        println!("manifest_size_bytes={manifest_size_bytes}");
    }
    if let Some(error) = &summary.error {
        let reason = error
            .details
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or(&error.message);
        println!("error={}:{}", error.code.as_str(), reason);
    }
}

pub(crate) fn cmd_export(
    runtime_dir: &Path,
    json_output: bool,
    command: ExportCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        ExportCommands::Create {
            items,
            target_dir,
            relative_dir,
            spec,
            wait,
            idempotency_key,
        } => {
            let items_value = load_items_value(&items, "items", "items")?;
            let mut params = serde_json::Map::new();
            params.insert("target_dir".to_string(), Value::String(target_dir));
            if let Some(relative_dir) = relative_dir {
                params.insert("relative_dir".to_string(), Value::String(relative_dir));
            }
            if let Some(spec) = spec {
                params.insert("spec".to_string(), load_json_or_file(&spec, "spec")?);
            }
            params.insert("items".to_string(), Value::Array(items_value));
            let result: ExportSubmitResult = client
                .call_with_key(
                    "assets.export",
                    &Value::Object(params),
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if wait {
                let job = wait_for_terminal_job(&mut client, &result.job_id)?;
                if json_output {
                    let value = serde_json::to_value(&job)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_job_human(&job);
                }
                if job.status != JobStatus::Succeeded {
                    return Err(CliError::new(format!(
                        "export job failed: {}",
                        result.job_id
                    )));
                }
            } else if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("job_id={}", result.job_id);
                println!("delivery_id={}", result.delivery_id);
                println!("status={}", result.status.as_str());
                println!("target_path={}", result.target_path);
                println!("items={}", result.items.len());
            }
        }
        ExportCommands::List {
            status,
            limit,
            cursor,
        } => {
            let status = status.as_deref().map(parse_delivery_status).transpose()?;
            let result = client
                .deliveries_list(&DeliveriesListParams {
                    status,
                    limit,
                    cursor,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if result.deliveries.is_empty() {
                println!("No deliveries");
            } else {
                for delivery in &result.deliveries {
                    let mut line = format!(
                        "{}  {}  {}  target_path={}  items={}  outputs={}  bytes={}  created={}",
                        delivery.delivery_id,
                        delivery.job_id,
                        delivery_status_name(delivery.status),
                        delivery.target_path,
                        delivery.item_count,
                        delivery.output_count,
                        delivery.total_bytes,
                        delivery.created_at
                    );
                    if let Some(sha) = &delivery.manifest_sha256 {
                        line.push_str(&format!("  manifest_sha256={sha}"));
                    }
                    if let Some(error) = &delivery.error {
                        let reason = error
                            .details
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or(&error.message);
                        line.push_str(&format!("  error={}:{}", error.code.as_str(), reason));
                    }
                    println!("{line}");
                }
                if let Some(cursor) = &result.next_cursor {
                    println!("Next cursor: {cursor}");
                }
            }
        }
        ExportCommands::Get {
            delivery_id,
            include_manifest,
        } => {
            let result: DeliveryView = client
                .deliveries_get(&DeliveriesGetParams {
                    delivery_id,
                    include_manifest: include_manifest.then_some(true),
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_delivery_summary(&result.delivery);
                if let Some(manifest_json) = &result.manifest_json {
                    println!("manifest_json={manifest_json}");
                }
            }
        }
    }
    Ok(())
}
