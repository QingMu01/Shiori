//! `shiori metadata` and `shiori collection`.

use std::path::Path;

use serde_json::Value;
use shiori_api::{
    ClientError, CollectionOperation, CollectionOperationKind, CollectionsListParams,
    CollectionsListResult, CollectionsUpdateParams, CollectionsUpdateResult, MetadataUpdateMode,
    RevertMetadataItem, RevertMetadataParams, ReviewItemStatus, ReviewMetadataItem,
    ReviewMetadataParams, UpdateMetadataItem, UpdateMetadataParams, UpdateMetadataResult,
};

use super::args::{CollectionCommands, MetadataCommands};
use super::{CliError, admin_client, client_error_message, load_items_value, print_json};

fn print_update_metadata_human(result: &UpdateMetadataResult) {
    println!(
        "Status: {} (dry_run={}, atomic={}, success={}, failure={})",
        result.status.as_str(),
        result.dry_run,
        result.atomic,
        result.success_count,
        result.failure_count
    );
    for (index, item) in result.items.iter().enumerate() {
        if item.ok {
            let detail = serde_json::json!({
                "status": item.status,
                "applied": item.applied,
                "changed_fields": item.changed_fields,
                "skipped_fields": item.skipped_fields,
                "metadata_revision": item.metadata_revision,
            });
            println!(
                "[{index}] {} ok {}",
                item.asset_id,
                serde_json::to_string(&detail).unwrap_or_default()
            );
        } else {
            let error = item
                .error
                .as_ref()
                .map(|error| client_error_message(ClientError::Api(error.clone())))
                .unwrap_or_else(|| "internal: error".to_string());
            println!("[{index}] {} failed {}", item.asset_id, error);
        }
    }
}

fn parse_update_mode(text: &str) -> Result<MetadataUpdateMode, CliError> {
    match text {
        "merge" => Ok(MetadataUpdateMode::Merge),
        "fill_missing" => Ok(MetadataUpdateMode::FillMissing),
        other => Err(CliError::with_code(
            format!("invalid mode `{other}` (expected merge or fill_missing)"),
            2,
        )),
    }
}

pub(crate) fn cmd_metadata(
    runtime_dir: &Path,
    json_output: bool,
    command: MetadataCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        MetadataCommands::Update {
            items,
            asset_id,
            expected_metadata_revision,
            expected_version,
            mode,
            patch,
            dry_run,
            atomic,
            approval_id,
            idempotency_key,
        } => {
            let items = if let Some(raw) = items {
                let values = load_items_value(&raw, "items", "items")?;
                values
                    .into_iter()
                    .map(|value| {
                        serde_json::from_value::<UpdateMetadataItem>(value).map_err(|error| {
                            CliError::new(format!("invalid metadata update item: {error}"))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?
            } else {
                let asset_id = asset_id
                    .ok_or_else(|| CliError::with_code("--asset-id or --items is required", 2))?;
                let expected = expected_metadata_revision.ok_or_else(|| {
                    CliError::with_code("--expected-metadata-revision is required", 2)
                })?;
                let patch_raw = patch
                    .ok_or_else(|| CliError::with_code("--patch or --items is required", 2))?;
                let patch_value: Value = serde_json::from_str(&patch_raw)
                    .map_err(|error| CliError::new(format!("patch is not valid JSON: {error}")))?;
                if !patch_value.is_object() {
                    return Err(CliError::with_code("--patch must be a JSON object", 2));
                }
                let patch: shiori_api::MetadataPatch = serde_json::from_value(patch_value)
                    .map_err(|error| CliError::new(format!("invalid metadata patch: {error}")))?;
                vec![UpdateMetadataItem {
                    asset_id,
                    expected_metadata_revision: expected,
                    expected_version,
                    mode: Some(parse_update_mode(&mode)?),
                    patch,
                }]
            };
            let params = UpdateMetadataParams {
                approval_id,
                dry_run: Some(dry_run),
                atomic: Some(atomic),
                items,
            };
            let result = client
                .assets_update_metadata(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_update_metadata_human(&result);
            }
        }
        MetadataCommands::Revert {
            items,
            asset_id,
            expected_metadata_revision,
            to_revision,
            fields,
            dry_run,
            atomic,
            approval_id,
            idempotency_key,
        } => {
            let items = if let Some(raw) = items {
                let values = load_items_value(&raw, "items", "items")?;
                values
                    .into_iter()
                    .map(|mut value| {
                        if let Some(object) = value.as_object_mut() {
                            if !object.contains_key("to_revision")
                                && let Some(revert_to) = object.remove("revert_to")
                            {
                                object.insert("to_revision".to_string(), revert_to);
                            }
                            object.remove("expected_version");
                        }
                        serde_json::from_value::<RevertMetadataItem>(value).map_err(|error| {
                            CliError::new(format!("invalid metadata revert item: {error}"))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?
            } else {
                let asset_id = asset_id
                    .ok_or_else(|| CliError::with_code("--asset-id or --items is required", 2))?;
                let expected = expected_metadata_revision.ok_or_else(|| {
                    CliError::with_code("--expected-metadata-revision is required", 2)
                })?;
                let to_revision = to_revision
                    .ok_or_else(|| CliError::with_code("--to-revision is required", 2))?;
                vec![RevertMetadataItem {
                    asset_id,
                    expected_metadata_revision: expected,
                    to_revision,
                    fields: (!fields.is_empty()).then_some(fields),
                }]
            };
            let params = RevertMetadataParams {
                approval_id,
                dry_run: Some(dry_run),
                atomic: Some(atomic),
                items,
            };
            let result = client
                .assets_revert_metadata(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_update_metadata_human(&result);
            }
        }
        MetadataCommands::Review {
            items,
            asset_id,
            expected_metadata_revision,
            fields,
            dry_run,
            atomic,
            idempotency_key,
        } => {
            let items = if let Some(raw) = items {
                let values = load_items_value(&raw, "items", "items")?;
                values
                    .into_iter()
                    .map(|value| {
                        serde_json::from_value::<ReviewMetadataItem>(value).map_err(|error| {
                            CliError::new(format!("invalid metadata review item: {error}"))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?
            } else {
                let asset_id = asset_id
                    .ok_or_else(|| CliError::with_code("--asset-id or --items is required", 2))?;
                let expected = expected_metadata_revision.ok_or_else(|| {
                    CliError::with_code("--expected-metadata-revision is required", 2)
                })?;
                if fields.is_empty() {
                    return Err(CliError::with_code("--field is required", 2));
                }
                vec![ReviewMetadataItem {
                    asset_id,
                    expected_metadata_revision: expected,
                    fields,
                }]
            };
            let params = ReviewMetadataParams {
                dry_run: Some(dry_run),
                atomic: Some(atomic),
                items,
            };
            let result = client
                .assets_review_metadata(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "Status: {} (dry_run={}, atomic={}, success={}, failure={})",
                    result.status.as_str(),
                    result.dry_run,
                    result.atomic,
                    result.success_count,
                    result.failure_count
                );
                for (index, item) in result.items.iter().enumerate() {
                    if item.ok {
                        let status = match item.status {
                            ReviewItemStatus::Reviewed => "reviewed",
                            ReviewItemStatus::Unchanged => "unchanged",
                            ReviewItemStatus::WouldReview => "would_review",
                            ReviewItemStatus::WouldUnchanged => "would_unchanged",
                            ReviewItemStatus::Failed => "failed",
                        };
                        println!(
                            "[{index}] {} {status} applied={} revision={} fields=[{}]",
                            item.asset_id,
                            item.applied,
                            item.metadata_revision
                                .map(|revision| revision.to_string())
                                .unwrap_or_else(|| "-".to_string()),
                            item.fields.join(",")
                        );
                    } else {
                        let error = item
                            .error
                            .as_ref()
                            .map(|error| client_error_message(ClientError::Api(error.clone())))
                            .unwrap_or_else(|| "internal: error".to_string());
                        println!("[{index}] {} failed {error}", item.asset_id);
                    }
                }
            }
        }
    }
    Ok(())
}

fn collection_op_name(kind: CollectionOperationKind) -> &'static str {
    match kind {
        CollectionOperationKind::Create => "create",
        CollectionOperationKind::Rename => "rename",
        CollectionOperationKind::Delete => "delete",
        CollectionOperationKind::AddMembers => "add_members",
        CollectionOperationKind::RemoveMembers => "remove_members",
    }
}

fn print_collections_update_human(result: &CollectionsUpdateResult) {
    println!(
        "Status: {} (dry_run={}, atomic={}, success={}, failure={})",
        result.status.as_str(),
        result.dry_run,
        result.atomic,
        result.success_count,
        result.failure_count
    );
    for operation in &result.operations {
        let op = collection_op_name(operation.op);
        if operation.ok {
            let detail = serde_json::json!({
                "op": op,
                "collection_id": operation.collection_id,
                "revision": operation.revision,
                "status": operation.status,
                "added": operation.added,
                "removed": operation.removed,
                "unchanged": operation.unchanged,
                "failed": operation.failed,
            });
            let line = serde_json::to_string(&detail).unwrap_or_default();
            match &operation.name {
                Some(name) => println!("[{}] ok {line} name={name}", operation.index),
                None => println!("[{}] ok {line}", operation.index),
            }
        } else {
            let error = operation
                .error
                .as_ref()
                .map(|error| client_error_message(ClientError::Api(error.clone())))
                .unwrap_or_else(|| "internal: error".to_string());
            println!("[{}] {op} failed {error}", operation.index);
        }
    }
}

pub(crate) fn cmd_collection(
    runtime_dir: &Path,
    json_output: bool,
    command: CollectionCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let (operation, idempotency_key) = match command {
        CollectionCommands::List { collection_ids } => {
            let result: CollectionsListResult = client
                .collections_list(&CollectionsListParams {
                    collection_ids: (!collection_ids.is_empty()).then_some(collection_ids),
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if result.collections.is_empty() {
                println!("No collections");
            } else {
                for collection in &result.collections {
                    println!(
                        "{}  {}  revision={}  members={}  {}",
                        collection.collection_id,
                        collection.name,
                        collection.revision,
                        collection.member_count,
                        collection.description.as_deref().unwrap_or("-")
                    );
                }
            }
            return Ok(());
        }
        CollectionCommands::Create {
            name,
            description,
            idempotency_key,
        } => (
            CollectionOperation::Create { name, description },
            idempotency_key,
        ),
        CollectionCommands::Rename {
            collection_id,
            name,
            description,
            expected_revision,
            idempotency_key,
        } => (
            CollectionOperation::Rename {
                collection_id,
                expected_revision,
                name,
                description,
            },
            idempotency_key,
        ),
        CollectionCommands::Delete {
            collection_id,
            expected_revision,
            idempotency_key,
        } => (
            CollectionOperation::Delete {
                collection_id,
                expected_revision,
            },
            idempotency_key,
        ),
        CollectionCommands::Add {
            collection_id,
            asset_ids,
            idempotency_key,
        } => (
            CollectionOperation::AddMembers {
                collection_id,
                asset_ids,
            },
            idempotency_key,
        ),
        CollectionCommands::Remove {
            collection_id,
            asset_ids,
            idempotency_key,
        } => (
            CollectionOperation::RemoveMembers {
                collection_id,
                asset_ids,
            },
            idempotency_key,
        ),
    };
    let result = client
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![operation],
            },
            idempotency_key.as_deref(),
        )
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        print_collections_update_human(&result);
    }
    Ok(())
}
