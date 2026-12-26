//! `shiori approval request|list|get|decide|revoke` and approval policy.

use std::path::Path;

use shiori_api::{
    ApprovalDecideParams, ApprovalDecision, ApprovalExecuteParams, ApprovalGetParams,
    ApprovalListParams, ApprovalPolicy, ApprovalPolicySetParams, ApprovalRequestParams,
    ApprovalRevokeParams, ApprovalStatus, ApprovalSummary, ApprovalView, ClientError,
};

use super::args::{ApprovalCommands, ApprovalPolicyCommands};
use super::{CliError, admin_client, client_error_message, load_json_or_file, print_json};

fn parse_approval_status_cli(text: &str) -> Result<ApprovalStatus, CliError> {
    match text {
        "pending" => Ok(ApprovalStatus::Pending),
        "approved" => Ok(ApprovalStatus::Approved),
        "denied" => Ok(ApprovalStatus::Denied),
        "expired" => Ok(ApprovalStatus::Expired),
        "revoked" => Ok(ApprovalStatus::Revoked),
        "consumed" => Ok(ApprovalStatus::Consumed),
        other => Err(CliError::with_code(
            format!("invalid approval status `{other}`"),
            2,
        )),
    }
}

fn parse_approval_decision_cli(text: &str) -> Result<ApprovalDecision, CliError> {
    match text {
        "approve" => Ok(ApprovalDecision::Approve),
        "deny" => Ok(ApprovalDecision::Deny),
        other => Err(CliError::with_code(
            format!("invalid approval decision `{other}` (expected approve or deny)"),
            2,
        )),
    }
}

fn parse_bool_cli(text: &str, field: &str) -> Result<bool, CliError> {
    match text {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(CliError::with_code(
            format!("invalid value `{other}` for {field} (expected true or false)"),
            2,
        )),
    }
}

fn print_approval_summary_human(summary: &ApprovalSummary) {
    let session = summary
        .requester
        .session_id
        .as_deref()
        .map(|id| format!(" session={id}"))
        .unwrap_or_default();
    println!(
        "{}  {}  {}  requester={}:{}{}  expires={}  created={}",
        summary.approval_id,
        summary.action,
        summary.status.as_str(),
        summary.requester.kind.as_str(),
        summary.requester.principal_id,
        session,
        summary.expires_at,
        summary.created_at
    );
}

fn print_approval_view_human(view: &ApprovalView) {
    println!("approval_id={}", view.approval_id);
    println!("action={}", view.action);
    println!("status={}", view.status.as_str());
    let session = view
        .requester
        .session_id
        .as_deref()
        .map(|id| format!(" session_id={id}"))
        .unwrap_or_default();
    println!(
        "requester={}:{}{}",
        view.requester.kind.as_str(),
        view.requester.principal_id,
        session
    );
    if let Some(target) = &view.target_session_id {
        println!("target_session_id={target}");
    }
    println!(
        "params={}",
        serde_json::to_string(&view.params).unwrap_or_default()
    );
    println!("payload_digest={}", view.payload_digest);
    println!("preview_digest={}", view.preview_digest);
    println!("created_at={}", view.created_at);
    println!("expires_at={}", view.expires_at);
    if let Some(decided_at) = &view.decided_at {
        println!("decided_at={decided_at}");
    }
    if let Some(decided_by) = &view.decided_by {
        println!(
            "decided_by={}",
            serde_json::to_string(decided_by).unwrap_or_default()
        );
    }
    if let Some(reason) = &view.decision_reason {
        println!("decision_reason={reason}");
    }
    if let Some(executed_at) = &view.executed_at {
        println!("executed_at={executed_at}");
    }
    if let Some(result) = &view.execution_result {
        println!(
            "execution_result={}",
            serde_json::to_string(result).unwrap_or_default()
        );
    }
    if let Some(error) = &view.execution_error {
        println!(
            "execution_error={}",
            client_error_message(ClientError::Api(error.clone()))
        );
    }
    if let Some(revoked_at) = &view.revoked_at {
        println!("revoked_at={revoked_at}");
    }
    if let Some(reason) = &view.revoked_reason {
        println!("revoked_reason={reason}");
    }
}

fn print_approval_policy_human(policy: &ApprovalPolicy) {
    println!("bulk_delete_threshold={}", policy.bulk_delete_threshold);
    println!("approval_ttl_seconds={}", policy.approval_ttl_seconds);
    println!(
        "restricted_field_approval={}",
        policy.restricted_field_approval
    );
    println!("max_pending_per_session={}", policy.max_pending_per_session);
    println!("updated_at={}", policy.updated_at.as_deref().unwrap_or("-"));
}

pub(crate) fn cmd_approval(
    runtime_dir: &Path,
    json_output: bool,
    command: ApprovalCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        ApprovalCommands::Request {
            action,
            params,
            target_session,
            idempotency_key,
        } => {
            let params = load_json_or_file(&params, "params")?;
            let request = ApprovalRequestParams {
                action,
                params,
                target_session_id: target_session,
            };
            let result = client
                .approval_request(&request, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_approval_view_human(&result);
            }
        }
        ApprovalCommands::List {
            status,
            action,
            session,
            limit,
            cursor,
        } => {
            let status = status
                .as_deref()
                .map(parse_approval_status_cli)
                .transpose()?;
            let result = client
                .admin_approval_list(&ApprovalListParams {
                    status,
                    action,
                    session_id: session,
                    limit,
                    cursor,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if result.approvals.is_empty() {
                println!("No approvals");
            } else {
                for summary in &result.approvals {
                    print_approval_summary_human(summary);
                }
                if let Some(cursor) = &result.next_cursor {
                    println!("Next cursor: {cursor}");
                }
            }
        }
        ApprovalCommands::Get { approval_id } => {
            let view = client
                .admin_approval_get(&ApprovalGetParams { approval_id })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_approval_view_human(&view);
            }
        }
        ApprovalCommands::Decide {
            approval_id,
            decision,
            reason,
            idempotency_key,
        } => {
            let decision = parse_approval_decision_cli(&decision)?;
            let view = client
                .admin_approval_decide(
                    &ApprovalDecideParams {
                        approval_id,
                        decision,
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
                print_approval_view_human(&view);
            }
        }
        ApprovalCommands::Execute {
            approval_id,
            idempotency_key,
        } => {
            let result = client
                .admin_approval_execute(
                    &ApprovalExecuteParams { approval_id },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("approval_id={}", result.approval_id);
                println!("action={}", result.action);
                println!("status={}", result.status.as_str());
                println!("executed_at={}", result.executed_at);
                println!(
                    "result={}",
                    serde_json::to_string(&result.result).unwrap_or_default()
                );
            }
        }
        ApprovalCommands::Revoke {
            approval_id,
            reason,
            idempotency_key,
        } => {
            let view = client
                .admin_approval_revoke(
                    &ApprovalRevokeParams {
                        approval_id,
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
                print_approval_view_human(&view);
            }
        }
        ApprovalCommands::Policy { command } => match command {
            ApprovalPolicyCommands::Get => {
                let policy = client
                    .admin_approval_policy_get()
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&policy)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_approval_policy_human(&policy);
                }
            }
            ApprovalPolicyCommands::Set {
                bulk_delete_threshold,
                approval_ttl_seconds,
                restricted_field_approval,
                max_pending_per_session,
                idempotency_key,
            } => {
                let restricted_field_approval = restricted_field_approval
                    .as_deref()
                    .map(|text| parse_bool_cli(text, "restricted_field_approval"))
                    .transpose()?;
                let params = ApprovalPolicySetParams {
                    bulk_delete_threshold,
                    approval_ttl_seconds,
                    restricted_field_approval,
                    max_pending_per_session,
                };
                let policy = client
                    .admin_approval_policy_set(&params, idempotency_key.as_deref())
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&policy)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_approval_policy_human(&policy);
                }
            }
        },
    }
    Ok(())
}
