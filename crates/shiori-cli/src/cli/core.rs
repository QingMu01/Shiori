//! `shiori core start|status|stop|restart|upgrade`: independent Core process lifecycle.

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::{AdminServerInfo, ApiClient};

use super::{CliError, client_error_message, ensure_runtime_dir, print_json};

fn core_binary() -> Result<PathBuf, CliError> {
    if let Some(binary) = std::env::var_os("SHIORI_CORE_BIN") {
        let path = PathBuf::from(binary);
        if !path.is_file() {
            return Err(CliError::new(format!(
                "SHIORI_CORE_BIN does not point to a file: {}",
                path.display()
            )));
        }
        return Ok(path);
    }
    let exe = std::env::current_exe()?;
    let file_name = if cfg!(windows) {
        "shiori-core.exe"
    } else {
        "shiori-core"
    };
    let parent = exe.parent().unwrap_or_else(|| Path::new("."));
    let sibling = parent.join(file_name);
    if sibling.is_file() {
        Ok(sibling)
    } else {
        Err(CliError::new(format!(
            "could not find shiori-core next to {}; set SHIORI_CORE_BIN",
            exe.display()
        )))
    }
}

fn read_log_tail(path: &Path, max_bytes: u64) -> String {
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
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

pub(crate) fn cmd_core_start(
    runtime_dir: &Path,
    json_output: bool,
    library: &Path,
    foreground: bool,
    data_listen: Option<&str>,
    admin_listen: Option<&str>,
) -> Result<(), CliError> {
    let library = std::path::absolute(library).unwrap_or_else(|_| library.to_path_buf());
    let runtime = std::path::absolute(runtime_dir).unwrap_or_else(|_| runtime_dir.to_path_buf());
    let binary = core_binary()?;

    if foreground {
        let mut command = Command::new(&binary);
        command
            .arg("--library")
            .arg(&library)
            .arg("--runtime-dir")
            .arg(&runtime);
        if let Some(addr) = data_listen {
            command.arg("--data-listen").arg(addr);
        }
        if let Some(addr) = admin_listen {
            command.arg("--admin-listen").arg(addr);
        }
        let status = command.status().map_err(|error| {
            CliError::new(format!("failed to start Core foreground process: {error}"))
        })?;
        if status.success() {
            return Ok(());
        }
        return Err(CliError::with_code(
            format!("Core exited with {status}"),
            status.code().unwrap_or(1).clamp(1, 255) as u8,
        ));
    }

    let log_path = runtime.join("core.log");
    let mut child = spawn_detached_core(
        &binary,
        &library,
        &runtime,
        &log_path,
        data_listen,
        admin_listen,
        false,
    )?;
    let pid = child.id();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait()? {
            let tail = read_log_tail(&log_path, 4096);
            let detail = if tail.is_empty() {
                String::new()
            } else {
                format!(": {tail}")
            };
            return Err(CliError::with_code(
                format!("Core exited before becoming ready ({status}){detail}"),
                status.code().unwrap_or(1).clamp(1, 255) as u8,
            ));
        }
        let connected =
            ApiClient::connect_admin(&runtime).and_then(|mut client| client.admin_server_info());
        if let Ok(info) = connected {
            if json_output {
                let mut value = serde_json::to_value(&info)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                if let Some(object) = value.as_object_mut() {
                    object.insert("started".to_string(), Value::Bool(true));
                    object.insert("pid".to_string(), Value::from(pid));
                }
                print_json(&value)?;
            } else {
                println!("Core started (pid {pid})");
                println!("Library ID: {}", info.server.library_id);
                println!("Library: {}", info.library_path);
                println!("Runtime: {}", info.runtime_dir);
                if let Some(addr) = &info.data_listen {
                    println!("Data listen: {addr}");
                }
                if let Some(addr) = &info.admin_listen {
                    println!("Admin listen: {addr}");
                }
            }
            drop(child);
            return Ok(());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let tail = read_log_tail(&log_path, 4096);
            let detail = if tail.is_empty() {
                String::new()
            } else {
                format!(": {tail}")
            };
            return Err(CliError::new(format!(
                "timed out waiting for Core to become ready{detail}"
            )));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub(crate) fn cmd_core_status(runtime_dir: &Path, json_output: bool) -> Result<(), CliError> {
    let connection =
        ApiClient::connect_admin(runtime_dir).and_then(|mut client| client.admin_server_info());
    match connection {
        Ok(info) => {
            if json_output {
                let value = serde_json::to_value(&info)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("Core is running");
                println!("Library ID: {}", info.server.library_id);
                println!("Library: {}", info.library_path);
                println!("Runtime: {}", info.runtime_dir);
                println!(
                    "Version: {} (schema {})",
                    info.server.server_version, info.server.library_schema_version
                );
                println!("Started: {}", info.server.started_at);
                if let Some(addr) = &info.data_listen {
                    println!("Data listen: {addr}");
                }
                if let Some(addr) = &info.admin_listen {
                    println!("Admin listen: {addr}");
                }
            }
            Ok(())
        }
        Err(error) => {
            if json_output {
                print_json(&json!({ "running": false }))?;
            }
            Err(CliError::with_code(
                format!("Core is not running ({})", client_error_message(error)),
                1,
            ))
        }
    }
}

fn endpoint_present(runtime_dir: &Path, channel: &str) -> bool {
    #[cfg(unix)]
    {
        runtime_dir.join(format!("{channel}.sock")).exists()
    }
    #[cfg(windows)]
    {
        runtime_dir.join(format!("{channel}.pipe")).exists()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (runtime_dir, channel);
        false
    }
}

fn endpoints_present(runtime_dir: &Path) -> bool {
    endpoint_present(runtime_dir, "admin") || endpoint_present(runtime_dir, "data")
}

#[cfg(unix)]
fn library_lock_held(library: &Path) -> bool {
    let path = library.join("core.lock");
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true);
    match options.open(&path) {
        Ok(file) => {
            use std::os::unix::io::AsRawFd;
            let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if result == 0 {
                let _ = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
                false
            } else {
                let error = std::io::Error::last_os_error();
                error
                    .raw_os_error()
                    .is_some_and(|code| code == libc::EWOULDBLOCK || code == libc::EAGAIN)
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

#[cfg(windows)]
fn library_lock_held(library: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    let path = library.join("core.lock");
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).share_mode(0);
    match options.open(&path) {
        Ok(_) => false,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

#[cfg(not(any(unix, windows)))]
fn library_lock_held(_library: &Path) -> bool {
    false
}

fn wait_core_stopped(
    runtime_dir: &Path,
    library: &Path,
    timeout: Duration,
) -> Result<(), CliError> {
    let deadline = Instant::now() + timeout;
    loop {
        let endpoints = endpoints_present(runtime_dir);
        let lock_held = library_lock_held(library);
        if !endpoints && !lock_held {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let mut reasons = Vec::new();
            if endpoints {
                reasons.push("runtime endpoints are still present");
            }
            if lock_held {
                reasons.push("library lock is still held");
            }
            return Err(CliError::new(format!(
                "timed out waiting for Core to stop ({})",
                reasons.join(", ")
            )));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub(crate) fn cmd_core_stop(runtime_dir: &Path, json_output: bool) -> Result<(), CliError> {
    let mut client = ApiClient::connect_admin(runtime_dir).map_err(|error| {
        CliError::new(format!(
            "Core is not running ({})",
            client_error_message(error)
        ))
    })?;
    let info = client
        .admin_server_info()
        .map_err(|error| CliError::new(client_error_message(error)))?;
    let library = PathBuf::from(&info.library_path);
    let core_runtime = PathBuf::from(&info.runtime_dir);
    let result = client
        .admin_shutdown()
        .map_err(|error| CliError::new(client_error_message(error)))?;
    wait_core_stopped(&core_runtime, &library, Duration::from_secs(10))?;
    if json_output {
        print_json(&json!({
            "stopped": true,
            "shutting_down": result.shutting_down,
        }))?;
    } else {
        println!("Core stopped");
    }
    Ok(())
}

fn configure_detached(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    Err(std::io::Error::last_os_error())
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
}

fn listen_addr_is_non_loopback(addr: Option<&str>) -> bool {
    addr.and_then(|value| value.parse::<std::net::SocketAddr>().ok())
        .is_some_and(|addr| !addr.ip().is_loopback())
}

#[allow(clippy::too_many_arguments)]
fn spawn_detached_core(
    binary: &Path,
    library: &Path,
    runtime: &Path,
    log_path: &Path,
    data_listen: Option<&str>,
    admin_listen: Option<&str>,
    preserve_remote_bind: bool,
) -> Result<std::process::Child, CliError> {
    ensure_runtime_dir(runtime)?;
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let log_file = options.open(log_path)?;
    let log_stdout = log_file.try_clone()?;
    let mut command = Command::new(binary);
    command
        .arg("--library")
        .arg(library)
        .arg("--runtime-dir")
        .arg(runtime);
    if let Some(addr) = data_listen {
        command.arg("--data-listen").arg(addr);
    }
    if let Some(addr) = admin_listen {
        command.arg("--admin-listen").arg(addr);
    }
    if preserve_remote_bind {
        // The running Core was started with an explicit non-loopback opt-in;
        // restart/upgrade keeps the same listener contract even when the CLI
        // process itself does not carry the variable.
        command.env("SHIORI_ALLOW_REMOTE_BIND", "1");
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_stdout))
        .stderr(Stdio::from(log_file));
    configure_detached(&mut command);
    spawn_detached_child(&mut command)
        .map_err(|error| CliError::new(format!("failed to start {}: {error}", binary.display())))
}

fn spawn_detached_child(command: &mut Command) -> std::io::Result<std::process::Child> {
    #[cfg(not(windows))]
    {
        command.spawn()
    }
    #[cfg(windows)]
    {
        windows_spawn::spawn(command)
    }
}

// A detached Core must not inherit the caller's standard handles. On Windows,
// the handles inherited from a pipeline stay open for the lifetime of Core,
// so a caller reading the CLI's stdout/stderr waits for EOF until its timeout
// even after `shiori core start` has returned.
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

enum CoreWaitFailure {
    Exited { code: u8, message: String },
    Timeout { message: String },
    Io(String),
}

fn wait_core_ready(
    child: &mut std::process::Child,
    runtime: &Path,
    log_path: &Path,
    timeout: Duration,
) -> Result<AdminServerInfo, CoreWaitFailure> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let tail = read_log_tail(log_path, 4096);
                let detail = if tail.is_empty() {
                    String::new()
                } else {
                    format!(": {tail}")
                };
                let code = status.code().unwrap_or(1).clamp(1, 255) as u8;
                return Err(CoreWaitFailure::Exited {
                    code,
                    message: format!("{status}{detail}"),
                });
            }
            Ok(None) => {}
            Err(error) => return Err(CoreWaitFailure::Io(error.to_string())),
        }
        let connected =
            ApiClient::connect_admin(runtime).and_then(|mut client| client.admin_server_info());
        if let Ok(info) = connected {
            return Ok(info);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let tail = read_log_tail(log_path, 4096);
            let detail = if tail.is_empty() {
                String::new()
            } else {
                format!(": {tail}")
            };
            return Err(CoreWaitFailure::Timeout {
                message: format!("timed out waiting for Core to become ready{detail}"),
            });
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn stop_running_core(
    runtime_dir: &Path,
    library_override: Option<&Path>,
) -> Result<(PathBuf, PathBuf, Option<String>, Option<String>), CliError> {
    let mut client = ApiClient::connect_admin(runtime_dir).map_err(|error| {
        CliError::new(format!(
            "Core is not running ({})",
            client_error_message(error)
        ))
    })?;
    let info = client
        .admin_server_info()
        .map_err(|error| CliError::new(client_error_message(error)))?;
    let library = PathBuf::from(&info.library_path);
    if let Some(requested) = library_override {
        let requested_abs =
            std::path::absolute(requested).unwrap_or_else(|_| requested.to_path_buf());
        let running_abs = std::path::absolute(&library).unwrap_or_else(|_| library.clone());
        let requested_canon =
            fs::canonicalize(&requested_abs).unwrap_or_else(|_| requested_abs.clone());
        let running_canon = fs::canonicalize(&running_abs).unwrap_or_else(|_| running_abs.clone());
        if requested_canon != running_canon {
            return Err(CliError::new(format!(
                "running Core serves library {}; requested {}",
                library.display(),
                requested.display()
            )));
        }
    }
    let runtime = PathBuf::from(&info.runtime_dir);
    let data_listen = info.data_listen.clone();
    let admin_listen = info.admin_listen.clone();
    client
        .admin_shutdown()
        .map_err(|error| CliError::new(client_error_message(error)))?;
    wait_core_stopped(&runtime, &library, Duration::from_secs(10))?;
    Ok((library, runtime, data_listen, admin_listen))
}

fn backup_dir_names(library: &Path) -> std::collections::BTreeSet<String> {
    let mut names = std::collections::BTreeSet::new();
    let Ok(entries) = fs::read_dir(library.join("backups")) else {
        return names;
    };
    for entry in entries.flatten() {
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false)
            && let Some(name) = entry.file_name().to_str()
            && name.starts_with("migration-v")
        {
            names.insert(name.to_string());
        }
    }
    names
}

fn latest_migration_backup(
    library: &Path,
    exclude: Option<&std::collections::BTreeSet<String>>,
) -> Option<PathBuf> {
    let backups = library.join("backups");
    let entries = fs::read_dir(&backups).ok()?;
    let mut candidates: Vec<(u64, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !name.starts_with("migration-v") {
            continue;
        }
        if exclude.is_some_and(|excluded| excluded.contains(&name)) {
            continue;
        }
        let modified = entry
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        candidates.push((modified, name, entry.path()));
    }
    candidates.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    candidates.pop().map(|(_, _, path)| path)
}

fn print_core_ready_info(
    info: &AdminServerInfo,
    json_output: bool,
    tag: &str,
    pid: u32,
    migration_backup: Option<&Path>,
) -> Result<(), CliError> {
    if json_output {
        let mut value = serde_json::to_value(info)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        if let Some(object) = value.as_object_mut() {
            object.insert("started".to_string(), Value::Bool(true));
            object.insert(
                if tag == "restarted" {
                    "restarted".to_string()
                } else {
                    "upgraded".to_string()
                },
                Value::Bool(true),
            );
            object.insert("pid".to_string(), Value::from(pid));
            if let Some(backup) = migration_backup {
                let path = backup.to_string_lossy().into_owned();
                object.insert("migration_backup".to_string(), Value::String(path.clone()));
                object.insert("migration_backup_dir".to_string(), Value::String(path));
            }
        }
        print_json(&value)?;
        return Ok(());
    }
    if tag == "restarted" {
        println!("Core restarted (pid {pid})");
    } else {
        println!("Core upgraded (pid {pid})");
    }
    println!("Version: {}", info.server.server_version);
    println!("Library ID: {}", info.server.library_id);
    println!("Library: {}", info.library_path);
    println!("Runtime: {}", info.runtime_dir);
    println!("Schema version: {}", info.server.library_schema_version);
    if let Some(addr) = &info.data_listen {
        println!("Data listen: {addr}");
    }
    if let Some(addr) = &info.admin_listen {
        println!("Admin listen: {addr}");
    }
    if let Some(backup) = migration_backup {
        println!("Migration backup: {}", backup.display());
    }
    Ok(())
}

pub(crate) fn cmd_core_restart(
    runtime_dir: &Path,
    json_output: bool,
    library: Option<PathBuf>,
    timeout_seconds: Option<u64>,
) -> Result<(), CliError> {
    let timeout = Duration::from_secs(timeout_seconds.unwrap_or(10));
    let (library_path, runtime_path, data_listen, admin_listen) =
        stop_running_core(runtime_dir, library.as_deref())?;
    let preserve_remote_bind = listen_addr_is_non_loopback(data_listen.as_deref())
        || listen_addr_is_non_loopback(admin_listen.as_deref());
    let binary = core_binary()?;
    let log_path = runtime_path.join("core.log");
    let mut child = spawn_detached_core(
        &binary,
        &library_path,
        &runtime_path,
        &log_path,
        data_listen.as_deref(),
        admin_listen.as_deref(),
        preserve_remote_bind,
    )?;
    let pid = child.id();
    match wait_core_ready(&mut child, &runtime_path, &log_path, timeout) {
        Ok(info) => print_core_ready_info(&info, json_output, "restarted", pid, None),
        Err(CoreWaitFailure::Exited { code, message }) => Err(CliError::with_code(
            format!("Core exited before becoming ready: {message}"),
            code,
        )),
        Err(CoreWaitFailure::Timeout { message }) => Err(CliError::new(message)),
        Err(CoreWaitFailure::Io(message)) => {
            Err(CliError::new(format!("failed to wait for Core: {message}")))
        }
    }
}

fn resolve_upgrade_binary(explicit: Option<&Path>) -> Result<PathBuf, CliError> {
    if let Some(path) = explicit {
        if !path.is_file() {
            return Err(CliError::new(format!(
                "--core-bin does not point to a file: {}",
                path.display()
            )));
        }
        return Ok(path.to_path_buf());
    }
    core_binary()
}

pub(crate) fn cmd_core_upgrade(
    runtime_dir: &Path,
    json_output: bool,
    library: Option<PathBuf>,
    core_bin: Option<PathBuf>,
    timeout_seconds: Option<u64>,
) -> Result<(), CliError> {
    let timeout = Duration::from_secs(timeout_seconds.unwrap_or(10));
    let binary = resolve_upgrade_binary(core_bin.as_deref())?;
    let (library_path, runtime_path, data_listen, admin_listen) =
        stop_running_core(runtime_dir, library.as_deref())?;
    let preserve_remote_bind = listen_addr_is_non_loopback(data_listen.as_deref())
        || listen_addr_is_non_loopback(admin_listen.as_deref());
    let before_backups = backup_dir_names(&library_path);
    let log_path = runtime_path.join("core.log");
    let mut child = spawn_detached_core(
        &binary,
        &library_path,
        &runtime_path,
        &log_path,
        data_listen.as_deref(),
        admin_listen.as_deref(),
        preserve_remote_bind,
    )?;
    let pid = child.id();
    match wait_core_ready(&mut child, &runtime_path, &log_path, timeout) {
        Ok(info) => {
            let created_backup = latest_migration_backup(&library_path, Some(&before_backups));
            print_core_ready_info(
                &info,
                json_output,
                "upgraded",
                pid,
                created_backup.as_deref(),
            )
        }
        Err(CoreWaitFailure::Exited { code, message }) => {
            let latest = latest_migration_backup(&library_path, None);
            let backup_text = latest
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "none".to_string());
            Err(CliError::with_code(
                format!(
                    "Core upgrade failed with exit code {code}: {message}; latest migration backup: {backup_text}"
                ),
                code,
            ))
        }
        Err(CoreWaitFailure::Timeout { message }) => {
            let latest = latest_migration_backup(&library_path, None);
            let backup_text = latest
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "none".to_string());
            Err(CliError::with_code(
                format!("{message}; latest migration backup: {backup_text}"),
                1,
            ))
        }
        Err(CoreWaitFailure::Io(message)) => Err(CliError::new(format!(
            "failed to wait for upgraded Core: {message}"
        ))),
    }
}
