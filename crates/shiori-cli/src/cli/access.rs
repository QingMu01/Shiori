//! `shiori access-rule list|get|set|delete` and `shiori search-service get|set|sync`.

use std::path::Path;

use serde_json::Value;
use shiori_api::{
    AccessRuleDeleteParams, AccessRuleDeleteResult, AccessRuleGetParams, AccessRuleListParams,
    AccessRuleListResult, AccessRuleSetParams, AccessRuleSetResult, AccessRuleView,
    SearchServiceSetParams, SearchServiceStatus, SearchServiceSyncResult,
};

use super::args::{AccessRuleCommands, SearchServiceCommands};
use super::rights::json_enum_text;
use super::session::parse_principal_kind;
use super::{CliError, admin_client, client_error_message, load_json_or_file, print_json};

fn print_access_rule_human(rule: &AccessRuleView) {
    println!("Rule: {}", rule.rule_id);
    println!(
        "  principal: {}:{}",
        json_enum_text(&rule.principal_kind),
        rule.principal_id
    );
    println!(
        "  effect: {}  resource_scope: {}  placement_prefix: {}  asset_ids: [{}]",
        json_enum_text(&rule.effect),
        json_enum_text(&rule.resource_scope),
        rule.placement_prefix.as_deref().unwrap_or("-"),
        rule.asset_ids.join(",")
    );
    println!(
        "  field_scope: {}  fields: [{}]  collection_scope: {}  collection_ids: [{}]",
        json_enum_text(&rule.field_scope),
        rule.fields.join(","),
        json_enum_text(&rule.collection_scope),
        rule.collection_ids.join(",")
    );
    println!(
        "  revision: {}  created_at: {}  updated_at: {}  updated_by: {}:{}",
        rule.revision,
        rule.created_at,
        rule.updated_at,
        json_enum_text(&rule.updated_by.kind),
        rule.updated_by.principal_id.as_deref().unwrap_or("-")
    );
}

fn print_search_service_status(status: &SearchServiceStatus) {
    println!("enabled={}", status.enabled);
    println!("endpoint={}", status.endpoint.as_deref().unwrap_or("none"));
    println!("snapshot_path={}", status.snapshot_path);
    println!("snapshot_exists={}", status.snapshot_exists);
    println!("snapshot_valid={}", status.snapshot_valid);
    println!(
        "snapshot_library_id={}",
        status.snapshot_library_id.as_deref().unwrap_or("none")
    );
    println!(
        "snapshot_index_generation={}",
        status
            .snapshot_index_generation
            .map(|value| value.to_string())
            .unwrap_or_else(|| "none".to_string())
    );
    println!(
        "snapshot_generated_at={}",
        status.snapshot_generated_at.as_deref().unwrap_or("none")
    );
    println!(
        "snapshot_sha256={}",
        status.snapshot_sha256.as_deref().unwrap_or("none")
    );
    println!("snapshot_document_count={}", status.snapshot_document_count);
    println!(
        "current_index_generation={}",
        status.current_index_generation
    );
    println!("snapshot_in_sync={}", status.snapshot_in_sync);
}

fn print_search_service_sync(result: &SearchServiceSyncResult) {
    println!("library_id={}", result.library_id);
    println!("index_generation={}", result.index_generation);
    println!("document_count={}", result.document_count);
    println!("snapshot_sha256={}", result.snapshot_sha256);
    println!("generated_at={}", result.generated_at);
    println!("snapshot_path={}", result.snapshot_path);
}

pub(crate) fn cmd_search_service(
    runtime_dir: &Path,
    json_output: bool,
    command: SearchServiceCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        SearchServiceCommands::Get => {
            let status = client
                .admin_search_service_get()
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&status)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_search_service_status(&status);
            }
        }
        SearchServiceCommands::Set {
            enabled,
            endpoint,
            idempotency_key,
        } => {
            let result = client
                .admin_search_service_set(
                    &SearchServiceSetParams { enabled, endpoint },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("enabled={}", result.enabled);
                println!("endpoint={}", result.endpoint.as_deref().unwrap_or("none"));
                println!("changed={}", result.changed);
            }
        }
        SearchServiceCommands::Sync { idempotency_key } => {
            let result = client
                .admin_search_service_sync(idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_search_service_sync(&result);
            }
        }
    }
    Ok(())
}

pub(crate) fn cmd_access_rule(
    runtime_dir: &Path,
    json_output: bool,
    command: AccessRuleCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        AccessRuleCommands::List {
            principal_kind,
            principal_id,
            limit,
        } => {
            let principal_kind = principal_kind
                .as_deref()
                .map(parse_principal_kind)
                .transpose()?;
            let mut result: AccessRuleListResult = client
                .admin_access_rule_list(&AccessRuleListParams {
                    principal_kind,
                    principal_id,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if let Some(limit) = limit {
                result.rules.truncate(limit);
            }
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if result.rules.is_empty() {
                println!(
                    "No access rules (access_generation={})",
                    result.access_generation
                );
            } else {
                for rule in &result.rules {
                    print_access_rule_human(rule);
                }
                println!("access_generation={}", result.access_generation);
            }
        }
        AccessRuleCommands::Get { rule_id } => {
            let rule = client
                .admin_access_rule_get(&AccessRuleGetParams { rule_id })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&rule)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_access_rule_human(&rule);
            }
        }
        AccessRuleCommands::Set {
            rule,
            expected_revision,
            idempotency_key,
        } => {
            let mut value = load_json_or_file(&rule, "rule")?;
            let Some(object) = value.as_object_mut() else {
                return Err(CliError::with_code("rule must be a JSON object", 2));
            };
            if let Some(expected_revision) = expected_revision {
                object.insert(
                    "expected_revision".to_string(),
                    Value::from(expected_revision),
                );
            }
            let params = serde_json::from_value::<AccessRuleSetParams>(value)
                .map_err(|error| CliError::with_code(format!("invalid access rule: {error}"), 2))?;
            let result: AccessRuleSetResult = client
                .admin_access_rule_set(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "Rule {} {} (access_generation={}, index_generation={})",
                    result.rule.rule_id,
                    if result.created { "created" } else { "updated" },
                    result.access_generation,
                    result.index_generation
                );
                print_access_rule_human(&result.rule);
            }
        }
        AccessRuleCommands::Delete {
            rule_id,
            expected_revision,
            idempotency_key,
        } => {
            let result: AccessRuleDeleteResult = client
                .admin_access_rule_delete(
                    &AccessRuleDeleteParams {
                        rule_id,
                        expected_revision,
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "Rule {} deleted (access_generation={}, index_generation={})",
                    result.rule_id, result.access_generation, result.index_generation
                );
            }
        }
    }
    Ok(())
}
