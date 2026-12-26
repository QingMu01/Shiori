//! `get_assets`, `update_metadata` and `update_collections`: asset lookup
//! by ID / candidate reference and the metadata write tools.

use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, AssetGetItemResult, AssetView, AssetsGetResult, BatchStatus, CandidateSetView,
    CandidateUpdateMetadataResult, CollectionOperationKind, CollectionOperationStatus,
    CollectionsUpdateResult, ErrorCode, FrameStructureSummary, TechnicalFacts,
    UpdateMetadataItemStatus, UpdateMetadataResult,
};

use super::candidates::format_candidate_update_metadata_text;
use super::text::{arguments_object, error_reason_or_message};
use super::{ToolOutput, text_block};
use crate::core_client::{CoreConfig, CoreError, parse_result};

fn format_technical_facts(facts: &TechnicalFacts) -> String {
    format!(
        "mime={} size_bytes={} sha256={} source={}x{} has_alpha_channel={} total_pixel_count={} transparent_pixel_count={} is_fully_opaque={}",
        facts.mime,
        facts.size_bytes,
        facts.sha256,
        facts.source_width,
        facts.source_height,
        facts.has_alpha_channel,
        facts.total_pixel_count,
        facts.transparent_pixel_count,
        facts.is_fully_opaque
    )
}

fn format_summary(summary: &FrameStructureSummary) -> String {
    format!(
        "mode={} slot_count={} empty_slot_count={} cell={} playback_frame_count={} fps={} loop={} default_sequence={}",
        serde_json::to_value(summary.mode)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
        summary.slot_count,
        summary.empty_slot_count,
        match (summary.cell_width, summary.cell_height) {
            (Some(width), Some(height)) => format!("{width}x{height}"),
            _ => "unknown".to_string(),
        },
        summary
            .playback_frame_count
            .map(|value| value.to_string())
            .unwrap_or_else(|| "unknown".to_string()),
        summary
            .fps
            .map(|value| value.to_string())
            .unwrap_or_else(|| "unknown".to_string()),
        summary
            .loop_play
            .map(|value| value.to_string())
            .unwrap_or_else(|| "unknown".to_string()),
        summary
            .default_sequence
            .clone()
            .unwrap_or_else(|| "-".to_string())
    )
}

fn format_asset_view(view: &AssetView) -> String {
    let metadata = &view.metadata.fields;
    let tags = if metadata.tags.is_empty() {
        "-".to_string()
    } else {
        metadata.tags.join(", ")
    };
    let mut lines = vec![
        format!("asset_id: {}", view.asset_id),
        format!("selected_version_id: {}", view.selected_version_id),
        format!("current_version_id: {}", view.current_version_id),
        format!(
            "lifecycle: {}",
            serde_json::to_value(view.lifecycle.status)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default()
        ),
        format!("metadata_revision: {}", view.metadata_revision),
        format!("title: {}", metadata.title.as_deref().unwrap_or("-")),
        format!("tags: {tags}"),
        format!(
            "technical_facts: {}",
            format_technical_facts(&view.version.technical_facts)
        ),
        format!(
            "frame_structure_summary: {}",
            format_summary(&view.version.frame_structure_summary)
        ),
        format!(
            "version: number={} origin={}",
            view.version.version_number,
            serde_json::to_value(view.version.origin)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default()
        ),
    ];
    if let Some(trashed_at) = &view.lifecycle.trashed_at {
        lines.push(format!("trashed_at: {trashed_at}"));
    }
    if let Some(purge_after) = &view.lifecycle.purge_after {
        lines.push(format!("purge_after: {purge_after}"));
    }
    lines.join("\n")
}

fn format_assets_get_text(result: &AssetsGetResult) -> String {
    let mut lines = Vec::new();
    for item in &result.items {
        lines.push(format!("asset_id: {}", item.asset_id));
        match (&item.asset, &item.error) {
            (Some(asset), _) => lines.push(format_asset_view(asset)),
            (None, Some(error)) => lines.push(format!(
                "error: {} - {} ({})",
                error.code,
                error.message,
                serde_json::to_string(&error.details).unwrap_or_else(|_| "{}".to_string())
            )),
            (None, None) => lines.push("error: not_found".to_string()),
        }
        lines.push(String::new());
    }
    lines.push(format!(
        "summary: success={} failure={} status={}",
        result.success_count,
        result.failure_count,
        serde_json::to_value(result.status)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default()
    ));
    lines.join("\n")
}

pub(super) fn get_assets(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    if let Some(candidate_set_id) = object.get("candidate_set_id").and_then(Value::as_str) {
        let raw_get = config.call_value(
            "candidates.get",
            json!({ "candidate_set_id": candidate_set_id, "include_assets": true }),
        )?;
        let view: CandidateSetView = parse_result(raw_get)?;
        let requested: Vec<u32> = match object.get("candidate_indexes").and_then(Value::as_array) {
            Some(indexes) => indexes
                .iter()
                .filter_map(Value::as_u64)
                .map(|value| value as u32)
                .collect(),
            None => view.items.iter().map(|item| item.index).collect(),
        };
        let mut items = Vec::with_capacity(requested.len());
        for index in requested {
            let Some(item) = view.items.iter().find(|item| item.index == index) else {
                return Err(CoreError::Api(
                    ApiError::new(ErrorCode::NotFound, "resource not found")
                        .with_detail("reason", "candidate_item_not_found")
                        .with_detail("index", index),
                ));
            };
            let (ok, error, asset) = if let Some(asset) = item.asset.clone() {
                (true, None, Some(asset))
            } else {
                let reason = item
                    .state_reason
                    .clone()
                    .unwrap_or_else(|| "candidate_asset_missing".to_string());
                (
                    false,
                    Some(
                        ApiError::new(ErrorCode::NotFound, "resource not found")
                            .with_detail("reason", reason)
                            .with_detail("index", index),
                    ),
                    None,
                )
            };
            items.push(AssetGetItemResult {
                asset_id: item.asset_id.clone(),
                ok,
                error,
                asset,
                suggestions: None,
            });
        }
        let success_count = items.iter().filter(|item| item.ok).count() as u32;
        let failure_count = items.len() as u32 - success_count;
        let status = if failure_count == 0 {
            BatchStatus::Succeeded
        } else if success_count == 0 {
            BatchStatus::Failed
        } else {
            BatchStatus::Partial
        };
        let result = AssetsGetResult {
            items,
            success_count,
            failure_count,
            status,
        };
        let raw = serde_json::to_value(&result).unwrap_or(Value::Null);
        let text = format_assets_get_text(&result);
        return Ok(ToolOutput {
            content: vec![text_block(text)],
            structured: raw,
        });
    }
    let raw = config.call_value("assets.get", arguments.clone())?;
    let result: AssetsGetResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_assets_get_text(&result))],
        structured: raw,
    })
}

pub(super) fn update_status_str(status: UpdateMetadataItemStatus) -> &'static str {
    match status {
        UpdateMetadataItemStatus::Updated => "updated",
        UpdateMetadataItemStatus::Unchanged => "unchanged",
        UpdateMetadataItemStatus::WouldUpdate => "would_update",
        UpdateMetadataItemStatus::WouldUnchanged => "would_unchanged",
        UpdateMetadataItemStatus::Failed => "failed",
    }
}

fn format_update_metadata_text(result: &UpdateMetadataResult) -> String {
    let mut lines = vec![format!(
        "dry_run={} atomic={} status={} success={} failure={}",
        result.dry_run,
        result.atomic,
        result.status.as_str(),
        result.success_count,
        result.failure_count
    )];
    for (index, item) in result.items.iter().enumerate() {
        if item.ok {
            let revision = item
                .metadata_revision
                .map(|revision| revision.to_string())
                .unwrap_or_else(|| "-".to_string());
            let mut line = format!(
                "[{index}] {} {} applied={} revision={revision}",
                item.asset_id,
                update_status_str(item.status),
                item.applied
            );
            if !item.changed_fields.is_empty() {
                line.push_str(&format!(" changed=[{}]", item.changed_fields.join(",")));
            }
            if !item.skipped_fields.is_empty() {
                line.push_str(&format!(" skipped=[{}]", item.skipped_fields.join(",")));
            }
            lines.push(line);
        } else {
            let mut line = format!("[{index}] {} failed", item.asset_id);
            match &item.error {
                Some(error) => {
                    let code = error.code.as_str();
                    line.push_str(&format!(" {code}: {}", error_reason_or_message(error)));
                    let current = error.details.get("current");
                    if code == "stale_revision" {
                        if let Some(revision) = current
                            .and_then(|current| current.get("metadata_revision"))
                            .and_then(Value::as_u64)
                        {
                            line.push_str(&format!(" current_revision={revision}"));
                        }
                    } else if code == "stale_version" {
                        if let Some(version_id) = current
                            .and_then(|current| current.get("current_version_id"))
                            .and_then(Value::as_str)
                        {
                            line.push_str(&format!(" current_version={version_id}"));
                        }
                    } else if error.details.get("reason").and_then(Value::as_str)
                        == Some("human_value_protected")
                        && let Some(fields) = error.details.get("fields").and_then(Value::as_array)
                    {
                        let fields = fields
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(",");
                        line.push_str(&format!(" fields=[{fields}]"));
                    }
                }
                None => line.push_str(" internal: error"),
            }
            lines.push(line);
        }
    }
    lines.join("\n")
}

pub(super) fn update_metadata(
    config: &CoreConfig,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    let Some(object) = arguments.as_object() else {
        return Err(CoreError::Api(ApiError::new(
            ErrorCode::InvalidRequest,
            "tool arguments must be an object",
        )));
    };
    let items = object
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(candidate_set_id) = object.get("candidate_set_id") {
        let mut params = Map::new();
        params.insert("candidate_set_id".to_string(), candidate_set_id.clone());
        for key in ["dry_run", "atomic", "approval_id"] {
            if let Some(value) = object.get(key) {
                params.insert(key.to_string(), value.clone());
            }
        }
        let mapped_items: Vec<Value> = items
            .iter()
            .filter_map(Value::as_object)
            .map(|item| {
                let mut mapped = Map::new();
                if let Some(index) = item.get("index") {
                    mapped.insert("index".to_string(), index.clone());
                }
                if let Some(mode) = item.get("mode") {
                    mapped.insert("mode".to_string(), mode.clone());
                }
                if let Some(patch) = item.get("patch") {
                    mapped.insert("patch".to_string(), patch.clone());
                }
                Value::Object(mapped)
            })
            .collect();
        params.insert("items".to_string(), Value::Array(mapped_items));
        let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
        let raw = config.call_value_with_key(
            "candidates.update_metadata",
            Value::Object(params),
            idempotency_key,
        )?;
        let result: CandidateUpdateMetadataResult = parse_result(raw.clone())?;
        return Ok(ToolOutput {
            content: vec![text_block(format_candidate_update_metadata_text(&result))],
            structured: raw,
        });
    }
    let is_revert = items.iter().any(|item| item.get("revert_to").is_some());
    let mut params = Map::new();
    if let Some(dry_run) = object.get("dry_run") {
        params.insert("dry_run".to_string(), dry_run.clone());
    }
    if let Some(atomic) = object.get("atomic") {
        params.insert("atomic".to_string(), atomic.clone());
    }
    if let Some(approval_id) = object.get("approval_id") {
        params.insert("approval_id".to_string(), approval_id.clone());
    }
    let mapped_items: Vec<Value> = items
        .iter()
        .filter_map(Value::as_object)
        .map(|item| {
            let mut mapped = Map::new();
            if let Some(asset_id) = item.get("asset_id") {
                mapped.insert("asset_id".to_string(), asset_id.clone());
            }
            if let Some(revision) = item.get("expected_metadata_revision") {
                mapped.insert("expected_metadata_revision".to_string(), revision.clone());
            }
            if is_revert {
                if let Some(to_revision) = item.get("revert_to") {
                    mapped.insert("to_revision".to_string(), to_revision.clone());
                }
                if let Some(fields) = item.get("fields") {
                    mapped.insert("fields".to_string(), fields.clone());
                }
            } else {
                if let Some(version) = item.get("expected_version") {
                    mapped.insert("expected_version".to_string(), version.clone());
                }
                if let Some(mode) = item.get("mode") {
                    mapped.insert("mode".to_string(), mode.clone());
                }
                if let Some(patch) = item.get("patch") {
                    mapped.insert("patch".to_string(), patch.clone());
                }
            }
            Value::Object(mapped)
        })
        .collect();
    params.insert("items".to_string(), Value::Array(mapped_items));
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let method = if is_revert {
        "assets.revert_metadata"
    } else {
        "assets.update_metadata"
    };
    let raw = config.call_value_with_key(method, Value::Object(params), idempotency_key)?;
    let result: UpdateMetadataResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_update_metadata_text(&result))],
        structured: raw,
    })
}

fn collection_op_kind_str(kind: CollectionOperationKind) -> &'static str {
    match kind {
        CollectionOperationKind::Create => "create",
        CollectionOperationKind::Rename => "rename",
        CollectionOperationKind::Delete => "delete",
        CollectionOperationKind::AddMembers => "add_members",
        CollectionOperationKind::RemoveMembers => "remove_members",
    }
}

fn collection_status_str(status: CollectionOperationStatus) -> &'static str {
    match status {
        CollectionOperationStatus::Applied => "applied",
        CollectionOperationStatus::Partial => "partial",
        CollectionOperationStatus::Unchanged => "unchanged",
        CollectionOperationStatus::WouldApply => "would_apply",
        CollectionOperationStatus::WouldUnchanged => "would_unchanged",
        CollectionOperationStatus::Failed => "failed",
    }
}

fn format_collections_update_text(result: &CollectionsUpdateResult) -> String {
    let mut lines = vec![format!(
        "dry_run={} atomic={} status={} success={} failure={}",
        result.dry_run,
        result.atomic,
        result.status.as_str(),
        result.success_count,
        result.failure_count
    )];
    for operation in &result.operations {
        let op = collection_op_kind_str(operation.op);
        if operation.ok {
            let revision = operation
                .revision
                .map(|revision| revision.to_string())
                .unwrap_or_else(|| "-".to_string());
            let mut line = format!(
                "[{}] {op} {} {} revision={revision}",
                operation.index,
                operation.collection_id.as_deref().unwrap_or("-"),
                collection_status_str(operation.status)
            );
            if let Some(name) = operation.name.as_deref() {
                line.push_str(&format!(" name={name}"));
            }
            if matches!(
                operation.op,
                CollectionOperationKind::AddMembers | CollectionOperationKind::RemoveMembers
            ) {
                line.push_str(&format!(
                    " added={} removed={} unchanged={}",
                    operation.added.len(),
                    operation.removed.len(),
                    operation.unchanged.len()
                ));
            }
            if !operation.failed.is_empty() {
                let failed = operation
                    .failed
                    .iter()
                    .map(|failure| format!("{}:{}", failure.asset_id, failure.error.code))
                    .collect::<Vec<_>>()
                    .join(",");
                line.push_str(&format!(" failed=[{failed}]"));
            }
            lines.push(line);
        } else {
            let mut line = format!("[{}] {op} failed", operation.index);
            match &operation.error {
                Some(error) => {
                    let code = error.code.as_str();
                    line.push_str(&format!(" {code}: {}", error_reason_or_message(error)));
                    let name_exists = error.code == ErrorCode::Conflict
                        && error.details.get("reason").and_then(Value::as_str)
                            == Some("collection_name_exists");
                    if (name_exists || error.code == ErrorCode::StaleRevision)
                        && let Some(current) = error.details.get("current")
                    {
                        let name = current.get("name").and_then(Value::as_str).unwrap_or("-");
                        let revision = current
                            .get("revision")
                            .and_then(Value::as_u64)
                            .map(|revision| revision.to_string())
                            .unwrap_or_else(|| "-".to_string());
                        line.push_str(&format!(" current_name={name} current_revision={revision}"));
                    }
                }
                None => line.push_str(" internal: error"),
            }
            lines.push(line);
        }
    }
    lines.join("\n")
}

pub(super) fn update_collections(
    config: &CoreConfig,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    let Some(object) = arguments.as_object() else {
        return Err(CoreError::Api(ApiError::new(
            ErrorCode::InvalidRequest,
            "tool arguments must be an object",
        )));
    };
    let mut params = Map::new();
    if let Some(dry_run) = object.get("dry_run") {
        params.insert("dry_run".to_string(), dry_run.clone());
    }
    if let Some(atomic) = object.get("atomic") {
        params.insert("atomic".to_string(), atomic.clone());
    }
    if let Some(operations) = object.get("operations") {
        params.insert("operations".to_string(), operations.clone());
    }
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let raw =
        config.call_value_with_key("collections.update", Value::Object(params), idempotency_key)?;
    let result: CollectionsUpdateResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_collections_update_text(&result))],
        structured: raw,
    })
}
