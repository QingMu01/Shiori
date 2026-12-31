//! `get_rights`: per-asset rights facts with their known / unknown state
//! and revision history.

use serde_json::Value;
use shiori_api::{RightsField, RightsFieldValue, RightsSource, RightsView};

use super::{ToolOutput, text_block};
use crate::context::CallContext;
use crate::core_client::{CoreError, parse_result};

fn serde_enum_text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

fn format_rights_field_value(value: &RightsFieldValue) -> String {
    if !value.known {
        return "unknown".to_string();
    }
    match value.value.as_deref() {
        Some(text) if !text.is_empty() => format!("known value={text}"),
        _ => "known value=-".to_string(),
    }
}

fn format_rights_source(source: &RightsSource) -> String {
    let mut parts = vec![format!("kind={}", serde_enum_text(&source.kind))];
    if let Some(kind) = &source.principal_kind {
        parts.push(format!("principal_kind={}", serde_enum_text(kind)));
    }
    if let Some(id) = &source.principal_id {
        parts.push(format!("principal_id={id}"));
    }
    if let Some(session_id) = &source.session_id {
        parts.push(format!("session_id={session_id}"));
    }
    if let Some(adapter) = &source.adapter {
        parts.push(format!("adapter={adapter}"));
    }
    parts.push(format!("written_at={}", source.written_at));
    if let Some(reason) = &source.reason {
        parts.push(format!("reason={reason}"));
    }
    if let Some(policy) = &source.policy {
        parts.push(format!("policy={policy}"));
    }
    if let Some(batch_id) = &source.batch_id {
        parts.push(format!("batch_id={batch_id}"));
    }
    parts.join(" ")
}

fn format_rights_view_text(view: &RightsView) -> String {
    let mut lines = vec![
        format!("asset_id: {}", view.asset_id),
        format!("revision: {}", view.revision),
        format!("status: {}", view.status.as_str()),
    ];
    let mut field_lines = Vec::new();
    for field in RightsField::ALL {
        let name = field.as_str();
        if let Some(value) = view.fields.get(name) {
            field_lines.push(format!("  {name}: {}", format_rights_field_value(value)));
        }
    }
    if field_lines.is_empty() {
        lines.push("fields: none readable".to_string());
    } else {
        lines.push(format!("fields: {}", field_lines.len()));
        lines.extend(field_lines);
    }
    if view.field_sources.is_empty() {
        lines.push("field_sources: none".to_string());
    } else {
        lines.push(format!("field_sources: {}", view.field_sources.len()));
        for field in RightsField::ALL {
            if let Some(source) = view.field_sources.get(field.as_str()) {
                lines.push(format!(
                    "  {}: {}",
                    field.as_str(),
                    format_rights_source(source)
                ));
            }
        }
    }
    match &view.history {
        None => lines.push("history: not requested".to_string()),
        Some(history) if history.is_empty() => lines.push("history: none".to_string()),
        Some(history) => {
            lines.push(format!("history: {}", history.len()));
            for entry in history {
                lines.push(format!(
                    "  revision {} at {} source=[{}] changes={}",
                    entry.revision,
                    entry.at,
                    format_rights_source(&entry.source),
                    entry.changes.len()
                ));
                for change in &entry.changes {
                    lines.push(format!(
                        "    {}: {} -> {}",
                        change.field,
                        format_rights_field_value(&change.before),
                        format_rights_field_value(&change.after)
                    ));
                }
            }
        }
    }
    lines.join("\n")
}

pub(super) fn get_rights(ctx: &CallContext, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let raw = ctx.call_value("assets.rights.get", arguments.clone())?;
    let view: RightsView = parse_result(raw.clone())?;
    let text = format_rights_view_text(&view);
    Ok(ToolOutput {
        content: vec![text_block(text)],
        structured: raw,
    })
}
