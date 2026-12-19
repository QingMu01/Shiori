//! Desktop shell for Shiori.
//!
//! The window is a pure rendering layer over the Core API: it holds no library,
//! database, blob or index access and relays every call to the admin channel of
//! a running Core, the same way the CLI does. Core answers with its own
//! structured errors; the bridge forwards them unchanged (see
//! `docs/contracts/core-api.md`).

use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};

use serde::Serialize;
use serde_json::{Value, json};
use shiori_api::{AdminServerInfo, ApiClient, ApiError, ClientError, EmptyParams, ErrorCode};
use tauri::State;
use tauri::async_runtime::spawn_blocking;

/// Methods the WebView may relay, mirrored by `src/core/methods.ts` (a unit
/// test keeps both lists identical). Shutdown and unexposed upload commands are
/// deliberately absent: this list is the boundary between the window and Core,
/// so it is checked here rather than in UI code.
const ALLOWED_METHODS: &[&str] = &[
    "server.info",
    "session.info",
    "events.read",
    "assets.get",
    "assets.search",
    "facets.list",
    "previews.get",
    "previews.read",
    "content.read",
    "jobs.get",
    "jobs.list",
    "analysis.coverage",
    "assets.update_metadata",
    "assets.revert_metadata",
    "assets.review_metadata",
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
    "assets.export",
    "assets.save_as",
    "deliveries.list",
    "deliveries.get",
    "admin.output_root.list",
    "admin.output_root.add",
    "admin.output_root.remove",
    "admin.output_root.grant",
    "admin.output_root.revoke",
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
];

/// The only state the shell keeps: which runtime directory the window is
/// attached to. Everything else lives in Core or in the WebView's view state.
#[derive(Default)]
struct CoreState {
    runtime_dir: RwLock<Option<PathBuf>>,
}

#[derive(Serialize)]
struct ConnectResult {
    runtime_dir: String,
    server: AdminServerInfo,
}

#[tauri::command]
async fn core_connect(
    runtime_dir: Option<String>,
    state: State<'_, CoreState>,
) -> Result<ConnectResult, ApiError> {
    let dir = resolve_runtime_dir(runtime_dir.as_deref());
    let probe = dir.clone();
    // A fresh connection per call keeps the blocking socket I/O off the main
    // thread and never shares one stream between tasks.
    let server = spawn_blocking(move || {
        let mut client = ApiClient::connect_admin(&probe).map_err(transport_error)?;
        client
            .call::<EmptyParams, AdminServerInfo>("admin.server.info", &EmptyParams {})
            .map_err(transport_error)
    })
    .await
    .unwrap_or_else(|error| Err(worker_error("connect to Core", error)))?;
    *write_lock(&state.runtime_dir) = Some(dir.clone());
    Ok(ConnectResult {
        runtime_dir: dir.display().to_string(),
        server,
    })
}

#[tauri::command]
fn core_disconnect(state: State<'_, CoreState>) {
    *write_lock(&state.runtime_dir) = None;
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
    let Some(dir) = read_copy(&state.runtime_dir) else {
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

fn call_core(
    runtime_dir: &Path,
    method: &str,
    params: Value,
    idempotency_key: Option<&str>,
) -> Result<Value, ApiError> {
    let mut client = ApiClient::connect_admin(runtime_dir).map_err(transport_error)?;
    client
        .call_value(method, params, idempotency_key)
        .map_err(transport_error)
}

/// Core's own errors pass through untouched. Only failures below the API
/// (socket, token file, protocol) become `internal`, tagged so the UI can tell
/// "Core is unreachable" from a fault inside Core.
fn transport_error(error: ClientError) -> ApiError {
    match error {
        ClientError::Api(api) => api,
        other => ApiError::new(ErrorCode::Internal, other.to_string())
            .with_detail("reason", "transport_error"),
    }
}

fn worker_error(what: &str, error: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        ErrorCode::Internal,
        format!("failed to spawn the task that would {what}: {error}"),
    )
    .with_detail("reason", "worker_failed")
}

/// Argument → `SHIORI_RUNTIME_DIR` → platform default, identical to the CLI so
/// that a Core started with `shiori core start` is found without configuration.
fn resolve_runtime_dir(explicit: Option<&str>) -> PathBuf {
    if let Some(dir) = explicit.map(str::trim).filter(|dir| !dir.is_empty()) {
        return std::path::absolute(dir).unwrap_or_else(|_| PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("SHIORI_RUNTIME_DIR")
        && !dir.is_empty()
    {
        let path = PathBuf::from(dir);
        return std::path::absolute(&path).unwrap_or(path);
    }
    default_runtime_dir()
}

fn default_runtime_dir() -> PathBuf {
    #[cfg(unix)]
    {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("shiori");
        }
        // SAFETY: `getuid` only reads a process attribute and has no
        // preconditions.
        let uid = unsafe { libc::getuid() };
        PathBuf::from("/tmp").join(format!("shiori-{uid}"))
    }
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os("LOCALAPPDATA")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("Shiori").join("runtime");
        }
        std::env::temp_dir().join("shiori-runtime")
    }
}

// A poisoned lock only means a previous holder panicked after its last use;
// the value inside is still complete, so it is recovered instead of panicking
// in the window process.
fn write_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

fn read_copy<T: Clone>(lock: &RwLock<T>) -> T {
    lock.read().unwrap_or_else(PoisonError::into_inner).clone()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(CoreState::default())
        .invoke_handler(tauri::generate_handler![
            core_connect,
            core_disconnect,
            core_request,
            core_events
        ])
        .run(tauri::generate_context!())
        .expect("error while running Shiori");
}
