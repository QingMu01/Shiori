//! `manage_candidates`: create / get / update / delete / list / preview of
//! session candidate sets and the metadata write-back through a candidate set.

use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, CandidateDeleteResult, CandidateItemView, CandidateSetListResult,
    CandidateSetSummary, CandidateSetView, CandidateUpdateMetadataResult, CandidatesPreviewResult,
    ErrorCode, PreviewReadResult,
};

use super::assets::update_status_str;
use super::previews::format_preview_manifest;
use super::text::{arguments_object, error_reason_or_message};
use super::{ToolOutput, image_block, resource_link, text_block};
use crate::core_client::{CoreConfig, CoreError, parse_result};

fn format_candidate_item(item: &CandidateItemView) -> String {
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
    line
}

fn format_candidate_set_text(view: &CandidateSetView) -> String {
    let mut lines = vec![
        format!("candidate_set_id: {}", view.candidate_set_id),
        format!("name: {}", view.name.as_deref().unwrap_or("-")),
        format!(
            "owner_kind: {} owner_session_id: {}",
            view.owner_kind.as_str(),
            view.owner_session_id.as_deref().unwrap_or("-")
        ),
        format!(
            "revision: {} capacity: {} count: {} valid: {} invalid: {}",
            view.revision, view.capacity, view.count, view.valid_count, view.invalid_count
        ),
        format!(
            "created_at: {} updated_at: {} expires_at: {}",
            view.created_at, view.updated_at, view.expires_at
        ),
    ];
    for item in &view.items {
        lines.push(format_candidate_item(item));
    }
    lines.join("\n")
}

fn format_candidate_summary(set: &CandidateSetSummary) -> String {
    format!(
        "{} name={} owner={} session={} revision={} capacity={} count={} valid={} invalid={} expires_at={}",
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
    )
}

pub(super) fn format_candidate_preview_text(result: &CandidatesPreviewResult) -> String {
    let mut lines = vec![
        format!("candidate_set_id: {}", result.candidate_set_id),
        format!("index: {}", result.index),
        format!("item_id: {}", result.item_id),
        format!("asset_id: {}", result.asset_id),
        format!("version_id: {}", result.version_id),
        format!("state: {}", result.state.as_str()),
    ];
    if let Some(sequence_name) = &result.sequence_name {
        lines.push(format!("sequence: {sequence_name}"));
    }
    if let Some(frame_key) = &result.frame_key {
        lines.push(format!("frame_key: {frame_key}"));
    }
    if let Some(state_reason) = &result.state_reason {
        lines.push(format!("state_reason: {state_reason}"));
    }
    if let Some(current_version_id) = &result.current_version_id {
        lines.push(format!("current_version_id: {current_version_id}"));
    }
    if let Some(hint) = &result.hint {
        lines.push(format!("hint: {hint}"));
    }
    lines.join("\n")
}

pub(super) fn format_candidate_update_metadata_text(
    result: &CandidateUpdateMetadataResult,
) -> String {
    let mut lines = vec![format!(
        "dry_run={} atomic={} status={} success={} failure={}",
        result.dry_run,
        result.atomic,
        result.status.as_str(),
        result.success_count,
        result.failure_count
    )];
    for item in &result.items {
        if item.ok {
            let revision = item
                .metadata_revision
                .map(|revision| revision.to_string())
                .unwrap_or_else(|| "-".to_string());
            let mut line = format!(
                "[{}] {} {} applied={} revision={revision}",
                item.index,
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
            let mut line = format!("[{}] {} failed", item.index, item.asset_id);
            match &item.error {
                Some(error) => {
                    let code = error.code.as_str();
                    line.push_str(&format!(
                        " error: {code}: {}",
                        error_reason_or_message(error)
                    ));
                    let current = error.details.get("current");
                    if code == "stale_revision"
                        && let Some(revision) = current
                            .and_then(|current| current.get("metadata_revision"))
                            .and_then(Value::as_u64)
                    {
                        line.push_str(&format!(" current_revision={revision}"));
                    } else if code == "stale_version"
                        && let Some(version_id) = current
                            .and_then(|current| current.get("current_version_id"))
                            .and_then(Value::as_str)
                    {
                        line.push_str(&format!(" current_version={version_id}"));
                    }
                }
                None => line.push_str(" error: internal: error"),
            }
            lines.push(line);
        }
    }
    lines.join("\n")
}

pub(super) fn manage_candidates(
    config: &CoreConfig,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let action = object
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    match action {
        "create" => {
            let mut params = Map::new();
            for key in ["name", "capacity", "ttl_seconds", "items"] {
                if let Some(value) = object.get(key) {
                    params.insert(key.to_string(), value.clone());
                }
            }
            let raw = config.call_value_with_key(
                "candidates.create",
                Value::Object(params),
                idempotency_key,
            )?;
            let view: CandidateSetView = parse_result(raw.clone())?;
            Ok(ToolOutput {
                content: vec![text_block(format_candidate_set_text(&view))],
                structured: raw,
            })
        }
        "get" => {
            let mut params = Map::new();
            params.insert(
                "candidate_set_id".to_string(),
                object
                    .get("candidate_set_id")
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            if let Some(include_assets) = object.get("include_assets") {
                params.insert("include_assets".to_string(), include_assets.clone());
            }
            let raw = config.call_value("candidates.get", Value::Object(params))?;
            let view: CandidateSetView = parse_result(raw.clone())?;
            Ok(ToolOutput {
                content: vec![text_block(format_candidate_set_text(&view))],
                structured: raw,
            })
        }
        "update" => {
            let mut params = Map::new();
            for key in [
                "candidate_set_id",
                "expected_revision",
                "name",
                "capacity",
                "ttl_seconds",
                "mode",
                "items",
            ] {
                if let Some(value) = object.get(key) {
                    params.insert(key.to_string(), value.clone());
                }
            }
            let raw = config.call_value_with_key(
                "candidates.update",
                Value::Object(params),
                idempotency_key,
            )?;
            let view: CandidateSetView = parse_result(raw.clone())?;
            Ok(ToolOutput {
                content: vec![text_block(format_candidate_set_text(&view))],
                structured: raw,
            })
        }
        "delete" => {
            let params = json!({
                "candidate_set_id": object.get("candidate_set_id").cloned().unwrap_or(Value::Null),
            });
            let raw = config.call_value_with_key("candidates.delete", params, idempotency_key)?;
            let result: CandidateDeleteResult = parse_result(raw.clone())?;
            let text = format!(
                "candidate_set_id={} deleted={}",
                result.candidate_set_id, result.deleted
            );
            Ok(ToolOutput {
                content: vec![text_block(text)],
                structured: raw,
            })
        }
        "list" => {
            let mut params = Map::new();
            if let Some(include_assets) = object.get("include_assets") {
                params.insert("include_assets".to_string(), include_assets.clone());
            }
            let raw = config.call_value("candidates.list", Value::Object(params))?;
            let result: CandidateSetListResult = parse_result(raw.clone())?;
            let mut lines = vec![format!("candidate_sets: {}", result.sets.len())];
            for set in &result.sets {
                lines.push(format_candidate_summary(set));
            }
            Ok(ToolOutput {
                content: vec![text_block(lines.join("\n"))],
                structured: raw,
            })
        }
        "preview" => {
            let mut params = Map::new();
            for key in [
                "candidate_set_id",
                "index",
                "kind",
                "sequence",
                "frame_key",
                "frame_selector",
                "background",
                "columns",
            ] {
                if let Some(value) = object.get(key) {
                    params.insert(key.to_string(), value.clone());
                }
            }
            let raw = config.call_value("candidates.preview", Value::Object(params))?;
            let result: CandidatesPreviewResult = parse_result(raw.clone())?;
            let read_raw = config.call_value(
                "previews.read",
                json!({ "preview_id": result.preview.preview_id }),
            )?;
            let read: PreviewReadResult = parse_result(read_raw)?;
            let mut text = format_candidate_preview_text(&result);
            text.push('\n');
            text.push_str(&format_preview_manifest(&read.preview));
            text.push_str(&format!(
                "\npng: {} bytes sha256={}",
                read.byte_length, read.image_sha256
            ));
            let content = vec![
                text_block(text),
                image_block(read.data_base64.clone(), read.mime.clone()),
                resource_link(
                    format!("shiori://preview/{}", read.preview.preview_id),
                    format!("preview {}", read.preview.preview_id),
                    "image/png".to_string(),
                ),
            ];
            Ok(ToolOutput {
                content,
                structured: raw,
            })
        }
        _ => Err(CoreError::Api(ApiError::new(
            ErrorCode::InvalidRequest,
            format!("unknown manage_candidates action `{action}`"),
        ))),
    }
}
