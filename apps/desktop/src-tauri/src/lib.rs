mod core;

use core::errors::{invalid_request, transport_error, worker_error};
use core::paths::{default_runtime_dir, display_path, resolve_app_config_dir, resolve_runtime_dir};
use core::supervisor::{CoreListResult, CoreStatus, CoreSupervisor};
use core::{call_core, probe_core};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use serde::Serialize;
use serde_json::{Value, json};
use shiori_api::{AdminServerInfo, ApiError, ErrorCode};
use tauri::Emitter;
use tauri::Manager;
use tauri::State;
use tauri::async_runtime::spawn_blocking;

use crate::preferences::{Preferences, PreferencesStore};

mod dialogs;
mod fsutil;
mod hub;
mod library;
mod mcp;
mod mcp_http;
mod preferences;
#[cfg(test)]
mod test_support;
mod timeutil;
mod upload;

/// Methods the WebView may relay, mirrored by `src/core/methods.ts` (a unit
/// test keeps both lists identical). Shutdown and unexposed upload commands are
/// deliberately absent: this list is the boundary between the window and Core,
/// so it is checked here rather than in UI code. `core_stop`/`core_restart`
/// call `admin.shutdown` directly in Rust instead of relaying it.
const ALLOWED_METHODS: &[&str] = &[
    "server.info",
    "session.info",
    "events.read",
    "events.watch",
    "assets.get",
    "assets.search",
    "facets.list",
    "previews.get",
    "previews.read",
    "previews.timed",
    "previews.model",
    "content.read",
    "content.formats",
    "content.inspect",
    "content.units",
    "content.read_unit",
    "content.preview",
    "content.audition",
    "jobs.get",
    "jobs.list",
    "analysis.coverage",
    "assets.update_metadata",
    "assets.revert_metadata",
    "assets.review_metadata",
    "assets.merge_metadata",
    "assets.merge_frame_structure",
    "collections.list",
    "collections.update",
    "admin.server.info",
    "admin.session.issue",
    "admin.session.list",
    "admin.session.refresh",
    "admin.session.set_tier",
    "admin.session.revoke",
    "admin.import_root.list",
    "admin.import_root.add",
    "admin.import_root.remove",
    "admin.analysis.provider.list",
    "admin.analysis.provider.set",
    "admin.analysis.provider.remove",
    "admin.analysis.settings.get",
    "admin.analysis.settings.set",
    "admin.analysis.policy.get",
    "admin.analysis.policy.list",
    "admin.analysis.policy.set",
    "admin.analysis.batch.preview",
    "admin.analysis.batch.submit",
    "admin.analysis.usage",
    "admin.maintenance.gc",
    "admin.maintenance.pause_derived",
    "admin.maintenance.resume_derived",
    "admin.maintenance.pause_index",
    "admin.maintenance.resume_index",
    "admin.field_policy.get",
    "admin.field_policy.list",
    "admin.field_policy.set",
    "admin.tag_promotion.get",
    "admin.tag_promotion.set",
    "admin.tag_promotion.list",
    "admin.tag_promotion.revert",
    "admin.controlled_terms.list",
    "admin.controlled_terms.set",
    "admin.audit.read",
    "admin.conflict_decisions.list",
    "assets.import.plan",
    "assets.import.commit",
    "assets.frame_structure.detect",
    "assets.replace_content",
    "assets.set_frame_structure",
    "assets.move",
    "assets.trash",
    "assets.restore",
    "assets.restore_version",
    "admin.retention.get",
    "admin.retention.set",
    "admin.retention.purge",
    "admin.media_index.submit",
    "assets.export",
    "assets.save_as",
    "deliveries.list",
    "deliveries.get",
    "admin.approval.policy.get",
    "admin.approval.policy.set",
    "admin.approval.list",
    "admin.approval.get",
    "admin.approval.decide",
    "admin.approval.execute",
    "admin.approval.revoke",
    "admin.backup.create",
    "admin.backup.verify",
    "admin.backup.restore",
    "admin.maintenance.rebuild_index",
    "admin.jobs.diagnose",
    "admin.trash.list",
    "session.capabilities",
    "candidates.create",
    "candidates.get",
    "candidates.update",
    "candidates.delete",
    "candidates.list",
    "candidates.preview",
    "candidates.update_metadata",
    "assets.find_similar",
    "jobs.cancel",
    "assets.rights.get",
    "admin.rights.get",
    "admin.rights.revise",
    "admin.rights.backfill",
    "admin.rights.revert",
    "admin.access.rule.get",
    "admin.access.rule.list",
    "admin.access.rule.set",
    "admin.access.rule.delete",
    "admin.transfer.preflight",
    "admin.transfer.export",
    "admin.transfer.import",
    "admin.transfer.finalize",
    "admin.transfer.status",
    "admin.tenant.get",
    "admin.tenant.set",
    "admin.tenant.ensure",
    "admin.search_service.get",
    "admin.search_service.set",
    "admin.search_service.sync",
];

/// Shell-local state: the multi-Core supervisor (active routing target plus
/// per-library lifecycle/status), the Hub state directory, local preferences,
/// upload cancellation generations and managed MCP HTTP endpoints. Everything
/// authoritative still lives in each library's Core.
#[derive(Clone)]
struct CoreState {
    supervisor: Arc<CoreSupervisor>,
    hub_dir: Arc<PathBuf>,
    preferences: Arc<PreferencesStore>,
    mcp_config_targets: Arc<Mutex<HashSet<PathBuf>>>,
    upload_cancel: Arc<Mutex<HashMap<String, u64>>>,
    mcp_http: Arc<mcp_http::McpHttpManager>,
}
impl CoreState {
    fn new(preferences: PreferencesStore, config_dir: PathBuf, hub_dir: PathBuf) -> Self {
        Self::new_with_binary(preferences, config_dir, hub_dir, None)
    }

    fn new_with_binary(
        preferences: PreferencesStore,
        config_dir: PathBuf,
        hub_dir: PathBuf,
        core_binary: Option<PathBuf>,
    ) -> Self {
        let supervisor = CoreSupervisor::new(config_dir, hub_dir.clone());
        #[cfg(test)]
        let supervisor = supervisor.with_binary(core_binary);
        #[cfg(not(test))]
        let _ = core_binary;
        Self {
            supervisor: Arc::new(supervisor),
            hub_dir: Arc::new(hub_dir),
            preferences: Arc::new(preferences),
            mcp_config_targets: Arc::new(Mutex::new(HashSet::new())),
            upload_cancel: Arc::new(Mutex::new(HashMap::new())),
            mcp_http: Arc::new(mcp_http::McpHttpManager::new()),
        }
    }

    fn hub_dir(&self) -> &PathBuf {
        &self.hub_dir
    }

    fn supervisor(&self) -> &Arc<CoreSupervisor> {
        &self.supervisor
    }

    fn mcp_http(&self) -> Arc<mcp_http::McpHttpManager> {
        self.mcp_http.clone()
    }
}
#[derive(Serialize)]
struct ConnectResult {
    runtime_dir: String,
    server: AdminServerInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    library_id: Option<String>,
}
#[derive(Debug, Serialize)]
pub(crate) struct StartResult {
    library_dir: String,
    runtime_dir: String,
    server: AdminServerInfo,
}
#[derive(Debug, Serialize)]
pub(crate) struct StopResult {
    runtime_dir: String,
    stopped: bool,
    already_stopped: bool,
}
#[derive(Debug, Serialize)]
struct DesktopInfo {
    version: &'static str,
    platform: &'static str,
    mcp_bin: String,
    mcp_bin_exists: bool,
    mcp_bin_source: &'static str,
    default_library_parent: String,
    default_runtime_dir: String,
    hub_dir: String,
    config_path: String,
    config_dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    home_dir: Option<String>,
}
async fn core_connect_impl(
    state: &CoreState,
    runtime_dir: Option<String>,
) -> Result<ConnectResult, ApiError> {
    let dir = resolve_runtime_dir(runtime_dir.as_deref());
    let probe = dir.clone();
    let preferences = state.preferences.clone();
    let supervisor = state.supervisor.clone();
    let runtime_text = dir.display().to_string();
    // A fresh connection per call keeps the blocking socket I/O off the main
    // thread and never shares one stream between tasks.
    let (server, library_id) = spawn_blocking(move || {
        let server = probe_core(&probe).map_err(transport_error)?;
        if !server.library_path.trim().is_empty() {
            let _ = preferences.record_library(&server.library_path, &runtime_text);
        } else {
            let _ = preferences.record_runtime(&runtime_text);
        }
        supervisor.observe_connected(&probe, &server);
        let library_id = Some(server.server.library_id.clone());
        Ok::<_, ApiError>((server, library_id))
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("connect to Core", error)))?;
    Ok(ConnectResult {
        runtime_dir: dir.display().to_string(),
        server,
        library_id,
    })
}

#[tauri::command]
async fn core_connect(
    runtime_dir: Option<String>,
    state: State<'_, CoreState>,
) -> Result<ConnectResult, ApiError> {
    core_connect_impl(state.inner(), runtime_dir).await
}

fn core_disconnect_impl(state: &CoreState) {
    state.supervisor.clear_active();
}

#[tauri::command]
fn core_disconnect(state: State<'_, CoreState>) {
    core_disconnect_impl(state.inner());
}

/// Start (or adopt an already running) `shiori-core` for a library/runtime and
/// make it the active request target. Other Cores and managed MCP endpoints are
/// never stopped.
async fn core_start_impl(
    state: &CoreState,
    library_dir: Option<String>,
    runtime_dir: Option<String>,
    library_id: Option<String>,
) -> Result<StartResult, ApiError> {
    let supervisor = state.supervisor.clone();
    let preferences = state.preferences.clone();
    spawn_blocking(move || {
        let result = supervisor.start(
            library_dir.as_deref(),
            runtime_dir.as_deref(),
            library_id.as_deref(),
            None,
        )?;
        let _ = preferences.record_library(&result.library_dir, &result.runtime_dir);
        Ok(result)
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("start Core", error)))
}

#[tauri::command]
async fn core_start(
    library_dir: Option<String>,
    runtime_dir: Option<String>,
    library_id: Option<String>,
    state: State<'_, CoreState>,
) -> Result<StartResult, ApiError> {
    core_start_impl(state.inner(), library_dir, runtime_dir, library_id).await
}

/// Stop one Core (by library id, runtime or the active target) through
/// `admin.shutdown`. Other Cores stay running.
async fn core_stop_impl(
    state: &CoreState,
    library_id: Option<String>,
    runtime_dir: Option<String>,
) -> Result<StopResult, ApiError> {
    let supervisor = state.supervisor.clone();
    spawn_blocking(move || supervisor.stop(library_id.as_deref(), runtime_dir.as_deref()))
        .await
        .unwrap_or_else(|error| Err(worker_error("stop Core", error)))
}

#[tauri::command]
async fn core_stop(
    library_id: Option<String>,
    runtime_dir: Option<String>,
    state: State<'_, CoreState>,
) -> Result<StopResult, ApiError> {
    core_stop_impl(state.inner(), library_id, runtime_dir).await
}

/// Restart the targeted Core with the same or explicitly supplied paths.
async fn core_restart_impl(
    state: &CoreState,
    library_dir: Option<String>,
    runtime_dir: Option<String>,
    library_id: Option<String>,
) -> Result<StartResult, ApiError> {
    let supervisor = state.supervisor.clone();
    let preferences = state.preferences.clone();
    spawn_blocking(move || {
        let result = supervisor.restart(
            library_dir.as_deref(),
            runtime_dir.as_deref(),
            library_id.as_deref(),
            None,
        )?;
        let _ = preferences.record_library(&result.library_dir, &result.runtime_dir);
        Ok(result)
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("restart Core", error)))
}

#[tauri::command]
async fn core_restart(
    library_dir: Option<String>,
    runtime_dir: Option<String>,
    library_id: Option<String>,
    state: State<'_, CoreState>,
) -> Result<StartResult, ApiError> {
    core_restart_impl(state.inner(), library_dir, runtime_dir, library_id).await
}

async fn core_list_impl(state: &CoreState) -> Result<CoreListResult, ApiError> {
    let supervisor = state.supervisor.clone();
    spawn_blocking(move || supervisor.list())
        .await
        .unwrap_or_else(|error| Err(worker_error("list Cores", error)))
}

#[tauri::command]
async fn core_list(state: State<'_, CoreState>) -> Result<CoreListResult, ApiError> {
    core_list_impl(state.inner()).await
}

async fn core_status_impl(
    state: &CoreState,
    library_id: Option<String>,
    runtime_dir: Option<String>,
) -> Result<CoreStatus, ApiError> {
    let supervisor = state.supervisor.clone();
    spawn_blocking(move || supervisor.status(library_id.as_deref(), runtime_dir.as_deref()))
        .await
        .unwrap_or_else(|error| Err(worker_error("read Core status", error)))
}

#[tauri::command]
async fn core_status(
    library_id: Option<String>,
    runtime_dir: Option<String>,
    state: State<'_, CoreState>,
) -> Result<CoreStatus, ApiError> {
    core_status_impl(state.inner(), library_id, runtime_dir).await
}

async fn core_request_impl(
    state: &CoreState,
    method: String,
    params: Value,
    idempotency_key: Option<String>,
    library_id: Option<String>,
) -> Result<Value, ApiError> {
    if !ALLOWED_METHODS.contains(&method.as_str()) {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "method is not available from the desktop window",
        )
        .with_detail("field", "method")
        .with_detail("reason", "method_not_allowed")
        .with_detail("method", method));
    }
    // Core rejects anything but an object here; checking the shape keeps the
    // failure a clean ApiError instead of a client-side envelope error.
    if !params.is_object() {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "params must be an object")
                .with_detail("field", "params")
                .with_detail("reason", "invalid_type"),
        );
    }
    let supervisor = state.supervisor.clone();
    spawn_blocking(move || {
        let runtime = supervisor.resolve_request_runtime(library_id.as_deref())?;
        call_core(&runtime, &method, params, idempotency_key.as_deref())
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("call Core", error)))
}

#[tauri::command]
async fn core_request(
    method: String,
    params: Value,
    idempotency_key: Option<String>,
    library_id: Option<String>,
    state: State<'_, CoreState>,
) -> Result<Value, ApiError> {
    core_request_impl(state.inner(), method, params, idempotency_key, library_id).await
}

/// Convenience wrapper so the event poller does not assemble `events.read`
/// params itself; it goes through the same whitelist and library routing.
#[tauri::command]
async fn core_events(
    after_seq: u64,
    limit: Option<u32>,
    library_id: Option<String>,
    state: State<'_, CoreState>,
) -> Result<Value, ApiError> {
    let mut params = json!({ "after_seq": after_seq });
    if let Some(limit) = limit {
        params["limit"] = Value::from(limit);
    }
    core_request_impl(
        state.inner(),
        "events.read".to_string(),
        params,
        None,
        library_id,
    )
    .await
}
#[tauri::command]
async fn desktop_pick_directory(
    app: tauri::AppHandle,
    title: Option<String>,
    start_dir: Option<String>,
) -> Result<Option<String>, ApiError> {
    dialogs::pick_directory(app, title, start_dir).await
}
#[tauri::command]
async fn desktop_pick_files(
    app: tauri::AppHandle,
    title: Option<String>,
    extensions: Option<Vec<String>>,
) -> Result<Vec<String>, ApiError> {
    dialogs::pick_files(app, title, extensions).await
}
#[tauri::command]
async fn desktop_pick_file(
    app: tauri::AppHandle,
    title: Option<String>,
    extensions: Option<Vec<String>>,
) -> Result<Option<String>, ApiError> {
    dialogs::pick_file(app, title, extensions).await
}
/// Picks a JSON config file and remembers it as the only allowed target for
/// MCP config preview/install; arbitrary WebView-supplied paths are rejected.
#[tauri::command]
async fn desktop_pick_mcp_config(
    app: tauri::AppHandle,
    state: State<'_, CoreState>,
    title: Option<String>,
) -> Result<Option<String>, ApiError> {
    let picked = dialogs::pick_file(
        app,
        title.or_else(|| Some("选择客户端的 MCP 配置文件".to_string())),
        Some(vec!["json".to_string()]),
    )
    .await?;
    if let Some(path) = &picked {
        let mut targets = state
            .mcp_config_targets
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if targets.len() >= 16 {
            targets.clear();
        }
        targets.insert(PathBuf::from(path));
    }
    Ok(picked)
}
#[tauri::command]
async fn desktop_save_text_file(
    app: tauri::AppHandle,
    default_name: String,
    contents: String,
    extensions: Option<Vec<String>>,
) -> Result<Option<String>, ApiError> {
    dialogs::save_text_file(app, default_name, contents, extensions).await
}
#[tauri::command]
async fn desktop_preferences_get(state: State<'_, CoreState>) -> Result<Preferences, ApiError> {
    let store = state.preferences.clone();
    spawn_blocking(move || store.load())
        .await
        .map_err(|error| worker_error("load preferences", error))
}
#[derive(Debug, Clone, PartialEq, Eq)]
enum EndpointStop {
    Principal(String),
    Endpoint(Option<String>, String),
}

fn agent_endpoint_stops(
    previous: &[preferences::AgentProfile],
    next: &[preferences::AgentProfile],
) -> Vec<EndpointStop> {
    let mut stops = Vec::new();
    for agent in previous {
        match next
            .iter()
            .find(|candidate| candidate.principal_id == agent.principal_id)
        {
            None => stops.push(EndpointStop::Principal(agent.principal_id.clone())),
            Some(updated) if updated.workspace_id != agent.workspace_id => {
                stops.push(EndpointStop::Endpoint(
                    agent.workspace_id.clone(),
                    agent.principal_id.clone(),
                ));
            }
            Some(_) => {}
        }
    }
    stops.sort_by(|left, right| format!("{left:?}").cmp(&format!("{right:?}")));
    stops.dedup();
    stops
}

async fn desktop_preferences_save_impl(
    state: &CoreState,
    preferences: Preferences,
) -> Result<Preferences, ApiError> {
    let store = state.preferences.clone();
    let manager = state.mcp_http.clone();
    spawn_blocking(move || {
        let previous = store.load();
        let saved = store.save(&preferences)?;
        for stop in agent_endpoint_stops(&previous.agents, &saved.agents) {
            match stop {
                EndpointStop::Principal(principal_id) => {
                    manager.stop_principal(&principal_id);
                }
                EndpointStop::Endpoint(workspace_id, principal_id) => {
                    let _ = mcp_http::stop_for(&manager, workspace_id.as_deref(), &principal_id);
                }
            }
        }
        Ok(saved)
    })
    .await
    .map_err(|error| worker_error("save preferences", error))?
}

#[tauri::command]
async fn desktop_preferences_save(
    preferences: Preferences,
    state: State<'_, CoreState>,
) -> Result<Preferences, ApiError> {
    desktop_preferences_save_impl(state.inner(), preferences).await
}
#[tauri::command]
async fn desktop_info(
    app: tauri::AppHandle,
    state: State<'_, CoreState>,
) -> Result<DesktopInfo, ApiError> {
    let config_path = state.preferences.path().to_path_buf();
    let config_dir = config_path
        .parent()
        .map(display_path)
        .unwrap_or_else(|| display_path(&config_path));
    let current_exe = std::env::current_exe().ok();
    let env_override = std::env::var_os("SHIORI_MCP_BIN")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let (mcp_bin, mcp_bin_source, mcp_bin_exists) =
        mcp::resolve_mcp_binary(current_exe.as_deref(), env_override.as_deref());
    let home = app
        .path()
        .home_dir()
        .ok()
        .filter(|path| !path.as_os_str().is_empty());
    let document = app
        .path()
        .document_dir()
        .ok()
        .filter(|path| !path.as_os_str().is_empty());
    let default_library_parent =
        mcp::default_library_parent(document, home.clone(), std::env::temp_dir());
    Ok(DesktopInfo {
        version: env!("CARGO_PKG_VERSION"),
        platform: if cfg!(windows) { "windows" } else { "linux" },
        mcp_bin: display_path(&mcp_bin),
        mcp_bin_exists,
        mcp_bin_source,
        default_library_parent: display_path(&default_library_parent),
        default_runtime_dir: display_path(&default_runtime_dir()),
        hub_dir: display_path(state.hub_dir()),
        config_path: display_path(&config_path),
        config_dir,
        home_dir: home.map(|path| display_path(&path)),
    })
}
async fn library_lifecycle_impl(
    state: &CoreState,
    path: String,
    create: bool,
) -> Result<StartResult, ApiError> {
    let supervisor = state.supervisor.clone();
    let preferences = state.preferences.clone();
    spawn_blocking(move || {
        let library_path = if create {
            library::preflight_create_library(&path)?
        } else {
            library::preflight_open_library(&path)?
        };
        let library_text = display_path(&library_path);
        let result = supervisor.start(Some(&library_text), None, None, None)?;
        let _ = preferences.record_library(&result.library_dir, &result.runtime_dir);
        Ok(result)
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("open library", error)))
}
#[tauri::command]
async fn library_open(path: String, state: State<'_, CoreState>) -> Result<StartResult, ApiError> {
    library_lifecycle_impl(state.inner(), path, false).await
}
#[tauri::command]
async fn library_create(
    path: String,
    state: State<'_, CoreState>,
) -> Result<StartResult, ApiError> {
    library_lifecycle_impl(state.inner(), path, true).await
}
fn bump_upload_generation(cancel: &Mutex<HashMap<String, u64>>, key: &str) -> u64 {
    let mut guard = cancel.lock().unwrap_or_else(PoisonError::into_inner);
    let entry = guard.entry(key.to_string()).or_insert(0);
    *entry = entry.wrapping_add(1);
    *entry
}

fn upload_is_cancelled(cancel: &Mutex<HashMap<String, u64>>, key: &str, generation: u64) -> bool {
    let guard = cancel.lock().unwrap_or_else(PoisonError::into_inner);
    guard.get(key).copied() != Some(generation)
}

fn invalidate_all_uploads(cancel: &Mutex<HashMap<String, u64>>) {
    let mut guard = cancel.lock().unwrap_or_else(PoisonError::into_inner);
    for value in guard.values_mut() {
        *value = value.wrapping_add(1);
    }
}

async fn import_upload_prepare_impl(
    app: tauri::AppHandle,
    state: &CoreState,
    paths: Vec<String>,
    target_placement: Option<Value>,
    library_id: Option<String>,
) -> Result<upload::ImportUploadResult, ApiError> {
    let placement = upload::parse_upload_placement(target_placement.as_ref())?;
    let supervisor = state.supervisor.clone();
    let cancel = state.upload_cancel.clone();
    spawn_blocking(move || {
        let target = supervisor.upload_target(library_id.as_deref())?;
        let key = target.key();
        let generation = bump_upload_generation(&cancel, &key);
        let cancel_check = cancel.clone();
        let library_label = target.library_id.clone();
        upload::upload_prepare_for_library_blocking(
            &target.runtime_dir,
            library_label.as_deref(),
            &paths,
            placement,
            |progress| {
                let _ = app.emit("import-upload-progress", progress);
            },
            move || upload_is_cancelled(&cancel_check, &key, generation),
        )
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("prepare import upload", error)))
}

#[tauri::command]
async fn import_upload_prepare(
    app: tauri::AppHandle,
    paths: Vec<String>,
    target_placement: Option<Value>,
    library_id: Option<String>,
    state: State<'_, CoreState>,
) -> Result<upload::ImportUploadResult, ApiError> {
    import_upload_prepare_impl(app, state.inner(), paths, target_placement, library_id).await
}

async fn import_upload_abort_impl(
    state: &CoreState,
    library_id: Option<String>,
) -> Result<(), ApiError> {
    let supervisor = state.supervisor.clone();
    let cancel = state.upload_cancel.clone();
    spawn_blocking(move || {
        match library_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(spec) => {
                let target = supervisor.upload_target(Some(spec))?;
                bump_upload_generation(&cancel, &target.key());
            }
            None => match supervisor.upload_target(None) {
                Ok(target) => {
                    bump_upload_generation(&cancel, &target.key());
                }
                Err(_) => invalidate_all_uploads(&cancel),
            },
        }
        Ok(())
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("abort import upload", error)))
}

#[tauri::command]
async fn import_upload_abort(
    library_id: Option<String>,
    state: State<'_, CoreState>,
) -> Result<(), ApiError> {
    import_upload_abort_impl(state.inner(), library_id).await
}

async fn import_upload_cancel_impl(
    state: &CoreState,
    upload_id: String,
    library_id: Option<String>,
) -> Result<(), ApiError> {
    let supervisor = state.supervisor.clone();
    spawn_blocking(move || {
        let target = supervisor.upload_target(library_id.as_deref())?;
        upload::upload_cancel_blocking(&target.runtime_dir, &upload_id)
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("cancel import upload", error)))
}

#[tauri::command]
async fn import_upload_cancel(
    upload_id: String,
    library_id: Option<String>,
    state: State<'_, CoreState>,
) -> Result<(), ApiError> {
    import_upload_cancel_impl(state.inner(), upload_id, library_id).await
}

fn selected_mcp_config_target(
    state: &State<'_, CoreState>,
    config_path: &str,
) -> Result<PathBuf, ApiError> {
    let path = PathBuf::from(config_path.trim());
    let targets = state
        .mcp_config_targets
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if !targets.contains(&path) {
        return Err(invalid_request(
            "config_not_selected",
            "config_path",
            "请先通过文件选择器选择要修改的 MCP 配置文件。",
        ));
    }
    Ok(path)
}

#[tauri::command]
async fn mcp_config_preview(
    config_path: String,
    entry: Value,
    server_key: Option<String>,
    state: State<'_, CoreState>,
) -> Result<mcp::McpConfigPreviewResult, ApiError> {
    let path = selected_mcp_config_target(&state, &config_path)?;
    spawn_blocking(move || mcp::preview_mcp_config_at(&path, &entry, server_key.as_deref()))
        .await
        .unwrap_or_else(|error| Err(worker_error("preview MCP config", error)))
}

#[tauri::command]
async fn mcp_config_install(
    config_path: String,
    entry: Value,
    server_key: Option<String>,
    state: State<'_, CoreState>,
) -> Result<mcp::McpConfigInstallResult, ApiError> {
    let path = selected_mcp_config_target(&state, &config_path)?;
    let result = spawn_blocking(move || {
        let timestamp = timeutil::now_unix_seconds();
        mcp::install_mcp_config_at(&path, &entry, timestamp, server_key.as_deref())
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("install MCP config", error)))?;
    let mut targets = state
        .mcp_config_targets
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    targets.remove(&PathBuf::from(config_path.trim()));
    Ok(result)
}

async fn mcp_http_start_impl(
    state: &CoreState,
    principal_id: String,
    display_name: Option<String>,
    client_name: Option<String>,
    workspace_id: Option<String>,
) -> Result<mcp_http::McpHttpEndpoint, ApiError> {
    let workspace_id = workspace_id
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let manager = state.mcp_http.clone();
    let supervisor = state.supervisor.clone();
    let hub_dir = state.hub_dir.clone();
    spawn_blocking(move || {
        let current_exe = std::env::current_exe().ok();
        let env_override = std::env::var_os("SHIORI_MCP_BIN")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let (binary, _, _) =
            mcp::resolve_mcp_binary(current_exe.as_deref(), env_override.as_deref());
        match workspace_id {
            Some(workspace_id) => {
                let hub = shiori_hub::Hub::new(hub_dir.as_path());
                hub.workspace_get(&workspace_id)
                    .map_err(hub::hub_error_to_api)?;
                let effective_hub_dir = hub.hub_dir.clone();
                mcp_http::start_workspace(
                    &manager,
                    &binary,
                    &workspace_id,
                    &effective_hub_dir,
                    &principal_id,
                    display_name.as_deref(),
                    client_name.as_deref(),
                )
            }
            None => {
                let runtime = supervisor.resolve_request_runtime(None)?;
                mcp_http::start(
                    &manager,
                    &binary,
                    &runtime,
                    &principal_id,
                    display_name.as_deref(),
                    client_name.as_deref(),
                )
            }
        }
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("start MCP HTTP service", error)))
}

#[tauri::command]
async fn mcp_http_start(
    principal_id: String,
    display_name: Option<String>,
    client_name: Option<String>,
    workspace_id: Option<String>,
    state: State<'_, CoreState>,
) -> Result<mcp_http::McpHttpEndpoint, ApiError> {
    mcp_http_start_impl(
        state.inner(),
        principal_id,
        display_name,
        client_name,
        workspace_id,
    )
    .await
}

async fn mcp_http_status_impl(
    state: &CoreState,
    principal_id: String,
    workspace_id: Option<String>,
) -> Result<Option<mcp_http::McpHttpEndpoint>, ApiError> {
    let manager = state.mcp_http.clone();
    spawn_blocking(move || mcp_http::status_for(&manager, workspace_id.as_deref(), &principal_id))
        .await
        .unwrap_or_else(|error| Err(worker_error("read MCP HTTP status", error)))
}

#[tauri::command]
async fn mcp_http_status(
    principal_id: String,
    workspace_id: Option<String>,
    state: State<'_, CoreState>,
) -> Result<Option<mcp_http::McpHttpEndpoint>, ApiError> {
    mcp_http_status_impl(state.inner(), principal_id, workspace_id).await
}

async fn mcp_http_stop_impl(
    state: &CoreState,
    principal_id: String,
    workspace_id: Option<String>,
) -> Result<(), ApiError> {
    let manager = state.mcp_http.clone();
    spawn_blocking(move || mcp_http::stop_for(&manager, workspace_id.as_deref(), &principal_id))
        .await
        .unwrap_or_else(|error| Err(worker_error("stop MCP HTTP service", error)))
}

#[tauri::command]
async fn mcp_http_stop(
    principal_id: String,
    workspace_id: Option<String>,
    state: State<'_, CoreState>,
) -> Result<(), ApiError> {
    mcp_http_stop_impl(state.inner(), principal_id, workspace_id).await
}

async fn mcp_http_stop_principal_impl(
    state: &CoreState,
    principal_id: String,
) -> Result<(), ApiError> {
    let manager = state.mcp_http.clone();
    spawn_blocking(move || {
        manager.stop_principal(&principal_id);
        Ok(())
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("stop MCP HTTP service", error)))
}

#[tauri::command]
async fn mcp_http_stop_principal(
    principal_id: String,
    state: State<'_, CoreState>,
) -> Result<(), ApiError> {
    mcp_http_stop_principal_impl(state.inner(), principal_id).await
}

async fn mcp_http_stop_workspace_impl(
    state: &CoreState,
    workspace_id: String,
) -> Result<(), ApiError> {
    let manager = state.mcp_http.clone();
    spawn_blocking(move || {
        manager.stop_workspace(&workspace_id);
        Ok(())
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("stop MCP HTTP service", error)))
}

#[tauri::command]
async fn mcp_http_stop_workspace(
    workspace_id: String,
    state: State<'_, CoreState>,
) -> Result<(), ApiError> {
    mcp_http_stop_workspace_impl(state.inner(), workspace_id).await
}

async fn mcp_http_list_impl(state: &CoreState) -> Result<Vec<mcp_http::McpHttpEndpoint>, ApiError> {
    let manager = state.mcp_http.clone();
    spawn_blocking(move || {
        let mut endpoints = manager.list();
        for endpoint in &mut endpoints {
            // `token` is returned only by start/status commands; list is a
            // diagnostic overview and never needs to repeat secrets.
            endpoint.token.clear();
        }
        Ok(endpoints)
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("list MCP HTTP services", error)))
}

#[tauri::command]
async fn mcp_http_list(
    state: State<'_, CoreState>,
) -> Result<Vec<mcp_http::McpHttpEndpoint>, ApiError> {
    mcp_http_list_impl(state.inner()).await
}

// A poisoned lock only means a previous holder panicked after its last use;
// the value inside is still complete, so it is recovered instead of panicking
// in the window process.
pub(crate) fn write_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}
pub(crate) fn read_copy<T: Clone>(lock: &RwLock<T>) -> T {
    lock.read().unwrap_or_else(PoisonError::into_inner).clone()
}
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .setup(|app| {
            let config_dir = resolve_app_config_dir(app.handle());
            let store = PreferencesStore::new(config_dir.join("settings.json"));
            let hub_dir = shiori_hub::state::default_hub_dir();
            app.manage(CoreState::new(store, config_dir, hub_dir));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            core_connect,
            core_disconnect,
            core_start,
            core_stop,
            core_restart,
            core_list,
            core_status,
            core_request,
            core_events,
            desktop_pick_directory,
            desktop_pick_files,
            desktop_pick_file,
            desktop_pick_mcp_config,
            desktop_save_text_file,
            desktop_preferences_get,
            desktop_preferences_save,
            desktop_info,
            library_open,
            library_create,
            import_upload_prepare,
            import_upload_abort,
            import_upload_cancel,
            mcp_config_preview,
            mcp_config_install,
            mcp_http_start,
            mcp_http_status,
            mcp_http_stop,
            mcp_http_stop_principal,
            mcp_http_stop_workspace,
            mcp_http_list,
            hub::hub_libraries,
            hub::hub_library_list,
            hub::hub_library_register,
            hub::hub_library_probe,
            hub::hub_library_remove,
            hub::hub_search,
            hub::workspace_list,
            hub::workspace_get,
            hub::workspace_create,
            hub::workspace_update,
            hub::workspace_delete,
            hub::workspace_status,
            hub::workspace_search
        ])
        .build(tauri::generate_context!())
        .expect("error while building Shiori");
    app.run(|app_handle, event| {
        if (matches!(event, tauri::RunEvent::Exit)
            || matches!(event, tauri::RunEvent::ExitRequested { .. }))
            && let Some(state) = app_handle.try_state::<CoreState>()
        {
            state.mcp_http.stop_all();
        }
    });
}
#[cfg(test)]
mod tests {
    use super::core::endpoints_present;
    use super::core::launch_core_with_binary;
    use super::core::paths::check_paths;
    use super::core::paths::core_binary_name;
    use super::core::paths::locate_core_binary;
    use super::core::paths::parse_absolute_dir;
    use super::core::paths::parse_optional_absolute_dir;
    use super::core::paths::paths_overlap;
    use super::core::paths::same_path;
    use super::core::probe_optional;
    use super::core::restart_core_blocking;
    use super::core::restart_core_with_binary;
    use super::core::start_core_blocking;
    use super::core::stop_core_blocking;
    use super::*;
    use shiori_api::ApiClient;
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let unique = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "shiori-desktop-test-{}-{label}-{unique}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn detail<'a>(error: &'a ApiError, key: &str) -> Option<&'a str> {
        error.details.get(key).and_then(Value::as_str)
    }

    #[test]
    fn lifecycle_arguments_require_non_empty_absolute_paths() {
        let err = parse_absolute_dir("   ", "library_dir").unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidRequest);
        assert_eq!(detail(&err, "reason"), Some("missing_field"));
        assert_eq!(detail(&err, "field"), Some("library_dir"));

        let err = parse_absolute_dir("relative/library", "library_dir").unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("not_absolute"));
        assert_eq!(detail(&err, "field"), Some("library_dir"));

        let absolute = std::env::temp_dir().to_string_lossy().into_owned();
        assert!(parse_absolute_dir(&absolute, "library_dir").is_ok());

        let omitted = parse_optional_absolute_dir(Some("  "), "runtime_dir").unwrap();
        assert!(omitted.is_none());
        let err = parse_optional_absolute_dir(Some("relative/runtime"), "runtime_dir").unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("not_absolute"));
        assert_eq!(detail(&err, "field"), Some("runtime_dir"));
    }

    #[test]
    fn runtime_and_library_paths_must_not_overlap() {
        let base = TempDir::new("overlap");
        let library = base.path().join("library");
        let nested_runtime = library.join("runtime");
        let sibling_runtime = base.path().join("runtime");
        assert!(paths_overlap(&library, &nested_runtime).unwrap());
        assert!(paths_overlap(&library, &library).unwrap());
        assert!(!paths_overlap(&library, &sibling_runtime).unwrap());
        let err = check_paths(&library, &nested_runtime).unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("paths_overlap"));
        assert_eq!(detail(&err, "field"), Some("runtime_dir"));
    }

    #[test]
    fn core_binary_is_located_next_to_desktop_or_validated_override() {
        let dir = TempDir::new("binary");
        let exe = dir.path().join(if cfg!(windows) {
            "shiori-desktop.exe"
        } else {
            "shiori-desktop"
        });
        let sibling = dir.path().join(core_binary_name());
        fs::write(&sibling, b"").unwrap();
        assert_eq!(
            locate_core_binary(Some(&exe), None, false).unwrap(),
            sibling
        );

        let override_file = dir.path().join(core_binary_name());
        assert_eq!(
            locate_core_binary(Some(&exe), Some(&override_file), true).unwrap(),
            override_file
        );

        let bad_name = dir.path().join("not-shiori-core");
        fs::write(&bad_name, b"").unwrap();
        let err = locate_core_binary(Some(&exe), Some(&bad_name), true).unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("binary_not_found"));
        assert_eq!(detail(&err, "source"), Some("SHIORI_CORE_BIN"));
        // Release builds ignore the development override.
        assert_eq!(
            locate_core_binary(Some(&exe), Some(&bad_name), false).unwrap(),
            sibling
        );

        let empty = TempDir::new("no-binary");
        let missing_exe = empty.path().join("shiori-desktop");
        let err = locate_core_binary(Some(&missing_exe), None, false).unwrap_err();
        assert_eq!(err.code, ErrorCode::Internal);
        assert_eq!(detail(&err, "reason"), Some("binary_not_found"));
    }

    #[test]
    fn probe_optional_reports_no_core_for_an_empty_runtime_dir() {
        let dir = TempDir::new("empty-runtime");
        assert!(probe_optional(dir.path()).unwrap().is_none());
    }

    #[test]
    fn start_validates_arguments_before_spawning_core() {
        let base = TempDir::new("start-validation");
        let state = RwLock::new(None);

        let err = start_core_blocking("", None, &state).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidRequest);
        assert_eq!(detail(&err, "reason"), Some("missing_field"));
        assert_eq!(detail(&err, "field"), Some("library_dir"));

        let err = start_core_blocking("relative/library", None, &state).unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("not_absolute"));
        assert_eq!(detail(&err, "field"), Some("library_dir"));

        let library = base.path().join("library");
        fs::create_dir_all(&library).unwrap();
        let runtime = library.join("runtime");
        let err = start_core_blocking(
            &library.to_string_lossy(),
            Some(&runtime.to_string_lossy()),
            &state,
        )
        .unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("paths_overlap"));

        let err = start_core_blocking(&library.to_string_lossy(), Some("relative/runtime"), &state)
            .unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("not_absolute"));
        assert_eq!(detail(&err, "field"), Some("runtime_dir"));
    }

    #[test]
    fn stop_requires_a_connected_runtime() {
        let state = RwLock::new(None);
        let err = stop_core_blocking(&state).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unauthenticated);
        assert_eq!(detail(&err, "reason"), Some("not_connected"));
    }

    #[test]
    fn restart_without_running_core_requires_library_dir() {
        let base = TempDir::new("restart-validation");
        let runtime = base.path().join("runtime");
        fs::create_dir_all(&runtime).unwrap();
        let state = RwLock::new(None);
        let err =
            restart_core_blocking(None, Some(&runtime.to_string_lossy()), &state).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidRequest);
        assert_eq!(detail(&err, "reason"), Some("missing_field"));
        assert_eq!(detail(&err, "field"), Some("library_dir"));

        let err = restart_core_blocking(
            Some("relative/library"),
            Some(&runtime.to_string_lossy()),
            &state,
        )
        .unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("not_absolute"));
    }

    fn workspace_core_binary() -> Option<PathBuf> {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let candidate = manifest
            .ancestors()
            .nth(3)?
            .join("target")
            .join("debug")
            .join(core_binary_name());
        candidate.is_file().then_some(candidate)
    }

    fn workspace_mcp_binary() -> Option<PathBuf> {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let candidate = manifest
            .ancestors()
            .nth(3)?
            .join("target")
            .join("debug")
            .join(mcp::mcp_binary_name());
        candidate.is_file().then_some(candidate)
    }

    #[test]
    fn lifecycle_roundtrip_with_real_core_binary_when_available() {
        let Some(binary) = workspace_core_binary() else {
            eprintln!("skipping lifecycle roundtrip: target/debug/shiori-core is not built");
            return;
        };
        let base = TempDir::new("roundtrip");
        let library = base.path().join("library");
        let runtime = base.path().join("runtime");
        let state = RwLock::new(None);

        struct StopGuard<'a>(&'a RwLock<Option<PathBuf>>);
        impl Drop for StopGuard<'_> {
            fn drop(&mut self) {
                if read_copy(self.0).is_some() {
                    let _ = stop_core_blocking(self.0);
                }
            }
        }

        let started =
            launch_core_with_binary(&library, &runtime, &state, &binary).expect("start Core");
        let _guard = StopGuard(&state);
        assert!(!started.server.server.library_id.is_empty());
        assert!(read_copy(&state).is_some());
        assert!(endpoints_present(&runtime));

        let err = start_core_blocking(
            &library.to_string_lossy(),
            Some(&runtime.to_string_lossy()),
            &state,
        )
        .expect_err("second start must conflict");
        assert_eq!(err.code, ErrorCode::Conflict);
        assert_eq!(detail(&err, "reason"), Some("already_running"));
        assert!(!detail(&err, "library_path").unwrap_or("").is_empty());

        let restarted = restart_core_with_binary(
            Some(&library.to_string_lossy()),
            Some(&runtime.to_string_lossy()),
            &state,
            Some(&binary),
        )
        .expect("restart Core");
        assert!(!restarted.server.server.library_id.is_empty());
        assert!(endpoints_present(&runtime));

        let stopped = stop_core_blocking(&state).expect("stop Core");
        assert!(stopped.stopped);
        assert!(!stopped.already_stopped);
        assert!(read_copy(&state).is_none());
        assert!(!endpoints_present(&runtime));
        drop(_guard);
        std::thread::sleep(Duration::from_millis(100));
    }

    #[test]
    fn upload_prepare_and_cancel_roundtrip_with_real_core_binary_when_available() {
        let Some(binary) = workspace_core_binary() else {
            eprintln!("skipping upload roundtrip: target/debug/shiori-core is not built");
            return;
        };
        let base = TempDir::new("upload-roundtrip");
        let library = base.path().join("library");
        let runtime = base.path().join("runtime");
        let state = RwLock::new(None);

        struct StopGuard<'a>(&'a RwLock<Option<PathBuf>>);
        impl Drop for StopGuard<'_> {
            fn drop(&mut self) {
                if read_copy(self.0).is_some() {
                    let _ = stop_core_blocking(self.0);
                }
            }
        }

        let _started =
            launch_core_with_binary(&library, &runtime, &state, &binary).expect("start Core");
        let _guard = StopGuard(&state);

        let file = base.path().join("sprite.png");
        let contents = b"\x89PNG\r\n\x1a\nsynthetic-upload-bytes";
        fs::write(&file, contents).unwrap();
        let folder = base.path().join("folder");
        fs::create_dir_all(folder.join("nested")).unwrap();
        fs::write(folder.join("nested").join("second.PNG"), b"second").unwrap();
        fs::write(folder.join("ignored.bin"), b"ignored").unwrap();

        let placement =
            upload::parse_upload_placement(Some(&serde_json::json!({"path": "/heroes"}))).unwrap();
        let mut stages = Vec::new();
        let result = upload::upload_prepare_blocking(
            &runtime,
            &[
                file.to_string_lossy().into_owned(),
                folder.to_string_lossy().into_owned(),
            ],
            placement,
            |progress| stages.push(progress.stage),
            || false,
        )
        .expect("upload prepare");
        assert_eq!(result.batches.len(), 1);
        let batch = &result.batches[0];
        assert!(!batch.upload_id.is_empty());
        assert!(!batch.expires_at.is_empty());
        assert_eq!(batch.files.len(), 2);
        assert_eq!(batch.files[0].path, "0001-second.PNG");
        assert_eq!(batch.files[0].name, "second.PNG");
        assert_eq!(batch.files[0].size_bytes, 6);
        assert_eq!(batch.files[1].path, "0002-sprite.png");
        assert_eq!(batch.files[1].name, "sprite.png");
        assert_eq!(batch.files[1].size_bytes, contents.len() as u64);
        assert!(stages.contains(&"creating"));
        assert!(stages.contains(&"uploading"));
        assert!(stages.contains(&"sealing"));

        let mut client = ApiClient::connect_admin(&runtime).expect("connect admin");
        let listed = client
            .admin_upload_session_list(&shiori_api::ListUploadSessionsParams::default())
            .expect("list uploads");
        let session = listed
            .sessions
            .iter()
            .find(|session| session.upload_id == batch.upload_id)
            .expect("sealed session listed");
        assert_eq!(session.status, shiori_api::UploadSessionStatus::Sealed);
        assert_eq!(session.session_id, None);
        assert_eq!(session.target_placement.path, "/heroes");

        upload::upload_cancel_blocking(&runtime, &batch.upload_id).expect("cancel upload");
        upload::upload_cancel_blocking(&runtime, &batch.upload_id).expect("cancel idempotent");
        upload::upload_cancel_blocking(&runtime, "missing-upload").expect("not_found ignored");
        let listed = client
            .admin_upload_session_list(&shiori_api::ListUploadSessionsParams::default())
            .expect("list uploads after cancel");
        let session = listed
            .sessions
            .iter()
            .find(|session| session.upload_id == batch.upload_id)
            .expect("cancelled session listed");
        assert_eq!(session.status, shiori_api::UploadSessionStatus::Cancelled);
    }

    #[test]
    fn upload_prepare_splits_many_files_into_batches_with_real_core_binary_when_available() {
        let Some(binary) = workspace_core_binary() else {
            eprintln!("skipping batched upload roundtrip: target/debug/shiori-core is not built");
            return;
        };
        let base = TempDir::new("upload-batches");
        let library = base.path().join("library");
        let runtime = base.path().join("runtime");
        let state = RwLock::new(None);

        struct StopGuard<'a>(&'a RwLock<Option<PathBuf>>);
        impl Drop for StopGuard<'_> {
            fn drop(&mut self) {
                if read_copy(self.0).is_some() {
                    let _ = stop_core_blocking(self.0);
                }
            }
        }

        let _started =
            launch_core_with_binary(&library, &runtime, &state, &binary).expect("start Core");
        let _guard = StopGuard(&state);

        let folder = base.path().join("sprites");
        fs::create_dir_all(&folder).unwrap();
        let mut paths = Vec::new();
        for index in 0..=shiori_api::MAX_UPLOAD_FILES_PER_SESSION {
            let path = folder.join(format!("{index:03}.png"));
            fs::write(&path, b"x").unwrap();
            paths.push(path.to_string_lossy().into_owned());
        }
        let result = upload::upload_prepare_blocking(
            &runtime,
            &paths,
            upload::parse_upload_placement(None).unwrap(),
            |_| {},
            || false,
        )
        .expect("batched upload prepare");
        assert_eq!(result.batches.len(), 3);
        assert_eq!(result.batches[0].files.len(), shiori_api::MAX_BATCH_ITEMS);
        assert_eq!(result.batches[1].files.len(), shiori_api::MAX_BATCH_ITEMS);
        assert_eq!(
            result.batches[2].files.len(),
            shiori_api::MAX_UPLOAD_FILES_PER_SESSION + 1 - shiori_api::MAX_BATCH_ITEMS * 2
        );
        assert_ne!(result.batches[0].upload_id, result.batches[1].upload_id);
        assert!(result.batches[0].files[0].path.starts_with("0001-"));
        assert!(result.batches[0].files[99].path.starts_with("0100-"));
        assert!(result.batches[1].files[0].path.starts_with("0101-"));

        let mut client = ApiClient::connect_admin(&runtime).expect("connect admin");
        let listed = client
            .admin_upload_session_list(&shiori_api::ListUploadSessionsParams::default())
            .expect("list uploads");
        for batch in &result.batches {
            let session = listed
                .sessions
                .iter()
                .find(|session| session.upload_id == batch.upload_id)
                .expect("batched session listed");
            assert_eq!(session.status, shiori_api::UploadSessionStatus::Sealed);
            assert_eq!(session.files.len(), batch.files.len());
            upload::upload_cancel_blocking(&runtime, &batch.upload_id).expect("cancel batch");
        }
    }

    #[test]
    fn managed_http_endpoint_starts_serves_and_stops_with_real_binaries_when_available() {
        let (Some(core_binary), Some(mcp_binary)) =
            (workspace_core_binary(), workspace_mcp_binary())
        else {
            eprintln!("skipping HTTP MCP roundtrip: debug Core/MCP binaries are not built");
            return;
        };
        let base = TempDir::new("mcp-http-roundtrip");
        let library = base.path().join("library");
        let runtime = base.path().join("runtime");
        let state = RwLock::new(None);

        struct StopGuard<'a>(&'a RwLock<Option<PathBuf>>);
        impl Drop for StopGuard<'_> {
            fn drop(&mut self) {
                if read_copy(self.0).is_some() {
                    let _ = stop_core_blocking(self.0);
                }
            }
        }

        let _started =
            launch_core_with_binary(&library, &runtime, &state, &core_binary).expect("start Core");
        let _guard = StopGuard(&state);
        let manager = mcp_http::McpHttpManager::new();
        let endpoint = mcp_http::start(
            &manager,
            &mcp_binary,
            &runtime,
            "agent-http-test",
            Some("HTTP 测试助手"),
            Some("dsh"),
        )
        .expect("start managed HTTP endpoint");
        assert!(endpoint.url.starts_with("http://127.0.0.1:"));
        assert!(endpoint.url.ends_with("/mcp"));
        assert!(endpoint.token.starts_with("shiori_"));
        let again = mcp_http::start(
            &manager,
            &mcp_binary,
            &runtime,
            "agent-http-test",
            Some("HTTP 测试助手"),
            Some("dsh"),
        )
        .expect("idempotent start");
        assert_eq!(again.url, endpoint.url);
        assert_eq!(again.pid, endpoint.pid);
        let status = mcp_http::status(&manager, "agent-http-test")
            .expect("status")
            .expect("running");
        assert_eq!(status.url, endpoint.url);

        let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"desktop-test","version":"1.0.0"}}}"#;
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            endpoint.listen,
            endpoint.token,
            body.len(),
            body
        );
        use std::io::Write as _;
        let mut stream = std::net::TcpStream::connect(&endpoint.listen).expect("connect HTTP MCP");
        stream.write_all(request.as_bytes()).expect("write request");
        let mut response = String::new();
        use std::io::Read as _;
        stream.read_to_string(&mut response).expect("read response");
        assert!(response.starts_with("HTTP/1.1 200"));
        assert!(response.contains("shiori-mcp"));
        assert!(!response.contains(&endpoint.token));

        mcp_http::stop(&manager, "agent-http-test").expect("stop");
        assert!(
            mcp_http::status(&manager, "agent-http-test")
                .expect("status after stop")
                .is_none()
        );
    }

    fn desktop_test_state(base: &TempDir, core_binary: Option<PathBuf>) -> CoreState {
        let config = base.path().join("config");
        let hub = base.path().join("hub");
        CoreState::new_with_binary(
            PreferencesStore::new(config.join("settings.json")),
            config,
            hub,
            core_binary,
        )
    }

    struct CoreCleanup(CoreState);

    impl Drop for CoreCleanup {
        fn drop(&mut self) {
            if let Ok(list) = self.0.supervisor.list() {
                for core in list.cores {
                    if core.online {
                        let _ = self.0.supervisor.stop(None, Some(&core.runtime_dir));
                    }
                }
            }
        }
    }

    #[test]
    fn multi_core_supervisor_routes_lifecycle_and_requests_with_real_core_binary_when_available() {
        tauri::async_runtime::block_on(async {
            let Some(binary) = workspace_core_binary() else {
                eprintln!("skipping multi-Core lifecycle: target/debug/shiori-core is not built");
                return;
            };
            let base = TempDir::new("multi-core");
            let state = desktop_test_state(&base, Some(binary));
            let _cleanup = CoreCleanup(state.clone());
            let lib_a = base.path().join("lib-a");
            let lib_b = base.path().join("lib-b");
            let rt_a = base.path().join("rt-a");
            let rt_b = base.path().join("rt-b");

            let started_a = core_start_impl(
                &state,
                Some(lib_a.to_string_lossy().into_owned()),
                Some(rt_a.to_string_lossy().into_owned()),
                None,
            )
            .await
            .expect("start Core A");
            let id_a = started_a.server.server.library_id.clone();
            assert!(!id_a.is_empty());
            let started_b = core_start_impl(
                &state,
                Some(lib_b.to_string_lossy().into_owned()),
                Some(rt_b.to_string_lossy().into_owned()),
                None,
            )
            .await
            .expect("start Core B");
            let id_b = started_b.server.server.library_id.clone();
            assert_ne!(id_a, id_b);

            let listed = core_list_impl(&state).await.expect("list Cores");
            assert_eq!(listed.cores.len(), 2);
            let status_a = listed
                .cores
                .iter()
                .find(|core| core.library_id.as_deref() == Some(id_a.as_str()))
                .expect("Core A listed");
            let status_b = listed
                .cores
                .iter()
                .find(|core| core.library_id.as_deref() == Some(id_b.as_str()))
                .expect("Core B listed");
            assert!(status_a.online && status_a.owned && !status_a.active);
            assert!(status_b.online && status_b.owned && status_b.active);
            assert!(status_a.schema_version.is_some());

            let active = core_status_impl(&state, None, None)
                .await
                .expect("active status");
            assert_eq!(active.library_id.as_deref(), Some(id_b.as_str()));
            let explicit_a = core_status_impl(&state, Some(id_a.clone()), None)
                .await
                .expect("status A");
            assert!(explicit_a.online && explicit_a.owned && !explicit_a.active);

            let info_a = core_request_impl(
                &state,
                "server.info".to_string(),
                json!({}),
                None,
                Some(id_a.clone()),
            )
            .await
            .expect("scoped request A");
            assert_eq!(info_a["library_id"], json!(id_a));
            let info_b = core_request_impl(
                &state,
                "server.info".to_string(),
                json!({}),
                None,
                Some(id_b.clone()),
            )
            .await
            .expect("scoped request B");
            assert_eq!(info_b["library_id"], json!(id_b));
            let info_active =
                core_request_impl(&state, "server.info".to_string(), json!({}), None, None)
                    .await
                    .expect("active request");
            assert_eq!(info_active["library_id"], json!(id_b));
            let unknown = core_request_impl(
                &state,
                "server.info".to_string(),
                json!({}),
                None,
                Some("missing-library".to_string()),
            )
            .await
            .expect_err("unknown library");
            assert_eq!(unknown.code, ErrorCode::NotFound);
            assert_eq!(detail(&unknown, "reason"), Some("library_not_found"));

            let upload_target_a = state
                .supervisor
                .upload_target(Some(&id_a))
                .expect("upload target A");
            assert_eq!(upload_target_a.library_id.as_deref(), Some(id_a.as_str()));
            assert!(same_path(&upload_target_a.runtime_dir, &rt_a));
            let upload_active = state.supervisor.upload_target(None).expect("upload target");
            assert_eq!(upload_active.library_id.as_deref(), Some(id_b.as_str()));
            assert!(same_path(&upload_active.runtime_dir, &rt_b));

            let stopped_a = core_stop_impl(&state, Some(id_a.clone()), None)
                .await
                .expect("stop A");
            assert!(stopped_a.stopped && !stopped_a.already_stopped);
            let after_stop_a = core_status_impl(&state, Some(id_a.clone()), None)
                .await
                .expect("status A after stop");
            assert!(!after_stop_a.online);
            let after_stop_b = core_status_impl(&state, Some(id_b.clone()), None)
                .await
                .expect("status B still online");
            assert!(after_stop_b.online);

            let restarted_b = core_restart_impl(&state, None, None, Some(id_b.clone()))
                .await
                .expect("restart B by library id");
            assert_eq!(restarted_b.server.server.library_id, id_b);
            let after_restart_a = core_status_impl(&state, Some(id_a.clone()), None)
                .await
                .expect("A still offline");
            assert!(!after_restart_a.online);

            core_stop_impl(&state, Some(id_b.clone()), None)
                .await
                .expect("stop B");
            let not_connected = core_status_impl(&state, None, None)
                .await
                .expect_err("no active runtime");
            assert_eq!(detail(&not_connected, "reason"), Some("not_connected"));
        });
    }

    #[test]
    fn supervisor_adopts_externally_started_core_with_real_binary_when_available() {
        tauri::async_runtime::block_on(async {
            let Some(binary) = workspace_core_binary() else {
                eprintln!("skipping supervisor adoption: target/debug/shiori-core is not built");
                return;
            };
            let base = TempDir::new("adopt-core");
            let state = desktop_test_state(&base, Some(binary.clone()));
            let _cleanup = CoreCleanup(state.clone());
            let library = base.path().join("library");
            let runtime = base.path().join("runtime");
            let started = super::core::launch_core_at(&library, &runtime, Some(&binary))
                .expect("external launch");
            let library_id = started.server.server.library_id.clone();

            let connected = core_connect_impl(&state, Some(runtime.to_string_lossy().into_owned()))
                .await
                .expect("connect to external Core");
            assert_eq!(connected.library_id.as_deref(), Some(library_id.as_str()));
            let adopted = core_status_impl(&state, None, None)
                .await
                .expect("adopted status");
            assert!(adopted.online);
            assert!(!adopted.owned);
            assert!(adopted.active);
            assert_eq!(adopted.library_id.as_deref(), Some(library_id.as_str()));

            let started_again = core_start_impl(
                &state,
                Some(library.to_string_lossy().into_owned()),
                Some(runtime.to_string_lossy().into_owned()),
                None,
            )
            .await
            .expect("start adopts running Core");
            assert_eq!(started_again.server.server.library_id, library_id);
            let started_by_runtime = core_start_impl(
                &state,
                None,
                Some(runtime.to_string_lossy().into_owned()),
                None,
            )
            .await
            .expect("start by runtime adopts running Core");
            assert_eq!(started_by_runtime.server.server.library_id, library_id);
            let still_unowned = core_status_impl(&state, Some(library_id.clone()), None)
                .await
                .expect("status after adopt");
            assert!(still_unowned.online);
            assert!(!still_unowned.owned);
            assert_eq!(still_unowned.pid, started.server.server.pid);

            let wrong = core_stop_impl(&state, Some("wrong-library".to_string()), None)
                .await
                .expect_err("unknown library stop");
            assert_eq!(detail(&wrong, "reason"), Some("library_not_found"));
            assert!(probe_optional(&runtime).expect("probe").is_some());

            core_stop_impl(&state, Some(library_id.clone()), None)
                .await
                .expect("explicit stop");
            assert!(
                probe_optional(&runtime)
                    .expect("probe after stop")
                    .is_none()
            );
        });
    }

    #[test]
    fn library_registration_allocates_runtime_and_workspace_search_with_real_core_when_available() {
        tauri::async_runtime::block_on(async {
            let Some(binary) = workspace_core_binary() else {
                eprintln!("skipping library registration: target/debug/shiori-core is not built");
                return;
            };
            let base = TempDir::new("register-workspace");
            let state = desktop_test_state(&base, Some(binary));
            let _cleanup = CoreCleanup(state.clone());
            let hub_dir = state.hub_dir().clone();
            let alpha_dir = base.path().join("libs/alpha");
            let beta_dir = base.path().join("libs/beta");
            assert_eq!(
                shiori_hub::Hub::new(hub_dir.as_path()).tenant_id(),
                "default"
            );

            let alpha = hub::library_register_at(
                state.supervisor(),
                state.hub_dir(),
                hub::RegisterLibraryParams {
                    alias: "alpha".to_string(),
                    library_dir: alpha_dir.to_string_lossy().into_owned(),
                    name: Some("Alpha".to_string()),
                    weight: Some(1.5),
                    create: Some(true),
                },
            )
            .expect("register alpha");
            let beta = hub::library_register_at(
                state.supervisor(),
                state.hub_dir(),
                hub::RegisterLibraryParams {
                    alias: "beta".to_string(),
                    library_dir: beta_dir.to_string_lossy().into_owned(),
                    name: Some("Beta".to_string()),
                    weight: None,
                    create: Some(true),
                },
            )
            .expect("register beta");
            assert_eq!(alpha.library.tenant_id, "default");
            assert_eq!(alpha.library.alias, "alpha");
            assert!(alpha.core.online && alpha.core.owned);
            assert!(beta.core.online && beta.core.owned);
            let alpha_runtime = PathBuf::from(&alpha.library.runtime_dir);
            let beta_runtime = PathBuf::from(&beta.library.runtime_dir);
            assert!(!same_path(&alpha_runtime, &beta_runtime));
            let runtime_root = base.path().join("config/runtimes");
            assert!(alpha_runtime.starts_with(&runtime_root));
            assert!(beta_runtime.starts_with(&runtime_root));
            assert!(!super::core::paths::paths_overlap(&alpha_dir, &alpha_runtime).unwrap());
            assert!(!super::core::paths::paths_overlap(&beta_dir, &beta_runtime).unwrap());
            let alpha_id = alpha.library.library_id.clone();
            let beta_id = beta.library.library_id.clone();
            assert_ne!(alpha_id, beta_id);

            let duplicate = hub::library_register_at(
                state.supervisor(),
                state.hub_dir(),
                hub::RegisterLibraryParams {
                    alias: "alpha".to_string(),
                    library_dir: base
                        .path()
                        .join("libs/gamma")
                        .to_string_lossy()
                        .into_owned(),
                    name: None,
                    weight: None,
                    create: Some(true),
                },
            )
            .expect_err("duplicate alias");
            assert_eq!(duplicate.code, ErrorCode::Conflict);
            assert_eq!(detail(&duplicate, "reason"), Some("alias_exists"));

            let probes =
                hub::library_probe_at(state.hub_dir(), Some("alpha")).expect("probe alpha");
            assert_eq!(probes.libraries.len(), 1);
            assert!(probes.libraries[0].online);
            assert_eq!(probes.libraries[0].matches_registration, Some(true));

            let workspace = hub::workspace_create_at(
                state.hub_dir(),
                shiori_hub::WorkspaceCreateParams {
                    id: "ws-console".to_string(),
                    name: Some("Console".to_string()),
                    libraries: vec!["alpha".to_string(), "beta".to_string()],
                    default_library: Some("beta".to_string()),
                },
            )
            .expect("create workspace");
            assert_eq!(workspace.workspace.default_library, "beta");

            let status =
                hub::workspace_status_at(state.hub_dir(), state.supervisor(), "ws-console")
                    .expect("workspace status");
            assert_eq!(status.libraries.len(), 2);
            let alpha_status = status
                .libraries
                .iter()
                .find(|library| library.status.alias == "alpha")
                .expect("alpha status");
            let beta_status = status
                .libraries
                .iter()
                .find(|library| library.status.alias == "beta")
                .expect("beta status");
            assert!(alpha_status.status.online);
            assert!(alpha_status.core_online && alpha_status.core_owned);
            assert!(!alpha_status.core_active);
            assert_eq!(
                alpha_status.status.schema_version,
                Some(shiori_api::LATEST_LIBRARY_SCHEMA_VERSION)
            );
            assert!(beta_status.status.online && beta_status.status.default);
            assert!(beta_status.core_owned && beta_status.core_active);
            assert!(beta_status.core_pid.is_some());

            let overview = hub::hub_status_with_supervisor(state.hub_dir(), state.supervisor())
                .expect("hub overview");
            assert_eq!(overview.workspaces.len(), 1);
            assert_eq!(overview.libraries.len(), 2);
            assert!(
                overview
                    .libraries
                    .iter()
                    .all(|library| library.online && library.owned)
            );

            let search = hub::workspace_search_at(
                state.hub_dir(),
                "ws-console",
                Some("hero".to_string()),
                None,
                Some(5),
                None,
            )
            .expect("workspace search");
            assert_eq!(search.coverage.requested, 2);
            assert_eq!(search.coverage.online, 2);
            assert!(search.items.is_empty());
            let search_one = hub::workspace_search_at(
                state.hub_dir(),
                "ws-console",
                Some("hero".to_string()),
                Some(vec!["alpha".to_string()]),
                Some(5),
                None,
            )
            .expect("workspace search one library");
            assert_eq!(search_one.coverage.requested, 1);
            assert_eq!(search_one.coverage.online, 1);

            let target_alpha = state
                .supervisor
                .upload_target(Some("alpha"))
                .expect("upload target alpha");
            assert_eq!(target_alpha.library_id.as_deref(), Some(alpha_id.as_str()));
            assert!(same_path(&target_alpha.runtime_dir, &alpha_runtime));
            let target_active = state
                .supervisor
                .upload_target(None)
                .expect("upload target active");
            assert_eq!(target_active.library_id.as_deref(), Some(beta_id.as_str()));

            let sprite = base.path().join("sprite.png");
            fs::write(&sprite, b"\x89PNG\r\n\x1a\nsynthetic").unwrap();
            let mut progress = Vec::new();
            let prepared = upload::upload_prepare_for_library_blocking(
                &target_alpha.runtime_dir,
                target_alpha.library_id.as_deref(),
                &[sprite.to_string_lossy().into_owned()],
                upload::parse_upload_placement(None).unwrap(),
                |event| progress.push(event),
                || false,
            )
            .expect("targeted upload prepare");
            assert!(!prepared.batches.is_empty());
            assert!(!progress.is_empty());
            assert!(
                progress
                    .iter()
                    .all(|event| event.library_id.as_deref() == Some(alpha_id.as_str()))
            );
            assert!(progress.iter().any(|event| event.stage == "creating"));
            assert!(progress.iter().any(|event| event.stage == "uploading"));
            assert!(progress.iter().any(|event| event.stage == "sealing"));
            for batch in &prepared.batches {
                upload::upload_cancel_blocking(&target_alpha.runtime_dir, &batch.upload_id)
                    .expect("cancel upload");
            }

            let blocked = hub::library_remove_at(state.hub_dir(), "alpha").expect_err("referenced");
            assert_eq!(blocked.code, ErrorCode::Conflict);
            assert_eq!(detail(&blocked, "reason"), Some("workspace_reference"));
        });
    }

    #[test]
    fn upload_cancel_generations_are_isolated_per_library() {
        let generations: Mutex<HashMap<String, u64>> = Mutex::new(HashMap::new());
        let gen_a = bump_upload_generation(&generations, "lib-a");
        let gen_b = bump_upload_generation(&generations, "lib-b");
        assert!(!upload_is_cancelled(&generations, "lib-a", gen_a));
        assert!(!upload_is_cancelled(&generations, "lib-b", gen_b));
        let newer_b = bump_upload_generation(&generations, "lib-b");
        assert!(!upload_is_cancelled(&generations, "lib-a", gen_a));
        assert!(upload_is_cancelled(&generations, "lib-b", gen_b));
        assert!(!upload_is_cancelled(&generations, "lib-b", newer_b));
        invalidate_all_uploads(&generations);
        assert!(upload_is_cancelled(&generations, "lib-a", gen_a));
        assert!(upload_is_cancelled(&generations, "lib-b", newer_b));
    }

    #[test]
    fn core_lifecycle_does_not_stop_managed_mcp_and_agent_removal_stops_endpoint_when_binaries_available()
     {
        tauri::async_runtime::block_on(async {
            let (Some(core_binary), Some(mcp_binary)) =
                (workspace_core_binary(), workspace_mcp_binary())
            else {
                eprintln!(
                    "skipping MCP lifecycle interaction: debug Core/MCP binaries are not built"
                );
                return;
            };
            let base = TempDir::new("mcp-lifecycle");
            let state = desktop_test_state(&base, Some(core_binary));
            let _cleanup = CoreCleanup(state.clone());
            let lib_a = base.path().join("lib-a");
            let lib_b = base.path().join("lib-b");
            let rt_a = base.path().join("rt-a");
            let rt_b = base.path().join("rt-b");

            core_start_impl(
                &state,
                Some(lib_a.to_string_lossy().into_owned()),
                Some(rt_a.to_string_lossy().into_owned()),
                None,
            )
            .await
            .expect("start A");
            let manager = state.mcp_http.clone();
            let endpoint = mcp_http::start(
                &manager,
                &mcp_binary,
                &rt_a,
                "agent-stop",
                Some("Agent"),
                Some("dsh"),
            )
            .expect("start legacy MCP HTTP");
            assert!(endpoint.workspace_id.is_none());

            core_start_impl(
                &state,
                Some(lib_b.to_string_lossy().into_owned()),
                Some(rt_b.to_string_lossy().into_owned()),
                None,
            )
            .await
            .expect("start B");
            assert!(
                mcp_http_status_impl(&state, "agent-stop".to_string(), None)
                    .await
                    .expect("status after start B")
                    .is_some()
            );
            core_restart_impl(
                &state,
                Some(lib_b.to_string_lossy().into_owned()),
                Some(rt_b.to_string_lossy().into_owned()),
                None,
            )
            .await
            .expect("restart B");
            assert!(
                mcp_http_status_impl(&state, "agent-stop".to_string(), None)
                    .await
                    .expect("status after restart B")
                    .is_some()
            );
            core_stop_impl(&state, None, Some(rt_b.to_string_lossy().into_owned()))
                .await
                .expect("stop B");
            let still_running = mcp_http_status_impl(&state, "agent-stop".to_string(), None)
                .await
                .expect("status after stop B")
                .expect("endpoint stays alive");
            assert_eq!(still_running.pid, endpoint.pid);

            let mut prefs = Preferences::default();
            prefs.agents.push(preferences::AgentProfile {
                id: "agent-stop".to_string(),
                name: "Agent".to_string(),
                principal_id: "agent-stop".to_string(),
                client_preset: "dsh".to_string(),
                created_at: "2026-12-30T00:00:00Z".to_string(),
                transport: "http".to_string(),
                workspace_id: None,
            });
            desktop_preferences_save_impl(&state, prefs.clone())
                .await
                .expect("save preferences with agent");
            assert!(
                mcp_http_status_impl(&state, "agent-stop".to_string(), None)
                    .await
                    .expect("status after save")
                    .is_some()
            );
            desktop_preferences_save_impl(&state, Preferences::default())
                .await
                .expect("save preferences without agent");
            assert!(
                mcp_http_status_impl(&state, "agent-stop".to_string(), None)
                    .await
                    .expect("status after agent removal")
                    .is_none()
            );
        });
    }

    fn agent_profile(
        id: &str,
        principal_id: &str,
        workspace_id: Option<&str>,
    ) -> preferences::AgentProfile {
        preferences::AgentProfile {
            id: id.to_string(),
            name: id.to_string(),
            principal_id: principal_id.to_string(),
            client_preset: "generic".to_string(),
            created_at: "2026-12-30T00:00:00Z".to_string(),
            transport: "http".to_string(),
            workspace_id: workspace_id.map(str::to_string),
        }
    }

    #[test]
    fn agent_endpoint_stop_plan_tracks_removed_and_reassigned_agents() {
        let previous = vec![
            agent_profile("a", "principal-a", Some("ws-1")),
            agent_profile("b", "principal-b", Some("ws-1")),
            agent_profile("c", "principal-c", None),
        ];
        let next = vec![
            agent_profile("a", "principal-a", Some("ws-1")),
            agent_profile("b", "principal-b", Some("ws-2")),
        ];
        let stops = agent_endpoint_stops(&previous, &next);
        assert!(stops.contains(&EndpointStop::Endpoint(
            Some("ws-1".to_string()),
            "principal-b".to_string()
        )));
        assert!(stops.contains(&EndpointStop::Principal("principal-c".to_string())));
        assert!(!stops.contains(&EndpointStop::Principal("principal-a".to_string())));
        assert_eq!(stops.len(), 2);
        assert!(agent_endpoint_stops(&next, &next).is_empty());
    }

    fn mcp_http_supports_workspace(binary: &Path) -> bool {
        let hub_dir =
            std::env::temp_dir().join(format!("shiori-workspace-probe-{}", std::process::id()));
        std::process::Command::new(binary)
            .args(["http", "--workspace", "__probe__", "--hub-dir"])
            .arg(&hub_dir)
            .args(["--listen", "127.0.0.1:0"])
            .output()
            .map(|output| {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                !stdout.contains("unexpected argument") && !stderr.contains("unexpected argument")
            })
            .unwrap_or(false)
    }

    #[test]
    fn workspace_mcp_http_is_keyed_by_workspace_and_principal_when_supported() {
        tauri::async_runtime::block_on(async {
            let (Some(core_binary), Some(mcp_binary)) =
                (workspace_core_binary(), workspace_mcp_binary())
            else {
                eprintln!("skipping workspace MCP HTTP: debug Core/MCP binaries are not built");
                return;
            };
            if !mcp_http_supports_workspace(&mcp_binary) {
                eprintln!(
                    "skipping workspace MCP HTTP: shiori-mcp does not expose --workspace yet"
                );
                return;
            }
            let base = TempDir::new("workspace-mcp-http");
            let state = desktop_test_state(&base, Some(core_binary));
            let _cleanup = CoreCleanup(state.clone());
            let library_dir = base.path().join("libs/alpha");
            hub::library_register_at(
                state.supervisor(),
                state.hub_dir(),
                hub::RegisterLibraryParams {
                    alias: "alpha".to_string(),
                    library_dir: library_dir.to_string_lossy().into_owned(),
                    name: None,
                    weight: None,
                    create: Some(true),
                },
            )
            .expect("register alpha");
            for workspace_id in ["ws-one", "ws-two"] {
                hub::workspace_create_at(
                    state.hub_dir(),
                    shiori_hub::WorkspaceCreateParams {
                        id: workspace_id.to_string(),
                        name: Some(workspace_id.to_string()),
                        libraries: vec!["alpha".to_string()],
                        default_library: None,
                    },
                )
                .expect("create workspace");
            }
            let manager = state.mcp_http.clone();
            let endpoint_one = mcp_http::start_workspace(
                &manager,
                &mcp_binary,
                "ws-one",
                state.hub_dir().as_path(),
                "agent-ws",
                Some("Workspace Agent"),
                Some("generic"),
            )
            .expect("start workspace MCP HTTP");
            assert_eq!(endpoint_one.workspace_id.as_deref(), Some("ws-one"));
            assert!(endpoint_one.token.starts_with("shiori_"));
            assert!(endpoint_one.url.starts_with("http://127.0.0.1:"));
            let endpoint_two = mcp_http::start_workspace(
                &manager,
                &mcp_binary,
                "ws-two",
                state.hub_dir().as_path(),
                "agent-ws",
                Some("Workspace Agent"),
                Some("generic"),
            )
            .expect("start second workspace MCP HTTP");
            assert_eq!(endpoint_two.workspace_id.as_deref(), Some("ws-two"));
            assert_ne!(endpoint_one.url, endpoint_two.url);
            assert!(
                mcp_http_status_impl(&state, "agent-ws".to_string(), Some("ws-one".to_string()))
                    .await
                    .expect("status ws-one")
                    .is_some()
            );
            assert!(
                mcp_http_status_impl(&state, "agent-ws".to_string(), Some("ws-two".to_string()))
                    .await
                    .expect("status ws-two")
                    .is_some()
            );
            let listed = mcp_http_list_impl(&state).await.expect("list endpoints");
            assert_eq!(listed.len(), 2);
            assert!(listed.iter().all(|endpoint| endpoint.token.is_empty()));
            assert_eq!(
                listed
                    .iter()
                    .filter_map(|endpoint| endpoint.workspace_id.as_deref())
                    .collect::<Vec<_>>()
                    .len(),
                2
            );

            let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"desktop-ws-test","version":"1.0.0"}}}"#;
            let request = format!(
                "POST /mcp HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                endpoint_one.listen,
                endpoint_one.token,
                body.len(),
                body
            );
            use std::io::Write as _;
            let mut stream = std::net::TcpStream::connect(&endpoint_one.listen)
                .expect("connect workspace HTTP MCP");
            stream.write_all(request.as_bytes()).expect("write request");
            let mut response = String::new();
            use std::io::Read as _;
            stream.read_to_string(&mut response).expect("read response");
            assert!(response.starts_with("HTTP/1.1 200"), "response: {response}");
            assert!(response.contains("shiori-mcp"));
            assert!(!response.contains(&endpoint_one.token));

            mcp_http_stop_impl(&state, "agent-ws".to_string(), Some("ws-one".to_string()))
                .await
                .expect("stop ws-one");
            assert!(
                mcp_http_status_impl(&state, "agent-ws".to_string(), Some("ws-one".to_string()))
                    .await
                    .expect("status ws-one after stop")
                    .is_none()
            );
            assert!(
                mcp_http_status_impl(&state, "agent-ws".to_string(), Some("ws-two".to_string()))
                    .await
                    .expect("status ws-two still running")
                    .is_some()
            );
            mcp_http_stop_principal_impl(&state, "agent-ws".to_string())
                .await
                .expect("stop principal");
            assert!(
                mcp_http_status_impl(&state, "agent-ws".to_string(), Some("ws-two".to_string()))
                    .await
                    .expect("status ws-two after principal stop")
                    .is_none()
            );

            mcp_http::start_workspace(
                &manager,
                &mcp_binary,
                "ws-one",
                state.hub_dir().as_path(),
                "agent-ws",
                None,
                None,
            )
            .expect("restart ws-one endpoint");
            let deleted = hub::workspace_delete_state(&state, "ws-one").expect("delete workspace");
            assert!(deleted.deleted);
            assert!(
                mcp_http_status_impl(&state, "agent-ws".to_string(), Some("ws-one".to_string()))
                    .await
                    .expect("status ws-one after delete")
                    .is_none()
            );
        });
    }
}
