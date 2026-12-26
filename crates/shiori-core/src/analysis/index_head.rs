//! Index heads (active / previous index generation), effective provider resolution and `admin.analysis.capabilities` (design §10).

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::Value;
use shiori_api::{
    AnalysisActiveTaskView, AnalysisCapabilitiesParams, AnalysisCapabilitiesResult,
    AnalysisCapabilitiesSummary, AnalysisCoverageParams, AnalysisProviderCapabilityView,
    AnalysisProviderKind, AnalysisProviderTaskCapability, AnalysisTaskCoverageSummary,
    AnalysisTaskLocality, ApiError, IndexHeadTarget, IndexHeadView, TaskKind,
};

use super::ProviderIdentity;
use super::index_status::task_dimensions;
use super::policy::{PolicyRow, load_policy, parse_task_kind, task_kind_order};
use super::providers::{ProviderRow, list_providers, load_provider, space_id_for_provider};
use super::report::compute_coverage;
use super::switch_apply::count_assets_with_any_valid_spec;
use crate::process::state::CoreState;

// ---------------------------------------------------------------------------
// Unit inputs, digests and result reuse
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProviderState {
    Ready,
    Missing,
    Disabled,
    Mismatch,
}

impl ProviderState {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            ProviderState::Ready => "ready",
            ProviderState::Missing => "missing",
            ProviderState::Disabled => "disabled",
            ProviderState::Mismatch => "identity_mismatch",
        }
    }
}

/// Active/previous index head for one analysis task (schema v16).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IndexHeadRow {
    pub task_kind: TaskKind,
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub generation: u32,
    pub space_id: String,
    pub switch_job_id: Option<String>,
    pub activated_at: String,
    pub prev_provider_id: Option<String>,
    pub prev_model: Option<String>,
    pub prev_model_version: Option<String>,
    pub prev_generation: Option<u32>,
    pub prev_space_id: Option<String>,
    pub prev_activated_at: Option<String>,
}

impl IndexHeadRow {
    pub(crate) fn active_target(&self) -> IndexHeadTarget {
        IndexHeadTarget {
            provider_id: self.provider_id.clone(),
            model: self.model.clone(),
            model_version: self.model_version.clone(),
            generation: self.generation,
            space_id: self.space_id.clone(),
            switch_job_id: self.switch_job_id.clone(),
            activated_at: self.activated_at.clone(),
        }
    }

    pub(crate) fn previous_target(&self) -> Option<IndexHeadTarget> {
        let provider_id = self.prev_provider_id.clone()?;
        Some(IndexHeadTarget {
            provider_id,
            model: self.prev_model.clone().unwrap_or_default(),
            model_version: self.prev_model_version.clone().unwrap_or_default(),
            generation: self.prev_generation.unwrap_or(0),
            space_id: self.prev_space_id.clone().unwrap_or_default(),
            switch_job_id: None,
            activated_at: self.prev_activated_at.clone().unwrap_or_default(),
        })
    }

    pub(crate) fn view(&self) -> IndexHeadView {
        IndexHeadView {
            task_kind: self.task_kind,
            active: self.active_target(),
            previous: self.previous_target(),
        }
    }
}

fn index_head_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<IndexHeadRow> {
    let task_text: String = row.get(0)?;
    let task_kind = parse_task_kind(&task_text).unwrap_or(TaskKind::Unknown);
    Ok(IndexHeadRow {
        task_kind,
        provider_id: row.get(1)?,
        model: row.get(2)?,
        model_version: row.get(3)?,
        generation: row.get::<_, i64>(4)?.max(1) as u32,
        space_id: row.get(5)?,
        switch_job_id: row.get(6)?,
        activated_at: row.get(7)?,
        prev_provider_id: row.get(8)?,
        prev_model: row.get(9)?,
        prev_model_version: row.get(10)?,
        prev_generation: row
            .get::<_, Option<i64>>(11)?
            .map(|value| value.max(1) as u32),
        prev_space_id: row.get(12)?,
        prev_activated_at: row.get(13)?,
    })
}

pub(crate) fn load_index_head(
    conn: &Connection,
    task: TaskKind,
) -> Result<Option<IndexHeadRow>, ApiError> {
    crate::storage::db::map_db(
        "analysis index head lookup",
        conn.query_row(
            "SELECT task_kind, provider_id, model, model_version, generation, space_id,
                    switch_job_id, activated_at, prev_provider_id, prev_model,
                    prev_model_version, prev_generation, prev_space_id, prev_activated_at
             FROM analysis_index_heads WHERE task_kind = ?1",
            params![task.as_str()],
            index_head_from_row,
        )
        .optional(),
    )
}

pub(crate) fn list_index_heads(conn: &Connection) -> Result<Vec<IndexHeadRow>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "analysis index heads prepare",
        conn.prepare(
            "SELECT task_kind, provider_id, model, model_version, generation, space_id,
                    switch_job_id, activated_at, prev_provider_id, prev_model,
                    prev_model_version, prev_generation, prev_space_id, prev_activated_at
             FROM analysis_index_heads
             ORDER BY CASE task_kind
                 WHEN 'semantic_analysis' THEN 0
                 WHEN 'text_embedding' THEN 1
                 WHEN 'visual_embedding' THEN 2
                 WHEN 'ocr' THEN 3
                 ELSE 4 END",
        ),
    )?;
    let rows = statement
        .query_map([], index_head_from_row)
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    crate::storage::db::map_db("analysis index heads query", rows)
}

#[derive(Debug, Clone)]
pub(crate) struct EffectiveProvider {
    pub(super) state: ProviderState,
    pub(super) provider: Option<ProviderRow>,
    pub(super) head: Option<IndexHeadRow>,
    pub(super) pinned: bool,
}

impl EffectiveProvider {
    pub(super) fn provider(&self) -> Option<&ProviderRow> {
        self.provider.as_ref()
    }

    pub(super) fn identity(&self) -> (String, String, String) {
        match &self.provider {
            Some(provider) => (
                provider.provider_id.clone(),
                provider.model.clone(),
                provider.version.clone(),
            ),
            None => (String::new(), String::new(), String::new()),
        }
    }

    pub(super) fn is_local(&self, task: TaskKind) -> bool {
        self.provider.as_ref().is_some_and(|row| row.is_local(task))
    }
}

fn policy_provider_row(
    conn: &Connection,
    policy: &PolicyRow,
    task: TaskKind,
) -> Result<Option<ProviderRow>, ApiError> {
    if let Some(provider_id) = &policy.provider_id {
        return load_provider(conn, provider_id);
    }
    let providers = list_providers(conn)?;
    let mut with_capability = providers.into_iter().filter(|p| p.supports(task));
    let Some(first) = with_capability.next() else {
        return Ok(None);
    };
    if first.enabled {
        return Ok(Some(first));
    }
    Ok(with_capability.find(|p| p.enabled).or(Some(first)))
}

pub(crate) fn resolve_effective_provider(
    conn: &Connection,
    task: TaskKind,
) -> Result<EffectiveProvider, ApiError> {
    if let Some(head) = load_index_head(conn, task)? {
        let Some(row) = load_provider(conn, &head.provider_id)? else {
            return Ok(EffectiveProvider {
                state: ProviderState::Missing,
                provider: None,
                head: Some(head),
                pinned: false,
            });
        };
        if row.model != head.model || row.version != head.model_version {
            return Ok(EffectiveProvider {
                state: ProviderState::Mismatch,
                provider: None,
                head: Some(head),
                pinned: false,
            });
        }
        if !row.enabled || !row.supports(task) {
            return Ok(EffectiveProvider {
                state: ProviderState::Disabled,
                provider: None,
                head: Some(head),
                pinned: false,
            });
        }
        return Ok(EffectiveProvider {
            state: ProviderState::Ready,
            provider: Some(row),
            head: Some(head),
            pinned: false,
        });
    }
    let policy = load_policy(conn, task)?;
    let Some(row) = policy_provider_row(conn, &policy, task)? else {
        return Ok(EffectiveProvider {
            state: ProviderState::Missing,
            provider: None,
            head: None,
            pinned: false,
        });
    };
    if policy.provider_id.is_some() {
        if !row.enabled || !row.supports(task) {
            return Ok(EffectiveProvider {
                state: ProviderState::Disabled,
                provider: None,
                head: None,
                pinned: false,
            });
        }
        return Ok(EffectiveProvider {
            state: ProviderState::Ready,
            provider: Some(row),
            head: None,
            pinned: false,
        });
    }
    // Without an explicit policy provider the selection prefers the first
    // enabled provider with the capability (policy_provider_row mirrors it).
    if !row.enabled || !row.supports(task) {
        return Ok(EffectiveProvider {
            state: ProviderState::Disabled,
            provider: None,
            head: None,
            pinned: false,
        });
    }
    Ok(EffectiveProvider {
        state: ProviderState::Ready,
        provider: Some(row),
        head: None,
        pinned: false,
    })
}

pub(super) fn resolve_pinned_provider(
    conn: &Connection,
    task: TaskKind,
    provider_id: Option<&str>,
    model: Option<&str>,
    model_version: Option<&str>,
) -> Result<EffectiveProvider, ApiError> {
    let provider_id = provider_id.unwrap_or("");
    if provider_id.is_empty() {
        return Ok(EffectiveProvider {
            state: ProviderState::Missing,
            provider: None,
            head: None,
            pinned: true,
        });
    }
    let Some(row) = load_provider(conn, provider_id)? else {
        return Ok(EffectiveProvider {
            state: ProviderState::Missing,
            provider: None,
            head: None,
            pinned: true,
        });
    };
    if model != Some(row.model.as_str()) || model_version != Some(row.version.as_str()) {
        return Ok(EffectiveProvider {
            state: ProviderState::Mismatch,
            provider: None,
            head: None,
            pinned: true,
        });
    }
    if !row.enabled || !row.supports(task) {
        return Ok(EffectiveProvider {
            state: ProviderState::Disabled,
            provider: Some(row),
            head: None,
            pinned: true,
        });
    }
    Ok(EffectiveProvider {
        state: ProviderState::Ready,
        provider: Some(row),
        head: None,
        pinned: true,
    })
}

pub(crate) fn resolve_unit_provider(
    conn: &Connection,
    task: TaskKind,
    provider_pinned: bool,
    provider_id: Option<&str>,
    model: Option<&str>,
    model_version: Option<&str>,
) -> Result<EffectiveProvider, ApiError> {
    if provider_pinned {
        resolve_pinned_provider(conn, task, provider_id, model, model_version)
    } else {
        resolve_effective_provider(conn, task)
    }
}

pub(super) fn target_effective_provider(row: ProviderRow, task: TaskKind) -> EffectiveProvider {
    let state = if !row.enabled || !row.supports(task) {
        ProviderState::Disabled
    } else {
        ProviderState::Ready
    };
    EffectiveProvider {
        state,
        provider: Some(row),
        head: None,
        pinned: true,
    }
}

pub(crate) fn provider_identity_state(
    conn: &Connection,
    task: TaskKind,
    identity: &ProviderIdentity,
) -> Result<&'static str, ApiError> {
    let Some(row) = load_provider(conn, &identity.0)? else {
        return Ok("missing");
    };
    if row.model != identity.1 || row.version != identity.2 {
        return Ok("identity_mismatch");
    }
    if !row.enabled || !row.supports(task) {
        return Ok("disabled");
    }
    Ok("ready")
}

pub(crate) fn identity_supports(
    conn: &Connection,
    task: TaskKind,
    identity: &ProviderIdentity,
) -> Result<bool, ApiError> {
    Ok(load_provider(conn, &identity.0)?.is_some_and(|row| {
        row.model == identity.1 && row.version == identity.2 && row.enabled && row.supports(task)
    }))
}

pub(crate) fn effective_provider_locality(
    conn: &Connection,
    task: TaskKind,
) -> Result<bool, ApiError> {
    if let Some(head) = load_index_head(conn, task)? {
        return Ok(load_provider(conn, &head.provider_id)?
            .as_ref()
            .is_some_and(|row| row.is_local(task)));
    }
    let policy = load_policy(conn, task)?;
    let Some(row) = policy_provider_row(conn, &policy, task)? else {
        return Ok(false);
    };
    Ok(row.is_local(task))
}

#[derive(Debug, Clone)]
pub(crate) struct EffectiveProviderView {
    pub state: &'static str,
    pub identity: Option<ProviderIdentity>,
    pub head_generation: Option<u32>,
    pub space_id: Option<String>,
    pub local: bool,
}

pub(crate) fn effective_provider_view(
    conn: &Connection,
    task: TaskKind,
) -> Result<EffectiveProviderView, ApiError> {
    let provider = resolve_effective_provider(conn, task)?;
    let head = provider.head.clone();
    let local = if let Some(row) = provider.provider() {
        row.is_local(task)
    } else if let Some(head) = &head {
        load_provider(conn, &head.provider_id)?
            .as_ref()
            .is_some_and(|row| row.is_local(task))
    } else {
        effective_provider_locality(conn, task)?
    };
    let space_id = match &head {
        Some(head) => Some(head.space_id.clone()),
        None => provider
            .provider()
            .map(|row| space_id_for_provider(task, row)),
    };
    Ok(EffectiveProviderView {
        state: provider.state.as_str(),
        identity: provider.provider().map(|row| {
            (
                row.provider_id.clone(),
                row.model.clone(),
                row.version.clone(),
            )
        }),
        head_generation: head.as_ref().map(|head| head.generation),
        space_id,
        local,
    })
}

pub(crate) fn capabilities(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(values, &[], "analysis capabilities params")?;
        let _: AnalysisCapabilitiesParams = crate::process::params::deserialize(values)?;
        let conn = state.db.lock();
        let providers = list_providers(&conn)?;
        let mut provider_views = Vec::with_capacity(providers.len());
        for provider in &providers {
            let identity = (
                provider.provider_id.clone(),
                provider.model.clone(),
                provider.version.clone(),
            );
            let mut tasks = Vec::new();
            for capability in &provider.capabilities {
                match capability {
                    TaskKind::SemanticAnalysis
                    | TaskKind::TextEmbedding
                    | TaskKind::VisualEmbedding
                    | TaskKind::Ocr => {
                        let local = provider.is_local(*capability);
                        let dimensions = task_dimensions(&conn, *capability, &identity)?;
                        let consistent = dimensions.len() <= 1;
                        tasks.push(AnalysisProviderTaskCapability {
                            task_kind: *capability,
                            locality: if local {
                                AnalysisTaskLocality::Local
                            } else {
                                AnalysisTaskLocality::External
                            },
                            requires_outbound: !local,
                            space_id: Some(space_id_for_provider(*capability, provider)),
                            dimensions,
                            dimension_consistent: consistent,
                        });
                    }
                    TaskKind::Transcription => {
                        // Transcription produces content units/results, not
                        // vectors; it has no vector space or switch head.
                        let local = provider.is_local(*capability);
                        tasks.push(AnalysisProviderTaskCapability {
                            task_kind: *capability,
                            locality: if local {
                                AnalysisTaskLocality::Local
                            } else {
                                AnalysisTaskLocality::External
                            },
                            requires_outbound: !local,
                            space_id: None,
                            dimensions: Vec::new(),
                            dimension_consistent: true,
                        });
                    }
                    TaskKind::MultimodalRerank => {
                        let local = provider.is_local(TaskKind::VisualEmbedding);
                        tasks.push(AnalysisProviderTaskCapability {
                            task_kind: TaskKind::MultimodalRerank,
                            locality: if local {
                                AnalysisTaskLocality::Local
                            } else {
                                AnalysisTaskLocality::External
                            },
                            requires_outbound: !local,
                            space_id: None,
                            dimensions: Vec::new(),
                            dimension_consistent: true,
                        });
                    }
                    _ => {}
                }
            }
            provider_views.push(AnalysisProviderCapabilityView {
                provider_id: provider.provider_id.clone(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: provider.endpoint.clone(),
                model: provider.model.clone(),
                model_version: provider.version.clone(),
                enabled: provider.enabled,
                deployment: provider.deployment,
                local_capabilities: provider.local_capabilities.clone(),
                shared_image_text_space: provider.shared_image_text_space,
                capabilities: provider.capabilities.clone(),
                tasks,
            });
        }
        let heads = list_index_heads(&conn)?;
        let active_heads = heads.iter().map(IndexHeadRow::view).collect::<Vec<_>>();
        let mut task_views = Vec::new();
        for task in task_kind_order() {
            let view = effective_provider_view(&conn, task)?;
            let head = load_index_head(&conn, task)?;
            let (active_provider_id, active_model, active_model_version) = match &view.identity {
                Some(identity) => (
                    Some(identity.0.clone()),
                    Some(identity.1.clone()),
                    Some(identity.2.clone()),
                ),
                None => (None, None, None),
            };
            task_views.push(AnalysisActiveTaskView {
                task_kind: task,
                head: head.as_ref().map(IndexHeadRow::view),
                active_provider_id,
                active_model,
                active_model_version,
                active_space_id: if task == TaskKind::Transcription {
                    None
                } else {
                    view.space_id
                },
                active_head_generation: view.head_generation,
                provider_state: view.state.to_string(),
                local: view.local,
                requires_outbound: !view.local,
            });
        }
        let coverage = compute_coverage(
            &conn,
            &AnalysisCoverageParams::default(),
            &crate::access::AccessScope::admin(),
        )?;
        let semantic_indexed = coverage.machine_suggestions.assets_with_suggestions;
        let text_vector_indexed = match effective_provider_view(&conn, TaskKind::TextEmbedding)? {
            EffectiveProviderView {
                identity: Some(identity),
                ..
            } => count_assets_with_any_valid_spec(&conn, TaskKind::TextEmbedding, &identity)?,
            _ => 0,
        };
        let visual_vector_indexed = match effective_provider_view(&conn, TaskKind::VisualEmbedding)?
        {
            EffectiveProviderView {
                identity: Some(identity),
                ..
            } => count_assets_with_any_valid_spec(&conn, TaskKind::VisualEmbedding, &identity)?,
            _ => 0,
        };
        let task_coverage = coverage
            .tasks
            .iter()
            .map(|task| AnalysisTaskCoverageSummary {
                task_kind: task.task_kind,
                covered_assets: task.covered_assets,
                partial_assets: task.partial_assets,
                waiting_assets: task.waiting_assets,
                failed_assets: task.failed_assets,
                pending_assets: task.pending_assets,
                total_active: coverage.total_active,
            })
            .collect();
        let result = AnalysisCapabilitiesResult {
            providers: provider_views,
            active_heads,
            tasks: task_views,
            summary: AnalysisCapabilitiesSummary {
                total_active: coverage.total_active,
                semantic_indexed,
                text_vector_indexed,
                visual_vector_indexed,
                task_coverage,
            },
        };
        serde_json::to_value(result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}
