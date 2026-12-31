//! Library-centric Core startup for the MCP adapter.
//!
//! When `SHIORI_LIBRARY_DIR` (or `--library`) is configured, the adapter
//! ensures a Core for that library is running at the resolved runtime
//! directory, starting a detached `shiori-core` when needed. Core remains an
//! independent process and keeps running after the adapter exits.

use std::env;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use shiori_api::ApiError;

use crate::core_client::{CoreConfig, CoreError, LibraryBinding};

pub(crate) const START_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const READY_POLL: Duration = Duration::from_millis(40);

pub(crate) enum EnsureError {
    Config(String),
    Runtime(String),
}

impl EnsureError {
    pub(crate) fn exit_code(&self) -> i32 {
        match self {
            EnsureError::Config(_) => 2,
            EnsureError::Runtime(_) => 1,
        }
    }

    pub(crate) fn message(&self) -> &str {
        match self {
            EnsureError::Config(message) | EnsureError::Runtime(message) => message,
        }
    }
}

/// Same platform defaults as the CLI and desktop shell so they find the same
/// Core without the user configuring a runtime directory.
pub(crate) fn default_runtime_dir() -> PathBuf {
    #[cfg(unix)]
    {
        if let Some(dir) = env::var_os("XDG_RUNTIME_DIR")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("shiori");
        }
        // SAFETY: `getuid` only reads a process attribute and has no
        // preconditions.
        let uid = unsafe { libc::getuid() };
        // Prefer the user's login runtime dir when the environment omits
        // XDG_RUNTIME_DIR, so the desktop, CLI and MCP still share one Core.
        let run_user = PathBuf::from(format!("/run/user/{uid}"));
        if run_user.is_dir() {
            return run_user.join("shiori");
        }
        PathBuf::from("/tmp").join(format!("shiori-{uid}"))
    }
    #[cfg(windows)]
    {
        if let Some(dir) = env::var_os("LOCALAPPDATA")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("Shiori").join("runtime");
        }
        env::temp_dir().join("shiori-runtime")
    }
    #[cfg(not(any(unix, windows)))]
    {
        env::temp_dir().join("shiori-runtime")
    }
}

/// Validates the library marker without opening the database or Blobs. Only
/// the opaque library id is read to verify that Core serves the same library.
pub(crate) fn validate_library_dir(raw: &str) -> Result<LibraryBinding, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("configured library path is empty or invalid".to_string());
    }
    let dir = PathBuf::from(trimmed);
    if !dir.is_absolute() {
        return Err("configured library path must be absolute".to_string());
    }
    let metadata = fs::metadata(&dir)
        .map_err(|_| "configured library directory is not available".to_string())?;
    if !metadata.is_dir() {
        return Err("configured library path is not a directory".to_string());
    }
    let bytes = fs::read(dir.join("library.json"))
        .map_err(|_| "configured library directory is not a Shiori library".to_string())?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| "configured library metadata is invalid".to_string())?;
    let library_id = value
        .get("library_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| valid_library_id(value))
        .ok_or_else(|| "configured library metadata is invalid".to_string())?;
    Ok(LibraryBinding {
        dir,
        library_id: library_id.to_string(),
    })
}

fn valid_library_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) {
            *byte == b'-'
        } else {
            byte.is_ascii_hexdigit()
        }
    })
}

/// Ensures a Core for the configured library is reachable and serving that
/// library. Without a library binding, the adapter keeps its legacy behavior
/// of requiring an already-running Core.
pub(crate) fn ensure_core(config: &CoreConfig) -> Result<(), EnsureError> {
    let Some(binding) = config.library() else {
        return Ok(());
    };
    match config.session_info() {
        Ok(_) => return Ok(()),
        Err(CoreError::Api(error)) => {
            return Err(EnsureError::Runtime(describe_core_error(&error)));
        }
        Err(CoreError::Transport) => {}
    }

    let binary = core_binary().map_err(EnsureError::Config)?;
    let runtime = config.runtime_dir.as_path();
    ensure_runtime_dir(runtime).map_err(|_| {
        EnsureError::Runtime("failed to prepare Core runtime directory".to_string())
    })?;
    let log_path = runtime.join("core.log");
    let log_file = open_log(&log_path)
        .map_err(|_| EnsureError::Runtime("failed to open Core log".to_string()))?;
    let log_stdout = log_file
        .try_clone()
        .map_err(|_| EnsureError::Runtime("failed to prepare Core log".to_string()))?;
    let mut command = Command::new(&binary);
    command
        .arg("--library")
        .arg(&binding.dir)
        .arg("--runtime-dir")
        .arg(runtime)
        // Core never needs the adapter's session credential; do not leak it
        // into a longer-lived process environment.
        .env_remove("SHIORI_SESSION_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_stdout))
        .stderr(Stdio::from(log_file));
    configure_detached(&mut command);
    let mut child = Some(
        spawn_detached_child(&mut command)
            .map_err(|_| EnsureError::Runtime("failed to start shiori-core".to_string()))?,
    );
    let deadline = Instant::now() + START_TIMEOUT;
    let mut another_instance = false;
    loop {
        if let Some(process) = child.as_mut() {
            match process.try_wait() {
                Ok(Some(status)) => {
                    child = None;
                    if status.code() == Some(3) {
                        another_instance = true;
                    } else {
                        return Err(EnsureError::Runtime(format!(
                            "Core exited before becoming ready ({})",
                            describe_exit(status)
                        )));
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    detach_child(child.take());
                    return Err(EnsureError::Runtime(
                        "failed to check Core startup status".to_string(),
                    ));
                }
            }
        }
        match config.session_info() {
            Ok(_) => {
                detach_child(child.take());
                return Ok(());
            }
            Err(CoreError::Transport) => {}
            Err(CoreError::Api(error)) => {
                // A spawned Core is an independent daemon; another adapter may
                // already have adopted it after it became reachable. Do not
                // kill it because this adapter's own auth/library check failed.
                detach_child(child.take());
                return Err(EnsureError::Runtime(describe_core_error(&error)));
            }
        }
        if Instant::now() >= deadline {
            detach_child(child.take());
            let message = if another_instance {
                "Core is already running for this library but could not be reached; if it uses a custom runtime directory, set SHIORI_RUNTIME_DIR or --runtime-dir to match".to_string()
            } else {
                "timed out waiting for Core to become ready".to_string()
            };
            return Err(EnsureError::Runtime(message));
        }
        std::thread::sleep(READY_POLL);
    }
}

pub(crate) fn detach_child(child: Option<Child>) {
    if let Some(child) = child {
        spawn_reaper(child);
    }
}

fn spawn_reaper(mut child: Child) {
    let _ = std::thread::Builder::new()
        .name("shiori-core-reaper".to_string())
        .spawn(move || {
            let _ = child.wait();
        });
}

fn describe_core_error(error: &ApiError) -> String {
    match error.details.get("reason").and_then(Value::as_str) {
        Some(reason) if !error.message.is_empty() => format!("{} ({reason})", error.message),
        Some(reason) => reason.to_string(),
        None => error.message.clone(),
    }
}

pub(crate) fn describe_exit(status: std::process::ExitStatus) -> String {
    let Some(code) = status.code() else {
        return "terminated by signal".to_string();
    };
    let label = match code {
        1 => "internal error",
        2 => "invalid arguments",
        3 => "another Core instance is already running",
        4 => "library is incompatible or schema is not supported",
        5 => "permission denied",
        6 => "runtime or I/O error",
        _ => "unknown",
    };
    format!("exit code {code}: {label}")
}

pub(crate) fn ensure_runtime_dir(runtime: &Path) -> io::Result<()> {
    fs::create_dir_all(runtime)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = fs::metadata(runtime)?;
        if metadata.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(runtime, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

pub(crate) fn open_log(path: &Path) -> io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

pub(crate) fn core_binary() -> Result<PathBuf, String> {
    if let Some(binary) = env::var_os("SHIORI_CORE_BIN") {
        let path = PathBuf::from(binary);
        if path.is_file() {
            return Ok(path);
        }
        return Err("SHIORI_CORE_BIN does not point to a file".to_string());
    }
    let current = env::current_exe()
        .map_err(|_| "could not resolve the shiori-mcp executable path".to_string())?;
    let name = if cfg!(windows) {
        "shiori-core.exe"
    } else {
        "shiori-core"
    };
    let sibling = current
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(name);
    if sibling.is_file() {
        Ok(sibling)
    } else {
        Err("could not find shiori-core next to shiori-mcp; set SHIORI_CORE_BIN".to_string())
    }
}

pub(crate) fn configure_detached(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid` only detaches the freshly forked child into a new
        // session so Core outlives the adapter and the client that spawned it.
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

pub(crate) fn spawn_detached_child(command: &mut Command) -> io::Result<Child> {
    #[cfg(not(windows))]
    {
        command.spawn()
    }
    #[cfg(windows)]
    {
        windows_spawn::spawn(command)
    }
}

// A detached Core must not inherit the adapter's standard handles. On Windows,
// handles inherited from the MCP client's pipes stay open for Core's lifetime,
// so the client would wait for EOF even after the adapter exits.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_validation_reads_only_marker_and_requires_absolute_existing_library() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path().join("library");
        fs::create_dir_all(&dir).expect("create library dir");
        assert!(validate_library_dir("relative/library").is_err());
        assert!(validate_library_dir("  ").is_err());
        assert!(validate_library_dir(&dir.to_string_lossy()).is_err());
        fs::write(dir.join("library.json"), b"{not json").expect("write marker");
        assert!(validate_library_dir(&dir.to_string_lossy()).is_err());
        fs::write(dir.join("library.json"), b"{\"schema_version\":15}").expect("write marker");
        assert!(validate_library_dir(&dir.to_string_lossy()).is_err());
        fs::write(
            dir.join("library.json"),
            b"{\"library_id\":\"not-a-uuid\",\"schema_version\":15}",
        )
        .expect("write marker");
        assert!(validate_library_dir(&dir.to_string_lossy()).is_err());
        fs::write(
            dir.join("library.json"),
            b"{\"library_id\":\"018f4c2a-0000-7000-8000-0000000000ff\",\"schema_version\":15}",
        )
        .expect("write marker");
        let binding = validate_library_dir(&dir.to_string_lossy()).expect("valid library");
        assert_eq!(binding.library_id, "018f4c2a-0000-7000-8000-0000000000ff");
        assert_eq!(binding.dir, dir);
    }
}
