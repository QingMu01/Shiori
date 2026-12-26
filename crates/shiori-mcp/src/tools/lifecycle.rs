//! Placement and lifecycle writes: `move_assets`, `delete_assets`
//! (trash) and `restore_assets`.

use serde_json::Value;
use shiori_api::{
    ErrorCode, LifecycleBatchResult, LifecycleItemStatus, MoveAssetItemStatus, MoveAssetsResult,
};

use super::text::{arguments_object, error_reason_or_message};
use super::{ToolOutput, text_block};
use crate::core_client::{CoreConfig, CoreError, parse_result};

fn move_status_str(status: MoveAssetItemStatus) -> &'static str {
    match status {
        MoveAssetItemStatus::Moved => "moved",
        MoveAssetItemStatus::WouldMove => "would_move",
        MoveAssetItemStatus::Unchanged => "unchanged",
        MoveAssetItemStatus::WouldUnchanged => "would_unchanged",
        MoveAssetItemStatus::Failed => "failed",
    }
}

fn format_move_assets_text(result: &MoveAssetsResult) -> String {
    let mut lines = vec![format!(
        "dry_run={} status={} success={} failure={}",
        result.dry_run,
        result.status.as_str(),
        result.success_count,
        result.failure_count
    )];
    for (index, item) in result.items.iter().enumerate() {
        if item.ok {
            let placement = item
                .placement
                .as_ref()
                .map(|placement| placement.path.as_str())
                .unwrap_or("-");
            lines.push(format!(
                "[{index}] {} {} placement={placement}",
                item.asset_id,
                move_status_str(item.status)
            ));
        } else {
            let mut line = format!("[{index}] {} failed", item.asset_id);
            match &item.error {
                Some(error) => {
                    line.push_str(&format!(
                        " error: {}: {}",
                        error.code.as_str(),
                        error_reason_or_message(error)
                    ));
                    if error.code == ErrorCode::Conflict {
                        match error.details.get("reason").and_then(Value::as_str) {
                            Some("placement_conflict") => {
                                if let Some(current_asset_id) = error
                                    .details
                                    .get("current_asset_id")
                                    .and_then(Value::as_str)
                                {
                                    line.push_str(&format!(" current_asset_id={current_asset_id}"));
                                }
                            }
                            Some("placement_changed") => {
                                if let Some(path) = error
                                    .details
                                    .get("current")
                                    .and_then(|current| current.get("placement"))
                                    .and_then(|placement| placement.get("path"))
                                    .and_then(Value::as_str)
                                {
                                    line.push_str(&format!(" current_placement={path}"));
                                }
                            }
                            _ => {}
                        }
                    } else if error.code == ErrorCode::StaleVersion
                        && let Some(version_id) = error
                            .details
                            .get("current")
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

pub(super) fn move_assets(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let mut params = object.clone();
    params.remove("idempotency_key");
    let raw = config.call_value_with_key("assets.move", Value::Object(params), idempotency_key)?;
    let result: MoveAssetsResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_move_assets_text(&result))],
        structured: raw,
    })
}

fn lifecycle_status_str(status: LifecycleItemStatus) -> &'static str {
    match status {
        LifecycleItemStatus::Trashed => "trashed",
        LifecycleItemStatus::WouldTrash => "would_trash",
        LifecycleItemStatus::Restored => "restored",
        LifecycleItemStatus::WouldRestore => "would_restore",
        LifecycleItemStatus::Unchanged => "unchanged",
        LifecycleItemStatus::Failed => "failed",
    }
}

fn format_lifecycle_summary(result: &LifecycleBatchResult) -> String {
    format!(
        "dry_run={} status={} success={} failure={}",
        result.dry_run,
        result.status.as_str(),
        result.success_count,
        result.failure_count
    )
}

fn format_trash_assets_text(result: &LifecycleBatchResult) -> String {
    let mut summary = format_lifecycle_summary(result);
    if result.approval_required == Some(true) {
        summary.push_str(" approval_required=true");
        if let Some(action) = &result.approval_action {
            summary.push_str(&format!(" approval_action={action}"));
        }
        if let Some(policy) = &result.policy {
            summary.push_str(&format!(" policy={policy}"));
        }
        if let Some(threshold) = result.threshold {
            summary.push_str(&format!(" threshold={threshold}"));
        }
        if let Some(planned) = result.planned_changes {
            summary.push_str(&format!(" planned_changes={planned}"));
        }
        if let Some(digest) = &result.preview_digest {
            summary.push_str(&format!(" preview_digest={digest}"));
        }
    }
    let mut lines = vec![summary];
    for (index, item) in result.items.iter().enumerate() {
        if item.ok {
            let mut line = format!(
                "[{index}] {} {}",
                item.asset_id,
                lifecycle_status_str(item.status)
            );
            if item.changed
                && let Some(purge_after) = &item.purge_after
            {
                line.push_str(&format!(" purge_after={purge_after}"));
            }
            lines.push(line);
        } else {
            let mut line = format!("[{index}] {} failed", item.asset_id);
            match &item.error {
                Some(error) => line.push_str(&format!(
                    " error: {}: {}",
                    error.code.as_str(),
                    error_reason_or_message(error)
                )),
                None => line.push_str(" error: internal: error"),
            }
            lines.push(line);
        }
    }
    lines.join("\n")
}

pub(super) fn delete_assets(
    config: &CoreConfig,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let mut params = object.clone();
    params.remove("idempotency_key");
    let raw = config.call_value_with_key("assets.trash", Value::Object(params), idempotency_key)?;
    let result: LifecycleBatchResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_trash_assets_text(&result))],
        structured: raw,
    })
}

fn format_restore_assets_text(result: &LifecycleBatchResult) -> String {
    let mut lines = vec![format_lifecycle_summary(result)];
    for (index, item) in result.items.iter().enumerate() {
        if item.ok {
            let mut line = format!(
                "[{index}] {} {}",
                item.asset_id,
                lifecycle_status_str(item.status)
            );
            if let Some(placement) = &item.placement {
                line.push_str(&format!(" placement={}", placement.path));
            }
            lines.push(line);
        } else {
            let mut line = format!("[{index}] {} failed", item.asset_id);
            match &item.error {
                Some(error) => line.push_str(&format!(
                    " error: {}: {}",
                    error.code.as_str(),
                    error_reason_or_message(error)
                )),
                None => line.push_str(" error: internal: error"),
            }
            lines.push(line);
        }
    }
    lines.join("\n")
}

pub(super) fn restore_assets(
    config: &CoreConfig,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let mut params = object.clone();
    params.remove("idempotency_key");
    let raw =
        config.call_value_with_key("assets.restore", Value::Object(params), idempotency_key)?;
    let result: LifecycleBatchResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_restore_assets_text(&result))],
        structured: raw,
    })
}
