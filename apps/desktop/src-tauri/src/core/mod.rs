//! Managing the independent `shiori-core` process from the desktop shell.
//!
//! This file holds the lifecycle: probing the endpoints, start / stop / restart,
//! readiness waiting, detached spawning and the log tail. `paths` resolves and
//! validates the library, runtime, binary and configuration directories;
//! `errors` builds the structured errors the commands forward to the window.

pub(crate) mod errors;
pub(crate) mod paths;
pub(crate) mod supervisor;

use std::fs::{self, OpenOptions};
use std::io::Read;
use std::io::Seek;
use std::io::{self, ErrorKind, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::RwLock;
use std::time::{Duration, Instant};

use serde_json::Value;
use shiori_api::{AdminServerInfo, ApiClient, ApiError, ClientError, ErrorCode};

use self::errors::{
    attach_restart_details, internal_error, invalid_request, result_error_reason, transport_error,
    with_start_details,
};
use self::paths::{
    already_running_error, check_paths, find_core_binary, parse_absolute_dir,
    parse_optional_absolute_dir, resolve_start_runtime_dir, same_path,
};
use crate::{StartResult, StopResult, read_copy, write_lock};

const START_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(15);
// Endpoints vanish just before the daemon drops the library lock; give the
// exiting process time to release it before a replacement opens the library.
pub(crate) const LOCK_RELEASE_DELAY: Duration = Duration::from_millis(150);
pub(crate) const LOCK_RELEASE_RETRY_DELAY: Duration = Duration::from_millis(300);
const LOG_TAIL_BYTES: u64 = 2048;

pub(crate) fn call_core(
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
pub(crate) fn probe_core(runtime_dir: &Path) -> Result<AdminServerInfo, ClientError> {
    let mut client = ApiClient::connect_admin(runtime_dir)?;
    client.admin_server_info()
}
/// Probe the admin endpoint, treating a missing or dead endpoint as "no Core
/// is running here" while preserving authentication errors from a live Core.
pub(crate) fn probe_optional(runtime_dir: &Path) -> Result<Option<AdminServerInfo>, ApiError> {
    if !admin_endpoint_path(runtime_dir).exists() {
        return Ok(None);
    }
    match probe_core(runtime_dir) {
        Ok(info) => Ok(Some(info)),
        Err(ClientError::Api(api)) => Err(api),
        Err(ClientError::Io(error)) if error.kind() == ErrorKind::ConnectionRefused => Ok(None),
        Err(ClientError::Io(error))
            if error.kind() == ErrorKind::NotFound && runtime_dir.join("admin.token").is_file() =>
        {
            Ok(None)
        }
        Err(other) => Err(transport_error(other)),
    }
}
fn admin_endpoint_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join(if cfg!(windows) {
        "admin.pipe"
    } else {
        "admin.sock"
    })
}
fn data_endpoint_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join(if cfg!(windows) {
        "data.pipe"
    } else {
        "data.sock"
    })
}
pub(crate) fn endpoints_present(runtime_dir: &Path) -> bool {
    admin_endpoint_path(runtime_dir).exists() || data_endpoint_path(runtime_dir).exists()
}
fn is_disconnected_io(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound
            | ErrorKind::ConnectionRefused
            | ErrorKind::ConnectionReset
            | ErrorKind::BrokenPipe
            | ErrorKind::UnexpectedEof
    )
}
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn start_core_blocking(
    library_dir: &str,
    runtime_dir: Option<&str>,
    runtime_state: &RwLock<Option<PathBuf>>,
) -> Result<StartResult, ApiError> {
    let library = parse_absolute_dir(library_dir, "library_dir")?;
    let runtime = resolve_start_runtime_dir(runtime_dir)?;
    check_paths(&library, &runtime)?;
    if let Some(info) = probe_optional(&runtime)? {
        return Err(already_running_error(&runtime, &info));
    }
    launch_core(&library, &runtime, runtime_state)
}
/// Stop the Core serving `runtime` (or report it already stopped). Never kills
/// the process directly; Core shuts down through its admin channel.
pub(crate) fn stop_core_at(runtime: &Path) -> Result<StopResult, ApiError> {
    if probe_optional(runtime)?.is_none() {
        return Ok(StopResult {
            runtime_dir: runtime.display().to_string(),
            stopped: true,
            already_stopped: true,
        });
    }
    shutdown_core_at(runtime)?;
    wait_endpoints_gone(runtime, SHUTDOWN_TIMEOUT)?;
    Ok(StopResult {
        runtime_dir: runtime.display().to_string(),
        stopped: true,
        already_stopped: false,
    })
}
/// Launch a Core at an explicit runtime using an optional binary override.
pub(crate) fn launch_core_at(
    library: &Path,
    runtime: &Path,
    binary: Option<&Path>,
) -> Result<StartResult, ApiError> {
    let log_path = runtime.join("core.log");
    let resolved;
    let binary = match binary {
        Some(binary) => binary,
        None => {
            resolved = find_core_binary()
                .map_err(|error| with_start_details(error, library, runtime, &log_path))?;
            &resolved
        }
    };
    let mut child = spawn_core_process(binary, library, runtime, &log_path)
        .map_err(|error| with_start_details(error, library, runtime, &log_path))?;
    let mut info = wait_core_ready(&mut child, library, runtime, &log_path, START_TIMEOUT)
        .map_err(|error| with_start_details(error, library, runtime, &log_path))?;
    spawn_reaper(child);
    if info.runtime_dir.is_empty() {
        info.runtime_dir = runtime.display().to_string();
    }
    if info.library_path.is_empty() {
        info.library_path = library.display().to_string();
    }
    Ok(StartResult {
        library_dir: info.library_path.clone(),
        runtime_dir: info.runtime_dir.clone(),
        server: info,
    })
}
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn stop_core_blocking(
    runtime_state: &RwLock<Option<PathBuf>>,
) -> Result<StopResult, ApiError> {
    let Some(runtime_dir) = read_copy(runtime_state) else {
        return Err(ApiError::new(
            ErrorCode::Unauthenticated,
            "not connected to a Core runtime",
        )
        .with_detail("reason", "not_connected"));
    };
    let result = stop_core_at(&runtime_dir)?;
    *write_lock(runtime_state) = None;
    Ok(result)
}
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn restart_core_blocking(
    library_dir: Option<&str>,
    runtime_dir: Option<&str>,
    runtime_state: &RwLock<Option<PathBuf>>,
) -> Result<StartResult, ApiError> {
    restart_core_with_binary(library_dir, runtime_dir, runtime_state, None)
}
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn restart_core_with_binary(
    library_dir: Option<&str>,
    runtime_dir: Option<&str>,
    runtime_state: &RwLock<Option<PathBuf>>,
    binary: Option<&Path>,
) -> Result<StartResult, ApiError> {
    let launch = |library: &Path, runtime: &Path, state: &RwLock<Option<PathBuf>>| match binary {
        Some(binary) => launch_core_with_binary(library, runtime, state, binary),
        None => launch_core(library, runtime, state),
    };
    let explicit_library = parse_optional_absolute_dir(library_dir, "library_dir")?;
    let explicit_runtime = parse_optional_absolute_dir(runtime_dir, "runtime_dir")?;
    let current_runtime = read_copy(runtime_state);
    let target_runtime = match (&explicit_runtime, &current_runtime) {
        (Some(explicit), _) => explicit.clone(),
        (None, Some(current)) => current.clone(),
        (None, None) => resolve_start_runtime_dir(None)?,
    };
    if let (Some(current), Some(explicit)) = (&current_runtime, &explicit_runtime)
        && !same_path(current, explicit)
    {
        if let Some(info) = probe_optional(current)? {
            return Err(invalid_request(
                "runtime_mismatch",
                "runtime_dir",
                format!(
                    "already connected to Core runtime {} (library {}); disconnect or restart using that runtime directory",
                    info.runtime_dir, info.library_path
                ),
            )
            .with_detail("connected_runtime_dir", info.runtime_dir)
            .with_detail("runtime_dir", explicit.display().to_string()));
        }
        *write_lock(runtime_state) = None;
    }
    if let Some(library) = &explicit_library {
        check_paths(library, &target_runtime)?;
    }
    let running = probe_optional(&target_runtime)?;
    let (library_path, stopped) = if let Some(info) = running {
        let library_path = match explicit_library.clone() {
            Some(library) => library,
            None if !info.library_path.is_empty() => PathBuf::from(&info.library_path),
            None => {
                return Err(invalid_request(
                    "missing_field",
                    "library_dir",
                    "running Core did not report a library path; provide library_dir to restart it",
                )
                .with_detail("runtime_dir", target_runtime.display().to_string()));
            }
        };
        if !library_path.is_absolute() {
            return Err(invalid_request(
                "not_absolute",
                "library_dir",
                format!(
                    "library directory is not an absolute path: {}",
                    library_path.display()
                ),
            ));
        }
        if let Some(requested) = &explicit_library
            && !info.library_path.is_empty()
            && !same_path(&PathBuf::from(&info.library_path), requested)
        {
            return Err(invalid_request(
                "library_mismatch",
                "library_dir",
                format!(
                    "running Core serves library {}; requested {}",
                    info.library_path,
                    requested.display()
                ),
            )
            .with_detail("running_library_path", info.library_path.clone())
            .with_detail("requested_library_dir", requested.display().to_string()));
        }
        check_paths(&library_path, &target_runtime)?;
        shutdown_core_at(&target_runtime)?;
        wait_endpoints_gone(&target_runtime, SHUTDOWN_TIMEOUT)?;
        *write_lock(runtime_state) = None;
        std::thread::sleep(LOCK_RELEASE_DELAY);
        (library_path, true)
    } else {
        *write_lock(runtime_state) = None;
        match explicit_library {
            Some(library) => (library, false),
            None => {
                return Err(invalid_request(
                    "missing_field",
                    "library_dir",
                    format!(
                        "no Core is running at {}; provide library_dir to start a new Core",
                        target_runtime.display()
                    ),
                )
                .with_detail("runtime_dir", target_runtime.display().to_string()));
            }
        }
    };
    let log_path = target_runtime.join("core.log");
    let mut launched = launch(&library_path, &target_runtime, runtime_state);
    let retry = stopped && result_error_reason(&launched) == Some("already_running");
    if retry {
        std::thread::sleep(LOCK_RELEASE_RETRY_DELAY);
        launched = launch(&library_path, &target_runtime, runtime_state);
    }
    launched.map_err(|error| {
        attach_restart_details(error, stopped, &library_path, &target_runtime, &log_path)
    })
}
#[cfg_attr(not(test), allow(dead_code))]
fn launch_core(
    library: &Path,
    runtime: &Path,
    runtime_state: &RwLock<Option<PathBuf>>,
) -> Result<StartResult, ApiError> {
    let result = launch_core_at(library, runtime, None)?;
    *write_lock(runtime_state) = Some(PathBuf::from(&result.runtime_dir));
    Ok(result)
}
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn launch_core_with_binary(
    library: &Path,
    runtime: &Path,
    runtime_state: &RwLock<Option<PathBuf>>,
    binary: &Path,
) -> Result<StartResult, ApiError> {
    let result = launch_core_at(library, runtime, Some(binary))?;
    *write_lock(runtime_state) = Some(PathBuf::from(&result.runtime_dir));
    Ok(result)
}
fn spawn_reaper(mut child: Child) {
    // Reap the process when it eventually exits; failure to spawn the reaper
    // only means an unreaped child on Unix, never a Core startup failure.
    let _ = std::thread::Builder::new()
        .name("shiori-core-reaper".to_string())
        .spawn(move || {
            let _ = child.wait();
        });
}
fn spawn_core_process(
    binary: &Path,
    library: &Path,
    runtime: &Path,
    log_path: &Path,
) -> Result<Child, ApiError> {
    ensure_runtime_dir(runtime)?;
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let log_file = options.open(log_path).map_err(|error| {
        invalid_request(
            "not_writable",
            "runtime_dir",
            format!("failed to open Core log {}: {error}", log_path.display()),
        )
    })?;
    let log_stdout = log_file.try_clone().map_err(|error| {
        invalid_request(
            "not_writable",
            "runtime_dir",
            format!(
                "failed to duplicate Core log handle {}: {error}",
                log_path.display()
            ),
        )
    })?;
    let mut command = Command::new(binary);
    command
        .arg("--library")
        .arg(library)
        .arg("--runtime-dir")
        .arg(runtime)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_stdout))
        .stderr(Stdio::from(log_file));
    configure_detached(&mut command);
    spawn_detached_child(&mut command).map_err(|error| {
        internal_error(
            "start_failed",
            format!("failed to start {}: {error}", binary.display()),
        )
    })
}
fn spawn_detached_child(command: &mut Command) -> io::Result<Child> {
    #[cfg(not(windows))]
    {
        command.spawn()
    }
    #[cfg(windows)]
    {
        windows_spawn::spawn(command)
    }
}
// A detached Core must not inherit the shell's standard handles. On Windows,
// handles inherited from a pipeline stay open for the lifetime of Core, so a
// caller reading the desktop process's stdout/stderr waits for EOF even after
// the shell exits.
#[cfg(windows)]
mod windows_spawn {
    use std::io;
    use std::process::{Child, Command};
    use std::sync::Mutex;

    use windows_sys::Win32::Foundation::{
        GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
        SetHandleInformation,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    static SPAWN_LOCK: Mutex<()> = Mutex::new(());

    struct StdHandleGuard {
        saved: Vec<(HANDLE, u32)>,
    }

    impl StdHandleGuard {
        fn clear() -> Self {
            let mut saved = Vec::new();
            for std_handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                let handle = unsafe { GetStdHandle(std_handle) };
                if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                    continue;
                }
                let mut flags = 0u32;
                if unsafe { GetHandleInformation(handle, &mut flags) } == 0 {
                    continue;
                }
                if flags & HANDLE_FLAG_INHERIT != 0
                    && unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } != 0
                {
                    saved.push((handle, flags));
                }
            }
            Self { saved }
        }
    }

    impl Drop for StdHandleGuard {
        fn drop(&mut self) {
            for (handle, flags) in &self.saved {
                unsafe {
                    SetHandleInformation(
                        *handle,
                        HANDLE_FLAG_INHERIT,
                        *flags & HANDLE_FLAG_INHERIT,
                    );
                }
            }
        }
    }

    pub(super) fn spawn(command: &mut Command) -> io::Result<Child> {
        let _lock = SPAWN_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let guard = StdHandleGuard::clear();
        let result = command.spawn();
        drop(guard);
        result
    }
}
fn configure_detached(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid` only detaches the freshly forked child into a new
        // session so the Core daemon outlives the desktop window.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(not(any(unix, windows)))]
    let _ = command;
}
fn ensure_runtime_dir(runtime_dir: &Path) -> Result<(), ApiError> {
    fs::create_dir_all(runtime_dir).map_err(|error| {
        invalid_request(
            "not_writable",
            "runtime_dir",
            format!(
                "failed to create runtime directory {}: {error}",
                runtime_dir.display()
            ),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = fs::metadata(runtime_dir).map_err(|error| {
            invalid_request(
                "not_writable",
                "runtime_dir",
                format!(
                    "failed to inspect runtime directory {}: {error}",
                    runtime_dir.display()
                ),
            )
        })?;
        if metadata.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(runtime_dir, fs::Permissions::from_mode(0o700)).map_err(
                |error| {
                    invalid_request(
                        "not_writable",
                        "runtime_dir",
                        format!(
                            "failed to restrict runtime directory {}: {error}",
                            runtime_dir.display()
                        ),
                    )
                },
            )?;
        }
    }
    Ok(())
}
fn wait_core_ready(
    child: &mut Child,
    library: &Path,
    runtime: &Path,
    log_path: &Path,
    timeout: Duration,
) -> Result<AdminServerInfo, ApiError> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let tail = read_log_tail(log_path, LOG_TAIL_BYTES);
                return Err(exit_status_error(status, tail, library, runtime, log_path));
            }
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    format!("failed to observe the Core process: {error}"),
                )
                .with_detail("reason", "start_failed")
                .with_detail("library_dir", library.display().to_string())
                .with_detail("runtime_dir", runtime.display().to_string())
                .with_detail("log_path", log_path.display().to_string()));
            }
        }
        if let Ok(info) = probe_core(runtime) {
            if let Some(pid) = info.server.pid
                && pid != child.id()
            {
                let _ = child.kill();
                let _ = child.wait();
                let mut error = already_running_error(runtime, &info);
                error = error.with_detail("library_dir", library.display().to_string());
                error = error.with_detail("log_path", log_path.display().to_string());
                return Err(error);
            }
            return Ok(info);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let tail = read_log_tail(log_path, LOG_TAIL_BYTES);
            let suffix = log_tail_suffix(&tail);
            return Err(ApiError::new(
                ErrorCode::Internal,
                format!(
                    "timed out waiting for Core to become ready at {}{suffix}",
                    runtime.display()
                ),
            )
            .with_detail("reason", "start_timeout")
            .with_detail("library_dir", library.display().to_string())
            .with_detail("runtime_dir", runtime.display().to_string())
            .with_detail("log_path", log_path.display().to_string())
            .with_detail("log_tail", tail));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
fn exit_status_error(
    status: std::process::ExitStatus,
    tail: String,
    library: &Path,
    runtime: &Path,
    log_path: &Path,
) -> ApiError {
    let suffix = log_tail_suffix(&tail);
    let exit_code = status.code();
    let error = if exit_code == Some(3) {
        ApiError::new(
            ErrorCode::Conflict,
            format!(
                "Core exited because the library is already in use by another instance{suffix}"
            ),
        )
        .with_detail("reason", "already_running")
        .with_detail("exit_code", 3)
        .with_detail("library_path", library.display().to_string())
    } else {
        let mut error = ApiError::new(
            ErrorCode::Internal,
            format!("Core exited before becoming ready ({status}){suffix}"),
        )
        .with_detail("reason", "start_exited");
        if let Some(code) = exit_code {
            error = error.with_detail("exit_code", code);
        }
        error
    };
    error
        .with_detail("library_dir", library.display().to_string())
        .with_detail("runtime_dir", runtime.display().to_string())
        .with_detail("log_path", log_path.display().to_string())
        .with_detail("log_tail", tail)
}
pub(crate) fn shutdown_core_at(runtime_dir: &Path) -> Result<(), ApiError> {
    let mut client = match ApiClient::connect_admin(runtime_dir) {
        Ok(client) => client,
        Err(ClientError::Api(api)) => return Err(api),
        Err(ClientError::Io(error)) if is_disconnected_io(&error) => return Ok(()),
        Err(other) => return Err(transport_error(other)),
    };
    match client.admin_shutdown() {
        Ok(_) => Ok(()),
        Err(ClientError::Api(api)) => Err(api),
        Err(ClientError::Io(error)) if is_disconnected_io(&error) => Ok(()),
        Err(other) => Err(transport_error(other)),
    }
}
pub(crate) fn wait_endpoints_gone(runtime_dir: &Path, timeout: Duration) -> Result<(), ApiError> {
    let deadline = Instant::now() + timeout;
    while endpoints_present(runtime_dir) {
        if Instant::now() >= deadline {
            return Err(ApiError::new(
                ErrorCode::Internal,
                format!(
                    "timed out waiting for Core endpoints to disappear in {}",
                    runtime_dir.display()
                ),
            )
            .with_detail("reason", "shutdown_timeout")
            .with_detail("runtime_dir", runtime_dir.display().to_string()));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

fn log_tail_suffix(tail: &str) -> String {
    if tail.is_empty() {
        String::new()
    } else {
        format!(": {tail}")
    }
}
fn read_log_tail(path: &Path, max_bytes: u64) -> String {
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
    let start = len.saturating_sub(max_bytes);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut buffer = Vec::new();
    if file.read_to_end(&mut buffer).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&buffer);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = trimmed.lines().collect();
    let start_line = lines.len().saturating_sub(5);
    lines[start_line..].join(" | ")
}
