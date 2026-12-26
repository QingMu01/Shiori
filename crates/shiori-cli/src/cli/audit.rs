//! `shiori audit read`, `shiori events watch` and `shiori conflict-decisions list`.

use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use shiori_api::{
    AuditOutcome, AuditReadParams, AuditReadResult, ConflictDecisionKind,
    ConflictDecisionListParams, ConflictDecisionListResult, EventsWatchParams, EventsWatchResult,
    FrameStructureMergeChoice, FrameStructureMergeResult, FrameStructureMergeStatus,
    MetadataMergeChoice, MetadataMergeResult, MetadataMergeStatus,
};

use super::args::{AuditCommands, ConflictDecisionCommands, EventsCommands};
use super::upload::{frame_structure_diff_text, frame_structure_summary_text};
use super::{CliError, admin_client, client_error_message, load_items_value, print_json};

fn parse_audit_outcome(text: &str) -> Result<AuditOutcome, CliError> {
    match text {
        "ok" => Ok(AuditOutcome::Ok),
        "error" => Ok(AuditOutcome::Error),
        other => Err(CliError::with_code(
            format!("invalid audit result `{other}` (expected ok or error)"),
            2,
        )),
    }
}

fn actor_kind_name(kind: shiori_api::ActorKind) -> &'static str {
    match kind {
        shiori_api::ActorKind::Ai => "ai",
        shiori_api::ActorKind::Human => "human",
        shiori_api::ActorKind::Admin => "admin",
        shiori_api::ActorKind::System => "system",
    }
}

pub(crate) fn cmd_audit(
    runtime_dir: &Path,
    json_output: bool,
    command: AuditCommands,
) -> Result<(), CliError> {
    let AuditCommands::Read {
        after_seq,
        limit,
        asset_id,
        session_id,
        command,
        result,
    } = command;
    let result = result.as_deref().map(parse_audit_outcome).transpose()?;
    let mut client = admin_client(runtime_dir)?;
    let output: AuditReadResult = client
        .admin_audit_read(&AuditReadParams {
            after_seq,
            limit,
            asset_id,
            session_id,
            command,
            result,
        })
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&output)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else if output.events.is_empty() {
        println!("No audit events");
    } else {
        for event in &output.events {
            let principal = event
                .principal
                .as_ref()
                .map(|principal| format!("{}:{}", actor_kind_name(principal.kind), principal.id))
                .unwrap_or_else(|| "-".to_string());
            let resource = event.resource.as_deref().unwrap_or("-");
            let detail = serde_json::to_string(&event.detail).unwrap_or_default();
            println!(
                "seq={} {} result={} command={} resource={} principal={} session={} detail={}",
                event.seq,
                event.at,
                event.result.as_str(),
                event.command,
                resource,
                principal,
                event.session_id.as_deref().unwrap_or("-"),
                detail
            );
        }
        println!("next_seq={} has_more={}", output.next_seq, output.has_more);
    }
    Ok(())
}

fn events_watch_human(result: &EventsWatchResult, epoch_change: Option<(u64, u64)>) {
    if let Some((previous, current)) = epoch_change {
        println!("stream_epoch_changed={previous}->{current}");
    }
    for event in &result.events {
        println!(
            "seq={} at={} event_type={} data={}",
            event.seq, event.at, event.event_type, event.data
        );
    }
    println!(
        "events={} next_seq={} latest_seq={} oldest_available_seq={} stream_epoch={} has_more={} gap={} timed_out={}",
        result.events.len(),
        result.next_seq,
        result.latest_seq,
        result.oldest_available_seq,
        result.stream_epoch,
        result.has_more,
        result.gap,
        result.timed_out
    );
}

pub(crate) fn cmd_events(
    runtime_dir: &Path,
    json_output: bool,
    command: EventsCommands,
) -> Result<(), CliError> {
    let EventsCommands::Watch {
        after_seq,
        limit,
        timeout_ms,
        follow,
    } = command;
    let mut client = admin_client(runtime_dir)?;
    let mut cursor = after_seq.unwrap_or(0);
    let mut seen_epoch: Option<u64> = None;
    loop {
        let result = client
            .events_watch(&EventsWatchParams {
                after_seq: Some(cursor),
                limit,
                timeout_ms,
            })
            .map_err(|error| CliError::new(client_error_message(error)))?;
        let epoch_change = seen_epoch
            .filter(|previous| *previous != result.stream_epoch)
            .map(|previous| (previous, result.stream_epoch));
        seen_epoch = Some(result.stream_epoch);
        if json_output {
            let value = serde_json::to_value(&result)
                .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
            print_json(&value)?;
        } else {
            events_watch_human(&result, epoch_change);
        }
        if result.next_seq > cursor {
            cursor = result.next_seq;
        }
        if !follow {
            break;
        }
        // A zero timeout cannot block; avoid spinning while following.
        if timeout_ms == Some(0) && result.events.is_empty() {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    Ok(())
}

pub(crate) fn cmd_conflict_decisions(
    runtime_dir: &Path,
    json_output: bool,
    command: ConflictDecisionCommands,
) -> Result<(), CliError> {
    let ConflictDecisionCommands::List {
        asset_id,
        kind,
        limit,
        cursor,
    } = command;
    let kind = match kind.as_deref() {
        None => None,
        Some("metadata") => Some(ConflictDecisionKind::Metadata),
        Some("frame_structure") => Some(ConflictDecisionKind::FrameStructure),
        Some(other) => {
            return Err(CliError::with_code(
                format!("invalid kind `{other}` (expected metadata or frame_structure)"),
                2,
            ));
        }
    };
    let mut client = admin_client(runtime_dir)?;
    let result: ConflictDecisionListResult = client
        .admin_conflict_decisions_list(&ConflictDecisionListParams {
            asset_id,
            kind,
            limit,
            cursor,
        })
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else if result.decisions.is_empty() {
        println!("No conflict decisions");
    } else {
        for decision in &result.decisions {
            let actor = decision.actor.to_string();
            let choices = Value::Array(decision.choices.clone()).to_string();
            let detail = decision.detail.to_string();
            println!(
                "decision_id={} kind={} asset_id={} base_ref={} expected_ref={} result_ref={} created_at={} actor={} choices={} detail={}",
                decision.decision_id,
                decision.kind.as_str(),
                decision.asset_id,
                decision.base_ref,
                decision.expected_ref,
                decision.result_ref.as_deref().unwrap_or("-"),
                decision.created_at,
                actor,
                choices,
                detail
            );
        }
        println!(
            "has_more={} decisions={}",
            result.has_more,
            result.decisions.len()
        );
        if let Some(next_cursor) = &result.next_cursor {
            println!("next_cursor={next_cursor}");
        }
    }
    Ok(())
}

pub(crate) fn parse_metadata_merge_choices(
    raw: &str,
) -> Result<Vec<MetadataMergeChoice>, CliError> {
    load_items_value(raw, "choices", "choices")?
        .into_iter()
        .map(|value| {
            serde_json::from_value::<MetadataMergeChoice>(value)
                .map_err(|error| CliError::new(format!("invalid metadata merge choice: {error}")))
        })
        .collect()
}

pub(crate) fn parse_frame_structure_merge_choices(
    raw: &str,
) -> Result<Vec<FrameStructureMergeChoice>, CliError> {
    load_items_value(raw, "choices", "choices")?
        .into_iter()
        .map(|value| {
            serde_json::from_value::<FrameStructureMergeChoice>(value).map_err(|error| {
                CliError::new(format!("invalid frame structure merge choice: {error}"))
            })
        })
        .collect()
}

fn metadata_merge_status_name(status: MetadataMergeStatus) -> &'static str {
    match status {
        MetadataMergeStatus::Merged => "merged",
        MetadataMergeStatus::WouldMerge => "would_merge",
        MetadataMergeStatus::NoChanges => "no_changes",
        MetadataMergeStatus::WouldNoChanges => "would_no_changes",
        MetadataMergeStatus::NeedsResolution => "needs_resolution",
    }
}

pub(crate) fn print_metadata_merge_human(result: &MetadataMergeResult) {
    println!("Status: {}", metadata_merge_status_name(result.status));
    println!("Asset: {}", result.asset_id);
    println!("Base revision: {}", result.base_revision);
    println!("Expected revision: {}", result.expected_revision);
    println!("Dry run: {}", result.dry_run);
    if let Some(revision) = result.revision {
        println!("Revision: {revision}");
    }
    if result.applied_fields.is_empty() {
        println!("Applied fields: none");
    } else {
        println!("Applied fields: {}", result.applied_fields.join(","));
    }
    if result.decisions.is_empty() {
        println!("Decisions: none");
    } else {
        println!("Decisions: {}", result.decisions.len());
        for decision in &result.decisions {
            let chosen = decision
                .chosen_value
                .as_ref()
                .map(Value::to_string)
                .unwrap_or_else(|| "-".to_string());
            println!(
                "  field={} decision={} chosen_value={chosen}",
                decision.field,
                decision.decision.as_str()
            );
        }
    }
    if result.conflicts.is_empty() {
        println!("Conflicts: none");
    } else {
        println!("Conflicts: {}", result.conflicts.len());
        for conflict in &result.conflicts {
            println!(
                "  field={} base={} local={} current={}",
                conflict.field, conflict.base, conflict.local, conflict.current
            );
        }
    }
    if let Some(metadata) = &result.metadata {
        println!("Metadata revision: {}", metadata.revision);
        if let Ok(Value::Object(fields)) = serde_json::to_value(&metadata.fields) {
            for (key, value) in fields {
                println!("  {key}: {value}");
            }
        }
    }
}

fn frame_structure_merge_status_name(status: FrameStructureMergeStatus) -> &'static str {
    match status {
        FrameStructureMergeStatus::Merged => "merged",
        FrameStructureMergeStatus::WouldMerge => "would_merge",
        FrameStructureMergeStatus::NoChanges => "no_changes",
        FrameStructureMergeStatus::WouldNoChanges => "would_no_changes",
    }
}

pub(crate) fn print_frame_structure_merge_human(result: &FrameStructureMergeResult) {
    println!(
        "Status: {}",
        frame_structure_merge_status_name(result.status)
    );
    println!("Asset: {}", result.asset_id);
    println!("Base version: {}", result.base_version_id);
    println!("Expected version: {}", result.expected_version_id);
    println!("Dry run: {}", result.dry_run);
    if let Some(version_id) = &result.version_id {
        println!("Version: {version_id}");
    }
    if let Some(version_number) = result.version_number {
        println!("Version number: {version_number}");
    }
    if let Some(summary) = &result.summary {
        println!("Summary: {}", frame_structure_summary_text(summary));
    }
    if let Some(diff) = &result.diff {
        println!("Diff: {}", frame_structure_diff_text(diff));
    }
    println!("Decisions: {}", result.decisions.len());
    for decision in &result.decisions {
        let field = decision.field.as_deref().unwrap_or("-");
        let value = decision
            .value
            .as_ref()
            .map(Value::to_string)
            .unwrap_or_else(|| "-".to_string());
        println!(
            "  field={field} decision={} value={value}",
            decision.decision.as_str()
        );
    }
}
