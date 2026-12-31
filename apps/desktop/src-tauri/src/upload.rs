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
const MAX_PREPARED_FILES: usize = 25_000;
const MAX_PREPARED_TOTAL_BYTES: u64 = 8 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreparedUploadFile {
    pub source: PathBuf,
    pub upload_path: String,
    pub name: String,
    pub size_bytes: u64,
    pub package_id: Option<String>,
    pub role: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ImportUploadFile {
    pub path: String,
    pub name: String,
    pub size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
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

#[derive(Debug, Clone)]
struct ScannedFile {
    source: PathBuf,
    rel_path: String,
    role: &'static str,
}

#[derive(Debug, Clone)]
struct ScannedAsset {
    package: bool,
    files: Vec<ScannedFile>,
}

struct ScanState {
    visited_dirs: HashSet<PathBuf>,
    seen_sources: HashSet<PathBuf>,
    assets: Vec<ScannedAsset>,
}

fn too_many_files_error() -> shiori_api::ApiError {
    invalid_request(
        "upload_limit_exceeded",
        "paths",
        format!("一次最多导入 {MAX_PREPARED_FILES} 个文件，请分多次导入。"),
    )
    .with_detail("max_files", MAX_PREPARED_FILES as u64)
}

fn lower_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

fn is_metadata_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    name.starts_with('.')
        || lower == "_provenance.json"
        || lower == "_manifest.json"
        || lower == "readme.md"
        || lower == "readme.txt"
}

fn is_ignored_dir_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    name.starts_with('.') || lower == "_meta"
}

fn is_standalone_supported(path: &Path) -> bool {
    let lower = lower_name(path);
    let ext = extension_of(path);
    if lower.ends_with(".model3.json") {
        return true;
    }
    matches!(
        ext.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "psd"
            | "mp4"
            | "m4v"
            | "mov"
            | "webm"
            | "mkv"
            | "avi"
            | "ogg"
            | "wav"
            | "mp3"
            | "flac"
            | "m4a"
            | "aac"
            | "gltf"
            | "glb"
            | "obj"
            | "fbx"
            | "blend"
            | "pmx"
            | "skel"
            | "moc3"
            | "atlas"
            | "tpsheet"
            | "tres"
            | "meta"
            | "md"
            | "markdown"
            | "txt"
            | "text"
            | "log"
            | "html"
            | "htm"
            | "svg"
            | "csv"
            | "tsv"
            | "srt"
            | "vtt"
            | "ass"
            | "ssa"
            | "json"
            | "pdf"
            | "zip"
            | "xml"
            | "yaml"
            | "yml"
    )
}

fn is_image_extension(path: &Path) -> bool {
    matches!(
        extension_of(path).as_str(),
        "png" | "jpg" | "jpeg" | "psd" | "webp" | "bmp"
    )
}

fn file_name_string(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "file.bin".to_string())
}

fn sanitize_upload_segment(segment: &str) -> String {
    let mut cleaned = String::with_capacity(segment.len());
    for ch in segment.chars() {
        if ch == '/' || ch == '\\' || ch == ':' || ch.is_control() {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "file.bin".to_string()
    } else {
        trimmed.to_string()
    }
}

fn relative_path_within(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let parts: Vec<String> = rel
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(part) => {
                Some(sanitize_upload_segment(&part.to_string_lossy()))
            }
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        file_name_string(path)
    } else {
        parts.join("/")
    }
}

fn sorted_entries(dir: &Path) -> Result<Vec<(PathBuf, bool)>, shiori_api::ApiError> {
    let read_dir = fs::read_dir(dir).map_err(|error| {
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
        let file_type = entry.file_type().map_err(|error| {
            invalid_request(
                "not_readable",
                "paths",
                format!("无法读取文件信息 {}：{error}", entry.path().display()),
            )
        })?;
        if file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_metadata_name(&name) {
            continue;
        }
        if file_type.is_dir() {
            if !is_ignored_dir_name(&name) {
                entries.push((entry.path(), true));
            }
        } else if file_type.is_file() {
            entries.push((entry.path(), false));
        }
    }
    entries.sort_by(|left, right| left.0.file_name().cmp(&right.0.file_name()));
    Ok(entries)
}

fn looks_like_spine_json(path: &Path) -> bool {
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    if bytes.len() > 256 * 1024 {
        return false;
    }
    let text = String::from_utf8_lossy(&bytes);
    text.contains("\"skeleton\"") && (text.contains("\"bones\"") || text.contains("\"skins\""))
}

fn model_primary_for_dir(files: &[PathBuf]) -> Option<(PathBuf, &'static str)> {
    if let Some(path) = files
        .iter()
        .find(|path| lower_name(path).ends_with(".model3.json"))
    {
        return Some((path.clone(), "live2d"));
    }
    if let Some(path) = files.iter().find(|path| extension_of(path) == "skel") {
        return Some((path.clone(), "spine"));
    }
    if let Some(path) = files
        .iter()
        .find(|path| extension_of(path) == "json" && looks_like_spine_json(path))
    {
        return Some((path.clone(), "spine"));
    }
    if let Some(path) = files.iter().find(|path| {
        matches!(
            extension_of(path).as_str(),
            "gltf" | "glb" | "obj" | "fbx" | "blend" | "pmx"
        )
    }) {
        return Some((path.clone(), "3d"));
    }
    None
}

fn package_role(kind: &str, path: &Path, primary: &Path) -> &'static str {
    if path == primary {
        return "primary";
    }
    let lower = lower_name(path);
    let ext = extension_of(path);
    match kind {
        "live2d" => {
            if ext == "moc3" {
                "model"
            } else if is_image_extension(path) {
                "texture"
            } else if lower.ends_with(".motion3.json") {
                "motion"
            } else if lower.ends_with(".exp3.json") {
                "expression"
            } else {
                "attachment"
            }
        }
        "spine" => {
            if ext == "atlas" {
                "atlas_metadata"
            } else if is_image_extension(path) {
                "texture"
            } else if ext == "skel" || ext == "json" {
                "skeleton"
            } else {
                "attachment"
            }
        }
        "3d" => {
            if is_image_extension(path) {
                "texture"
            } else if ext == "mtl" {
                "material"
            } else {
                "attachment"
            }
        }
        _ => {
            if is_image_extension(path) {
                "texture"
            } else {
                "attachment"
            }
        }
    }
}

fn collect_package_files(
    dir: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
) -> Result<(), shiori_api::ApiError> {
    if depth > MAX_DIRECTORY_DEPTH {
        return Err(invalid_request(
            "directory_too_deep",
            "paths",
            format!("文件夹层级过深，无法继续扫描：{}", dir.display()),
        ));
    }
    for (path, is_dir) in sorted_entries(dir)? {
        if is_dir {
            collect_package_files(&path, depth + 1, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

fn push_asset(
    state: &mut ScanState,
    package: bool,
    files: Vec<ScannedFile>,
) -> Result<(), shiori_api::ApiError> {
    let mut canonical_files = Vec::with_capacity(files.len());
    for file in files {
        let canonical = fs::canonicalize(&file.source).map_err(|error| match error.kind() {
            ErrorKind::NotFound => invalid_request(
                "not_found",
                "paths",
                format!("文件或文件夹不存在：{}", file.source.display()),
            ),
            _ => invalid_request(
                "not_readable",
                "paths",
                format!("无法访问文件 {}：{error}", file.source.display()),
            ),
        })?;
        canonical_files.push(ScannedFile {
            source: canonical,
            ..file
        });
    }
    // A partially deduplicated package would be invalid; skip the whole asset
    // when any of its files was already claimed by an earlier selection.
    if canonical_files
        .iter()
        .any(|file| state.seen_sources.contains(&file.source))
    {
        return Ok(());
    }
    for file in &canonical_files {
        state.seen_sources.insert(file.source.clone());
    }
    state.assets.push(ScannedAsset {
        package,
        files: canonical_files,
    });
    Ok(())
}

fn add_package_dir(
    state: &mut ScanState,
    dir: &Path,
    kind: &str,
    primary: &Path,
) -> Result<(), shiori_api::ApiError> {
    let mut all = Vec::new();
    collect_package_files(dir, 0, &mut all)?;
    all.sort();
    let primary = fs::canonicalize(primary).unwrap_or_else(|_| primary.to_path_buf());
    let mut files = Vec::with_capacity(all.len());
    let mut primary_added = false;
    for path in all {
        let canonical = fs::canonicalize(&path).unwrap_or(path.clone());
        if canonical == primary {
            primary_added = true;
        }
        let rel_path = relative_path_within(dir, &canonical);
        let role = if canonical == primary {
            "primary"
        } else {
            package_role(kind, &canonical, &primary)
        };
        files.push(ScannedFile {
            source: canonical,
            rel_path,
            role,
        });
    }
    if !primary_added {
        let rel_path = relative_path_within(dir, &primary);
        files.insert(
            0,
            ScannedFile {
                source: primary,
                rel_path,
                role: "primary",
            },
        );
    }
    files.sort_by(|left, right| {
        (left.role != "primary", left.rel_path.clone())
            .cmp(&(right.role != "primary", right.rel_path.clone()))
    });
    push_asset(state, true, files)
}

fn atlas_references(path: &Path) -> Vec<String> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    let ext = extension_of(path);
    let mut refs = Vec::new();
    if ext == "tpsheet" {
        if let Ok(value) = serde_json::from_slice::<Value>(&bytes)
            && let Some(textures) = value.get("textures").and_then(Value::as_array)
        {
            for texture in textures {
                for key in ["image", "normalMap"] {
                    if let Some(name) = texture.get(key).and_then(Value::as_str) {
                        refs.push(name.to_string());
                    }
                }
            }
        }
    } else {
        let text = String::from_utf8_lossy(&bytes);
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.contains(':') || trimmed.contains('=') {
                continue;
            }
            let ext = trimmed
                .rsplit('.')
                .next()
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp") {
                refs.push(trimmed.to_string());
            }
        }
    }
    let mut unique = Vec::new();
    for reference in refs {
        let base = reference
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&reference)
            .to_string();
        if !base.is_empty()
            && !unique
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&base))
        {
            unique.push(base);
        }
    }
    unique
}

fn add_atlas_package(
    state: &mut ScanState,
    dir: &Path,
    descriptor: &Path,
) -> Result<(), shiori_api::ApiError> {
    let references = atlas_references(descriptor);
    let mut all_files = Vec::new();
    collect_package_files(dir, 0, &mut all_files)?;
    all_files.sort();
    let mut files = Vec::new();
    let descriptor_canonical =
        fs::canonicalize(descriptor).unwrap_or_else(|_| descriptor.to_path_buf());
    files.push(ScannedFile {
        source: descriptor_canonical.clone(),
        rel_path: relative_path_within(dir, &descriptor_canonical),
        role: "primary",
    });
    for reference in references {
        let target = all_files.iter().find(|path| {
            lower_name(path) == reference.to_ascii_lowercase()
                || path
                    .file_name()
                    .map(|name| name.to_string_lossy().eq_ignore_ascii_case(&reference))
                    .unwrap_or(false)
        });
        if let Some(path) = target {
            let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
            if canonical == descriptor_canonical {
                continue;
            }
            if files.iter().any(|existing| existing.source == canonical) {
                continue;
            }
            files.push(ScannedFile {
                source: canonical.clone(),
                rel_path: relative_path_within(dir, &canonical),
                role: "texture",
            });
        }
    }
    push_asset(state, true, files)
}

fn scan_dir(dir: &Path, depth: usize, state: &mut ScanState) -> Result<(), shiori_api::ApiError> {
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
    if !state.visited_dirs.insert(canonical_dir.clone()) {
        return Ok(());
    }
    let entries = sorted_entries(&canonical_dir)?;
    let immediate_files: Vec<PathBuf> = entries
        .iter()
        .filter(|(_, is_dir)| !*is_dir)
        .map(|(path, _)| path.clone())
        .collect();
    if let Some((primary, kind)) = model_primary_for_dir(&immediate_files) {
        return add_package_dir(state, &canonical_dir, kind, &primary);
    }
    let descriptors: Vec<PathBuf> = immediate_files
        .iter()
        .filter(|path| matches!(extension_of(path).as_str(), "atlas" | "tpsheet"))
        .cloned()
        .collect();
    let mut consumed: HashSet<PathBuf> = HashSet::new();
    for descriptor in descriptors {
        add_atlas_package(state, &canonical_dir, &descriptor)?;
        let canonical = fs::canonicalize(&descriptor).unwrap_or(descriptor);
        consumed.insert(canonical);
    }
    for path in &immediate_files {
        let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
        if consumed.contains(&canonical) {
            continue;
        }
        if !is_standalone_supported(path) {
            continue;
        }
        let name = file_name_string(path);
        push_asset(
            state,
            false,
            vec![ScannedFile {
                source: canonical,
                rel_path: name,
                role: "primary",
            }],
        )?;
    }
    for (path, is_dir) in entries {
        if is_dir {
            scan_dir(&path, depth + 1, state)?;
        }
    }
    Ok(())
}

fn scan_explicit_file(path: &Path, state: &mut ScanState) -> Result<(), shiori_api::ApiError> {
    let canonical = fs::canonicalize(path).map_err(|error| match error.kind() {
        ErrorKind::NotFound => invalid_request(
            "not_found",
            "paths",
            format!("文件或文件夹不存在：{}", path.display()),
        ),
        _ => invalid_request(
            "not_readable",
            "paths",
            format!("无法访问文件 {}：{error}", path.display()),
        ),
    })?;
    let parent = canonical.parent().unwrap_or_else(|| Path::new("/"));
    let lower = lower_name(&canonical);
    let ext = extension_of(&canonical);
    if (lower.ends_with(".model3.json")
        || matches!(
            ext.as_str(),
            "skel" | "gltf" | "glb" | "obj" | "fbx" | "blend" | "pmx"
        ))
        && let Some((primary, kind)) = model_primary_for_dir(std::slice::from_ref(&canonical))
    {
        return add_package_dir(state, parent, kind, &primary);
    }
    if matches!(ext.as_str(), "atlas" | "tpsheet") {
        return add_atlas_package(state, parent, &canonical);
    }
    let name = file_name_string(&canonical);
    push_asset(
        state,
        false,
        vec![ScannedFile {
            source: canonical,
            rel_path: name,
            role: "primary",
        }],
    )
}

fn expand_input_paths(inputs: &[String]) -> Result<Vec<ScannedAsset>, shiori_api::ApiError> {
    if inputs.is_empty() {
        return Err(invalid_request(
            "missing_field",
            "paths",
            "请选择要导入的文件或文件夹。",
        ));
    }
    let mut state = ScanState {
        visited_dirs: HashSet::new(),
        seen_sources: HashSet::new(),
        assets: Vec::new(),
    };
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
            scan_dir(&path, 0, &mut state)?;
        } else if metadata.is_file() {
            scan_explicit_file(&path, &mut state)?;
        } else {
            return Err(invalid_request(
                "not_a_file",
                "paths",
                format!("不是常规文件或文件夹：{trimmed}"),
            ));
        }
    }
    state
        .assets
        .sort_by(|left, right| left.files[0].source.cmp(&right.files[0].source));
    if state.assets.is_empty() {
        return Err(invalid_request(
            "no_files",
            "paths",
            "所选位置中没有可导入的素材文件。",
        ));
    }
    Ok(state.assets)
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
    let assets = expand_input_paths(inputs)?;
    let total_files: usize = assets.iter().map(|asset| asset.files.len()).sum();
    if total_files > MAX_PREPARED_FILES {
        return Err(too_many_files_error());
    }
    let mut total_bytes = 0u64;
    let mut prepared = Vec::with_capacity(total_files);
    for (asset_index, asset) in assets.into_iter().enumerate() {
        let package_id = asset
            .package
            .then(|| format!("package-{:04}", asset_index + 1));
        let mut package_files = 0usize;
        let mut package_bytes = 0u64;
        let package_label = asset
            .files
            .first()
            .map(|file| file_name_string(&file.source))
            .unwrap_or_else(|| "package".to_string());
        for file in asset.files {
            let metadata = fs::metadata(&file.source).map_err(|error| {
                invalid_request(
                    "not_readable",
                    "paths",
                    format!("无法读取文件信息 {}：{error}", file.source.display()),
                )
            })?;
            if !metadata.is_file() {
                return Err(invalid_request(
                    "not_a_file",
                    "paths",
                    format!("不是常规文件：{}", file.source.display()),
                ));
            }
            let name = file_name_string(&file.source);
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
                    format!(
                        "单个文件不能超过 {} MiB：{name}",
                        MAX_UPLOAD_FILE_BYTES / (1024 * 1024)
                    ),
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
                    format!(
                        "单次导入文件总大小不能超过 {} GiB，请分多次导入。",
                        MAX_PREPARED_TOTAL_BYTES / (1024 * 1024 * 1024)
                    ),
                )
                .with_detail("max_bytes", MAX_PREPARED_TOTAL_BYTES));
            }
            package_bytes = package_bytes.saturating_add(size_bytes);
            package_files += 1;
            File::open(&file.source).map_err(|error| {
                invalid_request(
                    "not_readable",
                    "paths",
                    format!("文件无法读取：{name}（{error}）"),
                )
            })?;
            let upload_path = if asset.package {
                format!("{:04}/{}", asset_index + 1, file.rel_path)
            } else {
                format!("{:04}-{}", asset_index + 1, sanitize_upload_basename(&name))
            };
            prepared.push(PreparedUploadFile {
                source: file.source,
                upload_path,
                name,
                size_bytes,
                package_id: package_id.clone(),
                role: asset.package.then(|| file.role.to_string()),
            });
        }
        if asset.package
            && (package_files > MAX_UPLOAD_FILES_PER_SESSION
                || package_bytes > MAX_UPLOAD_SESSION_BYTES)
        {
            return Err(invalid_request(
                "upload_limit_exceeded",
                "paths",
                format!(
                    "单个素材包 {} 超过单个上传会话限制（最多 {} 个文件 / {} MiB），请拆分或减少附属文件。",
                    package_label,
                    MAX_UPLOAD_FILES_PER_SESSION,
                    MAX_UPLOAD_SESSION_BYTES / (1024 * 1024)
                ),
            ));
        }
    }
    Ok(prepared)
}

/// Packs prepared files into sessions that stay below the Core per-session
/// item, file-count and byte limits. Files belonging to one asset package are
/// kept in the same session so multi-file manifests can reference them.
pub(crate) fn partition_upload_batches(
    files: Vec<PreparedUploadFile>,
) -> Vec<Vec<PreparedUploadFile>> {
    let mut units: Vec<Vec<PreparedUploadFile>> = Vec::new();
    for file in files {
        if let Some(package_id) = &file.package_id
            && let Some(unit) = units.iter_mut().find(|unit| {
                unit.first()
                    .and_then(|existing| existing.package_id.as_deref())
                    == Some(package_id.as_str())
            })
        {
            unit.push(file);
            continue;
        }
        units.push(vec![file]);
    }
    let mut batches: Vec<Vec<PreparedUploadFile>> = Vec::new();
    let mut current: Vec<PreparedUploadFile> = Vec::new();
    let mut current_bytes = 0u64;
    let mut current_items = 0usize;
    for unit in units {
        let unit_files = unit.len();
        let unit_bytes: u64 = unit.iter().map(|file| file.size_bytes).sum();
        let overflow_files = current.len() + unit_files > MAX_UPLOAD_FILES_PER_SESSION;
        let overflow_bytes = current_bytes.saturating_add(unit_bytes) > MAX_UPLOAD_SESSION_BYTES;
        let overflow_items = current_items + 1 > shiori_api::MAX_BATCH_ITEMS;
        if !current.is_empty() && (overflow_files || overflow_bytes || overflow_items) {
            batches.push(std::mem::take(&mut current));
            current_bytes = 0;
            current_items = 0;
        }
        current_bytes = current_bytes.saturating_add(unit_bytes);
        current_items += 1;
        current.extend(unit);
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
                        package_id: file.package_id.clone(),
                        role: file.role.clone(),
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
    fn folders_without_importable_files_fail_clearly_and_explicit_files_are_opaque() {
        let dir = TempDir::new("upload-invalid");
        let empty = dir.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        let error = validate_upload_paths(&[empty.to_string_lossy().into_owned()]).unwrap_err();
        assert_eq!(detail(&error, "reason"), Some("no_files"));

        let metadata_only = dir.path().join("metadata-only");
        fs::create_dir_all(&metadata_only).unwrap();
        fs::write(metadata_only.join("_provenance.json"), b"{}").unwrap();
        let error =
            validate_upload_paths(&[metadata_only.to_string_lossy().into_owned()]).unwrap_err();
        assert_eq!(detail(&error, "reason"), Some("no_files"));

        let text = dir.path().join("note.txt");
        fs::write(&text, b"x").unwrap();
        let prepared = validate_upload_paths(&[text.to_string_lossy().into_owned()]).unwrap();
        assert_eq!(prepared.len(), 1);
        assert_eq!(prepared[0].upload_path, "0001-note.txt");
        assert!(prepared[0].package_id.is_none());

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
        assert!(batches.len() >= 3);
        assert!(
            batches
                .iter()
                .all(|batch| batch.len() <= shiori_api::MAX_BATCH_ITEMS)
        );
        assert_eq!(
            batches.iter().map(Vec::len).sum::<usize>(),
            MAX_UPLOAD_FILES_PER_SESSION + 1
        );

        let total_dir = TempDir::new("upload-total");
        let mut large = Vec::new();
        let per_file = 200 * 1024 * 1024u64;
        for index in 0..3 {
            let path = total_dir.path().join(format!("big-{index}.png"));
            let file = File::create(&path).unwrap();
            file.set_len(per_file).unwrap();
            large.push(path.to_string_lossy().into_owned());
        }
        let prepared = validate_upload_paths(&large).unwrap();
        let batches = partition_upload_batches(prepared);
        assert_eq!(batches.iter().map(Vec::len).collect::<Vec<_>>(), vec![2, 1]);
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
    fn folder_scan_skips_provenance_and_groups_model_and_atlas_packages() {
        let dir = TempDir::new("upload-packages");
        let root = dir.path().join("assets");
        let model = root.join("models/hero.model3");
        fs::create_dir_all(model.join("textures")).unwrap();
        fs::write(model.join("hero.model3.json"), b"{}").unwrap();
        fs::write(model.join("hero.moc3"), b"MOC3").unwrap();
        write_png(&model.join("textures/tex.png"), b"tex");
        fs::write(model.join("_provenance.json"), b"{}").unwrap();

        let atlas_dir = root.join("atlas");
        fs::create_dir_all(&atlas_dir).unwrap();
        fs::write(
            atlas_dir.join("sheet.tpsheet"),
            br#"{"textures":[{"image":"sheet.png","sprites":[{"filename":"hero.png","region":{"x":0,"y":0,"w":4,"h":4}}]}]}"#,
        )
        .unwrap();
        write_png(&atlas_dir.join("sheet.png"), b"sheet");
        write_png(&atlas_dir.join("other.png"), b"other");

        write_png(&root.join("images/one.png"), b"one");
        fs::write(root.join("images/_provenance.json"), b"{}").unwrap();
        fs::write(root.join("README.md"), b"readme").unwrap();

        let prepared = validate_upload_paths(&[root.to_string_lossy().into_owned()]).unwrap();
        let model_files: Vec<&PreparedUploadFile> = prepared
            .iter()
            .filter(|file| {
                file.package_id.is_some() && file.name.ends_with(".json") || file.name == "tex.png"
            })
            .collect();
        assert_eq!(model_files.len(), 2);
        let package_id = model_files[0].package_id.clone().unwrap();
        assert_eq!(
            model_files[1].package_id.as_deref(),
            Some(package_id.as_str())
        );
        assert!(
            model_files
                .iter()
                .any(|file| file.role.as_deref() == Some("primary"))
        );
        assert!(
            model_files
                .iter()
                .any(|file| file.role.as_deref() == Some("texture"))
        );
        assert!(
            model_files
                .iter()
                .all(|file| file.upload_path.contains('/'))
        );
        assert!(
            model_files
                .iter()
                .any(|file| file.upload_path.contains("textures/tex.png"))
        );
        assert!(!prepared.iter().any(|file| file.name == "_provenance.json"));
        assert!(!prepared.iter().any(|file| file.name == "README.md"));

        let atlas_descriptor = prepared
            .iter()
            .find(|file| file.name == "sheet.tpsheet")
            .expect("tpsheet");
        let atlas_package = atlas_descriptor.package_id.clone().expect("package");
        let atlas_files: Vec<&PreparedUploadFile> = prepared
            .iter()
            .filter(|file| file.package_id.as_deref() == Some(atlas_package.as_str()))
            .collect();
        assert_eq!(atlas_files.len(), 2);
        assert!(
            atlas_files
                .iter()
                .any(|file| file.name == "sheet.png" && file.role.as_deref() == Some("texture"))
        );
        assert!(
            prepared
                .iter()
                .any(|file| file.name == "other.png" && file.package_id.is_none())
        );
        assert!(
            prepared
                .iter()
                .any(|file| file.name == "one.png" && file.package_id.is_none())
        );
    }

    #[test]
    fn package_partition_keeps_package_files_in_one_batch() {
        let files: Vec<PreparedUploadFile> = (0..120)
            .map(|index| PreparedUploadFile {
                source: PathBuf::from(format!("/tmp/file-{index}.png")),
                upload_path: if index < 2 {
                    format!("0001/part-{index}.png")
                } else {
                    format!("{index:04}-file.png")
                },
                name: format!("file-{index}.png"),
                size_bytes: 1,
                package_id: (index < 2).then(|| "package-0001".to_string()),
                role: (index < 2).then(|| "primary".to_string()),
            })
            .collect();
        let batches = partition_upload_batches(files);
        assert_eq!(batches.len(), 2);
        assert_eq!(
            batches[0]
                .iter()
                .filter(|file| file.package_id.is_some())
                .count(),
            2
        );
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
