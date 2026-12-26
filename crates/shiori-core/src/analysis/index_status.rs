//! Space usage per index generation and `admin.analysis.index.status`.

use std::collections::{BTreeMap, HashSet};

use rusqlite::{Connection, params};
use serde_json::Value;
use shiori_api::{
    AnalysisIndexStatusParams, AnalysisIndexStatusResult, ApiError, IndexBuildJobView,
    IndexHeadStatusView, IndexSpaceTaskCoverage, IndexSpaceUsage, IndexSpaceView, IndexUsageToday,
    JobProgress, JobStatus, TaskKind,
};

use super::index_head::{IndexHeadRow, effective_provider_view, list_index_heads};
use super::policy::{
    is_configurable_task, local_date_and_minutes, parse_task_kind, parse_timezone_offset,
    task_kind_order,
};
use super::providers::{load_provider, load_settings, space_id_for};
use super::switch::{SwitchJobRecord, list_switch_jobs, switch_payload_matches_target};
use super::switch_apply::space_coverage_for_identity;
use super::{ProviderIdentity, invalid};
use crate::process::state::CoreState;
use crate::storage::time::now_epoch;

struct SpaceAccum {
    space_id: String,
    provider_id: String,
    model: String,
    model_version: String,
    tasks: Vec<TaskKind>,
    active: bool,
    previous: bool,
    shared: bool,
}

fn push_space_task(tasks: &mut Vec<TaskKind>, task: TaskKind) {
    if !tasks.contains(&task) {
        tasks.push(task);
    }
}

fn provider_shared_flag(
    conn: &Connection,
    provider_id: &str,
    model: &str,
    model_version: &str,
) -> Result<bool, ApiError> {
    Ok(load_provider(conn, provider_id)?.is_some_and(|row| {
        row.model == model
            && row.version == model_version
            && row.shared_image_text_space
            && row.supports(TaskKind::TextEmbedding)
            && row.supports(TaskKind::VisualEmbedding)
    }))
}

pub(super) fn task_dimensions(
    conn: &Connection,
    task: TaskKind,
    identity: &ProviderIdentity,
) -> Result<Vec<u32>, ApiError> {
    if !matches!(task, TaskKind::TextEmbedding | TaskKind::VisualEmbedding) {
        return Ok(Vec::new());
    }
    let mut statement = crate::storage::db::map_db(
        "space dimensions prepare",
        conn.prepare(
            "SELECT DISTINCT dimensions FROM analysis_vectors
             WHERE task_kind = ?1 AND provider_id = ?2 AND model = ?3 AND model_version = ?4
             ORDER BY dimensions ASC",
        ),
    )?;
    let rows = statement
        .query_map(
            params![task.as_str(), identity.0, identity.1, identity.2],
            |row| row.get::<_, i64>(0),
        )
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("space dimensions query", rows)?;
    Ok(rows
        .into_iter()
        .filter_map(|value| u32::try_from(value.max(0)).ok())
        .collect())
}

fn space_usage_for_tasks(
    conn: &Connection,
    tasks: &[TaskKind],
    identity: &ProviderIdentity,
) -> Result<IndexSpaceUsage, ApiError> {
    let mut allowed: HashSet<&'static str> = HashSet::new();
    for task in tasks {
        match task {
            TaskKind::SemanticAnalysis => {
                allowed.insert("semantic_analysis");
            }
            TaskKind::Ocr => {
                allowed.insert("ocr");
            }
            TaskKind::Transcription => {
                allowed.insert("transcription");
            }
            TaskKind::TextEmbedding => {
                allowed.insert("text_embedding");
                allowed.insert("query_embedding");
            }
            TaskKind::VisualEmbedding => {
                allowed.insert("visual_embedding");
                allowed.insert("query_embedding");
                allowed.insert("multimodal_rerank");
            }
            _ => {}
        }
    }
    let mut usage = IndexSpaceUsage {
        total_calls: 0,
        succeeded_calls: 0,
        failed_calls: 0,
        unknown_calls: 0,
        reserved_calls: 0,
        cost_cents: 0,
        external_calls: 0,
        local_calls: 0,
        external_cost_cents: 0,
        local_cost_cents: 0,
    };
    let mut statement = crate::storage::db::map_db(
        "space usage prepare",
        conn.prepare(
            "SELECT task_kind, cost_cents, status, external FROM analysis_usage
             WHERE provider_id = ?1 AND model = ?2 AND model_version = ?3",
        ),
    )?;
    let rows = statement
        .query_map(params![identity.0, identity.1, identity.2], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("space usage query", rows)?;
    for (task_kind, cost_cents, status, external) in rows {
        if !allowed.contains(task_kind.as_str()) {
            continue;
        }
        let cost = cost_cents.max(0) as u64;
        let external = external != 0;
        match status.as_str() {
            "succeeded" | "failed" | "unknown" => {
                usage.total_calls = usage.total_calls.saturating_add(1);
                usage.cost_cents = usage.cost_cents.saturating_add(cost);
                match status.as_str() {
                    "succeeded" => usage.succeeded_calls = usage.succeeded_calls.saturating_add(1),
                    "failed" => usage.failed_calls = usage.failed_calls.saturating_add(1),
                    _ => usage.unknown_calls = usage.unknown_calls.saturating_add(1),
                }
                if external {
                    usage.external_calls = usage.external_calls.saturating_add(1);
                    usage.external_cost_cents = usage.external_cost_cents.saturating_add(cost);
                } else {
                    usage.local_calls = usage.local_calls.saturating_add(1);
                    usage.local_cost_cents = usage.local_cost_cents.saturating_add(cost);
                }
            }
            "reserved" => {
                usage.reserved_calls = usage.reserved_calls.saturating_add(1);
            }
            _ => {}
        }
    }
    Ok(usage)
}

fn usage_today_summary(conn: &Connection) -> Result<IndexUsageToday, ApiError> {
    let settings = load_settings(conn)?;
    let offset = parse_timezone_offset(&settings.timezone)?;
    let (day, _) = local_date_and_minutes(now_epoch(), offset);
    let mut result = IndexUsageToday {
        day: day.clone(),
        external_calls: 0,
        external_spent_cents: 0,
        local_calls: 0,
        local_spent_cents: 0,
    };
    let mut statement = crate::storage::db::map_db(
        "usage today prepare",
        conn.prepare("SELECT cost_cents, status, external FROM analysis_usage WHERE day = ?1"),
    )?;
    let rows = statement
        .query_map(params![day], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("usage today query", rows)?;
    for (cost_cents, status, external) in rows {
        if !matches!(status.as_str(), "succeeded" | "failed" | "unknown") {
            continue;
        }
        let cost = cost_cents.max(0) as u64;
        if external != 0 {
            result.external_calls = result.external_calls.saturating_add(1);
            result.external_spent_cents = result.external_spent_cents.saturating_add(cost);
        } else {
            result.local_calls = result.local_calls.saturating_add(1);
            result.local_spent_cents = result.local_spent_cents.saturating_add(cost);
        }
    }
    Ok(result)
}

pub(crate) fn index_status(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(values, &["task_kind"], "index status params")?;
        let parsed: AnalysisIndexStatusParams = crate::process::params::deserialize(values)?;
        if let Some(task) = parsed.task_kind
            && !is_configurable_task(task)
        {
            return Err(invalid(
                "task_kind",
                "invalid_value",
                "task_kind must be semantic_analysis, text_embedding, visual_embedding, ocr or transcription",
            ));
        }
        let conn = state.db.lock();
        let heads = list_index_heads(&conn)?;
        let mut head_status = Vec::new();
        for task in task_kind_order() {
            if parsed.task_kind.is_some_and(|filter| filter != task) {
                continue;
            }
            let head = heads.iter().find(|row| row.task_kind == task).cloned();
            let (coverage, previous_coverage, build_job) = if let Some(head) = &head {
                let active_identity: ProviderIdentity = (
                    head.provider_id.clone(),
                    head.model.clone(),
                    head.model_version.clone(),
                );
                let coverage = Some(space_coverage_for_identity(&conn, task, &active_identity)?);
                let previous_coverage = if let Some(previous) = head.previous_target() {
                    let previous_identity = (
                        previous.provider_id.clone(),
                        previous.model.clone(),
                        previous.model_version.clone(),
                    );
                    Some(space_coverage_for_identity(
                        &conn,
                        task,
                        &previous_identity,
                    )?)
                } else {
                    None
                };
                let build_job = find_switch_job_identity(
                    &conn,
                    task,
                    &head.provider_id,
                    &head.model,
                    &head.model_version,
                    &head.space_id,
                    false,
                )?
                .map(|job| IndexBuildJobView {
                    job_id: job.job_id,
                    status: job.status,
                    progress: JobProgress {
                        completed: job.completed,
                        total: job.total,
                    },
                    provider_id: head.provider_id.clone(),
                    model: head.model.clone(),
                    model_version: head.model_version.clone(),
                    space_id: head.space_id.clone(),
                });
                (coverage, previous_coverage, build_job)
            } else {
                (None, None, None)
            };
            head_status.push(IndexHeadStatusView {
                task_kind: task,
                head: head.as_ref().map(IndexHeadRow::view),
                build_job,
                coverage,
                previous_coverage,
            });
        }
        let mut spaces: BTreeMap<(String, String, String, String), SpaceAccum> = BTreeMap::new();
        let add_space =
            |space_id: String,
             provider_id: &str,
             model: &str,
             model_version: &str,
             task: TaskKind,
             shared: bool,
             active: bool,
             previous: bool,
             spaces: &mut BTreeMap<(String, String, String, String), SpaceAccum>| {
                let key = (
                    space_id.clone(),
                    provider_id.to_string(),
                    model.to_string(),
                    model_version.to_string(),
                );
                let entry = spaces.entry(key).or_insert_with(|| SpaceAccum {
                    space_id,
                    provider_id: provider_id.to_string(),
                    model: model.to_string(),
                    model_version: model_version.to_string(),
                    tasks: Vec::new(),
                    active: false,
                    previous: false,
                    shared,
                });
                entry.active |= active;
                entry.previous |= previous;
                entry.shared |= shared;
                push_space_task(&mut entry.tasks, task);
                if entry.shared
                    && matches!(task, TaskKind::TextEmbedding | TaskKind::VisualEmbedding)
                {
                    push_space_task(&mut entry.tasks, TaskKind::TextEmbedding);
                    push_space_task(&mut entry.tasks, TaskKind::VisualEmbedding);
                }
            };
        for head in &heads {
            if parsed
                .task_kind
                .is_some_and(|filter| filter != head.task_kind)
            {
                continue;
            }
            let shared =
                provider_shared_flag(&conn, &head.provider_id, &head.model, &head.model_version)?;
            add_space(
                head.space_id.clone(),
                &head.provider_id,
                &head.model,
                &head.model_version,
                head.task_kind,
                shared,
                true,
                false,
                &mut spaces,
            );
            if let Some(previous) = head.previous_target() {
                let prev_shared = provider_shared_flag(
                    &conn,
                    &previous.provider_id,
                    &previous.model,
                    &previous.model_version,
                )?;
                add_space(
                    previous.space_id.clone(),
                    &previous.provider_id,
                    &previous.model,
                    &previous.model_version,
                    head.task_kind,
                    prev_shared,
                    false,
                    true,
                    &mut spaces,
                );
            }
        }
        let stored_spaces: Vec<(String, String, String, String)> = {
            let mut statement = crate::storage::db::map_db(
                "stored spaces prepare",
                conn.prepare(
                    "SELECT task_kind, provider_id, model, model_version FROM analysis_vectors
                     UNION
                     SELECT task_kind, provider_id, model, model_version FROM analysis_results
                     UNION
                     SELECT task_kind, provider_id, model, model_version FROM analysis_units
                     WHERE provider_pinned = 1 AND provider_id IS NOT NULL
                       AND model IS NOT NULL AND model_version IS NOT NULL",
                ),
            )?;
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                })
                .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
            crate::storage::db::map_db("stored spaces query", rows)?
        };
        for (task_text, provider_id, model, model_version) in stored_spaces {
            let Some(task) = parse_task_kind(&task_text) else {
                continue;
            };
            if !is_configurable_task(task)
                || task == TaskKind::Transcription
                || parsed.task_kind.is_some_and(|filter| filter != task)
            {
                continue;
            }
            let shared = provider_shared_flag(&conn, &provider_id, &model, &model_version)?;
            let space_id = space_id_for(task, &provider_id, &model, &model_version, shared);
            add_space(
                space_id,
                &provider_id,
                &model,
                &model_version,
                task,
                shared,
                false,
                false,
                &mut spaces,
            );
        }
        for task in task_kind_order() {
            if task == TaskKind::Transcription
                || parsed.task_kind.is_some_and(|filter| filter != task)
            {
                continue;
            }
            let view = effective_provider_view(&conn, task)?;
            let Some(identity) = &view.identity else {
                continue;
            };
            let Some(space_id) = &view.space_id else {
                continue;
            };
            let shared = provider_shared_flag(&conn, &identity.0, &identity.1, &identity.2)?;
            for accumulator in spaces.values_mut() {
                if accumulator.provider_id == identity.0
                    && accumulator.model == identity.1
                    && accumulator.model_version == identity.2
                    && accumulator.space_id == *space_id
                    && accumulator.tasks.contains(&task)
                {
                    accumulator.active = true;
                    accumulator.shared |= shared;
                }
            }
        }
        let mut space_views = Vec::with_capacity(spaces.len());
        for (_, accumulator) in spaces {
            let identity: ProviderIdentity = (
                accumulator.provider_id.clone(),
                accumulator.model.clone(),
                accumulator.model_version.clone(),
            );
            let tasks = task_kind_order()
                .into_iter()
                .filter(|task| accumulator.tasks.contains(task))
                .collect::<Vec<_>>();
            let mut dimensions = Vec::new();
            for task in &tasks {
                for dimension in task_dimensions(&conn, *task, &identity)? {
                    if !dimensions.contains(&dimension) {
                        dimensions.push(dimension);
                    }
                }
            }
            dimensions.sort_unstable();
            let dimension_consistent = dimensions.len() <= 1;
            let mut coverage = Vec::with_capacity(tasks.len());
            for task in &tasks {
                let summary = space_coverage_for_identity(&conn, *task, &identity)?;
                coverage.push(IndexSpaceTaskCoverage {
                    task_kind: *task,
                    total_active: summary.total_active,
                    applicable_assets: summary.applicable_assets,
                    covered_assets: summary.covered_assets,
                    partial_assets: summary.partial_assets,
                    pending_assets: summary.pending_assets,
                });
            }
            let usage = space_usage_for_tasks(&conn, &tasks, &identity)?;
            space_views.push(IndexSpaceView {
                space_id: accumulator.space_id,
                provider_id: accumulator.provider_id,
                model: accumulator.model,
                model_version: accumulator.model_version,
                tasks,
                shared_image_text_space: accumulator.shared,
                dimensions,
                dimension_consistent,
                active: accumulator.active,
                previous: accumulator.previous,
                coverage,
                usage,
            });
        }
        let usage_today = usage_today_summary(&conn)?;
        let result = AnalysisIndexStatusResult {
            heads: head_status,
            spaces: space_views,
            usage_today,
        };
        serde_json::to_value(result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

fn find_switch_job_identity(
    conn: &Connection,
    task_kind: TaskKind,
    provider_id: &str,
    model: &str,
    model_version: &str,
    space_id: &str,
    only_active: bool,
) -> Result<Option<SwitchJobRecord>, ApiError> {
    for job in list_switch_jobs(conn)? {
        if only_active && !matches!(job.status, JobStatus::Queued | JobStatus::Running) {
            continue;
        }
        if switch_payload_matches_target(
            &job.payload,
            task_kind,
            provider_id,
            model,
            model_version,
            space_id,
        ) {
            return Ok(Some(job));
        }
    }
    Ok(None)
}
