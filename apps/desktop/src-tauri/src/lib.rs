mod core;

use core::errors::{invalid_request, transport_error, worker_error};
use core::paths::{default_runtime_dir, display_path, resolve_app_config_dir, resolve_runtime_dir};
use core::{call_core, probe_core, restart_core_blocking, start_core_blocking, stop_core_blocking};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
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

/// The only state the shell keeps: which runtime directory the window is
/// attached to, a lock serializing lifecycle changes, and the local
/// preferences store. Everything else lives in Core or in the WebView's view
/// state.
#[derive(Clone)]
struct CoreState {
    runtime_dir: Arc<RwLock<Option<PathBuf>>>,
    lifecycle: Arc<Mutex<()>>,
    preferences: Arc<PreferencesStore>,
    mcp_config_targets: Arc<Mutex<HashSet<PathBuf>>>,
    upload_cancel: Arc<AtomicU64>,
    mcp_http: Arc<mcp_http::McpHttpManager>,
}
impl CoreState {
    fn new(preferences: PreferencesStore) -> Self {
        Self {
            runtime_dir: Arc::new(RwLock::new(None)),
            lifecycle: Arc::new(Mutex::new(())),
            preferences: Arc::new(preferences),
            mcp_config_targets: Arc::new(Mutex::new(HashSet::new())),
            upload_cancel: Arc::new(AtomicU64::new(0)),
            mcp_http: Arc::new(mcp_http::McpHttpManager::new()),
        }
    }
}
#[derive(Serialize)]
struct ConnectResult {
    runtime_dir: String,
    server: AdminServerInfo,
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
    config_path: String,
    config_dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    home_dir: Option<String>,
}
#[tauri::command]
async fn core_connect(
    runtime_dir: Option<String>,
    state: State<'_, CoreState>,
) -> Result<ConnectResult, ApiError> {
    let dir = resolve_runtime_dir(runtime_dir.as_deref());
    let probe = dir.clone();
    let preferences = state.preferences.clone();
    let runtime_text = dir.display().to_string();
    // A fresh connection per call keeps the blocking socket I/O off the main
    // thread and never shares one stream between tasks.
    let server = spawn_blocking(move || {
        let server = probe_core(&probe).map_err(transport_error)?;
        if !server.library_path.trim().is_empty() {
            let _ = preferences.record_library(&server.library_path, &runtime_text);
        } else {
            let _ = preferences.record_runtime(&runtime_text);
        }
        Ok(server)
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("connect to Core", error)))?;
    *write_lock(state.runtime_dir.as_ref()) = Some(dir.clone());
    Ok(ConnectResult {
        runtime_dir: dir.display().to_string(),
        server,
    })
}
#[tauri::command]
fn core_disconnect(state: State<'_, CoreState>) {
    *write_lock(state.runtime_dir.as_ref()) = None;
}
/// Start the standalone `shiori-core` executable as a detached process and
/// wait until its admin endpoint answers. The window never opens the library;
/// only the library path string is forwarded to the Core process.
#[tauri::command]
async fn core_start(
    library_dir: String,
    runtime_dir: Option<String>,
    state: State<'_, CoreState>,
) -> Result<StartResult, ApiError> {
    state.mcp_http.stop_all();
    let lifecycle = state.lifecycle.clone();
    let runtime_state = state.runtime_dir.clone();
    let preferences = state.preferences.clone();
    spawn_blocking(move || {
        let _guard = lifecycle.lock().unwrap_or_else(PoisonError::into_inner);
        let result = start_core_blocking(&library_dir, runtime_dir.as_deref(), &runtime_state)?;
        let _ = preferences.record_library(&result.library_dir, &result.runtime_dir);
        Ok(result)
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("start Core", error)))
}
/// Ask Core to shut down through `admin.shutdown` and wait for its endpoints
/// to disappear. Core is never killed directly; an endpoint that is already
/// gone counts as stopped.
#[tauri::command]
async fn core_stop(state: State<'_, CoreState>) -> Result<StopResult, ApiError> {
    state.mcp_http.stop_all();
    let lifecycle = state.lifecycle.clone();
    let runtime_state = state.runtime_dir.clone();
    spawn_blocking(move || {
        let _guard = lifecycle.lock().unwrap_or_else(PoisonError::into_inner);
        stop_core_blocking(&runtime_state)
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("stop Core", error)))
}
/// Stop the Core serving the target runtime (or the connected runtime), then
/// start a fresh `shiori-core` process with the same or explicitly supplied
/// library/runtime paths.
#[tauri::command]
async fn core_restart(
    library_dir: Option<String>,
    runtime_dir: Option<String>,
    state: State<'_, CoreState>,
) -> Result<StartResult, ApiError> {
    state.mcp_http.stop_all();
    let lifecycle = state.lifecycle.clone();
    let runtime_state = state.runtime_dir.clone();
    let preferences = state.preferences.clone();
    spawn_blocking(move || {
        let _guard = lifecycle.lock().unwrap_or_else(PoisonError::into_inner);
        let result = restart_core_blocking(
            library_dir.as_deref(),
            runtime_dir.as_deref(),
            &runtime_state,
        )?;
        let _ = preferences.record_library(&result.library_dir, &result.runtime_dir);
        Ok(result)
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("restart Core", error)))
}
#[tauri::command]
async fn core_request(
    method: String,
    params: Value,
    idempotency_key: Option<String>,
    state: State<'_, CoreState>,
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
    let Some(dir) = read_copy(state.runtime_dir.as_ref()) else {
        return Err(ApiError::new(
            ErrorCode::Unauthenticated,
            "not connected to a Core runtime",
        )
        .with_detail("reason", "not_connected"));
    };
    spawn_blocking(move || call_core(&dir, &method, params, idempotency_key.as_deref()))
        .await
        .unwrap_or_else(|error| Err(worker_error("call Core", error)))
}
/// Convenience wrapper so the event poller does not assemble `events.read`
/// params itself; it goes through the same whitelist and connection.
#[tauri::command]
async fn core_events(
    after_seq: u64,
    limit: Option<u32>,
    state: State<'_, CoreState>,
) -> Result<Value, ApiError> {
    let mut params = json!({ "after_seq": after_seq });
    if let Some(limit) = limit {
        params["limit"] = Value::from(limit);
    }
    core_request("events.read".to_string(), params, None, state).await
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
#[tauri::command]
async fn desktop_preferences_save(
    preferences: Preferences,
    state: State<'_, CoreState>,
) -> Result<Preferences, ApiError> {
    let store = state.preferences.clone();
    spawn_blocking(move || store.save(&preferences))
        .await
        .map_err(|error| worker_error("save preferences", error))?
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
        config_path: display_path(&config_path),
        config_dir,
        home_dir: home.map(|path| display_path(&path)),
    })
}
async fn library_lifecycle(
    path: String,
    create: bool,
    state: State<'_, CoreState>,
) -> Result<StartResult, ApiError> {
    state.mcp_http.stop_all();
    let lifecycle = state.lifecycle.clone();
    let runtime_state = state.runtime_dir.clone();
    let preferences = state.preferences.clone();
    spawn_blocking(move || {
        let _guard = lifecycle.lock().unwrap_or_else(PoisonError::into_inner);
        let library_path = if create {
            library::preflight_create_library(&path)?
        } else {
            library::preflight_open_library(&path)?
        };
        let library_text = display_path(&library_path);
        let result = start_core_blocking(&library_text, None, &runtime_state)?;
        let _ = preferences.record_library(&result.library_dir, &result.runtime_dir);
        Ok(result)
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("open library", error)))
}
#[tauri::command]
async fn library_open(path: String, state: State<'_, CoreState>) -> Result<StartResult, ApiError> {
    library_lifecycle(path, false, state).await
}
#[tauri::command]
async fn library_create(
    path: String,
    state: State<'_, CoreState>,
) -> Result<StartResult, ApiError> {
    library_lifecycle(path, true, state).await
}
#[tauri::command]
async fn import_upload_prepare(
    app: tauri::AppHandle,
    paths: Vec<String>,
    target_placement: Option<Value>,
    state: State<'_, CoreState>,
) -> Result<upload::ImportUploadResult, ApiError> {
    let Some(dir) = read_copy(state.runtime_dir.as_ref()) else {
        return Err(ApiError::new(
            ErrorCode::Unauthenticated,
            "not connected to a Core runtime",
        )
        .with_detail("reason", "not_connected"));
    };
    let placement = upload::parse_upload_placement(target_placement.as_ref())?;
    let generation = state.upload_cancel.fetch_add(1, AtomicOrdering::SeqCst) + 1;
    let cancel = state.upload_cancel.clone();
    spawn_blocking(move || {
        upload::upload_prepare_blocking(
            &dir,
            &paths,
            placement,
            |progress| {
                let _ = app.emit("import-upload-progress", progress);
            },
            move || cancel.load(AtomicOrdering::SeqCst) != generation,
        )
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("prepare import upload", error)))
}
#[tauri::command]
async fn import_upload_abort(state: State<'_, CoreState>) -> Result<(), ApiError> {
    state.upload_cancel.fetch_add(1, AtomicOrdering::SeqCst);
    Ok(())
}
#[tauri::command]
async fn import_upload_cancel(
    upload_id: String,
    state: State<'_, CoreState>,
) -> Result<(), ApiError> {
    let Some(dir) = read_copy(state.runtime_dir.as_ref()) else {
        return Err(ApiError::new(
            ErrorCode::Unauthenticated,
            "not connected to a Core runtime",
        )
        .with_detail("reason", "not_connected"));
    };
    spawn_blocking(move || upload::upload_cancel_blocking(&dir, &upload_id))
        .await
        .unwrap_or_else(|error| Err(worker_error("cancel import upload", error)))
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
    state: State<'_, CoreState>,
) -> Result<mcp::McpConfigPreviewResult, ApiError> {
    let path = selected_mcp_config_target(&state, &config_path)?;
    spawn_blocking(move || mcp::preview_mcp_config_at(&path, &entry))
        .await
        .unwrap_or_else(|error| Err(worker_error("preview MCP config", error)))
}
#[tauri::command]
async fn mcp_config_install(
    config_path: String,
    entry: Value,
    state: State<'_, CoreState>,
) -> Result<mcp::McpConfigInstallResult, ApiError> {
    let path = selected_mcp_config_target(&state, &config_path)?;
    let result = spawn_blocking(move || {
        let timestamp = timeutil::now_unix_seconds();
        mcp::install_mcp_config_at(&path, &entry, timestamp)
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
#[tauri::command]
async fn mcp_http_start(
    principal_id: String,
    display_name: Option<String>,
    client_name: Option<String>,
    state: State<'_, CoreState>,
) -> Result<mcp_http::McpHttpEndpoint, ApiError> {
    let Some(dir) = read_copy(state.runtime_dir.as_ref()) else {
        return Err(ApiError::new(
            ErrorCode::Unauthenticated,
            "not connected to a Core runtime",
        )
        .with_detail("reason", "not_connected"));
    };
    let manager = state.mcp_http.clone();
    spawn_blocking(move || {
        let current_exe = std::env::current_exe().ok();
        let env_override = std::env::var_os("SHIORI_MCP_BIN")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let (binary, _, _) =
            mcp::resolve_mcp_binary(current_exe.as_deref(), env_override.as_deref());
        mcp_http::start(
            &manager,
            &binary,
            &dir,
            &principal_id,
            display_name.as_deref(),
            client_name.as_deref(),
        )
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("start MCP HTTP service", error)))
}
#[tauri::command]
async fn mcp_http_status(
    principal_id: String,
    state: State<'_, CoreState>,
) -> Result<Option<mcp_http::McpHttpEndpoint>, ApiError> {
    let manager = state.mcp_http.clone();
    spawn_blocking(move || mcp_http::status(&manager, &principal_id))
        .await
        .unwrap_or_else(|error| Err(worker_error("read MCP HTTP status", error)))
}
#[tauri::command]
async fn mcp_http_stop(principal_id: String, state: State<'_, CoreState>) -> Result<(), ApiError> {
    let manager = state.mcp_http.clone();
    spawn_blocking(move || mcp_http::stop(&manager, &principal_id))
        .await
        .unwrap_or_else(|error| Err(worker_error("stop MCP HTTP service", error)))
}
#[tauri::command]
async fn mcp_http_stop_all(state: State<'_, CoreState>) -> Result<(), ApiError> {
    state.mcp_http.stop_all();
    Ok(())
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
    tauri::Builder::default()
        .setup(|app| {
            let config_dir = resolve_app_config_dir(app.handle());
            let store = PreferencesStore::new(config_dir.join("settings.json"));
            app.manage(CoreState::new(store));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            core_connect,
            core_disconnect,
            core_start,
            core_stop,
            core_restart,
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
            mcp_http_stop_all,
            hub::hub_libraries,
            hub::hub_search
        ])
        .run(tauri::generate_context!())
        .expect("error while running Shiori");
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
    use super::core::probe_optional;
    use super::core::restart_core_with_binary;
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
        fs::write(folder.join("ignored.txt"), b"ignored").unwrap();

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
        assert_eq!(result.batches.len(), 2);
        assert_eq!(
            result.batches[0].files.len(),
            shiori_api::MAX_UPLOAD_FILES_PER_SESSION
        );
        assert_eq!(result.batches[1].files.len(), 1);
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
}
