//! `shiori asset get|detect|replace-content|set-frame-structure|restore-version|move|trash|restore` and `shiori retention`.

use std::path::Path;

use serde_json::{Value, json};
use shiori_api::{
    AssetGetRequest, AssetsGetParams, ClientError, DetectFrameStructureParams,
    DetectFrameStructureResult, FrameStructureMergeParams, JobStatus, LifecycleBatchParams,
    LifecycleBatchResult, LifecycleItemRequest, MetadataMergeParams, MetadataPatch, MoveAssetItem,
    MoveAssetsParams, MoveAssetsResult, Placement, PurgeBatchResult, PurgeRetentionItem,
    PurgeRetentionParams, ReplaceContentParams, ReplaceContentResult, RestoreVersionParams,
    RestoreVersionResult, RetentionPolicy, SaveAsSubmitResult, SetFrameStructureParams,
    SetFrameStructureResult, SetRetentionPolicyParams,
};

use super::args::{AssetCommands, RetentionCommands};
use super::audit::{
    parse_frame_structure_merge_choices, parse_metadata_merge_choices,
    print_frame_structure_merge_human, print_metadata_merge_human,
};
use super::export::wait_for_terminal_job;
use super::jobs::print_job_human;
use super::upload::{
    frame_structure_candidate_source_name, frame_structure_diff_text, frame_structure_summary_text,
    lifecycle_item_status_name, lifecycle_state_name, move_item_status_name, parse_files_arg,
    parse_frame_structure_arg, print_asset_human, print_plan_human, print_version_brief,
    purge_item_status_name, restore_version_status_name, set_frame_structure_status_name,
    source_selector_parts,
};
use super::{
    CliError, admin_client, client_error_message, load_items_value, load_json_or_file, print_json,
};

fn print_replace_content_human(result: &ReplaceContentResult) {
    println!("Asset: {}", result.asset_id);
    println!("Dry run: {}  Applied: {}", result.dry_run, result.applied);
    println!("Previous version: {}", result.previous_version_id);
    println!("Current version: {}", result.current_version_id);
    if let Some(new_version_id) = &result.new_version_id {
        println!("New version: {new_version_id}");
    }
    if let Some(version) = &result.version {
        print_version_brief(version);
    }
    if let Some(plan) = &result.plan {
        print_plan_human(plan);
    }
    for warning in &result.warnings {
        println!("Warning {}: {}", warning.code, warning.message);
    }
}

fn print_frame_structure_detect_human(result: &DetectFrameStructureResult) {
    println!("Source: {}", result.source);
    println!("Size: {}x{}", result.source_width, result.source_height);
    println!("SHA-256: {}", result.source_sha256);
    println!("Candidates: {}", result.candidates.len());
    for (index, candidate) in result.candidates.iter().enumerate() {
        println!(
            "[{index}] id={} source_kind={} confidence={} label={}",
            candidate.candidate_id,
            frame_structure_candidate_source_name(candidate.source_kind),
            candidate.confidence,
            candidate.label
        );
        println!(
            "    frame_structure={}",
            serde_json::to_string(&candidate.frame_structure).unwrap_or_default()
        );
        println!(
            "    summary: {}",
            frame_structure_summary_text(&candidate.frame_structure_summary)
        );
        for warning in &candidate.warnings {
            println!("    warning {}: {}", warning.code, warning.message);
        }
    }
}

fn print_set_frame_structure_human(result: &SetFrameStructureResult) {
    println!("Asset: {}", result.asset_id);
    println!(
        "Dry run: {}  Applied: {}  Changed: {}",
        result.dry_run, result.applied, result.changed
    );
    println!("Status: {}", set_frame_structure_status_name(result.status));
    println!("Previous version: {}", result.previous_version_id);
    println!("Current version: {}", result.current_version_id);
    if let Some(new_version_id) = &result.new_version_id {
        println!("New version: {new_version_id}");
    }
    if let Some(version) = &result.version {
        print_version_brief(version);
    }
    if let Some(plan) = &result.plan {
        print_plan_human(plan);
    }
    println!("Diff: {}", frame_structure_diff_text(&result.diff));
    for warning in &result.warnings {
        println!("Warning {}: {}", warning.code, warning.message);
    }
}

fn print_restore_version_human(result: &RestoreVersionResult) {
    println!("Asset: {}", result.asset_id);
    println!(
        "Dry run: {}  Applied: {}  Changed: {}",
        result.dry_run, result.applied, result.changed
    );
    println!("Status: {}", restore_version_status_name(result.status));
    println!("Previous version: {}", result.previous_version_id);
    println!("Current version: {}", result.current_version_id);
    println!("Restored from: {}", result.restored_from_version_id);
    if let Some(new_version_id) = &result.new_version_id {
        println!("New version: {new_version_id}");
    }
    if let Some(version) = &result.version {
        print_version_brief(version);
    }
    if let Some(plan) = &result.plan {
        print_plan_human(plan);
    }
    for warning in &result.warnings {
        println!("Warning {}: {}", warning.code, warning.message);
    }
}

fn print_move_batch_human(result: &MoveAssetsResult) {
    println!(
        "Status: {} (dry_run={}, success={}, failure={})",
        result.status.as_str(),
        result.dry_run,
        result.success_count,
        result.failure_count
    );
    for (index, item) in result.items.iter().enumerate() {
        let status = move_item_status_name(item.status);
        if item.ok {
            let placement = item
                .placement
                .as_ref()
                .map(|placement| placement.path.as_str())
                .unwrap_or("-");
            println!(
                "[{index}] asset={} status={status} applied={} changed={} placement={placement}",
                item.asset_id, item.applied, item.changed
            );
        } else {
            let error = item
                .error
                .as_ref()
                .map(|error| client_error_message(ClientError::Api(error.clone())))
                .unwrap_or_else(|| "internal: error".to_string());
            println!(
                "[{index}] asset={} status={status} error={error}",
                item.asset_id
            );
        }
    }
}

fn print_lifecycle_batch_human(result: &LifecycleBatchResult) {
    println!(
        "Status: {} (dry_run={}, success={}, failure={})",
        result.status.as_str(),
        result.dry_run,
        result.success_count,
        result.failure_count
    );
    if result.approval_required == Some(true) {
        let mut parts = vec!["approval_required=true".to_string()];
        if let Some(action) = &result.approval_action {
            parts.push(format!("approval_action={action}"));
        }
        if let Some(policy) = &result.policy {
            parts.push(format!("policy={policy}"));
        }
        if let Some(threshold) = result.threshold {
            parts.push(format!("threshold={threshold}"));
        }
        if let Some(planned) = result.planned_changes {
            parts.push(format!("planned_changes={planned}"));
        }
        if let Some(digest) = &result.preview_digest {
            parts.push(format!("preview_digest={digest}"));
        }
        println!("{}", parts.join(" "));
    }
    for (index, item) in result.items.iter().enumerate() {
        let status = lifecycle_item_status_name(item.status);
        if item.ok {
            let mut parts = vec![
                format!("asset={}", item.asset_id),
                format!("status={status}"),
                format!("applied={}", item.applied),
                format!("changed={}", item.changed),
            ];
            if let Some(lifecycle) = &item.lifecycle {
                parts.push(format!(
                    "lifecycle={}",
                    lifecycle_state_name(lifecycle.status)
                ));
            }
            if let Some(purge_after) = item.purge_after.as_deref().or_else(|| {
                item.lifecycle
                    .as_ref()
                    .and_then(|lifecycle| lifecycle.purge_after.as_deref())
            }) {
                parts.push(format!("purge_after={purge_after}"));
            }
            if let Some(placement) = &item.placement {
                parts.push(format!("placement={}", placement.path));
            }
            println!("[{index}] {}", parts.join(" "));
        } else {
            let error = item
                .error
                .as_ref()
                .map(|error| client_error_message(ClientError::Api(error.clone())))
                .unwrap_or_else(|| "internal: error".to_string());
            println!(
                "[{index}] asset={} status={status} error={error}",
                item.asset_id
            );
        }
    }
}

fn print_purge_batch_human(result: &PurgeBatchResult) {
    println!(
        "Status: {} (dry_run={}, success={}, failure={})",
        result.status.as_str(),
        result.dry_run,
        result.success_count,
        result.failure_count
    );
    for (index, item) in result.items.iter().enumerate() {
        let status = purge_item_status_name(item.status);
        if item.ok {
            let lifecycle = item
                .lifecycle
                .as_ref()
                .map(|lifecycle| lifecycle_state_name(lifecycle.status))
                .unwrap_or("-");
            println!(
                "[{index}] asset={} status={status} applied={} changed={} lifecycle={lifecycle}",
                item.asset_id, item.applied, item.changed
            );
        } else {
            let error = item
                .error
                .as_ref()
                .map(|error| client_error_message(ClientError::Api(error.clone())))
                .unwrap_or_else(|| "internal: error".to_string());
            println!(
                "[{index}] asset={} status={status} error={error}",
                item.asset_id
            );
        }
    }
}

pub(crate) fn cmd_asset(
    runtime_dir: &Path,
    json_output: bool,
    command: AssetCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        AssetCommands::Get {
            asset_id,
            version_id,
            include_suggestions,
        } => {
            let result = client
                .assets_get(&AssetsGetParams {
                    items: vec![AssetGetRequest {
                        asset_id,
                        version_id,
                    }],
                    include_suggestions: include_suggestions.then_some(true),
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            let failure = result.items.iter().find(|item| !item.ok).map(|item| {
                item.error
                    .as_ref()
                    .map(|error| client_error_message(ClientError::Api(error.clone())))
                    .unwrap_or_else(|| "asset lookup failed".to_string())
            });
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if let Some(message) = &failure {
                return Err(CliError::new(message.clone()));
            } else {
                let item = result
                    .items
                    .first()
                    .ok_or_else(|| CliError::new("assets.get returned no item"))?;
                let asset = item
                    .asset
                    .as_ref()
                    .ok_or_else(|| CliError::new("assets.get returned no asset"))?;
                print_asset_human(asset, item.suggestions.as_ref());
            }
            if let Some(message) = failure {
                return Err(CliError::new(message));
            }
        }
        AssetCommands::MergeMetadata {
            asset_id,
            base_revision,
            expected_revision,
            patch,
            choices,
            dry_run,
            approval_id,
            idempotency_key,
        } => {
            let patch_value = load_json_or_file(&patch, "patch")?;
            if !patch_value.is_object() {
                return Err(CliError::with_code("--patch must be a JSON object", 2));
            }
            let patch = serde_json::from_value::<MetadataPatch>(patch_value)
                .map_err(|error| CliError::new(format!("invalid metadata patch: {error}")))?;
            let choices = choices
                .as_deref()
                .map(parse_metadata_merge_choices)
                .transpose()?;
            let params = MetadataMergeParams {
                asset_id,
                base_revision,
                expected_revision,
                patch,
                choices,
                approval_id,
                dry_run: dry_run.then_some(true),
            };
            let result = client
                .assets_merge_metadata(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_metadata_merge_human(&result);
            }
        }
        AssetCommands::MergeFrameStructure {
            asset_id,
            base_version_id,
            expected_version_id,
            frame_structure,
            choices,
            dry_run,
            idempotency_key,
        } => {
            let frame_structure = parse_frame_structure_arg(&frame_structure)?;
            let choices = choices
                .as_deref()
                .map(parse_frame_structure_merge_choices)
                .transpose()?;
            let params = FrameStructureMergeParams {
                asset_id,
                base_version_id,
                expected_version_id,
                frame_structure,
                choices,
                dry_run: dry_run.then_some(true),
            };
            let result = client
                .assets_merge_frame_structure(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_frame_structure_merge_human(&result);
            }
        }
        AssetCommands::Detect {
            root_id,
            upload_id,
            source,
        } => {
            let (root_id, upload_id) = source_selector_parts(root_id, upload_id)?;
            let result = client
                .assets_frame_structure_detect(&DetectFrameStructureParams {
                    root_id,
                    upload_id,
                    source,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_frame_structure_detect_human(&result);
            }
        }
        AssetCommands::ReplaceContent {
            asset_id,
            expected_version,
            root_id,
            upload_id,
            source,
            files,
            frame_structure,
            reuse_frame_structure,
            dry_run,
            idempotency_key,
        } => {
            let (root_id, upload_id) = source_selector_parts(root_id, upload_id)?;
            let files = files.as_deref().map(parse_files_arg).transpose()?;
            let frame_structure = frame_structure
                .as_deref()
                .map(parse_frame_structure_arg)
                .transpose()?;
            let params = ReplaceContentParams {
                asset_id,
                expected_version,
                root_id,
                upload_id,
                source,
                files,
                frame_structure,
                reuse_frame_structure: reuse_frame_structure.then_some(true),
                dry_run: Some(dry_run),
            };
            let result = client
                .assets_replace_content(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_replace_content_human(&result);
            }
        }
        AssetCommands::SetFrameStructure {
            asset_id,
            expected_version,
            frame_structure,
            dry_run,
            idempotency_key,
        } => {
            let frame_structure = parse_frame_structure_arg(&frame_structure)?;
            let params = SetFrameStructureParams {
                asset_id,
                expected_version,
                frame_structure,
                dry_run: Some(dry_run),
            };
            let result = client
                .assets_set_frame_structure(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_set_frame_structure_human(&result);
            }
        }
        AssetCommands::RestoreVersion {
            asset_id,
            expected_version,
            version_id,
            dry_run,
            idempotency_key,
        } => {
            let params = RestoreVersionParams {
                asset_id,
                expected_version,
                version_id,
                dry_run: Some(dry_run),
            };
            let result = client
                .assets_restore_version(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_restore_version_human(&result);
            }
        }
        AssetCommands::Move {
            items,
            asset_id,
            placement,
            expected_version,
            expected_placement,
            dry_run,
            idempotency_key,
        } => {
            let items = match items {
                Some(raw) => {
                    if asset_id.is_some()
                        || placement.is_some()
                        || expected_version.is_some()
                        || expected_placement.is_some()
                    {
                        return Err(CliError::with_code(
                            "--items cannot be combined with single-item options",
                            2,
                        ));
                    }
                    load_items_value(&raw, "items", "items")?
                        .into_iter()
                        .map(|value| {
                            serde_json::from_value::<MoveAssetItem>(value).map_err(|error| {
                                CliError::new(format!("invalid move item: {error}"))
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?
                }
                None => {
                    let asset_id = asset_id.ok_or_else(|| {
                        CliError::with_code("--asset-id or --items is required", 2)
                    })?;
                    let placement = placement.ok_or_else(|| {
                        CliError::with_code("--placement is required with --asset-id", 2)
                    })?;
                    vec![MoveAssetItem {
                        asset_id,
                        expected_version,
                        expected_placement: expected_placement.map(|path| Placement { path }),
                        placement: Placement { path: placement },
                    }]
                }
            };
            let params = MoveAssetsParams {
                dry_run: Some(dry_run),
                items,
            };
            let result = client
                .assets_move(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_move_batch_human(&result);
            }
        }
        AssetCommands::Trash {
            items,
            asset_id,
            expected_version,
            approval_id,
            dry_run,
            idempotency_key,
        } => {
            let items = match items {
                Some(raw) => {
                    if asset_id.is_some() || expected_version.is_some() {
                        return Err(CliError::with_code(
                            "--items cannot be combined with single-item options",
                            2,
                        ));
                    }
                    load_items_value(&raw, "items", "items")?
                        .into_iter()
                        .map(|value| {
                            serde_json::from_value::<LifecycleItemRequest>(value).map_err(|error| {
                                CliError::new(format!("invalid lifecycle item: {error}"))
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?
                }
                None => {
                    let asset_id = asset_id.ok_or_else(|| {
                        CliError::with_code("--asset-id or --items is required", 2)
                    })?;
                    vec![LifecycleItemRequest {
                        asset_id,
                        expected_version,
                        placement: None,
                    }]
                }
            };
            let params = LifecycleBatchParams {
                approval_id,
                dry_run: Some(dry_run),
                items,
            };
            let result = client
                .assets_trash(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_lifecycle_batch_human(&result);
            }
        }
        AssetCommands::Restore {
            items,
            asset_id,
            expected_version,
            placement,
            dry_run,
            idempotency_key,
        } => {
            let items = match items {
                Some(raw) => {
                    if asset_id.is_some() || expected_version.is_some() || placement.is_some() {
                        return Err(CliError::with_code(
                            "--items cannot be combined with single-item options",
                            2,
                        ));
                    }
                    load_items_value(&raw, "items", "items")?
                        .into_iter()
                        .map(|value| {
                            serde_json::from_value::<LifecycleItemRequest>(value).map_err(|error| {
                                CliError::new(format!("invalid lifecycle item: {error}"))
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?
                }
                None => {
                    let asset_id = asset_id.ok_or_else(|| {
                        CliError::with_code("--asset-id or --items is required", 2)
                    })?;
                    vec![LifecycleItemRequest {
                        asset_id,
                        expected_version,
                        placement: placement.map(|path| Placement { path }),
                    }]
                }
            };
            let params = LifecycleBatchParams {
                approval_id: None,
                dry_run: Some(dry_run),
                items,
            };
            let result = client
                .assets_restore(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_lifecycle_batch_human(&result);
            }
        }
        AssetCommands::SaveAs {
            asset_id,
            version_id,
            selection,
            placement,
            metadata,
            delivery_id,
            delivery_item_index,
            wait,
            idempotency_key,
        } => {
            let mut params = serde_json::Map::new();
            params.insert("asset_id".to_string(), Value::String(asset_id));
            if let Some(version_id) = version_id {
                params.insert("version_id".to_string(), Value::String(version_id));
            }
            if let Some(selection) = selection {
                params.insert(
                    "selection".to_string(),
                    load_json_or_file(&selection, "selection")?,
                );
            }
            if let Some(placement) = placement {
                params.insert("placement".to_string(), json!({ "path": placement }));
            }
            if let Some(metadata) = metadata {
                params.insert(
                    "metadata".to_string(),
                    load_json_or_file(&metadata, "metadata")?,
                );
            }
            if let Some(delivery_id) = delivery_id {
                params.insert("delivery_id".to_string(), Value::String(delivery_id));
            }
            if let Some(delivery_item_index) = delivery_item_index {
                params.insert(
                    "delivery_item_index".to_string(),
                    json!(delivery_item_index),
                );
            }
            let result: SaveAsSubmitResult = client
                .call_with_key(
                    "assets.save_as",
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
                        "save_as job failed: {}",
                        result.job_id
                    )));
                }
            } else if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("job_id={}", result.job_id);
                println!("status={}", result.status.as_str());
            }
        }
    }
    Ok(())
}

fn print_retention_policy_human(policy: &RetentionPolicy) {
    println!("trash_retention_seconds={}", policy.trash_retention_seconds);
    println!("updated_at={}", policy.updated_at.as_deref().unwrap_or("-"));
}

pub(crate) fn cmd_retention(
    runtime_dir: &Path,
    json_output: bool,
    command: RetentionCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        RetentionCommands::Get => {
            let policy = client
                .admin_retention_get()
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&policy)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_retention_policy_human(&policy);
            }
        }
        RetentionCommands::Set {
            trash_retention_seconds,
            idempotency_key,
        } => {
            let policy = client
                .admin_retention_set(
                    &SetRetentionPolicyParams {
                        trash_retention_seconds,
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&policy)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_retention_policy_human(&policy);
            }
        }
        RetentionCommands::Purge {
            items,
            asset_id,
            expected_version,
            dry_run,
            idempotency_key,
        } => {
            let items = match items {
                Some(raw) => {
                    if asset_id.is_some() || expected_version.is_some() {
                        return Err(CliError::with_code(
                            "--items cannot be combined with single-item options",
                            2,
                        ));
                    }
                    load_items_value(&raw, "items", "items")?
                        .into_iter()
                        .map(|value| {
                            serde_json::from_value::<PurgeRetentionItem>(value).map_err(|error| {
                                CliError::new(format!("invalid purge item: {error}"))
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?
                }
                None => {
                    let asset_id = asset_id.ok_or_else(|| {
                        CliError::with_code("--asset-id or --items is required", 2)
                    })?;
                    vec![PurgeRetentionItem {
                        asset_id,
                        expected_version,
                    }]
                }
            };
            let params = PurgeRetentionParams {
                dry_run: Some(dry_run),
                items,
            };
            let result = client
                .admin_retention_purge(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_purge_batch_human(&result);
            }
        }
    }
    Ok(())
}
