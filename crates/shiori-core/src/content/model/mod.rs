//! Phase 5.3 model packages: glTF/GLB, OBJ/MTL, Spine skeletons and Live2D
//! model3 descriptions. Parsing is pure computation and never touches
//! authoritative state; previews are rendered by built-in renderers from the
//! immutable version package.

pub(crate) mod gltf;
pub(crate) mod live2d;
pub(crate) mod obj;
pub(crate) mod render;
pub(crate) mod spine;

use std::borrow::Cow;
use std::collections::HashSet;

use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ContentDependency, ContentParseState, ContentPreviewState,
    ContentWarning, ErrorCode, FileRole,
};

use super::{
    FormatDescriptor, MAX_CONTENT_PACKAGE_FILES, PackageFile, ParsedContent, ParsedUnit, warning,
    warning_with,
};

// Central model budgets, checked before large allocations or long loops.
pub(crate) const MAX_MODEL_TEXT_BYTES: u64 = 8 * 1024 * 1024;
pub(crate) const MAX_MODEL_BINARY_BYTES: u64 = 64 * 1024 * 1024;
/// Aggregate decoded texture pixel budget for one model package (64 MiB RGBA).
pub(crate) const MAX_MODEL_TEXTURE_PIXELS: u64 = 16 * 1024 * 1024;
/// Aggregate encoded texture source byte budget for one model package.
pub(crate) const MAX_MODEL_TEXTURE_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const MAX_MODEL_INDEX_VALUES: usize = MAX_MODEL_TRIANGLES * 3;
pub(crate) const MAX_MODEL_VERTICES: usize = 200_000;
pub(crate) const MAX_MODEL_TRIANGLES: usize = 500_000;
pub(crate) const MAX_MODEL_NODES: usize = 10_000;
pub(crate) const MAX_MODEL_MESHES: usize = 10_000;
pub(crate) const MAX_MODEL_MATERIALS: usize = 4_096;
pub(crate) const MAX_MODEL_TEXTURES: usize = 1_024;
pub(crate) const MAX_MODEL_ANIMATIONS: usize = 4_096;
pub(crate) const MAX_MODEL_SKINS: usize = 1_024;
pub(crate) const MAX_MODEL_BONES: usize = 10_000;
pub(crate) const MAX_MODEL_SLOTS: usize = 10_000;
pub(crate) const MAX_MODEL_ATTACHMENTS: usize = 50_000;
pub(crate) const MAX_MODEL_MOTIONS: usize = 10_000;
pub(crate) const MAX_MODEL_EXPRESSIONS: usize = 4_096;
pub(crate) const MAX_MODEL_UNITS: usize = 20_000;
pub(crate) const MAX_MODEL_UNIT_TEXT_CHARS: usize = 512;
pub(crate) const MAX_MODEL_ATLAS_REGIONS: usize = 50_000;
pub(crate) const MAX_MODEL_RENDER_CELL: u32 = 512;
pub(crate) const MAX_MODEL_PREVIEW_FRAMES: usize = 32;

/// Render-oriented scene kept alongside the parsed content for the built-in
/// renderers; never persisted in the database.
pub(crate) enum ModelScene {
    Gltf(gltf::GltfScene),
    Obj(obj::ObjScene),
    Spine(spine::SpineScene),
    Live2d(live2d::Live2dScene),
    Unsupported,
}

pub(crate) struct ModelDocument {
    pub content: ParsedContent,
    pub scene: ModelScene,
}

pub(crate) fn parse_error(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("reason", reason)
        .with_detail("field", "source")
}

pub(crate) fn dependency_error(path: &str, kind: &str) -> ApiError {
    ApiError::new(
        ErrorCode::InvalidRequest,
        format!("package dependency `{path}` is missing"),
    )
    .with_detail("reason", "missing_dependency")
    .with_detail("dependency", path.to_string())
    .with_detail("dependency_kind", kind.to_string())
}

pub(crate) fn limit_error(reason: &str, message: impl Into<String>, limit: usize) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("reason", "content_limit_exceeded")
        .with_detail("limit", reason.to_string())
        .with_detail("limit_value", limit)
        .with_detail("field", "source")
}

/// Validates and normalizes a package-relative model dependency reference.
/// Absolute paths, URLs, Windows drive paths and `..` segments are rejected.
pub(crate) fn dependency_path(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(parse_error(
            "invalid_dependency_path",
            "model dependency path must not be empty",
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(parse_error(
            "invalid_dependency_path",
            format!("absolute dependency path `{trimmed}` is not allowed"),
        ));
    }
    if lower.starts_with("file:") || lower.starts_with("http:") || lower.starts_with("https:") {
        return Err(parse_error(
            "invalid_dependency_path",
            format!("external URL dependency `{trimmed}` is not allowed"),
        ));
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(parse_error(
            "invalid_dependency_path",
            format!("drive-qualified dependency path `{trimmed}` is not allowed"),
        ));
    }
    let normalized_slashes = trimmed.replace('\\', "/");
    if normalized_slashes.split('/').any(|segment| segment == "..") {
        return Err(parse_error(
            "invalid_dependency_path",
            format!("dependency path `{trimmed}` must stay inside the package"),
        ));
    }
    super::normalize_reference(&normalized_slashes).ok_or_else(|| {
        parse_error(
            "invalid_dependency_path",
            format!("invalid dependency path `{trimmed}`"),
        )
    })
}

pub(crate) fn resolve_dependency<'a>(
    files: &'a [PackageFile],
    primary: &PackageFile,
    raw: &str,
) -> Result<Option<&'a PackageFile>, ApiError> {
    let normalized = dependency_path(raw)?;
    // Model dependencies must resolve to the exact package-relative path or
    // the descriptor directory; basename fallbacks can bind unrelated files.
    let candidates = {
        let parent = primary
            .relative_path
            .rsplit_once('/')
            .map(|(dir, _)| dir)
            .unwrap_or("");
        let mut candidates = vec![normalized.clone()];
        if !parent.is_empty()
            && let Some(joined) = super::normalize_reference(&format!("{parent}/{normalized}"))
            && joined != normalized
        {
            candidates.push(joined);
        }
        candidates
    };
    for candidate in candidates {
        let Some(found) = files.iter().find(|file| file.relative_path == candidate) else {
            continue;
        };
        // Reject the primary file resolving as its own external dependency.
        if found.relative_path == primary.relative_path && found.role == FileRole::Primary {
            return Ok(None);
        }
        return Ok(Some(found));
    }
    Ok(None)
}

#[derive(Default)]
pub(crate) struct TextureBudget {
    pixels: u64,
    source_bytes: u64,
}

impl TextureBudget {
    pub(crate) fn new() -> Self {
        Self {
            pixels: 0,
            source_bytes: 0,
        }
    }

    pub(crate) fn reserve_source_bytes(&mut self, bytes: u64) -> Result<(), ApiError> {
        if self.source_bytes.saturating_add(bytes) > MAX_MODEL_TEXTURE_BYTES {
            return Err(limit_error(
                "model_texture_bytes",
                "model textures exceed the aggregate byte budget",
                MAX_MODEL_TEXTURE_BYTES as usize,
            ));
        }
        self.source_bytes = self.source_bytes.saturating_add(bytes);
        Ok(())
    }

    pub(crate) fn reserve_dimensions(&mut self, width: u32, height: u32) -> Result<(), ApiError> {
        let pixels = (width as u64).saturating_mul(height as u64);
        if self.pixels.saturating_add(pixels) > MAX_MODEL_TEXTURE_PIXELS {
            return Err(limit_error(
                "model_texture_pixels",
                "model textures exceed the aggregate pixel budget",
                MAX_MODEL_TEXTURE_PIXELS as usize,
            ));
        }
        self.pixels = self.pixels.saturating_add(pixels);
        Ok(())
    }

    pub(crate) fn reserve_png_bytes(&mut self, bytes: &[u8]) -> Result<(), ApiError> {
        self.reserve_source_bytes(bytes.len() as u64)?;
        if let Some((width, height)) = png_dimensions(bytes) {
            self.reserve_dimensions(width, height)?;
        }
        Ok(())
    }

    pub(crate) fn reserve_file(&mut self, file: &PackageFile) -> Result<(), ApiError> {
        self.reserve_source_bytes(file.bytes.len() as u64)?;
        if let Some(pixels) = &file.pixels {
            return self.reserve_dimensions(pixels.width, pixels.height);
        }
        if let Some((width, height)) = png_dimensions(&file.bytes) {
            self.reserve_dimensions(width, height)?;
        }
        Ok(())
    }
}

pub(crate) fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24
        || bytes[..8] != [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
        || &bytes[12..16] != b"IHDR"
    {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (width > 0 && height > 0).then_some((width, height))
}

pub(crate) fn primary_indicates_model_package(
    relative_path: &str,
    mime: &str,
    bytes: &[u8],
) -> bool {
    if crate::content::is_still_image_mime(mime) {
        return false;
    }
    let lower = relative_path.to_ascii_lowercase();
    let extension = lower.rsplit('.').next().unwrap_or("");
    match extension {
        "gltf" | "glb" | "obj" | "skel" | "moc3" | "fbx" | "blend" | "pmx" => true,
        "json" => {
            if bytes.len() as u64 > MAX_MODEL_TEXT_BYTES {
                // Too large to inspect cheaply; treat as model so package
                // texture decoding stays budgeted before the parser rejects it.
                return true;
            }
            let Ok(text) = utf8_text(bytes, "invalid_gltf", "glTF JSON") else {
                return false;
            };
            let Ok(value) = serde_json::from_str::<Value>(text) else {
                return false;
            };
            model_format_for_json(&value).is_some()
        }
        _ => false,
    }
}

pub(crate) fn register_dependency(
    parsed: &mut ParsedContent,
    kind: &str,
    path: &str,
    present: bool,
    file: Option<&PackageFile>,
) {
    parsed.dependencies.push(ContentDependency {
        kind: kind.to_string(),
        path: path.to_string(),
        present,
        file_role: file.map(|file| file.role),
        file_ordinal: file.map(|file| file.ordinal).unwrap_or(0),
    });
}

pub(crate) fn unique_name(
    base: &str,
    used: &mut HashSet<String>,
    kind_label: &str,
    parsed: &mut ParsedContent,
) -> String {
    let trimmed = base.trim();
    let base = if trimmed.is_empty() {
        kind_label.to_string()
    } else {
        trimmed.to_string()
    };
    if used.insert(base.clone()) {
        return base;
    }
    let mut suffix = 2u32;
    loop {
        let candidate = format!("{base}#{suffix}");
        if used.insert(candidate.clone()) {
            parsed.warnings.push(warning_with(
                "duplicate_name",
                format!("duplicate {kind_label} name `{base}` disambiguated as `{candidate}`"),
                json!({"kind": kind_label, "name": base, "disambiguated": candidate}),
            ));
            return candidate;
        }
        suffix += 1;
    }
}

pub(crate) fn set_partial(parsed: &mut ParsedContent) {
    if parsed.parse_state == ContentParseState::Parsed {
        parsed.parse_state = ContentParseState::Partial;
    }
    if parsed.preview_state == ContentPreviewState::Ready {
        parsed.preview_state = ContentPreviewState::Partial;
    }
}

pub(crate) fn push_partial_warning(
    parsed: &mut ParsedContent,
    code: &str,
    message: impl Into<String>,
    details: Value,
) {
    parsed.warnings.push(warning_with(code, message, details));
    set_partial(parsed);
}

pub(crate) fn push_unit(parsed: &mut ParsedContent, unit: ParsedUnit) {
    if parsed.units.len() >= MAX_MODEL_UNITS {
        if !parsed
            .warnings
            .iter()
            .any(|warning| warning.code == "model_units_truncated")
        {
            push_partial_warning(
                parsed,
                "model_units_truncated",
                format!("model content units were truncated at {MAX_MODEL_UNITS} units"),
                json!({"limit": MAX_MODEL_UNITS}),
            );
        }
        return;
    }
    let mut unit = unit;
    if let Some(text) = &unit.text {
        let (truncated, cut) = truncate_chars(text, MAX_MODEL_UNIT_TEXT_CHARS);
        if cut {
            unit.text = Some(truncated);
        }
    }
    parsed.units.push(unit);
}

pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> (String, bool) {
    let mut out = String::new();
    let mut cut = false;
    for (index, ch) in text.chars().enumerate() {
        if index >= max_chars {
            cut = true;
            break;
        }
        out.push(ch);
    }
    (out, cut)
}

pub(crate) fn build_unit(
    kind: &str,
    file_role: FileRole,
    ordinal: u32,
    relative_path: Option<String>,
    locator: Value,
    text: String,
    metadata: Value,
) -> ParsedUnit {
    ParsedUnit {
        kind: kind.to_string(),
        file_role,
        ordinal,
        relative_path,
        locator,
        text: Some(text),
        metadata,
        track_id: None,
        start_ms: None,
        end_ms: None,
    }
}

pub(crate) fn family_for_subtype(subtype: Option<&str>) -> &'static str {
    match subtype {
        Some("gltf") | Some("obj") | Some("fbx") | Some("blend") | Some("pmx") => "3d",
        Some("spine") => "spine",
        Some("live2d") => "live2d",
        _ => "model",
    }
}

pub(crate) fn family_for_format_id(format_id: &str) -> &'static str {
    match format_id {
        "gltf_json" | "glb" | "obj" | "fbx" | "blend" | "pmx" => "3d",
        "spine_skeleton" | "spine_skel" => "spine",
        "live2d_model3" | "moc3" => "live2d",
        _ => "model",
    }
}

/// Detects model JSON descriptions before generic document detection runs.
pub(crate) fn model_format_for_json(value: &Value) -> Option<&'static str> {
    if value
        .get("skeleton")
        .and_then(|skeleton| skeleton.get("spine"))
        .and_then(Value::as_str)
        .is_some()
        && value.get("bones").is_some_and(Value::is_array)
    {
        return Some("spine_skeleton");
    }
    if value.get("FileReferences").is_some_and(Value::is_object)
        && (value.get("Version").is_some() || value.get("Name").is_some())
    {
        return Some("live2d_model3");
    }
    if value
        .get("asset")
        .and_then(|asset| asset.get("version"))
        .and_then(Value::as_str)
        .is_some_and(|version| version.starts_with("2."))
    {
        return Some("gltf_json");
    }
    None
}

pub(crate) fn parse_package_model(
    descriptor: &FormatDescriptor,
    primary: &PackageFile,
    files: &[PackageFile],
) -> Result<ParsedContent, ApiError> {
    Ok(parse_model_document(descriptor, primary, files)?.content)
}

pub(crate) fn parse_model_document(
    descriptor: &FormatDescriptor,
    primary: &PackageFile,
    files: &[PackageFile],
) -> Result<ModelDocument, ApiError> {
    if 1 + files.len() > MAX_CONTENT_PACKAGE_FILES {
        return Err(limit_error(
            "package_files",
            "model package exceeds the file count limit",
            MAX_CONTENT_PACKAGE_FILES,
        ));
    }
    match descriptor.format_id {
        "gltf_json" | "glb" => gltf::parse(descriptor, primary, files),
        "obj" => obj::parse(descriptor, primary, files),
        "spine_skeleton" => spine::parse(descriptor, primary, files),
        "live2d_model3" => live2d::parse(descriptor, primary, files),
        "spine_skel" | "moc3" | "fbx" | "blend" | "pmx" => {
            let content = parse_binary_model_report(descriptor, primary, files);
            Ok(ModelDocument {
                content,
                scene: ModelScene::Unsupported,
            })
        }
        _ => Ok(ModelDocument {
            content: super::opaque_content(primary),
            scene: ModelScene::Unsupported,
        }),
    }
}

fn parse_binary_model_report(
    descriptor: &FormatDescriptor,
    primary: &PackageFile,
    files: &[PackageFile],
) -> ParsedContent {
    let mut parsed = ParsedContent::new(
        AssetClass::Model,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    parsed.parse_state = ContentParseState::Unsupported;
    parsed.preview_state = ContentPreviewState::Unsupported;
    let bytes = &primary.bytes;
    let mut header = json!({
        "header_present": false,
        "version": null,
    });
    match descriptor.format_id {
        "moc3" => {
            let magic_ok = bytes.starts_with(b"MOC3");
            let version = bytes.get(4).copied().map(u32::from);
            let declared_size = if bytes.len() >= 12 {
                Some(u32::from_le_bytes([
                    bytes[8], bytes[9], bytes[10], bytes[11],
                ]))
            } else {
                None
            };
            header = json!({
                "header_present": magic_ok,
                "magic": magic_ok.then_some("MOC3"),
                "version": version,
                "declared_size": declared_size,
                "actual_size": primary.size_bytes,
                "sha256": primary.sha256,
            });
        }
        "fbx" => {
            let binary_magic = b"Kaydara FBX Binary  \x00\x1a\x00";
            if bytes.starts_with(binary_magic) && bytes.len() >= 27 {
                let version = u32::from_le_bytes([bytes[23], bytes[24], bytes[25], bytes[26]]);
                header = json!({
                    "header_present": true,
                    "header_kind": "binary",
                    "version": version,
                    "sha256": primary.sha256,
                });
            } else if bytes.starts_with(b"FBX") {
                let text = String::from_utf8_lossy(&bytes[..bytes.len().min(256)]);
                let version = text
                    .split(|ch: char| !ch.is_ascii_digit())
                    .find(|part| !part.is_empty())
                    .map(str::to_string);
                header = json!({
                    "header_present": true,
                    "header_kind": "ascii",
                    "version": version,
                    "sha256": primary.sha256,
                });
            } else {
                header = json!({
                    "header_present": false,
                    "header_kind": "unknown",
                    "sha256": primary.sha256,
                });
            }
        }
        "blend" => {
            let magic_ok = bytes.starts_with(b"BLENDER");
            let version = if magic_ok && bytes.len() >= 12 {
                let raw = String::from_utf8_lossy(&bytes[7..12]).into_owned();
                Some(raw.trim_start_matches(['-', '_']).to_string())
            } else {
                None
            };
            header = json!({
                "header_present": magic_ok,
                "header_kind": "blend",
                "magic": magic_ok.then_some("BLENDER"),
                "version": version,
                "sha256": primary.sha256,
            });
        }
        "pmx" => {
            let magic_ok = bytes.starts_with(b"PMX ");
            let version = if magic_ok && bytes.len() >= 5 {
                Some(f32::from_le_bytes([
                    bytes[4],
                    bytes.get(5).copied().unwrap_or(0),
                    bytes.get(6).copied().unwrap_or(0),
                    bytes.get(7).copied().unwrap_or(0),
                ]))
            } else {
                None
            };
            header = json!({
                "header_present": magic_ok,
                "magic": magic_ok.then_some("PMX "),
                "version": version,
                "sha256": primary.sha256,
            });
        }
        "spine_skel" => {
            let first: Vec<String> = bytes
                .iter()
                .take(8)
                .map(|byte| format!("{byte:02x}"))
                .collect();
            header = json!({
                "header_present": !bytes.is_empty(),
                "header_kind": if bytes.starts_with(b"{") { "json_like" } else { "binary" },
                "first_bytes_hex": first.join(""),
                "sha256": primary.sha256,
            });
        }
        _ => {}
    }
    let family = family_for_subtype(descriptor.subtype);
    let mut texture_files = Vec::new();
    for file in files {
        let is_still_image = crate::content::is_still_image_mime(&file.mime)
            || crate::preview::media::still_image_mime_from_magic(&file.bytes).is_some();
        if file.relative_path == primary.relative_path || !is_still_image {
            continue;
        }
        let dims = file
            .pixels
            .as_ref()
            .map(|pixels| (pixels.width, pixels.height))
            .or_else(|| png_dimensions(&file.bytes));
        let (width, height) = dims.unwrap_or((0, 0));
        texture_files.push(json!({
            "role": crate::assets::role_as_str(file.role),
            "ordinal": file.ordinal,
            "relative_path": file.relative_path,
            "present": dims.is_some(),
            "width": width,
            "height": height,
        }));
    }
    let texture_count = texture_files
        .iter()
        .filter(|entry| entry["present"] == json!(true))
        .count();
    parsed.statistics = json!({
        "family": family,
        "format": descriptor.format_id,
        "primary_size_bytes": primary.size_bytes,
        "primary_sha256": primary.sha256,
        "header": header,
        "material_names": [],
        "action_names": [],
        "skin_names": [],
        "expression_names": [],
        "motion_group_names": [],
        "texture_count": texture_count,
        "texture_files": texture_files,
    });
    parsed.warnings.push(warning(
        "unsupported_binary_model_format",
        format!(
            "`{}` is recognized as a model package but requires a dedicated runtime; the source file remains readable and exportable",
            descriptor.format_id
        ),
    ));
    parsed.limitations = vec![
        "binary_model_runtime_missing".to_string(),
        "source_read_and_export_available".to_string(),
    ];
    parsed
}

pub(crate) fn strip_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)
}

pub(crate) fn utf8_text<'a>(
    bytes: &'a [u8],
    reason: &str,
    label: &str,
) -> Result<&'a str, ApiError> {
    std::str::from_utf8(strip_bom(bytes))
        .map_err(|_| parse_error(reason, format!("{label} is not valid UTF-8")))
}

pub(crate) fn strings_from_statistics(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn decode_texture_png<'a>(
    file: &'a PackageFile,
) -> Result<Cow<'a, crate::preview::media::DecodedPixels>, ApiError> {
    if let Some(pixels) = &file.pixels
        && (pixels.has_alpha_channel
            || pixels.rgba.len() == (pixels.width as usize) * (pixels.height as usize) * 4)
    {
        return Ok(Cow::Borrowed(pixels));
    }
    let mime = if crate::content::is_still_image_mime(&file.mime) {
        file.mime.as_str()
    } else {
        crate::preview::media::still_image_mime_from_magic(&file.bytes).ok_or_else(|| {
            parse_error(
                "unsupported_texture_format",
                format!("texture `{}` is not a supported image", file.relative_path),
            )
        })?
    };
    crate::preview::media::decode_still_image_bytes(mime, &file.bytes)
        .map(Cow::Owned)
        .map_err(|_| {
            parse_error(
                "invalid_model_texture",
                format!("texture `{}` is not a valid image", file.relative_path),
            )
        })
}

#[allow(dead_code)]
fn _model_placeholder(_: ContentWarning, _: &Value) {}
