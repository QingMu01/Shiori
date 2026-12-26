//! `shiori analysis provider|settings|policy|batch|coverage|usage|capabilities|switch|index`.

use std::path::Path;
use std::time::{Duration, Instant};

use shiori_api::{
    AnalysisBatchByClassParams, AnalysisBatchParams, AnalysisBatchPreviewResult,
    AnalysisBatchSubmitResult, AnalysisCapabilitiesParams, AnalysisCapabilitiesResult,
    AnalysisCompareParams, AnalysisCompareSample, AnalysisCompareSelector, AnalysisCoverageParams,
    AnalysisCoverageResult, AnalysisHeadSelector, AnalysisIndexStatusParams,
    AnalysisIndexStatusResult, AnalysisPolicy, AnalysisPolicyListResult,
    AnalysisProviderDeployment, AnalysisProviderKind, AnalysisSwitchActivateParams,
    AnalysisSwitchParams, AnalysisSwitchPreviewResult, AnalysisSwitchRollbackParams,
    AnalysisSwitchRollbackResult, AnalysisSwitchSubmitResult, AnalysisSwitchTarget,
    AnalysisTrigger, AnalysisUsageParams, AnalysisUsageResult, AnalysisWindow, AssetClass,
    GetAnalysisPolicyParams, GetJobParams, IndexHeadView, RemoveAnalysisProviderParams,
    SetAnalysisProviderParams, SetAnalysisSettingsParams, TaskKind,
};

use super::args::{
    AnalysisCommands, AnalysisIndexCommands, AnalysisPolicyCommands, AnalysisProviderCommands,
    AnalysisProviderSetArgs, AnalysisSettingsCommands, AnalysisSwitchCommands,
};
use super::jobs::print_job_human;
use super::{
    CliError, admin_client, client_error_message, load_items_value, load_json_or_file, print_json,
};

pub(crate) fn parse_batch_class(value: &str) -> Result<AssetClass, String> {
    match value {
        "static_image" => Ok(AssetClass::StaticImage),
        "frame_sequence" => Ok(AssetClass::FrameSequence),
        "document" => Ok(AssetClass::Document),
        "timed_media" => Ok(AssetClass::TimedMedia),
        "model" => Ok(AssetClass::Model),
        "bundle" => Ok(AssetClass::Bundle),
        "opaque" => Ok(AssetClass::Opaque),
        _ => Err(
            "expected static_image, frame_sequence, document, timed_media, model, bundle or opaque"
                .to_owned(),
        ),
    }
}

fn parse_task_kind_arg(value: &str) -> Result<TaskKind, CliError> {
    match value {
        "semantic_analysis" => Ok(TaskKind::SemanticAnalysis),
        "text_embedding" => Ok(TaskKind::TextEmbedding),
        "visual_embedding" => Ok(TaskKind::VisualEmbedding),
        "ocr" => Ok(TaskKind::Ocr),
        "transcription" => Ok(TaskKind::Transcription),
        other => Err(CliError::new(format!(
            "unknown task_kind `{other}`; expected semantic_analysis, text_embedding, visual_embedding, ocr or transcription"
        ))),
    }
}

fn ensure_switch_task_supported(task_kind: TaskKind) -> Result<(), CliError> {
    if task_kind == TaskKind::Transcription {
        return Err(CliError::with_code(
            "transcription does not use an index head; index switch is only supported for text_embedding and visual_embedding",
            2,
        ));
    }
    Ok(())
}

fn parse_provider_kind(value: &str) -> Result<AnalysisProviderKind, CliError> {
    match value {
        "http_json" => Ok(AnalysisProviderKind::HttpJson),
        other => Err(CliError::new(format!(
            "unknown provider kind `{other}`; expected http_json"
        ))),
    }
}

fn parse_deployment(value: &str) -> Result<AnalysisProviderDeployment, CliError> {
    match value {
        "external" => Ok(AnalysisProviderDeployment::External),
        "local" => Ok(AnalysisProviderDeployment::Local),
        "hybrid" => Ok(AnalysisProviderDeployment::Hybrid),
        other => Err(CliError::new(format!(
            "unknown deployment `{other}`; expected external, local or hybrid"
        ))),
    }
}

fn parse_trigger(value: &str) -> Result<AnalysisTrigger, CliError> {
    match value {
        "auto" => Ok(AnalysisTrigger::Auto),
        "manual" => Ok(AnalysisTrigger::Manual),
        "scheduled" => Ok(AnalysisTrigger::Scheduled),
        other => Err(CliError::new(format!(
            "unknown trigger `{other}`; expected auto, manual or scheduled"
        ))),
    }
}

fn parse_windows(values: &[String]) -> Result<Vec<AnalysisWindow>, CliError> {
    let mut windows = Vec::with_capacity(values.len());
    for value in values {
        let Some((start, end)) = value.split_once('-') else {
            return Err(CliError::new(format!(
                "window `{value}` must use HH:MM-HH:MM"
            )));
        };
        windows.push(AnalysisWindow {
            start_local: start.to_string(),
            end_local: end.to_string(),
        });
    }
    Ok(windows)
}

fn print_policy_human(policy: &AnalysisPolicy) {
    let windows = policy
        .windows
        .as_deref()
        .map(|windows| {
            windows
                .iter()
                .map(|window| format!("{}-{}", window.start_local, window.end_local))
                .collect::<Vec<_>>()
                .join(",")
        })
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "-".to_string());
    println!(
        "{} enabled={} trigger={} windows={} outbound_authorized={} provider_id={}",
        policy.task_kind.as_str(),
        policy.enabled,
        policy.trigger.as_str(),
        windows,
        policy.outbound_authorized,
        policy.provider_id.as_deref().unwrap_or("-")
    );
}

pub(crate) fn cmd_analysis(
    runtime_dir: &Path,
    json_output: bool,
    command: AnalysisCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        AnalysisCommands::Provider { command } => match command {
            AnalysisProviderCommands::Set(args) => {
                let AnalysisProviderSetArgs {
                    provider_id,
                    kind,
                    endpoint,
                    model,
                    version,
                    capabilities,
                    cost_cents_per_call,
                    api_key_env,
                    enabled,
                    deployment,
                    local_capabilities,
                    shared_image_text_space,
                } = *args;
                let capabilities = capabilities
                    .iter()
                    .map(|value| match value.as_str() {
                        "multimodal_rerank" => Ok(TaskKind::MultimodalRerank),
                        _ => parse_task_kind_arg(value),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let local_capabilities = local_capabilities
                    .iter()
                    .map(|value| parse_task_kind_arg(value))
                    .collect::<Result<Vec<_>, _>>()?;
                let params = SetAnalysisProviderParams {
                    provider_id,
                    kind: parse_provider_kind(&kind)?,
                    endpoint,
                    model,
                    version,
                    capabilities,
                    cost_cents_per_call,
                    api_key_env,
                    enabled,
                    deployment: parse_deployment(&deployment)?,
                    local_capabilities,
                    shared_image_text_space,
                };
                let result = client
                    .analysis_provider_set(&params, None)
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    let local = if result.provider.local_capabilities.is_empty() {
                        "-".to_string()
                    } else {
                        result
                            .provider
                            .local_capabilities
                            .iter()
                            .map(|task| task.as_str())
                            .collect::<Vec<_>>()
                            .join(",")
                    };
                    println!(
                        "Provider {} configured: {} {}@{} enabled={} cost={}c deployment={} local_capabilities={} shared_image_text_space={}",
                        result.provider.provider_id,
                        result.provider.kind.as_str(),
                        result.provider.model,
                        result.provider.version,
                        result.provider.enabled,
                        result.provider.cost_cents_per_call,
                        result.provider.deployment.as_str(),
                        local,
                        result.provider.shared_image_text_space
                    );
                }
                Ok(())
            }
            AnalysisProviderCommands::List => {
                let result = client
                    .analysis_provider_list()
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else if result.providers.is_empty() {
                    println!("No analysis providers configured");
                } else {
                    for provider in &result.providers {
                        let capabilities = provider
                            .capabilities
                            .iter()
                            .map(|capability| capability.as_str())
                            .collect::<Vec<_>>()
                            .join(",");
                        let local = if provider.local_capabilities.is_empty() {
                            "-".to_string()
                        } else {
                            provider
                                .local_capabilities
                                .iter()
                                .map(|task| task.as_str())
                                .collect::<Vec<_>>()
                                .join(",")
                        };
                        println!(
                            "{} kind={} {}@{} capabilities={} cost={}c enabled={} api_key_env={} deployment={} local_capabilities={} shared_image_text_space={}",
                            provider.provider_id,
                            provider.kind.as_str(),
                            provider.model,
                            provider.version,
                            capabilities,
                            provider.cost_cents_per_call,
                            provider.enabled,
                            provider.api_key_env.as_deref().unwrap_or("-"),
                            provider.deployment.as_str(),
                            local,
                            provider.shared_image_text_space
                        );
                    }
                }
                Ok(())
            }
            AnalysisProviderCommands::Remove { provider_id } => {
                let result = client
                    .analysis_provider_remove(&RemoveAnalysisProviderParams { provider_id }, None)
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    println!("Provider {} removed={}", result.provider_id, result.removed);
                }
                Ok(())
            }
        },
        AnalysisCommands::Settings { command } => match command {
            AnalysisSettingsCommands::Get => {
                let settings = client
                    .analysis_settings_get()
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&settings)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    println!("Timezone: {}", settings.timezone);
                    println!("Daily budget: {} cents", settings.daily_budget_cents);
                    println!("Max concurrency: {}", settings.max_concurrency);
                }
                Ok(())
            }
            AnalysisSettingsCommands::Set {
                timezone,
                daily_budget_cents,
                max_concurrency,
            } => {
                let params = SetAnalysisSettingsParams {
                    timezone,
                    daily_budget_cents,
                    max_concurrency,
                };
                let settings = client
                    .analysis_settings_set(&params, None)
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&settings)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    println!(
                        "Timezone: {}  Daily budget: {} cents  Max concurrency: {}",
                        settings.timezone, settings.daily_budget_cents, settings.max_concurrency
                    );
                }
                Ok(())
            }
        },
        AnalysisCommands::Policy { command } => match command {
            AnalysisPolicyCommands::Get { task_kind } => {
                let policy = client
                    .analysis_policy_get(&GetAnalysisPolicyParams {
                        task_kind: parse_task_kind_arg(&task_kind)?,
                    })
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&policy)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_policy_human(&policy);
                }
                Ok(())
            }
            AnalysisPolicyCommands::List => {
                let result: AnalysisPolicyListResult = client
                    .analysis_policy_list()
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    for policy in &result.policies {
                        print_policy_human(policy);
                    }
                }
                Ok(())
            }
            AnalysisPolicyCommands::Set {
                task_kind,
                enabled,
                trigger,
                windows,
                provider_id,
                outbound_authorized,
            } => {
                let task_kind = parse_task_kind_arg(&task_kind)?;
                let trigger = parse_trigger(&trigger)?;
                let windows = if windows.is_empty() {
                    None
                } else {
                    Some(parse_windows(&windows)?)
                };
                let params = AnalysisPolicy {
                    task_kind,
                    enabled: enabled.unwrap_or(false),
                    trigger,
                    windows,
                    provider_id,
                    outbound_authorized: outbound_authorized.unwrap_or(false),
                };
                let policy = client
                    .analysis_policy_set(&params, None)
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&policy)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_policy_human(&policy);
                }
                Ok(())
            }
        },
        AnalysisCommands::Preview {
            task_kind,
            asset_ids,
            asset_class,
            collection_id,
            retry_failed,
        } => {
            let task_kind = parse_task_kind_arg(&task_kind)?;
            let result: AnalysisBatchPreviewResult = if let Some(asset_class) = asset_class {
                client.analysis_batch_preview_by_class(&AnalysisBatchByClassParams {
                    task_kind,
                    asset_class,
                    retry_failed: Some(retry_failed),
                })
            } else {
                client.analysis_batch_preview(&AnalysisBatchParams {
                    task_kind,
                    asset_ids: (!asset_ids.is_empty()).then_some(asset_ids),
                    asset_class: None,
                    collection_id,
                    retry_failed: Some(retry_failed),
                })
            }
            .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("Task: {}", result.task_kind.as_str());
                println!(
                    "Eligible assets: {}  pending units: {}  reusable: {}  restricted: {}",
                    result.eligible_assets,
                    result.pending_units,
                    result.reusable_units,
                    result.restricted_units
                );
                println!(
                    "Estimated calls: {}  estimated cost: {} cents",
                    result.estimated_calls, result.estimated_cost_cents
                );
                if let Some(reason) = &result.wait_reason {
                    println!("Wait reason: {reason}");
                }
                for excluded in &result.excluded {
                    println!("Excluded {} ({})", excluded.asset_id, excluded.reason);
                }
            }
            Ok(())
        }
        AnalysisCommands::Submit {
            task_kind,
            asset_ids,
            asset_class,
            collection_id,
            retry_failed,
            wait,
            idempotency_key,
        } => {
            let task_kind = parse_task_kind_arg(&task_kind)?;
            let result: AnalysisBatchSubmitResult = if let Some(asset_class) = asset_class {
                client.analysis_batch_submit_by_class(
                    &AnalysisBatchByClassParams {
                        task_kind,
                        asset_class,
                        retry_failed: Some(retry_failed),
                    },
                    idempotency_key.as_deref(),
                )
            } else {
                client.analysis_batch_submit(
                    &AnalysisBatchParams {
                        task_kind,
                        asset_ids: (!asset_ids.is_empty()).then_some(asset_ids),
                        asset_class: None,
                        collection_id,
                        retry_failed: Some(retry_failed),
                    },
                    idempotency_key.as_deref(),
                )
            }
            .map_err(|error| CliError::new(client_error_message(error)))?;
            if wait {
                let deadline = Instant::now() + Duration::from_secs(60);
                loop {
                    let job = client
                        .jobs_get(&GetJobParams {
                            job_id: result.job_id.clone(),
                        })
                        .map_err(|error| CliError::new(client_error_message(error)))?;
                    if job.status.is_terminal() || Instant::now() >= deadline {
                        if json_output {
                            let value = serde_json::to_value(&job).map_err(|error| {
                                CliError::new(format!("JSON encode failed: {error}"))
                            })?;
                            print_json(&value)?;
                        } else {
                            print_job_human(&job);
                        }
                        if !job.status.is_terminal() {
                            return Err(CliError::with_code("timed out waiting for job", 1));
                        }
                        return Ok(());
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "Analysis batch queued: job {} task={} units={} reused={} estimated={}c",
                    result.job_id,
                    result.task_kind.as_str(),
                    result.unit_count,
                    result.reused_count,
                    result.estimated_cost_cents
                );
            }
            Ok(())
        }
        AnalysisCommands::Coverage {
            asset_ids,
            collection_id,
        } => {
            let params = AnalysisCoverageParams {
                asset_ids: if asset_ids.is_empty() {
                    None
                } else {
                    Some(asset_ids)
                },
                collection_id,
            };
            let result: AnalysisCoverageResult = client
                .analysis_coverage(&params)
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "Active assets: {}  authoritative descriptions: {}/{}  authoritative tags: {}/{}  machine suggestions: {}/{}",
                    result.total_active,
                    result.authoritative_descriptions.covered,
                    result.authoritative_descriptions.total,
                    result.authoritative_tags.covered,
                    result.authoritative_tags.total,
                    result.machine_suggestions.assets_with_suggestions,
                    result.machine_suggestions.total
                );
                if let Some(collection_id) = &result.collection_id {
                    println!("Collection: {collection_id}");
                }
                for task in &result.tasks {
                    println!(
                        "{} covered={} partial={} waiting={} failed={} pending={} units={} (queued={} running={} succeeded={} failed={} unknown={} skipped={})",
                        task.task_kind.as_str(),
                        task.covered_assets,
                        task.partial_assets,
                        task.waiting_assets,
                        task.failed_assets,
                        task.pending_assets,
                        task.units_total,
                        task.units_queued,
                        task.units_running,
                        task.units_succeeded,
                        task.units_failed,
                        task.units_unknown,
                        task.units_skipped
                    );
                    for (reason, count) in &task.waiting {
                        println!("  waiting {reason}: {count}");
                    }
                }
                for partial in &result.visual_partial_sequences {
                    println!(
                        "visual_partial {}@{} frames {}/{}",
                        partial.asset_id,
                        partial.version_id,
                        partial.processed_frames,
                        partial.applicable_frames
                    );
                }
                for partial in &result.ocr_partial_sequences {
                    println!(
                        "ocr_partial {}@{} frames {}/{}",
                        partial.asset_id,
                        partial.version_id,
                        partial.processed_frames,
                        partial.applicable_frames
                    );
                }
                for partial in &result.semantic_partial_sequences {
                    let intervals = partial
                        .coverage_intervals
                        .iter()
                        .map(|interval| format!("{}-{}", interval.start_index, interval.end_index))
                        .collect::<Vec<_>>()
                        .join(",");
                    println!(
                        "semantic_partial {}@{} frames {}/{} segments {}/{} intervals=[{}] frames_seen={}",
                        partial.asset_id,
                        partial.version_id,
                        partial.processed_frames,
                        partial.applicable_frames,
                        partial.processed_segments,
                        partial.applicable_segments,
                        intervals,
                        partial.frames_seen.join(",")
                    );
                }
            }
            Ok(())
        }
        AnalysisCommands::Usage { day } => {
            let result: AnalysisUsageResult =
                client
                    .analysis_usage(&AnalysisUsageParams { day })
                    .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "Day: {} ({})  budget={}c spent={}c reserved={}c remaining={}c",
                    result.day,
                    result.timezone,
                    result.daily_budget_cents,
                    result.spent_cents,
                    result.reserved_cents,
                    result.remaining_cents
                );
                for entry in &result.entries {
                    let failure = entry
                        .failure_reason
                        .as_deref()
                        .map(|reason| format!(" failure_reason={reason}"))
                        .unwrap_or_default();
                    println!(
                        "  {} {} status={} cost={}c provider={} model={}@{}{}",
                        entry.created_at,
                        entry.task_kind.as_str(),
                        entry.status,
                        entry.cost_cents,
                        entry.provider_id,
                        entry.model,
                        entry.model_version,
                        failure
                    );
                }
            }
            Ok(())
        }
        AnalysisCommands::Capabilities => {
            let result: AnalysisCapabilitiesResult = client
                .analysis_capabilities(&AnalysisCapabilitiesParams {})
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_analysis_capabilities_human(&result);
            }
            Ok(())
        }
        AnalysisCommands::Switch { command } => match command {
            AnalysisSwitchCommands::Preview {
                targets,
                asset_ids,
                asset_class,
                collection_id,
                retry_failed,
            } => {
                let targets = parse_switch_targets(&targets)?;
                for target in &targets {
                    ensure_switch_task_supported(target.task_kind)?;
                }
                let params = AnalysisSwitchParams {
                    targets,
                    asset_ids: (!asset_ids.is_empty()).then_some(asset_ids),
                    asset_class,
                    collection_id,
                    retry_failed: Some(retry_failed),
                };
                let result: AnalysisSwitchPreviewResult =
                    client
                        .analysis_switch_preview(&params)
                        .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_switch_preview_human(&result);
                }
                Ok(())
            }
            AnalysisSwitchCommands::Submit {
                targets,
                asset_ids,
                asset_class,
                collection_id,
                retry_failed,
                idempotency_key,
            } => {
                let targets = parse_switch_targets(&targets)?;
                for target in &targets {
                    ensure_switch_task_supported(target.task_kind)?;
                }
                let params = AnalysisSwitchParams {
                    targets,
                    asset_ids: (!asset_ids.is_empty()).then_some(asset_ids),
                    asset_class,
                    collection_id,
                    retry_failed: Some(retry_failed),
                };
                let result: AnalysisSwitchSubmitResult = client
                    .analysis_switch_submit(&params, idempotency_key.as_deref())
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    for target in &result.targets {
                        let submit = &target.submit;
                        println!(
                            "Switch build queued: job={} task={} provider={} model={}@{} space_id={} status={} units={} reused={} estimated={}c",
                            submit.job_id,
                            target.task_kind.as_str(),
                            target.provider_id,
                            target.model,
                            target.model_version,
                            target.space_id,
                            submit.status.as_str(),
                            submit.unit_count,
                            submit.reused_count,
                            submit.estimated_cost_cents
                        );
                    }
                }
                Ok(())
            }
            AnalysisSwitchCommands::Activate {
                task_kind,
                provider_id,
                expected_generation,
                allow_partial,
                idempotency_key,
            } => {
                let task_kind = parse_task_kind_arg(&task_kind)?;
                ensure_switch_task_supported(task_kind)?;
                let params = AnalysisSwitchActivateParams {
                    task_kind,
                    provider_id,
                    expected_generation,
                    allow_partial: allow_partial.then_some(true),
                };
                let result: IndexHeadView = client
                    .analysis_switch_activate(&params, idempotency_key.as_deref())
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_index_head_human("Head", &result);
                }
                Ok(())
            }
            AnalysisSwitchCommands::Rollback {
                task_kind,
                expected_generation,
                idempotency_key,
            } => {
                let task_kind = parse_task_kind_arg(&task_kind)?;
                ensure_switch_task_supported(task_kind)?;
                let params = AnalysisSwitchRollbackParams {
                    task_kind,
                    expected_generation,
                };
                let result: AnalysisSwitchRollbackResult = client
                    .analysis_switch_rollback(&params, idempotency_key.as_deref())
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else if let Some(head) = &result.head {
                    print_index_head_human("Head", head);
                } else {
                    println!(
                        "Rollback task={} fallback_to_policy={} (no active head)",
                        result.task_kind.as_str(),
                        result.fallback_to_policy
                    );
                }
                Ok(())
            }
        },
        AnalysisCommands::Index { command } => match command {
            AnalysisIndexCommands::Status { task_kind } => {
                let params = AnalysisIndexStatusParams {
                    task_kind: task_kind.as_deref().map(parse_task_kind_arg).transpose()?,
                };
                let result: AnalysisIndexStatusResult = client
                    .analysis_index_status(&params)
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_index_status_human(&result);
                }
                Ok(())
            }
            AnalysisIndexCommands::Compare {
                task_kind,
                provider_ids,
                from,
                to,
                samples,
                limit,
            } => {
                if !provider_ids.is_empty() && (from.is_some() || to.is_some()) {
                    return Err(CliError::new(
                        "--provider-ids cannot be combined with --from/--to",
                    ));
                }
                let (from, to) = if !provider_ids.is_empty() {
                    if provider_ids.len() != 2 {
                        return Err(CliError::new(
                            "--provider-ids requires exactly two IDs (from,to)",
                        ));
                    }
                    (
                        AnalysisCompareSelector {
                            provider_id: Some(provider_ids[0].clone()),
                            generation: None,
                            head: None,
                        },
                        AnalysisCompareSelector {
                            provider_id: Some(provider_ids[1].clone()),
                            generation: None,
                            head: None,
                        },
                    )
                } else {
                    match (from.as_deref(), to.as_deref()) {
                        (Some(from), Some(to)) => (
                            parse_compare_selector(from, "--from")?,
                            parse_compare_selector(to, "--to")?,
                        ),
                        _ => {
                            return Err(CliError::new(
                                "specify --provider-ids ID,ID or both --from and --to",
                            ));
                        }
                    }
                };
                let task_kind = parse_task_kind_arg(&task_kind)?;
                ensure_switch_task_supported(task_kind)?;
                let params = AnalysisCompareParams {
                    task_kind,
                    from,
                    to,
                    samples: parse_compare_samples(&samples)?,
                    limit,
                };
                let result = client
                    .analysis_index_compare(&params)
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_index_compare_human(&result);
                }
                Ok(())
            }
        },
    }
}

fn print_index_head_human(label: &str, head: &IndexHeadView) {
    let switch_job = head
        .active
        .switch_job_id
        .as_ref()
        .map(|job_id| format!(" switch_job_id={job_id}"))
        .unwrap_or_default();
    println!(
        "{label} task={} provider={} model={}@{} generation={} space_id={} activated_at={}{}",
        head.task_kind.as_str(),
        head.active.provider_id,
        head.active.model,
        head.active.model_version,
        head.active.generation,
        head.active.space_id,
        head.active.activated_at,
        switch_job
    );
    if let Some(previous) = &head.previous {
        println!(
            "  previous provider={} model={}@{} generation={} space_id={} activated_at={}",
            previous.provider_id,
            previous.model,
            previous.model_version,
            previous.generation,
            previous.space_id,
            previous.activated_at
        );
    }
}

fn print_analysis_capabilities_human(result: &AnalysisCapabilitiesResult) {
    for provider in &result.providers {
        let local_tasks = provider
            .tasks
            .iter()
            .filter(|task| task.locality.as_str() == "local")
            .map(|task| task.task_kind.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let external_tasks = provider
            .tasks
            .iter()
            .filter(|task| task.locality.as_str() == "external")
            .map(|task| task.task_kind.as_str())
            .collect::<Vec<_>>()
            .join(",");
        println!(
            "Provider {} deployment={} enabled={} model={}@{} shared_image_text_space={} local_tasks=[{}] external_tasks=[{}]",
            provider.provider_id,
            provider.deployment.as_str(),
            provider.enabled,
            provider.model,
            provider.model_version,
            provider.shared_image_text_space,
            local_tasks,
            external_tasks
        );
        for task in &provider.tasks {
            let dimensions = task
                .dimensions
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",");
            println!(
                "  task {} locality={} requires_outbound={} space_id={} dimensions=[{}] dimension_consistent={}",
                task.task_kind.as_str(),
                task.locality.as_str(),
                task.requires_outbound,
                task.space_id.as_deref().unwrap_or("-"),
                dimensions,
                task.dimension_consistent
            );
        }
    }
    for task in &result.tasks {
        let generation = task
            .active_head_generation
            .map(|value| value.to_string())
            .unwrap_or_else(|| "-".to_string());
        println!(
            "Task {} provider_state={} provider={} model={}@{} space_id={} head_generation={} local={} requires_outbound={}",
            task.task_kind.as_str(),
            task.provider_state,
            task.active_provider_id.as_deref().unwrap_or("-"),
            task.active_model.as_deref().unwrap_or("-"),
            task.active_model_version.as_deref().unwrap_or("-"),
            task.active_space_id.as_deref().unwrap_or("-"),
            generation,
            task.local,
            task.requires_outbound
        );
    }
    for head in &result.active_heads {
        print_index_head_human("Active head", head);
    }
    println!(
        "Summary: total_active={} semantic_indexed={} text_vector_indexed={} visual_vector_indexed={}",
        result.summary.total_active,
        result.summary.semantic_indexed,
        result.summary.text_vector_indexed,
        result.summary.visual_vector_indexed
    );
    for coverage in &result.summary.task_coverage {
        println!(
            "  coverage {} covered={} partial={} waiting={} failed={} pending={} total={}",
            coverage.task_kind.as_str(),
            coverage.covered_assets,
            coverage.partial_assets,
            coverage.waiting_assets,
            coverage.failed_assets,
            coverage.pending_assets,
            coverage.total_active
        );
    }
}

fn print_switch_preview_human(result: &AnalysisSwitchPreviewResult) {
    for target in &result.targets {
        let generation = target
            .current_generation
            .map(|value| value.to_string())
            .unwrap_or_else(|| "-".to_string());
        println!(
            "Target task={} provider={} model={}@{} space_id={} current_generation={} eligible_assets={} pending_units={} reusable_units={} restricted_units={} estimated_calls={} estimated_cost_cents={} external_calls={} local_calls={} wait_reason={}",
            target.task_kind.as_str(),
            target.provider_id,
            target.model,
            target.model_version,
            target.space_id,
            generation,
            target.eligible_assets,
            target.pending_units,
            target.reusable_units,
            target.restricted_units,
            target.estimated_calls,
            target.estimated_cost_cents,
            target.external_calls,
            target.local_calls,
            target.wait_reason.as_deref().unwrap_or("-")
        );
        for excluded in &target.excluded {
            println!("  Excluded {} ({})", excluded.asset_id, excluded.reason);
        }
    }
    println!(
        "Summary: targets={} eligible_assets={} pending_units={} reusable_units={} restricted_units={} estimated_calls={} estimated_cost_cents={} external_calls={} local_calls={}",
        result.summary.targets,
        result.summary.eligible_assets,
        result.summary.pending_units,
        result.summary.reusable_units,
        result.summary.restricted_units,
        result.summary.estimated_calls,
        result.summary.estimated_cost_cents,
        result.summary.external_calls,
        result.summary.local_calls
    );
}

fn print_index_status_human(result: &AnalysisIndexStatusResult) {
    println!(
        "Usage today: day={} external_calls={} external_spent_cents={} local_calls={} local_spent_cents={}",
        result.usage_today.day,
        result.usage_today.external_calls,
        result.usage_today.external_spent_cents,
        result.usage_today.local_calls,
        result.usage_today.local_spent_cents
    );
    for status in &result.heads {
        match &status.head {
            Some(head) => print_index_head_human("Head", head),
            None => println!(
                "Head task={} none (policy resolution)",
                status.task_kind.as_str()
            ),
        }
        if let Some(build) = &status.build_job {
            println!(
                "  build_job job={} status={} progress={}/{} provider={} model={}@{} space_id={}",
                build.job_id,
                build.status.as_str(),
                build.progress.completed,
                build.progress.total,
                build.provider_id,
                build.model,
                build.model_version,
                build.space_id
            );
        }
        if let Some(coverage) = &status.coverage {
            println!(
                "  coverage total={} applicable={} covered={} partial={} pending={}",
                coverage.total_active,
                coverage.applicable_assets,
                coverage.covered_assets,
                coverage.partial_assets,
                coverage.pending_assets
            );
        }
        if let Some(coverage) = &status.previous_coverage {
            println!(
                "  previous_coverage total={} applicable={} covered={} partial={} pending={}",
                coverage.total_active,
                coverage.applicable_assets,
                coverage.covered_assets,
                coverage.partial_assets,
                coverage.pending_assets
            );
        }
    }
    for space in &result.spaces {
        let tasks = space
            .tasks
            .iter()
            .map(|task| task.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let dimensions = space
            .dimensions
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        println!(
            "Space {} provider={} model={}@{} tasks=[{}] shared_image_text_space={} active={} previous={} dimensions=[{}] dimension_consistent={}",
            space.space_id,
            space.provider_id,
            space.model,
            space.model_version,
            tasks,
            space.shared_image_text_space,
            space.active,
            space.previous,
            dimensions,
            space.dimension_consistent
        );
        for coverage in &space.coverage {
            println!(
                "  coverage {} total={} applicable={} covered={} partial={} pending={}",
                coverage.task_kind.as_str(),
                coverage.total_active,
                coverage.applicable_assets,
                coverage.covered_assets,
                coverage.partial_assets,
                coverage.pending_assets
            );
        }
        let usage = &space.usage;
        println!(
            "  usage calls={} succeeded={} failed={} unknown={} reserved={} cost_cents={} external_calls={} local_calls={} external_cost_cents={} local_cost_cents={}",
            usage.total_calls,
            usage.succeeded_calls,
            usage.failed_calls,
            usage.unknown_calls,
            usage.reserved_calls,
            usage.cost_cents,
            usage.external_calls,
            usage.local_calls,
            usage.external_cost_cents,
            usage.local_cost_cents
        );
    }
}

fn format_metric(value: Option<f64>) -> String {
    value
        .map(|value| format!("{value:.4}"))
        .unwrap_or_else(|| "-".to_string())
}

fn print_index_compare_human(result: &shiori_api::AnalysisIndexCompareResult) {
    let from_generation = result
        .from
        .generation
        .map(|value| value.to_string())
        .unwrap_or_else(|| "-".to_string());
    let to_generation = result
        .to
        .generation
        .map(|value| value.to_string())
        .unwrap_or_else(|| "-".to_string());
    println!(
        "Compare task={} k={} sample_hash={}",
        result.task_kind.as_str(),
        result.k,
        result.sample_hash
    );
    println!(
        "From: provider={} model={}@{} space_id={} generation={}",
        result.from.provider_id,
        result.from.model,
        result.from.model_version,
        result.from.space_id,
        from_generation
    );
    println!(
        "To: provider={} model={}@{} space_id={} generation={}",
        result.to.provider_id,
        result.to.model,
        result.to.model_version,
        result.to.space_id,
        to_generation
    );
    for (label, metrics) in [
        ("From metrics", &result.from_metrics),
        ("To metrics", &result.to_metrics),
    ] {
        println!(
            "{label}: queries={} recall_at_k={} mrr={} ndcg_at_k={} no_result_accuracy={} hard_constraint_violations={} provider_calls={} cost_cents={}",
            metrics.queries,
            format_metric(metrics.recall_at_k),
            format_metric(Some(metrics.mrr)),
            format_metric(metrics.ndcg_at_k),
            format_metric(Some(metrics.no_result_accuracy)),
            metrics.hard_constraint_violations,
            metrics.provider_calls,
            metrics.cost_cents
        );
    }
    println!(
        "Delta: recall_at_k={} mrr={} ndcg_at_k={} no_result_accuracy={} hard_constraint_violations={} provider_calls={} cost_cents={}",
        format_metric(result.delta.recall_at_k),
        format_metric(Some(result.delta.mrr)),
        format_metric(result.delta.ndcg_at_k),
        format_metric(Some(result.delta.no_result_accuracy)),
        result.delta.hard_constraint_violations,
        result.delta.provider_calls,
        result.delta.cost_cents
    );
    for note in &result.notes {
        println!("Note: {note}");
    }
}

fn parse_switch_targets(raw: &str) -> Result<Vec<AnalysisSwitchTarget>, CliError> {
    load_items_value(raw, "targets", "targets")?
        .into_iter()
        .map(|value| {
            serde_json::from_value::<AnalysisSwitchTarget>(value)
                .map_err(|error| CliError::new(format!("invalid switch target: {error}")))
        })
        .collect()
}

fn parse_compare_samples(raw: &str) -> Result<Vec<AnalysisCompareSample>, CliError> {
    load_items_value(raw, "samples", "samples")?
        .into_iter()
        .map(|value| {
            serde_json::from_value::<AnalysisCompareSample>(value)
                .map_err(|error| CliError::new(format!("invalid compare sample: {error}")))
        })
        .collect()
}

fn parse_compare_selector(raw: &str, flag: &str) -> Result<AnalysisCompareSelector, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::new(format!("{flag} must not be empty")));
    }
    if trimmed.starts_with('{') || Path::new(trimmed).is_file() {
        let value = load_json_or_file(trimmed, flag)?;
        return serde_json::from_value::<AnalysisCompareSelector>(value)
            .map_err(|error| CliError::new(format!("{flag} is not a valid selector: {error}")));
    }
    if let Some(provider_id) = trimmed.strip_prefix("provider:") {
        let provider_id = provider_id.trim();
        if provider_id.is_empty() {
            return Err(CliError::new(format!(
                "{flag} provider selector must not be empty"
            )));
        }
        return Ok(AnalysisCompareSelector {
            provider_id: Some(provider_id.to_string()),
            generation: None,
            head: None,
        });
    }
    if let Some(head) = trimmed.strip_prefix("head:") {
        let head = match head.trim() {
            "active" => AnalysisHeadSelector::Active,
            "previous" => AnalysisHeadSelector::Previous,
            other => {
                return Err(CliError::new(format!(
                    "{flag} head selector must be active or previous, got `{other}`"
                )));
            }
        };
        return Ok(AnalysisCompareSelector {
            provider_id: None,
            generation: None,
            head: Some(head),
        });
    }
    if let Some(generation) = trimmed.strip_prefix("generation:") {
        let generation = generation.trim().parse::<u32>().map_err(|_| {
            CliError::new(format!(
                "{flag} generation selector must be a positive integer"
            ))
        })?;
        if generation == 0 {
            return Err(CliError::new(format!(
                "{flag} generation selector must be a positive integer"
            )));
        }
        return Ok(AnalysisCompareSelector {
            provider_id: None,
            generation: Some(generation),
            head: None,
        });
    }
    Ok(AnalysisCompareSelector {
        provider_id: Some(trimmed.to_string()),
        generation: None,
        head: None,
    })
}
