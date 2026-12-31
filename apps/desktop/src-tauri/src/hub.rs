//! Read-only multi-library status and cross-library search for the desktop.
//!
//! The hub directory always resolves from `SHIORI_HUB_DIR` or the platform
//! user-state default; the WebView never supplies a filesystem path. Queries go
//! through `shiori-hub`, so each registered Core still enforces permissions,
//! lifecycle filters and its own retrieval pipeline.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;
use serde_json::Value;
use shiori_api::{ApiError, ErrorCode};
use shiori_hub::library::{
    LibraryProbeListResult, LibraryRemoveResult, probe_library_record, validate_alias,
};
use shiori_hub::{
    Hub, HubError, HubSearchParams, HubSearchResult, LibraryRecord, WorkspaceCreateParams,
    WorkspaceCreateResult, WorkspaceDeleteResult, WorkspaceGetResult, WorkspaceListResult,
    WorkspaceRecord, WorkspaceUpdateParams, WorkspaceUpdateResult,
};

use crate::CoreState;
use crate::core::errors::worker_error;
use crate::core::supervisor::{CoreStatus, CoreSupervisor};
use crate::library::{preflight_create_library, preflight_open_library};

#[derive(Debug, Serialize)]
pub(crate) struct HubLibraryView {
    pub(crate) alias: String,
    pub(crate) library_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) name: Option<String>,
    pub(crate) weight: f64,
    pub(crate) library_dir: String,
    pub(crate) runtime_dir: String,
    pub(crate) added_at: String,
    pub(crate) online: bool,
    pub(crate) owned: bool,
    pub(crate) active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) schema_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) served_library_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) matches_registration: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct HubStatusResult {
    pub(crate) hub_dir: String,
    pub(crate) libraries: Vec<HubLibraryView>,
    #[serde(default)]
    pub(crate) workspaces: Vec<WorkspaceRecord>,
}

pub(crate) fn hub_error_to_api(error: HubError) -> ApiError {
    let code = match error.code.as_str() {
        "invalid_request" => ErrorCode::InvalidRequest,
        "not_found" | "unknown_library" => ErrorCode::NotFound,
        "conflict" | "library_mismatch" => ErrorCode::Conflict,
        _ => ErrorCode::Internal,
    };
    let mut details: BTreeMap<String, Value> = match error.details {
        Value::Object(map) => map.into_iter().collect(),
        Value::Null => BTreeMap::new(),
        other => {
            let mut map = BTreeMap::new();
            map.insert("details".to_string(), other);
            map
        }
    };
    details
        .entry("hub_code".to_string())
        .or_insert_with(|| Value::String(error.code.clone()));
    ApiError::new(code, error.message).with_details(details)
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn hub_status_at(hub_dir: &Path) -> Result<HubStatusResult, ApiError> {
    hub_status_inner(hub_dir, None)
}

pub(crate) fn hub_status_with_supervisor(
    hub_dir: &Path,
    supervisor: &CoreSupervisor,
) -> Result<HubStatusResult, ApiError> {
    hub_status_inner(hub_dir, Some(supervisor))
}

fn hub_status_inner(
    hub_dir: &Path,
    supervisor: Option<&CoreSupervisor>,
) -> Result<HubStatusResult, ApiError> {
    let hub = Hub::new(hub_dir);
    let state = hub.load_state().map_err(hub_error_to_api)?;
    let libraries = state
        .libraries
        .iter()
        .filter(|record| record.tenant_id_or_default() == hub.tenant_id())
        .map(|record| {
            let probe = probe_library_record(record);
            let flags = supervisor
                .map(|supervisor| supervisor.flags_at(&record.runtime_dir))
                .unwrap_or_default();
            let pid = probe.server.as_ref().and_then(|server| server.pid);
            HubLibraryView {
                alias: record.alias.clone(),
                library_id: record.library_id.clone(),
                name: record.name.clone(),
                weight: record.weight,
                library_dir: record.library_dir.clone(),
                runtime_dir: record.runtime_dir.clone(),
                added_at: record.added_at.clone(),
                online: probe.online,
                owned: flags.owned,
                active: flags.active,
                pid,
                schema_version: probe.schema_version,
                served_library_id: probe.served_library_id,
                matches_registration: probe.matches_registration,
                error_code: probe.error_code,
                error: probe.error,
            }
        })
        .collect();
    let mut workspaces: Vec<WorkspaceRecord> = state
        .workspaces
        .into_iter()
        .filter(|workspace| workspace.tenant_id_or_default() == hub.tenant_id())
        .collect();
    workspaces.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(HubStatusResult {
        hub_dir: hub.hub_dir.to_string_lossy().into_owned(),
        libraries,
        workspaces,
    })
}

pub(crate) fn hub_search_at(
    hub_dir: &Path,
    query: Option<String>,
    libraries: Option<Vec<String>>,
    limit: Option<u32>,
) -> Result<HubSearchResult, ApiError> {
    let query = query
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let libraries = libraries
        .map(|values| {
            values
                .into_iter()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|values| !values.is_empty());
    let hub = Hub::new(hub_dir);
    hub.search(HubSearchParams {
        query,
        filters: shiori_api::SearchFilters::default(),
        limit,
        cursor: None,
        libraries,
        principal: None,
        ..HubSearchParams::default()
    })
    .map_err(hub_error_to_api)
}

#[tauri::command]
pub(crate) async fn hub_libraries(
    state: tauri::State<'_, CoreState>,
) -> Result<HubStatusResult, ApiError> {
    let hub_dir = state.hub_dir().to_path_buf();
    let supervisor = state.supervisor().clone();
    tauri::async_runtime::spawn_blocking(move || {
        hub_status_with_supervisor(&hub_dir, supervisor.as_ref())
    })
    .await
    .map_err(|error| worker_error("read hub libraries", error))?
}

#[tauri::command]
pub(crate) async fn hub_library_list(
    state: tauri::State<'_, CoreState>,
) -> Result<HubStatusResult, ApiError> {
    hub_libraries(state).await
}

#[tauri::command]
pub(crate) async fn hub_search(
    query: Option<String>,
    libraries: Option<Vec<String>>,
    limit: Option<u32>,
) -> Result<HubSearchResult, ApiError> {
    let hub_dir = shiori_hub::state::default_hub_dir();
    tauri::async_runtime::spawn_blocking(move || hub_search_at(&hub_dir, query, libraries, limit))
        .await
        .map_err(|error| worker_error("search hub libraries", error))?
}

// --- workspaces -------------------------------------------------------------

pub(crate) fn workspace_list_at(hub_dir: &Path) -> Result<WorkspaceListResult, ApiError> {
    Hub::new(hub_dir).workspace_list().map_err(hub_error_to_api)
}

pub(crate) fn workspace_get_at(
    hub_dir: &Path,
    workspace_id: &str,
) -> Result<WorkspaceGetResult, ApiError> {
    Hub::new(hub_dir)
        .workspace_get(workspace_id)
        .map_err(hub_error_to_api)
}

pub(crate) fn workspace_create_at(
    hub_dir: &Path,
    params: WorkspaceCreateParams,
) -> Result<WorkspaceCreateResult, ApiError> {
    Hub::new(hub_dir)
        .workspace_create(params)
        .map_err(hub_error_to_api)
}

pub(crate) fn workspace_update_at(
    hub_dir: &Path,
    workspace_id: &str,
    params: WorkspaceUpdateParams,
) -> Result<WorkspaceUpdateResult, ApiError> {
    Hub::new(hub_dir)
        .workspace_update(workspace_id, params)
        .map_err(hub_error_to_api)
}

pub(crate) fn workspace_delete_at(
    hub_dir: &Path,
    workspace_id: &str,
) -> Result<WorkspaceDeleteResult, ApiError> {
    Hub::new(hub_dir)
        .workspace_delete(workspace_id)
        .map_err(hub_error_to_api)
}

#[derive(Debug, Serialize)]
pub(crate) struct WorkspaceLibraryStatusView {
    #[serde(flatten)]
    pub status: shiori_hub::WorkspaceLibraryStatus,
    pub core_online: bool,
    pub core_owned: bool,
    pub core_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub core_pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub core_error_code: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct WorkspaceStatusView {
    pub workspace_id: String,
    pub name: String,
    pub tenant_id: String,
    pub default_library: String,
    pub libraries: Vec<WorkspaceLibraryStatusView>,
}

pub(crate) fn workspace_status_at(
    hub_dir: &Path,
    supervisor: &CoreSupervisor,
    workspace_id: &str,
) -> Result<WorkspaceStatusView, ApiError> {
    let status = Hub::new(hub_dir)
        .workspace_status(workspace_id)
        .map_err(hub_error_to_api)?;
    let libraries = status
        .libraries
        .into_iter()
        .map(|library| {
            let core = supervisor.status_for_library(&library.library_id);
            let core_online = core
                .as_ref()
                .map(|core| core.online)
                .unwrap_or(library.online);
            let core_owned = core.as_ref().is_some_and(|core| core.owned);
            let core_active = core.as_ref().is_some_and(|core| core.active);
            let core_pid = core
                .as_ref()
                .and_then(|core| core.pid)
                .or_else(|| library.server.as_ref().and_then(|server| server.pid));
            let core_error_code = core.as_ref().and_then(|core| core.error_code.clone());
            WorkspaceLibraryStatusView {
                status: library,
                core_online,
                core_owned,
                core_active,
                core_pid,
                core_error_code,
            }
        })
        .collect();
    Ok(WorkspaceStatusView {
        workspace_id: status.workspace_id,
        name: status.name,
        tenant_id: status.tenant_id,
        default_library: status.default_library,
        libraries,
    })
}

#[tauri::command]
pub(crate) async fn workspace_list(
    state: tauri::State<'_, CoreState>,
) -> Result<WorkspaceListResult, ApiError> {
    let hub_dir = state.hub_dir().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || workspace_list_at(&hub_dir))
        .await
        .map_err(|error| worker_error("list workspaces", error))?
}

#[tauri::command]
pub(crate) async fn workspace_get(
    workspace_id: String,
    state: tauri::State<'_, CoreState>,
) -> Result<WorkspaceGetResult, ApiError> {
    let hub_dir = state.hub_dir().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || workspace_get_at(&hub_dir, &workspace_id))
        .await
        .map_err(|error| worker_error("read workspace", error))?
}

#[tauri::command]
pub(crate) async fn workspace_create(
    id: String,
    name: Option<String>,
    libraries: Vec<String>,
    default_library: Option<String>,
    state: tauri::State<'_, CoreState>,
) -> Result<WorkspaceCreateResult, ApiError> {
    let hub_dir = state.hub_dir().to_path_buf();
    let params = WorkspaceCreateParams {
        id,
        name,
        libraries,
        default_library,
    };
    tauri::async_runtime::spawn_blocking(move || workspace_create_at(&hub_dir, params))
        .await
        .map_err(|error| worker_error("create workspace", error))?
}

#[tauri::command]
pub(crate) async fn workspace_update(
    workspace_id: String,
    name: Option<String>,
    libraries: Option<Vec<String>>,
    default_library: Option<String>,
    state: tauri::State<'_, CoreState>,
) -> Result<WorkspaceUpdateResult, ApiError> {
    let hub_dir = state.hub_dir().to_path_buf();
    let params = WorkspaceUpdateParams {
        name,
        libraries,
        default_library,
    };
    tauri::async_runtime::spawn_blocking(move || {
        workspace_update_at(&hub_dir, &workspace_id, params)
    })
    .await
    .map_err(|error| worker_error("update workspace", error))?
}

pub(crate) fn workspace_delete_state(
    state: &CoreState,
    workspace_id: &str,
) -> Result<WorkspaceDeleteResult, ApiError> {
    let deleted = workspace_delete_at(state.hub_dir(), workspace_id)?;
    state.mcp_http().stop_workspace(&deleted.workspace_id);
    Ok(deleted)
}

#[tauri::command]
pub(crate) async fn workspace_delete(
    workspace_id: String,
    state: tauri::State<'_, CoreState>,
) -> Result<WorkspaceDeleteResult, ApiError> {
    let inner = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || workspace_delete_state(&inner, &workspace_id))
        .await
        .map_err(|error| worker_error("delete workspace", error))?
}

#[tauri::command]
pub(crate) async fn workspace_status(
    workspace_id: String,
    state: tauri::State<'_, CoreState>,
) -> Result<WorkspaceStatusView, ApiError> {
    let hub_dir = state.hub_dir().to_path_buf();
    let supervisor = state.supervisor().clone();
    tauri::async_runtime::spawn_blocking(move || {
        workspace_status_at(&hub_dir, supervisor.as_ref(), &workspace_id)
    })
    .await
    .map_err(|error| worker_error("read workspace status", error))?
}

pub(crate) fn workspace_search_at(
    hub_dir: &Path,
    workspace_id: &str,
    query: Option<String>,
    libraries: Option<Vec<String>>,
    limit: Option<u32>,
    cursor: Option<String>,
) -> Result<HubSearchResult, ApiError> {
    let query = query
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let libraries = libraries
        .map(|values| {
            values
                .into_iter()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|values| !values.is_empty());
    let hub = Hub::new(hub_dir);
    let state = hub.load_state().map_err(hub_error_to_api)?;
    let principal = state.principal.clone();
    hub.search_workspace_data_only(
        workspace_id,
        &principal,
        HubSearchParams {
            query,
            filters: shiori_api::SearchFilters::default(),
            limit,
            cursor,
            libraries,
            principal: None,
            preview: None,
            result_level: None,
        },
    )
    .map_err(hub_error_to_api)
}

#[tauri::command]
pub(crate) async fn workspace_search(
    workspace_id: String,
    query: Option<String>,
    libraries: Option<Vec<String>>,
    limit: Option<u32>,
    cursor: Option<String>,
    state: tauri::State<'_, CoreState>,
) -> Result<HubSearchResult, ApiError> {
    let hub_dir = state.hub_dir().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        workspace_search_at(&hub_dir, &workspace_id, query, libraries, limit, cursor)
    })
    .await
    .map_err(|error| worker_error("search workspace", error))?
}

// --- library registration ---------------------------------------------------

pub(crate) struct RegisterLibraryParams {
    pub alias: String,
    pub library_dir: String,
    pub name: Option<String>,
    pub weight: Option<f64>,
    pub create: Option<bool>,
}

#[derive(Debug, Serialize)]
pub(crate) struct LibraryRegisterResult {
    pub library: LibraryRecord,
    pub core: CoreStatus,
}

fn duplicate_alias_error(alias: &str, existing_library_id: &str) -> HubError {
    HubError::new(
        "conflict",
        format!("library alias `{alias}` already exists"),
    )
    .with_detail("reason", "alias_exists")
    .with_detail("alias", alias)
    .with_detail("existing_library_id", existing_library_id.to_string())
}

pub(crate) fn library_register_at(
    supervisor: &CoreSupervisor,
    hub_dir: &Path,
    params: RegisterLibraryParams,
) -> Result<LibraryRegisterResult, ApiError> {
    let alias = validate_alias(params.alias.trim()).map_err(hub_error_to_api)?;
    let library_path = if params.create.unwrap_or(false) {
        preflight_create_library(&params.library_dir)?
    } else {
        preflight_open_library(&params.library_dir)?
    };
    let hub = Hub::new(hub_dir);
    if let Ok(listed) = hub.library_list()
        && let Some(existing) = listed.libraries.iter().find(|record| record.alias == alias)
    {
        return Err(hub_error_to_api(duplicate_alias_error(
            &alias,
            &existing.library_id,
        )));
    }
    let runtime = supervisor.runtime_for_registration(&library_path)?;
    let library_text = library_path.display().to_string();
    let runtime_text = runtime.display().to_string();
    let was_running = crate::core::probe_optional(&runtime)?.is_some();
    let start_result = supervisor.start(Some(&library_text), Some(&runtime_text), None, None)?;
    match hub.library_add(
        &alias,
        &library_text,
        &runtime_text,
        params.name,
        params.weight,
    ) {
        Ok(added) => {
            let core = supervisor
                .status_for_library(&added.library.library_id)
                .unwrap_or(CoreStatus {
                    alias: Some(added.library.alias.clone()),
                    library_id: Some(added.library.library_id.clone()),
                    library_dir: Some(added.library.library_dir.clone()),
                    runtime_dir: runtime_text.clone(),
                    online: true,
                    owned: true,
                    active: true,
                    schema_version: Some(start_result.server.server.library_schema_version),
                    pid: start_result.server.server.pid,
                    tenant_id: start_result.server.tenant_id.clone(),
                    error_code: None,
                    error: None,
                });
            Ok(LibraryRegisterResult {
                library: added.library,
                core,
            })
        }
        Err(error) => {
            if !was_running {
                supervisor.stop_runtime_best_effort(&runtime);
            }
            Err(hub_error_to_api(error))
        }
    }
}

pub(crate) fn library_probe_at(
    hub_dir: &Path,
    alias: Option<&str>,
) -> Result<LibraryProbeListResult, ApiError> {
    Hub::new(hub_dir)
        .library_probe(alias)
        .map_err(hub_error_to_api)
}

pub(crate) fn library_remove_at(
    hub_dir: &Path,
    alias: &str,
) -> Result<LibraryRemoveResult, ApiError> {
    Hub::new(hub_dir)
        .library_remove(alias)
        .map_err(hub_error_to_api)
}

#[tauri::command]
pub(crate) async fn hub_library_register(
    alias: String,
    library_dir: String,
    name: Option<String>,
    weight: Option<f64>,
    create: Option<bool>,
    state: tauri::State<'_, CoreState>,
) -> Result<LibraryRegisterResult, ApiError> {
    let hub_dir = state.hub_dir().to_path_buf();
    let supervisor = state.supervisor().clone();
    tauri::async_runtime::spawn_blocking(move || {
        library_register_at(
            supervisor.as_ref(),
            &hub_dir,
            RegisterLibraryParams {
                alias,
                library_dir,
                name,
                weight,
                create,
            },
        )
    })
    .await
    .map_err(|error| worker_error("register library", error))?
}

#[tauri::command]
pub(crate) async fn hub_library_probe(
    alias: Option<String>,
    state: tauri::State<'_, CoreState>,
) -> Result<LibraryProbeListResult, ApiError> {
    let hub_dir = state.hub_dir().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || library_probe_at(&hub_dir, alias.as_deref()))
        .await
        .map_err(|error| worker_error("probe hub library", error))?
}

#[tauri::command]
pub(crate) async fn hub_library_remove(
    alias: String,
    state: tauri::State<'_, CoreState>,
) -> Result<LibraryRemoveResult, ApiError> {
    let hub_dir = state.hub_dir().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || library_remove_at(&hub_dir, &alias))
        .await
        .map_err(|error| worker_error("remove hub library", error))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use shiori_hub::state::{HubState, LibraryRecord, push_audit};

    fn temp_hub(label: &str) -> std::path::PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "shiori-hub-test-{}-{label}-{unique}",
            std::process::id()
        ))
    }

    #[test]
    fn hub_status_lists_registered_libraries_and_offline_errors() {
        let dir = temp_hub("status");
        let _ = std::fs::remove_dir_all(&dir);
        let hub = Hub::new(&dir);
        let empty = hub_status_at(&dir).expect("empty hub status");
        assert!(empty.libraries.is_empty());
        assert!(empty.hub_dir.ends_with("status") || !empty.hub_dir.is_empty());

        let mut state = HubState::default();
        state.libraries.push(LibraryRecord {
            alias: "alpha".to_string(),
            library_id: "lib-alpha".to_string(),
            library_dir: "/nonexistent/library".to_string(),
            runtime_dir: "/nonexistent/runtime".to_string(),
            tenant_id: "default".to_string(),
            name: Some("Alpha".to_string()),
            weight: 1.5,
            added_at: "2026-12-24T00:00:00Z".to_string(),
            data_address: None,
            admin_address: None,
            admin_token_env: None,
            admin_token_file: None,
        });
        push_audit(&mut state, "test", json!({}));
        hub.save_state(&mut state).expect("save hub state");

        let status = hub_status_at(&dir).expect("hub status");
        assert_eq!(status.libraries.len(), 1);
        assert!(status.workspaces.is_empty());
        let item = &status.libraries[0];
        assert_eq!(item.alias, "alpha");
        assert_eq!(item.name.as_deref(), Some("Alpha"));
        assert_eq!(item.weight, 1.5);
        assert!(!item.online);
        assert_eq!(item.error_code.as_deref(), Some("library_offline"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn seed_libraries(hub: &Hub, aliases: &[(&str, &str)]) {
        let mut state = HubState::default();
        for (alias, library_id) in aliases {
            state.libraries.push(LibraryRecord {
                alias: alias.to_string(),
                library_id: library_id.to_string(),
                library_dir: format!("/nonexistent/{library_id}/library"),
                runtime_dir: format!("/nonexistent/{library_id}/runtime"),
                tenant_id: "default".to_string(),
                name: Some(alias.to_string()),
                weight: 1.0,
                added_at: "2026-12-24T00:00:00Z".to_string(),
                data_address: None,
                admin_address: None,
                admin_token_env: None,
                admin_token_file: None,
            });
        }
        hub.save_state(&mut state).expect("save hub state");
    }

    #[test]
    fn workspace_commands_roundtrip_and_protect_registered_libraries() {
        let dir = temp_hub("workspace-flow");
        let _ = std::fs::remove_dir_all(&dir);
        let hub = Hub::new(&dir);
        seed_libraries(&hub, &[("alpha", "lib-alpha"), ("beta", "lib-beta")]);

        let created = workspace_create_at(
            &dir,
            WorkspaceCreateParams {
                id: "ws-main".to_string(),
                name: Some(" Main ".to_string()),
                libraries: vec!["alpha".to_string(), "lib-beta".to_string()],
                default_library: Some("beta".to_string()),
            },
        )
        .expect("create workspace");
        assert_eq!(created.workspace.id, "ws-main");
        assert_eq!(created.workspace.name, "Main");
        assert_eq!(created.workspace.default_library, "beta");
        assert_eq!(created.workspace.libraries.len(), 2);

        let listed = workspace_list_at(&dir).expect("list workspaces");
        assert_eq!(listed.workspaces.len(), 1);
        let got = workspace_get_at(&dir, "ws-main").expect("get workspace");
        assert_eq!(got.workspace.default_library, "beta");

        let updated = workspace_update_at(
            &dir,
            "ws-main",
            WorkspaceUpdateParams {
                name: Some("Console".to_string()),
                libraries: Some(vec!["alpha".to_string(), "beta".to_string()]),
                default_library: Some("alpha".to_string()),
            },
        )
        .expect("update workspace");
        assert_eq!(updated.workspace.name, "Console");
        assert_eq!(updated.workspace.default_library, "alpha");

        let blocked = library_remove_at(&dir, "alpha").expect_err("referenced library");
        assert_eq!(blocked.code, ErrorCode::Conflict);
        assert_eq!(
            blocked.details.get("reason").and_then(Value::as_str),
            Some("workspace_reference")
        );
        assert_eq!(
            blocked.details.get("workspace_ids"),
            Some(&json!(["ws-main"]))
        );

        let config = dir.join("config");
        std::fs::create_dir_all(&config).unwrap();
        let supervisor = CoreSupervisor::new(config, dir.clone());
        let status = workspace_status_at(&dir, &supervisor, "ws-main").expect("status");
        assert_eq!(status.workspace_id, "ws-main");
        assert_eq!(status.default_library, "alpha");
        assert_eq!(status.libraries.len(), 2);
        assert!(!status.libraries[0].status.online);
        assert!(!status.libraries[0].core_online);
        assert!(!status.libraries[0].core_owned);
        assert!(!status.libraries[0].core_active);
        assert!(status.libraries[0].status.default);
        assert_eq!(
            status.libraries[0].status.error_code.as_deref(),
            Some("library_offline")
        );

        let snapshot = hub_status_with_supervisor(&dir, &supervisor).expect("hub status");
        assert_eq!(snapshot.hub_dir, dir.to_string_lossy());
        assert_eq!(snapshot.workspaces.len(), 1);
        assert_eq!(snapshot.workspaces[0].id, "ws-main");
        assert_eq!(snapshot.libraries.len(), 2);
        assert!(!snapshot.libraries[0].online);
        assert!(!snapshot.libraries[0].owned);
        assert!(!snapshot.libraries[0].active);

        let missing = workspace_get_at(&dir, "missing").expect_err("missing workspace");
        assert_eq!(missing.code, ErrorCode::NotFound);
        assert_eq!(
            missing.details.get("hub_code").and_then(Value::as_str),
            Some("not_found")
        );

        let search_unknown = workspace_search_at(
            &dir,
            "ws-main",
            Some("hero".to_string()),
            Some(vec!["missing".to_string()]),
            Some(5),
            None,
        )
        .expect_err("non-member library");
        assert_eq!(search_unknown.code, ErrorCode::InvalidRequest);
        assert_eq!(
            search_unknown.details.get("reason").and_then(Value::as_str),
            Some("library_not_in_workspace")
        );
        let search_missing_ws = workspace_search_at(
            &dir,
            "missing",
            Some("hero".to_string()),
            None,
            Some(5),
            None,
        )
        .expect_err("missing workspace search");
        assert_eq!(search_missing_ws.code, ErrorCode::NotFound);

        let deleted = workspace_delete_at(&dir, "ws-main").expect("delete workspace");
        assert!(deleted.deleted);
        let removed = library_remove_at(&dir, "alpha").expect("remove freed library");
        assert!(removed.removed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hub_errors_keep_stable_codes_and_details() {
        let error = HubError::new("unknown_library", "library `x` is not registered")
            .with_detail("library", "x");
        let api = hub_error_to_api(error);
        assert_eq!(api.code, ErrorCode::NotFound);
        assert_eq!(
            api.details["hub_code"],
            Value::String("unknown_library".to_string())
        );
        assert_eq!(api.details["library"], Value::String("x".to_string()));

        let online = hub_error_to_api(HubError::new("library_offline", "offline"));
        assert_eq!(online.code, ErrorCode::Internal);
        assert_eq!(
            online.details["hub_code"],
            Value::String("library_offline".to_string())
        );

        let conflict = hub_error_to_api(
            HubError::new("conflict", "changed").with_detail("reason", "cursor_mismatch"),
        );
        assert_eq!(conflict.code, ErrorCode::Conflict);
        assert_eq!(
            conflict.details["reason"],
            Value::String("cursor_mismatch".to_string())
        );
    }
}
