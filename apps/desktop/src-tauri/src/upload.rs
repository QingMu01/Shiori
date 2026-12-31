//! Controlled local-file upload orchestration for the desktop import wizard.
//!
//! Selected files and folders are expanded locally, validated, split into
//! Core-sized upload sessions when needed, then streamed in 1 MiB base64
//! chunks. File bytes never appear in errors or logs.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::Serialize;
use serde_json::Value;
use shiori_api::{
    ApiClient, ApiError, ClientError, CreateUploadSessionParams, ErrorCode, MAX_UPLOAD_FILE_BYTES,
    MAX_UPLOAD_FILES_PER_SESSION, MAX_UPLOAD_SESSION_BYTES, Placement, UploadCancelParams,
    UploadPutParams, UploadSealParams,
};

use crate::core::errors::{internal_error, invalid_request, transport_error};

pub(crate) const UPLOAD_CHUNK_BYTES: usize = 1024 * 1024;
const UPLOAD_TTL_SECONDS: u64 = 3600;
const MAX_DIRECTORY_DEPTH: usize = 32;
const MAX_UPLOAD_BASENAME_CHARS: usize = 120;
// Bounds one desktop selection while each upload session keeps the Core limit.
const MAX_PREPARED_FILES: usize = 1000;
const MAX_PREPARED_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreparedUploadFile {
    pub source: PathBuf,
    pub upload_path: String,
    pub name: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ImportUploadFile {
    pub path: String,
    pub name: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ImportUploadBatch {
    pub upload_id: String,
    pub expires_at: String,
    pub files: Vec<ImportUploadFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ImportUploadResult {
    pub batches: Vec<ImportUploadBatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ImportUploadProgress {
    pub stage: &'static str,
    pub done_bytes: u64,
    pub total_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_id: Option<String>,
}

fn has_png_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
}

fn too_many_files_error() -> shiori_api::ApiError {
    invalid_request(
        "upload_limit_exceeded",
        "paths",
        format!("一次最多导入 {MAX_PREPARED_FILES} 个文件，请分多次导入。"),
    )
    .with_detail("max_files", MAX_PREPARED_FILES as u64)
}

fn collect_png_files_in_dir(
    dir: &Path,
    depth: usize,
    candidates: &mut Vec<PathBuf>,
    visited: &mut HashSet<PathBuf>,
) -> Result<(), shiori_api::ApiError> {
    if depth > MAX_DIRECTORY_DEPTH {
        return Err(invalid_request(
            "directory_too_deep",
            "paths",
            format!("文件夹层级过深，无法继续扫描：{}", dir.display()),
        ));
    }
    let canonical_dir = fs::canonicalize(dir).map_err(|error| {
        invalid_request(
            "not_readable",
            "paths",
            format!("无法读取文件夹 {}：{error}", dir.display()),
        )
    })?;
    if !visited.insert(canonical_dir.clone()) {
        return Ok(());
    }
    let read_dir = fs::read_dir(&canonical_dir).map_err(|error| {
        invalid_request(
            "not_readable",
            "paths",
            format!("无法读取文件夹 {}：{error}", dir.display()),
        )
    })?;
    let mut entries = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|error| {
            invalid_request(
                "not_readable",
                "paths",
                format!("无法读取文件夹 {}：{error}", dir.display()),
            )
        })?;
        entries.push(entry);
    }
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let file_type = entry.file_type().map_err(|error| {
            invalid_request(
                "not_readable",
                "paths",
                format!("无法读取文件信息 {}：{error}", entry.path().display()),
            )
        })?;
        // Symlinks inside a selected folder are not followed, which avoids
        // cycles and keeps the scan inside the chosen directory tree.
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_png_files_in_dir(&path, depth + 1, candidates, visited)?;
        } else if file_type.is_file() && has_png_extension(&path) {
            candidates.push(path);
        }
    }
    Ok(())
}

fn expand_input_paths(inputs: &[String]) -> Result<Vec<PathBuf>, shiori_api::ApiError> {
    if inputs.is_empty() {
        return Err(invalid_request(
            "missing_field",
            "paths",
            "请选择要导入的文件或文件夹。",
        ));
    }
    let mut candidates = Vec::new();
    let mut visited = HashSet::new();
    for raw in inputs {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(invalid_request(
                "missing_field",
                "paths",
                "文件路径不能为空。",
            ));
        }
        if trimmed.contains('\0') {
            return Err(invalid_request(
                "invalid_value",
                "paths",
                "文件路径包含无效字符。",
            ));
        }
        let path = PathBuf::from(trimmed);
        if !path.is_absolute() {
            return Err(invalid_request(
                "not_absolute",
                "paths",
                format!("文件路径必须是绝对路径：{trimmed}"),
            ));
        }
        let metadata = fs::metadata(&path).map_err(|error| match error.kind() {
            ErrorKind::NotFound => invalid_request(
                "not_found",
                "paths",
                format!("文件或文件夹不存在：{trimmed}"),
            ),
            _ => invalid_request(
                "not_readable",
                "paths",
                format!("无法访问路径 {trimmed}：{error}"),
            ),
        })?;
        if metadata.is_dir() {
            collect_png_files_in_dir(&path, 0, &mut candidates, &mut visited)?;
        } else if metadata.is_file() {
            if !has_png_extension(&path) {
                return Err(invalid_request(
                    "unsupported_format",
                    "paths",
                    format!("当前仅支持 PNG 图片：{trimmed}"),
                ));
            }
            candidates.push(path);
        } else {
            return Err(invalid_request(
                "not_a_file",
                "paths",
                format!("不是常规文件或文件夹：{trimmed}"),
            ));
        }
    }
    if candidates.is_empty() {
        return Err(invalid_request(
            "no_files",
            "paths",
            "所选位置中没有可导入的 PNG 图片。",
        ));
    }
    Ok(candidates)
}

pub(crate) fn sanitize_upload_basename(name: &str) -> String {
    let mut cleaned = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch == '/' || ch == '\\' || ch == ':' || ch.is_control() {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }
    let trimmed = cleaned.trim();
    let base = if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "file.png".to_string()
    } else {
        trimmed.to_string()
    };
    truncate_basename(&base, MAX_UPLOAD_BASENAME_CHARS)
}

fn truncate_basename(name: &str, max_chars: usize) -> String {
    if name.chars().count() <= max_chars {
        return name.to_string();
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension))
            if !stem.is_empty()
                && !extension.is_empty()
                && extension.chars().count() <= 16
                && extension.chars().all(|ch| ch.is_ascii_alphanumeric()) =>
        {
            (stem, Some(extension))
        }
        _ => (name, None),
    };
    let extension_chars = extension.map(|ext| ext.chars().count() + 1).unwrap_or(0);
    if extension_chars >= max_chars {
        return name.chars().take(max_chars).collect();
    }
    let stem_limit = max_chars.saturating_sub(extension_chars).max(1);
    let stem_truncated: String = stem.chars().take(stem_limit).collect();
    match extension {
        Some(extension) => format!("{stem_truncated}.{extension}"),
        None => name.chars().take(max_chars).collect(),
    }
}

pub(crate) fn chunk_ranges(total_bytes: u64, chunk_size: usize) -> Vec<(u64, u64)> {
    if chunk_size == 0 {
        return Vec::new();
    }
    let chunk_size = chunk_size as u64;
    let mut ranges = Vec::new();
    let mut offset = 0u64;
    while offset < total_bytes {
        let remaining = total_bytes - offset;
        let length = remaining.min(chunk_size);
        ranges.push((offset, length));
        match offset.checked_add(length) {
            Some(next) => offset = next,
            None => break,
        }
    }
    ranges
}

fn validate_upload_paths(
    inputs: &[String],
) -> Result<Vec<PreparedUploadFile>, shiori_api::ApiError> {
    let candidates = expand_input_paths(inputs)?;
    let mut seen = HashSet::new();
    let mut resolved: Vec<(PathBuf, PathBuf)> = Vec::new();
    for raw in candidates {
        let display = raw.to_string_lossy().into_owned();
        let canonical = fs::canonicalize(&raw).map_err(|error| match error.kind() {
            ErrorKind::NotFound => invalid_request(
                "not_found",
                "paths",
                format!("文件不存在或无法访问：{display}"),
            ),
            _ => invalid_request(
                "not_readable",
                "paths",
                format!("无法访问文件 {display}：{error}"),
            ),
        })?;
        if seen.insert(canonical.clone()) {
            resolved.push((raw, canonical));
        }
    }
    if resolved.len() > MAX_PREPARED_FILES {
        return Err(too_many_files_error());
    }
    // Canonical paths share one prefix and separator style on every platform;
    // sorting raw paths mixes canonical folder entries with user-supplied file
    // spellings (e.g. Windows `\\?\` prefixes) and makes order unstable.
    resolved.sort_by(|(_, left), (_, right)| left.cmp(right));

    let mut total_bytes = 0u64;
    let mut prepared = Vec::with_capacity(resolved.len());
    for (index, (raw, canonical)) in resolved.into_iter().enumerate() {
        let metadata = fs::metadata(&canonical).map_err(|error| {
            invalid_request(
                "not_readable",
                "paths",
                format!("无法读取文件信息 {}：{error}", raw.display()),
            )
        })?;
        if !metadata.is_file() {
            return Err(invalid_request(
                "not_a_file",
                "paths",
                format!("不是常规文件：{}", raw.display()),
            ));
        }
        let name = raw
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "file.png".to_string());
        let size_bytes = metadata.len();
        if size_bytes == 0 {
            return Err(invalid_request(
                "file_empty",
                "paths",
                format!("文件为空，无法导入：{name}"),
            ));
        }
        if size_bytes > MAX_UPLOAD_FILE_BYTES {
            return Err(invalid_request(
                "upload_file_too_large",
                "paths",
                format!("单个文件不能超过 64 MiB：{name}"),
            )
            .with_detail("max_bytes", MAX_UPLOAD_FILE_BYTES));
        }
        total_bytes = total_bytes.checked_add(size_bytes).ok_or_else(|| {
            invalid_request("upload_limit_exceeded", "paths", "导入文件总大小超出限制。")
        })?;
        if total_bytes > MAX_PREPARED_TOTAL_BYTES {
            return Err(invalid_request(
                "upload_limit_exceeded",
                "paths",
                "单次导入文件总大小不能超过 2 GiB，请分多次导入。",
            )
            .with_detail("max_bytes", MAX_PREPARED_TOTAL_BYTES));
        }
        File::open(&canonical).map_err(|error| {
            invalid_request(
                "not_readable",
                "paths",
                format!("文件无法读取：{name}（{error}）"),
            )
        })?;
        let upload_path = format!("{:04}-{}", index + 1, sanitize_upload_basename(&name));
        prepared.push(PreparedUploadFile {
            source: canonical,
            upload_path,
            name,
            size_bytes,
        });
    }
    Ok(prepared)
}

/// Greedily packs prepared files into sessions that stay below the Core
/// per-session count and total-size limits while keeping source order.
pub(crate) fn partition_upload_batches(
    files: Vec<PreparedUploadFile>,
) -> Vec<Vec<PreparedUploadFile>> {
    let mut batches: Vec<Vec<PreparedUploadFile>> = Vec::new();
    let mut current: Vec<PreparedUploadFile> = Vec::new();
    let mut current_bytes = 0u64;
    for file in files {
        let would_overflow_count = current.len() >= MAX_UPLOAD_FILES_PER_SESSION;
        let would_overflow_bytes =
            current_bytes.saturating_add(file.size_bytes) > MAX_UPLOAD_SESSION_BYTES;
        if !current.is_empty() && (would_overflow_count || would_overflow_bytes) {
            batches.push(std::mem::take(&mut current));
            current_bytes = 0;
        }
        current_bytes = current_bytes.saturating_add(file.size_bytes);
        current.push(file);
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

pub(crate) fn parse_upload_placement(
    value: Option<&Value>,
) -> Result<Placement, shiori_api::ApiError> {
    match value {
        None | Some(Value::Null) => Ok(Placement {
            path: "/".to_string(),
        }),
        Some(Value::String(raw)) => placement_from_path(raw),
        Some(Value::Object(map)) => {
            let Some(path_value) = map.get("path") else {
                return Err(invalid_request(
                    "invalid_type",
                    "target_placement",
                    "目标位置必须包含 path 字段。",
                ));
            };
            let Some(raw) = path_value.as_str() else {
                return Err(invalid_request(
                    "invalid_type",
                    "target_placement",
                    "目标位置 path 必须是字符串。",
                ));
            };
            placement_from_path(raw)
        }
        Some(_) => Err(invalid_request(
            "invalid_type",
            "target_placement",
            "目标位置格式无效。",
        )),
    }
}

fn placement_from_path(raw: &str) -> Result<Placement, shiori_api::ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid_request(
            "invalid_value",
            "target_placement",
            "目标位置不能为空。",
        ));
    }
    Ok(Placement {
        path: trimmed.to_string(),
    })
}

fn cancelled_error() -> shiori_api::ApiError {
    ApiError::new(ErrorCode::Conflict, "import upload was cancelled")
        .with_detail("reason", "upload_cancelled")
}

fn map_read_error(name: &str, error: io::Error) -> shiori_api::ApiError {
    if error.kind() == ErrorKind::UnexpectedEof {
        invalid_request(
            "file_changed",
            "paths",
            format!("文件在上传过程中发生了变化：{name}"),
        )
    } else {
        invalid_request(
            "not_readable",
            "paths",
            format!("读取文件失败：{name}（{error}）"),
        )
    }
}

struct UploadChunkContext<'a, F> {
    upload_id: &'a str,
    total_bytes: u64,
    library_id: Option<&'a str>,
    progress: &'a mut F,
    should_cancel: &'a dyn Fn() -> bool,
}

fn upload_file_chunks<F>(
    client: &mut ApiClient,
    file: &PreparedUploadFile,
    done_bytes: &mut u64,
    context: &mut UploadChunkContext<'_, F>,
) -> Result<(), shiori_api::ApiError>
where
    F: FnMut(ImportUploadProgress),
{
    let upload_id = context.upload_id;
    let total_bytes = context.total_bytes;
    let library_id = context.library_id;
    let progress = &mut *context.progress;
    let should_cancel = context.should_cancel;
    let mut handle = File::open(&file.source).map_err(|error| {
        invalid_request(
            "not_readable",
            "paths",
            format!("文件无法读取：{}（{error}）", file.name),
        )
    })?;
    let metadata = handle.metadata().map_err(|error| {
        invalid_request(
            "not_readable",
            "paths",
            format!("无法读取文件信息：{}（{error}）", file.name),
        )
    })?;
    if !metadata.is_file() || metadata.len() != file.size_bytes {
        return Err(invalid_request(
            "file_changed",
            "paths",
            format!("文件在上传前发生了变化：{}", file.name),
        ));
    }
    let mut buffer = vec![0u8; UPLOAD_CHUNK_BYTES];
    for (offset, length) in chunk_ranges(file.size_bytes, UPLOAD_CHUNK_BYTES) {
        if should_cancel() {
            return Err(cancelled_error());
        }
        let length = usize::try_from(length)
            .map_err(|_| internal_error("upload_chunk", "上传分块大小超出范围。"))?;
        handle
            .read_exact(&mut buffer[..length])
            .map_err(|error| map_read_error(&file.name, error))?;
        let params = UploadPutParams {
            upload_id: upload_id.to_string(),
            path: file.upload_path.clone(),
            offset,
            data_base64: BASE64.encode(&buffer[..length]),
        };
        let result = client
            .admin_upload_session_put(&params, None)
            .map_err(transport_error)?;
        let expected = offset
            .checked_add(length as u64)
            .ok_or_else(|| internal_error("upload_offset", "上传偏移超出范围。"))?;
        if result.received_offset != expected {
            return Err(internal_error(
                "upload_offset_mismatch",
                "Core 返回的上传偏移与本地进度不一致。",
            ));
        }
        *done_bytes = done_bytes.saturating_add(length as u64);
        progress(ImportUploadProgress {
            stage: "uploading",
            done_bytes: *done_bytes,
            total_bytes,
            library_id: library_id.map(str::to_string),
        });
    }
    let mut extra = [0u8; 1];
    let extra_len = handle
        .read(&mut extra)
        .map_err(|error| map_read_error(&file.name, error))?;
    if extra_len != 0 {
        return Err(invalid_request(
            "file_changed",
            "paths",
            format!("文件在上传过程中发生了变化：{}", file.name),
        ));
    }
    Ok(())
}

fn cancel_best_effort(runtime_dir: &Path, upload_id: &str) {
    if let Ok(mut client) = ApiClient::connect_admin(runtime_dir) {
        let _ = client.admin_upload_session_cancel(
            &UploadCancelParams {
                upload_id: upload_id.to_string(),
            },
            None,
        );
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn upload_prepare_blocking<F, C>(
    runtime_dir: &Path,
    paths: &[String],
    placement: Placement,
    progress: F,
    should_cancel: C,
) -> Result<ImportUploadResult, shiori_api::ApiError>
where
    F: FnMut(ImportUploadProgress),
    C: Fn() -> bool,
{
    upload_prepare_for_library_blocking(
        runtime_dir,
        None,
        paths,
        placement,
        progress,
        should_cancel,
    )
}

/// Prepare an upload against a specific library target, tagging every progress
/// event with `library_id` so concurrent imports from different libraries stay
/// isolated in the window.
pub(crate) fn upload_prepare_for_library_blocking<F, C>(
    runtime_dir: &Path,
    library_id: Option<&str>,
    paths: &[String],
    placement: Placement,
    mut progress: F,
    should_cancel: C,
) -> Result<ImportUploadResult, shiori_api::ApiError>
where
    F: FnMut(ImportUploadProgress),
    C: Fn() -> bool,
{
    let library_id = library_id.map(str::to_string);
    let files = validate_upload_paths(paths)?;
    let batches = partition_upload_batches(files);
    let total_bytes: u64 = batches.iter().flatten().map(|file| file.size_bytes).sum();
    progress(ImportUploadProgress {
        stage: "creating",
        done_bytes: 0,
        total_bytes,
        library_id: library_id.clone(),
    });
    let mut client = ApiClient::connect_admin(runtime_dir).map_err(transport_error)?;
    let create_params = CreateUploadSessionParams {
        session_id: None,
        target_placement: Some(placement),
        ttl_seconds: Some(UPLOAD_TTL_SECONDS),
    };
    let mut created_uploads: Vec<String> = Vec::new();
    let mut result_batches: Vec<ImportUploadBatch> = Vec::new();
    let upload_result = (|| -> Result<(), shiori_api::ApiError> {
        let mut done_bytes = 0u64;
        for batch_files in &batches {
            if should_cancel() {
                return Err(cancelled_error());
            }
            let created = client
                .admin_upload_session_create(&create_params, None)
                .map_err(transport_error)?;
            let upload_id = created.upload_id;
            let expires_at = created.expires_at;
            created_uploads.push(upload_id.clone());
            progress(ImportUploadProgress {
                stage: "uploading",
                done_bytes,
                total_bytes,
                library_id: library_id.clone(),
            });
            for file in batch_files {
                if should_cancel() {
                    return Err(cancelled_error());
                }
                let mut context = UploadChunkContext {
                    upload_id: &upload_id,
                    total_bytes,
                    library_id: library_id.as_deref(),
                    progress: &mut progress,
                    should_cancel: &should_cancel,
                };
                upload_file_chunks(&mut client, file, &mut done_bytes, &mut context)?;
            }
            if should_cancel() {
                return Err(cancelled_error());
            }
            progress(ImportUploadProgress {
                stage: "sealing",
                done_bytes,
                total_bytes,
                library_id: library_id.clone(),
            });
            client
                .admin_upload_session_seal(
                    &UploadSealParams {
                        upload_id: upload_id.clone(),
                    },
                    None,
                )
                .map_err(transport_error)?;
            result_batches.push(ImportUploadBatch {
                upload_id,
                expires_at,
                files: batch_files
                    .iter()
                    .map(|file| ImportUploadFile {
                        path: file.upload_path.clone(),
                        name: file.name.clone(),
                        size_bytes: file.size_bytes,
                    })
                    .collect(),
            });
        }
        Ok(())
    })();
    if let Err(error) = upload_result {
        for upload_id in &created_uploads {
            cancel_best_effort(runtime_dir, upload_id);
        }
        return Err(error);
    }
    Ok(ImportUploadResult {
        batches: result_batches,
    })
}

pub(crate) fn upload_cancel_blocking(
    runtime_dir: &Path,
    upload_id: &str,
) -> Result<(), shiori_api::ApiError> {
    let trimmed = upload_id.trim();
    if trimmed.is_empty() {
        return Err(invalid_request(
            "missing_field",
            "upload_id",
            "上传 ID 不能为空。",
        ));
    }
    let mut client = ApiClient::connect_admin(runtime_dir).map_err(transport_error)?;
    match client.admin_upload_session_cancel(
        &UploadCancelParams {
            upload_id: trimmed.to_string(),
        },
        None,
    ) {
        Ok(_) => Ok(()),
        Err(ClientError::Api(api)) if api.code == ErrorCode::NotFound => Ok(()),
        Err(error) => Err(transport_error(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_support::TempDir;
    use serde_json::json;
    use shiori_api::ErrorCode;

    fn detail<'a>(error: &'a shiori_api::ApiError, key: &str) -> Option<&'a str> {
        error.details.get(key).and_then(Value::as_str)
    }

    fn write_png(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn progress_serializes_target_library_id() {
        let with_target = serde_json::to_value(ImportUploadProgress {
            stage: "uploading",
            done_bytes: 12,
            total_bytes: 24,
            library_id: Some("lib-a".to_string()),
        })
        .unwrap();
        assert_eq!(with_target["stage"], "uploading");
        assert_eq!(with_target["library_id"], "lib-a");
        let legacy = serde_json::to_value(ImportUploadProgress {
            stage: "sealing",
            done_bytes: 24,
            total_bytes: 24,
            library_id: None,
        })
        .unwrap();
        assert!(legacy.get("library_id").is_none());
    }

    #[test]
    fn chunk_ranges_cover_the_file_without_overlap() {
        assert!(chunk_ranges(0, 4).is_empty());
        assert_eq!(chunk_ranges(4, 4), vec![(0, 4)]);
        assert_eq!(chunk_ranges(5, 4), vec![(0, 4), (4, 1)]);
        assert_eq!(chunk_ranges(10, 4), vec![(0, 4), (4, 4), (8, 2)]);
        let ranges = chunk_ranges(5, 0);
        assert!(ranges.is_empty());
    }

    #[test]
    fn basenames_are_sanitized_and_truncated() {
        assert_eq!(sanitize_upload_basename("hero.png"), "hero.png");
        assert_eq!(sanitize_upload_basename("a/b\\c:d\n.png"), "a_b_c_d_.png");
        assert_eq!(sanitize_upload_basename(".."), "file.png");
        assert_eq!(sanitize_upload_basename("   "), "file.png");
        let long = format!("{}.png", "x".repeat(300));
        let sanitized = sanitize_upload_basename(&long);
        assert!(sanitized.chars().count() <= MAX_UPLOAD_BASENAME_CHARS);
        assert!(sanitized.ends_with(".png"));
    }

    #[test]
    fn placement_accepts_null_string_or_object() {
        assert_eq!(parse_upload_placement(None).unwrap().path, "/");
        assert_eq!(
            parse_upload_placement(Some(&Value::Null)).unwrap().path,
            "/"
        );
        assert_eq!(
            parse_upload_placement(Some(&json!("/props/hero")))
                .unwrap()
                .path,
            "/props/hero"
        );
        assert_eq!(
            parse_upload_placement(Some(&json!({"path": "/props"})))
                .unwrap()
                .path,
            "/props"
        );
        for invalid in [json!(3), json!({}), json!({"path": 4}), json!("  ")] {
            let error = parse_upload_placement(Some(&invalid)).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidRequest);
            assert_eq!(detail(&error, "field"), Some("target_placement"));
        }
    }

    #[test]
    fn validation_accepts_files_and_folders_in_deterministic_order() {
        let dir = TempDir::new("upload-expand");
        write_png(&dir.path().join("b.png"), b"bbb");
        write_png(&dir.path().join("a.PNG"), b"a");
        write_png(&dir.path().join(".hidden.png"), b"hidden");
        fs::write(dir.path().join("notes.txt"), b"ignore").unwrap();
        write_png(&dir.path().join("nested/c.png"), b"cc");

        let folder = dir.path().join("pack");
        write_png(&folder.join("z.png"), b"zz");
        write_png(&folder.join("sub/y.png"), b"y");
        fs::write(folder.join("readme.txt"), b"ignore").unwrap();

        let extra = dir.path().join("explicit.png");
        write_png(&extra, b"e");

        let inputs = vec![
            folder.to_string_lossy().into_owned(),
            extra.to_string_lossy().into_owned(),
            extra.to_string_lossy().into_owned(),
        ];
        let prepared = validate_upload_paths(&inputs).unwrap();
        let paths: Vec<String> = prepared
            .iter()
            .map(|file| file.source.to_string_lossy().into_owned())
            .collect();
        let mut sorted = paths.clone();
        sorted.sort();
        assert_eq!(paths, sorted);
        assert_eq!(paths.len(), 3);
        assert!(paths.iter().all(|path| !path.contains("readme")));
        assert!(Path::new(&paths[0]).ends_with("explicit.png"));
        assert!(Path::new(&paths[1]).ends_with(Path::new("sub").join("y.png")));
        assert!(Path::new(&paths[2]).ends_with("z.png"));
        assert_eq!(prepared[0].upload_path, "0001-explicit.png");
        assert_eq!(prepared[0].name, "explicit.png");
        assert_eq!(prepared[0].size_bytes, 1);
        assert!(prepared[1].upload_path.starts_with("0002-"));
    }

    #[test]
    fn folders_without_png_or_unsupported_explicit_files_fail_clearly() {
        let dir = TempDir::new("upload-invalid");
        let empty = dir.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        let error = validate_upload_paths(&[empty.to_string_lossy().into_owned()]).unwrap_err();
        assert_eq!(detail(&error, "reason"), Some("no_files"));

        let text = dir.path().join("note.txt");
        fs::write(&text, b"x").unwrap();
        let error = validate_upload_paths(&[text.to_string_lossy().into_owned()]).unwrap_err();
        assert_eq!(detail(&error, "reason"), Some("unsupported_format"));

        let error = validate_upload_paths(&[]).unwrap_err();
        assert_eq!(detail(&error, "reason"), Some("missing_field"));

        let error = validate_upload_paths(&["relative/a.png".to_string()]).unwrap_err();
        assert_eq!(detail(&error, "reason"), Some("not_absolute"));

        let empty_file = dir.path().join("empty.png");
        fs::write(&empty_file, b"").unwrap();
        let error =
            validate_upload_paths(&[empty_file.to_string_lossy().into_owned()]).unwrap_err();
        assert_eq!(detail(&error, "reason"), Some("file_empty"));

        let huge = dir.path().join("huge.png");
        let file = File::create(&huge).unwrap();
        file.set_len(MAX_UPLOAD_FILE_BYTES + 1).unwrap();
        let error = validate_upload_paths(&[huge.to_string_lossy().into_owned()]).unwrap_err();
        assert_eq!(detail(&error, "reason"), Some("upload_file_too_large"));
    }

    #[test]
    fn uploads_are_partitioned_into_session_sized_batches() {
        let dir = TempDir::new("upload-limits");
        let mut many = Vec::new();
        for index in 0..=MAX_UPLOAD_FILES_PER_SESSION {
            let path = dir.path().join(format!("{index:03}.png"));
            fs::write(&path, b"x").unwrap();
            many.push(path.to_string_lossy().into_owned());
        }
        let prepared = validate_upload_paths(&many).unwrap();
        assert_eq!(prepared.len(), MAX_UPLOAD_FILES_PER_SESSION + 1);
        let batches = partition_upload_batches(prepared);
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].len(), MAX_UPLOAD_FILES_PER_SESSION);
        assert_eq!(batches[1].len(), 1);

        let total_dir = TempDir::new("upload-total");
        let mut large = Vec::new();
        let per_file = 52 * 1024 * 1024u64;
        for index in 0..5 {
            let path = total_dir.path().join(format!("big-{index}.png"));
            let file = File::create(&path).unwrap();
            file.set_len(per_file).unwrap();
            large.push(path.to_string_lossy().into_owned());
        }
        let prepared = validate_upload_paths(&large).unwrap();
        let batches = partition_upload_batches(prepared);
        assert_eq!(batches.iter().map(Vec::len).collect::<Vec<_>>(), vec![4, 1]);
        for batch in batches {
            let batch_bytes: u64 = batch.iter().map(|file| file.size_bytes).sum();
            assert!(batch_bytes <= MAX_UPLOAD_SESSION_BYTES);
        }
    }

    #[test]
    fn desktop_prepare_caps_files_and_total_size() {
        let dir = TempDir::new("upload-cap-files");
        let mut many = Vec::new();
        for index in 0..=MAX_PREPARED_FILES {
            let path = dir.path().join(format!("{index:04}.png"));
            fs::write(&path, b"x").unwrap();
            many.push(path.to_string_lossy().into_owned());
        }
        let error = validate_upload_paths(&many).unwrap_err();
        assert_eq!(detail(&error, "reason"), Some("upload_limit_exceeded"));
        assert_eq!(
            error.details.get("max_files").and_then(Value::as_u64),
            Some(MAX_PREPARED_FILES as u64)
        );

        let total_dir = TempDir::new("upload-cap-total");
        let mut large = Vec::new();
        let file_count = (MAX_PREPARED_TOTAL_BYTES / MAX_UPLOAD_FILE_BYTES) + 1;
        for index in 0..file_count {
            let path = total_dir.path().join(format!("cap-{index}.png"));
            let file = File::create(&path).unwrap();
            file.set_len(MAX_UPLOAD_FILE_BYTES).unwrap();
            large.push(path.to_string_lossy().into_owned());
        }
        let error = validate_upload_paths(&large).unwrap_err();
        assert_eq!(detail(&error, "reason"), Some("upload_limit_exceeded"));
        assert_eq!(
            error.details.get("max_bytes").and_then(Value::as_u64),
            Some(MAX_PREPARED_TOTAL_BYTES)
        );
    }

    #[cfg(unix)]
    #[test]
    fn directory_scan_skips_symlinks_and_depth_is_bounded() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new("upload-links");
        let root = dir.path().join("root");
        write_png(&root.join("one.png"), b"1");
        symlink(&root, root.join("loop")).unwrap();
        write_png(&dir.path().join("outside.png"), b"out");
        symlink(dir.path().join("outside.png"), root.join("linked.png")).unwrap();
        let prepared = validate_upload_paths(&[root.to_string_lossy().into_owned()]).unwrap();
        assert_eq!(prepared.len(), 1);
        assert!(prepared[0].source.ends_with("one.png"));

        let mut deep = dir.path().join("deep");
        for index in 0..=MAX_DIRECTORY_DEPTH {
            deep = deep.join(format!("d{index}"));
        }
        write_png(&deep.join("deep.png"), b"x");
        let error =
            validate_upload_paths(&[dir.path().join("deep").to_string_lossy().into_owned()])
                .unwrap_err();
        assert_eq!(detail(&error, "reason"), Some("directory_too_deep"));
    }

    #[test]
    fn duplicate_basenames_still_get_unique_upload_paths() {
        let dir = TempDir::new("upload-names");
        let one = dir.path().join("one");
        let two = dir.path().join("two");
        write_png(&one.join("same.png"), b"1");
        write_png(&two.join("same.png"), b"2");
        let prepared = validate_upload_paths(&[
            one.to_string_lossy().into_owned(),
            two.to_string_lossy().into_owned(),
        ])
        .unwrap();
        assert_eq!(prepared.len(), 2);
        assert_ne!(prepared[0].upload_path, prepared[1].upload_path);
        assert!(prepared[0].upload_path.starts_with("0001-same.png"));
        assert!(prepared[1].upload_path.starts_with("0002-same.png"));
    }
}
