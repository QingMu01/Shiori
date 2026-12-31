//! Resolution and validation of the directories and binaries the Core process
//! needs: library / runtime path arguments, overlap checks, the `shiori-core`
//! lookup and the desktop configuration directory.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use shiori_api::{AdminServerInfo, ApiError, ErrorCode};
use tauri::Manager;

use super::errors::{internal_error, invalid_request};

pub(crate) fn find_core_binary() -> Result<PathBuf, ApiError> {
    let current_exe = std::env::current_exe().ok();
    let env_override = std::env::var_os("SHIORI_CORE_BIN")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    // Environment override is a development aid only; release builds use the
    // sibling binary shipped alongside the desktop executable.
    locate_core_binary(
        current_exe.as_deref(),
        env_override.as_deref(),
        cfg!(debug_assertions),
    )
}
pub(crate) fn locate_core_binary(
    current_exe: Option<&Path>,
    env_override: Option<&Path>,
    allow_env_override: bool,
) -> Result<PathBuf, ApiError> {
    let expected_name = core_binary_name();
    if allow_env_override && let Some(path) = env_override {
        let valid_name = path.file_name().and_then(|name| name.to_str()) == Some(expected_name);
        if !valid_name || !path.is_file() {
            return Err(ApiError::new(
                ErrorCode::Internal,
                format!(
                    "SHIORI_CORE_BIN must point to a {expected_name} executable file: {}",
                    path.display()
                ),
            )
            .with_detail("reason", "binary_not_found")
            .with_detail("source", "SHIORI_CORE_BIN")
            .with_detail("configured_path", path.display().to_string()));
        }
        return Ok(path.to_path_buf());
    }
    let expected = current_exe
        .and_then(Path::parent)
        .map(|parent| parent.join(expected_name));
    if let Some(sibling) = &expected
        && sibling.is_file()
    {
        return Ok(sibling.clone());
    }
    let message = match &expected {
        Some(sibling) => format!(
            "could not find {expected_name} next to the desktop executable (expected at {})",
            sibling.display()
        ),
        None => {
            format!("could not locate the desktop executable directory to find {expected_name}")
        }
    };
    let mut error = ApiError::new(ErrorCode::Internal, message)
        .with_detail("reason", "binary_not_found")
        .with_detail("expected_name", expected_name);
    if let Some(sibling) = expected {
        error = error.with_detail("expected_path", sibling.display().to_string());
    }
    Err(error)
}
pub(crate) fn core_binary_name() -> &'static str {
    if cfg!(windows) {
        "shiori-core.exe"
    } else {
        "shiori-core"
    }
}
pub(crate) fn parse_absolute_dir(value: &str, field: &str) -> Result<PathBuf, ApiError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(invalid_request(
            "missing_field",
            field,
            format!("{field} is required"),
        ));
    }
    if trimmed.contains('\0') {
        return Err(invalid_request(
            "invalid_value",
            field,
            format!("{field} contains an invalid character"),
        ));
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(invalid_request(
            "not_absolute",
            field,
            format!("{field} must be an absolute path"),
        ));
    }
    Ok(path)
}
pub(crate) fn parse_optional_absolute_dir(
    value: Option<&str>,
    field: &str,
) -> Result<Option<PathBuf>, ApiError> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        Some(trimmed) => parse_absolute_dir(trimmed, field).map(Some),
        None => Ok(None),
    }
}
pub(crate) fn resolve_start_runtime_dir(explicit: Option<&str>) -> Result<PathBuf, ApiError> {
    if let Some(path) = parse_optional_absolute_dir(explicit, "runtime_dir")? {
        return Ok(path);
    }
    let dir = resolve_runtime_dir(None);
    if !dir.is_absolute() {
        return Err(invalid_request(
            "not_absolute",
            "runtime_dir",
            format!(
                "resolved runtime directory is not absolute: {}",
                dir.display()
            ),
        ));
    }
    Ok(dir)
}
pub(crate) fn check_paths(library: &Path, runtime: &Path) -> Result<(), ApiError> {
    let overlap = paths_overlap(library, runtime).map_err(|error| {
        internal_error(
            "path_check_failed",
            format!("failed to compare library and runtime paths: {error}"),
        )
    })?;
    if overlap {
        return Err(invalid_request(
            "paths_overlap",
            "runtime_dir",
            "runtime directory must not overlap library directory",
        )
        .with_detail("library_dir", library.display().to_string())
        .with_detail("runtime_dir", runtime.display().to_string()));
    }
    Ok(())
}
fn canonicalize_lenient(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut current = absolute.as_path();
    let mut suffix: Vec<OsString> = Vec::new();
    loop {
        match fs::canonicalize(current) {
            Ok(mut base) => {
                for component in suffix.iter().rev() {
                    base.push(component);
                }
                return Ok(base);
            }
            Err(_) => {
                let Some(name) = current.file_name() else {
                    return Ok(absolute);
                };
                suffix.push(name.to_os_string());
                let Some(parent) = current.parent() else {
                    return Ok(absolute);
                };
                current = parent;
            }
        }
    }
}
/// Returns true when either canonical path equals or contains the other.
pub(crate) fn paths_overlap(left: &Path, right: &Path) -> io::Result<bool> {
    let left = canonicalize_lenient(left)?;
    let right = canonicalize_lenient(right)?;
    Ok(left.starts_with(&right) || right.starts_with(&left))
}
pub(crate) fn same_path(left: &Path, right: &Path) -> bool {
    match (canonicalize_lenient(left), canonicalize_lenient(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}
/// Stable map key for a runtime/library path across symlinked or relative
/// spellings, matching how `same_path` compares paths.
pub(crate) fn normalized_path_key(path: &Path) -> String {
    match canonicalize_lenient(path) {
        Ok(path) => path.to_string_lossy().into_owned(),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}
pub(crate) fn already_running_error(runtime: &Path, info: &AdminServerInfo) -> ApiError {
    let runtime_dir = if info.runtime_dir.is_empty() {
        runtime.display().to_string()
    } else {
        info.runtime_dir.clone()
    };
    ApiError::new(
        ErrorCode::Conflict,
        format!(
            "a Core is already running for runtime {runtime_dir} (library {})",
            info.library_path
        ),
    )
    .with_detail("reason", "already_running")
    .with_detail("runtime_dir", runtime_dir)
    .with_detail("library_path", info.library_path.clone())
}

pub(crate) fn display_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
pub(crate) fn resolve_app_config_dir(app: &tauri::AppHandle) -> PathBuf {
    if let Ok(dir) = app.path().app_config_dir()
        && !dir.as_os_str().is_empty()
    {
        return dir;
    }
    fallback_app_config_dir()
}
#[cfg(windows)]
fn fallback_app_config_dir() -> PathBuf {
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|value| !value.is_empty()) {
        return PathBuf::from(appdata).join("dev.shiori.desktop");
    }
    std::env::temp_dir().join("shiori-desktop-config")
}
#[cfg(not(windows))]
fn fallback_app_config_dir() -> PathBuf {
    if let Some(config_home) = std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty())
    {
        return PathBuf::from(config_home).join("dev.shiori.desktop");
    }
    if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(home)
            .join(".config")
            .join("dev.shiori.desktop");
    }
    std::env::temp_dir().join("shiori-desktop-config")
}
/// Argument → `SHIORI_RUNTIME_DIR` → platform default, identical to the CLI so
/// that a Core started with `shiori core start` is found without configuration.
pub(crate) fn resolve_runtime_dir(explicit: Option<&str>) -> PathBuf {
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
pub(crate) fn default_runtime_dir() -> PathBuf {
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
        if let Some(dir) = std::env::var_os("LOCALAPPDATA")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("Shiori").join("runtime");
        }
        std::env::temp_dir().join("shiori-runtime")
    }
}
