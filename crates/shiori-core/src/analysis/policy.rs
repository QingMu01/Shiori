//! Per-task analysis policies and schedule windows (`admin.analysis.policy.*`).

use rusqlite::OptionalExtension;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    AnalysisPolicy, AnalysisPolicyListResult, AnalysisTrigger, AnalysisWindow, ApiError, ErrorCode,
    GetAnalysisPolicyParams, IDEMPOTENCY_RETENTION_SECONDS, TaskKind,
};

use super::providers::{load_settings, validate_provider_id};
use super::scheduler::reschedule_queued_units_tx;
use super::{invalid, mark_analysis_dirty};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// Timezone and local time helpers
// ---------------------------------------------------------------------------
pub(crate) fn parse_timezone_offset(value: &str) -> Result<i32, ApiError> {
    if value == "UTC" || value == "Z" {
        return Ok(0);
    }
    let bytes = value.as_bytes();
    if bytes.len() != 6 {
        return Err(invalid(
            "timezone",
            "invalid_timezone",
            "timezone must be UTC, Z or ±HH:MM",
        ));
    }
    let sign = match bytes[0] {
        b'+' => 1,
        b'-' => -1,
        _ => {
            return Err(invalid(
                "timezone",
                "invalid_timezone",
                "timezone must be UTC, Z or ±HH:MM",
            ));
        }
    };
    if bytes[3] != b':' {
        return Err(invalid(
            "timezone",
            "invalid_timezone",
            "timezone must be UTC, Z or ±HH:MM",
        ));
    }
    let hours_text = &value[1..3];
    let minutes_text = &value[4..6];
    if !hours_text.bytes().all(|b| b.is_ascii_digit())
        || !minutes_text.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(invalid(
            "timezone",
            "invalid_timezone",
            "timezone must be UTC, Z or ±HH:MM",
        ));
    }
    let hours: i32 = hours_text.parse().unwrap_or(99);
    let minutes: i32 = minutes_text.parse().unwrap_or(99);
    if hours > 23 || minutes > 59 {
        return Err(invalid(
            "timezone",
            "invalid_timezone",
            "timezone must be UTC, Z or ±HH:MM",
        ));
    }
    let total = sign * (hours * 60 + minutes);
    if !(-720..=840).contains(&total) {
        return Err(invalid(
            "timezone",
            "invalid_timezone",
            "timezone offset must be between -12:00 and +14:00",
        ));
    }
    Ok(total)
}

pub(crate) fn local_date_and_minutes(epoch: i64, offset_minutes: i32) -> (String, u32) {
    let utc = chrono::DateTime::<chrono::Utc>::from_timestamp(epoch, 0)
        .unwrap_or_else(|| chrono::DateTime::<chrono::Utc>::from_timestamp(0, 0).unwrap());
    let local = utc + chrono::Duration::minutes(offset_minutes as i64);
    let date = local.format("%Y-%m-%d").to_string();
    use chrono::Timelike;
    let minutes = local.hour() * 60 + local.minute();
    (date, minutes)
}

pub(super) fn parse_local_hhmm(value: &str) -> Option<u32> {
    let bytes = value.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return None;
    }
    if !value[0..2].bytes().all(|b| b.is_ascii_digit())
        || !value[3..5].bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let hours: u32 = value[0..2].parse().ok()?;
    let minutes: u32 = value[3..5].parse().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(hours * 60 + minutes)
}

fn validate_windows(windows: &[AnalysisWindow]) -> Result<Vec<(u32, u32)>, ApiError> {
    if windows.is_empty() {
        return Err(invalid(
            "windows",
            "windows_required",
            "scheduled policies require a non-empty windows list",
        ));
    }
    let mut parsed = Vec::with_capacity(windows.len());
    for window in windows {
        let Some(start) = parse_local_hhmm(&window.start_local) else {
            return Err(invalid(
                "windows",
                "invalid_window",
                "window times must use HH:MM",
            ));
        };
        let Some(end) = parse_local_hhmm(&window.end_local) else {
            return Err(invalid(
                "windows",
                "invalid_window",
                "window times must use HH:MM",
            ));
        };
        if start >= end {
            return Err(invalid(
                "windows",
                "invalid_window",
                "window start_local must be before end_local",
            ));
        }
        parsed.push((start, end));
    }
    Ok(parsed)
}

#[derive(Debug, Clone)]
pub(crate) struct PolicyRow {
    pub task_kind: TaskKind,
    pub enabled: bool,
    pub trigger: AnalysisTrigger,
    pub windows: Option<Vec<AnalysisWindow>>,
    pub provider_id: Option<String>,
    pub outbound_authorized: bool,
}

impl PolicyRow {
    fn to_api(&self) -> AnalysisPolicy {
        AnalysisPolicy {
            task_kind: self.task_kind,
            enabled: self.enabled,
            trigger: self.trigger,
            windows: self.windows.clone(),
            provider_id: self.provider_id.clone(),
            outbound_authorized: self.outbound_authorized,
        }
    }
}

fn trigger_as_str(trigger: AnalysisTrigger) -> &'static str {
    match trigger {
        AnalysisTrigger::Auto => "auto",
        AnalysisTrigger::Manual => "manual",
        AnalysisTrigger::Scheduled => "scheduled",
    }
}

fn parse_trigger(value: &str) -> Option<AnalysisTrigger> {
    match value {
        "auto" => Some(AnalysisTrigger::Auto),
        "manual" => Some(AnalysisTrigger::Manual),
        "scheduled" => Some(AnalysisTrigger::Scheduled),
        _ => None,
    }
}

pub(crate) fn task_kind_order() -> [TaskKind; 5] {
    [
        TaskKind::SemanticAnalysis,
        TaskKind::TextEmbedding,
        TaskKind::VisualEmbedding,
        TaskKind::Ocr,
        TaskKind::Transcription,
    ]
}

pub(super) fn parse_task_kind(value: &str) -> Option<TaskKind> {
    match value {
        "semantic_analysis" => Some(TaskKind::SemanticAnalysis),
        "text_embedding" => Some(TaskKind::TextEmbedding),
        "visual_embedding" => Some(TaskKind::VisualEmbedding),
        "ocr" => Some(TaskKind::Ocr),
        "transcription" => Some(TaskKind::Transcription),
        _ => None,
    }
}

pub(super) fn parse_usage_task_kind(value: &str) -> Option<TaskKind> {
    if let Some(kind) = parse_task_kind(value) {
        return Some(kind);
    }
    Some(match value {
        "query_embedding" => TaskKind::QueryEmbedding,
        "multimodal_rerank" => TaskKind::MultimodalRerank,
        _ => TaskKind::Unknown,
    })
}

pub(super) fn is_configurable_task(task: TaskKind) -> bool {
    matches!(
        task,
        TaskKind::SemanticAnalysis
            | TaskKind::TextEmbedding
            | TaskKind::VisualEmbedding
            | TaskKind::Ocr
            | TaskKind::Transcription
    )
}

fn default_policy_rows() -> Vec<PolicyRow> {
    vec![
        PolicyRow {
            task_kind: TaskKind::SemanticAnalysis,
            enabled: true,
            trigger: AnalysisTrigger::Manual,
            windows: None,
            provider_id: None,
            outbound_authorized: false,
        },
        PolicyRow {
            task_kind: TaskKind::TextEmbedding,
            enabled: false,
            trigger: AnalysisTrigger::Auto,
            windows: None,
            provider_id: None,
            outbound_authorized: false,
        },
        PolicyRow {
            task_kind: TaskKind::VisualEmbedding,
            enabled: false,
            trigger: AnalysisTrigger::Auto,
            windows: None,
            provider_id: None,
            outbound_authorized: false,
        },
        PolicyRow {
            task_kind: TaskKind::Ocr,
            enabled: false,
            trigger: AnalysisTrigger::Manual,
            windows: None,
            provider_id: None,
            outbound_authorized: false,
        },
        PolicyRow {
            task_kind: TaskKind::Transcription,
            enabled: false,
            trigger: AnalysisTrigger::Manual,
            windows: None,
            provider_id: None,
            outbound_authorized: false,
        },
    ]
}

pub(crate) fn load_policy(conn: &Connection, task_kind: TaskKind) -> Result<PolicyRow, ApiError> {
    type PolicyDbRow = (i64, String, Option<String>, Option<String>, i64);
    let row: Option<PolicyDbRow> = crate::storage::db::map_db(
        "analysis policy lookup",
        conn.query_row(
            "SELECT enabled, trigger, windows_json, provider_id, outbound_authorized
             FROM analysis_policies WHERE task_kind = ?1",
            params![task_kind.as_str()],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((enabled, trigger_text, windows_json, provider_id, outbound)) = row else {
        return default_policy_rows()
            .into_iter()
            .find(|policy| policy.task_kind == task_kind)
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "missing default policy"));
    };
    let trigger = parse_trigger(&trigger_text)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "invalid policy trigger"))?;
    let windows =
        match windows_json {
            Some(text) => Some(serde_json::from_str::<Vec<AnalysisWindow>>(&text).map_err(
                |error| crate::storage::db::internal_error("policy windows decode", error),
            )?),
            None => None,
        };
    Ok(PolicyRow {
        task_kind,
        enabled: enabled != 0,
        trigger,
        windows,
        provider_id,
        outbound_authorized: outbound != 0,
    })
}

pub(crate) fn load_all_policies(conn: &Connection) -> Result<Vec<PolicyRow>, ApiError> {
    let mut result = Vec::with_capacity(5);
    for task in task_kind_order() {
        result.push(load_policy(conn, task)?);
    }
    Ok(result)
}

pub(crate) fn policy_get(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(values, &["task_kind"], "policy get params")?;
        let parsed: GetAnalysisPolicyParams = crate::process::params::deserialize(values)?;
        if !is_configurable_task(parsed.task_kind) {
            return Err(invalid(
                "task_kind",
                "invalid_value",
                "task_kind must be semantic_analysis, text_embedding, visual_embedding, ocr or transcription",
            ));
        }
        let conn = state.db.lock();
        let policy = load_policy(&conn, parsed.task_kind)?;
        serde_json::to_value(policy.to_api())
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

pub(crate) fn policy_list(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(values, &[], "policy list params")?;
        let _: shiori_api::EmptyParams = crate::process::params::deserialize(values)?;
        let conn = state.db.lock();
        let policies: Vec<AnalysisPolicy> = load_all_policies(&conn)?
            .iter()
            .map(PolicyRow::to_api)
            .collect();
        serde_json::to_value(AnalysisPolicyListResult { policies })
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

pub(crate) fn policy_set(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match policy_set_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn policy_set_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.analysis.policy.set";
    crate::process::params::check_known_keys(
        values,
        &[
            "task_kind",
            "enabled",
            "trigger",
            "windows",
            "provider_id",
            "outbound_authorized",
        ],
        "policy set params",
    )?;
    let parsed: AnalysisPolicy = crate::process::params::deserialize(values)?;
    if !is_configurable_task(parsed.task_kind) {
        return Err(invalid(
            "task_kind",
            "invalid_value",
            "task_kind must be semantic_analysis, text_embedding, visual_embedding, ocr or transcription",
        ));
    }
    if parsed.trigger == AnalysisTrigger::Scheduled {
        let Some(windows) = &parsed.windows else {
            return Err(invalid(
                "windows",
                "windows_required",
                "scheduled policies require a non-empty windows list",
            ));
        };
        validate_windows(windows)?;
    } else if let Some(windows) = &parsed.windows
        && !windows.is_empty()
    {
        return Err(invalid(
            "windows",
            "windows_not_allowed",
            "windows are only allowed for scheduled policies",
        ));
    }
    if let Some(provider_id) = &parsed.provider_id {
        validate_provider_id(provider_id)?;
    }
    let windows_json = match &parsed.windows {
        Some(windows) if parsed.trigger == AnalysisTrigger::Scheduled => Some(
            serde_json::to_string(windows)
                .map_err(|error| crate::storage::db::internal_error("windows encode", error))?,
        ),
        _ => None,
    };
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    crate::storage::db::map_db(
        "analysis policy upsert",
        tx.execute(
            "INSERT INTO analysis_policies(
                task_kind, enabled, trigger, windows_json, provider_id,
                outbound_authorized, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(task_kind) DO UPDATE SET
                enabled = excluded.enabled,
                trigger = excluded.trigger,
                windows_json = excluded.windows_json,
                provider_id = excluded.provider_id,
                outbound_authorized = excluded.outbound_authorized,
                updated_at = excluded.updated_at",
            params![
                parsed.task_kind.as_str(),
                if parsed.enabled { 1i64 } else { 0i64 },
                trigger_as_str(parsed.trigger),
                windows_json,
                parsed.provider_id,
                if parsed.outbound_authorized {
                    1i64
                } else {
                    0i64
                },
                now_text,
            ],
        ),
    )?;
    let stored = load_policy(&tx, parsed.task_kind)?;
    let settings = load_settings(&tx)?;
    let offset = parse_timezone_offset(&settings.timezone)?;
    let (_, local_minutes) = local_date_and_minutes(now, offset);
    reschedule_queued_units_tx(&tx, &stored, local_minutes, &now_text)?;
    let resource = format!("policy:{}", parsed.task_kind.as_str());
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            json!({
                "task_kind": parsed.task_kind,
                "enabled": parsed.enabled,
                "trigger": parsed.trigger,
                "windows": parsed.windows,
                "provider_id": parsed.provider_id,
                "outbound_authorized": parsed.outbound_authorized,
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::set_setting(&tx, "search_documents_reconcile", "true")?;
    crate::storage::store::bump_index_generation(&tx)?;
    let value = serde_json::to_value(stored.to_api())
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        crate::storage::store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    mark_analysis_dirty();
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}
