//! Parsing of import plan parameters, manifests and item metadata.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;
use shiori_api::{
    ApiError, ErrorCode, FileRole, FileSpec, FrameStructureSpec, ImportPreviewOptions,
    MetadataFields, Placement,
};

use super::runner::conflict_source_changed_with_role;
use crate::process::state::CoreState;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawImportPlanParams {
    #[serde(default)]
    pub(super) root_id: Option<String>,
    #[serde(default)]
    pub(super) upload_id: Option<String>,
    pub(super) manifest: RawManifest,
    #[serde(default)]
    pub(super) preview_options: Option<ImportPreviewOptions>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawManifest {
    pub(super) items: Vec<RawManifestItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawManifestItem {
    pub(super) source: String,
    #[serde(default)]
    pub(super) files: Option<Vec<FileSpec>>,
    #[serde(default)]
    pub(super) metadata: Option<Value>,
    #[serde(default)]
    pub(super) placement: Option<Value>,
    #[serde(default)]
    pub(super) frame_structure: Option<FrameStructureSpec>,
}

/// Resolved controlled source root for import planning, replacement and
/// frame-structure detection.
#[derive(Debug, Clone)]
pub(crate) struct SourceContext {
    root_path: String,
    upload: Option<crate::import::upload::ResolvedUpload>,
}

impl SourceContext {
    pub fn root(_root_id: String, root_path: String) -> Self {
        Self {
            root_path,
            upload: None,
        }
    }

    pub fn upload(resolved: crate::import::upload::ResolvedUpload) -> Self {
        Self {
            root_path: String::new(),
            upload: Some(resolved),
        }
    }

    pub fn default_placement(&self) -> Placement {
        match &self.upload {
            Some(upload) => upload.target_placement.clone(),
            None => Placement::default(),
        }
    }

    pub fn upload_target_placement(&self) -> Option<&Placement> {
        self.upload.as_ref().map(|upload| &upload.target_placement)
    }

    pub fn expected_upload_file(&self, source: &str) -> Option<(&str, u64)> {
        let upload = self.upload.as_ref()?;
        upload
            .files
            .iter()
            .find(|file| file.path == source)
            .and_then(|file| file.sha256.as_deref().map(|sha| (sha, file.size_bytes)))
    }

    pub fn resolve(&self, state: &CoreState, source: &str) -> Result<PathBuf, ApiError> {
        if let Some(upload) = &self.upload {
            crate::import::upload::validate_source_relative_path(source)?;
            if !upload.files.iter().any(|file| file.path == source) {
                return Err(not_found());
            }
            crate::import::upload::resolve_upload_source_path(&upload.base_dir, source)
        } else {
            resolve_import_source_for_import(state, Path::new(&self.root_path), source)
        }
    }

    pub fn check_upload_content(
        &self,
        source: &str,
        sha256: &str,
        size_bytes: u64,
        role: FileRole,
        ordinal: u32,
    ) -> Result<(), ApiError> {
        let Some((expected_sha, expected_size)) = self.expected_upload_file(source) else {
            return Ok(());
        };
        if expected_sha != sha256 || expected_size != size_bytes {
            return Err(conflict_source_changed_with_role(
                source,
                Some(sha256),
                Some(size_bytes),
                role,
                ordinal,
            ));
        }
        Ok(())
    }

    /// Verifies sealed upload bytes before decoding so changed non-PNG content
    /// still reports `conflict`/`source_changed`.
    pub fn verify_existing_file(
        &self,
        path: &Path,
        source: &str,
        role: FileRole,
        ordinal: u32,
    ) -> Result<(), ApiError> {
        let Some((expected_sha, expected_size)) = self.expected_upload_file(source) else {
            return Ok(());
        };
        match crate::preview::media::file_sha256(path) {
            Ok((sha256, size_bytes)) if sha256 == expected_sha && size_bytes == expected_size => {
                Ok(())
            }
            Ok((sha256, size_bytes)) => Err(conflict_source_changed_with_role(
                source,
                Some(&sha256),
                Some(size_bytes),
                role,
                ordinal,
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(not_found()),
            Err(_) => Err(ApiError::new(
                ErrorCode::Internal,
                "failed to read source file",
            )),
        }
    }
}

pub(super) fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "resource not found")
}

pub(super) fn draft_expired_error() -> ApiError {
    not_found().with_detail("reason", "draft_expired")
}

fn invalid_metadata(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

/// Maps traversal/absolute-path rejection to `out_of_scope` for import
/// sources as required by contract §8.8, while keeping missing files as
/// `not_found`.
pub(crate) fn resolve_import_source_for_import(
    state: &CoreState,
    root_path: &Path,
    source: &str,
) -> Result<PathBuf, ApiError> {
    let invalid_source = || {
        ApiError::new(ErrorCode::InvalidRequest, "source path is invalid")
            .with_detail("field", "source")
            .with_detail("reason", "invalid_source")
    };
    let outside_root = || {
        ApiError::new(
            ErrorCode::OutOfScope,
            "source is outside the authorized import root",
        )
        .with_detail("reason", "source_outside_root")
    };
    if source.is_empty() || source.contains('\0') {
        return Err(invalid_source());
    }
    if source.starts_with('/') || source.contains('\\') {
        return Err(outside_root());
    }
    for segment in source.split('/') {
        if segment == ".." || segment.contains(':') {
            return Err(outside_root());
        }
    }
    match crate::storage::blob::resolve_import_source(
        root_path,
        source,
        state.library.root(),
        &state.runtime_dir,
    ) {
        Ok(path) => Ok(path),
        Err(error)
            if error.code == ErrorCode::InvalidRequest
                && error.details.get("reason").and_then(Value::as_str)
                    == Some("invalid_source") =>
        {
            Err(invalid_source())
        }
        Err(error) => Err(error),
    }
}

fn check_scalar_limit(field: &str, value: &str) -> Result<(), ApiError> {
    let limit = match field {
        "title" => 256,
        "summary" => 1024,
        "description" => 8192,
        _ => 1024,
    };
    if value.chars().count() > limit {
        return Err(invalid_metadata(
            format!("{field} exceeds {limit} characters"),
            field,
            "too_long",
        ));
    }
    Ok(())
}

pub(super) fn parse_import_metadata(raw: Option<&Value>) -> Result<MetadataFields, ApiError> {
    let Some(value) = raw else {
        return Ok(MetadataFields::default());
    };
    if value.is_null() {
        return Ok(MetadataFields::default());
    }
    let Some(object) = value.as_object() else {
        return Err(invalid_metadata(
            "metadata must be an object",
            "metadata",
            "invalid_type",
        ));
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "title"
                | "summary"
                | "description"
                | "category"
                | "series"
                | "applicable_scenes"
                | "avoid_scenes"
                | "notes"
                | "tags"
        ) {
            return Err(invalid_metadata(
                format!("metadata field `{key}` is not writable on import"),
                key,
                "field_not_writable",
            ));
        }
    }
    let scalar = |field: &str| -> Result<Option<String>, ApiError> {
        match object.get(field) {
            None => Ok(None),
            Some(Value::String(text)) => {
                check_scalar_limit(field, text)?;
                Ok(Some(text.clone()))
            }
            Some(_) => Err(invalid_metadata(
                format!("{field} must be a string"),
                field,
                "invalid_type",
            )),
        }
    };
    let list = |field: &str, item_limit: usize| -> Result<Vec<String>, ApiError> {
        let Some(value) = object.get(field) else {
            return Ok(Vec::new());
        };
        let Some(items) = value.as_array() else {
            return Err(invalid_metadata(
                format!("{field} must be an array of strings"),
                field,
                "invalid_type",
            ));
        };
        if items.len() > 64 {
            return Err(invalid_metadata(
                format!("{field} may contain at most 64 entries"),
                field,
                "too_long",
            ));
        }
        let mut result = Vec::with_capacity(items.len());
        for item in items {
            let Some(text) = item.as_str() else {
                return Err(invalid_metadata(
                    format!("{field} must be an array of strings"),
                    field,
                    "invalid_type",
                ));
            };
            if text.chars().count() > item_limit {
                return Err(invalid_metadata(
                    format!("{field} entries exceed {item_limit} characters"),
                    field,
                    "too_long",
                ));
            }
            result.push(text.to_string());
        }
        Ok(result)
    };
    let tags_raw = list("tags", 1024)?;
    let mut tags = Vec::with_capacity(tags_raw.len());
    for tag in tags_raw {
        let trimmed = tag.trim();
        if trimmed.is_empty() {
            return Err(invalid_metadata(
                "tags must not be empty after trimming",
                "tags",
                "invalid_value",
            ));
        }
        if trimmed.chars().count() > 64 {
            return Err(invalid_metadata(
                "tag exceeds 64 characters",
                "tags",
                "too_long",
            ));
        }
        tags.push(trimmed.to_string());
    }
    Ok(MetadataFields {
        title: scalar("title")?,
        summary: scalar("summary")?,
        description: scalar("description")?,
        category: scalar("category")?,
        series: scalar("series")?,
        applicable_scenes: list("applicable_scenes", 1024)?,
        avoid_scenes: list("avoid_scenes", 1024)?,
        notes: scalar("notes")?,
        tags,
        relations: Vec::new(),
        collections: Vec::new(),
    })
}
