//! Library rules: `shiori field-policy|tag-promotion|controlled-terms`.

use std::path::Path;

use shiori_api::{
    ClientError, ControlledTermSetParams, FieldPolicyMode, FieldPolicySetParams,
    GetFieldPolicyParams, TagPromotionListParams, TagPromotionListResult, TagPromotionPolicy,
    TagPromotionRevertParams, TagPromotionRevertResult, TagPromotionSetParams,
};

use super::args::{ControlledTermsCommands, FieldPolicyCommands, TagPromotionCommands};
use super::{CliError, admin_client, client_error_message, print_json};

fn parse_field_policy_mode(text: &str) -> Result<FieldPolicyMode, CliError> {
    match text {
        "open" => Ok(FieldPolicyMode::Open),
        "restricted" => Ok(FieldPolicyMode::Restricted),
        other => Err(CliError::with_code(
            format!("invalid field policy mode `{other}` (expected open or restricted)"),
            2,
        )),
    }
}

fn parse_field_source_kind(text: &str) -> Result<shiori_api::FieldSourceKind, CliError> {
    match text {
        "ai" => Ok(shiori_api::FieldSourceKind::Ai),
        "human" => Ok(shiori_api::FieldSourceKind::Human),
        other => Err(CliError::with_code(
            format!("invalid allowed kind `{other}` (expected ai or human)"),
            2,
        )),
    }
}

fn field_policy_human(policy: &shiori_api::FieldPolicy) {
    let kinds = policy
        .allowed_kinds
        .iter()
        .map(|kind| {
            serde_json::to_value(kind)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(",");
    let mode = match policy.mode {
        FieldPolicyMode::Open => "open",
        FieldPolicyMode::Restricted => "restricted",
    };
    println!(
        "{} mode={} allowed_kinds=[{kinds}] updated_at={}",
        policy.field, mode, policy.updated_at
    );
}

pub(crate) fn cmd_field_policy(
    runtime_dir: &Path,
    json_output: bool,
    command: FieldPolicyCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        FieldPolicyCommands::Get { field } => {
            let policy = client
                .admin_field_policy_get(&GetFieldPolicyParams { field })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&policy)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                field_policy_human(&policy);
            }
        }
        FieldPolicyCommands::List => {
            let result = client
                .admin_field_policy_list()
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                for policy in &result.policies {
                    field_policy_human(policy);
                }
            }
        }
        FieldPolicyCommands::Set {
            field,
            mode,
            allowed_kinds,
            idempotency_key,
        } => {
            let mode = parse_field_policy_mode(&mode)?;
            let allowed_kinds = allowed_kinds
                .iter()
                .map(|kind| parse_field_source_kind(kind))
                .collect::<Result<Vec<_>, _>>()?;
            let policy = client
                .admin_field_policy_set(
                    &FieldPolicySetParams {
                        field,
                        mode,
                        allowed_kinds: (!allowed_kinds.is_empty()).then_some(allowed_kinds),
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&policy)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                field_policy_human(&policy);
            }
        }
    }
    Ok(())
}

fn print_tag_promotion_policy(policy: &TagPromotionPolicy) {
    println!(
        "enabled={} min_confidence={} updated_at={}",
        policy.enabled, policy.min_confidence, policy.updated_at
    );
}

pub(crate) fn cmd_tag_promotion(
    runtime_dir: &Path,
    json_output: bool,
    command: TagPromotionCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        TagPromotionCommands::Get => {
            let policy = client
                .admin_tag_promotion_get()
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&policy)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_tag_promotion_policy(&policy);
            }
        }
        TagPromotionCommands::Set {
            enabled,
            min_confidence,
            idempotency_key,
        } => {
            let params = TagPromotionSetParams {
                enabled,
                min_confidence,
            };
            let policy = client
                .admin_tag_promotion_set(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&policy)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_tag_promotion_policy(&policy);
            }
        }
        TagPromotionCommands::List {
            batch_key,
            asset_id,
        } => {
            let result: TagPromotionListResult = client
                .admin_tag_promotion_list(&TagPromotionListParams {
                    batch_key,
                    asset_id,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if result.promotions.is_empty() {
                println!("No tag promotions");
            } else {
                for promotion in &result.promotions {
                    println!(
                        "{} batch={} asset={} version={} revisions={}->{} tags=[{}] provider={} model={}@{} created_at={} reverted_at={}",
                        promotion.promotion_id,
                        promotion.batch_key,
                        promotion.asset_id,
                        promotion.version_id,
                        promotion.from_revision,
                        promotion.to_revision,
                        promotion.tags.join(","),
                        promotion.provider_id,
                        promotion.model,
                        promotion.model_version,
                        promotion.created_at,
                        promotion.reverted_at.as_deref().unwrap_or("-")
                    );
                }
            }
        }
        TagPromotionCommands::Revert {
            batch_key,
            dry_run,
            idempotency_key,
        } => {
            let result: TagPromotionRevertResult = client
                .admin_tag_promotion_revert(
                    &TagPromotionRevertParams {
                        batch_key,
                        dry_run: Some(dry_run),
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
                    "Batch {}: status={} dry_run={} success={} failure={}",
                    result.batch_key,
                    result.status.as_str(),
                    result.dry_run,
                    result.success_count,
                    result.failure_count
                );
                for (index, item) in result.items.iter().enumerate() {
                    if item.ok {
                        let status = match item.status {
                            shiori_api::TagPromotionRevertItemStatus::Reverted => "reverted",
                            shiori_api::TagPromotionRevertItemStatus::Unchanged => "unchanged",
                            shiori_api::TagPromotionRevertItemStatus::WouldRevert => "would_revert",
                            shiori_api::TagPromotionRevertItemStatus::Failed => "failed",
                        };
                        println!(
                            "[{index}] {} {status} applied={} removed=[{}] revision={}",
                            item.asset_id,
                            item.applied,
                            item.removed_tags.join(","),
                            item.metadata_revision
                                .map(|revision| revision.to_string())
                                .unwrap_or_else(|| "-".to_string())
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

pub(crate) fn cmd_controlled_terms(
    runtime_dir: &Path,
    json_output: bool,
    command: ControlledTermsCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        ControlledTermsCommands::List => {
            let result = client
                .admin_controlled_terms_list()
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if result.terms.is_empty() {
                println!("No controlled terms");
            } else {
                for term in &result.terms {
                    println!("{}  aliases=[{}]", term.canonical, term.aliases.join(","));
                }
            }
        }
        ControlledTermsCommands::Set {
            canonical,
            aliases,
            idempotency_key,
        } => {
            let result = client
                .admin_controlled_terms_set(
                    &ControlledTermSetParams { canonical, aliases },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "{}  aliases=[{}]",
                    result.term.canonical,
                    result.term.aliases.join(",")
                );
            }
        }
    }
    Ok(())
}
