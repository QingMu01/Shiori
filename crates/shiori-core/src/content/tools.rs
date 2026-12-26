//! Controlled external tool probing and execution (no shell, bounded time and
//! output, sanitized environment).

use std::ffi::OsString;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::{ApiError, ContentToolView, TimedToolRef};

pub const DEFAULT_TOOL_TIMEOUT_MS: u64 = 15_000;
pub const TOOL_PROBE_TIMEOUT_MS: u64 = 5_000;
pub const MAX_TOOL_STDERR_BYTES: u64 = 64 * 1024;
pub const MAX_TOOL_VERSION_OUTPUT_BYTES: u64 = 16 * 1024;
const MAX_TOOL_STDERR_DISK_BYTES: u64 = MAX_TOOL_STDERR_BYTES * 16;
const MAX_TOOL_VERSION_DISK_BYTES: u64 = MAX_TOOL_VERSION_OUTPUT_BYTES * 4;

#[derive(Debug, Clone)]
pub struct ToolProbe {
    pub id: String,
    pub path: Option<PathBuf>,
    pub version: Option<String>,
}

impl ToolProbe {
    pub fn available(&self) -> bool {
        self.path.is_some()
    }

    pub fn view(&self, required: bool) -> ContentToolView {
        ContentToolView {
            id: self.id.clone(),
            required,
            available: self.available(),
            version: self.version.clone(),
        }
    }
}

fn executable_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

pub fn find_executable(name: &str) -> Option<PathBuf> {
    let file_name = executable_name(name);
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(&file_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[derive(Debug)]
pub struct ToolFailure {
    pub timed_out: bool,
    pub output_too_large: bool,
    pub status: Option<i32>,
    pub stderr: String,
    pub message: String,
}

#[derive(Debug)]
pub struct ToolOutput {
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub status: i32,
}

fn read_bounded(path: &Path, max_bytes: u64) -> Result<(Vec<u8>, bool), String> {
    let mut file = File::open(path).map_err(|error| error.to_string())?;
    let length = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    if length > max_bytes {
        return Ok((Vec::new(), true));
    }
    let mut data = Vec::with_capacity(length.min(max_bytes) as usize);
    let mut buffer = [0u8; 32 * 1024];
    let mut total = 0u64;
    loop {
        let read = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > max_bytes {
            return Ok((Vec::new(), true));
        }
        data.extend_from_slice(&buffer[..read]);
    }
    Ok((data, false))
}

fn file_exceeds(path: &Path, limit: u64) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.len() > limit)
        .unwrap_or(false)
}

fn stop_child(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn probe_version_output(binary: &Path, flag: &str) -> Option<String> {
    probe_version_output_with_timeout(binary, flag, TOOL_PROBE_TIMEOUT_MS)
}

fn probe_version_output_with_timeout(binary: &Path, flag: &str, timeout_ms: u64) -> Option<String> {
    let temp = std::env::temp_dir().join(format!("shiori-probe-{}", uuid::Uuid::new_v4()));
    if std::fs::create_dir_all(&temp).is_err() {
        return None;
    }
    let result = (|| -> Option<String> {
        let out_path = temp.join("stdout");
        let err_path = temp.join("stderr");
        let out = File::create(&out_path).ok()?;
        let err = File::create(&err_path).ok()?;
        let mut command = Command::new(binary);
        command
            .arg(flag)
            .stdin(Stdio::null())
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err))
            .env_clear()
            .current_dir(&temp);
        let mut child = command.spawn().ok()?;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut timed_out = false;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        stop_child(&mut child);
                        timed_out = true;
                        break;
                    }
                    if file_exceeds(&out_path, MAX_TOOL_VERSION_DISK_BYTES)
                        || file_exceeds(&err_path, MAX_TOOL_VERSION_DISK_BYTES)
                    {
                        stop_child(&mut child);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => {
                    stop_child(&mut child);
                    break;
                }
            }
        }
        if timed_out {
            return None;
        }
        let mut combined = Vec::new();
        if let Ok((data, false)) = read_bounded(&out_path, MAX_TOOL_VERSION_OUTPUT_BYTES) {
            combined.extend_from_slice(&data);
        }
        if let Ok((data, false)) = read_bounded(&err_path, MAX_TOOL_VERSION_OUTPUT_BYTES) {
            if !combined.is_empty() {
                combined.push(b'\n');
            }
            combined.extend_from_slice(&data);
        }
        let text = String::from_utf8_lossy(&combined).trim().to_string();
        if text.is_empty() { None } else { Some(text) }
    })();
    let _ = std::fs::remove_dir_all(&temp);
    result
}

/// Probes an external tool by locating it on PATH and recording its actual
/// version string from `--version` or `-v`.
pub fn probe_tool(id: &str, version_flag: &str) -> ToolProbe {
    let Some(path) = find_executable(id) else {
        return ToolProbe {
            id: id.to_string(),
            path: None,
            version: None,
        };
    };
    let raw = probe_version_output(&path, version_flag);
    let version = raw.as_deref().and_then(parse_version_line);
    ToolProbe {
        id: id.to_string(),
        path: Some(path),
        version,
    }
}

pub fn parse_version_line(raw: &str) -> Option<String> {
    let first = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if first.is_empty() {
        return None;
    }
    // Prefer the first line that mentions a version or a tool name + number.
    let line = raw
        .lines()
        .map(str::trim)
        .find(|line| {
            let lower = line.to_ascii_lowercase();
            lower.contains("version") || lower.contains("unzip ")
        })
        .unwrap_or(first);
    let cleaned = line
        .trim_start_matches(|c: char| !c.is_ascii_alphanumeric())
        .trim()
        .to_string();
    if cleaned.is_empty() {
        Some(first.chars().take(128).collect())
    } else {
        Some(cleaned.chars().take(160).collect())
    }
}

pub fn probe_pdftotext() -> ToolProbe {
    probe_tool("pdftotext", "-v")
}

pub fn probe_unzip() -> ToolProbe {
    probe_tool("unzip", "-v")
}

/// Probed identity and capabilities of one external media tool. The
/// derivation cache records the binary path, size and mtime so a changed
/// binary invalidates the cached probe without writing authoritative tables.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaToolInfo {
    pub id: String,
    pub available: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub size_bytes: Option<u64>,
    pub mtime_secs: Option<i64>,
    #[serde(default)]
    pub capabilities: Value,
}

impl MediaToolInfo {
    pub fn view(&self, required: bool) -> ContentToolView {
        ContentToolView {
            id: self.id.clone(),
            required,
            available: self.available,
            version: self.version.clone(),
        }
    }

    pub fn tool_ref(&self) -> Option<TimedToolRef> {
        self.version.as_ref().map(|version| TimedToolRef {
            id: self.id.clone(),
            version: version.clone(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaTools {
    pub ffmpeg: MediaToolInfo,
    pub ffprobe: MediaToolInfo,
}

impl MediaTools {
    pub fn tool_views(&self) -> Vec<ContentToolView> {
        vec![self.ffmpeg.view(true), self.ffprobe.view(true)]
    }

    pub fn tool_refs(&self) -> Vec<TimedToolRef> {
        let mut refs = Vec::new();
        if let Some(tool) = self.ffmpeg.tool_ref() {
            refs.push(tool);
        }
        if let Some(tool) = self.ffprobe.tool_ref() {
            refs.push(tool);
        }
        refs
    }

    pub fn ffmpeg_available(&self) -> bool {
        self.ffmpeg.available
    }

    pub fn ffprobe_available(&self) -> bool {
        self.ffprobe.available
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MediaToolsCache {
    schema: u32,
    ffmpeg: MediaToolInfo,
    ffprobe: MediaToolInfo,
}

fn ffmpeg_version(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    let index = lower.find("version ")?;
    let rest = &raw[index + "version ".len()..];
    let token = rest.split_whitespace().next()?.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.chars().take(64).collect())
    }
}

fn binary_metadata(path: &Path) -> (Option<u64>, Option<i64>) {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let size = Some(meta.len());
            let mtime = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs() as i64);
            (size, mtime)
        }
        Err(_) => (None, None),
    }
}

fn probe_media_tool(id: &str, temp_dir: &Path) -> MediaToolInfo {
    let Some(path) = find_executable(id) else {
        return MediaToolInfo {
            id: id.to_string(),
            available: false,
            path: None,
            version: None,
            size_bytes: None,
            mtime_secs: None,
            capabilities: json!({"available": false}),
        };
    };
    let (size_bytes, mtime_secs) = binary_metadata(&path);
    let version = probe_version_output_with_timeout(&path, "-version", TOOL_PROBE_TIMEOUT_MS)
        .and_then(|raw| ffmpeg_version(&raw).or_else(|| parse_version_line(&raw)));
    let capabilities = if id == "ffmpeg" {
        let mut encoders = serde_json::Map::new();
        if let Ok(output) = run_tool(
            &path,
            &["-hide_banner".into(), "-encoders".into()],
            temp_dir,
            TOOL_PROBE_TIMEOUT_MS,
            256 * 1024,
        ) && output.status == 0
        {
            let text = String::from_utf8_lossy(&output.stdout);
            for name in ["png", "ffv1", "libx264", "pcm_s16le"] {
                let present = text.lines().any(|line| {
                    let mut parts = line.split_whitespace();
                    let _flags = parts.next();
                    matches!(parts.next(), Some(found) if found == name)
                });
                encoders.insert(name.to_string(), json!(present));
            }
        }
        json!({
            "available": true,
            "input_decode": true,
            "rawvideo_output": true,
            "encoders": encoders,
        })
    } else {
        json!({
            "available": true,
            "show_streams": true,
            "show_frames": true,
        })
    };
    MediaToolInfo {
        id: id.to_string(),
        available: true,
        path: Some(path.to_string_lossy().into_owned()),
        version,
        size_bytes,
        mtime_secs,
        capabilities,
    }
}

fn media_tool_cache_valid(info: &MediaToolInfo) -> bool {
    let current = find_executable(&info.id);
    match (&info.path, current) {
        (Some(cached), Some(found)) => {
            let cached_path = Path::new(cached);
            if cached_path != found {
                return false;
            }
            let (size, mtime) = binary_metadata(&found);
            size == info.size_bytes && mtime == info.mtime_secs
        }
        (None, None) => true,
        _ => false,
    }
}

fn media_tools_cache_path(library_root: &Path) -> PathBuf {
    library_root.join("derived").join("media-tools.json")
}

fn read_media_tools_cache(library_root: &Path) -> Option<MediaTools> {
    let path = media_tools_cache_path(library_root);
    let bytes = std::fs::read(&path).ok()?;
    let cache: MediaToolsCache = serde_json::from_slice(&bytes).ok()?;
    if cache.schema != 1
        || cache.ffmpeg.id != "ffmpeg"
        || cache.ffprobe.id != "ffprobe"
        || !media_tool_cache_valid(&cache.ffmpeg)
        || !media_tool_cache_valid(&cache.ffprobe)
    {
        return None;
    }
    Some(MediaTools {
        ffmpeg: cache.ffmpeg,
        ffprobe: cache.ffprobe,
    })
}

fn write_media_tools_cache(library_root: &Path, tools: &MediaTools) {
    let path = media_tools_cache_path(library_root);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let cache = MediaToolsCache {
        schema: 1,
        ffmpeg: tools.ffmpeg.clone(),
        ffprobe: tools.ffprobe.clone(),
    };
    if let Ok(bytes) = serde_json::to_vec(&cache) {
        let _ = crate::storage::fsutil::write_atomic_private(&path, &bytes);
    }
}

/// Probes `ffmpeg` and `ffprobe` identity, version and capabilities. When a
/// library root is available the result is cached in `derived/media-tools.json`
/// and invalidated when the binary path/size/mtime changes or PATH changes.
pub fn probe_media_tools(library_root: Option<&Path>) -> MediaTools {
    if let Some(root) = library_root
        && let Some(cached) = read_media_tools_cache(root)
    {
        return cached;
    }
    let temp = std::env::temp_dir().join(format!("shiori-media-probe-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::create_dir_all(&temp);
    let tools = MediaTools {
        ffmpeg: probe_media_tool("ffmpeg", &temp),
        ffprobe: probe_media_tool("ffprobe", &temp),
    };
    let _ = std::fs::remove_dir_all(&temp);
    if let Some(root) = library_root {
        write_media_tools_cache(root, &tools);
    }
    tools
}

/// Runs a tool with an argument array (never through a shell), isolated
/// environment, timeout and bounded output captured to temporary files.
pub fn run_tool(
    binary: &Path,
    args: &[OsString],
    temp_dir: &Path,
    timeout_ms: u64,
    max_output_bytes: u64,
) -> Result<ToolOutput, ToolFailure> {
    run_tool_monitored(binary, args, temp_dir, timeout_ms, max_output_bytes, &[])
}

pub fn run_tool_monitored(
    binary: &Path,
    args: &[OsString],
    temp_dir: &Path,
    timeout_ms: u64,
    max_output_bytes: u64,
    monitored: &[(&Path, u64)],
) -> Result<ToolOutput, ToolFailure> {
    let unique = uuid::Uuid::new_v4().to_string();
    let _ = std::fs::create_dir_all(temp_dir);
    let work_dir = temp_dir.join(format!("tool-{unique}"));
    let _ = std::fs::create_dir_all(&work_dir);
    let stdout_path = work_dir.join("stdout");
    let stderr_path = work_dir.join("stderr");
    let cleanup = |work_dir: &Path| {
        let _ = std::fs::remove_dir_all(work_dir);
    };
    let stdout_file = match File::create(&stdout_path) {
        Ok(file) => file,
        Err(error) => {
            cleanup(&work_dir);
            return Err(ToolFailure {
                timed_out: false,
                output_too_large: false,
                status: None,
                stderr: String::new(),
                message: format!("failed to create tool stdout file: {error}"),
            });
        }
    };
    let stderr_file = match File::create(&stderr_path) {
        Ok(file) => file,
        Err(error) => {
            cleanup(&work_dir);
            return Err(ToolFailure {
                timed_out: false,
                output_too_large: false,
                status: None,
                stderr: String::new(),
                message: format!("failed to create tool stderr file: {error}"),
            });
        }
    };
    let mut command = Command::new(binary);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .env_clear()
        .current_dir(&work_dir);
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    if cfg!(windows) {
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
    } else {
        command.env("LC_ALL", "C");
        command.env("LANG", "C");
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            cleanup(&work_dir);
            return Err(ToolFailure {
                timed_out: false,
                output_too_large: false,
                status: None,
                stderr: String::new(),
                message: format!("failed to start tool: {error}"),
            });
        }
    };
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    stop_child(&mut child);
                    break None;
                }
                let output_exceeded = file_exceeds(&stdout_path, max_output_bytes)
                    || file_exceeds(&stderr_path, MAX_TOOL_STDERR_DISK_BYTES)
                    || monitored
                        .iter()
                        .any(|(path, limit)| file_exceeds(path, *limit));
                if output_exceeded {
                    let _ = child.kill();
                    let status = child.wait().ok();
                    cleanup(&work_dir);
                    return Err(ToolFailure {
                        timed_out: false,
                        output_too_large: true,
                        status: status.and_then(|status| status.code()),
                        stderr: String::new(),
                        message: "tool output exceeds the configured limit".to_string(),
                    });
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => {
                cleanup(&work_dir);
                return Err(ToolFailure {
                    timed_out: false,
                    output_too_large: false,
                    status: None,
                    stderr: String::new(),
                    message: format!("failed to wait for tool: {error}"),
                });
            }
        }
    };
    if file_exceeds(&stderr_path, MAX_TOOL_STDERR_DISK_BYTES) {
        cleanup(&work_dir);
        return Err(ToolFailure {
            timed_out: false,
            output_too_large: true,
            status: status.and_then(|status| status.code()),
            stderr: String::new(),
            message: "tool output exceeds the configured limit".to_string(),
        });
    }
    let stderr = match read_bounded(&stderr_path, MAX_TOOL_STDERR_BYTES) {
        Ok((bytes, false)) => String::from_utf8_lossy(&bytes).trim().to_string(),
        Ok((_, true)) => "stderr truncated".to_string(),
        Err(error) => error,
    };
    let Some(status) = status else {
        cleanup(&work_dir);
        return Err(ToolFailure {
            timed_out: true,
            output_too_large: false,
            status: None,
            stderr,
            message: "tool execution timed out".to_string(),
        });
    };
    let stdout_bytes = match read_bounded(&stdout_path, max_output_bytes.saturating_add(1)) {
        Ok((_bytes, true)) => {
            cleanup(&work_dir);
            return Err(ToolFailure {
                timed_out: false,
                output_too_large: true,
                status: status.code(),
                stderr,
                message: "tool output exceeds the configured limit".to_string(),
            });
        }
        Ok((bytes, false)) => bytes,
        Err(error) => {
            cleanup(&work_dir);
            return Err(ToolFailure {
                timed_out: false,
                output_too_large: false,
                status: status.code(),
                stderr: String::new(),
                message: format!("failed to read tool output: {error}"),
            });
        }
    };
    if stdout_bytes.len() as u64 > max_output_bytes {
        cleanup(&work_dir);
        return Err(ToolFailure {
            timed_out: false,
            output_too_large: true,
            status: status.code(),
            stderr,
            message: "tool output exceeds the configured limit".to_string(),
        });
    }
    cleanup(&work_dir);
    Ok(ToolOutput {
        stdout: stdout_bytes,
        stderr,
        status: status.code().unwrap_or(-1),
    })
}

#[derive(Debug)]
pub struct ToolStreamOutput {
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub status: i32,
}

/// Runs a tool while streaming stdout into a bounded in-memory buffer. Used
/// for ffprobe JSON and rawvideo frame extraction where output size is known
/// or must stay bounded.
pub fn run_tool_streaming(
    binary: &Path,
    args: &[OsString],
    temp_dir: &Path,
    timeout_ms: u64,
    max_stdout_bytes: u64,
) -> Result<ToolStreamOutput, ToolFailure> {
    let unique = uuid::Uuid::new_v4().to_string();
    let _ = std::fs::create_dir_all(temp_dir);
    let work_dir = temp_dir.join(format!("stream-{unique}"));
    let _ = std::fs::create_dir_all(&work_dir);
    let stderr_path = work_dir.join("stderr");
    let cleanup = |work_dir: &Path| {
        let _ = std::fs::remove_dir_all(work_dir);
    };
    let stderr_file = match File::create(&stderr_path) {
        Ok(file) => file,
        Err(error) => {
            cleanup(&work_dir);
            return Err(ToolFailure {
                timed_out: false,
                output_too_large: false,
                status: None,
                stderr: String::new(),
                message: format!("failed to create tool stderr file: {error}"),
            });
        }
    };
    let mut command = Command::new(binary);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(stderr_file))
        .env_clear()
        .current_dir(&work_dir);
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    if cfg!(windows) {
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
    } else {
        command.env("LC_ALL", "C");
        command.env("LANG", "C");
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            cleanup(&work_dir);
            return Err(ToolFailure {
                timed_out: false,
                output_too_large: false,
                status: None,
                stderr: String::new(),
                message: format!("failed to start tool: {error}"),
            });
        }
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        cleanup(&work_dir);
        return Err(ToolFailure {
            timed_out: false,
            output_too_large: false,
            status: None,
            stderr: String::new(),
            message: "failed to capture tool stdout".to_string(),
        });
    };
    let exceeded = Arc::new(AtomicBool::new(false));
    let reader_exceeded = exceeded.clone();
    let reader = std::thread::spawn(move || -> Vec<u8> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 64 * 1024];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    let new_len = buffer.len().saturating_add(read);
                    if new_len as u64 > max_stdout_bytes {
                        reader_exceeded.store(true, Ordering::SeqCst);
                        break;
                    }
                    buffer.extend_from_slice(&chunk[..read]);
                }
                Err(_) => {
                    reader_exceeded.store(true, Ordering::SeqCst);
                    break;
                }
            }
        }
        buffer
    });
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut timed_out = false;
    let mut output_exceeded = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    stop_child(&mut child);
                    timed_out = true;
                    break None;
                }
                if exceeded.load(Ordering::SeqCst)
                    || file_exceeds(&stderr_path, MAX_TOOL_STDERR_DISK_BYTES)
                {
                    stop_child(&mut child);
                    output_exceeded = true;
                    break None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => {
                stop_child(&mut child);
                cleanup(&work_dir);
                return Err(ToolFailure {
                    timed_out: false,
                    output_too_large: false,
                    status: None,
                    stderr: String::new(),
                    message: format!("failed to wait for tool: {error}"),
                });
            }
        }
    };
    let stdout_bytes = reader.join().unwrap_or_default();
    if timed_out {
        let stderr = match read_bounded(&stderr_path, MAX_TOOL_STDERR_BYTES) {
            Ok((bytes, false)) => String::from_utf8_lossy(&bytes).trim().to_string(),
            _ => String::new(),
        };
        cleanup(&work_dir);
        return Err(ToolFailure {
            timed_out: true,
            output_too_large: false,
            status: None,
            stderr,
            message: "tool execution timed out".to_string(),
        });
    }
    let stderr = match read_bounded(&stderr_path, MAX_TOOL_STDERR_BYTES) {
        Ok((bytes, false)) => String::from_utf8_lossy(&bytes).trim().to_string(),
        Ok((_, true)) => "stderr truncated".to_string(),
        Err(error) => error,
    };
    if output_exceeded
        || exceeded.load(Ordering::SeqCst)
        || stdout_bytes.len() as u64 > max_stdout_bytes
    {
        cleanup(&work_dir);
        return Err(ToolFailure {
            timed_out: false,
            output_too_large: true,
            status: status.and_then(|status| status.code()),
            stderr,
            message: "tool output exceeds the configured limit".to_string(),
        });
    }
    cleanup(&work_dir);
    Ok(ToolStreamOutput {
        stdout: stdout_bytes,
        stderr,
        status: status.and_then(|status| status.code()).unwrap_or(-1),
    })
}

#[derive(Debug)]
pub enum RawFrameStreamError {
    Tool(ToolFailure),
    Checkpoint(ApiError),
    Callback(ApiError),
    InvalidStream(String),
}

/// Runs a tool that emits fixed-size raw frames on stdout and forwards each
/// completed frame to `on_frame` while keeping only a bounded window in
/// memory. The callback may consume and drop each frame before the next one is
/// read; cancellation is polled even while the tool is decoding.
#[allow(clippy::too_many_arguments)]
pub fn run_tool_raw_frames<C, F>(
    binary: &Path,
    args: &[OsString],
    temp_dir: &Path,
    timeout_ms: u64,
    frame_bytes: usize,
    max_frames: usize,
    mut checkpoint: C,
    mut on_frame: F,
) -> Result<usize, RawFrameStreamError>
where
    C: FnMut() -> Result<(), ApiError>,
    F: FnMut(Vec<u8>) -> Result<(), ApiError>,
{
    if frame_bytes == 0 || max_frames == 0 {
        return Err(RawFrameStreamError::InvalidStream(
            "invalid raw frame stream limits".to_string(),
        ));
    }
    let unique = uuid::Uuid::new_v4().to_string();
    let _ = std::fs::create_dir_all(temp_dir);
    let work_dir = temp_dir.join(format!("frames-{unique}"));
    let _ = std::fs::create_dir_all(&work_dir);
    let stderr_path = work_dir.join("stderr");
    let cleanup = |work_dir: &Path| {
        let _ = std::fs::remove_dir_all(work_dir);
    };
    let stderr_file = match File::create(&stderr_path) {
        Ok(file) => file,
        Err(error) => {
            cleanup(&work_dir);
            return Err(RawFrameStreamError::Tool(ToolFailure {
                timed_out: false,
                output_too_large: false,
                status: None,
                stderr: String::new(),
                message: format!("failed to create tool stderr file: {error}"),
            }));
        }
    };
    let mut command = Command::new(binary);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(stderr_file))
        .env_clear()
        .current_dir(&work_dir);
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    if cfg!(windows) {
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
    } else {
        command.env("LC_ALL", "C");
        command.env("LANG", "C");
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            cleanup(&work_dir);
            return Err(RawFrameStreamError::Tool(ToolFailure {
                timed_out: false,
                output_too_large: false,
                status: None,
                stderr: String::new(),
                message: format!("failed to start tool: {error}"),
            }));
        }
    };
    let Some(mut stdout) = child.stdout.take() else {
        stop_child(&mut child);
        cleanup(&work_dir);
        return Err(RawFrameStreamError::Tool(ToolFailure {
            timed_out: false,
            output_too_large: false,
            status: None,
            stderr: String::new(),
            message: "failed to capture tool stdout".to_string(),
        }));
    };
    let (sender, receiver) = mpsc::sync_channel::<Vec<u8>>(1);
    let reader = std::thread::spawn(move || -> Result<usize, String> {
        let mut count = 0usize;
        let mut buffer = vec![0u8; frame_bytes];
        let mut filled = 0usize;
        let mut chunk = [0u8; 64 * 1024];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    let mut offset = 0usize;
                    while offset < read {
                        let take = (frame_bytes - filled).min(read - offset);
                        buffer[filled..filled + take]
                            .copy_from_slice(&chunk[offset..offset + take]);
                        filled += take;
                        offset += take;
                        if filled == frame_bytes {
                            count += 1;
                            if count > max_frames {
                                return Err("tool produced more frames than requested".to_string());
                            }
                            let frame = std::mem::replace(&mut buffer, vec![0u8; frame_bytes]);
                            filled = 0;
                            if sender.send(frame).is_err() {
                                return Ok(count);
                            }
                        }
                    }
                }
                Err(_) => return Err("failed to read tool frame output".to_string()),
            }
        }
        if filled != 0 {
            return Err("tool produced a truncated raw frame".to_string());
        }
        Ok(count)
    });
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut received = 0usize;
    let mut timed_out = false;
    let mut output_exceeded = false;
    let mut status = None;
    let mut pending_error: Option<RawFrameStreamError> = None;
    loop {
        if let Err(error) = checkpoint() {
            stop_child(&mut child);
            pending_error = Some(RawFrameStreamError::Checkpoint(error));
            break;
        }
        if Instant::now() >= deadline {
            stop_child(&mut child);
            timed_out = true;
            break;
        }
        if file_exceeds(&stderr_path, MAX_TOOL_STDERR_DISK_BYTES) {
            stop_child(&mut child);
            output_exceeded = true;
            break;
        }
        match child.try_wait() {
            Ok(Some(exit)) => status = Some(exit),
            Ok(None) => {}
            Err(error) => {
                stop_child(&mut child);
                pending_error = Some(RawFrameStreamError::Tool(ToolFailure {
                    timed_out: false,
                    output_too_large: false,
                    status: None,
                    stderr: String::new(),
                    message: format!("failed to wait for tool: {error}"),
                }));
                break;
            }
        }
        match receiver.recv_timeout(Duration::from_millis(10)) {
            Ok(frame) => {
                if received >= max_frames {
                    stop_child(&mut child);
                    pending_error = Some(RawFrameStreamError::InvalidStream(
                        "tool produced more frames than requested".to_string(),
                    ));
                    break;
                }
                received += 1;
                if let Err(error) = on_frame(frame) {
                    stop_child(&mut child);
                    pending_error = Some(RawFrameStreamError::Callback(error));
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(receiver);
    let reader_result = reader
        .join()
        .unwrap_or_else(|_| Err("tool frame reader thread panicked".to_string()));
    let stderr = match read_bounded(&stderr_path, MAX_TOOL_STDERR_BYTES) {
        Ok((bytes, false)) => String::from_utf8_lossy(&bytes).trim().to_string(),
        Ok((_, true)) => "stderr truncated".to_string(),
        Err(error) => error,
    };
    cleanup(&work_dir);
    if let Some(error) = pending_error {
        return Err(error);
    }
    if timed_out {
        return Err(RawFrameStreamError::Tool(ToolFailure {
            timed_out: true,
            output_too_large: false,
            status: None,
            stderr,
            message: "tool execution timed out".to_string(),
        }));
    }
    if output_exceeded {
        return Err(RawFrameStreamError::Tool(ToolFailure {
            timed_out: false,
            output_too_large: true,
            status: status.and_then(|status| status.code()),
            stderr,
            message: "tool output exceeds the configured limit".to_string(),
        }));
    }
    if let Some(exit) = status
        && !exit.success()
    {
        return Err(RawFrameStreamError::Tool(ToolFailure {
            timed_out: false,
            output_too_large: false,
            status: exit.code(),
            stderr,
            message: format!("tool exited with status {}", exit.code().unwrap_or(-1)),
        }));
    }
    match reader_result {
        Ok(count) => {
            if count != received {
                return Err(RawFrameStreamError::InvalidStream(
                    "tool frame stream ended inconsistently".to_string(),
                ));
            }
            Ok(count)
        }
        Err(message) => Err(RawFrameStreamError::InvalidStream(message)),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        // Publish via rename so concurrent fork/exec in other tests cannot
        // inherit a write descriptor for the final executable path.
        let temp = dir.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4()));
        let path = dir.join(name);
        std::fs::write(&temp, body).expect("write script");
        let mut permissions = std::fs::metadata(&temp).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&temp, permissions).expect("chmod");
        std::fs::rename(&temp, &path).expect("publish script");
        path
    }

    #[test]
    fn run_tool_enforces_timeout_and_runtime_output_limit() {
        let temp = std::env::temp_dir().join(format!("shiori-tools-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp).expect("temp dir");
        let _guard = TempDirGuard(temp.clone());
        let timeout_script = write_script(&temp, "slow.sh", "#!/bin/sh\nexec sleep 5\n");
        let started = Instant::now();
        let failure =
            run_tool(&timeout_script, &[], &temp, 150, 1024).expect_err("timeout expected");
        assert!(failure.timed_out, "{failure:?}");
        assert!(started.elapsed() < Duration::from_secs(3));

        let noisy_script = write_script(
            &temp,
            "noisy.sh",
            "#!/bin/sh\ni=0\nwhile [ \"$i\" -lt 200 ]; do\n  printf '0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcdefghijklmnopqrstuvwxyz\\n'\n  i=$((i+1))\ndone\nexec sleep 5\n",
        );
        let started = Instant::now();
        let failure =
            run_tool(&noisy_script, &[], &temp, 10_000, 1024).expect_err("output limit expected");
        assert!(failure.output_too_large, "{failure:?}");
        assert!(!failure.timed_out, "{failure:?}");
        assert!(started.elapsed() < Duration::from_secs(3));
        let leftovers: Vec<_> = std::fs::read_dir(&temp)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("tool-"))
            .collect();
        assert!(leftovers.is_empty(), "tool work dirs left behind");
        let monitored_script = write_script(
            &temp,
            "monitored.sh",
            "#!/bin/sh\nprintf 'ok' > \"$1\"\nexec sleep 5\n",
        );
        let monitored_path = temp.join("monitored-output");
        let failure = run_tool_monitored(
            &monitored_script,
            &[monitored_path.clone().into_os_string()],
            &temp,
            10_000,
            1024,
            &[(&monitored_path, 1)],
        )
        .expect_err("monitored output limit expected");
        assert!(failure.output_too_large, "{failure:?}");
        assert!(!failure.timed_out, "{failure:?}");
    }

    #[test]
    fn run_tool_streaming_preserves_stderr_on_timeout() {
        let temp =
            std::env::temp_dir().join(format!("shiori-stream-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp).expect("temp dir");
        let _guard = TempDirGuard(temp.clone());
        let script = write_script(
            &temp,
            "timeout-detail.sh",
            "#!/bin/sh\nprintf 'timeout-detail' >&2\nexec sleep 5\n",
        );
        let started = Instant::now();
        let failure = run_tool_streaming(&script, &[], &temp, 150, 1024)
            .expect_err("streaming timeout expected");
        assert!(failure.timed_out, "{failure:?}");
        assert!(failure.stderr.contains("timeout-detail"), "{failure:?}");
        assert!(started.elapsed() < Duration::from_secs(3));
        let leftovers: Vec<_> = std::fs::read_dir(&temp)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("stream-"))
            .collect();
        assert!(leftovers.is_empty(), "stream work dirs left behind");
    }

    #[test]
    fn probe_version_output_times_out_and_returns_normal_output() {
        let temp = std::env::temp_dir().join(format!("shiori-probe-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp).expect("temp dir");
        let _guard = TempDirGuard(temp.clone());
        let slow = write_script(&temp, "slow.sh", "#!/bin/sh\nexec sleep 5\n");
        let started = Instant::now();
        assert!(probe_version_output_with_timeout(&slow, "--version", 150).is_none());
        assert!(started.elapsed() < Duration::from_secs(3));
        let normal = write_script(&temp, "normal.sh", "#!/bin/sh\necho 'tool version 1.2.3'\n");
        let output =
            probe_version_output_with_timeout(&normal, "--version", 2_000).expect("version output");
        assert!(output.contains("1.2.3"), "{output}");
    }
}
