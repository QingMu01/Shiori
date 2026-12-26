//! `shiori candidate create|get|update|delete|list|preview|write-metadata`.

use std::path::Path;

use shiori_api::{
    CandidateItemView, CandidateRefInput, CandidateSetListResult, CandidateSetSummary,
    CandidateSetView, CandidateUpdateMetadataItem, CandidateUpdateMetadataResult,
    CandidateUpdateMode, CandidatesCreateParams, CandidatesGetParams, CandidatesListParams,
    CandidatesPreviewParams, CandidatesPreviewResult, CandidatesUpdateMetadataParams,
    CandidatesUpdateParams, ClientError, PreviewReadParams,
};

use super::args::CandidateCommands;
use super::import::{
    decode_base64_std, parse_frame_selector, parse_preview_background, parse_preview_kind,
    write_local_file,
};
use super::preview::preview_manifest_human;
use super::{CliError, admin_client, client_error_message, load_items_value, print_json};

fn parse_candidate_update_mode(text: &str) -> Result<CandidateUpdateMode, CliError> {
    match text {
        "replace" => Ok(CandidateUpdateMode::Replace),
        "append" => Ok(CandidateUpdateMode::Append),
        other => Err(CliError::with_code(
            format!("invalid mode `{other}` (expected replace or append)"),
            2,
        )),
    }
}

fn parse_candidate_items(raw: &str) -> Result<Vec<CandidateRefInput>, CliError> {
    let values = load_items_value(raw, "items", "items")?;
    values
        .into_iter()
        .map(|value| {
            serde_json::from_value::<CandidateRefInput>(value)
                .map_err(|error| CliError::new(format!("invalid candidate item: {error}")))
        })
        .collect()
}

fn print_candidate_item_line(item: &CandidateItemView) {
    let mut line = format!(
        "[{}] {} version={} item_id={} state={} available={} captured_revision={}",
        item.index,
        item.asset_id,
        item.version_id,
        item.item_id,
        item.state.as_str(),
        item.available,
        item.metadata_revision
    );
    if let Some(sequence_name) = &item.sequence_name {
        line.push_str(&format!(" sequence={sequence_name}"));
    }
    if let Some(frame_key) = &item.frame_key {
        line.push_str(&format!(" frame_key={frame_key}"));
    }
    if let Some(state_reason) = &item.state_reason {
        line.push_str(&format!(" reason={state_reason}"));
    }
    if let Some(current_version_id) = &item.current_version_id {
        line.push_str(&format!(" current_version={current_version_id}"));
    }
    if let Some(hint) = &item.hint {
        line.push_str(&format!(" hint={hint}"));
    }
    println!("{line}");
}

fn print_candidate_set_human(view: &CandidateSetView) {
    println!(
        "Candidate set: {} (name={})",
        view.candidate_set_id,
        view.name.as_deref().unwrap_or("-")
    );
    println!(
        "Owner: {} session={}",
        view.owner_kind.as_str(),
        view.owner_session_id.as_deref().unwrap_or("-")
    );
    println!(
        "Revision: {} Capacity: {} Count: {} (valid={}, invalid={})",
        view.revision, view.capacity, view.count, view.valid_count, view.invalid_count
    );
    println!(
        "Created: {} Updated: {} Expires: {}",
        view.created_at, view.updated_at, view.expires_at
    );
    for item in &view.items {
        print_candidate_item_line(item);
    }
}

fn print_candidate_summary_human(set: &CandidateSetSummary) {
    println!(
        "{}  name={} owner={} session={} revision={} capacity={} count={} (valid={}, invalid={}) expires={}",
        set.candidate_set_id,
        set.name.as_deref().unwrap_or("-"),
        set.owner_kind.as_str(),
        set.owner_session_id.as_deref().unwrap_or("-"),
        set.revision,
        set.capacity,
        set.count,
        set.valid_count,
        set.invalid_count,
        set.expires_at
    );
}

fn print_candidate_preview_human(result: &CandidatesPreviewResult) {
    println!(
        "Candidate item: set={} index={} item={}",
        result.candidate_set_id, result.index, result.item_id
    );
    println!(
        "Asset: {}  Version (captured): {}",
        result.asset_id, result.version_id
    );
    println!("State: {}", result.state.as_str());
    if let Some(sequence_name) = &result.sequence_name {
        println!("Sequence: {sequence_name}");
    }
    if let Some(frame_key) = &result.frame_key {
        println!("Frame key: {frame_key}");
    }
    if let Some(state_reason) = &result.state_reason {
        println!("State reason: {state_reason}");
    }
    if let Some(current_version_id) = &result.current_version_id {
        println!("Current version: {current_version_id}");
    }
    if let Some(hint) = &result.hint {
        println!("Hint: {hint}");
    }
}

fn print_candidate_update_metadata_human(result: &CandidateUpdateMetadataResult) {
    println!(
        "Status: {} (dry_run={}, atomic={}, success={}, failure={})",
        result.status.as_str(),
        result.dry_run,
        result.atomic,
        result.success_count,
        result.failure_count
    );
    for item in &result.items {
        if item.ok {
            let detail = serde_json::json!({
                "status": item.status,
                "applied": item.applied,
                "changed_fields": item.changed_fields,
                "skipped_fields": item.skipped_fields,
                "metadata_revision": item.metadata_revision,
            });
            println!(
                "[{}] {} ok {}",
                item.index,
                item.asset_id,
                serde_json::to_string(&detail).unwrap_or_default()
            );
        } else {
            let error = item
                .error
                .as_ref()
                .map(|error| client_error_message(ClientError::Api(error.clone())))
                .unwrap_or_else(|| "internal: error".to_string());
            println!("[{}] {} failed {}", item.index, item.asset_id, error);
        }
    }
}

pub(crate) fn cmd_candidate(
    runtime_dir: &Path,
    json_output: bool,
    command: CandidateCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        CandidateCommands::Create {
            items,
            name,
            ttl_seconds,
            capacity,
            idempotency_key,
        } => {
            let params = CandidatesCreateParams {
                name,
                capacity,
                ttl_seconds,
                items: Some(parse_candidate_items(&items)?),
            };
            let view = client
                .candidates_create(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_candidate_set_human(&view);
            }
        }
        CandidateCommands::Get { candidate_set_id } => {
            let view = client
                .candidates_get(&CandidatesGetParams {
                    candidate_set_id,
                    include_assets: None,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_candidate_set_human(&view);
            }
        }
        CandidateCommands::Update {
            candidate_set_id,
            expected_revision,
            items,
            mode,
            idempotency_key,
        } => {
            let params = CandidatesUpdateParams {
                candidate_set_id,
                expected_revision: Some(expected_revision),
                name: None,
                capacity: None,
                ttl_seconds: None,
                mode: Some(parse_candidate_update_mode(&mode)?),
                items: Some(parse_candidate_items(&items)?),
            };
            let view = client
                .candidates_update(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_candidate_set_human(&view);
            }
        }
        CandidateCommands::Delete {
            candidate_set_id,
            idempotency_key,
        } => {
            let result = client
                .candidates_delete(
                    &shiori_api::CandidatesDeleteParams { candidate_set_id },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "Candidate set {} deleted={}",
                    result.candidate_set_id, result.deleted
                );
            }
        }
        CandidateCommands::List { limit } => {
            let result: CandidateSetListResult = client
                .candidates_list(&CandidatesListParams {
                    include_assets: None,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            let result = if let Some(limit) = limit {
                CandidateSetListResult {
                    sets: result.sets.into_iter().take(limit as usize).collect(),
                }
            } else {
                result
            };
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if result.sets.is_empty() {
                println!("No candidate sets");
            } else {
                for set in &result.sets {
                    print_candidate_summary_human(set);
                }
            }
        }
        CandidateCommands::Preview {
            candidate_set_id,
            index,
            kind,
            sequence,
            frame_key,
            frame_selector,
            background,
            columns,
            output,
        } => {
            let kind = parse_preview_kind(&kind)?;
            let background = match background.as_deref() {
                Some(text) => Some(parse_preview_background(text)?),
                None => None,
            };
            let frame_selector = match frame_selector.as_deref() {
                Some(text) => Some(parse_frame_selector(text)?),
                None => None,
            };
            let result = client
                .candidates_preview(&CandidatesPreviewParams {
                    candidate_set_id,
                    index,
                    kind,
                    sequence,
                    frame_key,
                    frame_selector,
                    background,
                    columns,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if let Some(output) = &output {
                let read = client
                    .previews_read(&PreviewReadParams {
                        preview_id: result.preview.preview_id.clone(),
                        max_size: None,
                    })
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                let bytes = decode_base64_std(&read.data_base64)?;
                write_local_file(output, &bytes)?;
            }
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_candidate_preview_human(&result);
                preview_manifest_human(&result.preview);
                if let Some(output) = &output {
                    println!("Wrote PNG to {}", output.display());
                }
            }
        }
        CandidateCommands::WriteMetadata {
            candidate_set_id,
            items,
            dry_run,
            atomic,
            approval_id,
            idempotency_key,
        } => {
            let values = load_items_value(&items, "items", "items")?;
            let items = values
                .into_iter()
                .map(|value| {
                    serde_json::from_value::<CandidateUpdateMetadataItem>(value).map_err(|error| {
                        CliError::new(format!("invalid candidate metadata item: {error}"))
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let result = client
                .candidates_update_metadata(
                    &CandidatesUpdateMetadataParams {
                        candidate_set_id,
                        dry_run: Some(dry_run),
                        atomic: Some(atomic),
                        approval_id,
                        items,
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_candidate_update_metadata_human(&result);
            }
        }
    }
    Ok(())
}
