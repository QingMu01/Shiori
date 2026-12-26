//! `shiori rights get|revise|backfill|revert`.

use std::collections::BTreeMap;
use std::path::Path;

use shiori_api::{
    AdminRightsBackfillItem, AdminRightsBackfillParams, AdminRightsBackfillResult,
    AdminRightsRevertParams, AdminRightsReviseParams, RightsField, RightsFieldUpdate,
    RightsGetParams, RightsHistoryEntry, RightsSource, RightsView,
};

use super::args::RightsCommands;
use super::{
    CliError, admin_client, client_error_message, load_items_value, load_json_or_file, print_json,
};

pub(crate) fn json_enum_text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

fn parse_rights_fields(values: &[String]) -> Result<Option<Vec<RightsField>>, CliError> {
    if values.is_empty() {
        return Ok(None);
    }
    let mut fields = Vec::new();
    for value in values {
        let text = value.trim();
        if text.is_empty() {
            continue;
        }
        let Some(field) = RightsField::parse_text(text) else {
            return Err(CliError::with_code(
                format!(
                    "invalid rights field `{text}` (expected source_credential, license_scope, valid_from, valid_until, responsible_party, review_status or note)"
                ),
                2,
            ));
        };
        fields.push(field);
    }
    Ok(Some(fields))
}

fn rights_value_text(value: &shiori_api::RightsFieldValue) -> String {
    if !value.known {
        return "unknown".to_string();
    }
    match value.value.as_deref() {
        Some(text) if !text.is_empty() => format!("known value={text}"),
        _ => "known value=-".to_string(),
    }
}

fn rights_source_text(source: &RightsSource) -> String {
    let mut parts = vec![format!("kind={}", json_enum_text(&source.kind))];
    if let Some(kind) = &source.principal_kind {
        parts.push(format!("principal_kind={}", json_enum_text(kind)));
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

fn print_rights_history_entry(entry: &RightsHistoryEntry) {
    println!(
        "  revision {} at {} source=[{}] changes={}",
        entry.revision,
        entry.at,
        rights_source_text(&entry.source),
        entry.changes.len()
    );
    for change in &entry.changes {
        println!(
            "    {}: {} -> {}",
            change.field,
            rights_value_text(&change.before),
            rights_value_text(&change.after)
        );
    }
}

fn print_rights_view_human(view: &RightsView) {
    println!("Asset: {}", view.asset_id);
    println!("Revision: {}", view.revision);
    println!("Status: {}", view.status.as_str());
    let mut field_lines = Vec::new();
    for field in RightsField::ALL {
        let name = field.as_str();
        if let Some(value) = view.fields.get(name) {
            field_lines.push(format!("  {name}: {}", rights_value_text(value)));
        }
    }
    if field_lines.is_empty() {
        println!("Fields: none readable");
    } else {
        println!("Fields: {}", field_lines.len());
        for line in field_lines {
            println!("{line}");
        }
    }
    if view.field_sources.is_empty() {
        println!("Field sources: none");
    } else {
        println!("Field sources: {}", view.field_sources.len());
        for field in RightsField::ALL {
            if let Some(source) = view.field_sources.get(field.as_str()) {
                println!("  {}: {}", field.as_str(), rights_source_text(source));
            }
        }
    }
    match &view.history {
        None => println!("History: not requested"),
        Some(history) if history.is_empty() => println!("History: none"),
        Some(history) => {
            println!("History: {}", history.len());
            for entry in history {
                print_rights_history_entry(entry);
            }
        }
    }
}

fn parse_rights_updates(raw: &str) -> Result<BTreeMap<String, RightsFieldUpdate>, CliError> {
    let value = load_json_or_file(raw, "updates")?;
    let Some(object) = value.as_object() else {
        return Err(CliError::with_code(
            "updates must be a JSON object mapping rights fields to {known, value?}",
            2,
        ));
    };
    let map_value = if object.len() == 1
        && let Some(inner) = object.get("updates")
        && inner.is_object()
    {
        inner.clone()
    } else {
        value
    };
    serde_json::from_value::<BTreeMap<String, RightsFieldUpdate>>(map_value)
        .map_err(|error| CliError::with_code(format!("invalid rights updates: {error}"), 2))
}

pub(crate) fn cmd_rights(
    runtime_dir: &Path,
    json_output: bool,
    command: RightsCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        RightsCommands::Get {
            asset_id,
            fields,
            include_history,
        } => {
            let fields = parse_rights_fields(&fields)?;
            let view = client
                .assets_rights_get(&RightsGetParams {
                    asset_id,
                    fields,
                    include_history: Some(include_history),
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_rights_view_human(&view);
            }
        }
        RightsCommands::Revise {
            asset_id,
            expected_revision,
            updates,
            reason,
            idempotency_key,
        } => {
            let updates = parse_rights_updates(&updates)?;
            let view = client
                .admin_rights_revise(
                    &AdminRightsReviseParams {
                        asset_id,
                        expected_revision,
                        updates,
                        reason,
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_rights_view_human(&view);
            }
        }
        RightsCommands::Backfill {
            items,
            dry_run,
            atomic,
            batch_id,
            idempotency_key,
        } => {
            let items = load_items_value(&items, "items", "items")?
                .into_iter()
                .map(|value| {
                    serde_json::from_value::<AdminRightsBackfillItem>(value).map_err(|error| {
                        CliError::with_code(format!("invalid rights backfill item: {error}"), 2)
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let result = client
                .admin_rights_backfill(
                    &AdminRightsBackfillParams {
                        dry_run: Some(dry_run),
                        atomic: Some(atomic),
                        batch_id,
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
                print_rights_backfill_human(&result);
            }
        }
        RightsCommands::Revert {
            asset_id,
            expected_revision,
            to_revision,
            fields,
            reason,
            idempotency_key,
        } => {
            let fields = parse_rights_fields(&fields)?;
            let view = client
                .admin_rights_revert(
                    &AdminRightsRevertParams {
                        asset_id,
                        expected_revision,
                        to_revision,
                        fields,
                        reason,
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_rights_view_human(&view);
            }
        }
    }
    Ok(())
}

fn print_rights_backfill_human(result: &AdminRightsBackfillResult) {
    println!(
        "Backfill batch {} dry_run={} atomic={} status={} success={} failure={}",
        result.batch_id,
        result.dry_run,
        result.atomic,
        json_enum_text(&result.status),
        result.success_count,
        result.failure_count
    );
    for item in &result.items {
        println!(
            "  {} ok={} applied={} status={} revision={} changed=[{}] skipped=[{}]",
            item.asset_id,
            item.ok,
            item.applied,
            json_enum_text(&item.status),
            item.revision
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string()),
            item.changed_fields.join(","),
            item.skipped_fields.join(",")
        );
        if let Some(error) = &item.error {
            println!("    error={}: {}", error.code, error.message);
        }
    }
}
